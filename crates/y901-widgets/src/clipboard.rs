//! 组件共享的剪贴板抽象。
//!
//! trait 与默认实现现在位于 `y901_ui::clipboard`，本模块只保留兼容重导出，
//! 使既有 `y901_widgets::clipboard::Clipboard` 导入路径和类型身份保持不变。

pub use y901_ui::clipboard::{Clipboard, MemoryClipboard, NullClipboard};
