//! # y901-backend-wayland
//!
//! **实验性**原生 Wayland 后端。当前实现目标是：
//!
//! - `xdg-shell` 顶层窗口生命周期；
//! - 基础原生 `xdg_popup` 弹层：`xdg_positioner` / `xdg_popup` 创建、
//!   configure 校验与 ack、`wl_shm` 上屏、`popup_done` 关闭、多弹层按栈顺序
//!   管理与失败闭合回退到窗口内 Overlay；第一阶段仅对满足安全条件的单层
//!   原生弹层在首次 commit 前发送一次 `xdg_popup.grab`，嵌套 grab、reposition、
//!   真实桌面多弹层交互与 compositor grab 验收尚未完成；
//! - `wl_shm` CPU 软件上屏（与 `SoftBackend` 同一份像素）；
//! - `wl_seat` 指针/键盘/触摸输入、私有 XKB keymap/keysym/Compose dead-key
//!   翻译，以及机会式 `wp_cursor_shape_v1` 枚举光标（不可用时回退
//!   `wl_pointer.set_cursor` 的 Xcursor 主题/内置形状）；
//! - `wp_viewporter` / `wp_fractional_scale_v1` 能力探测，以及
//!   `wp_presentation` 呈现反馈诊断（clock id、presented/discarded 计数、
//!   刷新周期与提交到呈现延迟；不参与帧调度）；
//! - `zwp_text_input_v3` 机会式接入（compositor 提供时）；
//! - `wl_data_device` UTF-8 文本剪贴板（路由到当前获得键盘焦点的窗口）与接收端
//!   文件拖放；
//! - 可选 feature `a11y` 的实验性主窗口 AT-SPI 桥（surface-local 物理像素
//!   bounds、`wl_keyboard` 焦点、基于最近 `NodeIdMap` 的动作回派；AT-SPI 没有
//!   `xdg_popup` 独立根，真实 GNOME/KDE/Orca 验收尚未完成）。
//!
//! 它不是 X11 后端的替代品：默认平台选择仍是 X11，原生 Wayland 只能通过
//! `Y901_BACKEND=wayland`（或 `y901` 的 `wayland` feature 自动探测）显式启用。
//! 在真实桌面交互、输入法、剪贴板互操作与无障碍验收完成前，不得把本 crate
//! 描述为“Wayland 已完成”。
//!
//! 本 crate 只在 `target_os = "linux"` 上有实现；其他目标编译为空壳，
//! 以免 Windows/macOS 工作区检查被 Wayland 协议依赖污染。

#![cfg(target_os = "linux")]
#![deny(missing_docs)]

#[cfg(feature = "a11y")]
mod a11y;
mod clipboard;
mod compose;
mod cursor;
mod font;
mod keymap;
mod keysym;
mod keysym_data;
mod runtime;
mod shm;
#[cfg(test)]
mod test_fonts;
mod window;

pub use runtime::WaylandRuntime;

/// 读取当前获得键盘焦点的 Wayland 窗口 selection 文本。
///
/// 这是供 `y901-shell` 使用的 `#[doc(hidden)]` 实验性集成桥，不构成稳定应用
/// API；仅在启用 `y901-shell/wayland` 的 Linux 构建中使用。没有焦点窗口时返回
/// 明确错误。
#[doc(hidden)]
pub fn clipboard_get_text() -> Result<String, String> {
    clipboard::get_text_global()
}

/// 将 UTF-8 文本写入当前获得键盘焦点的 Wayland 窗口 selection。
///
/// 这是供 `y901-shell` 使用的 `#[doc(hidden)]` 实验性集成桥，不构成稳定应用
/// API；实际 `wl_data_device.set_selection` 请求会在该窗口下一次事件循环推进时
/// 提交。
#[doc(hidden)]
pub fn clipboard_set_text(text: &str) -> Result<(), String> {
    clipboard::set_text_global(text)
}

/// 当前后端状态：实验性，未达到正式支持承诺。
pub const SUPPORT_STATUS: &str = "experimental";
