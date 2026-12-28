//! IME 周围文本（surrounding text）、选区与删除事务契约。
//!
//! 这些类型只表达**已经通过校验的文档快照**，不包含平台协议、UTF-16/IBus
//! 索引等协议细节。平台适配器负责把协议参数转换为本模型中的 UTF-8 字节
//! 偏移；任何越界、非字素边界、活动组合态或不完整窗口都必须返回 `None`，
//! 不得裁剪或猜测。
//!
//! [`TextStoreDeleteRequest`] 只携带经过校验的绝对字节区间、修订号与平台
//! 世代，不携带正文。控件必须在当前修订号、选区与正文边界全部匹配时才执行
//! 删除；过期或无法证明安全的请求必须忽略。

use std::ops::Range;
use std::sync::Arc;

use crate::text::MAX_TEXT_LEN;
use crate::text_edit::DocumentSelection;

/// 文本存储的单调修订号。
///
/// 调用方每次改变已提交正文、选区或已提交编辑历史时递增。瞬时 preedit
/// 生命周期（开始、更新、取消）不推进修订号：平台在组合开始前缓存的快照
/// 在组合期间仍可被删除事务校验；过期快照不得写回。控件仍会在活动组合态
/// 对新的 surrounding-text 查询 fail closed。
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
    /// 平台支持按请求删除周围文本；写回仍须通过
    /// [`TextStoreDeleteRequest`] 的修订号、世代与字素边界校验。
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
/// `None`。平台在组合开始前捕获的快照可在组合期间继续作为删除事务的绑定
/// 上下文，但必须通过修订号、折叠选区与正文边界的完整校验。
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

/// 平台 IME 发起的一次周围文本删除事务。
///
/// 区间是完整文档中的 UTF-8 字节半开区间 `[start, end)`。请求在构造时已经
/// 绑定快照修订号、折叠光标位置与平台世代；控件执行前还必须用
/// [`TextStoreDeleteRequest::matches_buffer`] 再次核对当前正文与选区。活动
/// 组合态不会仅因 preedit 变化而使修订号失效；匹配成功后控件可在同一事务
/// 中取消 preedit 并删除已提交正文。任何不匹配都表示请求过期或跨越了未知
/// 编辑，必须 fail closed。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextStoreDeleteRequest {
    revision: TextStoreRevision,
    epoch: u64,
    cursor: usize,
    start: usize,
    end: usize,
    document_len: usize,
}

impl TextStoreDeleteRequest {
    /// 由 Wayland `delete_surrounding_text` 的 UTF-8 字节参数构造请求。
    ///
    /// `before_bytes` 从折叠光标向前计，`after_bytes` 从光标向后计。快照必须
    /// 可编辑、同时声明 surrounding-text 与删除能力、选区必须折叠，且两端
    /// 必须落在同一只读窗口内并处于 UAX #29 字素边界；否则返回 `None`。
    pub fn from_wayland(
        snapshot: &TextStoreSnapshot,
        epoch: u64,
        before_bytes: u32,
        after_bytes: u32,
    ) -> Option<Self> {
        Self::preflight(snapshot)?;
        if before_bytes == 0 && after_bytes == 0 {
            return None;
        }
        let cursor = snapshot.selection().cursor();
        let before = usize::try_from(before_bytes).ok()?;
        let after = usize::try_from(after_bytes).ok()?;
        let start = cursor.checked_sub(before)?;
        let end = cursor.checked_add(after)?;
        Self::from_document_range(snapshot, epoch, start, end)
    }

    /// 由 IBus `DeleteSurroundingText(offset, n_chars)` 参数构造请求。
    ///
    /// IBus 的 `offset_chars` 与 `count_chars` 均以 Unicode scalar 计：删除
    /// 区间始于 `cursor_chars + offset_chars`，长度为 `count_chars`。转换在
    /// 只读窗口内使用 checked arithmetic 完成，并拒绝跨越字素边界的区间。
    pub fn from_ibus(
        snapshot: &TextStoreSnapshot,
        epoch: u64,
        offset_chars: i32,
        count_chars: u32,
    ) -> Option<Self> {
        Self::preflight(snapshot)?;
        if count_chars == 0 {
            return None;
        }
        let window_text = snapshot.text();
        let cursor_local = snapshot
            .selection()
            .cursor()
            .checked_sub(snapshot.window_start())?;
        if cursor_local > window_text.len() || !window_text.is_char_boundary(cursor_local) {
            return None;
        }
        let cursor_chars = i64::try_from(window_text[..cursor_local].chars().count()).ok()?;
        let start_chars = cursor_chars.checked_add(i64::from(offset_chars))?;
        let end_chars = start_chars.checked_add(i64::from(count_chars))?;
        if start_chars < 0 || end_chars <= start_chars {
            return None;
        }
        let start_local = ibus_char_to_byte(window_text, usize::try_from(start_chars).ok()?)?;
        let end_local = ibus_char_to_byte(window_text, usize::try_from(end_chars).ok()?)?;
        let start = snapshot.window_start().checked_add(start_local)?;
        let end = snapshot.window_start().checked_add(end_local)?;
        Self::from_document_range(snapshot, epoch, start, end)
    }

    /// 请求绑定的文本存储修订号。
    pub const fn revision(&self) -> TextStoreRevision {
        self.revision
    }

    /// 平台 IME 事实源的单调世代；`0` 表示该后端不区分世代。
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 发起请求时的折叠光标（完整文档 UTF-8 字节偏移）。
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// 要删除的完整文档字节区间。
    pub const fn range(&self) -> Range<usize> {
        self.start..self.end
    }

    /// 区间起点（含）。
    pub const fn start(&self) -> usize {
        self.start
    }

    /// 区间终点（不含）。
    pub const fn end(&self) -> usize {
        self.end
    }

    /// 请求是否仍与给定正文修订号、正文与选区一致。
    ///
    /// 这是控件执行写回前的最后一道 fail-closed 校验。除修订号与折叠光标
    /// 必须一致外，还会重新核对文档长度、UTF-8 与字素边界，避免损坏的
    /// 修订号实现或跨控件投递把删除作用到错误文本上。
    pub fn matches_buffer(
        &self,
        revision: TextStoreRevision,
        text: &str,
        selection: DocumentSelection,
    ) -> bool {
        self.revision == revision
            && self.document_len == text.len()
            && selection.is_collapsed()
            && selection.cursor() == self.cursor
            && self.start < self.end
            && self.end <= text.len()
            && boundary_valid(text, self.cursor)
            && boundary_valid(text, self.start)
            && boundary_valid(text, self.end)
    }

    fn preflight(snapshot: &TextStoreSnapshot) -> Option<()> {
        let capabilities = snapshot.capabilities();
        if !snapshot.is_editable()
            || !capabilities.surrounding_text
            || !capabilities.delete_surrounding_text
            || !snapshot.selection().is_collapsed()
        {
            return None;
        }
        Some(())
    }

    fn from_document_range(
        snapshot: &TextStoreSnapshot,
        epoch: u64,
        start: usize,
        end: usize,
    ) -> Option<Self> {
        let window = snapshot.window_start()..snapshot.window_end();
        let cursor = snapshot.selection().cursor();
        if start >= end
            || start < window.start
            || end > window.end
            || cursor < window.start
            || cursor > window.end
        {
            return None;
        }
        let text = snapshot.text();
        let local = |offset: usize| offset.checked_sub(snapshot.window_start());
        if !boundary_valid(text, local(cursor)?)
            || !boundary_valid(text, local(start)?)
            || !boundary_valid(text, local(end)?)
        {
            return None;
        }
        Some(Self {
            revision: snapshot.revision(),
            epoch,
            cursor,
            start,
            end,
            document_len: snapshot.document_len(),
        })
    }
}

/// 平台 IME 发起的一次原子文本区间替换事务。
///
/// 与 [`TextStoreDeleteRequest`] 一样，请求绑定快照修订号、完整文档长度、
/// 捕获时选区与平台世代；但替换允许非折叠选区、空区间插入、空串删除以及
/// 任意位于只读窗口内的合法区间。请求不拥有平台协议索引，所有偏移都是完整
/// 文档中的 UTF-8 字节半开区间。
///
/// 控件执行前必须用 [`TextStoreReplaceRequest::matches_buffer`] 核对当前
/// 修订号、正文长度与选区仍与快照完全一致；不一致时 fail closed。替换文本
/// 只保留长度用于诊断展示，不应写入普通事件轨迹。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextStoreReplaceRequest {
    revision: TextStoreRevision,
    epoch: u64,
    selection: DocumentSelection,
    start: usize,
    end: usize,
    document_len: usize,
    replacement: Arc<str>,
}

impl TextStoreReplaceRequest {
    /// 由只读文本存储快照构造一次替换请求。
    ///
    /// 快照必须对应可编辑正文并声明 surrounding-text 能力；区间必须位于快照
    /// 窗口内且两端处于 UTF-8 与 UAX #29 字素簇边界。允许 `start == end`
    /// 的空区间插入与空替换串删除；替换后的全文长度超过
    /// [`MAX_TEXT_LEN`] 时返回 `None`。
    pub fn from_snapshot(
        snapshot: &TextStoreSnapshot,
        epoch: u64,
        range: Range<usize>,
        replacement: impl Into<Arc<str>>,
    ) -> Option<Self> {
        if !snapshot.is_editable() || !snapshot.capabilities().surrounding_text {
            return None;
        }
        let (start, end) = (range.start, range.end);
        if start > end || start < snapshot.window_start() || end > snapshot.window_end() {
            return None;
        }
        let local_start = start.checked_sub(snapshot.window_start())?;
        let local_end = end.checked_sub(snapshot.window_start())?;
        if !boundary_valid(snapshot.text(), local_start)
            || !boundary_valid(snapshot.text(), local_end)
        {
            return None;
        }
        let replacement = replacement.into();
        let removed = end.checked_sub(start)?;
        let new_len = snapshot
            .document_len()
            .checked_sub(removed)?
            .checked_add(replacement.len())?;
        if new_len > MAX_TEXT_LEN {
            return None;
        }
        Some(Self {
            revision: snapshot.revision(),
            epoch,
            selection: snapshot.selection(),
            start,
            end,
            document_len: snapshot.document_len(),
            replacement,
        })
    }

    /// 请求绑定的文本存储修订号。
    pub const fn revision(&self) -> TextStoreRevision {
        self.revision
    }

    /// 平台 IME 事实源的单调世代；`0` 表示该后端不区分世代。
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 构造请求时绑定的正文选区（保留方向与折叠状态）。
    pub const fn selection(&self) -> DocumentSelection {
        self.selection
    }

    /// 要替换的完整文档 UTF-8 字节半开区间。
    pub const fn range(&self) -> Range<usize> {
        self.start..self.end
    }

    /// 区间起点（含）。
    pub const fn start(&self) -> usize {
        self.start
    }

    /// 区间终点（不含）。
    pub const fn end(&self) -> usize {
        self.end
    }

    /// 替换后的正文；调用方不得把该值写入脱敏日志或诊断轨迹。
    pub fn replacement(&self) -> &str {
        &self.replacement
    }

    /// 替换文本长度（UTF-8 字节），供脱敏诊断使用。
    pub fn replacement_len(&self) -> usize {
        self.replacement.len()
    }

    /// 请求是否仍与给定修订号、正文与选区完全一致。
    ///
    /// 这是控件执行写回前的最后一道 fail-closed 校验；除 revision、正文长度
    /// 与选区（含方向）一致外，还会重新核对区间边界以及替换后长度上限。
    pub fn matches_buffer(
        &self,
        revision: TextStoreRevision,
        text: &str,
        selection: DocumentSelection,
    ) -> bool {
        if self.revision != revision
            || self.document_len != text.len()
            || selection != self.selection
            || self.start > self.end
            || self.end > text.len()
            || !selection.is_valid_for(text)
            || !boundary_valid(text, self.start)
            || !boundary_valid(text, self.end)
        {
            return false;
        }
        text.len()
            .checked_sub(self.end - self.start)
            .and_then(|len| len.checked_add(self.replacement.len()))
            .is_some_and(|len| len <= MAX_TEXT_LEN)
    }
}

fn boundary_valid(text: &str, local: usize) -> bool {
    local <= text.len()
        && text.is_char_boundary(local)
        && crate::cluster::snap(text, local) == local
}

fn ibus_char_to_byte(text: &str, char_index: usize) -> Option<usize> {
    if char_index == 0 {
        return Some(0);
    }
    let mut index = 0usize;
    for (byte, _) in text.char_indices() {
        if index == char_index {
            return Some(byte);
        }
        index += 1;
    }
    (index == char_index).then_some(text.len())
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

    fn writable_snapshot(document: &str, cursor: usize) -> TextStoreSnapshot {
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        TextStoreSnapshot::capture(
            TextStoreRevision::new(41),
            document,
            0..document.len(),
            DocumentSelection::new(cursor, cursor),
            true,
            false,
            capabilities,
        )
        .expect("test snapshot must be valid")
    }

    #[test]
    fn wayland_delete_request_uses_utf8_bytes_and_fails_closed_on_cluster_splits() {
        let document = "a中e\u{0301}z";
        let cursor = document.find('e').expect("cursor before e");
        let snapshot = writable_snapshot(document, cursor);

        let request = TextStoreDeleteRequest::from_wayland(&snapshot, 9, 4, 0)
            .expect("a中 lies completely before the caret");
        assert_eq!(request.revision(), TextStoreRevision::new(41));
        assert_eq!(request.epoch(), 9);
        assert_eq!(request.cursor(), cursor);
        assert_eq!(request.range(), 0..4);
        assert!(request.matches_buffer(snapshot.revision(), document, snapshot.selection()));

        let combining = "ae\u{0301}";
        let combining_snapshot = writable_snapshot(combining, combining.len());
        assert!(
            TextStoreDeleteRequest::from_wayland(&combining_snapshot, 9, 1, 0).is_none(),
            "cutting inside e+combining acute must fail closed"
        );
        assert!(TextStoreDeleteRequest::from_wayland(&snapshot, 9, 0, 0).is_none());
        assert!(TextStoreDeleteRequest::from_wayland(&snapshot, 9, 99, 0).is_none());
        assert!(
            TextStoreDeleteRequest::from_wayland(&snapshot, 9, 0, 2).is_none(),
            "deleting beyond the validated window must fail closed"
        );
    }

    #[test]
    fn delete_request_requires_writable_capable_collapsed_snapshot() {
        let document = "ab";
        let read_only = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..2,
            DocumentSelection::new(2, 2),
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING,
        )
        .unwrap();
        assert!(TextStoreDeleteRequest::from_wayland(&read_only, 0, 1, 0).is_none());

        let selected = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..2,
            DocumentSelection::new(0, 2),
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true),
        )
        .unwrap();
        assert!(TextStoreDeleteRequest::from_wayland(&selected, 0, 1, 0).is_none());

        let immutable = TextStoreSnapshot::capture(
            TextStoreRevision::new(1),
            document,
            0..2,
            DocumentSelection::new(2, 2),
            false,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true),
        )
        .unwrap();
        assert!(TextStoreDeleteRequest::from_wayland(&immutable, 0, 1, 0).is_none());
    }

    #[test]
    fn ibus_delete_converts_scalar_offsets_with_checked_arithmetic() {
        let document = "中a好";
        let cursor = document.find('好').expect("cursor before 好");
        let snapshot = writable_snapshot(document, cursor);

        let before = TextStoreDeleteRequest::from_ibus(&snapshot, 3, -2, 2)
            .expect("-2 scalars starts at 中 and removes 中a");
        assert_eq!(before.range(), 0..4);
        assert_eq!(before.cursor(), cursor);

        let after_document = "a中b";
        let after_snapshot = writable_snapshot(after_document, 0);
        let after = TextStoreDeleteRequest::from_ibus(&after_snapshot, 3, 1, 1)
            .expect("positive offset deletes the scalar after 中");
        assert_eq!(after.range(), 1..4);
        assert_eq!(after.cursor(), 0);

        assert!(TextStoreDeleteRequest::from_ibus(&snapshot, 3, 0, 0).is_none());
        assert!(TextStoreDeleteRequest::from_ibus(&snapshot, 3, i32::MIN, 1).is_none());
        assert!(TextStoreDeleteRequest::from_ibus(&snapshot, 3, 0, u32::MAX).is_none());

        let combining = "e\u{0301}x";
        let combining_snapshot = writable_snapshot(combining, 3);
        assert!(
            TextStoreDeleteRequest::from_ibus(&combining_snapshot, 0, -1, 1).is_none(),
            "IBus scalar indices must still be promoted to grapheme boundaries"
        );
    }

    #[test]
    fn delete_request_rejects_stale_revision_or_changed_selection() {
        let document = "abc";
        let snapshot = writable_snapshot(document, 2);
        let request = TextStoreDeleteRequest::from_wayland(&snapshot, 0, 1, 0).unwrap();

        assert!(request.matches_buffer(
            snapshot.revision(),
            document,
            DocumentSelection::new(2, 2)
        ));
        assert!(!request.matches_buffer(
            TextStoreRevision::new(42),
            document,
            DocumentSelection::new(2, 2)
        ));
        assert!(!request.matches_buffer(
            snapshot.revision(),
            document,
            DocumentSelection::new(1, 2)
        ));
        assert!(!request.matches_buffer(snapshot.revision(), "ab", DocumentSelection::new(2, 2)));
    }

    #[test]
    fn replace_request_accepts_bounded_insert_delete_and_selected_replacement() {
        let document = "a中e\u{0301}z";
        let selected = DocumentSelection::new(1, 4);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(9),
            document,
            0..document.len(),
            selected,
            true,
            false,
            capabilities,
        )
        .unwrap();

        let replace = TextStoreReplaceRequest::from_snapshot(&snapshot, 12, 1..4, "文")
            .expect("selected CJK scalar is replaceable");
        assert_eq!(replace.revision(), snapshot.revision());
        assert_eq!(replace.epoch(), 12);
        assert_eq!(replace.selection(), selected);
        assert_eq!(replace.range(), 1..4);
        assert_eq!(replace.replacement(), "文");
        assert_eq!(replace.replacement_len(), 3);
        assert!(replace.matches_buffer(snapshot.revision(), document, selected));

        let insert = TextStoreReplaceRequest::from_snapshot(&snapshot, 12, 1..1, "x")
            .expect("zero-length insertion is supported");
        assert_eq!(insert.range(), 1..1);
        let delete = TextStoreReplaceRequest::from_snapshot(&snapshot, 12, 1..4, "")
            .expect("empty replacement deletes a valid range");
        assert!(delete.replacement().is_empty());
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn replace_request_rejects_invalid_ranges_snapshots_and_stale_buffers() {
        let document = "a中e\u{0301}z";
        let selection = DocumentSelection::new(7, 4);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let snapshot = TextStoreSnapshot::capture(
            TextStoreRevision::new(3),
            document,
            0..document.len(),
            selection,
            true,
            false,
            capabilities,
        )
        .unwrap();
        assert!(TextStoreReplaceRequest::from_snapshot(&snapshot, 0, 1..2, "x").is_none());
        assert!(TextStoreReplaceRequest::from_snapshot(&snapshot, 0, 5..4, "x").is_none());
        assert!(TextStoreReplaceRequest::from_snapshot(&snapshot, 0, 4..5, "x").is_none());
        assert!(TextStoreReplaceRequest::from_snapshot(
            &snapshot,
            0,
            4..4,
            "x".repeat(MAX_TEXT_LEN)
        )
        .is_none());

        let read_only = TextStoreSnapshot::capture(
            TextStoreRevision::new(3),
            document,
            0..document.len(),
            selection,
            false,
            false,
            capabilities,
        )
        .unwrap();
        assert!(TextStoreReplaceRequest::from_snapshot(&read_only, 0, 0..1, "x").is_none());

        let request = TextStoreReplaceRequest::from_snapshot(&snapshot, 0, 4..7, "y").unwrap();
        assert!(request.matches_buffer(snapshot.revision(), document, selection));
        assert!(!request.matches_buffer(TextStoreRevision::new(4), document, selection));
        assert!(!request.matches_buffer(
            snapshot.revision(),
            document,
            DocumentSelection::new(4, 7)
        ));
        assert!(!request.matches_buffer(snapshot.revision(), "a中ez", selection));

        let bounded = TextStoreSnapshot::capture(
            TextStoreRevision::new(3),
            document,
            4..document.len(),
            DocumentSelection::new(4, 4),
            true,
            false,
            capabilities,
        )
        .unwrap();
        assert!(TextStoreReplaceRequest::from_snapshot(&bounded, 0, 0..4, "x").is_none());
        assert!(TextStoreReplaceRequest::from_snapshot(&bounded, 0, 4..7, "x").is_some());
    }
}
