//! 纯逻辑文本缓冲区：UTF-8 存储 + 光标 + 选区 + 坐标换算。
//!
//! 这一层**不涉及任何渲染**：它只知道自己有哪些字符、光标在哪个字节、
//! 以及"第 N 个字节对应多宽的 X"。字号、字形、DPI 全部由 `TextMetrics` 提供。
//!
//! 三条不变量：
//!
//! 1. `cursor` 与 `anchor` **永远落在 char 边界**上（否则 `String::insert` 会 panic）；
//! 2. `anchor == cursor` 表示"没有选区"；
//! 3. 所有编辑操作都先用选区替换，再落笔（与用户预期一致）。
//!
//! 光标移动与删除**按字素簇**（`e` + 组合重音算一个整体，见 `crate::cluster`），
//! 不按 UTF-8 字节、也不按 `char`。
//!
//! 已知限制（刻意的）：不做 bidi，不折行（折行在控件层按可视宽度做）。
//! 逻辑行边界与 [`crate::wrap::paragraph_ranges`] 使用同一组 Unicode 段落分隔符
//! （LF、CR、CRLF、U+001C..=U+001E、U+0085、U+2028、U+2029）。

use crate::color::TextStyle;
use crate::widget::TextMetrics;
use std::collections::VecDeque;
use std::ops::{ControlFlow, Range};
use unicode_segmentation::UnicodeSegmentation;
use web_time::Instant;

/// 撤销历史里最多保留多少步。
///
/// 为什么是"条数 + 总字节"双上限：只按条数限，一份 4 MB 的文本按 200 步存
/// 就是 800 MB；只按字节限，短文本会攒下几千步。两个都要。
const HISTORY_MAX_STEPS: usize = 200;
/// 撤销历史最多占多少字节（所有快照的文本副本之和）。
const HISTORY_MAX_BYTES: usize = 4 * 1024 * 1024;
/// 连续打字合并为一步的时间窗。
///
/// 超过这个间隔再按键就另起一步：用户停顿一下再打字，通常希望 Ctrl+Z
/// 撤到停顿处，而不是把整段话一次撤掉。
const TYPING_COALESCE: std::time::Duration = std::time::Duration::from_millis(700);

/// 撤销栈里的一份快照：文本 + 光标 + 锚点。
#[derive(Clone, Debug)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

/// 一次编辑的类别：决定能不能与上一步合并。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditKind {
    /// 连续输入（可合并）。
    Typing,
    /// 删除、粘贴、剪切等（不与任何东西合并）。
    Other,
}

/// 这个字符是否属于可编辑的"词"载荷。
///
/// 词边界由 UAX #29（[`UnicodeSegmentation::split_word_bounds`]）决定；
/// 本函数只用于区分含字母/数字/下划线的词段与空白/标点/emoji 分隔段。
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// 一个连续的词段或分隔段（UTF-8 字节半开区间）。
///
/// 相邻分隔段会合并，保证连续空白/标点一次跨过；相邻词段保持独立，因此
/// CJK 等按 UAX #29 逐词切分的文字不会被当成一个超长词。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WordRun {
    start: usize,
    end: usize,
    is_word: bool,
}

/// 按 UAX #29 词边界扫描分段，并把相邻非词段合并成一个分隔段。
///
/// 采用流式访问，避免在最大 16 MiB 文本上为每次按键物化全部词段。
fn visit_word_runs(
    text: &str,
    mut visit: impl FnMut(WordRun) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let mut offset = 0usize;
    let mut separator: Option<(usize, usize)> = None;
    for segment in text.split_word_bounds() {
        if segment.is_empty() {
            continue;
        }
        let start = offset;
        let end = start + segment.len();
        offset = end;
        if segment.chars().any(is_word_char) {
            if let Some((start, end)) = separator.take() {
                if visit(WordRun {
                    start,
                    end,
                    is_word: false,
                })
                .is_break()
                {
                    return ControlFlow::Break(());
                }
            }
            if visit(WordRun {
                start,
                end,
                is_word: true,
            })
            .is_break()
            {
                return ControlFlow::Break(());
            }
        } else if let Some((start, _)) = separator {
            separator = Some((start, end));
        } else {
            separator = Some((start, end));
        }
    }
    if let Some((start, end)) = separator {
        return visit(WordRun {
            start,
            end,
            is_word: false,
        });
    }
    ControlFlow::Continue(())
}

/// 文本长度上限（字节）：16 MiB。
///
/// 为什么需要：粘贴、IME 提交、RPC 注入都汇到 `insert_str`——
/// 没有上限时一次 10 MB 粘贴会让测量、布局、字形图集全部超线性变慢。
pub const MAX_TEXT_LEN: usize = 16 * 1024 * 1024;

/// 把字符串截断到 [`MAX_TEXT_LEN`] 以内，并保证停在**字素簇边界**。
///
/// 只回退到 char 边界不够：`e` + 组合重音、emoji ZWJ 序列都可能跨过上限，
/// 截在簇内部会让光标吸附到簇首、渲染出现半个簇，甚至让后续编辑把残片
/// 当成独立字符。这里用与光标移动同一套 UAX #29 边界规则回退。
fn truncate_to_max(text: &mut String) {
    if text.len() <= MAX_TEXT_LEN {
        return;
    }
    let end = crate::cluster::snap(text, MAX_TEXT_LEN);
    text.truncate(end);
}

/// 可编辑文本。
#[derive(Clone, Debug, Default)]
pub struct TextBuffer {
    text: String,
    /// 光标：字节偏移，始终在 char 边界。
    cursor: usize,
    /// 选区锚点：字节偏移。`anchor == cursor` 表示无选区。
    anchor: usize,
    /// 撤销栈（每项是"这次编辑**之前**"的状态）。
    undo: VecDeque<Snapshot>,
    /// 重做栈（撤销时压入，任何新编辑清空）。
    redo: Vec<Snapshot>,
    /// 撤销栈当前占用的文本字节数（用于 `HISTORY_MAX_BYTES` 上限）。
    undo_bytes: usize,
    /// 上一次编辑的时间与类别，用于把连续打字合并成一步。
    last_edit: Option<(Instant, EditKind)>,
    /// 嵌套编辑事务深度（0 = 不在事务中）。
    transaction_depth: u32,
    /// 事务开始时的快照；事务提交时作为**唯一**撤销步骤入栈。
    transaction_snapshot: Option<Snapshot>,
    /// 事务期间是否真的改了文本。
    transaction_modified: bool,
}

impl TextBuffer {
    /// 建立空文本编辑缓冲。
    pub fn new() -> Self {
        Self::default()
    }

    /// 用初始文本构造，光标落在末尾。
    pub fn from_text(text: impl Into<String>) -> Self {
        let mut text = text.into();
        truncate_to_max(&mut text);
        let end = text.len();
        Self {
            text,
            cursor: end,
            anchor: end,
            ..Self::default()
        }
    }

    // ---------- 只读 ----------

    /// 当前文本。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 字节长度（UTF-8）；分配缓冲时用它。
    pub fn len_bytes(&self) -> usize {
        self.text.len()
    }

    /// 字符数（不是字节数）；光标移动与选区都按字符计。
    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// 光标字节偏移。
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 选区锚点字节偏移。
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    /// 规范化选区（start <= end）；无选区返回 `None`。
    pub fn selection(&self) -> Option<(usize, usize)> {
        if self.anchor == self.cursor {
            None
        } else if self.anchor < self.cursor {
            Some((self.anchor, self.cursor))
        } else {
            Some((self.cursor, self.anchor))
        }
    }

    /// 是否存在选区；Ctrl+C 据此决定\「复制还是把信号透给 shell\「。
    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    /// 选中文本；无选区返回 `None`。
    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|(a, b)| &self.text[a..b])
    }

    // ---------- 光标与选区 ----------

    /// 把任意字节偏移吸附到最近的合法 char 边界（向下取整）。
    fn snap(&self, byte: usize) -> usize {
        // **吸附到字素簇边界**（不只是 char 边界）：否则光标会落在 `कि` 的辅音与
        // 元音符号之间、或 `e` 与它的组合重音之间，接着打字就会把字素拆成两个孤立字符。
        crate::cluster::snap(&self.text, byte)
    }

    /// 设置光标；越界或落在字符中间会自动吸附。返回是否真的移动了。
    pub fn set_cursor(&mut self, byte: usize) -> bool {
        let pos = self.snap(byte);
        let moved = pos != self.cursor;
        self.cursor = pos;
        self.anchor = pos;
        if moved {
            self.break_typing_coalesce();
        }
        moved
    }

    /// 设置选区（锚点 + 光标），两者都会被吸附到 char 边界。
    pub fn set_selection(&mut self, anchor: usize, cursor: usize) {
        self.anchor = self.snap(anchor);
        self.cursor = self.snap(cursor);
        self.break_typing_coalesce();
    }

    /// 全选。
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
        self.break_typing_coalesce();
    }

    /// 清除选区（保留文本）。
    pub fn clear_selection(&mut self) {
        self.anchor = self.cursor;
        self.break_typing_coalesce();
    }

    /// 光标/选区移动后，下一段输入必须成为独立撤销步骤。
    fn break_typing_coalesce(&mut self) {
        if self.transaction_depth == 0 {
            self.last_edit = None;
        }
    }

    /// 上一个 char 的起始偏移。
    fn prev_boundary(&self, pos: usize) -> usize {
        // **按集群簇退格**：`कि` 要一次删掉整个音节；阿拉伯语则一个字母一簇
        // （见 `crate::cluster` 的规则说明）。
        crate::cluster::prev_boundary(&self.text, pos).unwrap_or(0)
    }

    #[allow(dead_code)]
    fn prev_boundary_chars(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut p = pos.min(self.text.len());
        while p > 0 && !self.text.is_char_boundary(p) {
            p -= 1;
        }
        if p == 0 {
            return 0;
        }
        // 再往前一个字符
        match self.text[..p].chars().next_back() {
            Some(ch) => p - ch.len_utf8(),
            None => 0,
        }
    }

    /// 下一个 char 的结束偏移。
    fn next_boundary(&self, pos: usize) -> usize {
        // 与 `prev_boundary` 对称：同样按集群簇。
        crate::cluster::next_boundary(&self.text, pos).unwrap_or(self.text.len())
    }

    /// 左移一个字符。`extend = true` 时扩展选区（Shift+←）。
    pub fn move_left(&mut self, extend: bool) -> bool {
        let target = self.prev_boundary(self.cursor);
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
        self.break_typing_coalesce();
        true
    }

    /// 右移一个字符。
    pub fn move_right(&mut self, extend: bool) -> bool {
        let target = self.next_boundary(self.cursor);
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
        self.break_typing_coalesce();
        true
    }

    /// 行首（Home）。
    pub fn move_line_start(&mut self, extend: bool) -> bool {
        let target = self.line_start(self.cursor);
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
        self.break_typing_coalesce();
        true
    }

    /// 行尾（End）。
    pub fn move_line_end(&mut self, extend: bool) -> bool {
        let target = self.line_end(self.cursor);
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
        self.break_typing_coalesce();
        true
    }

    // ---------- 撤销 / 重做 ----------

    /// 开启一个编辑事务。
    ///
    /// 事务内所有文本修改在提交时合并成**一步**撤销；嵌套开启只增加深度，
    /// 由最外层提交/中止生效。光标与选区仍可自由移动，事务快照保存开启时的
    /// 文本、光标与锚点。
    pub fn begin_transaction(&mut self) {
        if self.transaction_depth == 0 {
            self.transaction_snapshot = Some(Snapshot {
                text: self.text.clone(),
                cursor: self.cursor,
                anchor: self.anchor,
            });
            self.transaction_modified = false;
            self.last_edit = None;
        }
        self.transaction_depth = self.transaction_depth.saturating_add(1);
    }

    /// 提交当前事务。返回事务中是否真的改变了文本。
    ///
    /// 未开启事务时返回 `false`。只有最外层提交才写入撤销历史。
    pub fn commit_transaction(&mut self) -> bool {
        if self.transaction_depth == 0 {
            return false;
        }
        self.transaction_depth -= 1;
        if self.transaction_depth > 0 {
            return false;
        }
        let changed = self.transaction_modified;
        if changed {
            if let Some(snapshot) = self.transaction_snapshot.take() {
                self.push_undo_snapshot(snapshot);
            }
        } else {
            self.transaction_snapshot = None;
        }
        self.transaction_modified = false;
        self.last_edit = None;
        changed
    }

    /// 中止当前事务并恢复开启时的文本、光标与选区。
    ///
    /// 返回 `true` 表示事务确实被回滚。未开启事务时返回 `false`。
    pub fn abort_transaction(&mut self) -> bool {
        if self.transaction_depth == 0 {
            return false;
        }
        self.transaction_depth = 0;
        if let Some(snapshot) = self.transaction_snapshot.take() {
            self.text = snapshot.text;
            self.cursor = snapshot.cursor.min(self.text.len());
            self.anchor = snapshot.anchor.min(self.text.len());
        }
        self.transaction_modified = false;
        self.last_edit = None;
        true
    }

    /// 当前是否处于编辑事务中。
    pub fn in_transaction(&self) -> bool {
        self.transaction_depth > 0
    }

    /// 当前事务内是否真的发生过正文修改（供同 crate 的编辑会话判断回滚结果）。
    pub(crate) fn transaction_was_modified(&self) -> bool {
        self.transaction_modified
    }

    /// 把"当前状态"存进撤销栈（**在改文本之前**调用）。
    ///
    /// 合并规则：`Typing` 与上一步同类且间隔小于 [`TYPING_COALESCE`] 时不重复入栈 ——
    /// 于是"连打 10 个字母"是**一步**，而"打字 → 停顿 → 打字"是两步。
    fn record(&mut self, kind: EditKind) {
        if self.transaction_depth > 0 {
            self.transaction_modified = true;
            return;
        }
        let now = Instant::now();
        if kind == EditKind::Typing {
            if let Some((last_at, EditKind::Typing)) = self.last_edit {
                if now.duration_since(last_at) < TYPING_COALESCE {
                    self.last_edit = Some((now, kind));
                    // 仍在同一段输入里：不新增快照（旧快照已覆盖这段之前的状态）。
                    return;
                }
            }
        }
        self.last_edit = Some((now, kind));
        self.push_undo_snapshot(Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
    }

    /// 把一份快照压入撤销栈并执行双重容量限制。
    fn push_undo_snapshot(&mut self, snapshot: Snapshot) {
        self.undo_bytes += snapshot.text.len();
        self.undo.push_back(snapshot);
        // 新编辑让"未来的撤销"失效。
        self.redo.clear();
        // 两道上限：条数与总字节。超了从**最旧**的开始丢。
        while self.undo.len() > HISTORY_MAX_STEPS
            || (self.undo_bytes > HISTORY_MAX_BYTES && self.undo.len() > 1)
        {
            if let Some(dropped) = self.undo.pop_front() {
                self.undo_bytes = self.undo_bytes.saturating_sub(dropped.text.len());
            } else {
                break;
            }
        }
    }

    /// 撤销栈的步数（诊断/测试用）。
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// 撤销栈占用的文本字节数（诊断/测试用；用于验证上限真的生效）。
    pub fn history_bytes(&self) -> usize {
        self.undo_bytes
    }

    /// 是否还有可撤销的编辑。
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// 是否还有可重做的编辑。
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 撤销一步。返回 `false` 表示已经在最早的状态。
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop_back() else {
            return false;
        };
        self.undo_bytes = self.undo_bytes.saturating_sub(prev.text.len());
        self.redo.push(Snapshot {
            text: std::mem::take(&mut self.text),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.text = prev.text;
        self.cursor = prev.cursor.min(self.text.len());
        self.anchor = prev.anchor.min(self.text.len());
        // 撤销之后又是一段新输入的起点。
        self.last_edit = None;
        true
    }

    /// 重做一步。返回 `false` 表示没有可重做的编辑。
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo_bytes += self.text.len();
        self.undo.push_back(Snapshot {
            text: std::mem::take(&mut self.text),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.text = next.text;
        self.cursor = next.cursor.min(self.text.len());
        self.anchor = next.anchor.min(self.text.len());
        self.last_edit = None;
        true
    }

    /// 清空撤销/重做历史（例如 `set_text` 载入全新文档后）。
    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.last_edit = None;
    }

    // ---------- 词移动 / 选词（Ctrl+←/→、双击）----------

    /// 词首（Ctrl+←）：先跳过紧邻的分隔段，再跳到前一个 UAX #29 词段起点。
    ///
    /// 结果会吸附到字素簇边界，绝不把 `e` 与它的重音拆开。
    pub fn move_word_left(&mut self, extend: bool) -> bool {
        let target = self.word_left_target(self.cursor);
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
        self.break_typing_coalesce();
        true
    }

    /// 下一个词首（Ctrl+→）：越过当前词段及其后紧邻的分隔段。
    ///
    /// 最后一个词的下一站是文本末尾；与 [`Self::move_word_left`] 对称。
    pub fn move_word_right(&mut self, extend: bool) -> bool {
        let target = self.word_right_target(self.cursor);
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
        self.break_typing_coalesce();
        true
    }

    fn word_left_target(&self, pos: usize) -> usize {
        let idx = crate::cluster::snap(&self.text, pos);
        if idx == 0 {
            return 0;
        }
        let mut previous = None;
        let mut before_previous = None;
        let _ = visit_word_runs(&self.text, |run| {
            if run.start >= idx {
                return ControlFlow::Break(());
            }
            before_previous = previous;
            previous = Some(run);
            ControlFlow::Continue(())
        });
        match previous {
            Some(run) if run.is_word => run.start,
            Some(_) => before_previous
                .filter(|run| run.is_word)
                .map_or(0, |run| run.start),
            None => 0,
        }
    }

    fn word_right_target(&self, pos: usize) -> usize {
        let idx = crate::cluster::snap(&self.text, pos);
        if idx >= self.text.len() {
            return self.text.len();
        }
        let mut current = None;
        let mut following = None;
        let _ = visit_word_runs(&self.text, |run| {
            if current.is_none() {
                if run.start <= idx && idx < run.end {
                    current = Some(run);
                    return ControlFlow::Continue(());
                }
                return if run.start >= idx {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                };
            }
            following = Some(run);
            ControlFlow::Break(())
        });
        let Some(run) = current else {
            return idx;
        };
        if !run.is_word {
            return run.end;
        }
        following
            .filter(|run| !run.is_word)
            .map_or(run.end, |separator| separator.end)
    }

    /// `byte` 所在"词"的区间（双击选中用）。
    ///
    /// 规则：落在 UAX #29 词段上 → 选中该词段；落在分隔段上 → **优先选右边
    /// 那个词**（双击行尾空格选最后一个词）；右边没有词就选左边那个。整段
    /// 没有任何词时选中所在分隔段。返回值一定落在字素簇边界上。
    pub fn word_range_at(&self, byte: usize) -> Option<(usize, usize)> {
        if self.text.is_empty() {
            return None;
        }
        let pos = crate::cluster::snap(&self.text, byte.min(self.text.len()));
        let mut containing = None;
        let mut next_word = None;
        let mut previous_word = None;
        let mut last_run = None;
        let _ = visit_word_runs(&self.text, |run| {
            last_run = Some(run);
            if containing.is_some() {
                if run.is_word {
                    next_word = Some(run);
                    return ControlFlow::Break(());
                }
                return ControlFlow::Continue(());
            }
            if pos >= run.start && pos < run.end {
                containing = Some(run);
                if run.is_word {
                    return ControlFlow::Break(());
                }
                return ControlFlow::Continue(());
            }
            if run.end <= pos && run.is_word {
                previous_word = Some(run);
            }
            ControlFlow::Continue(())
        });
        if let Some(run) = containing {
            if run.is_word {
                return Some((run.start, run.end));
            }
            if let Some(word) = next_word {
                return Some((word.start, word.end));
            }
            if let Some(word) = previous_word {
                return Some((word.start, word.end));
            }
            return Some((run.start, run.end));
        }
        if let Some(word) = previous_word {
            return Some((word.start, word.end));
        }
        last_run
            .filter(|run| !run.is_word)
            .map(|run| (run.start, run.end))
    }

    /// 选中 `byte` 所在的词（双击）。没有词时返回 `false`。
    pub fn select_word_at(&mut self, byte: usize) -> bool {
        let Some((start, end)) = self.word_range_at(byte) else {
            return false;
        };
        if start == end {
            return false;
        }
        self.set_selection(start, end);
        self.break_typing_coalesce();
        true
    }

    // ---------- 编辑 ----------

    /// 用外部编辑结果整段替换文本，并把选区恢复到给定字节位置。
    ///
    /// 这是浏览器原生输入框/移动端输入法的写回入口：调用方已经拿到了完整
    /// 新文本与选区，这里只做长度上限、字素簇吸附和一次撤销快照。若文本
    /// 完全没变，只更新选区且不产生撤销步骤；返回 `true` 表示文本真的改变。
    pub fn replace_text(&mut self, text: impl Into<String>, anchor: usize, cursor: usize) -> bool {
        let mut text = text.into();
        truncate_to_max(&mut text);
        let text_changed = self.text != text;
        if text_changed {
            self.record(EditKind::Other);
            self.text = text;
        }
        self.anchor = self.snap(anchor);
        self.cursor = self.snap(cursor);
        if !text_changed {
            self.break_typing_coalesce();
        }
        text_changed
    }

    /// 删除选区；没有选区返回 `false`。
    pub fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        self.record(EditKind::Other);
        self.delete_selection_raw();
        true
    }

    /// 原子删除一个完整文档 UTF-8 字节区间。
    ///
    /// 区间两端必须位于 UTF-8 与 UAX #29 字素簇边界；越界、空区间或切进
    /// 字素簇内部都返回 `false` 且不产生任何状态变化。成功时整次删除形成
    /// 一个独立撤销步骤，光标/选区按删除区间之外的位置保持逻辑不动，落在
    /// 删除区间内或与端点重合时收敛到 `start`。
    pub fn delete_range(&mut self, range: Range<usize>) -> bool {
        let (start, end) = (range.start, range.end);
        if start >= end
            || end > self.text.len()
            || !self.text.is_char_boundary(start)
            || !self.text.is_char_boundary(end)
            || crate::cluster::snap(&self.text, start) != start
            || crate::cluster::snap(&self.text, end) != end
        {
            return false;
        }
        let removed = end - start;
        let map_position = |position: usize| {
            if position <= start {
                position
            } else if position >= end {
                position - removed
            } else {
                start
            }
        };
        let cursor = map_position(self.cursor);
        let anchor = map_position(self.anchor);
        self.record(EditKind::Other);
        self.text.replace_range(start..end, "");
        self.cursor = cursor;
        self.anchor = anchor;
        true
    }

    /// 原子替换一个完整文档 UTF-8 字节区间。
    ///
    /// `start == end` 表示在该处插入，空替换串表示删除该区间。区间两端必须
    /// 位于 UTF-8 与 UAX #29 字素簇边界；越界、反向、切进字素簇内部或替换后
    /// 超过 [`MAX_TEXT_LEN`] 都返回 `false`，且不产生文本、选区或撤销历史变化。
    /// 成功时整次替换只形成一个撤销步骤。选区端点按插入位置映射，并吸附到新
    /// 文本的字素簇边界；恰好位于被替换区间内或端点的位置收敛到插入串末尾。
    pub fn replace_range(&mut self, range: Range<usize>, replacement: &str) -> bool {
        let (start, end) = (range.start, range.end);
        if start > end
            || end > self.text.len()
            || !self.text.is_char_boundary(start)
            || !self.text.is_char_boundary(end)
            || crate::cluster::snap(&self.text, start) != start
            || crate::cluster::snap(&self.text, end) != end
        {
            return false;
        }
        let removed = end - start;
        let replaced = self.text.len().saturating_sub(removed);
        if replaced
            .checked_add(replacement.len())
            .is_none_or(|len| len > MAX_TEXT_LEN)
            || &self.text[start..end] == replacement
        {
            return false;
        }

        let inserted_end = start + replacement.len();
        let map_position = |position: usize| {
            if position < start {
                position
            } else if position >= end {
                if position == end {
                    inserted_end
                } else {
                    position - removed + replacement.len()
                }
            } else {
                inserted_end
            }
        };
        let mut cursor = map_position(self.cursor);
        let mut anchor = map_position(self.anchor);
        self.record(EditKind::Other);
        self.text.replace_range(start..end, replacement);
        let settle = |position: usize| {
            let position = position.min(self.text.len());
            if crate::cluster::snap(&self.text, position) == position {
                position
            } else {
                crate::cluster::next_boundary(&self.text, position).unwrap_or(self.text.len())
            }
        };
        cursor = settle(cursor);
        anchor = settle(anchor);
        self.cursor = cursor;
        self.anchor = anchor;
        true
    }

    /// 删除选区（**不记撤销历史**）：供 `insert_str` 等"整体是一次编辑"的路径复用。
    fn delete_selection_raw(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        self.text.replace_range(start..end, "");
        self.cursor = start;
        self.anchor = start;
        true
    }

    /// 在光标处插入字符串（先删选区）。
    ///
    /// 返回 `true` 表示文本真的发生了变化；空串、已到长度上限且无选区等
    /// no-op 返回 `false`，且不会留下撤销快照。
    pub fn insert_str(&mut self, s: &str) -> bool {
        self.insert_str_kind(s, EditKind::Typing)
    }

    fn insert_str_kind(&mut self, s: &str, kind: EditKind) -> bool {
        if s.is_empty() {
            return false;
        }
        // 先按“替换选区之后”的容量算可插入字节，再做任何状态修改。
        // 这样“剩余空间放不下一个多字节字素”也是纯 no-op：既不改文本，也不留撤销快照。
        let replaced = if self.anchor == self.cursor {
            0
        } else {
            self.anchor.abs_diff(self.cursor)
        };
        let room = MAX_TEXT_LEN.saturating_sub(self.text.len().saturating_sub(replaced));
        let mut take = s.len().min(room);
        if take < s.len() {
            // 上限截断不能切进字素簇，且有两个方向要同时满足：
            // 1. 不能切开 `s` 自己的簇（否则 `👩‍` 这种半个 ZWJ 序列会落库）；
            // 2. 不能切进 `s` 与光标前文本合并后的簇（例如 `s` 以组合记号开头）。
            // 取两者边界的交集里最大的、不超过 `room` 的位置；找不到就整体 no-op。
            while take > 0 && !s.is_char_boundary(take) {
                take -= 1;
            }
            let mut prefix = String::with_capacity(self.cursor + take);
            prefix.push_str(&self.text[..self.cursor]);
            prefix.push_str(&s[..take]);
            let combined = crate::cluster::cluster_boundaries(&prefix);
            take = crate::cluster::cluster_boundaries(s)
                .into_iter()
                .filter(|&boundary| boundary <= take && boundary > 0)
                .rfind(|&boundary| combined.binary_search(&(self.cursor + boundary)).is_ok())
                .unwrap_or(0);
        }
        if take == 0 {
            return false;
        }
        self.record(kind);
        self.delete_selection_raw();
        self.text.insert_str(self.cursor, &s[..take]);
        self.cursor += take;
        if self.snap(self.cursor) != self.cursor {
            // 插入的尾部字符与后继组合记号合并成了同一字素簇时，光标必须
            // 停在整簇之后；停在簇内部会让下一次输入插进基字母与重音之间。
            if let Some(end) = crate::cluster::next_boundary(&self.text, self.cursor) {
                self.cursor = end;
            }
        }
        self.anchor = self.cursor;
        true
    }

    /// 插入单个字符。
    pub fn insert_char(&mut self, ch: char) {
        let mut buf = [0u8; 4];
        let _ = self.insert_str(ch.encode_utf8(&mut buf));
    }

    /// 退格：删光标前一个字符（或整个选区）。
    pub fn backspace(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        if self.cursor == 0 {
            return false;
        }
        self.record(EditKind::Other);
        let start = self.prev_boundary(self.cursor);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.anchor = start;
        true
    }

    /// 按词退格：删光标前一个词及其紧邻分隔符（或整个选区）。
    pub fn delete_word_left(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        if self.cursor == 0 {
            return false;
        }
        let start = self.word_left_target(self.cursor);
        if start == self.cursor {
            return false;
        }
        self.record(EditKind::Other);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.anchor = start;
        true
    }

    /// 向前删除：删光标后一个字符（或整个选区）。
    pub fn delete_forward(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        self.record(EditKind::Other);
        let end = self.next_boundary(self.cursor);
        self.text.replace_range(self.cursor..end, "");
        // 光标不动
        self.anchor = self.cursor;
        true
    }

    /// 按词向前删除：删光标后一个词及其紧邻分隔符（或整个选区）。
    pub fn delete_word_right(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection();
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let end = self.word_right_target(self.cursor);
        if end == self.cursor {
            return false;
        }
        self.record(EditKind::Other);
        self.text.replace_range(self.cursor..end, "");
        self.anchor = self.cursor;
        true
    }

    // ---------- 行 ----------

    /// 包含 `offset` 的行的起始字节。
    ///
    /// 行边界与 [`crate::wrap::paragraph_ranges`] 同源：LF、CR、CRLF、
    /// U+001C..=U+001E（FS/GS/RS）、U+0085 NEXT LINE、U+2028 LINE SEPARATOR
    /// 与 U+2029 PARAGRAPH SEPARATOR 都结束一行。CRLF 被视为一个分隔符。
    pub fn line_start(&self, offset: usize) -> usize {
        let offset = self.snap(offset);
        for (index, ch) in self.text[..offset].char_indices().rev() {
            if crate::wrap::is_paragraph_separator(ch) {
                // 光标停在 CRLF 的 LF 上时，分隔符尚未完整跨过；仍归属
                // 上一行，行为与旧版按 '\n' 扫描保持一致。
                if ch == '\r' && offset == index + 1 && self.text[index + 1..].starts_with('\n') {
                    continue;
                }
                return index + ch.len_utf8();
            }
        }
        0
    }

    /// 包含 `offset` 的行的结束字节（不含换行符）。
    ///
    /// 任何 Unicode 段落分隔符之前都算行尾；CRLF 的 `\r` 是行尾位置，
    /// `\n` 只用于让下一行从两个字节之后开始。
    pub fn line_end(&self, offset: usize) -> usize {
        let offset = self.snap(offset);
        for (index, ch) in self.text[offset..].char_indices() {
            if crate::wrap::is_paragraph_separator(ch) {
                return offset + index;
            }
        }
        self.text.len()
    }

    /// 光标所在行的 (start, end)。
    pub fn current_line(&self) -> (usize, usize) {
        (self.line_start(self.cursor), self.line_end(self.cursor))
    }

    /// 光标所在行的文本（不含换行符）。
    pub fn current_line_text(&self) -> &str {
        let (start, end) = self.current_line();
        &self.text[start..end]
    }

    // ---------- 度量 ----------

    /// 单个字符的物理宽度。
    ///
    /// 用 `encode_utf8` 到栈上缓冲，避免每个字符一次堆分配。
    ///
    /// U+00AD SOFT HYPHEN 是零宽格式字符：它只在“恰好断行”时由排版层补画
    /// 可见 `-`。若把字体自带的连字符推进算进来，未断行位置会出现幽灵宽度，
    /// 命中与光标也会偏移。
    pub fn char_width(ch: char, metrics: &dyn TextMetrics, style: &TextStyle) -> f32 {
        if ch == '\u{00AD}' {
            return 0.0;
        }
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        metrics.measure_text(s, style).w
    }

    /// 从行首到 `offset` 的物理宽度（行内 X 坐标）。
    ///
    /// `offset` 会被吸附到 char 边界并限制在当前行内。
    pub fn x_for_offset(&self, offset: usize, metrics: &dyn TextMetrics, style: &TextStyle) -> f32 {
        let start = self.line_start(offset);
        let end = self.line_end(offset);
        let offset = self.snap(offset).clamp(start, end);

        metrics.caret_x(&self.text[start..end], offset - start, style)
    }

    /// 光标当前所在的 X 坐标（相对行首）。
    pub fn cursor_x(&self, metrics: &dyn TextMetrics, style: &TextStyle) -> f32 {
        self.x_for_offset(self.cursor, metrics, style)
    }

    /// 根据点击的 X 坐标反推最近的插入点（字节偏移）。
    ///
    /// 以"字符边界"为候选，取物理距离最近的那个：
    /// 点在字符左半 → 落到它前面；点过中点 → 落到它后面。
    pub fn offset_for_x(&self, x: f32, metrics: &dyn TextMetrics, style: &TextStyle) -> usize {
        let (start, end) = self.current_line();
        start + metrics.caret_offset(&self.text[start..end], x, style)
    }

    /// 同上，但结果会同时把光标移过去（鼠标点击的完整动作）。
    pub fn place_cursor_at_x(
        &mut self,
        x: f32,
        metrics: &dyn TextMetrics,
        style: &TextStyle,
    ) -> usize {
        let offset = self.offset_for_x(x, metrics, style);
        self.set_cursor(offset);
        offset
    }
}

/// IME 预编辑串中一个语义区间的属性。
///
/// Windows IMM 的 `GCS_COMPATTR` 语义状态与 IBus 的下划线/前景色/背景色
/// 元数据都归一化到该枚举；不认识的平台属性不会伪造为已知语义。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompositionAttribute {
    /// 尚未转换的输入文本。
    Input,
    /// 当前候选目标且已经转换。
    TargetConverted,
    /// 已转换但不是当前候选目标。
    Converted,
    /// 当前候选目标但尚未转换。
    TargetNotConverted,
    /// 输入法报告的输入错误。
    InputError,
    /// 已固定的转换结果。
    FixedConverted,
    /// 普通下划线装饰。
    Underline,
    /// 错误下划线装饰。
    UnderlineError,
    /// 前景色（平台颜色值，按来源原样保存）。
    Foreground(u32),
    /// 背景色（平台颜色值，按来源原样保存）。
    Background(u32),
}

/// 预编辑串内带属性的 UTF-8 字节区间 `[start, end)`。
///
/// `start`/`end` 永远是 `Composition::text()` 的合法 UTF-8 字节边界，并且
/// 在写入 [`Composition`] 时会按 UAX #29 字素簇边界吸附；区间可能重叠
/// （例如前景色与下划线同时作用在同一段文本上）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CompositionAttributeRange {
    /// 区间起点（UTF-8 字节偏移）。
    pub start: usize,
    /// 区间终点（UTF-8 字节偏移，开区间）。
    pub end: usize,
    /// 该区间的语义属性。
    pub attribute: CompositionAttribute,
}

/// IME 预编辑串内的一个子句区间 `[start, end)`。
///
/// 子句是平台输入法给出的候选分段；框架不解释其语言学含义，只负责把
/// UTF-8 字节区间安全地随组合快照传递。越界或落在字素内部的端点按
/// [`Composition`] 的统一规则吸附。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CompositionClauseRange {
    /// 子句起点（UTF-8 字节偏移）。
    pub start: usize,
    /// 子句终点（UTF-8 字节偏移，开区间）。
    pub end: usize,
}

/// 进行中的 IME 组合输入（preedit）值。
///
/// `Composition` 与 [`TextBuffer`] 分离：它承载尚未提交的预编辑串以及可选的
/// 预编辑内选区/光标以及属性/子句区间（UTF-8 字节偏移），不会写入正文或
/// 撤销历史。所有偏移在写入时都会先钳制到当前预编辑文本长度，再按 UAX #29
/// 扩展字素簇边界向下吸附；任意字节位置（包括落在 UTF-8 字符中间或越界的
/// 值）都不会 panic。
///
/// 生命周期：
/// - [`Composition::empty`]：建立空组合态；
/// - [`Composition::set`]：以完整快照开始或替换组合态；
/// - [`Composition::set_with_metadata`]：以完整快照替换组合态并携带属性/
///   子句区间；
/// - [`Composition::update`]：更新组合串并复用未显式给出的旧偏移；
/// - [`Composition::clear`]：结束或取消组合并丢弃全部偏移与元数据。
///
/// `selection` 始终是规范化后的 `[start, end)` 区间；`start == end` 的折叠选区
/// 会归一化为 `None`。`cursor` 是独立的可选字节偏移，不强制落在选区内。
/// 属性与子句区间会钳制、吸附、去掉空区间、排序并去重；重叠的属性区间
/// （例如同时存在下划线与前景色）会保留，调用方不得假定它们互不相交。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Composition {
    text: String,
    selection: Option<(usize, usize)>,
    cursor: Option<usize>,
    attributes: Vec<CompositionAttributeRange>,
    clauses: Vec<CompositionClauseRange>,
}

impl Composition {
    /// 建立空组合态（没有预编辑串、选区、光标或区间元数据）。
    pub const fn empty() -> Self {
        Self {
            text: String::new(),
            selection: None,
            cursor: None,
            attributes: Vec::new(),
            clauses: Vec::new(),
        }
    }

    /// 是否有非空预编辑串（即组合输入是否进行中）。
    pub fn is_active(&self) -> bool {
        !self.text.is_empty()
    }

    /// 当前预编辑串。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 预编辑内可选选区 `(start, end)`（规范化且已吸附的字节偏移）。
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selection
    }

    /// 预编辑内可选光标字节偏移。
    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// 预编辑内规范化的属性区间快照。
    pub fn attributes(&self) -> &[CompositionAttributeRange] {
        &self.attributes
    }

    /// 预编辑内规范化的子句区间快照。
    pub fn clauses(&self) -> &[CompositionClauseRange] {
        &self.clauses
    }

    /// 以一份完整快照开始或替换组合态。
    ///
    /// `text` 为空时等价于 [`Self::clear`] 并返回 `false`。非空时，`selection`
    /// 与 `cursor` 均按新文本钳制并吸附到字素簇边界；显式 `None` 会清空对应
    /// 偏移，并清空旧的属性与子句区间。返回组合态是否处于活动状态。
    pub fn set(
        &mut self,
        text: impl Into<String>,
        selection: Option<(usize, usize)>,
        cursor: Option<usize>,
    ) -> bool {
        self.set_with_metadata(text, selection, cursor, [], [])
    }

    /// 以完整快照开始或替换组合态，并附带属性/子句区间。
    ///
    /// `text` 为空时等价于 [`Self::clear`] 并返回 `false`。非空时，选区、
    /// 光标、属性区间与子句区间都会按新文本钳制并吸附到字素簇边界；空区间
    /// 会被删除，输出按起点、终点、属性稳定排序并去重。平台没有提供的
    /// 元数据传空迭代器即可。
    pub fn set_with_metadata(
        &mut self,
        text: impl Into<String>,
        selection: Option<(usize, usize)>,
        cursor: Option<usize>,
        attributes: impl IntoIterator<Item = CompositionAttributeRange>,
        clauses: impl IntoIterator<Item = CompositionClauseRange>,
    ) -> bool {
        let text = text.into();
        if text.is_empty() {
            self.clear();
            return false;
        }
        let selection = selection.and_then(|range| snap_composition_selection(&text, range));
        let cursor = cursor.map(|byte| snap_composition_offset(&text, byte));
        let attributes = normalize_composition_attributes(&text, attributes);
        let clauses = normalize_composition_clauses(&text, clauses);
        self.text = text;
        self.selection = selection;
        self.cursor = cursor;
        self.attributes = attributes;
        self.clauses = clauses;
        true
    }

    /// 用新的预编辑串更新组合态。
    ///
    /// 若组合态尚未开始，本方法会开始组合。对每个偏移参数：`Some` 以新值
    /// 替换并按新文本重新钳制/吸附；`None` 保留现有偏移并重新钳制/吸附到新
    /// 文本。属性与子句区间绑定到上一份预编辑快照，因此本方法会清空它们；
    /// 需要携带新区间时使用 [`Self::set_with_metadata`]。`text` 为空时清除
    /// 整个组合态。返回组合态是否仍处于活动状态。
    pub fn update(
        &mut self,
        text: impl Into<String>,
        selection: Option<(usize, usize)>,
        cursor: Option<usize>,
    ) -> bool {
        let previous_selection = self.selection;
        let previous_cursor = self.cursor;
        let text = text.into();
        if text.is_empty() {
            self.clear();
            return false;
        }
        let selection = selection
            .or(previous_selection)
            .and_then(|range| snap_composition_selection(&text, range));
        let cursor = cursor
            .or(previous_cursor)
            .map(|byte| snap_composition_offset(&text, byte));
        self.text = text;
        self.selection = selection;
        self.cursor = cursor;
        self.attributes.clear();
        self.clauses.clear();
        true
    }

    /// 结束或取消组合，清空预编辑串以及选区/光标/区间元数据。
    ///
    /// 返回 `true` 表示此前存在活动组合态。
    pub fn clear(&mut self) -> bool {
        let was_active = self.is_active();
        self.text.clear();
        self.selection = None;
        self.cursor = None;
        self.attributes.clear();
        self.clauses.clear();
        was_active
    }
}

fn snap_composition_offset(text: &str, byte: usize) -> usize {
    crate::cluster::snap(text, byte.min(text.len()))
}

fn snap_composition_selection(text: &str, range: (usize, usize)) -> Option<(usize, usize)> {
    let anchor = snap_composition_offset(text, range.0);
    let focus = snap_composition_offset(text, range.1);
    let start = anchor.min(focus);
    let end = anchor.max(focus);
    (start < end).then_some((start, end))
}

fn normalize_composition_attributes(
    text: &str,
    ranges: impl IntoIterator<Item = CompositionAttributeRange>,
) -> Vec<CompositionAttributeRange> {
    let mut normalized = Vec::new();
    for range in ranges {
        let start = snap_composition_offset(text, range.start);
        let end = snap_composition_offset(text, range.end);
        if start < end {
            normalized.push(CompositionAttributeRange {
                start,
                end,
                attribute: range.attribute,
            });
        }
    }
    normalized.sort_unstable();
    normalized.dedup();
    normalized
}

fn normalize_composition_clauses(
    text: &str,
    ranges: impl IntoIterator<Item = CompositionClauseRange>,
) -> Vec<CompositionClauseRange> {
    let mut normalized = Vec::new();
    for range in ranges {
        let start = snap_composition_offset(text, range.start);
        let end = snap_composition_offset(text, range.end);
        if start < end {
            normalized.push(CompositionClauseRange { start, end });
        }
    }
    normalized.sort_unstable();
    normalized.dedup();
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Size;

    /// 等宽度量：ASCII 8px，CJK 16px（两格）。
    struct Mono;

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            let mut w = 0.0;
            for ch in text.chars() {
                w += if (ch as u32) >= 0x2E80 { 16.0 } else { 8.0 };
            }
            Size::new(w, 16.0)
        }
        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn style() -> TextStyle {
        TextStyle::default()
    }

    const MODERN_EMOJI_CLUSTERS: &[&str] = &[
        "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
        "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
        "\u{1F1E8}\u{1F1F3}",
        "1\u{FE0F}\u{20E3}",
        "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
    ];

    // ---------- IME 组合态 ----------

    #[test]
    fn composition_lifecycle_tracks_set_update_and_clear() {
        let mut composition = Composition::empty();
        assert_eq!(composition, Composition::default());
        assert!(!composition.is_active());
        assert_eq!(composition.text(), "");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), None);
        assert!(!composition.clear(), "空组合态没有可清理的状态");

        assert!(composition.set("ni", Some((0, 2)), Some(1)));
        assert!(composition.is_active());
        assert_eq!(composition.text(), "ni");
        assert_eq!(composition.selection(), Some((0, 2)));
        assert_eq!(composition.cursor(), Some(1));

        assert!(composition.update("nihao", None, None));
        assert_eq!(composition.text(), "nihao");
        assert_eq!(
            composition.selection(),
            Some((0, 2)),
            "未显式给出的选区应在更新后保留"
        );
        assert_eq!(
            composition.cursor(),
            Some(1),
            "未显式给出的光标应在更新后保留"
        );

        assert!(composition.update("ni", Some((1, 1)), Some(2)));
        assert_eq!(composition.selection(), None, "折叠选区归一化为无选区");
        assert_eq!(composition.cursor(), Some(2));

        assert!(composition.set("x", None, None));
        assert_eq!(composition.selection(), None, "set 的 None 必须清空旧选区");
        assert_eq!(composition.cursor(), None, "set 的 None 必须清空旧光标");

        assert!(!composition.set("", Some((0, 0)), Some(1)));
        assert!(!composition.is_active(), "空串 set 必须结束组合态");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), None);

        assert!(composition.update("中", None, None));
        assert!(composition.is_active(), "update 可以开始新的组合态");
        assert_eq!(composition.text(), "中");
        assert!(!composition.update("", Some((0, 0)), Some(0)));
        assert!(!composition.is_active(), "空串 update 也必须结束组合态");
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), None);
        assert!(composition.update("中", None, None));
        assert!(composition.clear());
        assert!(!composition.is_active());
        assert_eq!(composition.selection(), None);
        assert_eq!(composition.cursor(), None);
        assert!(!composition.clear(), "重复 clear 必须是安全 no-op");
    }

    #[test]
    fn composition_clamps_and_snaps_offsets_to_grapheme_boundaries() {
        let mut composition = Composition::empty();
        let combining = "e\u{0301}x";
        composition.set(combining, Some((1, usize::MAX)), Some(2));
        assert_eq!(composition.text(), combining);
        assert_eq!(
            composition.cursor(),
            Some(0),
            "落在 e+组合重音内部的光标必须吸附到簇首"
        );
        assert_eq!(
            composition.selection(),
            Some((0, combining.len())),
            "选区两端必须分别吸附与钳制"
        );

        let emoji = "a👩🏽‍💻b";
        let boundaries = crate::cluster::cluster_boundaries(emoji);
        composition.set(emoji, Some((boundaries[1] + 1, usize::MAX)), Some(2));
        assert_eq!(
            composition.selection(),
            Some((boundaries[1], emoji.len())),
            "emoji ZWJ 簇内部的选区端点必须整体吸附"
        );
        assert_eq!(composition.cursor(), Some(boundaries[1]));

        composition.set("abc", Some((3, 1)), Some(99));
        assert_eq!(composition.selection(), Some((1, 3)), "反向选区必须规范化");
        assert_eq!(composition.cursor(), Some(3), "越界光标必须钳制到末尾");

        composition.set("é", None, Some(1));
        assert_eq!(
            composition.cursor(),
            Some(0),
            "UTF-8 字符内部偏移不得 panic"
        );
        composition.set("é", None, Some(usize::MAX));
        assert_eq!(composition.cursor(), Some("é".len()));
    }

    #[test]
    fn composition_update_reclamps_preserved_offsets() {
        let mut composition = Composition::empty();
        assert!(composition.set("e\u{0301}x", Some((0, 3)), Some(4)));
        assert_eq!(composition.text(), "e\u{0301}x");

        // 收缩到单字节文本：保留的旧偏移必须重新钳制，不能越界。
        assert!(composition.update("a", None, None));
        assert_eq!(composition.selection(), Some((0, 1)));
        assert_eq!(composition.cursor(), Some(1));

        // 显式给出的新值覆盖旧值，并继续按新文本吸附。
        assert!(composition.update("a中", Some((4, 0)), Some(2)));
        assert_eq!(composition.selection(), Some((0, 4)));
        assert_eq!(composition.cursor(), Some(1));
    }

    #[test]
    fn composition_metadata_normalizes_and_clears_with_the_snapshot() {
        let mut composition = Composition::empty();
        let text = "e\u{0301}x";
        assert!(composition.set_with_metadata(
            text,
            Some((1, 3)),
            Some(2),
            [
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: CompositionAttribute::Underline,
                },
                CompositionAttributeRange {
                    start: 2,
                    end: 4,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 1,
                    end: 1,
                    attribute: CompositionAttribute::InputError,
                },
                CompositionAttributeRange {
                    start: 2,
                    end: 4,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 0,
                    end: 3,
                    attribute: CompositionAttribute::Foreground(0x12_34_56),
                },
                CompositionAttributeRange {
                    start: usize::MAX,
                    end: usize::MAX,
                    attribute: CompositionAttribute::TargetConverted,
                },
            ],
            [
                CompositionClauseRange {
                    start: 3,
                    end: usize::MAX
                },
                CompositionClauseRange { start: 1, end: 3 },
                CompositionClauseRange { start: 2, end: 2 },
                CompositionClauseRange {
                    start: 3,
                    end: usize::MAX
                },
            ],
        ));

        assert_eq!(composition.selection(), Some((0, 3)));
        assert_eq!(composition.cursor(), Some(0));
        assert_eq!(
            composition.attributes(),
            &[
                CompositionAttributeRange {
                    start: 0,
                    end: 3,
                    attribute: CompositionAttribute::Foreground(0x12_34_56),
                },
                CompositionAttributeRange {
                    start: 0,
                    end: 4,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: CompositionAttribute::Underline,
                },
            ],
            "属性区间必须钳制、吸附、去掉空/重复项并确定性排序"
        );
        assert_eq!(
            composition.clauses(),
            &[
                CompositionClauseRange { start: 0, end: 3 },
                CompositionClauseRange { start: 3, end: 4 },
            ],
            "子句端点必须吸附到合法字素边界"
        );

        assert!(composition.update("x", None, None));
        assert!(
            composition.attributes().is_empty() && composition.clauses().is_empty(),
            "update 不得把旧文本的区间继续挂到新文本上"
        );

        assert!(composition.set_with_metadata(
            "ab",
            None,
            None,
            [CompositionAttributeRange {
                start: 0,
                end: 2,
                attribute: CompositionAttribute::Converted,
            }],
            [CompositionClauseRange { start: 0, end: 2 }],
        ));
        assert!(composition.set("cd", None, None));
        assert!(
            composition.attributes().is_empty() && composition.clauses().is_empty(),
            "文本-only set 必须清掉旧区间"
        );

        assert!(composition.set_with_metadata(
            "ab",
            None,
            None,
            [CompositionAttributeRange {
                start: 0,
                end: 2,
                attribute: CompositionAttribute::Converted,
            }],
            [CompositionClauseRange { start: 0, end: 2 }],
        ));
        assert!(!composition.set_with_metadata(
            "",
            None,
            None,
            [CompositionAttributeRange {
                start: 0,
                end: 1,
                attribute: CompositionAttribute::Converted,
            }],
            [CompositionClauseRange { start: 0, end: 1 }],
        ));
        assert!(composition.attributes().is_empty() && composition.clauses().is_empty());
        assert!(!composition.clear());
    }

    #[test]
    fn composition_metadata_snapping_never_panics_for_any_byte_offset() {
        for text in ["", "é", "e\u{0301}x", "a👩🏽‍💻b", "مرحبا"] {
            let boundaries = crate::cluster::cluster_boundaries(text);
            let limit = text.len().saturating_add(3);
            for start in 0..=limit {
                for end in [0, start, limit] {
                    let mut composition = Composition::empty();
                    composition.set_with_metadata(
                        text,
                        None,
                        None,
                        [CompositionAttributeRange {
                            start,
                            end,
                            attribute: CompositionAttribute::TargetNotConverted,
                        }],
                        [CompositionClauseRange { start, end }],
                    );
                    if text.is_empty() {
                        assert!(!composition.is_active());
                        assert!(composition.attributes().is_empty());
                        assert!(composition.clauses().is_empty());
                        continue;
                    }
                    for range in composition.attributes() {
                        assert!(range.start < range.end);
                        assert!(boundaries.contains(&range.start));
                        assert!(boundaries.contains(&range.end));
                        assert!(text.is_char_boundary(range.start));
                        assert!(text.is_char_boundary(range.end));
                    }
                    for range in composition.clauses() {
                        assert!(range.start < range.end);
                        assert!(boundaries.contains(&range.start));
                        assert!(boundaries.contains(&range.end));
                    }
                }
            }
        }
    }

    #[test]
    fn composition_snapping_never_panics_for_any_byte_offset() {
        for text in ["", "é", "e\u{0301}x", "a👩🏽‍💻b", "مرحبا"] {
            let boundaries = crate::cluster::cluster_boundaries(text);
            let limit = text.len().saturating_add(3);
            for byte in 0..=limit {
                let mut composition = Composition::empty();
                let other = if byte >= text.len() { 0 } else { usize::MAX };
                composition.set(text, Some((byte, other)), Some(byte));
                if text.is_empty() {
                    assert!(!composition.is_active());
                    assert_eq!(composition.selection(), None);
                    assert_eq!(composition.cursor(), None);
                    continue;
                }
                assert_eq!(composition.text(), text);
                let cursor = composition.cursor().expect("非空组合串应保留光标");
                assert!(
                    boundaries.contains(&cursor),
                    "offset {byte} 在 {text:?} 中吸附到非字素边界 {cursor}"
                );
                assert!(text.is_char_boundary(cursor));
                let (start, end) = composition.selection().expect("非空选区应保留");
                assert!(boundaries.contains(&start) && boundaries.contains(&end));
                assert!(start < end);
            }
        }
    }

    // ---------- 插入 ----------

    #[test]
    fn insert_mixed_cjk_and_ascii() {
        let mut buf = TextBuffer::new();
        buf.insert_str("Hello");
        buf.insert_char('中');
        buf.insert_str(" Y901");

        assert_eq!(buf.text(), "Hello中 Y901");
        // 5 + 3(中) + 5 = 13 字节
        assert_eq!(buf.len_bytes(), 13);
        assert_eq!(buf.cursor(), 13);
        assert_eq!(buf.len_chars(), 11);
    }

    #[test]
    fn insert_replaces_selection() {
        let mut buf = TextBuffer::from_text("abcdef");
        buf.set_selection(1, 4); // "bcd"
        assert_eq!(buf.selected_text(), Some("bcd"));
        buf.insert_str("X");
        assert_eq!(buf.text(), "aXef");
        assert_eq!(buf.cursor(), 2);
        assert!(!buf.has_selection());
    }

    // ---------- 退格 ----------

    #[test]
    fn backspace_across_cjk_never_splits_utf8() {
        let mut buf = TextBuffer::from_text("a中b");
        // 光标在末尾：a=1, 中=3, b=1 → 5
        assert_eq!(buf.cursor(), 5);

        assert!(buf.backspace()); // 删 b
        assert_eq!(buf.text(), "a中");
        assert_eq!(buf.cursor(), 4);

        assert!(buf.backspace()); // 删整个"中"（3 字节）
        assert_eq!(buf.text(), "a");
        assert_eq!(buf.cursor(), 1);

        assert!(buf.backspace()); // 删 a
        assert_eq!(buf.text(), "");
        assert_eq!(buf.cursor(), 0);

        assert!(!buf.backspace(), "空缓冲区退格应返回 false");
        assert!(buf.text().is_char_boundary(0));
    }

    #[test]
    fn backspace_with_selection_deletes_selection() {
        let mut buf = TextBuffer::from_text("你好世界");
        buf.set_selection(3, 9); // "好世"
        assert!(buf.backspace());
        assert_eq!(buf.text(), "你界");
        assert_eq!(buf.cursor(), 3);
    }

    #[test]
    fn backspace_on_emoji_removes_whole_codepoint() {
        let mut buf = TextBuffer::from_text("a😀");
        assert_eq!(buf.len_bytes(), 5); // 1 + 4
        buf.backspace();
        assert_eq!(buf.text(), "a");
    }

    #[test]
    fn backspace_deletes_modern_emoji_clusters_as_one_unit() {
        for cluster in MODERN_EMOJI_CLUSTERS {
            let mut buffer = TextBuffer::from_text(format!("a{cluster}"));
            assert!(buffer.backspace(), "应能删除 {cluster:?}");
            assert_eq!(buffer.text(), "a", "整簇应一次删除 {cluster:?}");
        }
    }

    #[test]
    fn delete_forward_deletes_modern_emoji_clusters_as_one_unit() {
        for cluster in MODERN_EMOJI_CLUSTERS {
            let mut buffer = TextBuffer::from_text(format!("{cluster}b"));
            buffer.set_cursor(0);
            assert!(buffer.delete_forward(), "应能向前删除 {cluster:?}");
            assert_eq!(buffer.text(), "b", "整簇应一次删除 {cluster:?}");
        }
    }

    #[test]
    fn delete_forward_removes_next_char() {
        let mut buf = TextBuffer::from_text("中a");
        buf.set_cursor(0);
        assert!(buf.delete_forward());
        assert_eq!(buf.text(), "a");
        assert_eq!(buf.cursor(), 0);
    }

    #[test]
    fn delete_word_left_removes_previous_word_and_separators() {
        let mut buf = TextBuffer::from_text("alpha beta  gamma");

        assert!(buf.delete_word_left());
        assert_eq!(buf.text(), "alpha beta  ");
        assert_eq!(buf.cursor(), 12);

        let mut buf = TextBuffer::from_text("alpha beta  gamma");
        buf.set_cursor(12);
        assert!(buf.delete_word_left());
        assert_eq!(buf.text(), "alpha gamma");
        assert_eq!(buf.cursor(), 6);
    }

    #[test]
    fn delete_word_right_removes_word_and_trailing_separators() {
        let mut buf = TextBuffer::from_text("alpha beta  gamma");
        buf.set_cursor(0);

        assert!(buf.delete_word_right());
        assert_eq!(buf.text(), "beta  gamma");
        assert_eq!(buf.cursor(), 0);

        assert!(buf.delete_word_right());
        assert_eq!(buf.text(), "gamma");
        assert_eq!(buf.cursor(), 0);
    }

    #[test]
    fn word_deletion_keeps_clusters_whole_and_undo_restores_once() {
        for text in ["x e\u{301}clair", "x \u{915}\u{93F}\u{915}\u{93E}"] {
            let mut buf = TextBuffer::from_text(text);
            let before = buf.text().to_owned();

            assert!(buf.delete_word_left());
            assert_eq!(buf.text(), "x ", "整簇不得被按词删除拆开：{text:?}");
            assert!(buf.text().is_char_boundary(buf.cursor()));

            assert!(buf.undo());
            assert_eq!(buf.text(), before);
            assert_eq!(buf.cursor(), before.len());
        }
    }

    #[test]
    fn word_deletion_with_selection_deletes_only_selection() {
        let mut buf = TextBuffer::from_text("alpha beta gamma");
        buf.set_selection(6, 10);
        assert!(buf.delete_word_left());
        assert_eq!(buf.text(), "alpha  gamma");
        assert_eq!(buf.cursor(), 6);
    }

    // ---------- 光标吸附 ----------

    #[test]
    fn cursor_snaps_out_of_a_cluster_middle() {
        // "कि" = 辅音 + 元音符号：中间没有合法光标位。
        let mut b = TextBuffer::from_text("कि");
        for i in 0..=b.len_bytes() {
            b.set_cursor(i);
            let cur = b.cursor();
            assert!(
                cur == 0 || cur == b.len_bytes(),
                "光标落在集群中间：set_cursor({i}) -> {cur}"
            );
        }
    }

    #[test]
    fn cursor_snaps_out_of_modern_emoji_clusters() {
        for cluster in MODERN_EMOJI_CLUSTERS {
            let text = format!("a{cluster}b");
            let boundaries = crate::cluster::cluster_boundaries(&text);
            assert_eq!(
                boundaries,
                vec![0, 1, 1 + cluster.len(), text.len()],
                "现代 emoji 序列应是一个整体：{cluster:?}"
            );
            let mut buffer = TextBuffer::from_text(&text);
            for byte in 0..=text.len() {
                buffer.set_cursor(byte);
                assert!(
                    boundaries.contains(&buffer.cursor()),
                    "set_cursor({byte}) 落到 {cluster:?} 的簇中：{}",
                    buffer.cursor()
                );
            }
        }
    }

    #[test]
    fn backspace_deletes_a_whole_cluster_not_half_a_syllable() {
        // "कि" 后按一次 Backspace 应整簇删除（留下空串），而不是只删掉元音符号。
        let mut b = TextBuffer::from_text("कि");
        b.set_cursor(b.len_bytes());
        assert!(b.backspace());
        assert_eq!(b.text(), "", "整簇被删掉，实得 {:?}", b.text());
    }

    #[test]
    fn combining_accent_is_deleted_with_its_base_letter() {
        let text = "e\u{0301}";
        let mut b = TextBuffer::from_text(text);
        b.set_cursor(b.len_bytes());
        assert!(b.backspace());
        assert_eq!(b.text(), "", "重音应与基字母一起删除");
    }

    #[test]
    fn arabic_letters_delete_one_at_a_time() {
        // 与编辑器惯例一致：阿拉伯语每个字母是一簇。
        let text = "مرحبا";
        let mut b = TextBuffer::from_text(text);
        b.set_cursor(b.len_bytes());
        assert!(b.backspace());
        assert_eq!(
            b.text().chars().count(),
            text.chars().count() - 1,
            "只应删掉最后一个字母"
        );
    }
    #[test]
    fn cursor_snaps_to_char_boundary() {
        let mut buf = TextBuffer::from_text("中");
        // 1、2 都落在"中"的字节中间
        buf.set_cursor(1);
        assert_eq!(buf.cursor(), 0);
        buf.set_cursor(2);
        assert_eq!(buf.cursor(), 0);
        buf.set_cursor(3);
        assert_eq!(buf.cursor(), 3);
        // 越界
        buf.set_cursor(999);
        assert_eq!(buf.cursor(), 3);
    }

    #[test]
    fn move_left_right_by_char() {
        let mut buf = TextBuffer::from_text("a中b");
        buf.set_cursor(0);
        assert!(buf.move_right(false));
        assert_eq!(buf.cursor(), 1); // 过了 'a'
        assert!(buf.move_right(false));
        assert_eq!(buf.cursor(), 4); // 过了 '中'
        assert!(buf.move_left(false));
        assert_eq!(buf.cursor(), 1); // 回到 '中' 前
        assert!(!buf.move_left(false) || buf.cursor() == 0);
    }

    #[test]
    fn shift_move_extends_selection() {
        let mut buf = TextBuffer::from_text("abc");
        buf.set_cursor(0);
        buf.move_right(true);
        buf.move_right(true);
        assert_eq!(buf.selection(), Some((0, 2)));
        assert_eq!(buf.selected_text(), Some("ab"));
        // 反向移动会缩短选区
        buf.move_left(true);
        assert_eq!(buf.selection(), Some((0, 1)));
    }

    // ---------- 坐标换算 ----------

    #[test]
    fn x_for_offset_counts_cjk_as_two_cells() {
        let buf = TextBuffer::from_text("a中b");
        let s = style();
        // 边界：0 → 0px, 1 → 8px, 4 → 24px, 5 → 32px
        assert_eq!(buf.x_for_offset(0, &Mono, &s), 0.0);
        assert_eq!(buf.x_for_offset(1, &Mono, &s), 8.0);
        assert_eq!(buf.x_for_offset(4, &Mono, &s), 24.0);
        assert_eq!(buf.x_for_offset(5, &Mono, &s), 32.0);
    }

    #[test]
    fn offset_for_x_picks_nearest_boundary() {
        let mut buf = TextBuffer::from_text("a中b");
        buf.set_cursor(0);
        let s = style();
        // 边界 0/8/24/32
        assert_eq!(buf.offset_for_x(-5.0, &Mono, &s), 0);
        assert_eq!(buf.offset_for_x(3.0, &Mono, &s), 0); // 更靠近 0
        assert_eq!(buf.offset_for_x(9.0, &Mono, &s), 1); // 更靠近 8
        assert_eq!(buf.offset_for_x(15.0, &Mono, &s), 1); // 中点 16 之前
        assert_eq!(buf.offset_for_x(17.0, &Mono, &s), 4); // 中点之后 → '中' 后面
        assert_eq!(buf.offset_for_x(30.0, &Mono, &s), 5); // 更靠近 32
        assert_eq!(buf.offset_for_x(999.0, &Mono, &s), 5); // 超出 → 行尾
    }

    #[test]
    fn offset_roundtrip_through_x() {
        let text = "Hello 你好 Y901";
        let buf = TextBuffer::from_text(text);
        let s = style();
        for (byte, _ch) in text.char_indices() {
            let x = buf.x_for_offset(byte, &Mono, &s);
            let back = buf.offset_for_x(x, &Mono, &s);
            assert_eq!(back, byte, "byte {byte} 经 X 往返后变成 {back}");
        }
        // 末尾
        let end = text.len();
        let x = buf.x_for_offset(end, &Mono, &s);
        assert_eq!(buf.offset_for_x(x, &Mono, &s), end);
    }

    /// `TextBuffer` 的坐标换算必须走 `TextMetrics` 的光标契约，
    /// 而不是在缓冲区里偷偷再按字符累加一遍。
    #[test]
    fn text_buffer_delegates_caret_mapping_to_metrics() {
        struct Probe;

        impl TextMetrics for Probe {
            fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
                Size::new(8.0, 16.0)
            }
            fn caret_x(&self, _text: &str, offset: usize, _style: &TextStyle) -> f32 {
                if offset == 1 {
                    42.0
                } else {
                    0.0
                }
            }
            fn caret_offset(&self, _text: &str, _x: f32, _style: &TextStyle) -> usize {
                2
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }

        let mut buf = TextBuffer::from_text("abc");
        buf.set_cursor(0);
        assert_eq!(buf.x_for_offset(1, &Probe, &style()), 42.0);
        assert_eq!(buf.offset_for_x(0.0, &Probe, &style()), 2);
    }

    #[test]
    fn text_buffer_maps_rtl_carets_through_metrics() {
        struct Rtl;

        impl TextMetrics for Rtl {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }
            fn caret_x(&self, text: &str, offset: usize, _style: &TextStyle) -> f32 {
                (text.chars().count() - text[..offset].chars().count()) as f32 * 8.0
            }
            fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
                let mut best = 0;
                let mut best_dist = (x - self.caret_x(text, 0, style)).abs();
                for (idx, ch) in text.char_indices() {
                    let boundary = idx + ch.len_utf8();
                    let dist = (x - self.caret_x(text, boundary, style)).abs();
                    if dist < best_dist {
                        best = boundary;
                        best_dist = dist;
                    }
                }
                let end = text.len();
                let dist = (x - self.caret_x(text, end, style)).abs();
                if dist < best_dist {
                    best = end;
                }
                best
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }

        let buf = TextBuffer::from_text("abc");
        let style = style();
        assert_eq!(buf.x_for_offset(0, &Rtl, &style), 24.0);
        assert_eq!(buf.x_for_offset(3, &Rtl, &style), 0.0);
        assert_eq!(buf.offset_for_x(24.0, &Rtl, &style), 0);
        assert_eq!(buf.offset_for_x(0.0, &Rtl, &style), 3);
    }

    #[test]
    fn click_places_cursor() {
        let mut buf = TextBuffer::from_text("ab中");
        // 行宽 = 8 + 8 + 16 = 32
        buf.place_cursor_at_x(20.0, &Mono, &style());
        assert_eq!(buf.cursor(), 2); // 落在 "ab" 之后、"中" 之前
        assert!(!buf.has_selection());
    }

    // ---------- 行 ----------

    #[test]
    fn line_bounds_and_measure_are_per_line() {
        let mut buf = TextBuffer::from_text("abc\ndefg");
        assert_eq!(buf.line_start(0), 0);
        assert_eq!(buf.line_end(0), 3);

        // 光标放到第二行中间
        buf.set_cursor(6); // "de|fg"
        assert_eq!(buf.current_line(), (4, 8));
        assert_eq!(buf.current_line_text(), "defg");

        // 行内 X 从行首算起
        let s = style();
        assert_eq!(buf.x_for_offset(4, &Mono, &s), 0.0);
        assert_eq!(buf.x_for_offset(6, &Mono, &s), 16.0);

        // 反向：点 x=17 应落到第二行第 2 个字符之后
        assert_eq!(buf.offset_for_x(17.0, &Mono, &s), 6);
    }

    #[test]
    fn line_bounds_follow_all_unicode_paragraph_separators() {
        let text = "ab\r\ncd\u{2028}ef\u{2029}gh\u{0085}ij\u{001C}kl";
        let mut buf = TextBuffer::from_text(text);

        assert_eq!(buf.line_start(0), 0);
        assert_eq!(buf.line_end(0), 2, "CRLF 之前是行尾");
        assert_eq!(buf.line_start(2), 0, "光标在 CR 上仍属于上一行");
        assert_eq!(buf.line_start(3), 0, "光标在 CRLF 的 LF 上仍属于上一行");
        assert_eq!(buf.line_start(4), 4, "CRLF 必须整体跨过");
        assert_eq!(buf.line_end(4), 6);
        assert_eq!(buf.line_start(9), 9, "U+2028 必须结束一行");
        assert_eq!(buf.line_end(9), 11);
        assert_eq!(buf.line_start(14), 14, "U+2029 必须结束一行");
        assert_eq!(buf.line_end(14), 16);
        assert_eq!(buf.line_start(18), 18, "U+0085 必须结束一行");
        assert_eq!(buf.line_end(18), 20);
        assert_eq!(buf.line_start(21), 21, "U+001C 必须结束一行");
        assert_eq!(buf.line_end(21), 23);

        buf.set_cursor(10);
        assert_eq!(buf.current_line(), (9, 11));
        assert_eq!(buf.current_line_text(), "ef");
        assert!(buf.move_line_start(false));
        assert_eq!(buf.cursor(), 9);
        assert!(buf.move_line_end(false));
        assert_eq!(buf.cursor(), 11);
    }

    #[test]
    fn trailing_paragraph_separator_exposes_an_empty_last_line() {
        let text = "ab\u{2029}";
        let mut buf = TextBuffer::from_text(text);
        assert_eq!(buf.line_end(0), 2);
        assert_eq!(buf.line_start(text.len()), text.len());
        assert_eq!(buf.current_line(), (text.len(), text.len()));
        assert_eq!(buf.current_line_text(), "");
        assert!(!buf.move_line_start(false));
        assert!(!buf.move_line_end(false));
    }

    // ---------- 撤销 / 重做 ----------

    #[test]
    fn undo_is_a_stack_and_redo_mirrors_it() {
        // 只用公开编辑接口，避免测试依赖 `record` 的内部调用时点：
        // 输入("a") → 删除 → 输入("b")，共三步。
        let mut buf = TextBuffer::new();
        buf.insert_str("a");
        assert!(buf.backspace());
        buf.insert_str("b");
        assert_eq!(buf.text(), "b");

        assert!(buf.undo(), "应有可撤销步骤");
        assert_eq!(buf.text(), "", "撤销插入 b → 空");
        assert!(buf.undo());
        assert_eq!(buf.text(), "a", "再撤销删除 → 回到 a");
        assert!(buf.undo());
        assert_eq!(buf.text(), "", "再撤销第一次插入 → 空");
        assert!(!buf.undo(), "到底之后必须返回 false（不是 panic）");

        assert!(buf.redo());
        assert_eq!(buf.text(), "a", "重做第一次插入");
        assert!(buf.redo());
        assert_eq!(buf.text(), "", "重做删除");
        assert!(buf.redo());
        assert_eq!(buf.text(), "b", "重做第二次插入");
        assert!(!buf.redo());
    }

    #[test]
    fn consecutive_typing_coalesces_but_delete_breaks_the_run() {
        let mut buf = TextBuffer::new();
        buf.insert_str("x");
        buf.insert_str("y");
        buf.insert_str("z");
        assert_eq!(buf.text(), "xyz");
        assert_eq!(buf.undo_depth(), 1, "连续输入应合并为一步");
        buf.undo();
        assert_eq!(buf.text(), "");

        let mut buf = TextBuffer::from_text("");
        buf.insert_str("a");
        buf.backspace();
        assert_eq!(buf.text(), "");
        assert_eq!(buf.undo_depth(), 2, "输入 + 删除是两步（删除不可合并）");
    }

    #[test]
    fn caret_movement_breaks_typing_coalescing() {
        let mut buf = TextBuffer::from_text("ab");
        buf.set_cursor(2);
        buf.insert_str("c");
        assert_eq!(buf.text(), "abc");
        assert_eq!(buf.undo_depth(), 1);

        // 光标移动后再输入，必须另起一个撤销步骤。
        assert!(buf.move_left(false));
        buf.insert_str("X");
        assert_eq!(buf.text(), "abXc");
        assert_eq!(buf.undo_depth(), 2);

        assert!(buf.undo());
        assert_eq!(buf.text(), "abc");
        assert!(buf.undo());
        assert_eq!(buf.text(), "ab");
    }

    #[test]
    fn edit_transaction_commits_as_one_undo_step() {
        let mut buf = TextBuffer::from_text("abc");
        buf.set_cursor(3);
        buf.begin_transaction();
        assert!(buf.in_transaction());
        buf.insert_str("d");
        buf.backspace();
        buf.insert_str("XY");
        assert_eq!(buf.text(), "abcXY");
        assert_eq!(buf.undo_depth(), 0, "事务提交前不应写入撤销历史");
        assert!(buf.commit_transaction());
        assert!(!buf.in_transaction());
        assert_eq!(buf.undo_depth(), 1);

        assert!(buf.undo());
        assert_eq!(buf.text(), "abc");
        assert_eq!(buf.cursor(), 3, "撤销应恢复事务开始时的光标");
        assert!(buf.redo());
        assert_eq!(buf.text(), "abcXY");
    }

    #[test]
    fn edit_transaction_nests_and_aborts_cleanly() {
        let mut buf = TextBuffer::from_text("base");
        buf.begin_transaction();
        buf.begin_transaction();
        buf.insert_str("!");
        assert!(!buf.commit_transaction(), "内层提交不结束事务");
        assert!(buf.in_transaction());
        assert!(buf.commit_transaction());
        assert_eq!(buf.text(), "base!");
        assert_eq!(buf.undo_depth(), 1);

        buf.begin_transaction();
        buf.insert_str("lost");
        assert!(buf.abort_transaction());
        assert_eq!(buf.text(), "base!", "中止必须完整回滚事务内修改");
        assert_eq!(buf.undo_depth(), 1, "中止不得新增撤销步骤");
    }

    #[test]
    fn edit_transaction_abort_restores_selection_without_text_changes() {
        let mut buf = TextBuffer::from_text("abc");
        buf.set_cursor(1);
        buf.begin_transaction();
        buf.set_selection(0, 3);
        assert_eq!(buf.selection(), Some((0, 3)));

        assert!(buf.abort_transaction());
        assert_eq!(buf.text(), "abc");
        assert_eq!(buf.cursor(), 1, "中止必须恢复事务开启时的光标");
        assert_eq!(buf.anchor(), 1, "中止必须恢复事务开启时的选区锚点");
        assert_eq!(buf.selection(), None);
        assert_eq!(buf.undo_depth(), 0);
    }

    #[test]
    fn full_buffer_insert_is_a_noop_without_undo_noise() {
        let full = "a".repeat(MAX_TEXT_LEN);
        let mut buf = TextBuffer::from_text(&full);
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN);
        buf.insert_str("b");
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN);
        assert_eq!(buf.undo_depth(), 0, "no-op 插入不得留下撤销快照");

        // 有选区时替换仍应成功释放空间，并记一次编辑。
        buf.set_selection(0, 1);
        buf.insert_str("b");
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN);
        assert_eq!(buf.text().as_bytes()[0], b'b');
        assert_eq!(buf.undo_depth(), 1);
    }

    #[test]
    fn from_text_enforces_the_length_cap_on_a_char_boundary() {
        let huge = "a".repeat(MAX_TEXT_LEN - 1) + "中";
        let buf = TextBuffer::from_text(huge);
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN - 1);
        assert!(buf.text().is_char_boundary(buf.len_bytes()));
    }

    #[test]
    fn multi_byte_insert_that_cannot_fit_is_an_atomic_noop() {
        let near_full = "a".repeat(MAX_TEXT_LEN - 1);
        let mut buf = TextBuffer::from_text(&near_full);
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN - 1);
        // 只剩 1 字节，容不下 3 字节的“中”：不得删掉选区或留下撤销快照。
        assert!(!buf.insert_str("中"));
        assert_eq!(buf.text(), near_full);
        assert_eq!(buf.undo_depth(), 0);

        buf.set_selection(0, 2);
        buf.begin_transaction();
        assert!(buf.insert_str("中"));
        assert_eq!(buf.text().len(), MAX_TEXT_LEN);
        assert!(buf.commit_transaction());
        assert_eq!(buf.undo_depth(), 1);
        assert!(buf.undo());
        assert_eq!(buf.text(), near_full);
    }

    #[test]
    fn max_len_truncation_keeps_grapheme_whole() {
        // 上限切在 emoji ZWJ 簇中间：只回退到 char 边界会留下 `👩` + ZWJ
        // 这种半个簇。必须整个簇一起丢弃。
        let cluster = "👩\u{200D}👩";
        let base = "a".repeat(MAX_TEXT_LEN - 4);
        let buf = TextBuffer::from_text(format!("{base}{cluster}"));
        assert_eq!(buf.text(), base, "上限截断必须回退到簇首而不是簇内");

        // 插入侧同理：剩余 7 字节正好切在 ZWJ 之后（char 边界、非簇边界）。
        let mut buf = TextBuffer::from_text("a".repeat(MAX_TEXT_LEN - 7));
        assert!(!buf.insert_str(cluster));
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN - 7);
        assert_eq!(buf.undo_depth(), 0, "簇内截断的 no-op 不得留下撤销快照");
    }

    #[test]
    fn insert_before_combining_mark_keeps_cursor_after_merged_cluster() {
        // 独立分配的组合重音本身是一个簇；在它前面插入基字母后会与 `a`
        // 合并成 `á` 一个簇。光标必须推到簇尾，否则接下来输入 `b` 会
        // 写进 `a` 与重音之间，变成 `ab́` 而不是 `áb`。
        let mut buf = TextBuffer::from_text("\u{0301}");
        buf.set_cursor(0);
        assert_eq!(buf.cursor(), 0);

        assert!(buf.insert_str("a"));
        assert_eq!(buf.text(), "a\u{0301}");
        assert_eq!(buf.cursor(), 3, "光标必须停在合并后的字素簇之后");

        assert!(buf.insert_str("b"));
        assert_eq!(buf.text(), "a\u{0301}b");
        assert_eq!(buf.cursor(), 4);
        assert_eq!(buf.anchor(), 4);
        assert!(buf.undo());
        assert_eq!(buf.text(), "\u{0301}");
        assert_eq!(buf.cursor(), 0);
    }

    #[test]
    fn history_respects_the_step_limit() {
        let mut buf = TextBuffer::new();
        // 每步之间用删除打断合并，制造大量独立步骤。
        for _ in 0..(HISTORY_MAX_STEPS + 50) {
            buf.insert_str("a");
            buf.record(EditKind::Other);
        }
        assert!(
            buf.undo_depth() <= HISTORY_MAX_STEPS,
            "撤销步数必须有上限，实得 {}",
            buf.undo_depth()
        );
        // 一直撤到底不应 panic，且文本长度单调不增。
        let mut last = buf.text().len();
        while buf.undo() {
            let now = buf.text().len();
            assert!(now <= last, "撤销后文本变长了：{last} → {now}");
            last = now;
        }
    }

    #[test]
    fn history_respects_the_byte_budget() {
        let mut buf = TextBuffer::new();
        // 往同一个缓冲里灌 1 MiB，每次插入都记一步（用 Other 打断合并）。
        let chunk = "x".repeat(64 * 1024);
        for _ in 0..16 {
            buf.insert_str(&chunk);
            buf.record(EditKind::Other);
        }
        assert!(
            buf.history_bytes() <= HISTORY_MAX_BYTES,
            "快照总字节必须受 HISTORY_MAX_BYTES 约束，实得 {}",
            buf.history_bytes()
        );
    }

    #[test]
    fn replace_text_restores_snapped_selection_and_undo() {
        let mut buf = TextBuffer::from_text("old");
        let text = "a👩🏽‍💻b";
        assert!(buf.replace_text(text, 2, 5));
        assert_eq!(buf.text(), text);
        assert_eq!(buf.anchor(), 1);
        assert_eq!(buf.cursor(), 1);
        assert!(buf.can_undo());

        // 同一文本只移动选区，不制造新的撤销步骤。
        let depth = buf.undo_depth();
        assert!(!buf.replace_text(text, text.len(), 1));
        assert_eq!(buf.undo_depth(), depth);
        assert_eq!(buf.anchor(), text.len());
        assert_eq!(buf.cursor(), 1);
        assert_eq!(buf.selection(), Some((1, text.len())));

        assert!(buf.undo());
        assert_eq!(buf.text(), "old");
    }

    #[test]
    fn replace_text_selection_only_change_breaks_typing_coalescing() {
        let mut buf = TextBuffer::from_text("");
        assert!(buf.insert_str("a"));
        assert_eq!(buf.undo_depth(), 1);

        assert!(!buf.replace_text("a", 1, 0), "同文本只更新选区");
        assert_eq!(buf.selection(), Some((0, 1)));
        assert_eq!(buf.undo_depth(), 1, "选区同步不得新增撤销步骤");

        assert!(buf.insert_str("b"));
        assert_eq!(buf.text(), "b");
        assert_eq!(buf.undo_depth(), 2, "选区变化后输入必须另起一步撤销");
        assert!(buf.undo());
        assert_eq!(buf.text(), "a");
        assert!(buf.undo());
        assert_eq!(buf.text(), "");
    }

    #[test]
    fn replace_text_truncates_at_a_utf8_boundary() {
        let mut buf = TextBuffer::new();
        let huge = "a".repeat(MAX_TEXT_LEN - 1) + "中";
        assert!(buf.replace_text(huge, 0, usize::MAX));
        assert_eq!(buf.len_bytes(), MAX_TEXT_LEN - 1);
        assert!(buf.text().is_char_boundary(buf.len_bytes()));
        assert_eq!(buf.cursor(), buf.len_bytes());
    }

    // ---------- 按词移动 / 选词 ----------

    #[test]
    fn word_moves_land_on_word_edges() {
        let mut buf = TextBuffer::from_text("hello brave world");
        assert_eq!(buf.cursor(), 17);
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 12, "world 的词首");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 6, "brave 的词首");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 0, "hello 的词首");
        assert!(!buf.move_word_left(false), "已在开头，不再移动");
        // 约定（与 Ctrl+← 对称）：Ctrl+→ 永远落在**下一个词首**；
        // 最后一个词的下一站就是文本末尾。
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 6, "hello 之后的下一个词首是 brave");
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 12, "再下一站是 world 的词首");
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 17, "最后一个词的下一站是末尾");
        assert!(!buf.move_word_right(false), "已在末尾，不再移动");
    }

    #[test]
    fn word_moves_skip_punctuation_and_whitespace_runs() {
        // 连续标点/空白是一个"非词"区段，应一次跨过。
        let mut buf = TextBuffer::from_text("foo --- bar");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 8, "bar 的词首");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 0, "一次跨过 ' --- ' 到 foo 的词首");
    }

    #[test]
    fn word_operations_follow_uax29_cjk_contractions_and_numeric_segments() {
        let mut buf = TextBuffer::from_text("你好");
        assert_eq!(
            buf.word_range_at(0),
            Some((0, 3)),
            "每个汉字是独立 UAX #29 词段"
        );
        assert_eq!(buf.word_range_at(3), Some((3, 6)));

        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 3, "从末尾跳到第二个汉字词首");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 0, "再跳到第一个汉字词首");
        assert!(!buf.move_word_left(false), "已在开头 no-op");
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 3, "Ctrl+→ 落到下一个词首");
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 6, "最后一个词的下一站是末尾");
        assert!(!buf.move_word_right(false));

        let buf = TextBuffer::from_text("don't stop");
        assert_eq!(buf.word_range_at(2), Some((0, 5)), "缩写中的撇号不拆分词段");
        assert_eq!(buf.word_range_at(5), Some((6, 10)), "分隔段优先选择右侧词");
        let mut buf = TextBuffer::from_text("don't stop");
        buf.set_cursor(0);
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 6, "越过 don't 与紧跟的空白");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 0);
        assert!(buf.select_word_at(1));
        assert_eq!(buf.selection(), Some((0, 5)));

        let buf = TextBuffer::from_text("29.3 km");
        assert_eq!(
            buf.word_range_at(1),
            Some((0, 4)),
            "小数点连接的数值属于同一 UAX #29 词段"
        );
        let mut buf = TextBuffer::from_text("29.3 km");
        buf.set_cursor(0);
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), 5, "数值词段后的下一站是 km");
    }

    #[test]
    fn word_selection_and_deletion_cover_whole_uax29_segments() {
        let mut buf = TextBuffer::from_text("你好");
        assert!(buf.select_word_at(4));
        assert_eq!(buf.selection(), Some((3, 6)));
        buf.set_cursor(6);
        assert!(buf.delete_word_left());
        assert_eq!(buf.text(), "你");
        assert_eq!(buf.cursor(), 3);
        assert!(buf.undo());
        assert_eq!(buf.text(), "你好");
        assert_eq!(buf.cursor(), 6);

        let mut buf = TextBuffer::from_text("don't stop");
        buf.set_cursor(0);
        assert!(buf.delete_word_right());
        assert_eq!(buf.text(), "stop");
        assert_eq!(buf.cursor(), 0);
    }

    #[test]
    fn word_boundaries_never_split_grapheme_clusters() {
        for text in [
            "e\u{301}clair don't 你好",
            "\u{1F469}\u{200D}\u{1F4BB} 29.3 \u{645}\u{631}\u{62D}\u{628}\u{627}",
            "\u{1F1E8}\u{1F1F3} a\u{301} ***",
        ] {
            let boundaries = crate::cluster::cluster_boundaries(text);
            let mut buf = TextBuffer::from_text(text);
            buf.set_cursor(0);
            let mut previous = 0;
            while buf.move_word_right(false) {
                let cursor = buf.cursor();
                assert!(cursor > previous, "词移动必须严格前进：{text:?}");
                assert!(
                    boundaries.contains(&cursor),
                    "词移动落在字素簇内部：{text:?} @ {cursor}"
                );
                previous = cursor;
            }
            assert_eq!(previous, text.len(), "反复 Ctrl+→ 必须到达末尾：{text:?}");

            for &byte in &boundaries {
                let (start, end) = buf
                    .word_range_at(byte)
                    .unwrap_or_else(|| panic!("非空文本必须返回可选区间：{text:?} @ {byte}"));
                assert!(
                    boundaries.contains(&start) && boundaries.contains(&end),
                    "双击选词端点必须位于字素簇边界：{text:?} -> {start}..{end}"
                );
                assert!(start < end, "选词区间不得为空：{text:?} @ {byte}");
            }
        }
    }

    #[test]
    fn word_range_at_selects_the_word_or_the_neighbouring_one() {
        let text = "alpha beta gamma";
        let buf = TextBuffer::from_text(text);
        assert_eq!(buf.word_range_at(7), Some((6, 10)), "点在词内 → 该词");
        // 点在空格上：优先选右边的词（主流编辑器行为）
        assert_eq!(buf.word_range_at(5), Some((6, 10)));
        // 末尾空白右边没有词 → 选左边的词
        let buf = TextBuffer::from_text("alpha ");
        assert_eq!(buf.word_range_at(5), Some((0, 5)));
        // 全是标点：选这串标点本身
        let buf = TextBuffer::from_text("***");
        assert_eq!(buf.word_range_at(1), Some((0, 3)));
        // 空文本没有词
        assert_eq!(TextBuffer::new().word_range_at(0), None);
    }

    #[test]
    fn word_range_never_splits_a_grapheme_cluster() {
        // "e" + 组合重音 是一簇（3 字节），选词不能把它切开。
        let text = "cafe\u{301} bar";
        let buf = TextBuffer::from_text(text);
        let (start, end) = buf.word_range_at(6).expect("空格右侧有词");
        assert_eq!(&text[start..end], "bar");
        let (s2, e2) = buf.word_range_at(0).expect("左侧有词");
        assert_eq!(
            &text[s2..e2],
            "cafe\u{301}",
            "整个 cafe\u{301} 必须一次选中（e 与重音不拆开）"
        );
    }

    #[test]
    fn select_word_at_reports_whether_it_selected_anything() {
        let mut buf = TextBuffer::from_text("one two");
        assert!(buf.select_word_at(6));
        assert_eq!(buf.selection(), Some((4, 7)));
        let mut empty = TextBuffer::new();
        assert!(!empty.select_word_at(0), "空文本选不出词");
    }

    #[test]
    fn empty_buffer_measurements_are_zero() {
        let buf = TextBuffer::new();
        let s = style();
        assert_eq!(buf.x_for_offset(0, &Mono, &s), 0.0);
        assert_eq!(buf.offset_for_x(100.0, &Mono, &s), 0);
        assert_eq!(buf.current_line(), (0, 0));
    }

    #[test]
    fn delete_range_is_atomic_cluster_safe_and_undoable() {
        let text = "a中e\u{0301}z";
        let mut buf = TextBuffer::from_text(text);
        assert_eq!(buf.cursor(), text.len());
        assert!(!buf.delete_range(1..2), "splitting 中 must fail closed");
        assert!(!buf.delete_range(2..2), "empty range must fail closed");
        assert!(!buf.delete_range(0..text.len() + 1));
        assert_eq!(buf.text(), text);
        assert_eq!(buf.undo_depth(), 0);

        assert!(buf.delete_range(1..4));
        assert_eq!(buf.text(), "ae\u{0301}z");
        assert_eq!(buf.cursor(), text.len() - 3);
        assert_eq!(buf.selection(), None);
        assert_eq!(buf.undo_depth(), 1);

        assert!(buf.undo());
        assert_eq!(buf.text(), text);
        assert_eq!(buf.cursor(), text.len());
        assert_eq!(buf.selection(), None);
    }

    #[test]
    fn delete_range_maps_selection_and_outside_caret_safely() {
        let mut buf = TextBuffer::from_text("abcdef");
        buf.set_cursor(5);
        assert!(buf.delete_range(1..3));
        assert_eq!(buf.text(), "adef");
        assert_eq!(buf.cursor(), 3, "caret after deleted range shifts left");

        let mut selected = TextBuffer::from_text("abcdef");
        selected.set_selection(2, 4);
        assert!(selected.delete_range(1..5));
        assert_eq!(selected.text(), "af");
        assert_eq!(selected.anchor(), 1);
        assert_eq!(selected.cursor(), 1);
        assert_eq!(selected.selection(), None);
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn replace_range_is_atomic_cluster_safe_and_undoable() {
        let text = "a中e\u{0301}z";
        let mut buf = TextBuffer::from_text(text);
        buf.set_cursor(4);
        assert!(
            !buf.replace_range(2..3, "X"),
            "splitting 中 must fail closed"
        );
        assert!(
            !buf.replace_range(5..3, "X"),
            "reversed range must fail closed"
        );
        assert!(!buf.replace_range(0..text.len() + 1, "X"));
        assert!(!buf.replace_range(0..text.len(), "X".repeat(MAX_TEXT_LEN + 1).as_str()));
        assert_eq!(buf.text(), text);
        assert_eq!(buf.cursor(), 4);
        assert_eq!(buf.undo_depth(), 0);

        assert!(buf.replace_range(1..4, "文"));
        assert_eq!(buf.text(), "a文e\u{0301}z");
        assert_eq!(buf.cursor(), 4);
        assert_eq!(buf.anchor(), 4);
        assert_eq!(buf.selection(), None);
        assert_eq!(buf.undo_depth(), 1);

        assert!(buf.undo());
        assert_eq!(buf.text(), text);
        assert_eq!(buf.cursor(), 4);
        assert_eq!(buf.selection(), None);
    }

    #[test]
    fn replace_range_supports_insert_delete_and_settles_selection_boundaries() {
        let mut inserted = TextBuffer::from_text("ab");
        inserted.set_selection(1, 1);
        assert!(inserted.replace_range(1..1, "中"));
        assert_eq!(inserted.text(), "a中b");
        assert_eq!(inserted.cursor(), 4);
        assert_eq!(inserted.anchor(), 4);
        assert_eq!(inserted.undo_depth(), 1);

        let mut deleted = TextBuffer::from_text("abcdef");
        deleted.set_selection(4, 2);
        assert!(deleted.replace_range(1..5, ""));
        assert_eq!(deleted.text(), "af");
        assert_eq!(deleted.anchor(), 1);
        assert_eq!(deleted.cursor(), 1);
        assert!(!deleted.replace_range(1..1, ""));
        assert_eq!(deleted.undo_depth(), 1, "empty insert must be a no-op");

        let mut merged = TextBuffer::from_text("\u{0301}");
        merged.set_selection(0, 0);
        assert!(merged.replace_range(0..0, "e"));
        assert_eq!(merged.text(), "e\u{0301}");
        assert_eq!(
            merged.cursor(),
            3,
            "caret must settle after the merged cluster"
        );
        assert_eq!(merged.anchor(), 3);
    }
}
