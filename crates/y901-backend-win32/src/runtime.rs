//! Win32 平台运行时。
//!
//! 平台特有的部分（窗口创建、D3D/GDI 提交、IME、光标、快照）都在 [`Window`] 里；
//! 事件循环本身与 X11 共用 `y901-runtime::runtime::run_loop`。

use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST};
use y901_runtime::session::{
    run_with_spawner, run_with_spawner_try, SessionHandle, SessionSpawner, SessionWindowFactory,
    TrySessionWindowFactory, WindowControlReceiver, WindowControlSource, WindowId,
};
use y901_runtime::{Host, Options, PlatformRuntime, TryWindowFactory};
use y901_ui::theme::SystemTheme;
use y901_ui::{PopupHosting, UiTree};

use crate::window::Window;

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

/// Win32 平台运行时。
pub struct Win32Runtime;

/// 把 `GetDoubleClickTime` 的毫秒值转成可注入间隔。
///
/// 0 表示 API 失败/系统未配置；过大的伪值不应让双击窗口永久有效。
fn double_click_window_from_millis(millis: u32) -> Option<Duration> {
    (1..=10_000)
        .contains(&millis)
        .then(|| Duration::from_millis(millis as u64))
}

/// 读取当前 Windows 双击间隔。失败或异常值返回 `None`，保留框架兜底。
fn platform_double_click_window() -> Option<Duration> {
    // SAFETY: GetDoubleClickTime 无参数、无借用，可在任意线程调用。
    double_click_window_from_millis(unsafe { GetDoubleClickTime() })
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Pure mapping from observed Windows preferences to [`SystemTheme`].
///
/// `dark` is `None` when `AppsUseLightTheme` cannot be read (older builds or
/// locked-down registry); the fallback is light, matching the Windows default.
fn system_theme_from(dark: Option<bool>, high_contrast: bool) -> SystemTheme {
    SystemTheme {
        dark: dark.unwrap_or(false),
        high_contrast,
    }
}

fn windows_high_contrast_active() -> bool {
    let mut info = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: 0,
        lpszDefaultScheme: std::ptr::null_mut(),
    };
    // SAFETY: `info` is a valid, correctly sized HIGHCONTRASTW for the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            info.cbSize,
            &mut info as *mut HIGHCONTRASTW as *mut std::ffi::c_void,
            0,
        )
    };
    ok != 0 && (info.dwFlags & HCF_HIGHCONTRASTON) != 0
}

fn windows_apps_use_light_theme() -> Option<bool> {
    let subkey = wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value_name = wide_null("AppsUseLightTheme");
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: pointers reference valid, null-terminated wide strings and a
    // four-byte output buffer whose size is passed alongside it.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut std::ffi::c_void,
            &mut size,
        )
    };
    (status == 0 && size == std::mem::size_of::<u32>() as u32).then_some(value != 0)
}

/// 查询当前 Windows 系统主题偏好（深色 / 高对比度）。
///
/// 与 [`y901_ui::theme::Theme::resolve`] 配合使用：
///
/// ```no_run
/// let system = y901_backend_win32::system_theme();
/// let _theme = y901_ui::theme::Theme::resolve(
///     y901_ui::theme::ThemeMode::System,
///     system,
/// );
/// ```
///
/// 任何读取失败都退回浅色、非高对比度，不 panic。
pub fn system_theme() -> SystemTheme {
    let dark = windows_apps_use_light_theme().map(|light| !light);
    system_theme_from(dark, windows_high_contrast_active())
}

/// 把平台无关的窗口选项与启动期系统偏好落实到 `UiTree`。
fn apply_ui_options(tree: &mut UiTree, options: &Options) {
    if options.native_popups_enabled() {
        tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    }
    if let Some(window) = platform_double_click_window() {
        tree.set_double_click_window(window);
    }
}

/// 串行化并排序窗口工厂调用。
///
/// 窗口本身必须在线程内创建（`Host`/`UiTree` 都不是 `Send`），但 `make(i)` 的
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

/// 走普通事件循环；仅当本窗口绑定了 `desktop-debug` probe 时走调试入口。
fn run_window_loop(
    window: &mut Window,
    tree: &mut UiTree,
    host: &mut dyn Host,
    options: &Options,
) -> Result<(), String> {
    #[cfg(feature = "desktop-debug")]
    if let Some(probe) = options.debug_probe_ref() {
        return y901_runtime::runtime::run_loop_with_debug_options(
            window,
            tree,
            host,
            probe,
            options.inspector_options(),
        );
    }
    #[cfg(not(feature = "desktop-debug"))]
    let _ = options;
    y901_runtime::runtime::run_loop(window, tree, host)
}

/// 会话窗口的帧循环：控制动作与可选的 desktop-debug probe 同时接入。
fn run_session_window_loop(
    window: &mut Window,
    tree: &mut UiTree,
    host: &mut dyn Host,
    control: &mut dyn WindowControlSource,
    options: &Options,
) -> Result<(), String> {
    #[cfg(feature = "desktop-debug")]
    if let Some(probe) = options.debug_probe_ref() {
        return y901_runtime::runtime::run_loop_with_debug_and_session_options(
            window,
            tree,
            host,
            probe,
            options.inspector_options(),
            control,
        );
    }
    #[cfg(not(feature = "desktop-debug"))]
    let _ = options;
    y901_runtime::runtime::run_loop_with_session(window, tree, host, control)
}

impl PlatformRuntime for Win32Runtime {
    fn run(
        &mut self,
        mut host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        options: Options,
    ) -> Result<(), String> {
        // 启动期守卫必须一直持有到 Window::create / build() / attach 成功。
        // 失败或 panic 时由它 detach + notify，避免 probe 半绑定。
        #[cfg(feature = "desktop-debug")]
        let _debug_startup = mark_debug_ui_thread(&options)?;
        let mut window = Window::create(&options)?;

        // 把窗口的唤醒句柄交给 Host（`WindowWaker` 已提到模块级）。
        host.attach_waker(std::sync::Arc::new(WindowWaker(window.wake_handle())));

        let mut tree = build();
        apply_ui_options(&mut tree, &options);

        // 首帧前的初始布局（按客户区尺寸）。
        window.resize(&mut tree);

        // 主循环：事件 → 命令 → idle → 重排 → 主题 → 平台收尾 → 渲染 → 快照 → 统计。
        run_window_loop(&mut window, &mut tree, host.as_mut(), &options)?;
        Ok(())
    }

    /// 每窗口一线程。
    ///
    /// 为何并行可行：Win32 的消息队列**天生按线程隔离**（`GetMessage` 只取本线程消息），
    /// 所以每个线程跑自己的 `run_loop` 不需要任何分发器。
    ///
    /// `Window` / `Host` / `UiTree` **都在线程内创建** —— 它们都不是 `Send`，
    /// 不能跨线程传递（D3D11 设备有线程亲和性）。窗口创建与帧循环并行，但
    /// `make(i)` 按索引串行调用，因此 Host 初始化不依赖线程调度先后。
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
        // `FnMut` 不能直接被多个线程共享，用 `Arc<Mutex<>>` 包一层。
        let make = std::sync::Arc::new(std::sync::Mutex::new(make));
        let factory_order = FactoryOrder::new();
        let handles: Vec<(usize, std::thread::JoinHandle<Result<(), String>>)> = options_list
            .into_iter()
            .enumerate()
            .map(|(i, options)| {
                let make = std::sync::Arc::clone(&make);
                let order = Arc::clone(&factory_order);
                // 带上窗口序号，供 join 时拼错误信息
                let handle = std::thread::spawn(move || -> Result<(), String> {
                    // 建窗失败时 ticket 在 drop 中标记该索引已跳过，避免后续窗口
                    // 永远等待一个不会进入工厂的序号。
                    let ticket = order.ticket(i);
                    #[cfg(feature = "desktop-debug")]
                    let _debug_startup = mark_debug_ui_thread(&options)?;
                    let mut window = Window::create(&options)?;
                    let turn = ticket.wait_for_turn();
                    let (mut host, mut tree) = {
                        let mut guard = make.lock().unwrap_or_else(|e| e.into_inner());
                        guard(i)?
                    };
                    host.attach_waker(std::sync::Arc::new(WindowWaker(window.wake_handle())));
                    apply_ui_options(&mut tree, &options);
                    window.resize(&mut tree);
                    // 工厂、waker、选项与首帧布局都按窗口索引完成后再并行跑帧循环。
                    drop(turn);
                    run_window_loop(&mut window, &mut tree, host.as_mut(), &options)?;
                    Ok(())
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
                Err(_) => errors.push(format!("窗口 {i}: 建窗线程 panic")),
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

type SessionExitCallback = Box<dyn FnOnce(Result<(), String>) + Send>;

/// 保证会话窗口线程结束时 `on_exit` 恰好调用一次（含 panic unwind）。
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
        self.finish(Err("窗口线程未正常收尾".to_string()));
    }
}

fn adapt_legacy_session_factory(
    make: Arc<Mutex<SessionWindowFactory>>,
) -> Arc<Mutex<TrySessionWindowFactory>> {
    Arc::new(Mutex::new(Box::new(move |id, options, session| {
        let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard(id, options, session))
    })))
}

fn spawn_session_window_thread(
    id: WindowId,
    options: Options,
    session: SessionHandle,
    make: Arc<Mutex<TrySessionWindowFactory>>,
    control: WindowControlReceiver,
    on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
    std::thread::Builder::new()
        .name(format!("y901-window-{}", id.get()))
        .spawn(move || {
            // 会话窗口的退出回报必须覆盖正常返回、工厂/建窗/帧循环错误与 panic。
            // 这里先收口线程体，再统一调用一次 on_exit；panic payload 不跨线程泄漏。
            let mut control = control;
            let mut exit = SessionExitGuard::new(on_exit);
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<(), String> {
                    #[cfg(feature = "desktop-debug")]
                    let _debug_startup = mark_debug_ui_thread(&options)?;

                    let mut window = Window::create(&options)?;
                    let (mut host, mut tree) = {
                        let mut factory =
                            make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        factory(id, options.clone(), session.clone())?
                    };

                    let waker: Arc<dyn y901_runtime::Waker> =
                        Arc::new(WindowWaker(window.wake_handle()));
                    host.attach_waker(Arc::clone(&waker));
                    apply_ui_options(&mut tree, &options);
                    window.resize(&mut tree);
                    control.set_waker(waker);

                    run_session_window_loop(
                        &mut window,
                        &mut tree,
                        host.as_mut(),
                        &mut control,
                        &options,
                    )
                },
            )) {
                Ok(result) => result,
                Err(payload) => {
                    let message = if let Some(message) = payload.downcast_ref::<&str>() {
                        (*message).to_string()
                    } else if let Some(message) = payload.downcast_ref::<String>() {
                        message.clone()
                    } else {
                        "非字符串 panic payload".to_string()
                    };
                    Err(format!("窗口线程 panic：{message}"))
                }
            };
            exit.finish(result.clone());
            result
        })
        .map_err(|error| format!("启动窗口线程失败：{error}"))
}

impl SessionSpawner for Win32Runtime {
    fn spawn_session_window(
        &mut self,
        id: WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<SessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        spawn_session_window_thread(
            id,
            options,
            session,
            adapt_legacy_session_factory(make),
            control,
            on_exit,
        )
    }

    fn spawn_session_window_try(
        &mut self,
        id: WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<TrySessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        spawn_session_window_thread(id, options, session, make, control, on_exit)
    }
}

/// 把 `WakeHandle` 适配成 `y901_runtime::Waker`（供 Host 打断 `wait_message`）。
///
/// 提到模块级：`run` 与 `run_many` 都要用（后者在线程内构造它）。
struct WindowWaker(crate::window::WakeHandle);

impl y901_runtime::Waker for WindowWaker {
    fn wake(&self) {
        self.0.wake();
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
                assert_eq!(result, Err("窗口线程未正常收尾".to_string()));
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
mod double_click_window_tests {
    use super::double_click_window_from_millis;
    use std::time::Duration;

    #[test]
    fn platform_milliseconds_are_validated_before_injection() {
        assert_eq!(
            double_click_window_from_millis(500),
            Some(Duration::from_millis(500))
        );
        assert_eq!(double_click_window_from_millis(0), None);
        assert_eq!(double_click_window_from_millis(10_001), None);
    }
}

#[cfg(test)]
mod system_theme_tests {
    use super::{system_theme_from, wide_null};

    #[test]
    fn missing_registry_value_falls_back_to_light() {
        let theme = system_theme_from(None, false);
        assert!(!theme.dark);
        assert!(!theme.high_contrast);
    }

    #[test]
    fn observed_preferences_map_to_system_theme() {
        let dark = system_theme_from(Some(true), false);
        assert!(dark.dark);
        assert!(!dark.high_contrast);
        let light = system_theme_from(Some(false), false);
        assert!(!light.dark);
        let contrast = system_theme_from(Some(false), true);
        assert!(contrast.high_contrast);
        assert!(!contrast.dark);
    }

    #[test]
    fn wide_strings_are_null_terminated() {
        let wide = wide_null("AppsUseLightTheme");
        assert_eq!(wide.last().copied(), Some(0));
        assert_eq!(wide.len(), "AppsUseLightTheme".encode_utf16().count() + 1);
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
