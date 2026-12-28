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
//! 多显示器时启动阶段仍只在单一活动输出时使用 XRandR 物理 DPI；运行期刷新在
//! 存在多个输出时按主窗口根坐标选择所在输出（显式环境变量、XSettings 与
//! `Xft.dpi` 仍优先）。真实多屏硬件验收仍为 NOT VERIFIED。
//!
//! ## 渲染路径
//!
//! 窗口内始终持有一份纯 CPU 光栅化器（`y901-render::SoftBackend`，见
//! [`crate::window::X11Window`] 的 `soft` 字段），它在 EGL/GLES3 不可用、`Y901_FORCE_SOFT`
//! 被设置或 GPU 提交失败时承担完整上屏；与 Windows 的软渲染路径是同一份代码。
//! 可用时窗口优先使用可选的 EGL/GLES3 场景后端（`X11Window::gpu`），初始化或
//! 提交失败会记录诊断并回退 CPU，因此 GPU 不是硬依赖。

use y901_render::soft::SoftBackend;
use y901_render::MyFontEngine;
use y901_runtime::session::{
    run_with_spawner, run_with_spawner_try, SessionHandle, SessionSpawner, SessionWindowFactory,
    TrySessionWindowFactory, WindowControlReceiver, WindowControlSource,
};
use y901_runtime::{EventSource, Host, Options, PlatformRuntime, TryWindowFactory, WindowSize};
use y901_ui::{PopupHosting, Size, UiTree};

use crate::window::X11Window;

use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[cfg(target_os = "linux")]
type FontLocatorCache = std::rc::Rc<std::cell::RefCell<crate::font_locator::LinuxFontLocator>>;
#[cfg(not(target_os = "linux"))]
type FontLocatorCache = ();

fn new_font_locator_cache() -> FontLocatorCache {
    #[cfg(target_os = "linux")]
    {
        std::rc::Rc::new(std::cell::RefCell::new(
            crate::font_locator::LinuxFontLocator::new(),
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        ()
    }
}

const X11_FALLBACK_FAMILY_NAMES: &[&str] = &[
    "DejaVu Sans",
    "Noto Sans",
    "Noto Sans Arabic",
    "Noto Sans Hebrew",
    "Noto Sans Devanagari",
    "Noto Sans Thai",
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans CJK KR",
    "Noto Sans CJK TC",
    "Noto Sans Symbols",
    "Noto Sans Symbols 2",
    "Noto Emoji",
    "Symbola",
    "Liberation Sans",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
];

const X11_LANGUAGE_FALLBACKS: &[(&str, &[&str])] = &[
    (
        "zh-hans",
        &[
            "Noto Sans CJK SC",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    (
        "zh-hant",
        &[
            "Noto Sans CJK TC",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    (
        "zh",
        &[
            "Noto Sans CJK SC",
            "Noto Sans CJK TC",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    ("ja", &["Noto Sans CJK JP"]),
    ("ko", &["Noto Sans CJK KR"]),
    ("ar", &["Noto Sans Arabic"]),
    ("he", &["Noto Sans Hebrew"]),
    ("hi", &["Noto Sans Devanagari"]),
    ("th", &["Noto Sans Thai"]),
];

fn platform_fallback(names: &[&str]) -> y901_ui::FontFallback {
    y901_ui::FontFallback::new(names.iter().map(|name| y901_ui::FontFamily::new(*name)))
}

fn platform_font_policy() -> y901_ui::FontPolicy {
    let mut policy =
        y901_ui::FontPolicy::with_fallback(platform_fallback(X11_FALLBACK_FAMILY_NAMES));
    for (language, families) in X11_LANGUAGE_FALLBACKS {
        let language = y901_ui::FontLanguage::parse(language)
            .expect("X11 内置语言标签必须通过 FontLanguage 校验");
        policy.set_language_fallback(language, platform_fallback(families));
    }
    policy
}

fn build_self_engine(
    context: &y901_render::backend_font::FontContext,
    family: &str,
    size_px: f32,
    cell: Size,
    refresh_catalog: bool,
    require_fresh_catalog: bool,
    locator_cache: &FontLocatorCache,
) -> Result<MyFontEngine, String> {
    let requested = y901_ui::FontFamily::new(family);
    let policy = context.policy();
    let selected = y901_render::backend_font::catalog_refresh_families(&requested, &policy);

    #[cfg(target_os = "linux")]
    {
        if refresh_catalog || context.catalog().is_empty() {
            let mut locator = locator_cache.borrow_mut();
            if let Err(error) =
                locator.refresh_system_for_families(&selected, context, refresh_catalog)
            {
                if require_fresh_catalog {
                    return Err(format!("Linux 系统字体目录刷新失败：{error}"));
                }
                eprintln!("[y901] Linux 系统字体目录刷新失败，将尝试旧字体路径：{error}");
            }
        }
        match MyFontEngine::from_font_context(
            context,
            &requested,
            y901_ui::FontWeight::NORMAL,
            y901_ui::FontStyle::Normal,
            size_px,
            cell,
        ) {
            Ok(engine) => return Ok(engine),
            Err(error) => {
                if require_fresh_catalog {
                    return Err(format!("Linux 字体目录无可用候选：{error}"));
                }
                eprintln!("[y901] Linux 字体目录无可用候选，回退旧字体路径：{error}");
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (
        refresh_catalog,
        require_fresh_catalog,
        locator_cache,
        &selected,
    );

    let (primary, face_index) = y901_render::resolve_font_face(family);
    let mut engine =
        MyFontEngine::new_with_face(y901_render::load_font(&primary)?, face_index, size_px, cell)?
            .with_font_selection(
                requested,
                y901_ui::FontWeight::NORMAL,
                y901_ui::FontStyle::Normal,
            );
    let registered =
        y901_render::register_platform_fallback_faces(&mut engine, &primary, face_index);
    if registered > 0 {
        eprintln!("[y901] 已注册 {registered} 个回退字体面（复杂文本用）");
    }
    engine
        .rebind_font_context(context.identity())
        .map_err(|error| format!("字体上下文绑定失败：{error}"))?;
    Ok(engine)
}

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
    locator_cache: &FontLocatorCache,
    rescan_fonts: bool,
) -> Result<SoftBackend, String> {
    build_soft_inner(
        width,
        height,
        dpi_scale,
        font,
        theme,
        locator_cache,
        rescan_fonts,
        false,
    )
}

/// 系统字体热刷新专用入口：必须重扫并发布新 catalog，失败返回错误。
///
/// 与启动/DPI/弹层路径不同，这里**不允许**在目录刷新失败时悄悄回退旧字体
/// 路径：调用窗口会保留旧软后端，并在下一轮轮询重试。
#[cfg(target_os = "linux")]
fn build_soft_for_font_refresh(
    width: u32,
    height: u32,
    dpi_scale: f32,
    font: &y901_runtime::FontConfig,
    theme: y901_ui::theme::Theme,
    locator_cache: &FontLocatorCache,
) -> Result<SoftBackend, String> {
    build_soft_inner(
        width,
        height,
        dpi_scale,
        font,
        Some(theme),
        locator_cache,
        true,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_soft_inner(
    width: u32,
    height: u32,
    dpi_scale: f32,
    font: &y901_runtime::FontConfig,
    theme: Option<y901_ui::theme::Theme>,
    locator_cache: &FontLocatorCache,
    rescan_fonts: bool,
    require_fresh_catalog: bool,
) -> Result<SoftBackend, String> {
    let physical_font = (font.size() * dpi_scale).max(1.0);
    let (cw, ch) = y901_render::cell_metrics_for(physical_font);
    let cell = Size::new(cw, ch);
    let font_context = y901_render::backend_font::FontContext::with_policy(platform_font_policy())
        .map_err(|error| format!("字体上下文初始化失败：{error}"))?;
    let engine = build_self_engine(
        &font_context,
        font.family(),
        physical_font,
        cell,
        rescan_fonts,
        require_fresh_catalog,
        locator_cache,
    )?;
    let engine: Box<dyn y901_render::FontEngine> = Box::new(engine);
    let mut soft = SoftBackend::new_with_font_context(
        width.max(1),
        height.max(1),
        engine,
        cell,
        theme,
        font_context,
    )?;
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
    // 先只看环境变量覆盖；连上 X server 后再用 XSettings 主题名补全。
    let mut system_theme = crate::system_theme_with_xsettings(None);
    let dpi_scale = match crate::conn::Connection::connect(&display) {
        Ok(mut conn) => {
            let info = conn.info().clone();
            let xsettings = crate::window::read_xsettings(&mut conn, 0);
            double_click_window = xsettings.and_then(|x| x.double_click_window());
            system_theme = crate::system_theme_with_xsettings(xsettings);
            let xft_dpi = crate::window::read_xft_dpi(&mut conn, info.root);
            // 只是**查询**：没有 XRandR / 老版本 / 无活动输出都返回空，不影响旧路径。
            let outputs = conn.active_output_dpis().unwrap_or_default();
            if let Some(x) = xsettings {
                eprintln!("[y901] XSettings：{x:?}");
            }
            if !outputs.is_empty() {
                eprintln!(
                    "[y901] XRandR 活动输出 {} 个（单屏用于启动回退；多屏由运行期按窗口位置选择）",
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
    let locator_cache = new_font_locator_cache();
    // `theme_mode(System)` 的启动解析：显式主题优先，否则按上面的系统快照
    // 解析 LIGHT / DARK / HIGH_CONTRAST。未选择主题时保持后端默认（深色）。
    let startup_theme = options.resolved_theme(system_theme);
    let soft = build_soft(
        width as u32,
        height as u32,
        dpi_scale,
        &font,
        startup_theme,
        &locator_cache,
        true,
    )?;
    // 启动软后端完成字体扫描后再记录签名：签名包含本次 `fontdb` 发现结果
    // 中的字体文件，若在扫描前采集，会让首轮轮询误判为"字体已变化"而重建一次。
    // 若构建期间字体目录确实发生并发变化，下一轮轮询仍会看到不同签名并刷新。
    #[cfg(target_os = "linux")]
    let initial_font_signature = locator_cache.borrow().system_font_signature();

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
    window.set_theme_mode(options.theme_mode_ref());
    let font_state = window.install_font_config(font.clone());
    // **运行期切换字体**：共享 `font_state` 让缩放、弹层与系统字体热刷新都
    // 消费同一份当前逻辑字体，不会在切换后被旧配方悄悄改回启动字体。
    {
        let change_locator = locator_cache.clone();
        window.set_font_change_factory(Box::new(move |width, height, scale, theme, font| {
            build_soft(
                width,
                height,
                scale,
                font,
                Some(theme),
                &change_locator,
                true,
            )
        }));
    }

    // 原生弹层需要独立表面的软光栅器；字体/主题/DPI 必须与主窗口一致，
    // 否则同一棵树在主窗口与弹层里会画成两种字号或两套配色。
    {
        let popup_font = font_state.clone();
        let popup_theme = startup_theme;
        let popup_locator = locator_cache.clone();
        window.set_soft_factory(Box::new(move |w, h, scale| {
            let current_font = popup_font.borrow().clone();
            build_soft(
                w,
                h,
                scale,
                &current_font,
                popup_theme,
                &popup_locator,
                false,
            )
        }));
    }

    // **运行期跟随桌面缩放**：把"按新缩放建一份软后端"的配方交给窗口。
    // 不注入时窗口根本不查设置（默认零开销）；注入后每秒最多查一次。
    {
        let logical = configured_size;
        let rescale_font = font_state.clone();
        let theme = startup_theme;
        let rescale_locator = locator_cache.clone();
        window.set_rescale_factory(
            dpi_scale,
            Box::new(move |scale: f32| {
                let (w, h) = crate::window::x11_dip_size(logical, scale)?;
                let current_font = rescale_font.borrow().clone();
                build_soft(
                    w as u32,
                    h as u32,
                    scale,
                    &current_font,
                    theme,
                    &rescale_locator,
                    false,
                )
            }),
        );
    }
    // **系统字体热刷新（P2.3）**：与 DPI/主题共用 `wait_events` 的节流轮询。
    // 签名不变时闭包直接返回 `Ok(None)`，不会触达软后端重建；变化时严格重扫
    // 并发布新 catalog，失败保留旧后端并在下一轮轮询重试。
    #[cfg(target_os = "linux")]
    {
        let refresh_font = font_state.clone();
        let refresh_locator = locator_cache.clone();
        let mut applied_signature = Some(initial_font_signature);
        window.set_font_refresh_factory(Box::new(move |width, height, scale, theme| {
            let signature = {
                let locator = refresh_locator.borrow();
                locator.system_font_signature()
            };
            crate::font_locator::refresh_if_signature_changed(
                &mut applied_signature,
                signature,
                || {
                    let current_font = refresh_font.borrow().clone();
                    build_soft_for_font_refresh(
                        width,
                        height,
                        scale,
                        &current_font,
                        theme,
                        &refresh_locator,
                    )
                },
            )
        }));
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
    make: Arc<Mutex<TrySessionWindowFactory>>,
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
        guard(id, options.clone(), session)?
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
        let make: Arc<Mutex<TrySessionWindowFactory>> =
            Arc::new(Mutex::new(Box::new(move |id, options, session| {
                let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                Ok(guard(id, options, session))
            })));
        self.spawn_session_window_try(id, options, session, make, control, on_exit)
    }

    fn spawn_session_window_try(
        &mut self,
        id: y901_runtime::session::WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<TrySessionWindowFactory>>,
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
        let make: TryWindowFactory = Box::new(move |index| {
            let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            Ok(guard(index))
        });
        self.try_run_many(options_list, make)
    }

    fn try_run_many(
        &mut self,
        options_list: Vec<Options>,
        make: y901_runtime::TryWindowFactory,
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
                            guard(i)?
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

    fn try_run_session(
        &mut self,
        initial: Vec<Options>,
        make: TrySessionWindowFactory,
    ) -> Result<(), String> {
        run_with_spawner_try(self, initial, make)
    }

    fn try_run_session_with_handle(
        &mut self,
        initial: Vec<Options>,
        make: TrySessionWindowFactory,
        on_ready: Box<dyn FnOnce(SessionHandle)>,
    ) -> Result<(), String> {
        y901_runtime::run_session_with_handle_spawner_try(self, initial, make, on_ready)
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
mod platform_policy_tests {
    use super::{platform_font_policy, X11_FALLBACK_FAMILY_NAMES};
    use std::sync::Arc;
    use y901_render::backend_font::{
        catalog_refresh_families, FaceSlot, FontCatalog, FontContext, FontResolver, FontStretch,
        VariationKey,
    };
    use y901_ui::{FontFamily, FontLanguage, FontPolicy, FontStyle, FontWeight};

    fn language(tag: &str) -> FontLanguage {
        FontLanguage::parse(tag).expect("valid language tag")
    }

    fn names(families: &[FontFamily]) -> Vec<&str> {
        families.iter().map(FontFamily::as_str).collect()
    }

    fn language_names<'a>(policy: &'a FontPolicy, tag: &str) -> Vec<&'a str> {
        policy
            .language_fallback(&language(tag))
            .unwrap_or_else(|| panic!("missing language fallback for {tag}"))
            .families()
            .iter()
            .map(FontFamily::as_str)
            .collect()
    }

    fn chain_names<'a>(policy: &'a FontPolicy, tag: &str) -> Vec<&'a str> {
        policy
            .language_fallback_chain(&language(tag))
            .flat_map(|fallback| fallback.families())
            .map(FontFamily::as_str)
            .collect()
    }

    fn fixture_catalog(context: &FontContext, families: &[(&str, &[u8])]) -> FontCatalog {
        let mut builder = FontCatalog::builder(context.identity());
        for (family, bytes) in families {
            let slot = Arc::new(
                FaceSlot::from_bytes(context.identity(), bytes.to_vec(), 0, VariationKey::empty())
                    .expect("fixture face slot"),
            );
            builder
                .add_face(
                    FontFamily::new(*family),
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    slot,
                )
                .expect("fixture catalog face");
        }
        builder.build()
    }

    #[test]
    fn production_policy_is_deterministic_and_prioritizes_latin_then_cjk() {
        let policy = platform_font_policy();
        let families = policy.fallback().families();
        assert!(
            families.len() >= 12,
            "Linux production policy must provide a broad deterministic fallback list"
        );
        assert_eq!(families.first(), Some(&FontFamily::new("DejaVu Sans")));
        assert!(families.contains(&FontFamily::new("Noto Sans CJK SC")));
        assert!(families.contains(&FontFamily::new("Noto Emoji")));
        assert_eq!(policy, platform_font_policy());
    }

    #[test]
    fn production_policy_maps_languages_within_the_global_family_list() {
        let policy = platform_font_policy();
        assert_eq!(
            language_names(&policy, "zh-hans"),
            [
                "Noto Sans CJK SC",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
            ]
        );
        assert_eq!(
            language_names(&policy, "zh-hant"),
            [
                "Noto Sans CJK TC",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
            ]
        );
        assert_eq!(
            language_names(&policy, "zh"),
            [
                "Noto Sans CJK SC",
                "Noto Sans CJK TC",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
            ]
        );
        assert_eq!(language_names(&policy, "ja"), ["Noto Sans CJK JP"]);
        assert_eq!(language_names(&policy, "ko"), ["Noto Sans CJK KR"]);
        assert_eq!(language_names(&policy, "ar"), ["Noto Sans Arabic"]);

        let global = names(policy.fallback().families());
        for (_, fallback) in policy.language_fallbacks() {
            let mapped = names(fallback.families());
            let mut unique = mapped.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(
                unique.len(),
                mapped.len(),
                "language fallback must not repeat a family"
            );
            for family in mapped {
                assert!(
                    global.contains(&family),
                    "mapped family {family} must exist in the X11 fallback list"
                );
            }
        }
        assert!(policy
            .language_fallbacks()
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0));
    }

    #[test]
    fn language_chain_prefers_exact_then_parent_and_unknown_languages_stay_global() {
        let policy = platform_font_policy();
        let zh = language_names(&policy, "zh");
        let zh_hant = language_names(&policy, "zh-hant");
        let zh_hant_tw = chain_names(&policy, "zh-hant-tw");
        assert_eq!(&zh_hant_tw[..zh_hant.len()], zh_hant.as_slice());
        assert_eq!(&zh_hant_tw[zh_hant.len()..], zh.as_slice());
        assert_eq!(zh_hant_tw.first(), Some(&"Noto Sans CJK TC"));

        let zh_hans = language_names(&policy, "zh-hans");
        let zh_hans_cn = chain_names(&policy, "zh-hans-cn");
        assert_eq!(&zh_hans_cn[..zh_hans.len()], zh_hans.as_slice());
        assert_eq!(&zh_hans_cn[zh_hans.len()..], zh.as_slice());

        for unknown in ["eo", "und", "xx-unknown"] {
            assert!(policy
                .language_fallback_chain(&language(unknown))
                .next()
                .is_none());
        }

        let refreshed = catalog_refresh_families(&FontFamily::new("Requested"), &policy);
        let mut expected = vec!["Requested"];
        expected.extend(X11_FALLBACK_FAMILY_NAMES);
        assert_eq!(
            names(&refreshed),
            expected,
            "language mappings must not duplicate or reorder the global refresh families"
        );
    }

    #[test]
    fn resolver_candidates_follow_exact_parent_and_global_language_order() {
        let policy = platform_font_policy();
        let context = FontContext::with_policy(policy.clone()).expect("font context");
        let catalog = fixture_catalog(
            &context,
            &[
                ("DejaVu Sans", crate::test_fonts::LATIN),
                ("Noto Sans CJK SC", crate::test_fonts::CJK),
                ("Noto Sans CJK TC", crate::test_fonts::CJK),
                ("Noto Sans CJK JP", crate::test_fonts::CJK),
                ("Noto Sans CJK KR", crate::test_fonts::CJK),
                ("Noto Sans Arabic", crate::test_fonts::LATIN),
            ],
        );
        let resolver = FontResolver::new(&catalog, &policy);
        let missing = FontFamily::new("Definitely Missing Family");
        let first = |tag: Option<&str>| {
            resolver
                .resolve_for_language(
                    &missing,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                    tag.map(language).as_ref(),
                )
                .expect("language fallback resolution")
                .family()
                .as_str()
                .to_string()
        };

        assert_eq!(first(None), "DejaVu Sans");
        assert_eq!(first(Some("zh-hans-cn")), "Noto Sans CJK SC");
        assert_eq!(first(Some("zh-hant-tw")), "Noto Sans CJK TC");
        assert_eq!(first(Some("ja")), "Noto Sans CJK JP");
        assert_eq!(first(Some("ko")), "Noto Sans CJK KR");
        assert_eq!(first(Some("ar")), "Noto Sans Arabic");
        assert_eq!(first(Some("eo")), "DejaVu Sans");

        let ids = |tag: Option<&str>| {
            resolver
                .candidates_for_language(
                    &missing,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                    FontStretch::NORMAL,
                    tag.map(language).as_ref(),
                )
                .iter()
                .map(|slot| slot.id().clone())
                .collect::<Vec<_>>()
        };
        let global = ids(None);
        assert_eq!(
            ids(Some("eo")),
            global,
            "unknown language must keep the global candidate order"
        );
        let zh_hans = ids(Some("zh-hans-cn"));
        assert_ne!(zh_hans.first(), global.first());
        assert_eq!(
            zh_hans.len(),
            global.len(),
            "language reordering must not drop or duplicate faces"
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
