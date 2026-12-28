//! # y901-shell
//!
//! **全平台的唯一分叉点**。
//!
//! 为什么单独一个 crate：业务层应用只需调用 `y901_shell::create_runtime()` 即可启动，
//! 不得出现任何 `#[cfg(target_os)]`。把分叉集中在**这一个文件**里：
//!
//! - 新增一个平台 → 只改这里的一个 `#[cfg]` 分支 + 新建一个 backend crate；
//! - 业务代码永远只认 `Box<dyn PlatformRuntime>`。
//!
//! ## 当前状态
//!
//! | 平台 | 后端 | 状态 |
//! |---|---|---|
//! | Windows | `y901-backend-win32`（D3D11 + 纯 CPU 软渲染 + Win32 窗口/事件/IME） | ✅ 完整 |
//! | Linux | `y901-backend-x11`（X11 窗口/事件/IME/XDND + 自研字体引擎） | ✅ X11 后端；真实桌面手验按 `docs/PLATFORMS.md` 记录 |
//! | macOS | 无后端，设计评估见 `docs/design/macos-backend.md` | ❌ 未实现 |
//! | Web | `y901-backend-web`（wasm32、canvas、隐藏 input IME） | ✅ 核心交互机器验收；Tier 3 |
//!
//! 未实现的平台不会 panic，而是返回 `Err("请看文档")`——这样 CI 能在任意平台
//! `cargo build` 通过（做类型检查），只是真正跑的时候会得到一个清楚的错误。

#![deny(missing_docs)]
pub mod app_demo;
pub mod demo;
#[cfg(any(target_arch = "wasm32", test))]
mod runtime_slots;
#[cfg(target_arch = "wasm32")]
pub mod wasm_entry;
pub use demo::build_demo_page;
pub mod clipboard;
pub mod file_dialog;
pub mod notification;
pub mod secret;
pub mod snapshot;
#[cfg(any(target_arch = "wasm32", test))]
mod web_debug;
pub mod widget_clipboard;
pub use widget_clipboard::WidgetClipboard;

/// 运行期多窗口应用会话 API。
///
/// 桌面后端可通过 [`PlatformRuntime::run_session`] 启动一组窗口，并由
/// [`SessionHandle`] 在运行期新建、关闭或聚焦窗口；需要从空会话开始并取得
/// 句柄时使用 [`PlatformRuntime::run_session_with_handle`]。Web 后端固定为
/// 单页面、单 canvas，不提供桌面式的多窗口会话；在 Web 上调用任一会话入口
/// 会返回 [`SessionError::Unsupported`] 对应的错误。
pub use y901_runtime::session::{
    SessionError, SessionEvent, SessionHandle, WindowId, WindowRequest,
};

/// 查询当前平台的系统主题偏好（深色 / 高对比度）。
///
/// 各平台的探测方式不同，且都是**尽力而为**：
/// - Windows：`AppsUseLightTheme` 注册表值 + `SPI_GETHIGHCONTRAST`；
/// - Linux/X11：`Y901_SYSTEM_THEME` / `GTK_THEME` 环境变量，未设置时尽力读取
///   XSettings 主题名；
/// - Web (wasm32)：`prefers-color-scheme` 与 `forced-colors` 媒体查询；
/// - 其它平台：返回浅色、非高对比度。
///
/// 本函数返回一次性快照，不注册监听。需要持续跟随系统变化时，在
/// [`Options`] 上使用 `theme_mode(y901_ui::theme::ThemeMode::System)`
/// （post-0.15.0 实验性；Win32/X11/Web，仅内置主题）。
///
/// 与 [`y901_ui::theme::Theme::resolve`] 组合可得到具体主题：
///
/// ```no_run
/// let system = y901_shell::system_theme();
/// let theme = y901_ui::theme::Theme::resolve(y901_ui::theme::ThemeMode::System, system);
/// ```
pub fn system_theme() -> y901_ui::theme::SystemTheme {
    #[cfg(target_os = "windows")]
    {
        y901_backend_win32::system_theme()
    }
    #[cfg(target_os = "linux")]
    {
        y901_backend_x11::system_theme()
    }
    #[cfg(target_arch = "wasm32")]
    {
        y901_backend_web::system_theme()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_arch = "wasm32")))]
    {
        y901_ui::theme::SystemTheme::LIGHT
    }
}

/// 原生桌面开发者诊断入口（feature `desktop-debug`）。
///
/// 业务只从这里拿 [`DebugProbe`]；它不会暴露 `UiTree` 或平台句柄。
/// 通过 `Options::debug_probe(...)` 绑定到单个窗口，再从后台监控线程请求快照。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub mod debug {
    pub use y901_runtime::debug::{
        DebugError, DebugNodeOrigin, DebugNodeRef, DebugProbe, DebugQueryError, DebugSnapshot,
        DiagnosticSink,
    };
    pub use y901_runtime::diagnostic::{bundle_json as diagnostic_bundle_json, DiagnosticMeta};
    pub use y901_runtime::inspector::InspectorOptions;
}

use y901_runtime::{Host, Options, PlatformRuntime};
use y901_ui::UiTree;

/// 创建当前平台的运行时。
///
/// 返回：一个 `Box<dyn PlatformRuntime>`——业务只需调 `.run(...)`。
///
/// 兼容性：该入口保留历史签名，不会因为 wasm 初始化失败而 panic；失败会在
/// 随后的 `.run(...)` / `.run_session(...)` 中以 `Err` 返回。需要尽早在创建
/// 阶段处理错误时，使用 [`try_create_runtime`]。
///
/// 副作用：原生平台无（真正的窗口在 `run` 里创建）；wasm 会在创建时登记默认
/// runtime。
pub fn create_runtime() -> Box<dyn PlatformRuntime> {
    match try_create_runtime() {
        Ok(runtime) => runtime,
        Err(error) => Box::new(RuntimeInitError { error }),
    }
}

/// 尝试创建当前平台的运行时。
///
/// 与 [`create_runtime`] 的区别：wasm 的槽位预留、canvas 查找和 runtime
/// 登记错误会在这里以 `Err` 返回，调用方无需依赖 panic 或等到 `.run(...)`
/// 才知道初始化失败。原生平台当前没有可恢复的创建错误，因此返回 `Ok`。
pub fn try_create_runtime() -> Result<Box<dyn PlatformRuntime>, String> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(y901_backend_win32::runtime::Win32Runtime))
    }

    #[cfg(target_os = "linux")]
    {
        let backend = configured_linux_backend()?;
        match backend {
            LinuxBackend::X11 => Ok(Box::new(y901_backend_x11::runtime::X11Runtime)),
            LinuxBackend::Wayland => {
                #[cfg(feature = "wayland")]
                {
                    Ok(Box::new(y901_backend_wayland::WaylandRuntime))
                }
                #[cfg(not(feature = "wayland"))]
                {
                    unreachable!("select_linux_backend 在未编译 Wayland 时不会返回 Wayland")
                }
            }
        }
    }

    // **wasm32**：从页面约定 id 取 canvas（见 `docs/WASM.md` §3.2），再建浏览器运行时。
    #[cfg(target_arch = "wasm32")]
    {
        // 旧单实例入口也必须登记到统一注册表：rAF 闭包只持弱引用，
        // 若不登记，`run()` 返回后临时 `Box<dyn PlatformRuntime>` 一析构，
        // 下一次 rAF 就 upgrade 失败，模板页面会停在首帧。
        let reservation = crate::wasm_entry::reserve_runtime_slot("default", "y901-canvas")?;
        let runtime = web_runtime("y901-canvas", "")?;
        crate::wasm_entry::register_external_runtime(
            reservation,
            std::rc::Rc::clone(&runtime.state),
        )?;
        Ok(Box::new(runtime))
    }

    #[cfg(all(
        not(any(target_os = "windows", target_os = "linux")),
        not(target_arch = "wasm32")
    ))]
    {
        Ok(Box::new(UnsupportedRuntime))
    }
}

/// 按当前环境变量选择 Linux 窗口后端与剪贴板后端。
#[cfg(target_os = "linux")]
pub(crate) fn configured_linux_backend() -> Result<LinuxBackend, String> {
    let requested = std::env::var("Y901_BACKEND")
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    select_linux_backend(
        requested.as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
        cfg!(feature = "wayland"),
    )
}

/// Linux 桌面后端选择结果。
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxBackend {
    X11,
    Wayland,
}

/// 纯函数选择 Linux 后端，便于在不触碰真实显示服务器的情况下测试。
///
/// - `Y901_BACKEND=x11|wayland` 显式指定；未知值 fail closed。
/// - 未指定时：只有 `WAYLAND_DISPLAY` 存在且 `DISPLAY` 不存在才自动选 Wayland；
///   两者都存在时保持历史行为选 X11（通常是 XWayland 会话）。
/// - 未编译 `wayland` feature 时显式请求 Wayland 返回可读错误，而不是静默回退。
#[cfg(target_os = "linux")]
fn select_linux_backend(
    requested: Option<&str>,
    wayland_display: bool,
    x11_display: bool,
    wayland_compiled: bool,
) -> Result<LinuxBackend, String> {
    match requested {
        Some("wayland") => {
            if wayland_compiled {
                Ok(LinuxBackend::Wayland)
            } else {
                Err("Y901_BACKEND=wayland，但当前构建未启用 `wayland` feature；\
                     请启用 `y901/wayland`（或 `y901-shell/wayland`）后重试"
                    .to_string())
            }
        }
        Some("x11") => Ok(LinuxBackend::X11),
        Some(other) => Err(format!(
            "未知的 Y901_BACKEND 值 `{other}`；支持 `x11` 或 `wayland`"
        )),
        None if wayland_compiled && wayland_display && !x11_display => Ok(LinuxBackend::Wayland),
        None => Ok(LinuxBackend::X11),
    }
}

/// 兼容入口的错误载体：把初始化错误延迟到已有的 `run` / `run_session` 返回。
struct RuntimeInitError {
    error: String,
}

impl PlatformRuntime for RuntimeInitError {
    fn run(
        &mut self,
        _host: Box<dyn Host>,
        _build: Box<dyn FnOnce() -> UiTree>,
        _options: Options,
    ) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn run_session(
        &mut self,
        _initial: Vec<Options>,
        _make: y901_runtime::session::SessionWindowFactory,
    ) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn run_session_with_handle(
        &mut self,
        _initial: Vec<Options>,
        _make: y901_runtime::session::SessionWindowFactory,
        _on_ready: Box<dyn FnOnce(SessionHandle)>,
    ) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn try_run_many(
        &mut self,
        _options_list: Vec<Options>,
        _make: y901_runtime::TryWindowFactory,
    ) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn try_run_session(
        &mut self,
        _initial: Vec<Options>,
        _make: y901_runtime::session::TrySessionWindowFactory,
    ) -> Result<(), String> {
        Err(self.error.clone())
    }

    fn try_run_session_with_handle(
        &mut self,
        _initial: Vec<Options>,
        _make: y901_runtime::session::TrySessionWindowFactory,
        _on_ready: Box<dyn FnOnce(SessionHandle)>,
    ) -> Result<(), String> {
        Err(self.error.clone())
    }
}

/// 在浏览器里把一个指定 canvas 挂成新的 runtime 实例。
///
/// 这是业务层的多实例入口：调用方按自己的布局取 `canvas_id`，并给每个实例一个
/// 唯一的 `instance_id`（只允许 ASCII 字母、数字、`_`、`-`）。不同实例拥有独立的
/// IME 元素、事件缓冲、ARIA 容器、Fullscreen 错误槽和 rAF 生命周期，剪贴板仍按
/// 浏览器文档共享。
///
/// 旧单实例入口 [`create_runtime`] 保持原约定：`y901-canvas` + 历史 DOM id。
#[cfg(target_arch = "wasm32")]
pub fn create_runtime_on(
    canvas_id: &str,
    instance_id: &str,
) -> Result<Box<dyn PlatformRuntime>, String> {
    if canvas_id.is_empty() {
        return Err("canvas id 不能为空".to_string());
    }
    if instance_id.is_empty() {
        return Err("多实例入口需要非空 instance id".to_string());
    }
    let reservation = crate::wasm_entry::reserve_runtime_slot(instance_id, canvas_id)?;
    let runtime = web_runtime(canvas_id, instance_id)?;
    crate::wasm_entry::register_external_runtime(reservation, std::rc::Rc::clone(&runtime.state))?;
    Ok(Box::new(runtime))
}

#[cfg(target_arch = "wasm32")]
fn web_runtime(
    canvas_id: &str,
    instance_id: &str,
) -> Result<y901_backend_web::WasmRuntime, String> {
    use wasm_bindgen::JsCast;

    let window = y901_backend_web::bindings::global_window()
        .ok_or_else(|| "没有 window（不在浏览器里？）".to_string())?;
    let document = window
        .document()
        .ok_or_else(|| "没有 document".to_string())?;
    let canvas = document
        .get_element_by_id(canvas_id)
        .ok_or_else(|| format!("页面需要 <canvas id={canvas_id:?}>"))?
        .unchecked_into::<y901_backend_web::bindings::HtmlCanvasElement>();
    y901_backend_web::WasmRuntime::new_with_id(canvas, instance_id)
}

/// 未实现平台的运行时：不 panic，只报错。
///
/// 为什么不 `unimplemented!()`：那会让"Linux 上能不能编译"变成"能编译但一跑就崩"，
/// 而 `cargo check --target x86_64-unknown-linux-gnu` 是我们唯一的跨平台验证手段（见文档 §5）。
#[cfg(all(
    not(any(target_os = "windows", target_os = "linux")),
    not(target_arch = "wasm32")
))]
struct UnsupportedRuntime;

#[cfg(all(
    not(any(target_os = "windows", target_os = "linux")),
    not(target_arch = "wasm32")
))]
impl PlatformRuntime for UnsupportedRuntime {
    fn run(
        &mut self,
        _host: Box<dyn Host>,
        _build: Box<dyn FnOnce() -> UiTree>,
        _options: Options,
    ) -> Result<(), String> {
        Err(format!(
            "当前平台（{} {}）尚未实现后端；\
             当前支持 Windows/Win32、Linux/X11、Linux/Wayland（实验性）与 \
             Web/wasm32，见 docs/PLATFORMS.md",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    }
}

#[cfg(test)]
mod runtime_init_tests {
    use super::*;
    use y901_ui::{Command, Flex};

    struct NoopHost;

    impl Host for NoopHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    #[test]
    fn init_error_runtime_returns_error_from_run() {
        let mut runtime = RuntimeInitError {
            error: "Y901: runtime id 已存在：\"default\"".to_string(),
        };
        let result = runtime.run(
            Box::new(NoopHost),
            Box::new(|| UiTree::new(Box::new(Flex::column("root")))),
            Options::default(),
        );
        assert_eq!(
            result,
            Err("Y901: runtime id 已存在：\"default\"".to_string())
        );
    }

    #[test]
    fn init_error_runtime_returns_error_from_run_session() {
        let mut runtime = RuntimeInitError {
            error: "Y901: canvas 已挂载 runtime：\"y901-canvas\"".to_string(),
        };
        let result = runtime.run_session(
            Vec::new(),
            Box::new(|_id, _options, _session| unreachable!()),
        );
        assert_eq!(
            result,
            Err("Y901: canvas 已挂载 runtime：\"y901-canvas\"".to_string())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_backend_selection_respects_explicit_requests_and_auto_detection() {
        assert_eq!(
            select_linux_backend(Some("x11"), true, false, true),
            Ok(LinuxBackend::X11)
        );
        assert_eq!(
            select_linux_backend(Some("wayland"), true, true, true),
            Ok(LinuxBackend::Wayland)
        );
        assert_eq!(
            select_linux_backend(None, true, false, true),
            Ok(LinuxBackend::Wayland)
        );
        assert_eq!(
            select_linux_backend(None, true, true, true),
            Ok(LinuxBackend::X11),
            "同时存在 WAYLAND_DISPLAY 与 DISPLAY 时保持 X11/XWayland 历史行为"
        );
        assert_eq!(
            select_linux_backend(None, false, true, true),
            Ok(LinuxBackend::X11)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_backend_selection_fails_closed_for_wayland_without_feature_or_unknown() {
        let error = select_linux_backend(Some("wayland"), true, false, false)
            .expect_err("未编译 wayland feature 时必须报错");
        assert!(error.contains("wayland"), "{error}");
        assert!(error.contains("feature"), "{error}");

        let error =
            select_linux_backend(Some("vulkan"), false, true, true).expect_err("未知后端必须报错");
        assert!(error.contains("vulkan"), "{error}");
        assert!(error.contains("x11"), "{error}");
        assert!(error.contains("wayland"), "{error}");
    }

    #[test]
    fn init_error_runtime_returns_error_from_run_session_with_handle() {
        let mut runtime = RuntimeInitError {
            error: "Y901: canvas 已挂载 runtime：\"y901-canvas\"".to_string(),
        };
        let result = runtime.run_session_with_handle(
            Vec::new(),
            Box::new(|_id, _options, _session| unreachable!()),
            Box::new(|_session| unreachable!("初始化失败时不得调用 on_ready")),
        );
        assert_eq!(
            result,
            Err("Y901: canvas 已挂载 runtime：\"y901-canvas\"".to_string())
        );
    }

    #[test]
    fn try_create_runtime_is_ok_on_native_targets() {
        assert!(try_create_runtime().is_ok());
    }
}

#[cfg(test)]
mod web_dispose_registry_tests {
    const WASM_ENTRY: &str = include_str!("wasm_entry.rs");

    fn fn_body<'a>(src: &'a str, signature: &str) -> &'a str {
        let start = src
            .find(signature)
            .unwrap_or_else(|| panic!("missing function signature: {signature}"));
        let end = src[start..]
            .find("\n}\n")
            .map(|offset| start + offset + 2)
            .unwrap_or_else(|| panic!("missing function end: {signature}"));
        &src[start..end]
    }

    #[test]
    fn every_runtime_registration_installs_a_weak_dispose_hook() {
        let install = fn_body(WASM_ENTRY, "fn install_dispose_hook(");
        assert!(install.contains("Rc::downgrade(entry)"));
        assert!(install.contains(".set_dispose_hook("));
        assert!(install.contains("remove_runtime_entry(&entry)"));
        assert!(
            !install.contains("Rc::clone(entry)"),
            "销毁钩子不得强持有 RuntimeEntry"
        );

        for signature in ["fn register_external_runtime(", "fn start_with("] {
            let registration = fn_body(WASM_ENTRY, signature);
            assert!(
                registration.contains("install_dispose_hook(&entry);"),
                "{signature} 必须在登记前安装销毁钩子"
            );
        }
    }

    #[test]
    fn registry_removal_only_releases_the_slot_when_the_entry_was_present() {
        let remove = fn_body(WASM_ENTRY, "fn remove_runtime_entry(");
        let removed_binding = remove
            .find("let removed = RUNTIMES.with(")
            .expect("移除结果必须被记录");
        let ptr_eq = remove
            .find("Rc::ptr_eq(existing, entry)")
            .expect("必须按条目身份查找");
        let guard = remove.find("if removed {").expect("必须按移除结果分支");
        let release = remove
            .find("release_registered(&entry.id, &entry.canvas_id)")
            .expect("仅真正移除后释放槽位");
        assert!(
            removed_binding < ptr_eq && ptr_eq < guard && guard < release,
            "重复 remove（例如 dispose 钩子后再由 finish_disposal 收尾）不得误释放新槽位"
        );
    }

    #[test]
    fn explicit_disposal_keeps_the_existing_finish_path() {
        let finish = fn_body(WASM_ENTRY, "fn finish_disposal(");
        assert!(finish.contains("state.dispose();"));
        assert!(finish.contains("remove_runtime_entry(entry);"));
    }
}
