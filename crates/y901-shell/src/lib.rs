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
#[cfg(target_arch = "wasm32")]
pub mod wasm_entry;
pub use demo::build_demo_page;
pub mod clipboard;
pub mod secret;
pub mod snapshot;
pub mod widget_clipboard;
pub use widget_clipboard::WidgetClipboard;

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
        use wasm_bindgen::JsCast;
        let window = y901_backend_web::bindings::global_window()
            .expect("Y901: 没有 window（不在浏览器里？）");
        let document = window.document().expect("Y901: 没有 document");
        let canvas = document
            .get_element_by_id("y901-canvas")
            .expect("Y901: 页面需要 <canvas id=\"y901-canvas\">")
            .unchecked_into::<y901_backend_web::bindings::HtmlCanvasElement>();
        Box::new(y901_backend_web::WasmRuntime::new(canvas).expect("Y901: 创建浏览器运行时失败"))
    }

    #[cfg(all(
        not(any(target_os = "windows", target_os = "linux")),
        not(target_arch = "wasm32")
    ))]
    {
        Box::new(UnsupportedRuntime)
    }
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
