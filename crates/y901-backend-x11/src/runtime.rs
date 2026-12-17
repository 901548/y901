//! X11 运行时：把「平台事件 → 框架 → 业务」串起来的地方（Linux）。
//!
//! 与 `Win32Runtime` 同构：建窗 → 拉事件 → 派发 → 重排 → 重绘 → 上屏。
//! 主循环已抽到 `y901-runtime::runtime::run_loop`；本文件只负责
//! **窗口创建 + 字形引擎/光栅器初始化 + 窗口句柄接进循环**。
//!
//! ## DPI 与运行期缩放
//!
//! 启动时按 `XSettings → Xft.dpi → 单一 XRandR 输出物理 DPI → 屏幕毫米` 的优先级选缩放
//! （见 [`crate::window::dpi_scale_with_xsettings_and_outputs`]），并用**物理**尺寸/字号建软后端；
//! 同时把"按新缩放重建软后端"的配方交给窗口（[`crate::window::X11Window::set_rescale_factory`]）。
//! 桌面改缩放后窗口会在下一次 `wait_events` 里自己发现并重建 —— 不需要重启应用。
//! 多显示器时全局缩放不猜屏：按窗口位置查每显示器 DPI 用 [`crate::randr::dpi_at`]。
//!
//! ## 为什么没有 GPU 路径
//!
//! X11 下我们没有 D3D11（也不打算手写 Vulkan/GL）。
//! 纯 CPU 光栅化器（`y901-render::SoftBackend`）在小窗口下完全够用，
//! 且与 Windows 的 `--force-soft` 路径是**同一份代码**——渲染结果天然一致。
//!
//! 光栅器现在住在 [`X11Window`] 里（`soft` 字段），`WindowBackend::relayout/render`
//! 直接驱动它；本文件不再持有第二份软后端。

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_runtime::session::{
    run_with_spawner, SessionHandle, SessionSpawner, SessionWindowFactory, WindowControlReceiver,
    WindowControlSource,
};
use y901_runtime::{EventSource, Host, Options, PlatformRuntime, WindowSize};
use y901_ui::{PopupHosting, Size, UiTree};

use crate::window::X11Window;

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[cfg(feature = "desktop-debug")]
fn mark_debug_ui_thread(
    options: &Options,
) -> Result<Option<y901_runtime::debug::DebugStartupGuard>, String> {
    options
        .debug_probe_ref()
        .map(|probe| {
            probe
                .mark_ui_thread()
                .map_err(|error| format!("desktop-debug: {error}"))
        })
        .transpose()
}

/// X11 平台入口。
pub struct X11Runtime;

/// 串行化并排序窗口工厂调用。
///
/// 窗口本身必须在线程内创建（`Host` / `UiTree` 都不是 `Send`），但 `make(i)` 的
/// 调用顺序不能由线程调度决定：Host 初始化、初始命令目标等都可能依赖窗口索引。
/// 帧循环仍并行；这里只让工厂按 `0,1,2,…` 的次序进入临界区。
#[derive(Default)]
struct FactoryOrder {
    state: Mutex<FactoryOrderState>,
    ready: Condvar,
}

#[derive(Default)]
struct FactoryOrderState {
    next: usize,
    skipped: BTreeSet<usize>,
}

struct FactoryTicket {
    order: Arc<FactoryOrder>,
    index: usize,
    skip_on_drop: bool,
}

struct FactoryTurn {
    order: Arc<FactoryOrder>,
    index: usize,
}

impl FactoryOrder {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn ticket(self: &Arc<Self>, index: usize) -> FactoryTicket {
        FactoryTicket {
            order: Arc::clone(self),
            index,
            skip_on_drop: true,
        }
    }

    fn acquire(&self, index: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.next != index {
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn skip(&self, index: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if index >= state.next {
            state.skipped.insert(index);
            advance_past_skipped(&mut state);
        }
        drop(state);
        self.ready.notify_all();
    }

    fn complete(&self, index: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.next == index {
            state.next += 1;
            advance_past_skipped(&mut state);
        }
        drop(state);
        self.ready.notify_all();
    }
}

fn advance_past_skipped(state: &mut FactoryOrderState) {
    while state.skipped.remove(&state.next) {
        state.next += 1;
    }
}

impl FactoryTicket {
    fn wait_for_turn(mut self) -> FactoryTurn {
        self.skip_on_drop = false;
        self.order.acquire(self.index);
        FactoryTurn {
            order: Arc::clone(&self.order),
            index: self.index,
        }
    }
}

impl Drop for FactoryTicket {
    fn drop(&mut self) {
        if self.skip_on_drop {
            self.order.skip(self.index);
        }
    }
}

impl Drop for FactoryTurn {
    fn drop(&mut self) {
        self.order.complete(self.index);
    }
}

/// 按给定缩放与物理尺寸造一个软后端（启动与"运行期缩放"共用同一条路径）。
///
/// 为什么抽成函数：运行期缩放要**重建**整套东西（字体引擎 + 缓冲 + DPI 注入），
/// 若与启动路径各写一份，迟早会出现"启动时字号乘了 scale、缩放后没乘"这类偏差。
fn build_soft(
    width: u32,
    height: u32,
    dpi_scale: f32,
    font: &y901_runtime::FontConfig,
    theme: Option<y901_ui::theme::Theme>,
) -> Result<SoftBackend, String> {
    let physical_font = (font.size() * dpi_scale).max(1.0);
    let (cw, ch) = y901_render::cell_metrics_for(physical_font);
    let cell = Size::new(cw, ch);
    // **注册平台默认回退面**：主字体常常缺阿拉伯/印度语系字形，
    // 由 `GlyphKey.face` 指向的第二个字体出图（见渲染层的回退链说明）。
    // 找不到任何回退字体不算错误：只是复杂文本会退化成 .notdef。
    let mut engine = MyFontEngine::new(
        y901_render::load_font(&y901_render::resolve_font_path(font.family()))?,
        physical_font,
        cell,
    )?
    .with_font_selection(
        y901_ui::FontFamily::new(font.family()),
        y901_ui::FontWeight::NORMAL,
        y901_ui::FontStyle::Normal,
    );
    let primary = y901_render::resolve_font_path(font.family());
    let mut registered = 0usize;
    for path in y901_render::platform_fallback_paths() {
        if path == primary {
            continue; // 主字体自己不用当回退面
        }
        if let Ok(bytes) = y901_render::load_font(&path) {
            if engine.push_fallback(bytes) {
                registered += 1;
            }
        }
    }
    if registered > 0 {
        eprintln!("[y901] 已注册 {registered} 个回退字体面（复杂文本用）");
    }
    let engine: Box<dyn y901_render::FontEngine> = Box::new(engine);
    let mut soft = SoftBackend::new(width.max(1), height.max(1), engine, cell, theme)?;
    // 把缩放注入软后端：`TextMetrics::scale()` 与 per-text 字号都靠它。
    soft.set_dpi_scale(dpi_scale);
    Ok(soft)
}

/// 把平台无关的窗口选项落实到 `UiTree`。
///
/// 为什么放在建树之后、首帧布局之前：`set_popup_hosting` 会请求重新布局并
/// 整窗失效；先设好策略，首次布局就会按“可越出窗口”的原生弹层语义计算。
fn apply_ui_options(tree: &mut UiTree, options: &Options, double_click_window: Option<Duration>) {
    if options.native_popups_enabled() {
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    }
    if let Some(window) = double_click_window {
        tree.set_double_click_window(window);
    }
}

/// 启动期平台窗口与随后要注入 `UiTree` 的系统偏好。
struct ConfiguredWindow {
    window: X11Window,
    double_click_window: Option<Duration>,
}

/// 建立并初始化一个 X11 主窗口。
///
/// 普通 `run` 与会话窗口线程共用这条路径，确保 DPI、字体、IBus、原生弹层与
/// 运行期缩放配方不会在两条入口之间漂移。
fn create_configured_window(options: &Options) -> Result<ConfiguredWindow, String> {
    options.window_attributes().validate()?;
    let display = std::env::var("DISPLAY").unwrap_or_default();
    if display.is_empty() {
        return Err("DISPLAY 未设置：请在 X 会话或 Xvfb 下运行（如 xvfb-run -a）".to_string());
    }

    // **DPI 缩放**：先连一次服务器，读 **XSettings**（桌面设置服务）→ 根窗口
    // `Xft.dpi`（Xresources）→ XRandR 活动输出物理 DPI → 屏幕毫米尺寸，按优先级推 `scale`。
    // 为什么先探再建窗：软后端要用**物理**尺寸分配缓冲、字形引擎要用**物理**字号；
    // 这两者都得在 `X11Window::create` 之前就定下来（它只接收已建好的 soft）。
    let mut double_click_window = None;
    let dpi_scale = match crate::conn::Connection::connect(&display) {
        Ok(mut conn) => {
            let info = conn.info().clone();
            let xsettings = crate::window::read_xsettings(&mut conn, 0);
            double_click_window = xsettings.and_then(|x| x.double_click_window());
            let xft_dpi = crate::window::read_xft_dpi(&mut conn, info.root);
            // 只是**查询**：没有 XRandR / 老版本 / 无活动输出都返回空，不影响旧路径。
            let outputs = conn.active_output_dpis().unwrap_or_default();
            if let Some(x) = xsettings {
                eprintln!("[y901] XSettings：{x:?}");
            }
            if !outputs.is_empty() {
                eprintln!(
                    "[y901] XRandR 活动输出 {} 个（物理 DPI 仅作单屏回退；多屏按位置查询见 randr::dpi_at）",
                    outputs.len()
                );
            }
            crate::window::dpi_scale_with_xsettings_and_outputs(
                &info,
                xsettings,
                xft_dpi,
                Some(&outputs),
            )
        }
        Err(e) => {
            eprintln!("[y901] 读取 X11 屏幕信息失败（{e}），DPI 按 1.0 处理");
            1.0
        }
    };
    let (initial_width, initial_height) = options
        .window_attributes()
        .constrain_size(options.width(), options.height());
    let configured_size = WindowSize::new(initial_width, initial_height);
    let (width, height) = crate::window::x11_dip_size(configured_size, dpi_scale)?;

    // 字形引擎：Linux 上只有自研引擎（没有 DirectWrite）。
    // 字号同样要乘 `dpi_scale`：引擎按**物理像素**光栅化，逻辑字号由 UI 层消费。
    let font = options.font_ref().cloned().unwrap_or_default();
    let soft = build_soft(
        width as u32,
        height as u32,
        dpi_scale,
        &font,
        options.theme_ref().cloned(),
    )?;

    let mut window = X11Window::create_with_attributes(
        crate::window::CreateArgs {
            display: &display,
            width,
            height,
            title: options.title(),
            soft,
            fullscreen: options.fullscreen_enabled(),
        },
        options.window_attributes(),
        dpi_scale,
    )?;

    // 原生弹层需要独立表面的软光栅器；字体/主题/DPI 必须与主窗口一致，
    // 否则同一棵树在主窗口与弹层里会画成两种字号或两套配色。
    {
        let popup_font = font.clone();
        let popup_theme = options.theme_ref().cloned();
        window.set_soft_factory(Box::new(move |w, h, scale| {
            build_soft(w, h, scale, &popup_font, popup_theme)
        }));
    }

    // **运行期跟随桌面缩放**：把"按新缩放建一份软后端"的配方交给窗口。
    // 不注入时窗口根本不查设置（默认零开销）；注入后每秒最多查一次。
    {
        let logical = configured_size;
        let font = font.clone();
        let theme = options.theme_ref().cloned();
        window.set_rescale_factory(
            dpi_scale,
            Box::new(move |scale: f32| {
                let (w, h) = crate::window::x11_dip_size(logical, scale)?;
                build_soft(w as u32, h as u32, scale, &font, theme)
            }),
        );
    }
    eprintln!(
        "[y901] X11 后端就绪：display={display} 逻辑 {}x{}（物理 {width}x{height}，scale={dpi_scale:.2}），字形引擎=自研 TTF",
        configured_size.width(),
        configured_size.height()
    );

    // **IBus 输入法（M1）**：连接失败就降级为 `NoIme`——
    // 按键一律放行，与“没有 IME”完全一致（不崩、不吞键）。
    match crate::ime::ibus::IbusIme::connect("libpinyin") {
        Ok(ibus_ime) => {
            eprintln!(
                "[y901] IBus 输入法已连接：context={} engine=libpinyin",
                ibus_ime.context_path()
            );
            window.set_ime(Box::new(ibus_ime));
        }
        Err(e) => {
            eprintln!("[y901] IBus 不可用（{e}），IME 已关闭：英文输入行为不变");
        }
    }
    // 每个原生弹层都使用独立 D-Bus 连接/InputContext。主上下文不参与
    // 弹层按键与候选，避免弹层关闭后 Commit/Preedit 串回主窗口。
    window.set_popup_ime_factory(Box::new(|| {
        crate::ime::ibus::IbusIme::connect_unfocused("libpinyin")
            .map(|ime| Box::new(ime) as Box<dyn crate::ime::ImeClient>)
    }));

    Ok(ConfiguredWindow {
        window,
        double_click_window,
    })
}

/// 走普通事件循环；仅当本窗口绑定了 `desktop-debug` probe 时走调试入口。
fn run_window_loop(
    window: &mut X11Window,
    tree: &mut UiTree,
    host: &mut dyn Host,
    options: &Options,
    control: Option<&mut dyn WindowControlSource>,
) -> Result<(), String> {
    #[cfg(feature = "desktop-debug")]
    if let Some(probe) = options.debug_probe_ref() {
        return match control {
            Some(control) => y901_runtime::runtime::run_loop_with_debug_and_session_options(
                window,
                tree,
                host,
                probe,
                options.inspector_options(),
                control,
            ),
            None => y901_runtime::runtime::run_loop_with_debug_options(
                window,
                tree,
                host,
                probe,
                options.inspector_options(),
            ),
        };
    }
    #[cfg(not(feature = "desktop-debug"))]
    let _ = options;
    match control {
        Some(control) => y901_runtime::runtime::run_loop_with_session(window, tree, host, control),
        None => y901_runtime::runtime::run_loop(window, tree, host),
    }
}

/// 在一个会话窗口线程内完成建窗、工厂调用、waker 注入、首帧布局与事件循环。
fn run_session_window(
    id: y901_runtime::session::WindowId,
    options: Options,
    session: SessionHandle,
    make: Arc<Mutex<SessionWindowFactory>>,
    mut control: WindowControlReceiver,
) -> Result<(), String> {
    #[cfg(feature = "desktop-debug")]
    let _debug_startup = mark_debug_ui_thread(&options)?;

    let ConfiguredWindow {
        mut window,
        double_click_window,
    } = create_configured_window(&options)?;
    let (mut host, mut tree) = {
        let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard(id, options.clone(), session)
    };

    let waker = window.waker();
    host.attach_waker(Arc::clone(&waker));
    control.set_waker(waker);

    apply_ui_options(&mut tree, &options, double_click_window);
    let (sw, sh) = (window.soft().width(), window.soft().height());
    tree.layout(Size::new(sw as f32, sh as f32), window.soft_mut());

    run_window_loop(
        &mut window,
        &mut tree,
        host.as_mut(),
        &options,
        Some(&mut control),
    )
}

/// 保证会话窗口线程结束时 `on_exit` 恰好调用一次（含 panic unwind）。
type SessionExitCallback = Box<dyn FnOnce(Result<(), String>) + Send>;

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "非字符串 panic payload".to_string()
    }
}

/// 把窗口线程的 panic payload 转成可传递的错误，而不是只留下泛化文本。
fn catch_window_thread<T>(run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(result) => result,
        Err(payload) => Err(format!(
            "窗口线程 panic：{}",
            panic_payload_message(payload.as_ref())
        )),
    }
}

struct SessionExitGuard {
    on_exit: Option<SessionExitCallback>,
}

impl SessionExitGuard {
    fn new(on_exit: SessionExitCallback) -> Self {
        Self {
            on_exit: Some(on_exit),
        }
    }

    fn finish(&mut self, result: Result<(), String>) {
        if let Some(on_exit) = self.on_exit.take() {
            on_exit(result);
        }
    }
}

impl Drop for SessionExitGuard {
    fn drop(&mut self) {
        self.finish(Err("窗口线程 panic".to_string()));
    }
}

impl SessionSpawner for X11Runtime {
    fn spawn_session_window(
        &mut self,
        id: y901_runtime::session::WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<SessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        std::thread::Builder::new()
            .name(format!("y901-x11-session-{}", id.get()))
            .spawn(move || {
                let mut exit = SessionExitGuard::new(on_exit);
                let result =
                    catch_window_thread(|| run_session_window(id, options, session, make, control));
                exit.finish(result.clone());
                result
            })
            .map_err(|error| format!("启动窗口线程失败：{error}"))
    }
}

impl PlatformRuntime for X11Runtime {
    fn run(
        &mut self,
        mut host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        options: Options,
    ) -> Result<(), String> {
        // 启动期守卫必须一直持有到字体/后端初始化、Window::create、build()
        // 与 attach 成功；失败或 panic 时由它 detach + notify。
        #[cfg(feature = "desktop-debug")]
        let _debug_startup = mark_debug_ui_thread(&options)?;

        let started = std::time::Instant::now();
        let ConfiguredWindow {
            mut window,
            double_click_window,
        } = create_configured_window(&options)?;

        host.attach_waker(window.waker());

        // 建树：按光栅器的真实尺寸排版（字体 cell 决定行列数）
        let mut tree = build();
        apply_ui_options(&mut tree, &options, double_click_window);
        let (sw, sh) = (window.soft().width(), window.soft().height());
        tree.layout(Size::new(sw as f32, sh as f32), window.soft_mut());

        let code = run_window_loop(&mut window, &mut tree, host.as_mut(), &options, None);

        if let Ok(pixels) = code.as_ref().map(|_| window.soft().pixels()) {
            // 首帧统计：只在退出时打一次，避免每帧算一遍（run_loop 已打过耗时）
            let non_bg = pixels
                .chunks_exact(4)
                .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 24)
                .count();
            let mut colors = std::collections::HashSet::new();
            for p in pixels.chunks_exact(4) {
                colors.insert((p[0], p[1], p[2]));
            }
            eprintln!(
                "[y901] X11 会话结束：总耗时 {:.1}ms，{}x{}，非背景像素 {} ({:.1}%)，独立颜色 {}种",
                started.elapsed().as_secs_f64() * 1e3,
                sw,
                sh,
                non_bg,
                100.0 * non_bg as f64 / (sw.max(1) * sh.max(1)) as f64,
                colors.len()
            );
        }

        code
    }

    /// 每窗口一线程。
    ///
    /// 为何并行可行：**每个 `X11Window` 自带一条 `Connection`**，
    /// 事件队列与全屏状态已按窗口隔离（多窗口第 1 步已验证）。
    ///
    /// `Window` / `Host` / `UiTree` **都在线程内创建** —— 它们都不是 `Send`。
    /// `DISPLAY` 是进程级环境变量（只读），各线程各自读一次即可。
    fn run_many(
        &mut self,
        options_list: Vec<Options>,
        make: y901_runtime::WindowFactory,
    ) -> Result<(), String> {
        let make = std::sync::Arc::new(std::sync::Mutex::new(make));
        let factory_order = FactoryOrder::new();
        let handles: Vec<(usize, std::thread::JoinHandle<Result<(), String>>)> = options_list
            .into_iter()
            .enumerate()
            .map(|(i, options)| {
                let make = std::sync::Arc::clone(&make);
                let order = Arc::clone(&factory_order);
                // 带上窗口序号，供 join 时拼错误信息
                let handle = std::thread::spawn(move || {
                    catch_window_thread(|| -> Result<(), String> {
                        // 线程 panic 或提前退出时，ticket 在 drop 中标记该索引已跳过，
                        // 避免后续窗口永远等待一个不会进入工厂的序号。
                        let ticket = order.ticket(i);
                        #[cfg(feature = "desktop-debug")]
                        let _debug_startup = mark_debug_ui_thread(&options)?;
                        let turn = ticket.wait_for_turn();
                        let (host, tree) = {
                            let mut guard = make.lock().unwrap_or_else(|e| e.into_inner());
                            guard(i)
                        };
                        drop(turn);
                        // `X11Runtime` 是零字节结构体：每线程自建一个即可。
                        let mut rt = X11Runtime;
                        rt.run(host, Box::new(move || tree), options)
                    })
                });
                (i, handle)
            })
            .collect();

        // 错误带窗口序号：多窗口下"哪个窗口失败"是必要信息。
        let mut errors = Vec::new();
        for (i, h) in handles {
            match h.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => errors.push(format!("窗口 {i}: {e}")),
                Err(payload) => errors.push(format!(
                    "窗口 {i}: 建窗线程 panic：{}",
                    panic_payload_message(payload.as_ref())
                )),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn run_session(
        &mut self,
        initial: Vec<Options>,
        make: SessionWindowFactory,
    ) -> Result<(), String> {
        run_with_spawner(self, initial, make)
    }

    fn run_session_with_handle(
        &mut self,
        initial: Vec<Options>,
        make: SessionWindowFactory,
        on_ready: Box<dyn FnOnce(SessionHandle)>,
    ) -> Result<(), String> {
        y901_runtime::run_session_with_handle_spawner(self, initial, make, on_ready)
    }
}

#[cfg(test)]
mod session_exit_guard_tests {
    use super::SessionExitGuard;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn finish_and_drop_call_on_exit_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let calls_for_exit = Arc::clone(&calls);
        let seen_for_exit = Arc::clone(&seen);
        let mut guard = SessionExitGuard::new(Box::new(move |result| {
            calls_for_exit.fetch_add(1, Ordering::SeqCst);
            seen_for_exit
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(result);
        }));

        guard.finish(Ok(()));
        guard.finish(Err("second result must be ignored".to_string()));
        drop(guard);

        assert_eq!(calls.load(Ordering::SeqCst), 1, "退出回调必须恰好一次");
        assert_eq!(
            &*seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
            &vec![Ok(())]
        );
    }

    #[test]
    fn drop_without_finish_reports_failure_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_exit = Arc::clone(&calls);
        {
            let _guard = SessionExitGuard::new(Box::new(move |result| {
                assert_eq!(result, Err("窗口线程 panic".to_string()));
                calls_for_exit.fetch_add(1, Ordering::SeqCst);
            }));
        }

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "未显式 finish 的退出路径也必须回报一次"
        );
    }
}

#[cfg(test)]
mod options_tests {
    use super::apply_ui_options;
    use y901_runtime::Options;
    use y901_ui::{Flex, PopupHosting, UiTree};

    #[test]
    fn native_popup_option_is_applied_to_the_runtime_tree() {
        let mut tree = UiTree::new(Box::new(Flex::column("options-root")));

        apply_ui_options(&mut tree, &Options::new("default", 320, 200), None);
        assert_eq!(
            tree.popup_hosting(),
            PopupHosting::InWindow,
            "默认必须保持窗口内浮层"
        );

        apply_ui_options(
            &mut tree,
            &Options::new("native", 320, 200).native_popups(true),
            None,
        );
        assert_eq!(
            tree.popup_hosting(),
            PopupHosting::NativeWhenClipped,
            "X11 Runtime 入口必须真正启用原生弹层选项"
        );
    }

    #[test]
    fn platform_double_click_window_is_injected_into_the_runtime_tree() {
        let mut tree = UiTree::new(Box::new(Flex::column("double-click-root")));
        apply_ui_options(
            &mut tree,
            &Options::new("default", 320, 200),
            Some(std::time::Duration::from_millis(550)),
        );

        assert_eq!(
            tree.double_click_window(),
            std::time::Duration::from_millis(550),
            "X11 Runtime 必须把 XSettings 双击间隔注入 UiTree"
        );
    }
}

#[cfg(test)]
mod panic_payload_tests {
    use super::catch_window_thread;

    #[test]
    fn window_thread_panic_payloads_are_preserved() {
        let static_payload = catch_window_thread(|| -> Result<(), String> {
            panic!("payload-marker");
        })
        .expect_err("panic 必须转成错误");
        assert!(
            static_payload.contains("窗口线程 panic"),
            "{static_payload}"
        );
        assert!(
            static_payload.contains("payload-marker"),
            "{static_payload}"
        );

        let owned_payload = catch_window_thread(|| -> Result<(), String> {
            std::panic::panic_any(String::from("owned-marker"));
        })
        .expect_err("String payload 必须转成错误");
        assert!(owned_payload.contains("owned-marker"), "{owned_payload}");

        let opaque_payload = catch_window_thread(|| -> Result<(), String> {
            std::panic::panic_any(7u32);
        })
        .expect_err("非字符串 payload 也必须收口");
        assert!(
            opaque_payload.contains("非字符串 panic payload"),
            "{opaque_payload}"
        );
    }
}

#[cfg(test)]
mod factory_order_tests {
    use super::FactoryOrder;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    #[test]
    fn factory_turns_follow_window_index_order() {
        let order = FactoryOrder::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::new();

        for (delay_ms, index) in [(40_u64, 2_usize), (20, 1), (0, 0)] {
            let order = Arc::clone(&order);
            let log = Arc::clone(&log);
            handles.push(std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(delay_ms));
                let ticket = order.ticket(index);
                let turn = ticket.wait_for_turn();
                log.lock().unwrap().push(index);
                std::thread::sleep(Duration::from_millis(5));
                drop(turn);
            }));
        }

        for handle in handles {
            handle.join().expect("factory order worker");
        }
        assert_eq!(
            *log.lock().unwrap(),
            vec![0_usize, 1, 2],
            "线程就绪顺序不得改变 Host 工厂调用顺序"
        );
    }

    #[test]
    fn skipped_window_does_not_block_later_factories() {
        let order = FactoryOrder::new();
        drop(order.ticket(0));

        let (tx, rx) = mpsc::channel();
        let worker = Arc::clone(&order);
        let handle = std::thread::spawn(move || {
            let ticket = worker.ticket(1);
            let turn = ticket.wait_for_turn();
            tx.send(()).expect("notify main");
            drop(turn);
        });

        rx.recv_timeout(Duration::from_secs(1))
            .expect("跳过窗口 0 后，窗口 1 的工厂必须立即获得执行权");
        handle.join().expect("factory order worker");
    }
}
