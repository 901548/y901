//! 与平台无关的同步文本剪贴板端口。
//!
//! UI 编辑模型只依赖本 trait；系统剪贴板、权限和异步桥接由应用层或平台层
//! 实现。接口刻意保持同步且无错误码：读取失败与空剪贴板都表现为 `None`，
//! 写入失败不阻断编辑，这样纯文本控件不必知道平台生命周期。

/// 文本剪贴板端口。
pub trait Clipboard {
    /// 读取剪贴板文本；`None` 表示不可用或为空。
    fn get(&mut self) -> Option<String>;
    /// 写入剪贴板；失败被忽略。
    fn set(&mut self, text: &str);
}

/// 默认空实现：复制/粘贴退化为无操作。
#[derive(Clone, Copy, Debug, Default)]
pub struct NullClipboard;

impl Clipboard for NullClipboard {
    fn get(&mut self) -> Option<String> {
        None
    }

    fn set(&mut self, _text: &str) {}
}

/// 内存剪贴板：测试与无系统剪贴板环境使用。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryClipboard {
    text: String,
}

impl MemoryClipboard {
    /// 用给定文本创建内存剪贴板。
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }

    /// 当前保存的文本。
    pub fn text(&self) -> &str {
        &self.text
    }
}

impl Clipboard for MemoryClipboard {
    fn get(&mut self) -> Option<String> {
        if self.text.is_empty() {
            None
        } else {
            Some(self.text.clone())
        }
    }

    fn set(&mut self, text: &str) {
        self.text.clear();
        self.text.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_clipboard_is_always_empty_and_write_is_silent() {
        let mut clipboard = NullClipboard;
        clipboard.set("ignored");
        assert_eq!(clipboard.get(), None);
    }

    #[test]
    fn memory_clipboard_round_trips_non_empty_text() {
        let mut clipboard = MemoryClipboard::new("alpha");
        assert_eq!(clipboard.get().as_deref(), Some("alpha"));
        clipboard.set("beta");
        assert_eq!(clipboard.text(), "beta");
        assert_eq!(clipboard.get().as_deref(), Some("beta"));
        clipboard.set("");
        assert_eq!(clipboard.get(), None);
    }
}
