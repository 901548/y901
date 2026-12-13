//! 组件共享的剪贴板抽象。
//!
//! 组件只依赖这个 trait；具体系统剪贴板由应用层注入。默认的空实现让测试、
//! 无头环境和未接系统剪贴板的平台保持安静的无操作语义。

/// 剪贴板：组件只认这个接口，具体实现由应用层注入。
pub trait Clipboard {
    /// 读取剪贴板文本；`None` 表示不可用或为空（控件只需安静地不粘）。
    fn get(&mut self) -> Option<String>;
    /// 写入剪贴板；失败被忽略——剪贴板不可用不应阻断 UI。
    fn set(&mut self, text: &str);
}

/// 默认空实现：没有系统剪贴板时复制/粘贴退化为无操作。
#[derive(Default)]
pub struct NullClipboard;

impl Clipboard for NullClipboard {
    fn get(&mut self) -> Option<String> {
        None
    }
    fn set(&mut self, _text: &str) {}
}

/// 内存实现：测试与无系统剪贴板的平台用。
#[derive(Default)]
pub struct MemoryClipboard {
    text: String,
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
        self.text = text.to_string();
    }
}
