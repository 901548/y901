//! 组件共享的剪贴板抽象。
//!
//! trait 与默认实现现在位于 `y901_ui::clipboard`，本模块只保留兼容重导出，
//! 供 crate 根与 `text_input` 使用同一 trait 身份。本模块本身是私有的，公开入口
//! 是 `y901_widgets::{Clipboard, MemoryClipboard, NullClipboard}` 与
//! `y901_widgets::text_input::{Clipboard, MemoryClipboard, NullClipboard}`。

pub use y901_ui::clipboard::{Clipboard, MemoryClipboard, NullClipboard};
