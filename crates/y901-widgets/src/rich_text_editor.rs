//! 富文本编辑器（`RichTextEditor`）。
//!
//! 这是建立在 [`crate::rich_text`] 的真实文档模型之上的可编辑控件，而不是把
//! Markdown/HTML 塞进一段伪富文本字符串：
//!
//! - 文档是 `Vec<Block>`，段落由多个带 [`InlineStyle`] 的 [`Span`] 组成；
//! - 光标和选区位置是 [`RichTextPosition`]（块下标 + 段内 UTF-8 字节偏移），
//!   所有偏移都会吸附到 UAX #29 扩展字素簇边界；
//! - 测量、折行、绘制和代码块渲染复用 [`StyledText`]；编辑器只负责文档编辑语义。
//!
//! ## 可编辑范围
//!
//! [`Block::Paragraph`] 可编辑；[`Block::Code`] 是只读块。光标不会落到代码块
//! 内部，无选区导航会跳过代码块。选区不能跨越代码块：`Ctrl+A` 只选择当前光标
//! 所在的连续段落组，`Shift` 扩展在遇到代码块边界时停止，从而保证任何删除或
//! 样式操作都不会改写只读代码块。
//!
//! ## 样式规则
//!
//! - 有选区时，`Ctrl+B` / `Ctrl+I` 只切换被选中文字对应 span 的粗体/斜体位，
//!   保留每个 span 原有的颜色与字号；若选区文本已全部启用该样式则统一关闭，
//!   否则统一开启。
//! - 无选区（或选区不含正文）时，切换的是“后续输入样式”（pending typing
//!   style），新插入的文字继承它；光标/选区移动会清除该待定样式。
//! - 无待定样式时，插入文字继承插入点前一个字符的样式；替换选区时继承选区
//!   起点的样式。
//! - `Enter` 在光标处拆段，新段继承插入点样式；段首退格/段尾删除只合并相邻
//!   的两个段落，遇到代码块时拒绝操作。
//!
//! ## v1 边界
//!
//! 本实现刻意不声称是完整生产级富文本编辑器：
//!
//! - IME preedit/composition 只在聚焦的可编辑段落内有状态：组合串作为覆盖层
//!   绘制，不写入文档与撤销历史；`Text` 提交后才走正常插入路径，清空
//!   `Compose*` 快照或按 `Esc` 取消。代码块与无段落文档安全忽略组合事件；
//! - 代码块只读，不做语法高亮或编辑；
//! - 上下移动与 Home/End 消费 [`StyledText`] 的共享折行/双向重排几何：
//!   连续上下移动保留目标 X，软折行与 Bidi run 边界保留插入符亲和；布局尚未
//!   建立时回退到逻辑行导航；
//! - `Ctrl+←/→` 与 `Ctrl+Backspace/Delete` 复用 [`y901_ui::TextBuffer`] 的
//!   UAX #29 词边界，并限制在当前连续段落组内；
//! - 鼠标左键点击/拖拽通过 [`StyledText`] 的共享排版几何定位光标与选区，
//!   平台双击窗口内同位置再次点击会选中所在 UAX #29 词段；点击只读代码块
//!   不会移动光标。正文与代码块仍由 [`StyledText`] 绘制，编辑器补充主题背景、
//!   焦点环、选区高亮、preedit 覆盖层与插入符；
//! - 剪贴板只承载纯文本（不保留 span 样式），撤销/重做基于有界快照栈。

use std::collections::VecDeque;
use std::ops::Range;
use std::time::{Duration, Instant};

use y901_ui::layout::LayoutCache;
use y901_ui::text::MAX_TEXT_LEN;
use y901_ui::typography::TypographyMetrics;
use y901_ui::{
    Clipboard, Color, Command, Composition, Constraints, Cursor, DocumentSelection, Edges,
    EventCtx, EventResult, FlexItem, FontGeneration, InputKind, Json, Key, Modifiers, MouseButton,
    NullClipboard, Pos, Rect, RenderCtx, Role, Semantics, Size, State, TextBuffer, TextCaret,
    TextDirection, TextMetrics, TextStoreCapabilities, TextStoreRevision, TextStoreSnapshot,
    TextStyle, TypographyStyle, UiEvent, Widget, DEFAULT_DOUBLE_CLICK_WINDOW,
};

use crate::rich_text::{
    Block, InlineStyle, Span, StyledCaretGeometry, StyledCaretStop, StyledText,
};
use crate::text_input::{
    ime_surrounding_window, paint_preedit_composition, preedit_after_x, preedit_cursor_x_in_shape,
    preedit_origin_x, shape_visual_text,
};

/// 撤销/重做最多保留多少步。
const HISTORY_MAX_STEPS: usize = 128;
/// 撤销/重做快照涉及的正文总字节预算上限（单步超过预算时仍保留最近一步）。
const HISTORY_MAX_BYTES: usize = 4 * 1024 * 1024;
/// 插入符线宽（与 `TextInput`/`TextArea` 保持一致）。
const CARET_W: f32 = 1.5;

/// 富文本中的逻辑位置。
///
/// `block` 是文档块下标；`offset` 是**该段落纯文本内**的 UTF-8 字节偏移。
/// 位置始终吸附到扩展字素簇边界，不会落在 UTF-8 字符或 emoji ZWJ/组合记号
/// 序列内部。当文档没有任何段落（例如只有代码块）时，光标使用
/// `block == blocks.len(), offset == 0` 作为“末尾新建段落”的虚拟插入点。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RichTextPosition {
    /// 文档块下标。
    pub block: usize,
    /// 段落纯文本内的 UTF-8 字节偏移（半开区间上的插入点）。
    pub offset: usize,
}

impl RichTextPosition {
    /// 构造一个位置；实际写入光标/选区前会经过块类型、范围与字素簇吸附校验。
    pub const fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}

#[derive(Clone)]
struct EditSnapshot {
    blocks: Vec<Block>,
    anchor: RichTextPosition,
    focus: RichTextPosition,
    pending_style: Option<InlineStyle>,
}

struct RichTextEditorState {
    blocks: Vec<Block>,
    anchor: RichTextPosition,
    focus: RichTextPosition,
    pending_style: Option<InlineStyle>,
    preedit: Composition,
    dragging: bool,
    capture_owned: bool,
    undo: VecDeque<EditSnapshot>,
    redo: VecDeque<EditSnapshot>,
    undo_bytes: usize,
    redo_bytes: usize,
}

#[derive(Clone)]
struct PreeditGeometry {
    text: String,
    width: f32,
    direction: TextDirection,
    carets: Vec<TextCaret>,
    typography: Option<TypographyStyle>,
    scale: f32,
    generation: Option<FontGeneration>,
}

impl PreeditGeometry {
    fn matches(
        &self,
        text: &str,
        typography: Option<&TypographyStyle>,
        scale: f32,
        generation: Option<FontGeneration>,
    ) -> bool {
        self.text == text
            && self.typography.as_ref() == typography
            && (self.scale - scale).abs() <= 0.0001
            && self.generation == generation
    }

    fn caret_x(&self, base_x: f32, preedit: &Composition) -> f32 {
        let origin_x = preedit_origin_x(base_x, self.direction, self.width);
        if let Some(caret) = preedit
            .cursor()
            .and_then(|cursor| self.carets.iter().find(|caret| caret.offset == cursor))
        {
            return origin_x + caret.x;
        }
        preedit_after_x(base_x, self.direction, self.width)
    }
}

#[derive(Clone, Copy)]
enum StyleFlag {
    Bold,
    Italic,
}

impl StyleFlag {
    fn get(self, style: InlineStyle) -> bool {
        match self {
            Self::Bold => style.bold,
            Self::Italic => style.italic,
        }
    }

    fn set(self, style: &mut InlineStyle, value: bool) {
        match self {
            Self::Bold => style.bold = value,
            Self::Italic => style.italic = value,
        }
    }
}

fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn ceil_char_boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

fn normalize_paragraph_with_fallback(spans: Vec<Span>, fallback: InlineStyle) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    let mut empty_style = None;
    for span in spans {
        if span.text.is_empty() {
            if empty_style.is_none() {
                empty_style = Some(span.style);
            }
            continue;
        }
        if let Some(last) = out.last_mut() {
            if last.style == span.style {
                last.text.push_str(&span.text);
                continue;
            }
        }
        out.push(span);
    }
    if out.is_empty() {
        out.push(Span::styled(String::new(), empty_style.unwrap_or(fallback)));
    }
    out
}

fn normalize_paragraph(spans: Vec<Span>) -> Vec<Span> {
    normalize_paragraph_with_fallback(spans, InlineStyle::default())
}

fn normalize_blocks(blocks: Vec<Block>) -> Vec<Block> {
    blocks
        .into_iter()
        .map(|block| match block {
            Block::Paragraph(spans) => Block::Paragraph(normalize_paragraph(spans)),
            other => other,
        })
        .collect()
}

fn paragraph_text_len(spans: &[Span]) -> usize {
    spans.iter().map(|span| span.text.len()).sum()
}

fn paragraph_text(spans: &[Span]) -> String {
    let mut text = String::with_capacity(paragraph_text_len(spans));
    for span in spans {
        text.push_str(&span.text);
    }
    text
}

fn block_text_len(block: &Block) -> usize {
    match block {
        Block::Paragraph(spans) => paragraph_text_len(spans),
        Block::Code { lines, .. } => {
            lines.iter().map(String::len).sum::<usize>() + lines.len().saturating_sub(1)
        }
    }
}

fn block_plain_text_into(block: &Block, out: &mut String) {
    match block {
        Block::Paragraph(spans) => {
            for span in spans {
                out.push_str(&span.text);
            }
        }
        Block::Code { lines, .. } => {
            for (index, line) in lines.iter().enumerate() {
                if index > 0 {
                    out.push('\n');
                }
                out.push_str(line);
            }
        }
    }
}

fn blocks_plain_len(blocks: &[Block]) -> usize {
    blocks.iter().map(block_text_len).sum::<usize>() + blocks.len().saturating_sub(1)
}

fn blocks_from_plain_text(text: &str) -> Vec<Block> {
    let end = if text.len() > MAX_TEXT_LEN {
        y901_ui::snap(text, MAX_TEXT_LEN)
    } else {
        text.len()
    };
    let text = text.get(..end).unwrap_or("");
    y901_ui::paragraph_ranges(text)
        .into_iter()
        .map(|range| Block::Paragraph(vec![Span::new(&text[range])]))
        .collect()
}

/// 插入/合并后可能形成跨边界字素簇；优先向后吸附，保证光标停在完整簇之后。
fn snap_forward(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    let snapped = y901_ui::snap(text, clamped);
    if snapped < clamped {
        y901_ui::next_boundary(text, snapped).unwrap_or(text.len())
    } else {
        snapped
    }
}

fn split_spans_at(spans: &[Span], offset: usize) -> (Vec<Span>, Vec<Span>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut cursor = 0usize;
    for span in spans {
        let start = cursor;
        let end = start + span.text.len();
        cursor = end;
        if offset <= start {
            right.push(span.clone());
        } else if offset >= end {
            left.push(span.clone());
        } else {
            let local = floor_char_boundary(&span.text, offset - start);
            if local > 0 {
                if let Some(prefix) = span.text.get(..local) {
                    left.push(Span::styled(prefix.to_string(), span.style));
                }
            }
            if local < span.text.len() {
                if let Some(suffix) = span.text.get(local..) {
                    right.push(Span::styled(suffix.to_string(), span.style));
                }
            }
        }
    }
    (left, right)
}

fn style_at_offset(spans: &[Span], offset: usize) -> InlineStyle {
    let offset = offset.min(paragraph_text_len(spans));
    let mut cursor = 0usize;
    let mut style_before = None;
    let mut style_at_start = None;
    let mut empty_style = None;
    for span in spans {
        let start = cursor;
        let end = start + span.text.len();
        cursor = end;
        if span.text.is_empty() {
            if start == offset && empty_style.is_none() {
                empty_style = Some(span.style);
            }
            continue;
        }
        if offset >= end {
            style_before = Some(span.style);
        } else if offset <= start {
            if style_at_start.is_none() {
                style_at_start = Some(span.style);
            }
        } else {
            return span.style;
        }
    }
    style_before
        .or(empty_style)
        .or(style_at_start)
        .or_else(|| spans.first().map(|span| span.style))
        .unwrap_or_default()
}

fn delete_span_range(spans: &[Span], start: usize, end: usize, fallback: InlineStyle) -> Vec<Span> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for span in spans {
        let span_start = cursor;
        let span_end = span_start + span.text.len();
        cursor = span_end;
        if span.text.is_empty() {
            continue;
        }
        if span_end <= start || span_start >= end {
            out.push(span.clone());
            continue;
        }
        let cut_start = start.saturating_sub(span_start).min(span.text.len());
        let cut_end = end.saturating_sub(span_start).min(span.text.len());
        let prefix_end = floor_char_boundary(&span.text, cut_start);
        let suffix_start = ceil_char_boundary(&span.text, cut_end);
        if prefix_end > 0 {
            if let Some(prefix) = span.text.get(..prefix_end) {
                out.push(Span::styled(prefix.to_string(), span.style));
            }
        }
        if suffix_start < span.text.len() {
            if let Some(suffix) = span.text.get(suffix_start..) {
                out.push(Span::styled(suffix.to_string(), span.style));
            }
        }
    }
    normalize_paragraph_with_fallback(out, fallback)
}

fn transform_span_style_range(
    spans: &[Span],
    start: usize,
    end: usize,
    flag: StyleFlag,
    target: bool,
) -> Vec<Span> {
    let fallback = spans.first().map(|span| span.style).unwrap_or_default();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for span in spans {
        let span_start = cursor;
        let span_end = span_start + span.text.len();
        cursor = span_end;
        if span_end <= start || span_start >= end {
            out.push(span.clone());
            continue;
        }
        let overlap_start = start.max(span_start);
        let overlap_end = end.min(span_end);
        let local_start = floor_char_boundary(&span.text, overlap_start.saturating_sub(span_start));
        let local_end = ceil_char_boundary(&span.text, overlap_end.saturating_sub(span_start));
        if local_start > 0 {
            if let Some(prefix) = span.text.get(..local_start) {
                out.push(Span::styled(prefix.to_string(), span.style));
            }
        }
        if local_start < local_end {
            if let Some(middle) = span.text.get(local_start..local_end) {
                let mut style = span.style;
                flag.set(&mut style, target);
                out.push(Span::styled(middle.to_string(), style));
            }
        }
        if local_end < span.text.len() {
            if let Some(suffix) = span.text.get(local_end..) {
                out.push(Span::styled(suffix.to_string(), span.style));
            }
        }
    }
    normalize_paragraph_with_fallback(out, fallback)
}

fn span_range_flag_state(
    spans: &[Span],
    start: usize,
    end: usize,
    flag: StyleFlag,
) -> Option<bool> {
    let mut saw_text = false;
    let mut all_enabled = true;
    let mut cursor = 0usize;
    for span in spans {
        let span_start = cursor;
        let span_end = span_start + span.text.len();
        cursor = span_end;
        if start.max(span_start) < end.min(span_end) {
            saw_text = true;
            if !flag.get(span.style) {
                all_enabled = false;
            }
        }
    }
    saw_text.then_some(all_enabled)
}

fn snapshot_bytes(snapshot: &EditSnapshot) -> usize {
    blocks_plain_len(&snapshot.blocks)
}

fn trim_history(history: &mut VecDeque<EditSnapshot>, bytes: &mut usize) {
    while history.len() > HISTORY_MAX_STEPS || (*bytes > HISTORY_MAX_BYTES && history.len() > 1) {
        let Some(dropped) = history.pop_front() else {
            break;
        };
        *bytes = bytes.saturating_sub(snapshot_bytes(&dropped));
    }
}

fn cluster_column(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    let boundaries = y901_ui::cluster_boundaries(text);
    boundaries
        .iter()
        .take_while(|&&boundary| boundary < clamped)
        .count()
}

fn offset_at_column(text: &str, line: &Range<usize>, column: usize) -> usize {
    let start = line.start.min(text.len());
    let end = line.end.min(text.len()).max(start);
    let line_text = text.get(start..end).unwrap_or("");
    let boundaries = y901_ui::cluster_boundaries(line_text);
    let index = column.min(boundaries.len().saturating_sub(1));
    let local = boundaries.get(index).copied().unwrap_or(line_text.len());
    start.saturating_add(local).min(text.len())
}

fn line_index_at_offset(lines: &[Range<usize>], offset: usize) -> usize {
    let mut fallback = 0usize;
    for (index, line) in lines.iter().enumerate() {
        if offset >= line.start {
            fallback = index;
        }
        if offset <= line.end {
            return index;
        }
    }
    fallback.min(lines.len().saturating_sub(1))
}

type TextChangeCallback = Box<dyn FnMut(&str)>;

/// 可编辑的多块富文本控件。
///
/// 文档以 [`Block`] 列表为唯一真相，内部 [`StyledText`] 只保存同一份块的排版
/// 镜像；每次文本/样式变化都会同步并失效其布局缓存。
pub struct RichTextEditor {
    blocks: Vec<Block>,
    inner: StyledText,
    anchor: RichTextPosition,
    focus: RichTextPosition,
    visual_caret_hint: Option<StyledCaretStop>,
    vertical_goal_x: Option<f32>,
    last_click: Option<(Instant, Pos)>,
    double_click_window: Duration,
    double_click_window_explicit: bool,
    pending_style: Option<InlineStyle>,
    undo: VecDeque<EditSnapshot>,
    redo: VecDeque<EditSnapshot>,
    undo_bytes: usize,
    redo_bytes: usize,
    revision: u64,
    text_epoch: u64,
    text_store_revision: TextStoreRevision,
    label: String,
    disabled: bool,
    focused: bool,
    focus_visible: bool,
    preedit: Composition,
    preedit_geometry: Option<PreeditGeometry>,
    dragging: bool,
    capture_owned: bool,
    clipboard: Box<dyn Clipboard>,
    on_change: Option<TextChangeCallback>,
    change_command: Option<Command>,
}

impl RichTextEditor {
    /// 新建一个只含空段落、光标位于段首的富文本编辑器。
    pub fn new(id: impl Into<String>) -> Self {
        let blocks = vec![Block::Paragraph(vec![Span::new("")])];
        let mut inner = StyledText::new(id);
        inner.update(blocks.clone());
        Self {
            blocks,
            inner,
            anchor: RichTextPosition::new(0, 0),
            focus: RichTextPosition::new(0, 0),
            visual_caret_hint: None,
            vertical_goal_x: None,
            last_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            pending_style: None,
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            undo_bytes: 0,
            redo_bytes: 0,
            revision: 0,
            text_epoch: 0,
            text_store_revision: TextStoreRevision::new(0),
            label: String::new(),
            disabled: false,
            focused: false,
            focus_visible: false,
            preedit: Composition::empty(),
            preedit_geometry: None,
            dragging: false,
            capture_owned: false,
            clipboard: Box::new(NullClipboard),
            on_change: None,
            change_command: None,
        }
    }

    /// 用既有块列表构造编辑器，光标落在最后一个可编辑段落的末尾。
    ///
    /// 空段会保留一个零长度 span 作为输入样式；相邻同样式 span 会被合并。
    /// 空白/超长处理与 [`RichTextEditor::set_blocks`] 相同。
    pub fn from_blocks(id: impl Into<String>, blocks: Vec<Block>) -> Self {
        let mut editor = Self::new(id);
        editor.set_blocks(blocks);
        editor
    }

    /// 用纯文本构造编辑器。
    ///
    /// Unicode 段落分隔符（LF、CR、CRLF 等）会拆成独立的 [`Block::Paragraph`]；
    /// 文本超过 `MAX_TEXT_LEN` 时在字素簇边界截断。光标落在末尾。
    pub fn from_plain_text(id: impl Into<String>, text: impl Into<String>) -> Self {
        let mut editor = Self::new(id);
        editor.set_plain_text(text);
        editor
    }

    /// 设置完整 Typography 样式并转交给内部 [`StyledText`]。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.inner = self.inner.typography(style);
        self
    }

    /// 设置代码块背景色。
    pub fn code_background(mut self, color: Color) -> Self {
        self.inner = self.inner.code_background(color);
        self
    }

    /// 设置 Flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.inner = self.inner.flex_item(item);
        self
    }

    /// 设置禁用状态；禁用后不可聚焦，事件不会修改文档或选区。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        if disabled {
            self.focused = false;
            self.focus_visible = false;
            self.preedit.clear();
            self.preedit_geometry = None;
            self.dragging = false;
            self.last_click = None;
        }
        self
    }

    /// 设置无障碍名称。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 注入纯文本剪贴板实现。
    pub fn with_clipboard(mut self, clipboard: Box<dyn Clipboard>) -> Self {
        self.clipboard = clipboard;
        self
    }

    /// 设置双击选词的最大间隔；未调用时跟随 `UiTree` 注入的平台值。
    ///
    /// 与 [`TextInput`](crate::text_input::TextInput) /
    /// [`TextArea`](crate::text_area::TextArea) 一致：显式覆盖优先于树级平台值。
    pub fn double_click_window(mut self, window: Duration) -> Self {
        self.double_click_window = window;
        self.double_click_window_explicit = true;
        self
    }

    /// 当前双击选词间隔。
    pub fn get_double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 正文纯文本变化回调。
    ///
    /// 键盘/粘贴/剪切/删除/撤销重做以及事件动作导致的正文变化都会调用；
    /// 仅样式变化、光标移动、程序侧 [`RichTextEditor::set_blocks`] /
    /// [`RichTextEditor::set_plain_text`] 不会触发回调。
    pub fn on_change(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 正文变化命令；事件导致的正文变化后发出一条。
    ///
    /// 参数为 `{"text", "len", "cursor", "anchor"}`，其中 `len`/`cursor`/`anchor`
    /// 都是相对 `plain_text()` 结果的 UTF-8 字节量。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 只读访问内部 [`StyledText`]。
    ///
    /// 不提供可变访问，避免外部替换块列表让编辑器文档与排版镜像失步。
    pub fn inner(&self) -> &StyledText {
        &self.inner
    }

    /// 取出内部 [`StyledText`]；编辑器自身的选区、历史与回调状态会被丢弃。
    pub fn into_inner(self) -> StyledText {
        self.inner
    }

    /// 当前块列表（只读）。
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// 当前文档的纯文本。
    ///
    /// 同一段落内 span 直接拼接；代码块内部行以 `\n` 连接；块与块之间也以
    /// 一个 `\n` 分隔。这是剪贴板、语义 `value` 与无障碍选区偏移的统一基准。
    pub fn plain_text(&self) -> String {
        let mut out = String::with_capacity(blocks_plain_len(&self.blocks));
        for (index, block) in self.blocks.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            block_plain_text_into(block, &mut out);
        }
        out
    }

    /// 当前已提交文本存储修订号。
    ///
    /// 正文、可线性表达的正文选区或已提交编辑历史变化时递增；IME preedit 的
    /// 开始、更新与取消不推进该值。渲染、滚动与光标闪烁同样不推进。
    pub fn text_store_revision(&self) -> TextStoreRevision {
        self.text_store_revision
    }

    /// 截取一个经校验的只读 IME surrounding-text 快照。
    ///
    /// `window` 是完整 [`RichTextEditor::plain_text`] 中的 UTF-8 字节半开区间，
    /// 必须完整落在当前光标所在连续段落组内（含组内段落分隔符）、两端处于
    /// 扩展字素簇边界且包含完整选区。禁用控件、活动组合态、只读代码块范围
    /// 或非法窗口一律 fail closed 返回 `None`。
    pub fn text_store_snapshot(
        &self,
        window: Range<usize>,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        let text = self.plain_text();
        self.text_store_snapshot_from(&text, window, capabilities)
    }

    /// 活动光标位置（选区 focus 端）。
    pub fn cursor(&self) -> RichTextPosition {
        self.focus
    }

    /// 选区锚点位置。
    pub fn anchor(&self) -> RichTextPosition {
        self.anchor
    }

    /// 规范化选区（文档顺序 `(start, end)`）；无选区返回 `None`。
    pub fn selection(&self) -> Option<(RichTextPosition, RichTextPosition)> {
        if self.anchor == self.focus {
            None
        } else if self.anchor < self.focus {
            Some((self.anchor, self.focus))
        } else {
            Some((self.focus, self.anchor))
        }
    }

    fn has_selection(&self) -> bool {
        self.anchor != self.focus
    }

    /// 选区对应的纯文本；无选区返回 `None`。
    pub fn selected_plain_text(&self) -> Option<String> {
        let (start, end) = self.selection()?;
        if start.block == end.block {
            let Some(Block::Paragraph(spans)) = self.blocks.get(start.block) else {
                return None;
            };
            let text = paragraph_text(spans);
            return text
                .get(start.offset.min(text.len())..end.offset.min(text.len()))
                .map(str::to_string);
        }
        let Some(Block::Paragraph(first_spans)) = self.blocks.get(start.block) else {
            return None;
        };
        let first_text = paragraph_text(first_spans);
        let mut out = String::new();
        out.push_str(first_text.get(start.offset.min(first_text.len())..)?);
        for block_index in (start.block + 1)..=end.block {
            out.push('\n');
            let block = self.blocks.get(block_index)?;
            if block_index == end.block {
                let Block::Paragraph(spans) = block else {
                    return None;
                };
                let text = paragraph_text(spans);
                out.push_str(text.get(..end.offset.min(text.len()))?);
            } else {
                block_plain_text_into(block, &mut out);
            }
        }
        Some(out)
    }

    /// 是否还有可撤销步骤。
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// 是否还有可重做步骤。
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 整体替换文档并清空撤销/重做历史，光标移到最后一个可编辑段末尾。
    ///
    /// 空白段落会规范化为一个零长度 span，相邻同样式 span 会合并；代码块
    /// 保持原样。
    pub fn set_blocks(&mut self, blocks: Vec<Block>) {
        self.blocks = normalize_blocks(blocks);
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.redo_bytes = 0;
        self.pending_style = None;
        self.preedit.clear();
        self.preedit_geometry = None;
        self.visual_caret_hint = None;
        self.vertical_goal_x = None;
        self.dragging = false;
        self.last_click = None;
        self.focus = self.end_of_last_paragraph();
        self.anchor = self.focus;
        self.inner.update(self.blocks.clone());
        self.bump_revision();
        self.bump_text_store_revision();
        self.text_epoch = self.text_epoch.wrapping_add(1);
    }

    /// 用纯文本替换文档并清空历史；段落分隔符规则见 [`RichTextEditor::from_plain_text`]。
    pub fn set_plain_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.set_blocks(blocks_from_plain_text(&text));
    }

    /// 设置光标并清除选区；位置会吸附到可编辑段落内的字素簇边界并清除待定样式。
    ///
    /// 返回位置/选区是否发生变化。指向代码块的位置会跳到其后的最近段落段首；
    /// 若其后没有段落则回退到前一段落末尾；文档没有段落时使用虚拟末尾插入点。
    pub fn set_cursor(&mut self, position: RichTextPosition) -> bool {
        let target = self.sanitize_position(position);
        let before = (self.anchor, self.focus, self.pending_style);
        self.anchor = target;
        self.focus = target;
        self.pending_style = None;
        let changed = (self.anchor, self.focus, self.pending_style) != before;
        if changed {
            let selection_changed = (self.anchor, self.focus) != (before.0, before.1);
            self.preedit.clear();
            self.preedit_geometry = None;
            self.visual_caret_hint = None;
            self.vertical_goal_x = None;
            self.bump_revision();
            if selection_changed {
                self.bump_text_store_revision();
            }
        }
        changed
    }

    /// 设置选区（`anchor` 与活动端 `focus`）；两端都会吸附到字素簇边界并清除待定样式。
    ///
    /// 若两端位于被代码块隔开的不同可编辑组，操作 fail-closed，返回 `false`
    /// 且原选区保持不变。返回 `true` 表示状态确实发生变化。
    pub fn set_selection(&mut self, anchor: RichTextPosition, focus: RichTextPosition) -> bool {
        let anchor = self.sanitize_position(anchor);
        let focus = self.sanitize_position(focus);
        if anchor != focus && !self.positions_in_same_editable_group(anchor, focus) {
            return false;
        }
        let before = (self.anchor, self.focus, self.pending_style);
        self.anchor = anchor;
        self.focus = focus;
        self.pending_style = None;
        let changed = (self.anchor, self.focus, self.pending_style) != before;
        if changed {
            let selection_changed = (self.anchor, self.focus) != (before.0, before.1);
            self.preedit.clear();
            self.preedit_geometry = None;
            self.visual_caret_hint = None;
            self.vertical_goal_x = None;
            self.bump_revision();
            if selection_changed {
                self.bump_text_store_revision();
            }
        }
        changed
    }

    /// 选择当前光标所在的连续段落组；遇到代码块边界不会跨过去。
    pub fn select_all(&mut self) -> bool {
        let Some(group) = self.editable_group_at(self.focus.block) else {
            return false;
        };
        let start = RichTextPosition::new(group.start, 0);
        let end_block = group.end.saturating_sub(1);
        let end = RichTextPosition::new(end_block, self.paragraph_len_at(end_block));
        let before = (self.anchor, self.focus, self.pending_style);
        self.anchor = start;
        self.focus = end;
        self.pending_style = None;
        let changed = (self.anchor, self.focus, self.pending_style) != before;
        if changed {
            let selection_changed = (self.anchor, self.focus) != (before.0, before.1);
            self.preedit.clear();
            self.preedit_geometry = None;
            self.visual_caret_hint = None;
            self.vertical_goal_x = None;
            self.bump_revision();
            if selection_changed {
                self.bump_text_store_revision();
            }
        }
        changed
    }

    /// 在活动光标/选区处插入纯文本，返回是否实际修改了文档。
    ///
    /// 有选区时先删除选区；文本中的 Unicode 段落分隔符会拆成多个段落。
    /// 若插入会使纯文本超过 `MAX_TEXT_LEN`，整次编辑原子回滚并返回 `false`。
    pub fn insert_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        self.apply_edit(|editor| editor.insert_text_inner(text))
    }

    /// 在活动光标/选区处插入一个段落分隔（`Enter`），返回是否修改了文档。
    ///
    /// 有选区时先删除选区；随后把当前段落拆成两个段落，新段继承插入点样式。
    pub fn insert_paragraph_break(&mut self) -> bool {
        self.apply_edit(|editor| {
            let style = editor.insertion_style_for_replacement();
            let mut changed = if editor.has_selection() {
                editor.delete_selection_inner()
            } else {
                false
            };
            changed |= editor.split_at_cursor_inner(style);
            changed
        })
    }

    /// 退格：删除选区；否则删除光标前一个字素簇；在段首可合并相邻的上一段。
    ///
    /// 遇到只读代码块或文档/段落边界时无操作并返回 `false`。
    pub fn backspace(&mut self) -> bool {
        self.apply_edit(|editor| editor.backspace_inner())
    }

    /// 向前删除：删除选区；否则删除光标后一个字素簇；在段尾可合并相邻的下一段。
    ///
    /// 遇到只读代码块或文档/段落边界时无操作并返回 `false`。
    pub fn delete_forward(&mut self) -> bool {
        self.apply_edit(|editor| editor.delete_forward_inner())
    }

    /// 切换选区粗体；无选区时切换后续输入样式的粗体位。
    ///
    /// 返回状态是否发生变化。
    pub fn toggle_bold(&mut self) -> bool {
        self.toggle_inline_flag(StyleFlag::Bold)
    }

    /// 切换选区斜体；无选区时切换后续输入样式的斜体位。
    ///
    /// 返回状态是否发生变化。
    pub fn toggle_italic(&mut self) -> bool {
        self.toggle_inline_flag(StyleFlag::Italic)
    }

    /// 撤销一步；没有历史时返回 `false`。
    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop_back() else {
            return false;
        };
        self.undo_bytes = self.undo_bytes.saturating_sub(snapshot_bytes(&previous));
        let before_plain = self.plain_text();
        let current = self.capture_snapshot();
        let current_bytes = snapshot_bytes(&current);
        self.redo.push_back(current);
        self.redo_bytes = self.redo_bytes.saturating_add(current_bytes);
        trim_history(&mut self.redo, &mut self.redo_bytes);
        self.restore_snapshot(previous);
        self.sync_inner();
        self.preedit.clear();
        self.preedit_geometry = None;
        self.visual_caret_hint = None;
        self.vertical_goal_x = None;
        self.last_click = None;
        if self.plain_text() != before_plain {
            self.text_epoch = self.text_epoch.wrapping_add(1);
        }
        self.bump_revision();
        self.bump_text_store_revision();
        true
    }

    /// 重做一步；没有历史时返回 `false`。
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop_back() else {
            return false;
        };
        self.redo_bytes = self.redo_bytes.saturating_sub(snapshot_bytes(&next));
        let before_plain = self.plain_text();
        let current = self.capture_snapshot();
        let current_bytes = snapshot_bytes(&current);
        self.undo.push_back(current);
        self.undo_bytes = self.undo_bytes.saturating_add(current_bytes);
        trim_history(&mut self.undo, &mut self.undo_bytes);
        self.restore_snapshot(next);
        self.sync_inner();
        self.preedit.clear();
        self.preedit_geometry = None;
        self.visual_caret_hint = None;
        self.vertical_goal_x = None;
        self.last_click = None;
        if self.plain_text() != before_plain {
            self.text_epoch = self.text_epoch.wrapping_add(1);
        }
        self.bump_revision();
        self.bump_text_store_revision();
        true
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn bump_text_store_revision(&mut self) {
        self.text_store_revision = self.text_store_revision.next();
    }

    fn sync_inner(&mut self) {
        self.inner.update(self.blocks.clone());
    }

    fn end_of_last_paragraph(&self) -> RichTextPosition {
        for index in (0..self.blocks.len()).rev() {
            if matches!(self.blocks.get(index), Some(Block::Paragraph(_))) {
                return RichTextPosition::new(index, self.paragraph_len_at(index));
            }
        }
        RichTextPosition::new(self.blocks.len(), 0)
    }

    fn capture_snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            blocks: self.blocks.clone(),
            anchor: self.anchor,
            focus: self.focus,
            pending_style: self.pending_style,
        }
    }

    fn restore_snapshot(&mut self, snapshot: EditSnapshot) {
        let EditSnapshot {
            blocks,
            anchor,
            focus,
            pending_style,
        } = snapshot;
        self.blocks = blocks;
        self.pending_style = pending_style;
        let focus = self.sanitize_position(focus);
        let anchor = self.sanitize_position(anchor);
        self.anchor = if anchor == focus || self.positions_in_same_editable_group(anchor, focus) {
            anchor
        } else {
            focus
        };
        self.focus = focus;
    }

    fn push_undo(&mut self, snapshot: EditSnapshot) {
        let bytes = snapshot_bytes(&snapshot);
        self.undo.push_back(snapshot);
        self.undo_bytes = self.undo_bytes.saturating_add(bytes);
        self.redo.clear();
        self.redo_bytes = 0;
        trim_history(&mut self.undo, &mut self.undo_bytes);
    }

    fn apply_edit(&mut self, edit: impl FnOnce(&mut Self) -> bool) -> bool {
        let before_plain = self.plain_text();
        let before = self.capture_snapshot();
        let changed = edit(self);
        if !changed {
            return false;
        }
        let after_plain = self.plain_text();
        if after_plain.len() > MAX_TEXT_LEN {
            self.restore_snapshot(before);
            return false;
        }
        self.preedit.clear();
        self.preedit_geometry = None;
        self.visual_caret_hint = None;
        self.vertical_goal_x = None;
        self.last_click = None;
        if after_plain != before_plain {
            self.text_epoch = self.text_epoch.wrapping_add(1);
        }
        self.push_undo(before);
        self.sync_inner();
        self.bump_revision();
        self.bump_text_store_revision();
        true
    }

    fn sanitize_position(&self, position: RichTextPosition) -> RichTextPosition {
        if self.blocks.is_empty() {
            return RichTextPosition::new(0, 0);
        }
        if let Some(Block::Paragraph(spans)) = self.blocks.get(position.block) {
            let text = paragraph_text(spans);
            let offset = y901_ui::snap(&text, position.offset.min(text.len()));
            return RichTextPosition::new(position.block, offset);
        }
        let next_start = position.block.saturating_add(1).min(self.blocks.len());
        if let Some((index, _)) = self
            .blocks
            .iter()
            .enumerate()
            .skip(next_start)
            .find(|(_, block)| matches!(block, Block::Paragraph(_)))
        {
            return RichTextPosition::new(index, 0);
        }
        if let Some((index, _)) = self
            .blocks
            .iter()
            .enumerate()
            .take(position.block.min(self.blocks.len()))
            .rev()
            .find(|(_, block)| matches!(block, Block::Paragraph(_)))
        {
            return RichTextPosition::new(index, self.paragraph_len_at(index));
        }
        RichTextPosition::new(self.blocks.len(), 0)
    }

    fn editable_group_at(&self, block: usize) -> Option<Range<usize>> {
        if !matches!(self.blocks.get(block), Some(Block::Paragraph(_))) {
            return None;
        }
        let mut start = block;
        while start > 0 && matches!(self.blocks.get(start - 1), Some(Block::Paragraph(_))) {
            start -= 1;
        }
        let mut end = block + 1;
        while matches!(self.blocks.get(end), Some(Block::Paragraph(_))) {
            end += 1;
        }
        Some(start..end)
    }

    fn editable_group_text_at(&self, block: usize) -> Option<(usize, String)> {
        let group = self.editable_group_at(block)?;
        let group_start = self.plain_text_offset(RichTextPosition::new(group.start, 0))?;
        let mut length = group.clone().count().saturating_sub(1);
        for index in group.clone() {
            let Some(Block::Paragraph(spans)) = self.blocks.get(index) else {
                return None;
            };
            length = length.checked_add(paragraph_text_len(spans))?;
        }
        if length > MAX_TEXT_LEN {
            return None;
        }
        let mut text = String::with_capacity(length);
        let first = group.start;
        for index in group {
            if index != first {
                text.push('\n');
            }
            let Some(Block::Paragraph(spans)) = self.blocks.get(index) else {
                return None;
            };
            for span in spans {
                text.push_str(&span.text);
            }
        }
        Some((group_start, text))
    }

    fn positions_in_same_editable_group(
        &self,
        left: RichTextPosition,
        right: RichTextPosition,
    ) -> bool {
        let Some(left_group) = self.editable_group_at(left.block) else {
            return false;
        };
        let Some(right_group) = self.editable_group_at(right.block) else {
            return false;
        };
        left_group == right_group
    }

    fn paragraph_len_at(&self, block: usize) -> usize {
        match self.blocks.get(block) {
            Some(Block::Paragraph(spans)) => paragraph_text_len(spans),
            _ => 0,
        }
    }

    fn paragraph_text_at(&self, block: usize) -> Option<String> {
        match self.blocks.get(block) {
            Some(Block::Paragraph(spans)) => Some(paragraph_text(spans)),
            _ => None,
        }
    }

    fn position_at_editable_group_offset(
        &self,
        group_start: usize,
        local_offset: usize,
    ) -> Option<RichTextPosition> {
        let plain_offset = group_start.checked_add(local_offset)?;
        let position = self.position_at_plain_offset(plain_offset)?;
        (self.plain_text_offset(position)? == plain_offset).then_some(position)
    }

    fn previous_paragraph_block(&self, block: usize) -> Option<usize> {
        self.blocks
            .iter()
            .enumerate()
            .take(block.min(self.blocks.len()))
            .rev()
            .find_map(|(index, candidate)| {
                matches!(candidate, Block::Paragraph(_)).then_some(index)
            })
    }

    fn next_paragraph_block(&self, block: usize) -> Option<usize> {
        let start = block.saturating_add(1).min(self.blocks.len());
        self.blocks
            .iter()
            .enumerate()
            .skip(start)
            .find_map(|(index, candidate)| {
                matches!(candidate, Block::Paragraph(_)).then_some(index)
            })
    }

    fn adjacent_paragraph_before(&self, block: usize) -> Option<usize> {
        let previous = block.checked_sub(1)?;
        matches!(self.blocks.get(previous), Some(Block::Paragraph(_))).then_some(previous)
    }

    fn adjacent_paragraph_after(&self, block: usize) -> Option<usize> {
        let next = block.checked_add(1)?;
        matches!(self.blocks.get(next), Some(Block::Paragraph(_))).then_some(next)
    }

    fn style_at_position(&self, position: RichTextPosition) -> InlineStyle {
        match self.blocks.get(position.block) {
            Some(Block::Paragraph(spans)) => style_at_offset(spans, position.offset),
            _ => InlineStyle::default(),
        }
    }

    fn insertion_style_for_replacement(&self) -> InlineStyle {
        if let Some(style) = self.pending_style {
            return style;
        }
        let position = self.selection().map_or(self.focus, |(start, _)| start);
        self.style_at_position(position)
    }

    fn ensure_editable_paragraph(&mut self, style: InlineStyle) -> bool {
        if matches!(self.blocks.get(self.focus.block), Some(Block::Paragraph(_))) {
            return false;
        }
        let index = self.blocks.len();
        self.blocks
            .push(Block::Paragraph(vec![Span::styled(String::new(), style)]));
        let position = RichTextPosition::new(index, 0);
        self.anchor = position;
        self.focus = position;
        true
    }

    fn insert_text_inner(&mut self, text: &str) -> bool {
        let style = self.insertion_style_for_replacement();
        let mut changed = false;
        if self.has_selection() {
            if !self.delete_selection_inner() {
                return false;
            }
            changed = true;
        }
        changed |= self.ensure_editable_paragraph(style);
        let ranges = y901_ui::paragraph_ranges(text);
        let mut ranges = ranges.into_iter();
        let Some(first) = ranges.next() else {
            return changed;
        };
        if let Some(segment) = text.get(first) {
            if !segment.is_empty() {
                changed |= self.insert_segment_in_paragraph(segment, style);
            }
        }
        for range in ranges {
            changed |= self.split_at_cursor_inner(style);
            if let Some(segment) = text.get(range) {
                if !segment.is_empty() {
                    changed |= self.insert_segment_in_paragraph(segment, style);
                }
            }
        }
        changed
    }

    fn insert_segment_in_paragraph(&mut self, text: &str, style: InlineStyle) -> bool {
        let block_index = self.focus.block;
        let offset = self.focus.offset;
        let current = match self.blocks.get(block_index) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let (mut left, right) = split_spans_at(&current, offset);
        left.push(Span::styled(text.to_string(), style));
        left.extend(right);
        let normalized = normalize_paragraph_with_fallback(left, style);
        let full_text = paragraph_text(&normalized);
        let new_offset = snap_forward(&full_text, offset.saturating_add(text.len()));
        self.blocks[block_index] = Block::Paragraph(normalized);
        let position = RichTextPosition::new(block_index, new_offset);
        self.anchor = position;
        self.focus = position;
        true
    }

    fn split_at_cursor_inner(&mut self, style: InlineStyle) -> bool {
        let mut changed = self.ensure_editable_paragraph(style);
        let block_index = self.focus.block;
        let offset = self.focus.offset.min(self.paragraph_len_at(block_index));
        let current = match self.blocks.get(block_index) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return changed,
        };
        let left_fallback = style_at_offset(&current, offset);
        let (left, right) = split_spans_at(&current, offset);
        let left = normalize_paragraph_with_fallback(left, left_fallback);
        let right = normalize_paragraph_with_fallback(right, style);
        self.blocks[block_index] = Block::Paragraph(left);
        self.blocks.insert(block_index + 1, Block::Paragraph(right));
        let position = RichTextPosition::new(block_index + 1, 0);
        self.anchor = position;
        self.focus = position;
        changed = true;
        changed
    }

    fn delete_selection_inner(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        if !self.positions_in_same_editable_group(start, end) {
            return false;
        }
        if start.block == end.block {
            let block_index = start.block;
            let current = match self.blocks.get(block_index) {
                Some(Block::Paragraph(spans)) => spans.clone(),
                _ => return false,
            };
            let fallback = style_at_offset(&current, start.offset);
            let normalized = delete_span_range(&current, start.offset, end.offset, fallback);
            let full_text = paragraph_text(&normalized);
            let new_offset = snap_forward(&full_text, start.offset.min(full_text.len()));
            self.blocks[block_index] = Block::Paragraph(normalized);
            let position = RichTextPosition::new(block_index, new_offset);
            self.anchor = position;
            self.focus = position;
            return true;
        }

        let start_block = start.block;
        let end_block = end.block;
        for block_index in (start_block + 1)..end_block {
            if !matches!(self.blocks.get(block_index), Some(Block::Paragraph(_))) {
                return false;
            }
        }
        let start_spans = match self.blocks.get(start_block) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let end_spans = match self.blocks.get(end_block) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let fallback = style_at_offset(&start_spans, start.offset);
        let (mut combined, _) = split_spans_at(&start_spans, start.offset);
        let (_, suffix) = split_spans_at(&end_spans, end.offset);
        combined.extend(suffix);
        let normalized = normalize_paragraph_with_fallback(combined, fallback);
        let full_text = paragraph_text(&normalized);
        let new_offset = snap_forward(&full_text, start.offset.min(full_text.len()));
        self.blocks[start_block] = Block::Paragraph(normalized);
        self.blocks.drain((start_block + 1)..=end_block);
        let position = RichTextPosition::new(start_block, new_offset);
        self.anchor = position;
        self.focus = position;
        true
    }

    fn backspace_inner(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection_inner();
        }
        let block_index = self.focus.block;
        let offset = self.focus.offset;
        let Some(current) = self.paragraph_text_at(block_index) else {
            return false;
        };
        if offset > 0 {
            let Some(new_offset_before) = y901_ui::prev_boundary(&current, offset) else {
                return false;
            };
            if new_offset_before == offset {
                return false;
            }
            let current_spans = match self.blocks.get(block_index) {
                Some(Block::Paragraph(spans)) => spans.clone(),
                _ => return false,
            };
            let fallback = style_at_offset(&current_spans, new_offset_before);
            let normalized = delete_span_range(&current_spans, new_offset_before, offset, fallback);
            let full_text = paragraph_text(&normalized);
            let new_offset = snap_forward(&full_text, new_offset_before.min(full_text.len()));
            self.blocks[block_index] = Block::Paragraph(normalized);
            let position = RichTextPosition::new(block_index, new_offset);
            self.anchor = position;
            self.focus = position;
            return true;
        }

        let Some(previous_block) = self.adjacent_paragraph_before(block_index) else {
            return false;
        };
        let previous_spans = match self.blocks.get(previous_block) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let current_spans = match self.blocks.get(block_index) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let join_offset = paragraph_text_len(&previous_spans);
        let fallback = style_at_offset(&previous_spans, join_offset);
        let mut combined = previous_spans;
        combined.extend(current_spans);
        let normalized = normalize_paragraph_with_fallback(combined, fallback);
        let full_text = paragraph_text(&normalized);
        let new_offset = snap_forward(&full_text, join_offset.min(full_text.len()));
        self.blocks[previous_block] = Block::Paragraph(normalized);
        self.blocks.remove(block_index);
        let position = RichTextPosition::new(previous_block, new_offset);
        self.anchor = position;
        self.focus = position;
        true
    }

    fn delete_forward_inner(&mut self) -> bool {
        if self.has_selection() {
            return self.delete_selection_inner();
        }
        let block_index = self.focus.block;
        let offset = self.focus.offset;
        let Some(current) = self.paragraph_text_at(block_index) else {
            return false;
        };
        if offset < current.len() {
            let Some(next_offset) = y901_ui::next_boundary(&current, offset) else {
                return false;
            };
            if next_offset == offset {
                return false;
            }
            let current_spans = match self.blocks.get(block_index) {
                Some(Block::Paragraph(spans)) => spans.clone(),
                _ => return false,
            };
            let fallback = style_at_offset(&current_spans, offset);
            let normalized = delete_span_range(&current_spans, offset, next_offset, fallback);
            let full_text = paragraph_text(&normalized);
            let new_offset = snap_forward(&full_text, offset.min(full_text.len()));
            self.blocks[block_index] = Block::Paragraph(normalized);
            let position = RichTextPosition::new(block_index, new_offset);
            self.anchor = position;
            self.focus = position;
            return true;
        }

        let Some(next_block) = self.adjacent_paragraph_after(block_index) else {
            return false;
        };
        let current_spans = match self.blocks.get(block_index) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let next_spans = match self.blocks.get(next_block) {
            Some(Block::Paragraph(spans)) => spans.clone(),
            _ => return false,
        };
        let join_offset = paragraph_text_len(&current_spans);
        let fallback = style_at_offset(&current_spans, join_offset);
        let mut combined = current_spans;
        combined.extend(next_spans);
        let normalized = normalize_paragraph_with_fallback(combined, fallback);
        let full_text = paragraph_text(&normalized);
        let new_offset = snap_forward(&full_text, join_offset.min(full_text.len()));
        self.blocks[block_index] = Block::Paragraph(normalized);
        self.blocks.remove(next_block);
        let position = RichTextPosition::new(block_index, new_offset);
        self.anchor = position;
        self.focus = position;
        true
    }

    fn toggle_inline_flag(&mut self, flag: StyleFlag) -> bool {
        if let Some((start, end)) = self.selection() {
            if let Some(all_enabled) = self.selection_flag_state(start, end, flag) {
                let target = !all_enabled;
                let changed =
                    self.apply_edit(|editor| editor.set_selection_flag(start, end, flag, target));
                if changed {
                    return true;
                }
            }
        }
        let focus_style = self.style_at_position(self.focus);
        let base = self.pending_style.unwrap_or(focus_style);
        let mut next = base;
        let enabled = flag.get(next);
        flag.set(&mut next, !enabled);
        let before = self.pending_style;
        self.pending_style = if next == focus_style {
            None
        } else {
            Some(next)
        };
        if self.pending_style != before {
            self.bump_revision();
            true
        } else {
            false
        }
    }

    fn selection_flag_state(
        &self,
        start: RichTextPosition,
        end: RichTextPosition,
        flag: StyleFlag,
    ) -> Option<bool> {
        let mut overall: Option<bool> = None;
        for block_index in start.block..=end.block {
            let spans = match self.blocks.get(block_index) {
                Some(Block::Paragraph(spans)) => spans,
                _ => return None,
            };
            let local_start = if block_index == start.block {
                start.offset
            } else {
                0
            };
            let local_end = if block_index == end.block {
                end.offset
            } else {
                paragraph_text_len(spans)
            };
            if let Some(block_state) = span_range_flag_state(spans, local_start, local_end, flag) {
                overall = Some(overall.map_or(block_state, |current| current && block_state));
            }
        }
        overall
    }

    fn set_selection_flag(
        &mut self,
        start: RichTextPosition,
        end: RichTextPosition,
        flag: StyleFlag,
        target: bool,
    ) -> bool {
        let mut changed = false;
        for block_index in start.block..=end.block {
            let current = match self.blocks.get(block_index) {
                Some(Block::Paragraph(spans)) => spans.clone(),
                _ => return false,
            };
            let local_start = if block_index == start.block {
                start.offset
            } else {
                0
            };
            let local_end = if block_index == end.block {
                end.offset
            } else {
                paragraph_text_len(&current)
            };
            if local_start >= local_end {
                continue;
            }
            let transformed =
                transform_span_style_range(&current, local_start, local_end, flag, target);
            if transformed != current {
                self.blocks[block_index] = Block::Paragraph(transformed);
                changed = true;
            }
        }
        if changed {
            self.pending_style = None;
        }
        changed
    }

    fn navigate_to(&mut self, target: RichTextPosition, extend: bool) -> bool {
        self.navigate_to_with_hint(target, extend, None)
    }

    fn navigate_to_with_hint(
        &mut self,
        target: RichTextPosition,
        extend: bool,
        hint: Option<StyledCaretStop>,
    ) -> bool {
        if extend
            && target != self.anchor
            && !self.positions_in_same_editable_group(self.anchor, target)
        {
            return false;
        }
        let hint = hint.filter(|hint| {
            hint.block == target.block
                && hint.offset == target.offset
                && self.inner.caret_hint_is_distinct(*hint)
        });
        let before = (
            self.anchor,
            self.focus,
            self.pending_style,
            self.visual_caret_hint,
        );
        if extend {
            self.focus = target;
        } else {
            self.anchor = target;
            self.focus = target;
        }
        self.pending_style = None;
        self.visual_caret_hint = hint;
        let changed = (
            self.anchor,
            self.focus,
            self.pending_style,
            self.visual_caret_hint,
        ) != before;
        if changed {
            let selection_changed = (self.anchor, self.focus) != (before.0, before.1);
            self.preedit.clear();
            self.preedit_geometry = None;
            self.vertical_goal_x = None;
            self.bump_revision();
            if selection_changed {
                self.bump_text_store_revision();
            }
        }
        changed
    }

    fn move_horizontal(&mut self, left: bool, extend: bool) -> bool {
        if !extend {
            if let Some((start, end)) = self.selection() {
                self.vertical_goal_x = None;
                return self.navigate_to(if left { start } else { end }, false);
            }
        }
        let block_index = self.focus.block;
        let offset = self.focus.offset;
        let Some(text) = self.paragraph_text_at(block_index) else {
            return false;
        };
        let target = if left {
            if offset > 0 {
                y901_ui::prev_boundary(&text, offset)
                    .map(|previous| RichTextPosition::new(block_index, previous))
            } else {
                let previous = if extend {
                    self.adjacent_paragraph_before(block_index)
                } else {
                    self.previous_paragraph_block(block_index)
                };
                previous.map(|index| RichTextPosition::new(index, self.paragraph_len_at(index)))
            }
        } else if offset < text.len() {
            y901_ui::next_boundary(&text, offset)
                .map(|next| RichTextPosition::new(block_index, next))
        } else {
            let next = if extend {
                self.adjacent_paragraph_after(block_index)
            } else {
                self.next_paragraph_block(block_index)
            };
            next.map(|index| RichTextPosition::new(index, 0))
        };
        let moved = target.is_some_and(|target| self.navigate_to(target, extend));
        if moved {
            self.vertical_goal_x = None;
        }
        moved
    }

    fn move_word_horizontal(&mut self, left: bool, extend: bool) -> bool {
        let Some((group_start, text)) = self.editable_group_text_at(self.focus.block) else {
            self.vertical_goal_x = None;
            return false;
        };
        let Some(local_offset) = self
            .plain_text_offset(self.focus)
            .and_then(|offset| offset.checked_sub(group_start))
        else {
            self.vertical_goal_x = None;
            return false;
        };
        let mut buffer = TextBuffer::from_text(text);
        buffer.set_cursor(local_offset);
        let moved = if left {
            buffer.move_word_left(false)
        } else {
            buffer.move_word_right(false)
        };
        if !moved {
            return false;
        }
        let Some(target) = self.position_at_editable_group_offset(group_start, buffer.cursor())
        else {
            return false;
        };
        let changed = self.navigate_to(target, extend);
        if changed {
            self.vertical_goal_x = None;
        }
        changed
    }

    fn select_word_at_position(&mut self, position: RichTextPosition) -> Option<bool> {
        let (group_start, text) = self.editable_group_text_at(position.block)?;
        let local_offset = self
            .plain_text_offset(position)
            .and_then(|offset| offset.checked_sub(group_start))?;
        let mut buffer = TextBuffer::from_text(text);
        if !buffer.select_word_at(local_offset) {
            return None;
        }
        let (start, end) = buffer.selection()?;
        let start = self.position_at_editable_group_offset(group_start, start)?;
        let end = self.position_at_editable_group_offset(group_start, end)?;
        if start == end {
            None
        } else {
            Some(self.set_selection(start, end))
        }
    }

    fn delete_word(&mut self, left: bool) -> bool {
        if self.has_selection() {
            return self.apply_edit(|editor| editor.delete_selection_inner());
        }
        let Some((group_start, text)) = self.editable_group_text_at(self.focus.block) else {
            return false;
        };
        let Some(local_offset) = self
            .plain_text_offset(self.focus)
            .and_then(|offset| offset.checked_sub(group_start))
        else {
            return false;
        };
        let mut buffer = TextBuffer::from_text(text);
        buffer.set_cursor(local_offset);
        let moved = if left {
            buffer.move_word_left(false)
        } else {
            buffer.move_word_right(false)
        };
        if !moved {
            return false;
        }
        let Some(target) = self.position_at_editable_group_offset(group_start, buffer.cursor())
        else {
            return false;
        };
        let focus = self.focus;
        let (start, end) = if target < focus {
            (target, focus)
        } else {
            (focus, target)
        };
        if start == end {
            return false;
        }
        let before = (self.anchor, self.focus);
        self.apply_edit(|editor| {
            editor.anchor = start;
            editor.focus = end;
            let changed = editor.delete_selection_inner();
            if !changed {
                editor.anchor = before.0;
                editor.focus = before.1;
            }
            changed
        })
    }

    fn move_vertical(&mut self, up: bool, extend: bool) -> bool {
        let block_index = self.focus.block;
        let Some(text) = self.paragraph_text_at(block_index) else {
            self.vertical_goal_x = None;
            return false;
        };

        if let Some(state) =
            self.inner
                .visual_line_state(block_index, self.focus.offset, self.visual_caret_hint)
        {
            let goal_x = self
                .vertical_goal_x
                .filter(|x| x.is_finite())
                .unwrap_or(state.stop.x);
            let target = if up {
                if state.stop.line_index > 0 {
                    self.inner
                        .visual_line_target(block_index, state.stop.line_index - 1, goal_x)
                        .map(|stop| (RichTextPosition::new(block_index, stop.offset), stop))
                } else {
                    let previous = if extend {
                        self.adjacent_paragraph_before(block_index)
                    } else {
                        self.previous_paragraph_block(block_index)
                    };
                    previous.and_then(|previous_block| {
                        let line_count = self.inner.visual_line_count(previous_block)?;
                        let stop = self.inner.visual_line_target(
                            previous_block,
                            line_count.checked_sub(1)?,
                            goal_x,
                        )?;
                        Some((RichTextPosition::new(previous_block, stop.offset), stop))
                    })
                }
            } else if state.stop.line_index + 1 < state.line_count {
                self.inner
                    .visual_line_target(block_index, state.stop.line_index + 1, goal_x)
                    .map(|stop| (RichTextPosition::new(block_index, stop.offset), stop))
            } else {
                let next = if extend {
                    self.adjacent_paragraph_after(block_index)
                } else {
                    self.next_paragraph_block(block_index)
                };
                next.and_then(|next_block| {
                    self.inner.visual_line_count(next_block)?;
                    let stop = self.inner.visual_line_target(next_block, 0, goal_x)?;
                    Some((RichTextPosition::new(next_block, stop.offset), stop))
                })
            };
            let Some((target, stop)) = target else {
                self.vertical_goal_x = None;
                return false;
            };
            let changed = self.navigate_to_with_hint(target, extend, Some(stop));
            if changed {
                self.vertical_goal_x = Some(goal_x);
            } else {
                self.vertical_goal_x = None;
            }
            return changed;
        }

        self.visual_caret_hint = None;
        self.vertical_goal_x = None;
        let lines = y901_ui::paragraph_ranges(&text);
        let line_index = line_index_at_offset(&lines, self.focus.offset);
        let current_line = &lines[line_index];
        let local_offset = self
            .focus
            .offset
            .saturating_sub(current_line.start)
            .min(current_line.end.saturating_sub(current_line.start));
        let line_text = text
            .get(current_line.start.min(text.len())..current_line.end.min(text.len()))
            .unwrap_or("");
        let column = cluster_column(line_text, local_offset);

        let target = if up {
            if line_index > 0 {
                Some(RichTextPosition::new(
                    block_index,
                    offset_at_column(&text, &lines[line_index - 1], column),
                ))
            } else {
                let previous = if extend {
                    self.adjacent_paragraph_before(block_index)
                } else {
                    self.previous_paragraph_block(block_index)
                };
                previous.and_then(|previous_block| {
                    let previous_text = self.paragraph_text_at(previous_block)?;
                    let previous_lines = y901_ui::paragraph_ranges(&previous_text);
                    let last_line = previous_lines.last()?;
                    Some(RichTextPosition::new(
                        previous_block,
                        offset_at_column(&previous_text, last_line, column),
                    ))
                })
            }
        } else if line_index + 1 < lines.len() {
            Some(RichTextPosition::new(
                block_index,
                offset_at_column(&text, &lines[line_index + 1], column),
            ))
        } else {
            let next = if extend {
                self.adjacent_paragraph_after(block_index)
            } else {
                self.next_paragraph_block(block_index)
            };
            next.and_then(|next_block| {
                let next_text = self.paragraph_text_at(next_block)?;
                let next_lines = y901_ui::paragraph_ranges(&next_text);
                let first_line = next_lines.first()?;
                Some(RichTextPosition::new(
                    next_block,
                    offset_at_column(&next_text, first_line, column),
                ))
            })
        };
        target.is_some_and(|target| self.navigate_to(target, extend))
    }

    fn move_home(&mut self, to_end: bool, document_edge: bool, extend: bool) -> bool {
        let block_index = self.focus.block;
        let Some(text) = self.paragraph_text_at(block_index) else {
            return false;
        };
        self.vertical_goal_x = None;
        if !document_edge {
            if let Some(state) =
                self.inner
                    .visual_line_state(block_index, self.focus.offset, self.visual_caret_hint)
            {
                let Some(stop) =
                    self.inner
                        .visual_line_edge(block_index, state.stop.line_index, to_end)
                else {
                    return false;
                };
                let target = RichTextPosition::new(block_index, stop.offset);
                return self.navigate_to_with_hint(target, extend, Some(stop));
            }
        }
        let target = if document_edge {
            let group = self.editable_group_at(block_index);
            if to_end {
                if extend {
                    let Some(group) = group else {
                        return false;
                    };
                    let end_block = group.end.saturating_sub(1);
                    RichTextPosition::new(end_block, self.paragraph_len_at(end_block))
                } else {
                    let Some(last) =
                        self.blocks
                            .iter()
                            .enumerate()
                            .rev()
                            .find_map(|(index, candidate)| {
                                matches!(candidate, Block::Paragraph(_)).then_some(index)
                            })
                    else {
                        return false;
                    };
                    RichTextPosition::new(last, self.paragraph_len_at(last))
                }
            } else if extend {
                let Some(group) = group else {
                    return false;
                };
                RichTextPosition::new(group.start, 0)
            } else {
                let Some(first) = self
                    .blocks
                    .iter()
                    .enumerate()
                    .find_map(|(index, candidate)| {
                        matches!(candidate, Block::Paragraph(_)).then_some(index)
                    })
                else {
                    return false;
                };
                RichTextPosition::new(first, 0)
            }
        } else {
            let lines = y901_ui::paragraph_ranges(&text);
            let line_index = line_index_at_offset(&lines, self.focus.offset);
            let offset = if to_end {
                lines[line_index].end
            } else {
                lines[line_index].start
            };
            RichTextPosition::new(block_index, offset)
        };
        self.navigate_to(target, extend)
    }

    fn position_at_plain_offset(&self, offset: usize) -> Option<RichTextPosition> {
        if offset > blocks_plain_len(&self.blocks) {
            return None;
        }
        let mut cursor = 0usize;
        for (index, block) in self.blocks.iter().enumerate() {
            if index > 0 {
                cursor = cursor.saturating_add(1);
            }
            let length = block_text_len(block);
            let block_end = cursor.saturating_add(length);
            match block {
                Block::Paragraph(spans) => {
                    if offset >= cursor && offset <= block_end {
                        let local = offset - cursor;
                        let text = paragraph_text(spans);
                        let snapped = y901_ui::snap(&text, local.min(text.len()));
                        return Some(RichTextPosition::new(index, snapped));
                    }
                }
                Block::Code { .. } => {
                    if offset > cursor && offset < block_end {
                        return None;
                    }
                }
            }
            cursor = block_end;
        }
        None
    }

    fn plain_text_offset(&self, position: RichTextPosition) -> Option<usize> {
        let Some(Block::Paragraph(spans)) = self.blocks.get(position.block) else {
            return None;
        };
        let offset = position.offset.min(paragraph_text_len(spans));
        let mut plain = 0usize;
        for (index, block) in self.blocks.iter().enumerate() {
            if index > 0 {
                plain = plain.saturating_add(1);
            }
            if index == position.block {
                return Some(plain.saturating_add(offset));
            }
            plain = plain.saturating_add(block_text_len(block));
        }
        None
    }

    fn document_selection(&self) -> Option<DocumentSelection> {
        let anchor = self.plain_text_offset(self.anchor)?;
        let focus = self.plain_text_offset(self.focus)?;
        if self.anchor != self.focus
            && !self.positions_in_same_editable_group(self.anchor, self.focus)
        {
            return None;
        }
        Some(DocumentSelection::new(anchor, focus))
    }

    fn editable_plain_bounds(&self) -> Option<(usize, usize)> {
        let group = self.editable_group_at(self.focus.block)?;
        let start = self.plain_text_offset(RichTextPosition::new(group.start, 0))?;
        let end_block = group.end.checked_sub(1)?;
        let end = self.plain_text_offset(RichTextPosition::new(
            end_block,
            self.paragraph_len_at(end_block),
        ))?;
        (start <= end).then_some((start, end))
    }

    fn plain_range_to_positions(
        &self,
        range: Range<usize>,
    ) -> Option<(RichTextPosition, RichTextPosition)> {
        if range.start > range.end || range.end > blocks_plain_len(&self.blocks) {
            return None;
        }
        let start = self.position_at_plain_offset(range.start)?;
        let end = self.position_at_plain_offset(range.end)?;
        if self.plain_text_offset(start)? != range.start
            || self.plain_text_offset(end)? != range.end
        {
            return None;
        }
        if range.start < range.end && start == end {
            return None;
        }
        if start != end && !self.positions_in_same_editable_group(start, end) {
            return None;
        }
        Some((start, end))
    }

    fn text_store_snapshot_from(
        &self,
        text: &str,
        window: Range<usize>,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.disabled {
            return None;
        }
        let selection = self.document_selection()?;
        let (group_start, group_end) = self.editable_plain_bounds()?;
        if window.start < group_start || window.end > group_end {
            return None;
        }
        TextStoreSnapshot::capture(
            self.text_store_revision,
            text,
            window,
            selection,
            true,
            self.preedit.is_active(),
            capabilities,
        )
    }

    fn notify_text_change(&mut self, ctx: &mut EventCtx) {
        let text = self.plain_text();
        if let Some(callback) = self.on_change.as_mut() {
            callback(&text);
        }
        if let Some(command) = self.change_command.as_ref() {
            let args = self.text_event_args_text(&text);
            let command = crate::command_with_args(command, args);
            ctx.emit_command(command);
        }
    }

    fn text_event_args_text(&self, text: &str) -> Json {
        Json::obj()
            .set("text", text)
            .set("len", text.len())
            .set("cursor", self.plain_text_offset(self.focus).unwrap_or(0))
            .set("anchor", self.plain_text_offset(self.anchor).unwrap_or(0))
    }

    fn composition_allowed(&self) -> bool {
        !self.disabled
            && self.focused
            && matches!(self.blocks.get(self.focus.block), Some(Block::Paragraph(_)))
    }

    fn apply_preedit_snapshot(&mut self, next: Composition) -> (bool, bool) {
        let before = self.preedit.clone();
        let previous_text = self.preedit.text().to_owned();
        let active = if next.is_active() {
            self.preedit.set_with_metadata(
                next.text().to_owned(),
                next.selection(),
                next.cursor(),
                next.attributes().iter().copied(),
                next.clauses().iter().copied(),
            )
        } else {
            self.preedit.clear();
            false
        };
        if !active || previous_text != self.preedit.text() {
            self.preedit_geometry = None;
        }
        let changed = self.preedit != before;
        if changed {
            self.bump_revision();
        }
        (active, changed)
    }

    fn is_double_click(&self, pos: Pos) -> bool {
        const TOLERANCE: f32 = 4.0;
        match self.last_click {
            Some((at, previous))
                if !self.double_click_window.is_zero()
                    && at.elapsed() <= self.double_click_window =>
            {
                (previous.x - pos.x).abs() <= TOLERANCE && (previous.y - pos.y).abs() <= TOLERANCE
            }
            _ => false,
        }
    }

    fn sync_double_click_window(&mut self, ctx: &EventCtx) {
        if !self.double_click_window_explicit {
            self.double_click_window = ctx.double_click_window();
        }
    }

    fn pointer_hit(&self, pos: Pos) -> Option<(RichTextPosition, Option<StyledCaretStop>)> {
        let stop = self.inner.paragraph_hit_test_stop(pos)?;
        let target = self.sanitize_position(RichTextPosition::new(stop.block, stop.offset));
        let hint = (stop.block == target.block && stop.offset == target.offset).then_some(stop);
        Some((target, hint))
    }

    fn current_caret_geometry(&self) -> Option<StyledCaretGeometry> {
        self.inner.caret_geometry_hinted(
            self.focus.block,
            self.focus.offset,
            self.visual_caret_hint,
        )
    }

    fn release_own_capture(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.capture_owned {
            return false;
        }
        self.capture_owned = false;
        ctx.release_pointer_capture();
        true
    }

    fn preedit_caret_x(&self, geometry: &StyledCaretGeometry) -> f32 {
        if !self.preedit.is_active() {
            return geometry.x;
        }
        let Some(cached) = self.preedit_geometry.as_ref().filter(|cache| {
            cache.matches(
                self.preedit.text(),
                self.inner.typography_style(),
                geometry.scale,
                geometry.generation,
            )
        }) else {
            return geometry.x;
        };
        cached.caret_x(geometry.x, &self.preedit)
    }

    fn current_ime_anchor(&self) -> Option<Pos> {
        if self.disabled || !self.focused {
            return None;
        }
        let geometry = self.current_caret_geometry()?;
        if !geometry.x.is_finite()
            || !geometry.y.is_finite()
            || !geometry.height.is_finite()
            || geometry.height < 0.0
        {
            return None;
        }
        let x = self.preedit_caret_x(&geometry);
        let y = geometry.y + geometry.height;
        (x.is_finite() && y.is_finite()).then_some(Pos::new(x, y))
    }

    fn current_ime_caret_rect(&self) -> Option<Rect> {
        if self.disabled || !self.focused {
            return None;
        }
        let geometry = self.current_caret_geometry()?;
        if !geometry.y.is_finite() || !geometry.height.is_finite() || geometry.height <= 0.0 {
            return None;
        }
        let x = self.preedit_caret_x(&geometry);
        x.is_finite()
            .then_some(Rect::new(x, geometry.y, CARET_W, geometry.height))
    }

    fn update_ime_candidate(&self, ctx: &mut EventCtx) {
        if let Some(anchor) = self.current_ime_anchor() {
            ctx.set_ime_candidate(anchor);
        }
    }

    fn paint_selection(&self, ctx: &mut dyn RenderCtx, color: Color) {
        let Some((start, end)) = self.selection() else {
            return;
        };
        if !self.positions_in_same_editable_group(start, end) {
            return;
        }
        let rects =
            self.inner
                .selection_paint_rects(start.block, start.offset, end.block, end.offset);
        if rects.is_empty() {
            return;
        }
        let viewport = self.inner.rect();
        if viewport.is_empty() {
            return;
        }
        ctx.push_clip(viewport);
        for rect in rects {
            ctx.fill_rect(rect, color);
        }
        ctx.pop_clip();
    }

    fn paint_preedit_and_caret(&mut self, ctx: &mut dyn RenderCtx, caret_color: Color) {
        let rect = self.inner.rect();
        if rect.is_empty() || self.disabled || !self.focused {
            self.preedit_geometry = None;
            return;
        }
        let Some(geometry) = self.current_caret_geometry() else {
            self.preedit_geometry = None;
            return;
        };
        ctx.push_clip(rect);
        let mut caret_x = geometry.x;
        if self.preedit.is_active() {
            let display = self.preedit.text().to_owned();
            let typography = self.inner.typography_style().cloned();
            let fg = ctx.theme().style(Role::TEXT, State::Normal).fg;
            let mut preedit_style = match &typography {
                Some(style) => crate::style::typography_text_style(style, fg),
                None => TextStyle::fg(fg),
            };
            preedit_style.bg = Color::TRANSPARENT;
            preedit_style.underline = false;
            let base_direction = TextDirection::Auto;
            let shape = match typography.as_ref() {
                Some(style) => {
                    let view = TypographyMetrics::new(&*ctx, style);
                    shape_visual_text(&view, &display, &preedit_style, base_direction)
                }
                None => shape_visual_text(&*ctx, &display, &preedit_style, base_direction),
            };
            let origin_x = preedit_origin_x(geometry.x, shape.direction, shape.width);
            if shape.width > 0.0 {
                paint_preedit_composition(
                    ctx,
                    &self.preedit,
                    &display,
                    false,
                    &preedit_style,
                    typography.as_ref(),
                    &shape,
                    Pos::new(origin_x, geometry.y),
                    geometry.height,
                );
            }
            caret_x = preedit_cursor_x_in_shape(&shape, &self.preedit, &display, false, origin_x)
                .unwrap_or_else(|| preedit_after_x(geometry.x, shape.direction, shape.width));
            self.preedit_geometry = Some(PreeditGeometry {
                text: display,
                width: shape.width,
                direction: shape.direction,
                carets: shape.carets,
                typography,
                scale: geometry.scale,
                generation: geometry.generation,
            });
        } else {
            self.preedit_geometry = None;
        }
        if geometry.height.is_finite() && geometry.height > 0.0 && caret_x.is_finite() {
            ctx.fill_rect(
                Rect::new(caret_x, geometry.y, CARET_W, geometry.height),
                caret_color,
            );
        }
        ctx.pop_clip();
    }

    fn handle_key(
        &mut self,
        ctx: &mut EventCtx,
        key: Key,
        modifiers: Modifiers,
        repeat: bool,
    ) -> EventResult {
        if repeat && !key.is_repeatable() {
            return EventResult::Handled;
        }
        if self.preedit.is_active() {
            if key == Key::Escape {
                self.preedit.clear();
                self.preedit_geometry = None;
                self.bump_revision();
                ctx.clear_ime_candidate();
                return EventResult::Redraw;
            }
            return EventResult::Handled;
        }
        ctx.clear_ime_candidate();
        if modifiers.ctrl && !modifiers.alt {
            return self.handle_control_key(key, modifiers);
        }
        match key {
            Key::Left => Self::edit_result(self.move_horizontal(true, modifiers.shift)),
            Key::Right => Self::edit_result(self.move_horizontal(false, modifiers.shift)),
            Key::Up => Self::edit_result(self.move_vertical(true, modifiers.shift)),
            Key::Down => Self::edit_result(self.move_vertical(false, modifiers.shift)),
            Key::Home => Self::edit_result(self.move_home(false, false, modifiers.shift)),
            Key::End => Self::edit_result(self.move_home(true, false, modifiers.shift)),
            Key::Backspace => Self::edit_result(self.backspace()),
            Key::Delete => Self::edit_result(self.delete_forward()),
            Key::Enter => Self::edit_result(self.insert_paragraph_break()),
            Key::Char(character) if !character.is_control() && !modifiers.alt => {
                let mut encoded = [0u8; 4];
                let text = character.encode_utf8(&mut encoded);
                Self::edit_result(self.insert_text(text))
            }
            _ => EventResult::Ignored,
        }
    }

    fn handle_control_key(&mut self, key: Key, modifiers: Modifiers) -> EventResult {
        match key {
            Key::Char('a') | Key::Char('A') => Self::edit_result(self.select_all()),
            Key::Char('c') | Key::Char('C') => {
                if let Some(text) = self.selected_plain_text() {
                    self.clipboard.set(&text);
                }
                EventResult::Handled
            }
            Key::Char('x') | Key::Char('X') => {
                let Some(text) = self.selected_plain_text() else {
                    return EventResult::Handled;
                };
                self.clipboard.set(&text);
                Self::edit_result(self.apply_edit(|editor| editor.delete_selection_inner()))
            }
            Key::Char('v') | Key::Char('V') => {
                let Some(text) = self.clipboard.get() else {
                    return EventResult::Handled;
                };
                Self::edit_result(self.insert_text(&text))
            }
            Key::Char('z') | Key::Char('Z') => {
                let changed = if modifiers.shift {
                    self.redo()
                } else {
                    self.undo()
                };
                Self::edit_result(changed)
            }
            Key::Char('y') | Key::Char('Y') => {
                let changed = self.redo();
                Self::edit_result(changed)
            }
            Key::Char('b') | Key::Char('B') => Self::edit_result(self.toggle_bold()),
            Key::Char('i') | Key::Char('I') => Self::edit_result(self.toggle_italic()),
            Key::Backspace => Self::edit_result(self.delete_word(true)),
            Key::Delete => Self::edit_result(self.delete_word(false)),
            Key::Left => Self::edit_result(self.move_word_horizontal(true, modifiers.shift)),
            Key::Right => Self::edit_result(self.move_word_horizontal(false, modifiers.shift)),
            Key::Home => Self::edit_result(self.move_home(false, true, modifiers.shift)),
            Key::End => Self::edit_result(self.move_home(true, true, modifiers.shift)),
            _ => EventResult::Ignored,
        }
    }

    fn edit_result(changed: bool) -> EventResult {
        if changed {
            EventResult::Redraw
        } else {
            EventResult::Handled
        }
    }

    fn handle_event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.sync_double_click_window(ctx);
        if matches!(event, UiEvent::Focus(false)) {
            let was_focused = self.focused || self.focus_visible;
            let had_preedit = self.preedit.is_active();
            self.last_click = None;
            self.preedit.clear();
            self.preedit_geometry = None;
            let was_dragging = self.dragging;
            self.dragging = false;
            let released = self.release_own_capture(ctx);
            self.focused = false;
            self.focus_visible = false;
            if was_focused || had_preedit || was_dragging || released {
                self.bump_revision();
                ctx.clear_ime_candidate();
                return EventResult::Redraw;
            }
            return EventResult::Ignored;
        }
        if self.disabled {
            if matches!(event, UiEvent::Focus(true)) {
                ctx.veto_focus();
            }
            return EventResult::Ignored;
        }
        match event {
            UiEvent::Focus(true) => {
                let visible = ctx.is_focus_visible();
                let changed = !self.focused || self.focus_visible != visible;
                self.focused = true;
                self.focus_visible = visible;
                if changed {
                    self.bump_revision();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers,
            } if ctx.is_target() && self.inner.rect().contains(*pos) => {
                if self.preedit.is_active() {
                    return EventResult::Handled;
                }
                ctx.request_focus(self.inner.id().to_string());
                let Some((target, hint)) = self.pointer_hit(*pos) else {
                    self.last_click = None;
                    return EventResult::Handled;
                };
                let double_click = !modifiers.shift && self.is_double_click(*pos);
                ctx.set_pointer_capture(self.inner.id().to_string());
                self.capture_owned = true;
                self.dragging = true;
                self.vertical_goal_x = None;
                let changed = if modifiers.shift {
                    self.last_click = None;
                    self.navigate_to_with_hint(target, true, hint)
                } else if double_click {
                    self.last_click = Some((Instant::now(), *pos));
                    if let Some(changed) = self.select_word_at_position(target) {
                        changed
                    } else {
                        self.navigate_to_with_hint(target, false, hint)
                    }
                } else {
                    self.last_click = Some((Instant::now(), *pos));
                    self.navigate_to_with_hint(target, false, hint)
                };
                Self::edit_result(changed)
            }
            UiEvent::MouseMove { pos } => {
                if !self.dragging {
                    return EventResult::Ignored;
                }
                if self.preedit.is_active() {
                    return EventResult::Handled;
                }
                let Some((target, hint)) = self.pointer_hit(*pos) else {
                    return EventResult::Handled;
                };
                Self::edit_result(self.navigate_to_with_hint(target, true, hint))
            }
            UiEvent::MouseUp {
                button: MouseButton::Left,
                ..
            } => {
                if !ctx.is_target() {
                    return EventResult::Ignored;
                }
                let was_dragging = self.dragging;
                self.dragging = false;
                let released = self.release_own_capture(ctx);
                if was_dragging || released {
                    EventResult::Handled
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Text(text) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                if text.is_empty() {
                    let had_preedit = self.preedit.is_active();
                    self.preedit.clear();
                    self.preedit_geometry = None;
                    if had_preedit {
                        self.bump_revision();
                        ctx.clear_ime_candidate();
                        return EventResult::Redraw;
                    }
                    return EventResult::Ignored;
                }
                let had_preedit = self.preedit.is_active();
                self.preedit.clear();
                self.preedit_geometry = None;
                if had_preedit {
                    self.bump_revision();
                }
                ctx.clear_ime_candidate();
                let changed = self.insert_text(text);
                if changed || had_preedit {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                self.handle_key(ctx, *key, *modifiers, repeat)
            }
            UiEvent::Compose(text) => {
                if !self.composition_allowed() {
                    if !self.preedit.is_active() {
                        return EventResult::Ignored;
                    }
                    self.preedit.clear();
                    self.preedit_geometry = None;
                    self.bump_revision();
                    ctx.clear_ime_candidate();
                    return EventResult::Redraw;
                }
                let mut next = Composition::empty();
                next.set(text.clone(), None, None);
                let (active, changed) = self.apply_preedit_snapshot(next);
                if !active {
                    ctx.clear_ime_candidate();
                    return if changed {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    };
                }
                self.update_ime_candidate(ctx);
                EventResult::Redraw
            }
            UiEvent::ComposeSnapshot(preedit) => {
                if !self.composition_allowed() {
                    if !self.preedit.is_active() {
                        return EventResult::Ignored;
                    }
                    self.preedit.clear();
                    self.preedit_geometry = None;
                    self.bump_revision();
                    ctx.clear_ime_candidate();
                    return EventResult::Redraw;
                }
                let (active, changed) = self.apply_preedit_snapshot(preedit.clone());
                if !active {
                    ctx.clear_ime_candidate();
                    return if changed {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    };
                }
                self.update_ime_candidate(ctx);
                EventResult::Redraw
            }
            UiEvent::DeleteSurroundingText(request) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let text = self.plain_text();
                let Some(selection) = self.document_selection() else {
                    return EventResult::Ignored;
                };
                if !request.matches_buffer(self.text_store_revision, &text, selection) {
                    return EventResult::Ignored;
                }
                let Some((start, end)) = self.plain_range_to_positions(request.range()) else {
                    return EventResult::Ignored;
                };
                if start == end {
                    return EventResult::Ignored;
                }
                let changed = self.apply_edit(|editor| {
                    let before = (editor.anchor, editor.focus);
                    editor.anchor = start;
                    editor.focus = end;
                    let changed = editor.delete_selection_inner();
                    if !changed {
                        editor.anchor = before.0;
                        editor.focus = before.1;
                    }
                    changed
                });
                if changed {
                    ctx.clear_ime_candidate();
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::ReplaceTextRange(request) => {
                if !self.focused {
                    return EventResult::Ignored;
                }
                let text = self.plain_text();
                let Some(selection) = self.document_selection() else {
                    return EventResult::Ignored;
                };
                if !request.matches_buffer(self.text_store_revision, &text, selection) {
                    return EventResult::Ignored;
                }
                let range = request.range();
                let Some(existing) = text.get(range.clone()) else {
                    return EventResult::Ignored;
                };
                let replacement = request.replacement();
                if existing == replacement {
                    if self.preedit.is_active() {
                        self.preedit.clear();
                        self.preedit_geometry = None;
                        self.bump_revision();
                        ctx.clear_ime_candidate();
                        return EventResult::Redraw;
                    }
                    return EventResult::Ignored;
                }
                let Some((start, end)) = self.plain_range_to_positions(range.clone()) else {
                    return EventResult::Ignored;
                };
                if range.start < range.end && start == end {
                    return EventResult::Ignored;
                }
                let changed = self.apply_edit(|editor| {
                    let before = (editor.anchor, editor.focus);
                    editor.anchor = start;
                    editor.focus = end;
                    let changed = if replacement.is_empty() {
                        editor.delete_selection_inner()
                    } else {
                        editor.insert_text_inner(replacement)
                    };
                    if !changed {
                        editor.anchor = before.0;
                        editor.focus = before.1;
                    }
                    changed
                });
                if changed {
                    ctx.clear_ime_candidate();
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::SetTextSelection { anchor, focus } => {
                let Some(anchor) = self.position_at_plain_offset(*anchor) else {
                    return EventResult::Ignored;
                };
                let Some(focus) = self.position_at_plain_offset(*focus) else {
                    return EventResult::Ignored;
                };
                if anchor != focus && !self.positions_in_same_editable_group(anchor, focus) {
                    return EventResult::Ignored;
                }
                let had_preedit = self.preedit.is_active();
                self.preedit.clear();
                self.preedit_geometry = None;
                let before = (self.anchor, self.focus, self.pending_style);
                self.anchor = anchor;
                self.focus = focus;
                self.pending_style = None;
                if (self.anchor, self.focus, self.pending_style) == before && !had_preedit {
                    EventResult::Ignored
                } else {
                    let selection_changed = (self.anchor, self.focus) != (before.0, before.1);
                    if had_preedit {
                        ctx.clear_ime_candidate();
                    }
                    self.visual_caret_hint = None;
                    self.vertical_goal_x = None;
                    self.bump_revision();
                    if selection_changed {
                        self.bump_text_store_revision();
                    }
                    EventResult::Redraw
                }
            }
            UiEvent::Action { name, args } => match name.as_str() {
                "focus" => {
                    ctx.request_focus(self.inner.id().to_string());
                    EventResult::Handled
                }
                "select_all" => Self::edit_result(self.select_all()),
                "set_text" => {
                    let text = args
                        .get("text")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();
                    self.set_plain_text(text);
                    self.release_own_capture(ctx);
                    ctx.clear_ime_candidate();
                    EventResult::Redraw
                }
                "insert_text" => {
                    let text = args
                        .get("text")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default();
                    let changed = self.insert_text(text);
                    if changed {
                        ctx.clear_ime_candidate();
                    }
                    Self::edit_result(changed)
                }
                "undo" => {
                    let changed = self.undo();
                    if changed {
                        ctx.clear_ime_candidate();
                    }
                    Self::edit_result(changed)
                }
                "redo" => {
                    let changed = self.redo();
                    if changed {
                        ctx.clear_ime_candidate();
                    }
                    Self::edit_result(changed)
                }
                "toggle_bold" => Self::edit_result(self.toggle_bold()),
                "toggle_italic" => Self::edit_result(self.toggle_italic()),
                _ => EventResult::Ignored,
            },
            _ => EventResult::Ignored,
        }
    }
}

impl Widget for RichTextEditor {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn role(&self) -> Role {
        Role::TEXT_INPUT
    }

    fn flex(&self) -> FlexItem {
        self.inner.flex()
    }

    fn focusable(&self) -> bool {
        !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor(&self) -> Cursor {
        Cursor::Text
    }

    fn revision(&self) -> u64 {
        self.revision
    }

    fn layout_version(&self) -> u64 {
        self.inner.layout_version()
    }

    fn is_width_dependent_height(&self) -> bool {
        self.inner.is_width_dependent_height()
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        cache: &mut LayoutCache,
    ) -> Option<f32> {
        self.inner.height_for_width(metrics, width, cache)
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.inner.measure_intrinsic(metrics, constraints, cache)
    }

    fn min_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.inner.min_content_size(metrics, cache)
    }

    fn max_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
        self.inner.max_content_size(metrics, cache)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        self.inner.measure(metrics, constraints, cache)
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        let before = self.inner.rect();
        self.inner.arrange(rect, metrics, cache);
        let after = self.inner.rect();
        if before.w != after.w || before.h != after.h {
            self.visual_caret_hint = None;
            self.vertical_goal_x = None;
        }
    }

    fn rect(&self) -> Rect {
        self.inner.rect()
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.capture_owned = false;
    }

    fn on_unmount(&mut self) {
        self.focused = false;
        self.focus_visible = false;
        self.preedit.clear();
        self.preedit_geometry = None;
        self.dragging = false;
        self.capture_owned = false;
        self.last_click = None;
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(RichTextEditorState {
            blocks: self.blocks.clone(),
            anchor: self.anchor,
            focus: self.focus,
            pending_style: self.pending_style,
            preedit: self.preedit.clone(),
            dragging: self.dragging,
            capture_owned: self.capture_owned,
            undo: self.undo.clone(),
            redo: self.redo.clone(),
            undo_bytes: self.undo_bytes,
            redo_bytes: self.redo_bytes,
        }))
    }

    /// 仅当当前文档块与快照完全一致时恢复选区、待定样式与撤销/重做历史。
    ///
    /// 这把 `save_state` 当作受控值内部状态迁移：应用已把正文替换成新值时不
    /// 覆盖新正文，也不恢复与新正文不匹配的旧选区。焦点仍由 `UiTree` 管理。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<RichTextEditorState>() else {
            return;
        };
        let RichTextEditorState {
            blocks,
            anchor,
            focus,
            pending_style,
            preedit,
            dragging,
            capture_owned,
            undo,
            redo,
            undo_bytes,
            redo_bytes,
        } = *state;
        if self.blocks != blocks {
            return;
        }
        let focus = self.sanitize_position(focus);
        let anchor = self.sanitize_position(anchor);
        if anchor != focus && !self.positions_in_same_editable_group(anchor, focus) {
            return;
        }
        self.anchor = anchor;
        self.focus = focus;
        self.pending_style = pending_style;
        self.preedit = preedit;
        self.visual_caret_hint = None;
        self.vertical_goal_x = None;
        self.last_click = None;
        let editable = matches!(self.blocks.get(self.focus.block), Some(Block::Paragraph(_)));
        if !editable {
            self.preedit.clear();
        }
        self.preedit_geometry = None;
        self.dragging = dragging;
        self.capture_owned = capture_owned;
        self.undo = undo;
        self.redo = redo;
        self.undo_bytes = undo_bytes;
        self.redo_bytes = redo_bytes;
        self.bump_revision();
        self.bump_text_store_revision();
    }

    fn ime_anchor(&self) -> Option<Pos> {
        self.current_ime_anchor()
    }

    fn ime_caret_rect(&self) -> Option<Rect> {
        self.current_ime_caret_rect()
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.disabled {
            return None;
        }
        let selection = self.document_selection()?;
        let (group_start, group_end) = self.editable_plain_bounds()?;
        let (selection_start, selection_end) = selection.range();
        if selection_start < group_start || selection_end > group_end {
            return None;
        }
        let text = self.plain_text();
        let window = ime_surrounding_window(&text, selection)?;
        let window = window.start.max(group_start)..window.end.min(group_end);
        self.text_store_snapshot_from(&text, window, capabilities)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn clip(&self) -> Option<Rect> {
        self.inner.clip()
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        let before_epoch = self.text_epoch;
        let before_layout = self.layout_version();
        let result = self.handle_event(ctx, event);
        if self.text_epoch != before_epoch {
            self.notify_text_change(ctx);
        }
        if result.needs_redraw() && self.layout_version() != before_layout {
            EventResult::Relayout
        } else {
            result
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let rect = self.inner.rect();
        if rect.is_empty() {
            return;
        }
        let scale = ctx.scale();
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let tokens = *ctx.theme().tokens();
        let radius = tokens.radius.md.max(0.0) * scale;
        let border_width = tokens.border.width.max(0.0) * scale;
        let state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let themed = ctx.theme().style(Role::TEXT_INPUT, state);
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        ctx.fill_round_rect(rect, themed.bg, radius);
        ctx.stroke_round_rect(rect, themed.border, border_width, radius);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, rect, radius);
        }
        self.inner.render(ctx);
        self.paint_selection(ctx, themed.selection);
        self.paint_preedit_and_caret(ctx, themed.caret);
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .label(self.label.clone())
            .value(self.plain_text())
            .disabled(self.disabled)
            .exposed(true)
            .prop("multiline", "true")
            .state("multiline", true);
        if let (Some(anchor), Some(focus)) = (
            self.plain_text_offset(self.anchor),
            self.plain_text_offset(self.focus),
        ) {
            semantics = semantics.text_selection(anchor, focus);
        }
        if !self.disabled {
            semantics = semantics
                .action("focus")
                .action("select_all")
                .action_spec("set_text", InputKind::Text)
                .action_spec("insert_text", InputKind::Text)
                .action("undo")
                .action("redo")
                .action("toggle_bold")
                .action("toggle_italic");
        }
        semantics
    }

    fn padding(&self) -> Edges {
        self.inner.padding()
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        self.inner.ink_overflow(metrics)
    }

    fn always_paints(&self) -> bool {
        self.inner.always_paints()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use y901_ui::{
        CompositionAttribute, CompositionAttributeRange, CompositionClauseRange, DocumentSelection,
        MemoryClipboard, PointerCapture, Pos, ShapedLineMetrics, TextSelectionSemantics,
        TextStoreCapabilities, TextStoreDeleteRequest, TextStoreReplaceRequest, TextStoreSnapshot,
        TextStyle, UiTree,
    };

    struct TestMetrics;

    impl TextMetrics for TestMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct SizedMetrics;

    impl TextMetrics for SizedMetrics {
        fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 8.0,
                style.size.unwrap_or(16.0),
            )
        }

        fn line_height(&self, style: &TextStyle) -> f32 {
            style.size.unwrap_or(16.0)
        }

        fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
            style.size().unwrap_or(16.0)
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[derive(Default)]
    struct DrawRecorder {
        texts: Vec<String>,
        draws: Vec<(Pos, String)>,
        fills: Vec<Rect>,
        colored_fills: Vec<(Rect, Color)>,
        clip_depth: usize,
    }

    impl TextMetrics for DrawRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn shaped_line_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> Option<ShapedLineMetrics> {
            let carets = y901_ui::cluster_boundaries(text)
                .into_iter()
                .map(|offset| TextCaret {
                    offset,
                    x: text[..offset].chars().count() as f32 * 8.0,
                })
                .collect();
            Some(ShapedLineMetrics {
                width: text.chars().count() as f32 * 8.0,
                carets,
            })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for DrawRecorder {
        fn size(&self) -> Size {
            Size::new(320.0, 160.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(rect);
            self.colored_fills.push((rect, color));
        }

        fn fill_round_rect(&mut self, _rect: Rect, _color: Color, _radius: f32) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push(text.to_string());
            self.draws.push((origin, text.to_string()));
            text.chars().count() as f32 * 8.0
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth = self.clip_depth.saturating_sub(1);
        }
    }

    const CTRL: Modifiers = Modifiers {
        shift: false,
        ctrl: true,
        alt: false,
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ctrl: false,
        alt: false,
    };
    const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
    };

    fn position(block: usize, offset: usize) -> RichTextPosition {
        RichTextPosition::new(block, offset)
    }

    fn mount(editor: &mut RichTextEditor) {
        mount_width(editor, 320.0);
    }

    fn mount_width(editor: &mut RichTextEditor, width: f32) {
        let metrics = TestMetrics;
        let mut cache = LayoutCache::new();
        let size = editor.measure(
            &metrics,
            Constraints::loose(Size::new(width, 160.0)),
            &mut cache,
        );
        editor.arrange(Rect::new(0.0, 0.0, size.w, size.h), &metrics, &mut cache);
    }

    fn focus(editor: &mut RichTextEditor) {
        let mut context = EventCtx::new(Some(editor.id().to_string()), Size::new(320.0, 160.0));
        let _ = editor.event(&mut context, &UiEvent::Focus(true));
    }

    fn press(editor: &mut RichTextEditor, key: Key, modifiers: Modifiers) -> EventResult {
        let mut context = EventCtx::new(Some(editor.id().to_string()), Size::new(320.0, 160.0));
        editor.event(&mut context, &UiEvent::Key { key, modifiers })
    }

    fn type_text(editor: &mut RichTextEditor, text: &str) -> EventResult {
        let mut context = EventCtx::new(Some(editor.id().to_string()), Size::new(320.0, 160.0));
        editor.event(&mut context, &UiEvent::Text(text.to_string()))
    }

    fn paragraph_spans(editor: &RichTextEditor, index: usize) -> &[Span] {
        match &editor.blocks()[index] {
            Block::Paragraph(spans) => spans,
            other => panic!("expected paragraph at {index}, got {other:?}"),
        }
    }

    #[test]
    fn from_plain_text_splits_paragraphs_and_round_trips() {
        let mut editor = RichTextEditor::from_plain_text("editor", "one\r\ntwo\n");
        assert_eq!(editor.blocks().len(), 3);
        assert_eq!(editor.plain_text(), "one\ntwo\n");
        assert_eq!(editor.cursor(), position(2, 0));

        editor.set_plain_text("abc");
        assert_eq!(editor.blocks().len(), 1);
        assert_eq!(editor.plain_text(), "abc");
        assert_eq!(editor.cursor(), position(0, 3));
    }

    #[test]
    fn inserting_before_combining_mark_advances_cursor_to_cluster_end() {
        let mut editor = RichTextEditor::from_plain_text("editor", "\u{0301}");
        assert!(editor.set_cursor(position(0, 0)));
        assert!(editor.insert_text("a"));
        assert_eq!(editor.plain_text(), "a\u{0301}");
        assert_eq!(editor.cursor(), position(0, 3));
        assert!(editor.insert_text("b"));
        assert_eq!(editor.plain_text(), "a\u{0301}b");
        assert_eq!(editor.cursor(), position(0, 4));
    }

    #[test]
    fn grapheme_cluster_navigation_and_deletion_keep_emoji_whole() {
        let emoji = "👩\u{200D}💻";
        let mut editor = RichTextEditor::from_plain_text("editor", format!("a{emoji}b"));
        let emoji_end = 1 + emoji.len();

        let mut context = EventCtx::new(Some(editor.id().to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut context,
                &UiEvent::SetTextSelection {
                    anchor: 3,
                    focus: emoji_end,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.anchor(), position(0, 1));
        assert_eq!(editor.cursor(), position(0, emoji_end));
        assert_eq!(editor.selected_plain_text().as_deref(), Some(emoji));

        assert!(editor.backspace());
        assert_eq!(editor.plain_text(), "ab");
        assert_eq!(editor.cursor(), position(0, 1));
    }

    #[test]
    fn delete_across_styled_spans_preserves_remaining_styles() {
        let blocks = vec![Block::Paragraph(vec![
            Span::styled("ab", InlineStyle::bold()),
            Span::new("cd"),
            Span::styled("ef", InlineStyle::italic()),
        ])];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        assert!(editor.set_selection(position(0, 1), position(0, 5)));
        assert!(editor.backspace());
        assert_eq!(editor.plain_text(), "af");
        let spans = paragraph_spans(&editor, 0);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "a");
        assert!(spans[0].style.bold);
        assert_eq!(spans[1].text, "f");
        assert!(spans[1].style.italic);
        assert_eq!(editor.cursor(), position(0, 1));
    }

    #[test]
    fn enter_splits_paragraph_with_style_and_backspace_merges() {
        let blocks = vec![Block::Paragraph(vec![
            Span::new("ab"),
            Span::styled("cd", InlineStyle::bold()),
        ])];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        editor.set_cursor(position(0, 3));
        assert!(editor.insert_paragraph_break());
        assert_eq!(editor.blocks().len(), 2);
        assert_eq!(editor.plain_text(), "abc\nd");
        assert_eq!(editor.cursor(), position(1, 0));
        assert!(paragraph_spans(&editor, 1)
            .iter()
            .all(|span| span.style.bold));

        assert!(editor.backspace());
        assert_eq!(editor.blocks().len(), 1);
        assert_eq!(editor.plain_text(), "abcd");
        assert_eq!(editor.cursor(), position(0, 3));
        let spans = paragraph_spans(&editor, 0);
        assert_eq!(spans[0].text, "ab");
        assert_eq!(spans[1].text, "cd");
        assert!(spans[1].style.bold);
    }

    #[test]
    fn bold_and_italic_toggle_selection_and_pending_typing_style() {
        let mut editor = RichTextEditor::from_plain_text("editor", "abcd");
        assert!(editor.set_selection(position(0, 1), position(0, 3)));
        assert!(editor.toggle_bold());
        let spans = paragraph_spans(&editor, 0);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].text, "bc");
        assert!(spans[1].style.bold);

        assert!(editor.toggle_bold());
        let spans = paragraph_spans(&editor, 0);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "abcd");
        assert!(!spans[0].style.bold);

        assert!(editor.set_cursor(position(0, 1)));
        assert!(editor.toggle_italic());
        assert!(editor.insert_text("X"));
        assert!(editor.insert_text("Y"));
        assert_eq!(editor.plain_text(), "aXYbcd");
        let spans = paragraph_spans(&editor, 0);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].text, "XY");
        assert!(spans[1].style.italic);
        assert!(!spans[0].style.italic);
        assert!(!spans[2].style.italic);
    }

    #[test]
    fn undo_and_redo_restore_document_and_selection() {
        let mut editor = RichTextEditor::from_plain_text("editor", "ab");
        editor.set_cursor(position(0, 2));
        assert!(editor.insert_text("c"));
        assert!(editor.set_selection(position(0, 0), position(0, 2)));
        assert!(editor.insert_text("X"));
        assert_eq!(editor.plain_text(), "Xc");

        assert!(editor.undo());
        assert_eq!(editor.plain_text(), "abc");
        assert_eq!(editor.selection(), Some((position(0, 0), position(0, 2))));
        assert!(editor.redo());
        assert_eq!(editor.plain_text(), "Xc");
        assert_eq!(editor.selection(), None);
        assert_eq!(editor.cursor(), position(0, 1));
    }

    #[test]
    fn history_respects_step_limit() {
        let mut editor = RichTextEditor::from_plain_text("editor", "");
        for _ in 0..(HISTORY_MAX_STEPS + 25) {
            editor.set_cursor(position(0, 0));
            assert!(editor.insert_text("x"));
        }
        assert_eq!(editor.undo.len(), HISTORY_MAX_STEPS);
        assert!(editor.undo.len() <= HISTORY_MAX_STEPS);
    }

    #[test]
    fn code_blocks_are_read_only_barriers_and_skipped_by_navigation() {
        let blocks = vec![
            Block::Paragraph(vec![Span::new("ab")]),
            Block::Code {
                lang: "rust".to_string(),
                lines: vec!["x".to_string()],
            },
            Block::Paragraph(vec![Span::new("cd")]),
        ];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        focus(&mut editor);
        editor.set_cursor(position(0, 2));

        assert_eq!(press(&mut editor, Key::Right, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(2, 0));
        assert_eq!(press(&mut editor, Key::Left, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 2));

        let before = editor.plain_text();
        assert!(!editor.delete_forward());
        editor.set_cursor(position(2, 0));
        assert!(!editor.backspace());
        assert_eq!(editor.plain_text(), before);

        editor.set_cursor(position(0, 0));
        assert!(!editor.set_selection(position(0, 0), position(2, 2)));
        assert_eq!(editor.selection(), None);
        editor.set_cursor(position(0, 2));
        assert_eq!(press(&mut editor, Key::Right, SHIFT), EventResult::Handled);
        assert_eq!(editor.cursor(), position(0, 2));
        assert_eq!(editor.selection(), None);

        assert!(editor.select_all());
        assert_eq!(editor.selected_plain_text().as_deref(), Some("ab"));
    }

    #[test]
    fn logical_line_navigation_respects_grapheme_columns() {
        let mut editor = RichTextEditor::from_blocks(
            "editor",
            vec![Block::Paragraph(vec![Span::new("ab\ncdef")])],
        );
        focus(&mut editor);
        editor.set_cursor(position(0, 4));

        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 4));
        assert_eq!(press(&mut editor, Key::Home, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 3));
        assert_eq!(press(&mut editor, Key::End, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 7));

        assert_eq!(press(&mut editor, Key::Home, SHIFT), EventResult::Redraw);
        assert_eq!(editor.selection(), Some((position(0, 3), position(0, 7))));
        assert_eq!(press(&mut editor, Key::Home, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 0));
        assert_eq!(press(&mut editor, Key::End, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 7));
    }

    #[test]
    fn visual_vertical_navigation_tracks_wrapped_lines_and_goal_x() {
        let mut editor = RichTextEditor::from_plain_text("editor", "abcdefgh ij");
        mount_width(&mut editor, 52.0);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 4)));

        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 9));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(38.0, 22.0, CARET_W, 16.0)),
            "shared soft-wrap boundary must stay on the upper visual line"
        );

        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(22.0, 38.0, CARET_W, 16.0))
        );

        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 9));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(38.0, 22.0, CARET_W, 16.0)),
            "moving back across a shorter visual line must preserve goal X"
        );

        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 4));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(38.0, 6.0, CARET_W, 16.0))
        );

        assert_eq!(press(&mut editor, Key::End, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 5));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(46.0, 6.0, CARET_W, 16.0))
        );
        assert_eq!(press(&mut editor, Key::Home, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 0));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(6.0, 6.0, CARET_W, 16.0))
        );

        assert!(editor.set_cursor(position(0, 4)));
        assert_eq!(press(&mut editor, Key::Down, SHIFT), EventResult::Redraw);
        assert_eq!(editor.selection(), Some((position(0, 4), position(0, 9))));
        assert_eq!(press(&mut editor, Key::Up, SHIFT), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 4));
        assert_eq!(editor.selection(), None);
    }

    #[test]
    fn visual_navigation_uses_visual_edges_in_mixed_bidi() {
        let mut editor = RichTextEditor::from_plain_text("editor", "aאבג");
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 3)));

        assert_eq!(press(&mut editor, Key::End, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(38.0, 6.0, CARET_W, 16.0)),
            "End must keep the right-hand Bidi stop for logical offset 1"
        );

        assert_eq!(press(&mut editor, Key::Home, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 0));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(6.0, 6.0, CARET_W, 16.0))
        );

        assert_eq!(press(&mut editor, Key::End, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(press(&mut editor, Key::Left, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 0));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(6.0, 6.0, CARET_W, 16.0)),
            "logical horizontal movement must clear the visual affinity hint"
        );
    }

    #[test]
    fn visual_vertical_navigation_maps_bidi_target_x_and_affinity() {
        let mut editor = RichTextEditor::from_blocks(
            "editor",
            vec![Block::Paragraph(vec![Span::new("aאבג\nאב")])],
        );
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 3)));

        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 8));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(22.0, 22.0, CARET_W, 16.0))
        );
        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 3));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(30.0, 6.0, CARET_W, 16.0)),
            "Bidi vertical movement must preserve the original goal X"
        );

        assert_eq!(press(&mut editor, Key::End, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(38.0, 6.0, CARET_W, 16.0))
        );
        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 8));
        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(38.0, 6.0, CARET_W, 16.0)),
            "vertical navigation must retain the right-hand Bidi stop on return"
        );
    }

    #[test]
    fn visual_vertical_navigation_skips_code_blocks_and_preserves_goal_x() {
        let blocks = vec![
            Block::Paragraph(vec![Span::new("abcdefgh ij")]),
            Block::Code {
                lang: "rust".to_string(),
                lines: vec!["let x = 1;".to_string()],
            },
            Block::Paragraph(vec![Span::new("abcdefgh ij")]),
        ];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        mount_width(&mut editor, 52.0);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 4)));

        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 9));
        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(2, 4));
        let rect = editor
            .ime_caret_rect()
            .expect("caret rect after crossing code");
        assert_eq!((rect.x, rect.h), (38.0, 16.0));
        assert!(
            rect.y > 60.0,
            "target is the paragraph after the code block"
        );

        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(press(&mut editor, Key::Down, SHIFT), EventResult::Handled);
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(editor.selection(), None);
    }

    #[test]
    fn visual_navigation_uses_mixed_line_heights_from_shared_layout() {
        let mut editor = RichTextEditor::from_blocks(
            "editor",
            vec![Block::Paragraph(vec![
                Span::styled("abcd", InlineStyle::size(24.0)),
                Span::new("\nef"),
            ])],
        );
        let metrics = SizedMetrics;
        let mut cache = LayoutCache::new();
        let size = editor.measure(
            &metrics,
            Constraints::loose(Size::new(320.0, 160.0)),
            &mut cache,
        );
        editor.arrange(Rect::new(0.0, 0.0, size.w, size.h), &metrics, &mut cache);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 6)));

        assert_eq!(press(&mut editor, Key::Up, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(14.0, 6.0, CARET_W, 24.0))
        );
        assert_eq!(press(&mut editor, Key::Down, NONE), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 6));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(14.0, 30.0, CARET_W, 16.0))
        );
    }

    #[test]
    fn pointer_hit_preserves_soft_wrap_and_bidi_caret_affinity() {
        let mut wrapped = RichTextEditor::from_plain_text("wrapped", "abcdefgh ij");
        mount_width(&mut wrapped, 52.0);
        focus(&mut wrapped);
        let mut down = EventCtx::new(Some("wrapped".to_string()), Size::new(52.0, 160.0));
        assert_eq!(
            wrapped.event(
                &mut down,
                &UiEvent::MouseDown {
                    pos: Pos::new(47.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(wrapped.cursor(), position(0, 5));
        assert_eq!(
            wrapped.ime_caret_rect(),
            Some(Rect::new(46.0, 6.0, CARET_W, 16.0)),
            "clicking the right edge of a soft-wrapped line must keep its upper-line affinity"
        );

        let mut bidi = RichTextEditor::from_plain_text("bidi", "aאבג");
        mount(&mut bidi);
        focus(&mut bidi);
        let mut down = EventCtx::new(Some("bidi".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            bidi.event(
                &mut down,
                &UiEvent::MouseDown {
                    pos: Pos::new(36.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(bidi.cursor(), position(0, 1));
        assert_eq!(
            bidi.ime_caret_rect(),
            Some(Rect::new(38.0, 6.0, CARET_W, 16.0)),
            "clicking the right-hand Bidi stop must keep its visual side"
        );
    }

    #[test]
    fn keyboard_events_require_focus_and_disabled_rejects_edits() {
        let mut editor = RichTextEditor::from_plain_text("editor", "ab");
        let mut context = EventCtx::new(None, Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut context, &UiEvent::Text("c".to_string())),
            EventResult::Ignored
        );
        assert_eq!(editor.plain_text(), "ab");

        focus(&mut editor);
        assert_eq!(type_text(&mut editor, "c"), EventResult::Relayout);
        assert_eq!(editor.plain_text(), "abc");

        let mut disabled = RichTextEditor::from_plain_text("disabled", "ab").disabled(true);
        assert!(!Widget::focusable(&disabled));
        let mut context = EventCtx::new(Some("disabled".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            disabled.event(&mut context, &UiEvent::Focus(true)),
            EventResult::Ignored
        );
        assert_eq!(
            disabled.event(&mut context, &UiEvent::Text("c".to_string())),
            EventResult::Ignored
        );
        assert_eq!(disabled.plain_text(), "ab");
        assert!(disabled.semantics().disabled);
    }

    #[test]
    fn state_snapshot_restores_selection_and_history_for_same_blocks() {
        let mut source = RichTextEditor::from_plain_text("editor", "ab");
        source.set_cursor(position(0, 1));
        assert!(source.insert_text("X"));
        assert!(source.set_selection(position(0, 0), position(0, 2)));
        let state = Widget::save_state(&source).expect("editor state");

        let mut restored = RichTextEditor::from_plain_text("editor", "aXb");
        Widget::restore_state(&mut restored, state);
        assert_eq!(restored.selection(), Some((position(0, 0), position(0, 2))));
        assert!(restored.undo());
        assert_eq!(restored.plain_text(), "ab");

        let state = Widget::save_state(&restored).expect("editor state");
        let mut changed = RichTextEditor::from_plain_text("editor", "different");
        Widget::restore_state(&mut changed, state);
        assert_eq!(changed.plain_text(), "different");
        Widget::restore_state(&mut restored, Box::new(7u32));
    }

    #[test]
    fn semantics_expose_plain_text_selection_and_actions() {
        let mut editor = RichTextEditor::from_plain_text("editor", "ab\ncd").label("Body");
        assert_eq!(editor.role(), Role::TEXT_INPUT);
        let semantics = editor.semantics();
        assert_eq!(semantics.label, "Body");
        assert_eq!(semantics.value, "ab\ncd");
        assert!(semantics.exposed_to_ai);
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "multiline" && value == "true"));
        assert!(semantics
            .actions
            .iter()
            .any(|action| action.name == "set_text" && action.input == InputKind::Text));

        assert!(editor.set_selection(position(0, 1), position(1, 1)));
        let semantics = editor.semantics();
        assert_eq!(
            semantics.text_selection,
            Some(TextSelectionSemantics {
                anchor: 1,
                focus: 4,
            })
        );
    }

    #[test]
    fn render_draws_styled_text_and_balances_clips() {
        let mut editor = RichTextEditor::from_plain_text("editor", "hello");
        mount(&mut editor);
        let mut recorder = DrawRecorder::default();
        editor.render(&mut recorder);
        assert!(recorder.texts.iter().any(|text| text == "hello"));
        assert_eq!(recorder.clip_depth, 0);
    }

    fn fill_count_at(fills: &[Rect], point: Pos) -> usize {
        fills.iter().filter(|rect| rect.contains(point)).count()
    }

    #[test]
    fn selection_render_paints_clipped_non_overlapping_highlight() {
        let mut editor = RichTextEditor::from_blocks(
            "editor",
            vec![
                Block::Paragraph(vec![Span::new("ab")]),
                Block::Paragraph(vec![Span::new("")]),
                Block::Paragraph(vec![Span::new("cd")]),
            ],
        );
        mount(&mut editor);
        assert!(editor.set_selection(position(0, 1), position(2, 1)));

        let mut recorder = DrawRecorder::default();
        editor.render(&mut recorder);
        assert_eq!(recorder.clip_depth, 0);
        let selection = y901_ui::Theme::DARK
            .style(Role::TEXT_INPUT, State::Normal)
            .selection;
        let fills: Vec<Rect> = recorder
            .colored_fills
            .iter()
            .filter(|(_, color)| *color == selection)
            .map(|(rect, _)| *rect)
            .collect();
        assert!(
            !fills.is_empty(),
            "选区必须使用 TEXT_INPUT 的 selection 颜色绘制"
        );
        let viewport = editor.rect();
        for rect in &fills {
            assert!(rect.w > 0.0 && rect.h > 0.0);
            assert!(rect.x >= viewport.x && rect.y >= viewport.y);
            assert!(rect.right() <= viewport.right() + 0.01);
            assert!(rect.bottom() <= viewport.bottom() + 0.01);
        }
        assert_eq!(fill_count_at(&fills, Pos::new(16.0, 10.0)), 1, "b");
        assert_eq!(fill_count_at(&fills, Pos::new(100.0, 10.0)), 1, "段尾余量");
        assert_eq!(fill_count_at(&fills, Pos::new(100.0, 30.0)), 1, "空段");
        assert_eq!(fill_count_at(&fills, Pos::new(8.0, 46.0)), 1, "c");
        assert_eq!(fill_count_at(&fills, Pos::new(8.0, 10.0)), 0, "未选中的 a");
        assert_eq!(fill_count_at(&fills, Pos::new(16.0, 46.0)), 0, "未选中的 d");
    }

    #[test]
    fn selection_highlight_and_preedit_overlay_render_together() {
        let mut editor = RichTextEditor::from_plain_text("editor", "abcd");
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_selection(position(0, 1), position(0, 3)));

        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert!(editor.preedit.is_active());

        let mut recorder = DrawRecorder::default();
        editor.render(&mut recorder);
        assert_eq!(recorder.clip_depth, 0);
        let selection = y901_ui::Theme::DARK
            .style(Role::TEXT_INPUT, State::Focused)
            .selection;
        assert!(recorder
            .colored_fills
            .iter()
            .any(|(_, color)| *color == selection));
        assert!(recorder.draws.iter().any(|(_, text)| text == "ni"));
        assert!(recorder
            .fills
            .iter()
            .any(|rect| (rect.w - CARET_W).abs() <= 0.01));
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 3))));
        assert!(editor.preedit.is_active());
    }

    #[test]
    fn clipboard_shortcuts_copy_cut_and_paste_plain_text() {
        let mut editor = RichTextEditor::from_plain_text("editor", "abc")
            .with_clipboard(Box::new(MemoryClipboard::new("")));
        focus(&mut editor);
        assert!(editor.set_selection(position(0, 0), position(0, 2)));
        assert_eq!(
            press(&mut editor, Key::Char('c'), CTRL),
            EventResult::Handled
        );
        editor.set_cursor(position(0, 3));
        assert_eq!(
            press(&mut editor, Key::Char('v'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "abcab");

        assert!(editor.set_selection(position(0, 0), position(0, 3)));
        assert_eq!(
            press(&mut editor, Key::Char('x'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "ab");
        editor.set_cursor(position(0, 2));
        assert_eq!(
            press(&mut editor, Key::Char('v'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "ababc");
    }

    #[test]
    fn actions_and_set_text_selection_follow_plain_offsets() {
        let mut editor = RichTextEditor::from_plain_text("editor", "ab\ncd");
        let mut context = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut context,
                &UiEvent::SetTextSelection {
                    anchor: 1,
                    focus: 4,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.selection(), Some((position(0, 1), position(1, 1))));
        assert_eq!(
            editor.event(
                &mut context,
                &UiEvent::Action {
                    name: "toggle_bold".to_string(),
                    args: Json::obj(),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(
            editor.event(
                &mut context,
                &UiEvent::Action {
                    name: "set_text".to_string(),
                    args: Json::obj().set("text", "reset"),
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "reset");
    }

    #[test]
    fn tree_dispatch_routes_keyboard_input_to_focused_editor() {
        let mut tree = UiTree::new(Box::new(RichTextEditor::from_plain_text("editor", "ab")));
        tree.layout(Size::new(320.0, 160.0), &TestMetrics);
        assert!(tree.set_focus(Some("editor".to_string())).is_ok());
        assert_eq!(
            tree.dispatch(&UiEvent::Text("c".to_string())),
            EventResult::Relayout
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: Key::Left,
                modifiers: NONE
            }),
            EventResult::Redraw
        );
        let mut observed = String::new();
        assert!(tree.with_node_mut("editor", &mut |widget| {
            let editor = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<RichTextEditor>())
                .expect("rich text editor");
            observed = editor.plain_text();
            assert_eq!(editor.cursor(), position(0, 2));
        }));
        assert_eq!(observed, "abc");
    }

    #[test]
    fn editing_requests_real_relayout_and_grows_parent_tracked_height() {
        let mut tree = UiTree::new(Box::new(
            y901_ui::Flex::column("root")
                .push(Box::new(RichTextEditor::from_plain_text("editor", "ab"))),
        ));
        let viewport = Size::new(160.0, 400.0);
        tree.layout(viewport, &TestMetrics);
        assert!(tree.set_focus(Some("editor".to_string())).is_ok());
        let before = tree.rect_of("editor").expect("editor rect before edit");

        assert_eq!(
            tree.dispatch(&UiEvent::Text("c\nd".to_string())),
            EventResult::Relayout
        );
        assert!(
            tree.take_layout_request(),
            "text growth must persist a tree-level layout request"
        );
        tree.layout(viewport, &TestMetrics);
        let after = tree.rect_of("editor").expect("editor rect after edit");
        assert!(
            after.h > before.h,
            "multi-line edit must grow the editor's laid-out height: before={before:?}, after={after:?}"
        );
    }

    #[test]
    fn pointer_click_and_drag_select_via_shared_geometry() {
        let mut editor = RichTextEditor::from_plain_text("editor", "abcdef");
        mount(&mut editor);

        let mut down = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut down,
                &UiEvent::MouseDown {
                    pos: Pos::new(14.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            down.pointer_capture,
            Some(PointerCapture::Capture("editor".to_string()))
        );
        assert_eq!(down.focus_request.as_deref(), Some("editor"));
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(editor.selection(), None);
        assert!(editor.dragging);
        assert!(editor.capture_owned);

        let mut drag = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut drag,
                &UiEvent::MouseMove {
                    pos: Pos::new(30.0, 10.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.anchor(), position(0, 1));
        assert_eq!(editor.cursor(), position(0, 3));
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 3))));

        let mut up = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut up,
                &UiEvent::MouseUp {
                    pos: Pos::new(30.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );
        assert_eq!(up.pointer_capture, Some(PointerCapture::Release));
        assert!(!editor.dragging);
        assert!(!editor.capture_owned);

        let mut stray = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut stray,
                &UiEvent::MouseMove {
                    pos: Pos::new(100.0, 10.0),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 3))));

        let mut shift_down = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut shift_down,
                &UiEvent::MouseDown {
                    pos: Pos::new(46.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: SHIFT,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.anchor(), position(0, 1));
        assert_eq!(editor.cursor(), position(0, 5));
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 5))));

        // Dragging outside the widget keeps extending selection through pointer capture.
        let mut drag_out = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut drag_out,
                &UiEvent::MouseMove {
                    pos: Pos::new(1000.0, 500.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 6))));

        let mut up_out = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut up_out,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );
        assert_eq!(up_out.pointer_capture, Some(PointerCapture::Release));
        assert!(!editor.dragging);
        assert!(!editor.capture_owned);
    }

    #[test]
    fn ctrl_word_navigation_and_shift_follow_uax29_segments() {
        let mut editor = RichTextEditor::from_plain_text("editor", "alpha beta e\u{301}clair");
        mount(&mut editor);
        focus(&mut editor);
        let ctrl_shift = Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
        };

        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 6));
        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 0));
        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Handled);

        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 6));
        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 19));
        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Handled);

        assert_eq!(
            press(&mut editor, Key::Left, ctrl_shift),
            EventResult::Redraw
        );
        assert_eq!(editor.anchor(), position(0, 19));
        assert_eq!(editor.cursor(), position(0, 11));
        assert_eq!(editor.selection(), Some((position(0, 11), position(0, 19))));
    }

    #[test]
    fn ctrl_word_navigation_crosses_paragraphs_but_not_code_blocks() {
        let blocks = vec![
            Block::Paragraph(vec![Span::new("alpha")]),
            Block::Paragraph(vec![Span::new("beta")]),
            Block::Code {
                lang: "rust".to_string(),
                lines: vec!["let x = 1;".to_string()],
            },
            Block::Paragraph(vec![Span::new("delta epsilon")]),
        ];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        mount(&mut editor);
        focus(&mut editor);
        let ctrl_shift = Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
        };

        assert!(editor.set_cursor(position(1, 4)));
        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(1, 0));
        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(0, 0));
        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(1, 0));

        assert!(editor.set_selection(position(0, 0), position(1, 4)));
        assert_eq!(
            press(&mut editor, Key::Left, ctrl_shift),
            EventResult::Redraw
        );
        assert_eq!(editor.anchor(), position(0, 0));
        assert_eq!(editor.cursor(), position(1, 0));
        assert!(editor.set_selection(position(1, 4), position(1, 4)));
        assert_eq!(
            press(&mut editor, Key::Left, ctrl_shift),
            EventResult::Redraw
        );
        assert_eq!(editor.selection(), Some((position(1, 0), position(1, 4))));
        assert_eq!(
            press(&mut editor, Key::Left, ctrl_shift),
            EventResult::Redraw
        );
        assert_eq!(editor.selection(), Some((position(0, 0), position(1, 4))));

        assert!(editor.set_cursor(position(1, 4)));
        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Handled);
        assert_eq!(editor.cursor(), position(1, 4));
        assert!(editor.set_cursor(position(3, 0)));
        assert_eq!(press(&mut editor, Key::Left, CTRL), EventResult::Handled);
        assert_eq!(editor.cursor(), position(3, 0));
        assert_eq!(press(&mut editor, Key::Right, CTRL), EventResult::Redraw);
        assert_eq!(editor.cursor(), position(3, 6));
    }

    #[test]
    fn ctrl_word_deletion_respects_selection_paragraphs_and_undo() {
        let mut editor = RichTextEditor::from_plain_text("editor", "alpha beta gamma");
        mount(&mut editor);
        focus(&mut editor);
        assert_eq!(
            press(&mut editor, Key::Backspace, CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "alpha beta ");
        assert_eq!(
            press(&mut editor, Key::Backspace, CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "alpha ");
        assert_eq!(
            press(&mut editor, Key::Backspace, CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "");
        assert_eq!(
            press(&mut editor, Key::Char('z'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "alpha ");

        let mut forward = RichTextEditor::from_plain_text("forward", "alpha beta");
        mount(&mut forward);
        focus(&mut forward);
        assert!(forward.set_cursor(position(0, 0)));
        assert_eq!(
            press(&mut forward, Key::Delete, CTRL),
            EventResult::Relayout
        );
        assert_eq!(forward.plain_text(), "beta");

        let mut selected = RichTextEditor::from_plain_text("selected", "alpha beta");
        mount(&mut selected);
        focus(&mut selected);
        assert!(selected.set_selection(position(0, 1), position(0, 3)));
        assert_eq!(
            press(&mut selected, Key::Delete, CTRL),
            EventResult::Relayout
        );
        assert_eq!(selected.plain_text(), "aha beta");

        let blocks = vec![
            Block::Paragraph(vec![Span::new("alpha")]),
            Block::Paragraph(vec![Span::new("beta")]),
        ];
        let mut cross = RichTextEditor::from_blocks("cross", blocks.clone());
        mount(&mut cross);
        focus(&mut cross);
        assert!(cross.set_cursor(position(0, 5)));
        assert_eq!(press(&mut cross, Key::Delete, CTRL), EventResult::Relayout);
        assert_eq!(cross.plain_text(), "alphabeta");
        assert_eq!(
            press(&mut cross, Key::Char('z'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(cross.plain_text(), "alpha\nbeta");

        let mut backward = RichTextEditor::from_blocks("backward", blocks);
        mount(&mut backward);
        focus(&mut backward);
        assert!(backward.set_cursor(position(1, 0)));
        assert_eq!(
            press(&mut backward, Key::Backspace, CTRL),
            EventResult::Relayout
        );
        assert_eq!(backward.plain_text(), "beta");
    }

    #[test]
    fn double_click_selects_uax29_word_and_respects_window() {
        let mut editor = RichTextEditor::from_plain_text("editor", "alpha beta");
        mount(&mut editor);
        focus(&mut editor);
        let click = Pos::new(62.0, 10.0);

        let mut first = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut first,
                &UiEvent::MouseDown {
                    pos: click,
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.cursor(), position(0, 7));
        assert_eq!(editor.selection(), None);
        let mut up = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut up,
                &UiEvent::MouseUp {
                    pos: click,
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );

        let mut second = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut second,
                &UiEvent::MouseDown {
                    pos: click,
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.selection(), Some((position(0, 6), position(0, 10))));
        assert_eq!(editor.cursor(), position(0, 10));

        let mut disabled = RichTextEditor::from_plain_text("disabled", "alpha beta")
            .double_click_window(Duration::ZERO);
        assert!(disabled.get_double_click_window().is_zero());
        mount(&mut disabled);
        focus(&mut disabled);
        for expected in [EventResult::Redraw, EventResult::Handled] {
            let mut down = EventCtx::new(Some("disabled".to_string()), Size::new(320.0, 160.0));
            assert_eq!(
                disabled.event(
                    &mut down,
                    &UiEvent::MouseDown {
                        pos: click,
                        button: MouseButton::Left,
                        modifiers: NONE,
                    }
                ),
                expected
            );
            let mut up = EventCtx::new(Some("disabled".to_string()), Size::new(320.0, 160.0));
            let _ = disabled.event(
                &mut up,
                &UiEvent::MouseUp {
                    pos: click,
                    button: MouseButton::Left,
                    modifiers: NONE,
                },
            );
        }
        assert_eq!(disabled.cursor(), position(0, 7));
        assert_eq!(disabled.selection(), None);
    }

    #[test]
    fn double_click_window_follows_tree_and_explicit_override_wins() {
        let mut editor = RichTextEditor::from_plain_text("editor", "alpha beta");
        assert_eq!(
            editor.get_double_click_window(),
            DEFAULT_DOUBLE_CLICK_WINDOW
        );
        let mut context = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        context.double_click_window = Duration::ZERO;
        let _ = editor.event(&mut context, &UiEvent::Focus(true));
        assert!(editor.get_double_click_window().is_zero());

        let explicit = RichTextEditor::from_plain_text("explicit", "alpha beta")
            .double_click_window(Duration::from_secs(10));
        let mut context = EventCtx::new(Some("explicit".to_string()), Size::new(320.0, 160.0));
        context.double_click_window = Duration::ZERO;
        let mut explicit = explicit;
        let _ = explicit.event(&mut context, &UiEvent::Focus(true));
        assert_eq!(explicit.get_double_click_window(), Duration::from_secs(10));
    }

    #[test]
    fn pointer_click_ignores_read_only_code_blocks() {
        let blocks = vec![
            Block::Paragraph(vec![Span::new("ab")]),
            Block::Code {
                lang: "rust".to_string(),
                lines: vec!["x".to_string()],
            },
            Block::Paragraph(vec![Span::new("cd")]),
        ];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        mount(&mut editor);
        assert!(editor.set_cursor(position(2, 0)));

        let mut code_click = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut code_click,
                &UiEvent::MouseDown {
                    pos: Pos::new(14.0, 30.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );
        assert_eq!(code_click.pointer_capture, None);
        assert_eq!(editor.cursor(), position(2, 0));
        assert!(!editor.dragging);

        let mut below = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut below,
                &UiEvent::MouseDown {
                    pos: Pos::new(14.0, 55.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.cursor(), position(2, 1));
        let mut up = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut up,
                &UiEvent::MouseUp {
                    pos: Pos::new(14.0, 55.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );

        let mut top = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut top,
                &UiEvent::MouseDown {
                    pos: Pos::new(22.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(editor.cursor(), position(0, 2));
    }

    #[test]
    fn ime_compose_snapshot_commits_through_normal_edit_history() {
        let changes = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&changes);
        let mut editor = RichTextEditor::from_plain_text("editor", "ab")
            .on_change(move |text| recorded.borrow_mut().push(text.to_string()));
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 1)));

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "ni",
            None,
            Some(2),
            [CompositionAttributeRange {
                start: 0,
                end: 2,
                attribute: CompositionAttribute::Underline,
            }],
            [CompositionClauseRange { start: 0, end: 2 }],
        ));
        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::ComposeSnapshot(preedit.clone())),
            EventResult::Redraw
        );
        assert!(editor.preedit.is_active());
        assert_eq!(editor.preedit.text(), "ni");
        assert_eq!(editor.preedit.cursor(), Some(2));
        assert_eq!(editor.preedit.attributes(), preedit.attributes());
        assert_eq!(editor.preedit.clauses(), preedit.clauses());
        assert_eq!(editor.plain_text(), "ab");
        assert!(!editor.can_undo());
        assert!(changes.borrow().is_empty());
        assert_eq!(compose.ime_candidate, Some(Pos::new(14.0, 22.0)));
        assert_eq!(editor.ime_anchor(), Some(Pos::new(14.0, 22.0)));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(14.0, 6.0, CARET_W, 16.0))
        );

        let mut recorder = DrawRecorder::default();
        editor.render(&mut recorder);
        assert_eq!(recorder.clip_depth, 0);
        assert!(
            recorder
                .draws
                .iter()
                .any(|(origin, text)| text == "ni" && *origin == Pos::new(14.0, 6.0)),
            "preedit overlay must use the shared caret origin: {:?}",
            recorder.draws
        );
        assert!(
            recorder.fills.iter().any(|rect| {
                (rect.x - 30.0).abs() <= 0.01
                    && (rect.y - 6.0).abs() <= 0.01
                    && (rect.w - CARET_W).abs() <= 0.01
                    && (rect.h - 16.0).abs() <= 0.01
            }),
            "caret must follow the rendered preedit cursor: {:?}",
            recorder.fills
        );
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(30.0, 6.0, CARET_W, 16.0))
        );
        assert_eq!(editor.ime_anchor(), Some(Pos::new(30.0, 22.0)));

        let mut commit = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut commit, &UiEvent::Text("ni".to_string())),
            EventResult::Relayout
        );
        assert!(!editor.preedit.is_active());
        assert_eq!(commit.ime_candidate, None);
        assert_eq!(editor.plain_text(), "anib");
        assert_eq!(editor.cursor(), position(0, 3));
        assert_eq!(changes.borrow().len(), 1);
        assert_eq!(changes.borrow()[0], "anib");

        mount(&mut editor);
        assert_eq!(editor.ime_anchor(), Some(Pos::new(30.0, 22.0)));
        assert_eq!(
            editor.ime_caret_rect(),
            Some(Rect::new(30.0, 6.0, CARET_W, 16.0))
        );

        assert_eq!(
            press(&mut editor, Key::Char('z'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "ab");
        assert_eq!(editor.cursor(), position(0, 1));
        assert_eq!(changes.borrow().len(), 2);
        assert_eq!(changes.borrow()[1], "ab");
    }

    #[test]
    fn ime_compose_cancel_escape_focus_loss_and_code_blocks_are_safe() {
        let changes = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&changes);
        let mut editor = RichTextEditor::from_plain_text("editor", "ab")
            .on_change(move |text| recorded.borrow_mut().push(text.to_string()));
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 1)));

        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert_eq!(editor.preedit.text(), "ni");
        assert_eq!(compose.ime_candidate, Some(Pos::new(14.0, 22.0)));

        // Pointer input during composition must not move the caret or steal capture.
        let mut click = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut click,
                &UiEvent::MouseDown {
                    pos: Pos::new(30.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );
        assert_eq!(click.pointer_capture, None);
        assert_eq!(editor.cursor(), position(0, 1));
        assert!(editor.preedit.is_active());

        let mut cancel = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut cancel, &UiEvent::ComposeSnapshot(Composition::empty())),
            EventResult::Redraw
        );
        assert!(!editor.preedit.is_active());
        assert_eq!(cancel.ime_candidate, None);
        assert_eq!(editor.plain_text(), "ab");
        assert!(!editor.can_undo());
        assert!(changes.borrow().is_empty());

        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        let mut escape = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut escape,
                &UiEvent::Key {
                    key: Key::Escape,
                    modifiers: NONE,
                }
            ),
            EventResult::Redraw
        );
        assert!(!editor.preedit.is_active());
        assert_eq!(escape.ime_candidate, None);
        assert_eq!(editor.plain_text(), "ab");
        assert!(!editor.can_undo());
        assert!(changes.borrow().is_empty());

        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        let mut empty = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut empty, &UiEvent::Text(String::new())),
            EventResult::Redraw
        );
        assert!(!editor.preedit.is_active());
        assert_eq!(empty.ime_candidate, None);
        assert_eq!(editor.plain_text(), "ab");
        assert!(changes.borrow().is_empty());

        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        let mut blur = EventCtx::new(None, Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut blur, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!editor.preedit.is_active());
        assert_eq!(blur.ime_candidate, None);
        assert_eq!(editor.plain_text(), "ab");
        assert!(!editor.can_undo());
        assert!(changes.borrow().is_empty());

        // A code-only document has no editable paragraph to anchor a composition.
        let mut code_only = RichTextEditor::from_blocks(
            "editor",
            vec![Block::Code {
                lang: "rust".to_string(),
                lines: vec!["fn main() {}".to_string()],
            }],
        );
        mount(&mut code_only);
        focus(&mut code_only);
        let before = code_only.plain_text();
        let mut code_ctx = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            code_only.event(&mut code_ctx, &UiEvent::Compose("ni".to_string())),
            EventResult::Ignored
        );
        assert!(!code_only.preedit.is_active());
        assert_eq!(code_ctx.ime_candidate, None);
        assert_eq!(code_only.plain_text(), before);
        assert!(code_only.ime_anchor().is_none());
        assert!(code_only.ime_caret_rect().is_none());
    }

    #[test]
    fn ime_commit_replaces_selection_through_normal_insert_history() {
        let mut editor = RichTextEditor::from_plain_text("editor", "abcd");
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_selection(position(0, 1), position(0, 3)));

        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose, &UiEvent::Compose("X".to_string())),
            EventResult::Redraw
        );
        assert_eq!(editor.plain_text(), "abcd");
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 3))));

        let mut commit = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut commit, &UiEvent::Text("X".to_string())),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "aXd");
        assert_eq!(editor.cursor(), position(0, 2));
        assert!(!editor.preedit.is_active());

        assert_eq!(
            press(&mut editor, Key::Char('z'), CTRL),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "abcd");
        assert_eq!(editor.selection(), Some((position(0, 1), position(0, 3))));
    }

    #[test]
    fn state_snapshot_restores_preedit_drag_and_recomputes_ime_geometry() {
        let mut source = RichTextEditor::from_plain_text("editor", "ab");
        mount(&mut source);
        focus(&mut source);
        assert!(source.set_cursor(position(0, 1)));
        assert!(source.insert_text("X"));
        assert_eq!(source.plain_text(), "aXb");
        mount(&mut source);
        assert!(source.set_cursor(position(0, 1)));

        let mut down = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            source.event(
                &mut down,
                &UiEvent::MouseDown {
                    pos: Pos::new(14.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: NONE,
                }
            ),
            EventResult::Handled
        );
        assert!(source.dragging);
        assert!(source.capture_owned);

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "ni",
            Some((0, 1)),
            Some(1),
            [CompositionAttributeRange {
                start: 0,
                end: 2,
                attribute: CompositionAttribute::Underline,
            }],
            [CompositionClauseRange { start: 0, end: 2 }],
        ));
        let mut compose = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            source.event(&mut compose, &UiEvent::ComposeSnapshot(preedit.clone())),
            EventResult::Redraw
        );
        let mut recorder = DrawRecorder::default();
        source.render(&mut recorder);
        assert_eq!(
            source.ime_caret_rect(),
            Some(Rect::new(22.0, 6.0, CARET_W, 16.0)),
            "preedit cursor at byte 1 sits one glyph after the anchor"
        );

        let state = Widget::save_state(&source).expect("editor state");
        let mut restored = RichTextEditor::from_plain_text("editor", "aXb");
        mount(&mut restored);
        Widget::restore_state(&mut restored, state);
        assert!(restored.preedit.is_active());
        assert_eq!(restored.preedit.text(), "ni");
        assert_eq!(restored.preedit.selection(), Some((0, 1)));
        assert_eq!(restored.preedit.cursor(), Some(1));
        assert_eq!(restored.preedit.attributes(), preedit.attributes());
        assert_eq!(restored.preedit.clauses(), preedit.clauses());
        assert!(restored.dragging);
        assert!(restored.capture_owned);
        assert!(restored.preedit_geometry.is_none());
        assert!(
            restored.ime_anchor().is_none(),
            "focus is not yet restored by restore_state"
        );
        focus(&mut restored);
        assert_eq!(
            restored.ime_caret_rect(),
            Some(Rect::new(14.0, 6.0, CARET_W, 16.0)),
            "before render the anchor falls back to the document caret"
        );
        let mut recorder = DrawRecorder::default();
        restored.render(&mut recorder);
        assert_eq!(
            restored.ime_caret_rect(),
            Some(Rect::new(22.0, 6.0, CARET_W, 16.0)),
            "restored preedit cursor geometry must be recomputed from the new layout"
        );
        assert_eq!(restored.ime_anchor(), Some(Pos::new(22.0, 22.0)));

        let state = Widget::save_state(&source).expect("editor state");
        let mut changed = RichTextEditor::from_plain_text("editor", "different");
        mount(&mut changed);
        Widget::restore_state(&mut changed, state);
        assert_eq!(changed.plain_text(), "different");
        assert!(!changed.preedit.is_active());
        assert!(!changed.dragging);
        assert!(!changed.capture_owned);

        let code_blocks = vec![Block::Code {
            lang: "rust".to_string(),
            lines: vec!["fn main() {}".to_string()],
        }];
        let code_state = RichTextEditorState {
            blocks: code_blocks.clone(),
            anchor: RichTextPosition::new(1, 0),
            focus: RichTextPosition::new(1, 0),
            pending_style: None,
            preedit: preedit.clone(),
            dragging: false,
            capture_owned: false,
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            undo_bytes: 0,
            redo_bytes: 0,
        };
        let mut code_only = RichTextEditor::from_blocks("editor", code_blocks);
        mount(&mut code_only);
        Widget::restore_state(&mut code_only, Box::new(code_state));
        assert!(
            !code_only.preedit.is_active(),
            "a snapshot cannot anchor preedit on a code-only document"
        );

        assert!(restored.undo());
        assert_eq!(restored.plain_text(), "ab");
        assert_eq!(restored.cursor(), position(0, 1));
        assert!(!restored.preedit.is_active());
    }

    #[test]
    fn ime_text_store_snapshot_is_revisioned_bounded_and_fail_closed() {
        let blocks = vec![
            Block::Paragraph(vec![Span::new("ab")]),
            Block::Code {
                lang: "rust".to_string(),
                lines: vec!["fn".to_string()],
            },
            Block::Paragraph(vec![Span::new("e\u{0301}x")]),
        ];
        let mut editor = RichTextEditor::from_blocks("editor", blocks);
        assert_eq!(editor.plain_text(), "ab\nfn\ne\u{0301}x");
        assert_eq!(editor.plain_text().len(), 10);
        assert_eq!(editor.cursor(), position(2, 4));

        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING.with_caret_rect(true);
        let revision = editor.text_store_revision();
        let initial = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("the active paragraph group must expose surrounding text");
        assert_eq!(initial.revision(), revision);
        assert_eq!(initial.text(), "e\u{0301}x");
        assert_eq!(initial.window_start(), 6);
        assert_eq!(initial.window_end(), 10);
        assert_eq!(initial.document_len(), 10);
        assert_eq!(initial.selection(), DocumentSelection::new(10, 10));
        assert!(initial.is_editable());
        assert!(!initial.is_full_document());

        assert!(
            editor.text_store_snapshot(0..10, capabilities).is_none(),
            "a window spanning the readonly code block must fail closed"
        );
        assert!(
            editor.text_store_snapshot(0..2, capabilities).is_none(),
            "a window outside the cursor's editable group must fail closed"
        );
        assert!(editor.text_store_snapshot(6..10, capabilities).is_some());
        assert!(
            editor.text_store_snapshot(7..10, capabilities).is_none(),
            "a boundary inside the combining cluster must fail closed"
        );

        assert!(editor.set_cursor(position(0, 2)));
        let after_cursor = editor.text_store_revision();
        assert!(after_cursor > revision);
        let first_paragraph = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("moving into the first paragraph selects its own group");
        assert_eq!(first_paragraph.text(), "ab");
        assert_eq!(first_paragraph.window_start(), 0);
        assert_eq!(first_paragraph.window_end(), 2);
        assert_eq!(first_paragraph.selection(), DocumentSelection::new(2, 2));

        focus(&mut editor);
        let mut compose_ctx = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut compose_ctx, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert_eq!(
            editor.text_store_revision(),
            after_cursor,
            "preedit lifecycle must not advance the committed revision"
        );
        assert!(
            Widget::ime_text_store_snapshot(&editor, capabilities).is_none(),
            "active composition must fail closed for surrounding-text queries"
        );
        assert_eq!(
            editor.event(&mut compose_ctx, &UiEvent::Compose(String::new())),
            EventResult::Redraw
        );
        assert_eq!(editor.text_store_revision(), after_cursor);
        assert!(Widget::ime_text_store_snapshot(&editor, capabilities).is_some());

        let mut selection_ctx = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(
                &mut selection_ctx,
                &UiEvent::SetTextSelection {
                    anchor: 0,
                    focus: 1,
                }
            ),
            EventResult::Redraw
        );
        assert!(
            editor.text_store_revision() > after_cursor,
            "selection changes must advance the committed revision"
        );
        let selected = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("a bounded selection inside the paragraph group is valid");
        assert_eq!(selected.selection(), DocumentSelection::new(0, 1));

        let long = format!("{}x{}", "a".repeat(600), "b".repeat(600));
        editor.set_plain_text(long);
        assert!(editor.set_cursor(position(0, 600)));
        let bounded = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("long editable groups expose a bounded window around the caret");
        assert!(!bounded.is_full_document());
        assert!(bounded.text().len() <= crate::text_input::IME_SURROUNDING_MAX_BYTES);
        assert!(bounded.window_start() <= 600 && bounded.window_end() >= 600);
        assert_eq!(bounded.selection(), DocumentSelection::new(600, 600));

        let disabled = RichTextEditor::from_plain_text("disabled", "x").disabled(true);
        assert!(disabled.text_store_snapshot(0..1, capabilities).is_none());
        assert!(Widget::ime_text_store_snapshot(&disabled, capabilities).is_none());

        let code_only = RichTextEditor::from_blocks(
            "code-only",
            vec![Block::Code {
                lang: "rust".to_string(),
                lines: vec!["fn main() {}".to_string()],
            }],
        );
        assert!(Widget::ime_text_store_snapshot(&code_only, capabilities).is_none());
    }

    #[test]
    fn ime_delete_surrounding_text_is_revisioned_and_undoable() {
        let mut editor = RichTextEditor::from_plain_text("editor", "a中x");
        mount(&mut editor);
        focus(&mut editor);
        assert_eq!(editor.cursor(), position(0, 5));

        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = editor.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("focused editor exposes a writable surrounding snapshot");
        let request = TextStoreDeleteRequest::from_wayland(&snapshot, 31, 1, 0)
            .expect("delete the trailing ASCII scalar");

        let mut ctx = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "a中");
        assert!(editor.text_store_revision() > revision);
        let after_delete = editor.text_store_revision();

        assert_eq!(
            editor.event(&mut ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored,
            "stale revision requests must fail closed"
        );
        assert_eq!(editor.plain_text(), "a中");
        assert_eq!(editor.text_store_revision(), after_delete);

        assert_eq!(
            editor.event(
                &mut ctx,
                &UiEvent::Key {
                    key: Key::Char('z'),
                    modifiers: CTRL,
                }
            ),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "a中x");
        assert_eq!(editor.cursor(), position(0, 5));
        let after_undo = editor.text_store_revision();
        assert!(after_undo > after_delete);

        assert!(editor.set_cursor(position(0, 4)));
        let preedit_snapshot = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("snapshot before composition");
        let delete_cluster = TextStoreDeleteRequest::from_wayland(&preedit_snapshot, 32, 3, 0)
            .expect("delete the complete CJK cluster before the caret");
        let before_compose = editor.text_store_revision();
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert_eq!(editor.text_store_revision(), before_compose);
        assert!(Widget::ime_text_store_snapshot(&editor, capabilities).is_none());
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::DeleteSurroundingText(delete_cluster)),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "ax");
        assert!(!editor.preedit.is_active());
        assert!(editor.text_store_revision() > before_compose);
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::DeleteSurroundingText(delete_cluster)),
            EventResult::Ignored
        );

        assert_eq!(
            editor.event(&mut ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let before_unfocused = (editor.plain_text(), editor.text_store_revision());
        let snapshot_after = editor
            .text_store_snapshot(0..2, capabilities)
            .expect("explicit snapshots remain readable while unfocused");
        let unfocused_request = TextStoreDeleteRequest::from_wayland(&snapshot_after, 33, 1, 0)
            .expect("request to delete the leading ASCII scalar");
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::DeleteSurroundingText(unfocused_request)),
            EventResult::Ignored,
            "unfocused controls must reject direct IME write-back"
        );
        assert_eq!(
            (editor.plain_text(), editor.text_store_revision()),
            before_unfocused
        );

        let mut multi = RichTextEditor::from_plain_text("multi", "ab\ncd");
        mount(&mut multi);
        focus(&mut multi);
        assert!(multi.set_cursor(position(1, 0)));
        let snapshot = Widget::ime_text_store_snapshot(&multi, capabilities)
            .expect("cross-paragraph group snapshot");
        assert_eq!(snapshot.selection(), DocumentSelection::new(3, 3));
        let cross_paragraph = TextStoreDeleteRequest::from_wayland(&snapshot, 34, 2, 0)
            .expect("delete 'b\\n' before the second paragraph start");
        let mut multi_ctx = EventCtx::new(Some("multi".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            multi.event(
                &mut multi_ctx,
                &UiEvent::DeleteSurroundingText(cross_paragraph)
            ),
            EventResult::Relayout
        );
        assert_eq!(multi.plain_text(), "acd");
        assert_eq!(multi.blocks().len(), 1);
        assert_eq!(multi.cursor(), position(0, 1));
        assert!(multi.undo());
        assert_eq!(multi.plain_text(), "ab\ncd");
        assert_eq!(multi.blocks().len(), 2);
    }

    #[test]
    fn ime_replace_text_range_spans_paragraphs_and_rejects_code_or_stale() {
        let mut editor = RichTextEditor::from_plain_text("editor", "ab\ncd");
        mount(&mut editor);
        focus(&mut editor);
        assert!(editor.set_cursor(position(0, 2)));

        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = editor.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("snapshot before cross-paragraph replacement");
        let request = TextStoreReplaceRequest::from_snapshot(&snapshot, 41, 1..4, "Z")
            .expect("replace 'b\\nc' across the paragraph separator");

        let mut ctx = EventCtx::new(Some("editor".to_string()), Size::new(320.0, 160.0));
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "aZd");
        assert_eq!(editor.blocks().len(), 1);
        assert_eq!(editor.cursor(), position(0, 2));
        assert!(editor.text_store_revision() > revision);

        assert_eq!(
            editor.event(&mut ctx, &UiEvent::ReplaceTextRange(request)),
            EventResult::Ignored,
            "stale replacement requests must fail closed"
        );
        assert_eq!(editor.plain_text(), "aZd");
        assert!(editor.undo());
        assert_eq!(editor.plain_text(), "ab\ncd");
        assert_eq!(editor.selection(), None);
        assert_eq!(editor.cursor(), position(0, 2));

        let preedit_snapshot = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("snapshot before composition");
        let during_compose =
            TextStoreReplaceRequest::from_snapshot(&preedit_snapshot, 42, 1..3, "B")
                .expect("replace 'b\\n' while composition is active");
        let before_compose = editor.text_store_revision();
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::Compose("ni".to_string())),
            EventResult::Redraw
        );
        assert_eq!(editor.text_store_revision(), before_compose);
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::ReplaceTextRange(during_compose)),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "aBcd");
        assert!(!editor.preedit.is_active());
        assert!(editor.text_store_revision() > before_compose);

        let split_snapshot = Widget::ime_text_store_snapshot(&editor, capabilities)
            .expect("snapshot before splitting the paragraph");
        let split_request = TextStoreReplaceRequest::from_snapshot(&split_snapshot, 43, 1..2, "\n")
            .expect("replace B with a paragraph separator");
        assert_eq!(
            editor.event(&mut ctx, &UiEvent::ReplaceTextRange(split_request)),
            EventResult::Relayout
        );
        assert_eq!(editor.plain_text(), "a\ncd");
        assert_eq!(editor.blocks().len(), 2);

        let code_blocks = vec![
            Block::Paragraph(vec![Span::new("ab")]),
            Block::Code {
                lang: "rust".to_string(),
                lines: vec!["fn".to_string()],
            },
            Block::Paragraph(vec![Span::new("cd")]),
        ];
        let mut code = RichTextEditor::from_blocks("code", code_blocks);
        mount(&mut code);
        focus(&mut code);
        let plain = code.plain_text();
        assert_eq!(plain, "ab\nfn\ncd");
        let forged = TextStoreSnapshot::capture(
            code.text_store_revision(),
            &plain,
            0..plain.len(),
            DocumentSelection::new(8, 8),
            true,
            false,
            capabilities,
        )
        .expect("full-document snapshot to exercise rich-text fail-closed checks");
        let before_code = (
            code.plain_text(),
            code.text_store_revision(),
            code.blocks().len(),
        );

        let into_code = TextStoreReplaceRequest::from_snapshot(&forged, 44, 2..5, "Z")
            .expect("syntactically valid request ending in the code block");
        assert_eq!(
            code.event(&mut ctx, &UiEvent::ReplaceTextRange(into_code)),
            EventResult::Ignored
        );
        let inside_code = TextStoreReplaceRequest::from_snapshot(&forged, 45, 3..5, "Z")
            .expect("syntactically valid request inside the code block");
        assert_eq!(
            code.event(&mut ctx, &UiEvent::ReplaceTextRange(inside_code)),
            EventResult::Ignored
        );
        let insert_at_code = TextStoreReplaceRequest::from_snapshot(&forged, 46, 3..3, "Z")
            .expect("syntactically valid insertion at the code block start");
        assert_eq!(
            code.event(&mut ctx, &UiEvent::ReplaceTextRange(insert_at_code)),
            EventResult::Ignored
        );
        let crossing_groups = TextStoreReplaceRequest::from_snapshot(&forged, 47, 1..7, "Z")
            .expect("syntactically valid request crossing the readonly barrier");
        assert_eq!(
            code.event(&mut ctx, &UiEvent::ReplaceTextRange(crossing_groups)),
            EventResult::Ignored
        );
        assert_eq!(
            (
                code.plain_text(),
                code.text_store_revision(),
                code.blocks().len()
            ),
            before_code
        );

        let allowed = TextStoreReplaceRequest::from_snapshot(&forged, 48, 0..2, "X")
            .expect("editable paragraph range remains valid");
        assert_eq!(
            code.event(&mut ctx, &UiEvent::ReplaceTextRange(allowed)),
            EventResult::Relayout
        );
        assert_eq!(code.plain_text(), "X\nfn\ncd");
        assert_eq!(code.blocks().len(), 3);
    }
}
