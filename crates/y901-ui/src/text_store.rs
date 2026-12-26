//! IME 周围文本（surrounding text）与选区只读契约。
//!
//! 这些类型只表达**已经通过校验的文档快照**，不包含平台协议、UTF-16/IBus
//! 索引或写回权限。平台适配器负责把本模型中的 UTF-8 字节偏移转换为各自的
//! 索引单位；任何越界、非字素边界、活动组合态或不完整窗口都必须返回 `None`，
//! 不得裁剪或猜测。

use std::ops::Range;
use std::sync::Arc;

use crate::text_edit::DocumentSelection;

/// 文本存储的单调修订号。
///
/// 调用方每次改变正文、选区或组合生命周期时递增；异步平台回调必须携带并
/// 核对修订号，过期快照不得写回。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TextStoreRevision(u64);

impl TextStoreRevision {
    /// 创建修订号。
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// 取得原始数值。
    pub const fn get(self) -> u64 {
        self.0
    }

    /// 返回下一个修订号；溢出时回绕到 0（调用方仍应丢弃所有旧请求）。
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// 平台适配器声明的 IME 文本存储能力。
///
/// 能力只表示协议层可达性，不表示当前控件已经暴露可写 TextStore；写回仍需
/// 独立的请求令牌与事务校验。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextStoreCapabilities {
    /// 平台能提供围绕插入符的只读文本窗口。
    pub surrounding_text: bool,
    /// 平台能读取/镜像正文选区。
    pub selection: bool,
    /// 平台支持按请求删除周围文本（本契约不开放写入口）。
    pub delete_surrounding_text: bool,
    /// 平台能获取布局后的完整插入符矩形，而非退化点。
    pub caret_rect: bool,
}

impl TextStoreCapabilities {
    /// 没有任何能力。
    pub const NONE: Self = Self {
        surrounding_text: false,
        selection: false,
        delete_surrounding_text: false,
        caret_rect: false,
    };

    /// 只读 surrounding-text 与选区能力；不声称支持删除或矩形。
    pub const READ_ONLY_SURROUNDING: Self = Self {
        surrounding_text: true,
        selection: true,
        delete_surrounding_text: false,
        caret_rect: false,
    };

    /// 返回带指定 surrounding-text 标记的新能力集。
    pub const fn with_surrounding_text(mut self, supported: bool) -> Self {
        self.surrounding_text = supported;
        self
    }

    /// 返回带指定选区标记的新能力集。
    pub const fn with_selection(mut self, supported: bool) -> Self {
        self.selection = supported;
        self
    }

    /// 返回带指定周围删除标记的新能力集。
    pub const fn with_delete_surrounding_text(mut self, supported: bool) -> Self {
        self.delete_surrounding_text = supported;
        self
    }

    /// 返回带指定插入符矩形标记的新能力集。
    pub const fn with_caret_rect(mut self, supported: bool) -> Self {
        self.caret_rect = supported;
        self
    }
}

/// 不可变、自包含的只读文本存储快照。
///
/// 文本窗口与选区均使用 UTF-8 字节偏移。构造时会验证窗口边界、选区边界、
/// 选区是否完整落在窗口内，以及是否处于活动组合态；任一条件不满足即返回
/// `None`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextStoreSnapshot {
    revision: TextStoreRevision,
    text: Arc<str>,
    window_start: usize,
    document_len: usize,
    selection: DocumentSelection,
    editable: bool,
    capabilities: TextStoreCapabilities,
}

impl TextStoreSnapshot {
    /// 从正文中截取一个已经校验的只读窗口。
    ///
    /// - `window` 必须是完整文档内的 UTF-8 与字素簇边界；
    /// - `selection` 两端必须合法且完整落在窗口内；
    /// - `composition_active` 为真时 fail closed，返回 `None`。
    #[allow(clippy::too_many_arguments)]
    pub fn capture(
        revision: TextStoreRevision,
        document: &str,
        window: Range<usize>,
        selection: DocumentSelection,
        editable: bool,
        composition_active: bool,
        capabilities: TextStoreCapabilities,
    ) -> Option<Self> {
        if composition_active
            || window.start > window.end
            || window.end > document.len()
            || !document.is_char_boundary(window.start)
            || !document.is_char_boundary(window.end)
            || crate::cluster::snap(document, window.start) != window.start
            || crate::cluster::snap(document, window.end) != window.end
            || !selection.is_valid_for(document)
        {
            return None;
        }
        let (selection_start, selection_end) = selection.range();
        if selection_start < window.start || selection_end > window.end {
            return None;
        }
        let slice: Arc<str> = Arc::from(&document[window.clone()]);
        Some(Self {
            revision,
            text: slice,
            window_start: window.start,
            document_len: document.len(),
            selection,
            editable,
            capabilities,
        })
    }

    /// 快照修订号。
    pub const fn revision(&self) -> TextStoreRevision {
        self.revision
    }

    /// 窗口中只读的 UTF-8 文本。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 窗口起点（文档内 UTF-8 字节偏移）。
    pub const fn window_start(&self) -> usize {
        self.window_start
    }

    /// 窗口终点（文档内 UTF-8 字节偏移，开区间）。
    pub fn window_end(&self) -> usize {
        self.window_start + self.text.len()
    }

    /// 完整文档的 UTF-8 字节长度。
    pub const fn document_len(&self) -> usize {
        self.document_len
    }

    /// 文档选区（anchor/cursor 保留方向）。
    pub const fn selection(&self) -> DocumentSelection {
        self.selection
    }

    /// 快照是否对应可编辑正文（密码框、只读文本等应为 `false`）。
    pub const fn is_editable(&self) -> bool {
        self.editable
    }

    /// 构造快照时声明的平台能力。
    pub const fn capabilities(&self) -> TextStoreCapabilities {
        self.capabilities
    }

    /// 窗口是否覆盖完整文档。
    pub fn is_full_document(&self) -> bool {
        self.window_start == 0 && self.text.len() == self.document_len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_window_round_trips_surrounding_text_and_selection() {
        let document = "ab\u{0301}cd";
        let revision = TextStoreRevision::new(7);
        let selection = DocumentSelection::new(0, document.len());
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let snapshot = TextStoreSnapshot::capture(
            revision,
            document,
            0..document.len(),
            selection,
            true,
            false,
            capabilities,
        )
        .expect("完整窗口应当有效");
        assert_eq!(snapshot.revision().get(), 7);
        assert_eq!(snapshot.text(), document);
        assert_eq!(snapshot.window_start(), 0);
        assert_eq!(snapshot.window_end(), document.len());
        assert_eq!(snapshot.document_len(), document.len());
        assert_eq!(snapshot.selection(), selection);
        assert!(snapshot.is_editable());
        assert!(snapshot.is_full_document());
        assert_eq!(snapshot.capabilities(), capabilities);
    }

    #[test]
    fn snapshot_rejects_missing_selection_or_composition() {
        let document = "prefix e\u{0301} suffix";
        let e_start = document.find('e').expect("e");
        let e_end = e_start + "e\u{0301}".len();
        let selection = DocumentSelection::new(e_start, e_end);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;

        assert!(TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            e_start..e_end,
            selection,
            true,
            false,
            capabilities,
        )
        .is_some());
        assert!(
            TextStoreSnapshot::capture(
                TextStoreRevision::new(1),
                document,
                0..e_start,
                selection,
                true,
                false,
                capabilities,
            )
            .is_none(),
            "窗口未包含完整选区时必须失败关闭"
        );
        assert!(
            TextStoreSnapshot::capture(
                TextStoreRevision::new(1),
                document,
                0..document.len(),
                selection,
                true,
                true,
                capabilities,
            )
            .is_none(),
            "活动组合态不得伪装成已提交正文快照"
        );
    }

    #[test]
    fn snapshot_rejects_non_grapheme_and_out_of_bounds_offsets() {
        let document = "e\u{0301}x";
        let selection = DocumentSelection::new(0, 0);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        assert!(TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..1,
            selection,
            true,
            false,
            capabilities,
        )
        .is_none());
        assert!(TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..99,
            selection,
            true,
            false,
            capabilities,
        )
        .is_none());
        assert!(TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..document.len(),
            DocumentSelection::new(0, 1),
            true,
            false,
            capabilities,
        )
        .is_none());
    }

    #[test]
    fn revision_wraps_and_capability_builders_are_independent() {
        let revision = TextStoreRevision::new(u64::MAX);
        assert_eq!(revision.next(), TextStoreRevision::new(0));
        let capabilities = TextStoreCapabilities::NONE
            .with_surrounding_text(true)
            .with_selection(true)
            .with_caret_rect(true);
        assert!(capabilities.surrounding_text);
        assert!(capabilities.selection);
        assert!(capabilities.caret_rect);
        assert!(!capabilities.delete_surrounding_text);
    }
}
