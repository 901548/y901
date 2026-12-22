//! # y901-backend-wayland
//!
//! **实验性**原生 Wayland 后端。当前实现目标是：
//!
//! - `xdg-shell` 顶层窗口生命周期；
//! - `wl_shm` CPU 软件上屏（与 `SoftBackend` 同一份像素）；
//! - `wl_seat` 指针/键盘基础输入；
//! - `wp_viewporter` / `wp_fractional_scale_v1` / `wp_presentation` 能力探测；
//! - `zwp_text_input_v3` 机会式接入（compositor 提供时）。
//!
//! 它不是 X11 后端的替代品：默认平台选择仍是 X11，原生 Wayland 只能通过
//! `Y901_BACKEND=wayland`（或 `y901` 的 `wayland` feature 自动探测）显式启用。
//! 在真实 compositor、输入法、剪贴板与无障碍验收完成前，不得把本 crate
//! 描述为“Wayland 已完成”。
//!
//! 本 crate 只在 `target_os = "linux"` 上有实现；其他目标编译为空壳，
//! 以免 Windows/macOS 工作区检查被 Wayland 协议依赖污染。

#![cfg(target_os = "linux")]
#![deny(missing_docs)]

mod clipboard;
mod keymap;
mod runtime;
mod shm;
mod window;

pub use runtime::WaylandRuntime;

/// 当前后端状态：实验性，未达到正式支持承诺。
pub const SUPPORT_STATUS: &str = "experimental";
