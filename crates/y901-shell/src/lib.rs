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
//! | Linux | `y901-backend-x11`（X11 窗口/事件/IME/XDND + 自研字体引擎） | ✅ Xvfb 验收；真实桌面待手验 |
//! | macOS | 无后端，见 `docs/CROSS_PLATFORM_PLAN.md` | ❌ 未开始 |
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
pub mod secret;
pub mod snapshot;
#[cfg(any(target_arch = "wasm32", test))]
mod web_debug;
pub mod widget_clipboard;
pub use widget_clipboard::WidgetClipboard;

/// 运行期多窗口应用会话 API。
///
/// 桌面后端可通过 [`PlatformRuntime::run_session`] 启动一组窗口，并由
/// [`SessionHandle`] 在运行期新建、关闭或聚焦窗口。Web 后端固定为单页面、
/// 单 canvas，不提供桌面式的多窗口会话；在 Web 上调用 `run_session` 会返回
/// [`SessionError::Unsupported`] 对应的错误。
pub use y901_runtime::session::{
    SessionError, SessionEvent, SessionHandle, WindowId, WindowRequest,
};

/// 原生桌面开发者诊断入口（feature `desktop-debug`）。
///
/// 业务只从这里拿 [`DebugProbe`]；它不会暴露 `UiTree` 或平台句柄。
/// 通过 `Options::debug_probe(...)` 绑定到单个窗口，再从后台监控线程请求快照。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub mod debug {
    pub use y901_runtime::debug::{
        DebugError, DebugNodeOrigin, DebugNodeRef, DebugProbe, DebugQueryError, DebugSnapshot,
    };
}

use y901_runtime::PlatformRuntime;
#[cfg(all(
    not(any(target_os = "windows", target_os = "linux")),
    not(target_arch = "wasm32")
))]
use y901_runtime::{Host, Options};
#[cfg(all(
    not(any(target_os = "windows", target_os = "linux")),
    not(target_arch = "wasm32")
))]
use y901_ui::UiTree;

/// 创建当前平台的运行时。
///
/// 返回：一个 `Box<dyn PlatformRuntime>`——业务只需调 `.run(...)`。
/// 副作用：无（真正的窗口在 `run` 里创建）。
pub fn create_runtime() -> Box<dyn PlatformRuntime> {
    #[cfg(target_os = "windows")]
    {
        Box::new(y901_backend_win32::runtime::Win32Runtime)
    }

    #[cfg(target_os = "linux")]
    {
        Box::new(y901_backend_x11::runtime::X11Runtime)
    }

    // **wasm32**：从页面约定 id 取 canvas（见 `docs/WASM.md` §3.2），再建浏览器运行时。
    #[cfg(target_arch = "wasm32")]
    {
        // 旧单实例入口也必须登记到统一注册表：rAF 闭包只持弱引用，
        // 若不登记，`run()` 返回后临时 `Box<dyn PlatformRuntime>` 一析构，
        // 下一次 rAF 就 upgrade 失败，模板页面会停在首帧。
        let reservation = crate::wasm_entry::reserve_runtime_slot("default", "y901-canvas")
            .expect("Y901: 默认 canvas 已被另一个 runtime 占用");
        let runtime = web_runtime("y901-canvas", "").expect("Y901: 创建默认浏览器运行时失败");
        crate::wasm_entry::register_external_runtime(
            reservation,
            std::rc::Rc::clone(&runtime.state),
        )
        .expect("Y901: 登记默认浏览器运行时失败");
        Box::new(runtime)
    }

    #[cfg(all(
        not(any(target_os = "windows", target_os = "linux")),
        not(target_arch = "wasm32")
    ))]
    {
        Box::new(UnsupportedRuntime)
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
             已完成 Windows，Linux/X11 与 macOS 见 docs/CROSS_PLATFORM_PLAN.md 的 S2/S4",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    }
}
