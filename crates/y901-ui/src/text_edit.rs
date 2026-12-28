//! 可复用的文本编辑会话语义。
//!
//! [`TextEdit`] 不拥有正文：它借用 [`TextBuffer`] 和 [`Composition`]，把
//! “替换选区、删除、撤销、组合输入提交、剪贴板命令”编排成统一结果。控件仍
//! 负责单行过滤、视觉几何、矩形选区和平台输入策略；这里只提供与布局无关、
//! 可在无头测试中复用的编辑契约。

use crate::clipboard::Clipboard;
use crate::text::{Composition, CompositionAttributeRange, CompositionClauseRange, TextBuffer};
use std::ops::Range;

/// 正文选区（UTF-8 字节偏移，保留 anchor/focus 方向）。
///
/// 这是只读值对象；应用时仍通过 [`TextEdit::set_selection`] 吸附到当前文本的
/// 字素簇边界，避免把过期区间直接写进缓冲区。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DocumentSelection {
    anchor: usize,
    cursor: usize,
}

impl DocumentSelection {
    /// 用锚点与光标建立选区值；折叠时两者相等。
    pub const fn new(anchor: usize, cursor: usize) -> Self {
        Self { anchor, cursor }
    }

    /// 选区锚点（Shift 扩展时保持不动的一端）。
    pub const fn anchor(self) -> usize {
        self.anchor
    }

    /// 光标（活动端）。
    pub const fn cursor(self) -> usize {
        self.cursor
    }

    /// 是否折叠为单点光标。
    pub const fn is_collapsed(self) -> bool {
        self.anchor == self.cursor
    }

    /// 规范化后的 `[start, end)` 区间。
    pub fn range(self) -> (usize, usize) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    /// 两端是否都是 `text` 的合法 UTF-8 与扩展字素簇边界。
    pub fn is_valid_for(self, text: &str) -> bool {
        text.is_char_boundary(self.anchor)
            && text.is_char_boundary(self.cursor)
            && crate::cluster::snap(text, self.anchor) == self.anchor
            && crate::cluster::snap(text, self.cursor) == self.cursor
    }
}

/// 一次编辑会话操作的观察结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditOutcome {
    handled: bool,
    text_changed: bool,
    selection_changed: bool,
    history_changed: bool,
}

impl EditOutcome {
    fn new(
        handled: bool,
        text_changed: bool,
        selection_changed: bool,
        history_changed: bool,
    ) -> Self {
        Self {
            handled,
            text_changed,
            selection_changed,
            history_changed,
        }
    }

    /// 操作是否被模型接受（即使最终是 no-op，也由具体方法定义）。
    pub const fn handled(self) -> bool {
        self.handled
    }

    /// 正文内容是否改变。
    pub const fn text_changed(self) -> bool {
        self.text_changed
    }

    /// 正文选区是否改变。
    pub const fn selection_changed(self) -> bool {
        self.selection_changed
    }

    /// 可观察的撤销/重做栈是否改变。
    pub const fn history_changed(self) -> bool {
        self.history_changed
    }
}

#[derive(Clone, Copy)]
struct State {
    anchor: usize,
    cursor: usize,
    undo_depth: usize,
    can_redo: bool,
}

impl State {
    fn capture(buffer: &TextBuffer) -> Self {
        Self {
            anchor: buffer.anchor(),
            cursor: buffer.cursor(),
            undo_depth: buffer.undo_depth(),
            can_redo: buffer.can_redo(),
        }
    }
}

/// 借用正文和组合态的编辑会话。
///
/// 会话不保存第二份正文，也不拥有剪贴板。这样撤销历史、预编辑和选区仍只有
/// 一个事实来源，控件可以逐步迁移到本 API 而不改变状态快照格式。
pub struct TextEdit<'a> {
    buffer: &'a mut TextBuffer,
    composition: &'a mut Composition,
}

impl<'a> TextEdit<'a> {
    /// 借用正文与组合态建立会话。
    pub fn new(buffer: &'a mut TextBuffer, composition: &'a mut Composition) -> Self {
        Self {
            buffer,
            composition,
        }
    }

    /// 只读正文。
    pub fn buffer(&self) -> &TextBuffer {
        self.buffer
    }

    /// 只读组合态。
    pub fn composition(&self) -> &Composition {
        self.composition
    }

    /// 当前正文选区。
    pub fn selection(&self) -> DocumentSelection {
        DocumentSelection::new(self.buffer.anchor(), self.buffer.cursor())
    }

    /// 设置正文选区；非法/过期偏移由 [`TextBuffer`] 吸附到字素簇边界。
    pub fn set_selection(&mut self, selection: DocumentSelection) -> EditOutcome {
        let before = State::capture(self.buffer);
        self.buffer
            .set_selection(selection.anchor(), selection.cursor());
        self.outcome(before, false)
    }

    /// 全选正文。
    pub fn select_all(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        self.buffer.select_all();
        self.outcome(before, false)
    }

    /// 在选区处插入文本（无选区时在光标处插入）。
    ///
    /// 普通输入使用打字合并规则；粘贴等需要独立撤销步骤的调用方使用
    /// [`TextEdit::paste`] 或显式事务。
    pub fn insert(&mut self, text: &str) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.insert_str(text);
        self.outcome(before, text_changed)
    }

    /// 用完整外部文本替换正文，并把选区恢复到给定位置。
    pub fn replace_text(
        &mut self,
        text: impl Into<String>,
        anchor: usize,
        cursor: usize,
    ) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.replace_text(text, anchor, cursor);
        self.outcome(before, text_changed)
    }

    /// 删除当前位置之前的字素簇，或删除整个选区。
    pub fn backspace(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.backspace();
        self.outcome(before, text_changed)
    }

    /// 删除当前位置之后的字素簇，或删除整个选区。
    pub fn delete_forward(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.delete_forward();
        self.outcome(before, text_changed)
    }

    /// 删除完整文档中的指定绝对字节区间，并形成一个独立撤销步骤。
    ///
    /// 活动组合态下 fail closed：返回未处理结果且不改变正文。区间必须落
    /// 在 UTF-8 与字素簇边界；具体失败条件见 [`TextBuffer::delete_range`]。
    pub fn delete_absolute_range(&mut self, range: Range<usize>) -> EditOutcome {
        if self.composition.is_active() {
            return EditOutcome::default();
        }
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.delete_range(range);
        self.outcome(before, text_changed)
    }

    /// 替换完整文档中的指定绝对字节区间，并形成一个独立撤销步骤。
    ///
    /// 活动组合态下 fail closed：返回未处理结果且不改变正文。区间必须落在
    /// UTF-8 与字素簇边界，空区间表示插入，空替换串表示删除；成功时文本、
    /// 光标或选区变化都体现在同一个 [`EditOutcome`] 中。
    pub fn replace_absolute_range(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> EditOutcome {
        if self.composition.is_active() {
            return EditOutcome::default();
        }
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.replace_range(range, replacement);
        self.outcome(before, text_changed)
    }

    /// 按词删除光标前内容，或删除整个选区。
    pub fn delete_word_left(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.delete_word_left();
        self.outcome(before, text_changed)
    }

    /// 按词删除光标后内容，或删除整个选区。
    pub fn delete_word_right(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.delete_word_right();
        self.outcome(before, text_changed)
    }

    /// 撤销一步正文编辑。
    pub fn undo(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.undo();
        self.outcome(before, text_changed)
    }

    /// 重做一步正文编辑。
    pub fn redo(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.redo();
        self.outcome(before, text_changed)
    }

    /// 开启事务；嵌套开启由 [`TextBuffer`] 合并为最外层一步撤销。
    pub fn begin_transaction(&mut self) {
        self.buffer.begin_transaction();
    }

    /// 提交事务并返回可观察结果。
    pub fn commit_transaction(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.commit_transaction();
        self.outcome(before, text_changed)
    }

    /// 中止事务并回滚正文、光标与选区。
    pub fn abort_transaction(&mut self) -> EditOutcome {
        let before = State::capture(self.buffer);
        let had_changes = self.buffer.transaction_was_modified();
        let changed = self.buffer.abort_transaction();
        self.outcome(before, changed && had_changes)
    }

    /// 复制当前选区；无选区时不访问剪贴板。
    pub fn copy(&self, clipboard: &mut dyn Clipboard) -> EditOutcome {
        let Some(text) = self.buffer.selected_text() else {
            return EditOutcome::default();
        };
        clipboard.set(text);
        EditOutcome::new(true, false, false, false)
    }

    /// 剪切当前选区；文本删除形成一个独立撤销步骤。
    pub fn cut(&mut self, clipboard: &mut dyn Clipboard) -> EditOutcome {
        let Some(text) = self.buffer.selected_text().map(str::to_owned) else {
            return EditOutcome::default();
        };
        clipboard.set(&text);
        let before = State::capture(self.buffer);
        let text_changed = self.buffer.delete_selection();
        self.outcome(before, text_changed)
    }

    /// 粘贴剪贴板文本；整次粘贴合并为一个撤销步骤。
    pub fn paste(&mut self, clipboard: &mut dyn Clipboard) -> EditOutcome {
        let Some(text) = clipboard.get().filter(|text| !text.is_empty()) else {
            return EditOutcome::default();
        };
        let before = State::capture(self.buffer);
        self.buffer.begin_transaction();
        let text_changed = self.buffer.insert_str(&text);
        self.buffer.commit_transaction();
        self.outcome(before, text_changed)
    }

    /// 开始或替换组合输入；正文与正文撤销历史保持不变。
    pub fn set_composition(
        &mut self,
        text: impl Into<String>,
        selection: Option<(usize, usize)>,
        cursor: Option<usize>,
    ) -> bool {
        self.composition.set(text, selection, cursor)
    }

    /// 以完整快照开始或替换组合输入，并附带属性/子句区间。
    ///
    /// 元数据端点由 [`Composition`] 按新文本钳制、吸附到 UAX #29 字素边界并
    /// 规范化。`text` 为空时清除整个组合态并返回 `false`。正文、选区与撤销
    /// 历史保持不变。
    pub fn set_composition_with_metadata(
        &mut self,
        text: impl Into<String>,
        selection: Option<(usize, usize)>,
        cursor: Option<usize>,
        attributes: impl IntoIterator<Item = CompositionAttributeRange>,
        clauses: impl IntoIterator<Item = CompositionClauseRange>,
    ) -> bool {
        self.composition
            .set_with_metadata(text, selection, cursor, attributes, clauses)
    }

    /// 更新组合输入并复用未显式给出的旧选区/光标。
    pub fn update_composition(
        &mut self,
        text: impl Into<String>,
        selection: Option<(usize, usize)>,
        cursor: Option<usize>,
    ) -> bool {
        self.composition.update(text, selection, cursor)
    }

    /// 取消组合输入；正文不变。
    pub fn cancel_composition(&mut self) -> bool {
        self.composition.clear()
    }

    /// 提交组合输入：替换正文选区并形成一个独立撤销步骤。
    pub fn commit_composition(&mut self) -> EditOutcome {
        if !self.composition.is_active() {
            return EditOutcome::default();
        }
        let text = self.composition.text().to_owned();
        let before = State::capture(self.buffer);
        self.buffer.begin_transaction();
        let text_changed = self.buffer.insert_str(&text);
        self.buffer.commit_transaction();
        self.composition.clear();
        let outcome = self.outcome(before, text_changed);
        EditOutcome::new(
            true,
            outcome.text_changed(),
            outcome.selection_changed(),
            outcome.history_changed(),
        )
    }

    fn outcome(&self, before: State, text_changed: bool) -> EditOutcome {
        let after = State::capture(self.buffer);
        let selection_changed = before.anchor != after.anchor || before.cursor != after.cursor;
        let history_changed =
            before.undo_depth != after.undo_depth || before.can_redo != after.can_redo;
        EditOutcome::new(
            text_changed || selection_changed || history_changed,
            text_changed,
            selection_changed,
            history_changed,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::MemoryClipboard;
    use crate::text::CompositionAttribute;

    fn edit<'a>(buffer: &'a mut TextBuffer, composition: &'a mut Composition) -> TextEdit<'a> {
        TextEdit::new(buffer, composition)
    }

    #[test]
    fn selection_replacement_is_one_undo_step_and_restores_direction() {
        let mut buffer = TextBuffer::from_text("hello");
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        session.set_selection(DocumentSelection::new(4, 1));
        assert_eq!(session.selection().range(), (1, 4));
        let outcome = session.insert("i");
        assert!(outcome.text_changed());
        assert!(outcome.selection_changed());
        assert!(outcome.history_changed());
        assert_eq!(session.buffer().text(), "hio");
        let outcome = session.undo();
        assert!(outcome.text_changed());
        assert_eq!(session.buffer().text(), "hello");
        assert_eq!(
            session.selection(),
            DocumentSelection::new(4, 1),
            "撤销必须恢复原选区方向"
        );
    }

    #[test]
    fn empty_or_noop_edit_does_not_create_history() {
        let mut buffer = TextBuffer::from_text("abc");
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        let request = DocumentSelection::new(2, 2);
        assert!(session.set_selection(request).handled());
        assert!(!session.set_selection(request).handled());
        assert!(!session.insert("").handled());
        assert_eq!(session.buffer().undo_depth(), 0);
    }

    #[test]
    fn selection_values_reject_offsets_inside_a_grapheme() {
        let text = "e\u{0301}x";
        assert!(!DocumentSelection::new(0, 1).is_valid_for(text));
        assert!(DocumentSelection::new(0, 3).is_valid_for(text));
        assert!(!DocumentSelection::new(0, 99).is_valid_for(text));

        let mut buffer = TextBuffer::from_text(text);
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        session.set_selection(DocumentSelection::new(1, 0));
        assert_eq!(session.selection().cursor(), 0);
        assert_eq!(session.selection().anchor(), 0);
    }

    #[test]
    fn paste_is_a_single_undo_step_even_when_it_crosses_selection() {
        let mut buffer = TextBuffer::from_text("abcd");
        buffer.set_selection(1, 3);
        let mut composition = Composition::empty();
        let mut clipboard = MemoryClipboard::new("XY");
        let mut session = edit(&mut buffer, &mut composition);
        let outcome = session.paste(&mut clipboard);
        assert!(outcome.text_changed());
        assert!(outcome.history_changed());
        assert_eq!(session.buffer().text(), "aXYd");
        session.undo();
        assert_eq!(session.buffer().text(), "abcd");
        assert_eq!(session.selection().range(), (1, 3));
    }

    #[test]
    fn copy_and_cut_share_the_selection_and_cut_is_undoable() {
        let mut buffer = TextBuffer::from_text("alpha beta");
        buffer.set_selection(6, 10);
        let mut composition = Composition::empty();
        let mut clipboard = MemoryClipboard::default();
        let mut session = edit(&mut buffer, &mut composition);
        let copied = session.copy(&mut clipboard);
        assert!(copied.handled());
        assert!(!copied.text_changed());
        assert_eq!(clipboard.text(), "beta");
        assert_eq!(session.buffer().text(), "alpha beta");

        let cut = session.cut(&mut clipboard);
        assert!(cut.text_changed());
        assert!(cut.history_changed());
        assert_eq!(session.buffer().text(), "alpha ");
        session.undo();
        assert_eq!(session.buffer().text(), "alpha beta");
    }

    #[test]
    fn composition_is_separate_until_commit_then_one_undo_step() {
        let mut buffer = TextBuffer::from_text("A");
        buffer.set_cursor(1);
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        assert!(session.set_composition("に", None, Some("に".len())));
        assert_eq!(session.buffer().text(), "A");
        assert_eq!(session.buffer().undo_depth(), 0);
        assert_eq!(session.composition().text(), "に");

        let outcome = session.commit_composition();
        assert!(outcome.text_changed());
        assert!(outcome.history_changed());
        assert_eq!(session.buffer().text(), "Aに");
        assert!(!session.composition().is_active());
        session.undo();
        assert_eq!(session.buffer().text(), "A");
    }

    #[test]
    fn composition_snapshot_preserves_normalized_metadata_without_touching_document() {
        let mut buffer = TextBuffer::from_text("A");
        buffer.set_cursor(1);
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);

        assert!(session.set_composition_with_metadata(
            "e\u{0301}x",
            Some((0, 3)),
            Some(3),
            [
                CompositionAttributeRange {
                    start: 1,
                    end: 4,
                    attribute: CompositionAttribute::Background(0x11_22_33),
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: CompositionAttribute::Underline,
                },
            ],
            [CompositionClauseRange { start: 0, end: 3 }],
        ));
        assert_eq!(session.buffer().text(), "A");
        assert_eq!(session.buffer().undo_depth(), 0);
        assert_eq!(session.composition().text(), "e\u{0301}x");
        assert_eq!(session.composition().selection(), Some((0, 3)));
        assert_eq!(session.composition().cursor(), Some(3));
        assert_eq!(
            session.composition().attributes(),
            &[
                CompositionAttributeRange {
                    start: 0,
                    end: 4,
                    attribute: CompositionAttribute::Background(0x11_22_33),
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: CompositionAttribute::Underline,
                },
            ],
            "落在字素内部的端点必须吸附后再随完整快照保留"
        );
        assert_eq!(
            session.composition().clauses(),
            &[CompositionClauseRange { start: 0, end: 3 }]
        );

        assert!(session.update_composition("e\u{0301}xy", None, None));
        assert_eq!(session.composition().selection(), Some((0, 3)));
        assert_eq!(session.composition().cursor(), Some(3));
        assert!(session.composition().attributes().is_empty());
        assert!(session.composition().clauses().is_empty());

        assert!(!session.set_composition_with_metadata(
            "",
            Some((0, 0)),
            Some(0),
            [CompositionAttributeRange {
                start: 0,
                end: 4,
                attribute: CompositionAttribute::InputError,
            }],
            [CompositionClauseRange { start: 0, end: 4 }],
        ));
        assert!(!session.composition().is_active());
        assert_eq!(session.buffer().text(), "A");
    }

    #[test]
    fn transaction_abort_rolls_back_text_and_selection() {
        let mut buffer = TextBuffer::from_text("abc");
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        session.begin_transaction();
        session.insert("X");
        session.insert("Y");
        assert_eq!(session.buffer().text(), "abcXY");
        let outcome = session.abort_transaction();
        assert!(outcome.text_changed());
        assert_eq!(session.buffer().text(), "abc");
        assert_eq!(session.selection(), DocumentSelection::new(3, 3));
        assert_eq!(session.buffer().undo_depth(), 0);
    }

    #[test]
    fn delete_absolute_range_is_atomic_and_fails_closed_during_composition() {
        let mut buffer = TextBuffer::from_text("a中b");
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        let outcome = session.delete_absolute_range(1..4);
        assert!(outcome.handled());
        assert!(outcome.text_changed());
        assert_eq!(session.buffer().text(), "ab");
        assert_eq!(
            session.selection(),
            DocumentSelection::new(2, 2),
            "a caret after the deleted range shifts left and stays collapsed"
        );
        assert_eq!(session.buffer().undo_depth(), 1);

        assert!(session.set_composition("ni", None, None));
        let before = session.buffer().text().to_owned();
        let ignored = session.delete_absolute_range(0..1);
        assert!(!ignored.handled());
        assert_eq!(session.buffer().text(), before);
        assert_eq!(session.buffer().undo_depth(), 1);
    }

    #[test]
    fn replace_absolute_range_is_atomic_and_fails_closed_during_composition() {
        let mut buffer = TextBuffer::from_text("a中b");
        let mut composition = Composition::empty();
        let mut session = edit(&mut buffer, &mut composition);
        let outcome = session.replace_absolute_range(1..4, "文x");
        assert!(outcome.handled());
        assert!(outcome.text_changed());
        assert_eq!(session.buffer().text(), "a文xb");
        assert_eq!(session.selection(), DocumentSelection::new(6, 6));
        assert_eq!(session.buffer().undo_depth(), 1);

        assert!(session.set_composition("ni", None, None));
        let before = session.buffer().text().to_owned();
        let ignored = session.replace_absolute_range(0..1, "x");
        assert!(!ignored.handled());
        assert_eq!(session.buffer().text(), before);
        assert_eq!(session.buffer().undo_depth(), 1);
    }
}
