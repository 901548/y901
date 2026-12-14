//! 多行文本编辑框（`TextArea`）。
//!
//! 与 [`TextInput`](crate::TextInput) 的分工：那个是**单行**输入（宽度锁死、水平滚动），
//! 这个是**多行**编辑（软换行、垂直滚动、跨行选区、回车换行）。
//!
//! 复用关系是刻意的：
//!
//! - 文本与光标/选区的**唯一真相**仍在 [`TextBuffer`]（`y901_ui::text`），
//!   本文件只负责"字节偏移 ↔ 屏幕坐标"的映射；
//! - 剪贴板抽象、光标闪烁周期、DPI 内边距缩放、主题取色全部沿用 `TextInput` 的口径
//!   （重复实现会让两个控件的键盘行为慢慢分叉）。
//!
//! ## 为什么排版表放在控件里
//!
//! 事件阶段拿不到 `TextMetrics`（框架约束：事件不携带字体度量），
//! 所以软换行的结果（每行字节范围）在 `measure`/`arrange` 时算好缓存，
//! 点击命中和上下移动直接查表。渲染时再按同一份表逐行画，
//! **保证"画在哪"与"点在哪"用的是同一套坐标**。

use std::time::Duration;

use web_time::Instant;

use y901_ui::text::TextBuffer;
use y901_ui::{
    shape_line_runs, shape_line_runs_with_visual_stops, BidiParagraph, Color, Command, Constraints,
    Dimension, Edges, EventCtx, EventResult, FlexItem, Json, Key, Modifiers, Pos, Rect, RenderCtx,
    Role, Semantics, ShapedLineLayout, Size, State, TextCaret, TextDirection, TextMetrics, TextRun,
    TextStyle, UiEvent, VisualCaretStop, Widget, DEFAULT_DOUBLE_CLICK_WINDOW,
};

use crate::text_input::{
    preedit_after_x, preedit_origin_x, selection_spans_with_metrics, shape_visual_text,
    visual_line_approx, Clipboard, NullClipboard, VisualLineShape,
};

/// 光标闪烁周期（与 `TextInput` 一致）。
const BLINK: Duration = Duration::from_millis(530);
/// 光标线宽。
const CARET_W: f32 = 1.5;
/// 没有父级高度约束时的默认可视行数。
const DEFAULT_ROWS: usize = 4;
/// 行号槽至少预留的位数（避免 1~9 行时数字贴边或槽宽来回跳）。
const GUTTER_MIN_DIGITS: usize = 2;
/// 行号与分隔线之间的逻辑像素间距。
const GUTTER_RIGHT_PAD: f32 = 8.0;

/// 文本变化 / 提交回调的统一签名。
type TextCallback = Box<dyn FnMut(&str)>;

/// 软换行后的一条**可视行**：缓冲区里的字节区间（不含行尾的 `\n`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VisLine {
    start: usize,
    end: usize,
    /// 这条可视行对应的**逻辑行号**（从 1 开始）；软换行产生的续行是 `None`。
    ///
    /// 行号槽只在逻辑行首显示数字，避免一行折成三段时画出 "1 1 1"。
    number: Option<usize>,
}

/// 一条可视行的 shaped 排版结果。
#[derive(Clone, Debug, Default)]
struct LineShape {
    /// shaped 后的整行宽度（物理像素）。
    width: f32,
    /// 相对该可视行起点的光标停靠点。
    carets: Vec<TextCaret>,
    /// 未按逻辑偏移去重的全部视觉停靠点；bidi 左右导航使用。
    visual_carets: Vec<VisualCaretStop>,
    /// 塑造与绘制共用的基础方向。
    direction: TextDirection,
    /// 段落级 Bidi 解析后、相对本可视行起点的视觉 run。
    runs: Vec<TextRun>,
}

impl LineShape {
    fn from_metrics(shape: y901_ui::ShapedLineMetrics) -> Self {
        let mut visual_carets = shape
            .carets
            .iter()
            .copied()
            .map(|caret| VisualCaretStop {
                caret,
                run_index: 0,
            })
            .collect();
        sort_visual_carets(&mut visual_carets);
        Self {
            width: shape.width,
            visual_carets,
            carets: shape.carets,
            direction: TextDirection::Auto,
            runs: Vec::new(),
        }
    }

    fn from_full(shape: ShapedLineLayout, direction: TextDirection, runs: Vec<TextRun>) -> Self {
        let mut visual_carets = shape
            .carets
            .iter()
            .copied()
            .map(|caret| VisualCaretStop {
                caret,
                run_index: 0,
            })
            .collect();
        sort_visual_carets(&mut visual_carets);
        Self {
            width: shape.width,
            visual_carets,
            carets: shape.carets,
            direction,
            runs,
        }
    }

    fn from_visual(shape: VisualLineShape) -> Self {
        let mut visual_carets = shape.visual_carets;
        sort_visual_carets(&mut visual_carets);
        Self {
            width: shape.width,
            carets: shape.carets,
            visual_carets,
            direction: shape.direction,
            runs: shape.runs,
        }
    }

    /// 行内逻辑偏移 → X；落在 cluster 内时取前一个停靠点。
    fn caret_x(&self, offset: usize) -> f32 {
        if self.carets.is_empty() {
            return 0.0;
        }
        match self
            .carets
            .binary_search_by_key(&offset, |caret| caret.offset)
        {
            Ok(index) => self.carets[index].x,
            Err(0) => self.carets[0].x,
            Err(index) => self.carets[index - 1].x,
        }
    }

    /// 行内 X → 最近的逻辑偏移；bidi 的 X 不单调，必须线性扫描。
    ///
    /// 命中测试必须消费**全部视觉停靠点**：run 边界上的同一逻辑字节可能
    /// 有两个 X，只看按逻辑偏移去重后的表会漏掉视觉 run 的另一侧。
    fn caret_offset(&self, x: f32) -> usize {
        let Some(first) = visual_caret_stops(self).first() else {
            return 0;
        };
        let mut best_dist = (x - first.caret.x).abs();
        for stop in visual_caret_stops(self).iter().skip(1) {
            best_dist = best_dist.min((x - stop.caret.x).abs());
        }
        let target_x = visual_caret_stops(self)
            .iter()
            .find(|stop| ((x - stop.caret.x).abs() - best_dist).abs() <= 0.01)
            .map_or(first.caret.x, |stop| stop.caret.x);
        let mut best: Option<VisualCaretStop> = None;
        for stop in visual_caret_stops(self)
            .iter()
            .filter(|stop| ((x - stop.caret.x).abs() - best_dist).abs() <= 0.01)
        {
            let replace = match best {
                None => true,
                Some(best) if x > target_x + 0.01 => {
                    stop.run_index > best.run_index
                        || (stop.run_index == best.run_index
                            && stop.caret.offset < best.caret.offset)
                }
                Some(best) if x < target_x - 0.01 => {
                    stop.run_index < best.run_index
                        || (stop.run_index == best.run_index
                            && stop.caret.offset < best.caret.offset)
                }
                Some(best) => stop.caret.offset < best.caret.offset,
            };
            if replace {
                best = Some(*stop);
            }
        }
        best.map_or(0, |stop| stop.caret.offset)
    }
}

/// 当前行是否出现“视觉 X 与逻辑字节顺序不一致”。
///
/// 纯 LTR shaped 行仍走 `TextBuffer` 的字素簇移动；RTL / 混合 bidi 才按
/// shaped caret 的 X 做视觉相邻导航。
fn has_visual_caret_order(shape: &LineShape) -> bool {
    shape.direction == TextDirection::Rtl
        || shape
            .runs
            .iter()
            .any(|run| run.direction == TextDirection::Rtl)
        || shape
            .carets
            .windows(2)
            .any(|pair| pair[1].x + 0.01 < pair[0].x)
}

fn visual_caret_stops(shape: &LineShape) -> &[VisualCaretStop] {
    &shape.visual_carets
}

fn sort_visual_carets(carets: &mut Vec<VisualCaretStop>) {
    carets.sort_by(|a, b| {
        a.caret
            .x
            .total_cmp(&b.caret.x)
            .then_with(|| a.run_index.cmp(&b.run_index))
            .then_with(|| a.caret.offset.cmp(&b.caret.offset))
    });
    carets.dedup_by(|a, b| {
        a.caret.offset == b.caret.offset
            && a.run_index == b.run_index
            && (a.caret.x - b.caret.x).abs() <= 0.01
    });
}

/// 行内某个逻辑偏移对应的视觉停靠点。
fn visual_stop_for_offset(
    shape: &LineShape,
    offset: usize,
    hint_x: Option<f32>,
    left: bool,
) -> Option<VisualCaretStop> {
    let mut candidates = visual_caret_stops(shape)
        .iter()
        .copied()
        .filter(|stop| stop.caret.offset == offset);
    let first = candidates.next()?;
    if hint_x.is_some_and(|x| (first.caret.x - x).abs() <= 0.01) {
        return Some(first);
    }
    let mut best = first;
    for stop in candidates {
        if hint_x.is_some_and(|x| (stop.caret.x - x).abs() <= 0.01) {
            return Some(stop);
        }
        let better = if left {
            stop.caret.x > best.caret.x + 0.01
        } else {
            stop.caret.x < best.caret.x - 0.01
        };
        if better {
            best = stop;
        }
    }
    Some(best)
}

/// 行内某个视觉停靠点的左/右相邻停靠点。
fn visual_neighbor_caret(shape: &LineShape, current: TextCaret, left: bool) -> Option<TextCaret> {
    let stops = visual_caret_stops(shape);
    let index = stops.iter().position(|stop| {
        stop.caret.offset == current.offset && (stop.caret.x - current.x).abs() <= 0.01
    })?;
    let neighbor = if left {
        stops[..index].iter().rev().find(|stop| {
            stop.caret.offset != current.offset || (stop.caret.x - current.x).abs() > 0.01
        })
    } else {
        stops[index + 1..].iter().find(|stop| {
            stop.caret.offset != current.offset || (stop.caret.x - current.x).abs() > 0.01
        })
    }?;
    Some(neighbor.caret)
}

/// 从一条完整 shaped 行推导前缀宽度。
///
/// TextArea 的软换行只需要“逻辑行前缀有多宽”。旧实现为每个候选前缀都调用一次
/// `shaped_line`，长行会反复 shaping 同一个后缀。对单方向文本（LTR/RTL），
/// 完整行的光标表已经包含每个 cluster 边界的位置，可以直接做 O(log n) 查表；
/// 混合 bidi 的方向变化会让绝对 X 不再等于推进宽度，此时返回 `None`，调用方
/// 保留原来的精确 shaping 回退路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrefixDirection {
    Ltr,
    Rtl,
}

struct ShapedPrefixMeasure<'a> {
    carets: &'a [TextCaret],
    direction: Option<PrefixDirection>,
}

impl<'a> ShapedPrefixMeasure<'a> {
    fn new(shape: &'a y901_ui::ShapedLineMetrics) -> Self {
        let mut ltr = true;
        let mut rtl = true;
        for pair in shape.carets.windows(2) {
            if pair[1].x + 0.01 < pair[0].x {
                ltr = false;
            }
            if pair[1].x > pair[0].x + 0.01 {
                rtl = false;
            }
        }
        let direction = if ltr {
            Some(PrefixDirection::Ltr)
        } else if rtl {
            Some(PrefixDirection::Rtl)
        } else {
            None
        };
        Self {
            carets: &shape.carets,
            direction,
        }
    }

    fn caret_x(&self, offset: usize) -> Option<f32> {
        self.carets
            .binary_search_by_key(&offset, |caret| caret.offset)
            .ok()
            .map(|index| self.carets[index].x)
    }

    /// 返回逻辑行 `[start, end)` 的推进宽度。
    ///
    /// 两个端点都必须是 shaped 光标表里的 cluster 边界。不能把候选切片的
    /// 相对长度当作整行前缀：第二个可视行从逻辑行中间开始时，`candidate.len()`
    /// 会错误地回到逻辑行开头查表，导致比例字体下后续行塞入过多字形。
    fn prefix_width(&self, start: usize, end: usize) -> Option<f32> {
        if start > end {
            return None;
        }
        let start_x = self.caret_x(start)?;
        let end_x = self.caret_x(end)?;
        match self.direction? {
            PrefixDirection::Ltr => Some((end_x - start_x).max(0.0)),
            PrefixDirection::Rtl => Some((start_x - end_x).max(0.0)),
        }
    }
}

/// 多行文本编辑框。
///
/// 用法：
///
/// ```no_run
/// # use y901_widgets::TextArea;
/// let area = TextArea::new("editor").with_text("第一行\n第二行");
/// ```
pub struct TextArea {
    /// **无障碍名称**（读屏器念的名字；空 = 未提供）。
    ///
    /// 与 `value` 分开：`value` 是**内容**（整段文本），名字是"这个框是干什么的"。
    /// 旧实现拿内容当名字 —— 读屏器只会把整段文本念一遍，用户仍不知道字段用途。
    a11y_label: String,
    id: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    buffer: TextBuffer,
    style: TextStyle,
    selection_color: Color,
    caret_color: Color,
    padding: Edges,
    /// 最近一次布局用到的 DPI 缩放（事件/渲染阶段拿不到 metrics）。
    ui_scale: f32,
    item: FlexItem,
    rect: Rect,
    /// 软换行结果：每次 `relayout` 重建。
    lines: Vec<VisLine>,
    /// 与 `lines` 一一对应的 shaped 结果；`None` 走逐字符 cell 契约。
    line_shapes: Vec<Option<LineShape>>,
    /// 当前光标最近一次落到的视觉停靠点（全局字节 + X），用于 bidi 边界亲和性。
    visual_caret_hint: Option<(usize, f32)>,
    /// 行高（物理像素），`relayout` 时从 metrics 取。
    line_h: f32,
    /// 半角字符宽度（物理像素），`relayout` 时实测。
    ///
    /// 为什么不在事件里临时算：事件阶段拿不到 `TextMetrics`。旧实现用
    /// `line_h * 0.5` 近似，在**奇数逻辑字号**下与真实格宽不等
    /// （13px 时近似 6.5、真实 `round(6.5)=7`），14 个字符就偏差一个整格 ——
    /// 光标与点击会落到相邻字符上。这里直接存度量结果。
    cell_w: f32,
    /// 全角字符宽度（物理像素），同上。
    wide_w: f32,
    /// 密码模式下掩码字符 `*` 的宽度（物理像素），`relayout` 时实测。
    ///
    /// 光标、点击命中与软换行必须都按**实际画出来的字符**算宽度。
    /// 如果仍用明文（尤其 CJK / emoji）的宽度，星号会换行、点击却按汉字宽度落点。
    mask_w: f32,
    /// 可视区尺寸（已扣掉内边距）。
    inner_w: f32,
    inner_h: f32,
    /// 垂直滚动偏移（物理像素）。
    scroll_y: f32,
    /// 水平滚动偏移（物理像素）；只在 `wrap == false` 时非零。
    scroll_x: f32,
    /// 是否启用软换行。关闭后超宽逻辑行横向滚动。
    wrap: bool,
    /// 当前最长逻辑行的宽度（物理像素），用于钳制水平滚动。
    max_line_w: f32,
    focused: bool,
    disabled: bool,
    caret_visible: bool,
    last_blink: Instant,
    preedit: String,
    clipboard: Box<dyn Clipboard>,
    version: u64,
    dragging: bool,
    /// 行号槽拖拽锚点：`(逻辑行首, 含行尾换行符的逻辑行尾)`。
    ///
    /// 与正文拖拽分开存：一旦从行号槽开始拖拽，指针即使进入正文区域
    /// 也仍按完整逻辑行扩选，不会退化成逐字符选区。
    gutter_anchor: Option<(usize, usize)>,
    /// 上下移动时保持的**目标 x**（像素）：连续按 ↑↓ 不应左右漂移。
    goal_x: Option<f32>,
    /// 上一次左键按下的时间与位置：用于识别**双击**（选词）。
    last_click: Option<(Instant, Pos)>,
    /// 双击选词的最大间隔；未显式设置时跟随 `EventCtx` 中的平台值。
    double_click_window: Duration,
    /// `true` = 应用显式设置过间隔，平台注入值不得覆盖。
    double_click_window_explicit: bool,
    placeholder: Option<String>,
    /// 期望可视行数（只影响 `measure` 的默认高度）。
    rows: usize,
    /// 文本/宽度变了、需要重新软换行（`render` 首步消费）。
    ///
    /// 为什么不在每次编辑里直接重排：编辑阶段没有 `TextMetrics`（框架约束），
    /// 而 `render` 的 `RenderCtx` 同时实现了 `TextMetrics`，是唯一能拿到度量的时机。
    needs_relayout: bool,
    /// 上次 `render` 用到的可视宽度（宽度变化也要重排）。
    inner_w_last: f32,
    /// 事件阶段用缓存格宽重排过，下一次 `render` 必须用真实 `TextMetrics` 再校准。
    cached_relayout: bool,
    /// **Tab 是否用于缩进**（默认 `false`：Tab 归框架做焦点遍历）。
    ///
    /// 见 [`TextArea::tab_indents`]：这是**显式选择**，不是默认行为 ——
    /// 组件吃掉 Tab 之后键盘用户需要 `Ctrl+Tab` 才能离开，属于"要自己负责"的能力。
    tab_indents: bool,
    /// 制表位宽度（逻辑像素对应的**空格数**）。
    ///
    /// 为什么插空格而不是插 `\t`：`TextBuffer` 的宽度是逐字符量的，
    /// `\t` 没有"跨到下一个制表位"的概念 —— 插进去会画出错误的对齐。
    tab_width: usize,
    /// 密码模式：渲染、IME 预编辑与语义全部打码，`text()` 仍返回原文。
    password: bool,
    /// **行号槽**（默认关闭）。开启后为逻辑行号预留左侧宽度，续行不重复编号。
    line_numbers: bool,
    /// 行号槽当前占用的物理像素宽度；`line_numbers == false` 时为 0。
    gutter_w: f32,
    /// **回车自动继承当前行前导空白**（默认关闭）。
    ///
    /// 只复制空格与制表符，不做括号配对/语言感知缩进 —— 后者需要语法信息，
    /// 不属于通用 GUI 框架的默认能力。
    auto_indent: bool,
    /// 文本变化回调：用户编辑、粘贴、撤销、IME 提交与 RPC 写入都会触发。
    ///
    /// 程序侧 [`TextArea::set_text`] / [`TextArea::clear`] 不触发，避免应用回写
    /// 自己的状态时收到伪事件。
    on_change: Option<TextCallback>,
    /// 文本变化命令：参数为 `{"text", "len", "cursor", "anchor"}`。
    change_command: Option<Command>,
    /// 提交回调：多行编辑器按 `Ctrl+Enter` 时触发（普通 Enter 仍是换行）。
    on_submit: Option<TextCallback>,
    /// 提交命令：参数同变化命令；`Ctrl+Enter` 时发出。
    submit_command: Option<Command>,
    /// 真实文本编辑计数；光标移动、滚动、换行开关与密码模式不会递增。
    text_epoch: u64,
}

impl TextArea {
    /// 建一个空的编辑框。
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            a11y_label: String::new(),
            id,
            key,
            buffer: TextBuffer::new(),
            style: TextStyle::fg(Color::WHITE).with_bg(Color::rgba(0.10, 0.11, 0.14, 1.0)),
            selection_color: Color::rgba(0.24, 0.45, 0.75, 0.55),
            caret_color: Color::rgba(0.85, 0.90, 1.0, 1.0),
            padding: Edges::symmetric(8.0, 4.0),
            ui_scale: 1.0,
            item: FlexItem::default(),
            rect: Rect::ZERO,
            lines: vec![VisLine {
                start: 0,
                end: 0,
                number: Some(1),
            }],
            line_shapes: vec![None],
            visual_caret_hint: None,
            line_h: 16.0,
            cell_w: 8.0,
            wide_w: 16.0,
            mask_w: 8.0,
            inner_w: 0.0,
            inner_h: 0.0,
            scroll_y: 0.0,
            scroll_x: 0.0,
            wrap: true,
            max_line_w: 0.0,
            focused: false,
            disabled: false,
            caret_visible: true,
            last_blink: Instant::now(),
            preedit: String::new(),
            clipboard: Box::new(NullClipboard),
            version: 0,
            dragging: false,
            gutter_anchor: None,
            goal_x: None,
            last_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            placeholder: None,
            rows: DEFAULT_ROWS,
            needs_relayout: true,
            inner_w_last: 0.0,
            cached_relayout: false,
            tab_indents: false,
            tab_width: 4,
            password: false,
            line_numbers: false,
            gutter_w: 0.0,
            auto_indent: false,
            on_change: None,
            change_command: None,
            on_submit: None,
            submit_command: None,
            text_epoch: 0,
        }
    }

    /// **让 Tab 在本控件内插入缩进**（而不是切换焦点）。
    ///
    /// 默认关闭：`Tab` 由框架做焦点遍历，这是键盘用户在大面积界面里移动的主要手段。
    /// 开启后 `Tab` 插入 `width` 个空格（对齐到**下一个制表位**），`Shift+Tab` 反缩进
    /// （删掉光标前最多 `width` 个空格）。
    ///
    /// # 键盘陷阱与出路
    ///
    /// 组件吃掉 Tab 之后，键盘用户必须有离开的方式 —— 框架保证
    /// **`Ctrl+Tab` 永远走焦点遍历**（不询问 `wants_tab()`），这是本能力的前提条件。
    /// 开启前请确认你的用户知道这一点（或者同时在界面上提供别的离开方式）。
    ///
    /// # 为什么插空格而不是 `\t`
    ///
    /// `TextBuffer` 的宽度是**逐字符**量的（`char_width`），`\t` 没有"跨到下一个制表位"
    /// 的语义，插进去会得到错误的水平对齐。插空格则天然正确，且复制到编辑器里行为一致。
    pub fn tab_indents(mut self, on: bool) -> Self {
        self.tab_indents = on;
        self
    }

    /// 设置制表位宽度（空格数，`0` 视为 `1`）。默认 4。
    pub fn tab_width(mut self, width: usize) -> Self {
        self.tab_width = width.max(1);
        self
    }

    /// **显示行号槽**（默认关闭）。
    ///
    /// 行号按**逻辑行**编号；软换行产生的续行不重复编号。行号槽占用控件内部左侧宽度，
    /// 正文、光标、选区、IME 候选点与命中测试都会自动扣掉这段宽度，不会出现
    /// "文字画在行号上、点击却按另一套坐标落点"。
    ///
    /// 单击行号槽会选中该**完整逻辑行**，拖拽则跨行扩选。选区包含行尾换行符，
    /// 便于直接复制整行；文档最后一行没有实际换行符时只选到文本末尾。
    pub fn line_numbers(mut self, on: bool) -> Self {
        self.line_numbers = on;
        self.needs_relayout = true;
        self
    }

    /// 运行时开关行号槽。调用方仍需 `invalidate(id)`，控件不能替宿主决定脏区。
    pub fn set_line_numbers(&mut self, on: bool) {
        if self.line_numbers == on {
            return;
        }
        self.line_numbers = on;
        self.touch();
    }

    /// 当前行号槽宽度（物理像素，0 = 未开启）。诊断/测试用。
    pub fn line_number_gutter_width(&self) -> f32 {
        self.gutter_w
    }

    /// **回车自动继承当前逻辑行的前导空格/制表符**（默认关闭）。
    ///
    /// 这是编辑器最基本的缩进体验：在已缩进的行末按 Enter，新行从同一缩进开始。
    /// 不做语言相关的自动加深/闭合括号对齐；需要时请由应用自己处理文本。
    pub fn auto_indent(mut self, on: bool) -> Self {
        self.auto_indent = on;
        self
    }

    /// 运行时开关自动缩进（只影响后续回车，不改已有文本）。
    pub fn set_auto_indent(&mut self, on: bool) {
        self.auto_indent = on;
    }

    /// 文本变化回调：`(最新全文，含换行符)`。
    ///
    /// 键入、粘贴、剪切、退格/删除、撤销/重做、IME 提交、Tab 缩进、自动缩进
    /// 以及 RPC/无障碍的 `set_text` / `insert_text` 都会触发。光标移动、选区变化、
    /// 滚动和换行/行号/密码模式切换不会触发。
    ///
    /// 程序侧 [`TextArea::set_text`] / [`TextArea::clear`] 不触发。
    /// 密码模式下回调拿到原文；渲染与语义树才按 `*` 打码。
    pub fn on_change(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 文本变化命令：每次真实编辑发出一条，参数为
    /// `{"text": String, "len": usize, "cursor": usize, "anchor": usize}`。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 提交回调：多行编辑器按 `Ctrl+Enter` 时触发，参数为当前全文。
    ///
    /// 普通 `Enter` 始终插入换行，不会被提交劫持；自动重复的 `Ctrl+Enter`
    /// 按一次性动作处理，不会连续提交。
    pub fn on_submit(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_submit = Some(Box::new(f));
        self
    }

    /// 提交命令：多行编辑器按 `Ctrl+Enter` 时发出，参数同 [`TextArea::change_command`]。
    pub fn submit_command(mut self, cmd: Command) -> Self {
        self.submit_command = Some(cmd);
        self
    }

    /// **软换行开关**（默认开启）。
    ///
    /// 关闭后每条逻辑行保持一行，超出可视宽度时用水平滚动查看；`Shift+滚轮`
    /// 也可横向滚动。行号槽、光标、选区、IME 候选点与点击命中共用同一横向偏移。
    pub fn wrap(mut self, on: bool) -> Self {
        self.wrap = on;
        self.scroll_x = 0.0;
        self.needs_relayout = true;
        self
    }

    /// 运行时切换软换行。调用方仍需 `invalidate(id)`。
    pub fn set_wrap(&mut self, on: bool) {
        if self.wrap == on {
            return;
        }
        self.wrap = on;
        self.scroll_x = 0.0;
        self.touch();
    }

    /// 当前逻辑行的前导空白（只含空格与制表符）。
    fn current_line_indent(&self) -> String {
        let text = self.buffer.text();
        let start = self.buffer.line_start(self.buffer.cursor());
        let mut end = start;
        for (off, ch) in text[start..].char_indices() {
            if ch == ' ' || ch == '\t' {
                end = start + off + ch.len_utf8();
            } else {
                break;
            }
        }
        text[start..end].to_string()
    }

    /// 按当前逻辑行数计算行号槽宽度。
    fn gutter_width_for(&self, text: &str) -> f32 {
        if !self.line_numbers {
            return 0.0;
        }
        let logical_lines = y901_ui::logical_line_count(text);
        let digits = logical_lines.to_string().len().max(GUTTER_MIN_DIGITS);
        digits as f32 * self.cell_w + GUTTER_RIGHT_PAD * self.ui_scale
    }

    /// 正文视口宽度（扣掉行号槽）。
    fn viewport_text_w(&self) -> f32 {
        (self.inner_w - self.gutter_w).max(0.0)
    }

    /// 水平滚动的最大值；软换行模式下恒为 0。
    fn max_scroll_x(&self) -> f32 {
        if self.wrap {
            return 0.0;
        }
        (self.max_line_w - self.viewport_text_w()).max(0.0)
    }

    /// 光标所在的**显示列**（按当前行、逐字符计宽；宽字算 2、零宽记号算 0）。
    ///
    /// 计宽规则**与排版同源**（都用 [`Self::char_w`]）：否则中文/组合记号文本上的
    /// 制表位会和画面对不上，缩进越按越歪。
    fn caret_column(&self) -> usize {
        let cursor = self.buffer.cursor();
        let start = self.buffer.line_start(cursor);
        if self.password {
            // 每个码点都显示成一个 `*`，显示列也按这个口径走。
            return self.buffer.text()[start..cursor].chars().count();
        }
        let mut cols = 0usize;
        for ch in self.buffer.text()[start..cursor].chars() {
            if is_zero_width_mark(ch) {
                continue;
            }
            cols += if (ch as u32) >= 0x2E80 { 2 } else { 1 };
        }
        cols
    }

    /// `Tab`：插到下一个制表位（不足一个制表位也补齐）。
    fn indent(&mut self) -> bool {
        let col = self.caret_column();
        let n = self.tab_width - (col % self.tab_width);
        if self.buffer.has_selection() {
            self.buffer.delete_selection();
        }
        self.buffer.insert_str(&" ".repeat(n));
        self.touch_text();
        true
    }

    /// `Shift+Tab`：删掉光标前最多一个制表位的空格（只吃空格，不吃别的字符）。
    fn outdent(&mut self) -> bool {
        let cursor = self.buffer.cursor();
        if cursor == 0 || self.buffer.has_selection() {
            return false;
        }
        let start = self.buffer.line_start(cursor);
        let text = self.buffer.text();
        let mut remove = 0usize;
        let mut idx = cursor;
        while idx > start && remove < self.tab_width {
            let (i, ch) = text[..idx].char_indices().next_back().unwrap();
            if ch != ' ' {
                break;
            }
            idx = i;
            remove += 1;
        }
        if remove == 0 {
            return false;
        }
        for _ in 0..remove {
            self.buffer.backspace();
        }
        self.touch_text();
        true
    }

    /// 设置初始文本，光标落在末尾。
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.buffer = TextBuffer::from_text(text);
        self.version += 1;
        self
    }

    /// 覆盖文本样式（前景/字号等）。
    pub fn style(mut self, style: TextStyle) -> Self {
        self.style = style;
        self
    }

    /// 内边距（**单位是 DIP**，实际值乘 `metrics.scale()`，与 `TextInput`/`Flex` 同口径）。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self
    }

    /// flex 伸缩参数。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 禁用：不参与焦点、不接收事件、渲染成 `State::Disabled`。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 见 `TextInput::label`：名字与内容必须是两件事 —— 拿内容当名字时，
    /// 读屏器只会把整段文本念一遍，用户仍然不知道这个框是干什么的。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.a11y_label = text.into();
        self
    }

    /// 密码模式（构建器）：渲染、IME 预编辑与 `semantics()` 全部打码，
    /// `text()` 仍返回原文。
    ///
    /// 打码范围与 `TextInput::password(true)` 同级：
    /// - 正文每个字符画 `*`（空格也画，否则长度不可见），换行仍产生可视行；
    /// - IME 预编辑串同样逐字画 `*`；
    /// - `Semantics::value` / `state("text")` 只含掩码；
    /// - 软换行、点击命中、光标和选区都按 `*` 的宽度计算；
    /// - 设置 `sensitive = true`，交给平台无障碍层二次脱敏。
    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
        self.touch();
        self
    }

    /// 设置双击选词的最大间隔。
    ///
    /// 未调用本方法时，控件跟随 `UiTree::set_double_click_window` 注入的平台值；
    /// 平台未提供时使用 400ms 兜底。调用本方法后，该值优先于平台值。
    /// `Duration::ZERO` 等价于禁用双击选词。
    ///
    /// 桌面运行时只在窗口启动时读取一次系统设置；系统值运行中变化时，应用需
    /// 再次调用 `UiTree::set_double_click_window`。控件在下一次收到事件后采用新值，
    /// 因此刚改完树级值、尚未派发事件时，[`Self::get_double_click_window`] 仍可能是旧值。
    pub fn double_click_window(mut self, window: Duration) -> Self {
        self.double_click_window = window;
        self.double_click_window_explicit = true;
        self
    }

    /// 当前双击选词判定间隔。
    ///
    /// 未显式覆盖时，该值在控件处理下一次事件时从树级平台值同步。
    pub fn get_double_click_window(&self) -> Duration {
        self.double_click_window
    }

    /// 运行时切换密码模式。
    ///
    /// 这会立即 bump revision 并标记重新软换行；调用方仍需 `invalidate(id)`，
    /// 因为控件自身不能替宿主决定脏区。
    pub fn set_password(&mut self, on: bool) {
        if self.password == on {
            return;
        }
        self.password = on;
        self.touch();
    }

    /// 占位提示（不进缓冲区、不进语义，只在完全空时画）。
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }

    /// 注入剪贴板实现（默认 `NullClipboard`：Ctrl+C/V 无效果）。
    pub fn with_clipboard(mut self, clipboard: Box<dyn Clipboard>) -> Self {
        self.clipboard = clipboard;
        self
    }

    /// 默认可视行数（只影响 `measure` 在无高度约束时的高度）。
    pub fn rows(mut self, rows: usize) -> Self {
        self.rows = rows.max(1);
        self
    }

    /// 设文本（光标移到末尾）。
    ///
    /// 整体替换会清掉旧文本上的双击判定，避免在平台双击窗口内点到同一位置时，
    /// 第一次点击被误判成双击并选中新文本中的词。
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.buffer = TextBuffer::from_text(text);
        self.preedit.clear();
        self.dragging = false;
        self.gutter_anchor = None;
        self.goal_x = None;
        self.last_click = None;
        self.touch_text();
    }

    /// 清空。
    pub fn clear(&mut self) {
        self.set_text("");
    }

    /// 当前文本（含换行符）。
    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// 底部编辑缓冲（只读）：光标、锚点、选区都在这里。
    pub fn buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    /// 光标字节偏移。
    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    /// 选区（规范化后的 `(start, end)`）。
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.buffer.selection()
    }

    /// 是否聚焦。
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// 当前**可视行**数（软换行之后）。诊断/测试用。
    pub fn visual_line_count(&self) -> usize {
        self.lines.len()
    }

    /// 垂直滚动偏移。
    pub fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    /// 当前水平滚动偏移（物理像素）。仅在 `wrap(false)` 时可能非零。
    pub fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    /// 当前 IME 预编辑串（不进缓冲区）。
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// 每次编辑 +1（供增量语义推送感知变化）。
    fn touch(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.goal_x = None;
        self.visual_caret_hint = None;
        self.needs_relayout = true;
    }

    /// 文本真的被编辑时调用：常规脏标记 + 变更计数。
    fn touch_text(&mut self) {
        self.touch();
        self.text_epoch = self.text_epoch.wrapping_add(1);
    }

    /// 本次事件涉及的全文、光标与锚点参数。
    fn text_event_args(&self) -> Json {
        Json::obj()
            .set("text", self.buffer.text())
            .set("len", self.buffer.len_bytes())
            .set("cursor", self.buffer.cursor())
            .set("anchor", self.buffer.anchor())
    }

    /// 文本变化后的统一出口：先回调，再发命令。
    fn notify_text_change(&mut self, ctx: &mut EventCtx) {
        let text = self.buffer.text();
        if let Some(cb) = self.on_change.as_mut() {
            cb(text);
        }
        if let Some(cmd) = self.change_command.as_ref() {
            let cmd = crate::command_with_args(cmd, self.text_event_args());
            ctx.emit_command(cmd);
        }
    }

    /// `Ctrl+Enter` 的统一提交出口。
    fn notify_submit(&mut self, ctx: &mut EventCtx) {
        let text = self.buffer.text();
        if let Some(cb) = self.on_submit.as_mut() {
            cb(text);
        }
        if let Some(cmd) = self.submit_command.as_ref() {
            let cmd = crate::command_with_args(cmd, self.text_event_args());
            ctx.emit_command(cmd);
        }
    }

    /// 实际内边距（DIP → 物理像素）。
    fn padding_scaled(&self, scale: f32) -> Edges {
        Edges {
            left: self.padding.left * scale,
            top: self.padding.top * scale,
            right: self.padding.right * scale,
            bottom: self.padding.bottom * scale,
        }
    }

    // ---------- 排版 ----------

    /// 按当前 `inner_w` 做软换行，重建 `lines`。
    ///
    /// 规则：
    /// - 先按 Unicode 段落分隔符切**逻辑行**，再在逻辑行内按宽度切**可视行**；
    /// - 断行优先取最近一个空格之后（词边界），没有空格就硬断（与主流编辑器一致）；
    /// - 空逻辑行也占一条可视行（否则空行无法点进去）。
    fn relayout(&mut self, metrics: &dyn TextMetrics) {
        self.line_h = metrics.line_height(&self.style).max(1.0);
        self.cell_w = metrics.measure_text("M", &self.style).w.max(1.0);
        self.wide_w = metrics.measure_text("中", &self.style).w.max(self.cell_w);
        self.mask_w = metrics.measure_text("*", &self.style).w.max(1.0);
        self.relayout_metrics(metrics);
        self.needs_relayout = false;
        self.cached_relayout = false;
    }

    /// 事件阶段只能拿缓存字符宽度重排，但**行表必须与最新文本一致**。
    ///
    /// 旧实现要等下一次 `render` 才重排；同一帧内"编辑 → 点击/方向键"会拿旧行表
    /// 做命中，虽然安全钳制避免了 panic，落点仍可能是错的。这里用上一次 `relayout`
    /// 实测的格宽先重建一次，下一次 `render` 再用真实度量校准。
    fn relayout_cached(&mut self) {
        if !self.needs_relayout || self.inner_w <= 0.0 {
            return;
        }
        let cell_w = self.cell_w;
        let wide_w = self.wide_w;
        self.relayout_cells(move |ch| {
            if is_zero_width_mark(ch) {
                0.0
            } else if (ch as u32) >= 0x2E80 {
                wide_w
            } else {
                cell_w
            }
        });
        self.needs_relayout = false;
        self.cached_relayout = true;
    }

    /// 真实度量路径：复杂文本优先消费 `TextMetrics::shaped_line`，其余行
    /// 继续走逐字符 cell 快路径。
    fn relayout_metrics(&mut self, metrics: &dyn TextMetrics) {
        let password = self.password;
        let mask_w = self.mask_w;
        let wrap = self.wrap;
        let mut lines = std::mem::take(&mut self.lines);
        lines.clear();
        let mut shapes = std::mem::take(&mut self.line_shapes);
        shapes.clear();
        let text = self.buffer.text();
        let gutter_w = self.gutter_width_for(text);
        let width = (self.inner_w - gutter_w).max(1.0);
        let mut max_line_w = 0.0f32;
        let mut cell_wrap = CellWrapContext::new(width, wrap, password, mask_w);
        let style = self.style;
        let mut width_of = |ch| TextBuffer::char_width(ch, metrics, &style);

        for (logical_index, logical_range) in
            y901_ui::paragraph_ranges(text).into_iter().enumerate()
        {
            let logical_number = logical_index + 1;
            let logical_start = logical_range.start;
            let logical = &text[logical_range];
            if !password {
                let bidi = BidiParagraph::new(logical, TextDirection::Auto);
                let direction = bidi.direction();
                let full_runs = bidi.runs_for_line(0..logical.len());
                let full = shape_line_runs(metrics, logical, &style, &full_runs);
                let legacy = if full.is_none() {
                    metrics.shaped_line(logical, &style)
                } else {
                    None
                };
                let probe = if let Some(shape) = &full {
                    Some(y901_ui::ShapedLineMetrics {
                        width: shape.width,
                        carets: shape.carets.clone(),
                    })
                } else {
                    legacy.clone()
                };
                if let Some(probe) = probe {
                    let prefix_measure = ShapedPrefixMeasure::new(&probe);
                    let measure_candidate = |start: usize, end: usize| {
                        let candidate = &logical[start..end];
                        let measured = prefix_measure
                            .prefix_width(start, end)
                            .or_else(|| {
                                let runs = bidi.runs_for_line(start..end);
                                shape_line_runs(metrics, candidate, &style, &runs)
                                    .map(|line| line.width)
                                    .filter(|width| width.is_finite())
                            })
                            .or_else(|| {
                                metrics
                                    .shaped_line_full_directional(candidate, &style, direction)
                                    .map(|line| line.width)
                                    .filter(|width| width.is_finite())
                            })
                            .or_else(|| {
                                metrics
                                    .shaped_line(candidate, &style)
                                    .map(|line| line.width)
                                    .filter(|width| width.is_finite())
                            })
                            .unwrap_or_else(|| metrics.measure_text(candidate, &style).w);
                        if measured.is_finite() {
                            measured.max(0.0)
                        } else {
                            0.0
                        }
                    };
                    let ranges = shaped_wrap_ranges(logical, width, wrap, measure_candidate);
                    let mut first_segment = true;
                    for range in ranges {
                        let segment = &logical[range.clone()];
                        let runs = bidi.runs_for_line(range.clone());
                        let mut shape = if range.start == 0 && range.end == logical.len() {
                            if let Some(shape) = &full {
                                LineShape::from_full(shape.clone(), direction, full_runs.clone())
                            } else {
                                LineShape::from_metrics(probe.clone())
                            }
                        } else if let Some(shape) = shape_line_runs(metrics, segment, &style, &runs)
                        {
                            LineShape::from_full(shape, direction, runs)
                        } else {
                            metrics
                                .shaped_line(segment, &style)
                                .map(LineShape::from_metrics)
                                .unwrap_or_default()
                        };
                        if has_visual_caret_order(&shape) && !shape.runs.is_empty() {
                            if let Some((_, stops)) = shape_line_runs_with_visual_stops(
                                metrics,
                                segment,
                                &style,
                                &shape.runs,
                            ) {
                                shape.visual_carets = stops;
                                sort_visual_carets(&mut shape.visual_carets);
                            }
                        }
                        let segment_w = if shape.carets.is_empty() {
                            metrics.measure_text(segment, &style).w
                        } else {
                            shape.width
                        };
                        max_line_w = max_line_w.max(segment_w);
                        lines.push(VisLine {
                            start: logical_start + range.start,
                            end: logical_start + range.end,
                            number: first_segment.then_some(logical_number),
                        });
                        shapes.push((!shape.carets.is_empty()).then_some(shape));
                        first_segment = false;
                    }
                    continue;
                }
            }
            // 非 shaped fallback：ASCII 仍走逐字节快路径，非 ASCII 按 cluster 折行。
            let logical_w = cell_wrap_ranges(logical, &mut cell_wrap, &mut width_of);
            let mut first_segment = true;
            for range in cell_wrap.ranges.drain(..) {
                lines.push(VisLine {
                    start: logical_start + range.start,
                    end: logical_start + range.end,
                    number: first_segment.then_some(logical_number),
                });
                shapes.push(None);
                first_segment = false;
            }
            max_line_w = max_line_w.max(logical_w);
        }
        self.finish_relayout(lines, shapes, gutter_w, max_line_w);
    }

    /// 事件阶段的近似路径：只用缓存格宽，不消费 shaped 布局。
    fn relayout_cells(&mut self, mut width_of: impl FnMut(char) -> f32) {
        let password = self.password;
        let mask_w = self.mask_w;
        let wrap = self.wrap;
        // 复用上一轮的行表容量：大文档每次重排若重新分配，Vec 会经历多轮扩容拷贝。
        let mut lines = std::mem::take(&mut self.lines);
        lines.clear();
        let mut shapes = std::mem::take(&mut self.line_shapes);
        shapes.clear();
        let text = self.buffer.text();
        let gutter_w = self.gutter_width_for(text);
        let width = (self.inner_w - gutter_w).max(1.0);
        let mut max_line_w = 0.0f32;

        // `measure_text` 在真实后端上是一次塑形查询。同一轮排版里字体、
        // 样式和字号都不变，同一个字符的宽度一定相同；ASCII 最常见，
        // 用 128 槽缓存即可把整篇英文的查询次数从“字符数”降到“不同字符数”。
        let mut cell_wrap = CellWrapContext::new(width, wrap, password, mask_w);

        for (logical_index, logical_range) in
            y901_ui::paragraph_ranges(text).into_iter().enumerate()
        {
            let logical_number = logical_index + 1;
            let logical_start = logical_range.start;
            let logical = &text[logical_range];
            // 事件阶段也走同一 cell 折行器：ASCII 快路径 + 非 ASCII cluster。
            let logical_w = cell_wrap_ranges(logical, &mut cell_wrap, &mut width_of);
            let mut first_segment = true;
            for range in cell_wrap.ranges.drain(..) {
                lines.push(VisLine {
                    start: logical_start + range.start,
                    end: logical_start + range.end,
                    number: first_segment.then_some(logical_number),
                });
                // 近似排版仍必须保留段落级 run 与 RTL 推进；只把真实 shaped
                // 字宽替换成缓存字宽，不能退回“逻辑偏移越大、x 越大”。
                shapes.push(if password {
                    None
                } else {
                    let shape = visual_line_approx(logical, range.clone(), &mut width_of);
                    (!shape.carets.is_empty()).then(|| LineShape::from_visual(shape))
                });
                first_segment = false;
            }
            max_line_w = max_line_w.max(logical_w);
        }
        self.finish_relayout(lines, shapes, gutter_w, max_line_w);
    }

    fn finish_relayout(
        &mut self,
        lines: Vec<VisLine>,
        shapes: Vec<Option<LineShape>>,
        gutter_w: f32,
        max_line_w: f32,
    ) {
        self.gutter_w = gutter_w;
        self.lines = lines;
        self.line_shapes = shapes;
        self.max_line_w = max_line_w;
        self.visual_caret_hint = None;
        // **滚动偏移必须跟着内容收缩**：文本从 20 行变回 1 行时，旧的 `scroll_y`
        // 会把第一条可视行推到窗口外，`first` 直接等于 `lines.len()` ——
        // 结果是整块空白（看起来像 set_text 没生效），而且要等重新聚焦才恢复。
        let max_scroll = (self.lines.len() as f32 * self.line_h - self.inner_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
        self.scroll_x = if self.wrap {
            0.0
        } else {
            self.scroll_x.clamp(0.0, self.max_scroll_x())
        };
    }

    /// 光标所在的可视行下标。
    fn line_index_of_byte(&self, byte: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        // 行表按可视行 `end` 递增；不能逐行扫描 —— 大文档每次渲染都要定位光标，
        // O(n) 会让 5 万行编辑器的单帧成本随文档长度线性上涨。
        //
        // 按 `end` 而不是 `start` 二分。软换行点同时是上一行 `end` 和下一行
        // `start`，语义上属于下一行起点；显式换行符仍归上一行。
        let mut index = self.lines.partition_point(|line| line.end < byte);
        if index < self.lines.len() && self.lines[index].end == byte {
            if let Some(next) = self.lines.get(index + 1) {
                if next.number.is_none() && next.start == byte {
                    index += 1;
                }
            }
        }
        // 行表可能比文本“旧”（编辑只返回 Redraw）；越界或落在陈旧间隙时
        // 沿用旧语义：归到最后一行，而不是猜一个中间位置。
        if index < self.lines.len() && byte >= self.lines[index].start {
            index
        } else {
            self.lines.len() - 1
        }
    }

    /// 屏幕 y 坐标对应的可视行下标（越界时钳到首/末行）。
    fn visual_line_at_screen(&self, pos: Pos) -> usize {
        let pad = self.padding_scaled(self.ui_scale);
        let local_y = pos.y - (self.rect.y + pad.top) + self.scroll_y;
        let line_index = if self.line_h > 0.0 {
            (local_y / self.line_h).floor().max(0.0) as usize
        } else {
            0
        };
        line_index.min(self.lines.len().saturating_sub(1))
    }

    /// `pos` 是否落在可见的行号槽上（不含控件左内边距）。
    fn in_line_number_gutter(&self, pos: Pos) -> bool {
        if !self.line_numbers || self.gutter_w <= 0.0 {
            return false;
        }
        let pad = self.padding_scaled(self.ui_scale);
        let gutter_left = self.rect.x + pad.left;
        pos.x >= gutter_left && pos.x < gutter_left + self.gutter_w
    }

    /// 某条可视行所属的**完整逻辑行**字节区间（含行尾换行符）。
    ///
    /// 软换行续行的 `number == None`，因此先向前找到本逻辑行首个可视段，
    /// 再向后找到最后一个续行段。这样点行号槽的续行位置也不会只选中一行碎片。
    fn logical_line_bounds_inclusive(&self, visual_index: usize) -> (usize, usize) {
        if self.lines.is_empty() {
            return (0, 0);
        }
        let visual_index = visual_index.min(self.lines.len() - 1);
        let mut first = visual_index;
        while first > 0 && self.lines[first].number.is_none() {
            first -= 1;
        }
        let mut last = visual_index;
        while last + 1 < self.lines.len() && self.lines[last + 1].number.is_none() {
            last += 1;
        }
        let start = self.line_range(&self.lines[first]).start;
        let end = self.line_range(&self.lines[last]).end;
        let text = self.buffer.text();
        let end = text[end..]
            .chars()
            .next()
            .filter(|ch| y901_ui::is_paragraph_separator(*ch))
            .map_or(end, |ch| {
                let mut end = end + ch.len_utf8();
                if ch == '\r' && text[end..].starts_with('\n') {
                    end += 1;
                }
                end
            });
        (start, end)
    }

    /// 从行号槽锚点扩选到当前指针所在的完整逻辑行。
    fn extend_gutter_selection(&mut self, pos: Pos) {
        let Some((anchor_start, anchor_end)) = self.gutter_anchor else {
            return;
        };
        let visual_index = self.visual_line_at_screen(pos);
        let (current_start, current_end) = self.logical_line_bounds_inclusive(visual_index);
        if current_start < anchor_start {
            // 向上拖：锚点行的**末尾**也要纳入，否则反向拖拽会漏掉起点行。
            self.buffer.set_selection(anchor_end, current_start);
        } else {
            self.buffer.set_selection(anchor_start, current_end);
        }
        self.touch_caret();
    }

    /// 切片的**安全区间**：`lines` 可能比当前文本"旧"（编辑只返回 `Redraw`，
    /// 重排要等到下一次 `render` 才有度量），直接拿 `line.start..line.end` 去切字符串
    /// 会在文本变短后越界 panic（"删字后同一帧内点一下"就复现）。
    ///
    /// 这里只做**钳制**，不试图修正映射：旧行边界至多让指针落点偏一个字符，
    /// 而 panic 会让整个进程崩溃 —— 两害相权。
    /// 可视行的字节区间（**两端都对齐到 UTF-8 边界**）。
    ///
    /// 为什么必须对齐：`VisLine` 是**上一次** `relayout` 的结果，而编辑只返回 `Redraw`
    /// （重排发生在下一次 `render`）。同一批事件里点击会拿旧表去切**新**文本 ——
    /// 把起点 clamp 到 `len` 并不够：`len` 可能落在某个多字节字符中间，
    /// `&text[start..end]` 直接 panic（"byte index N is not a char boundary"）。
    fn line_range(&self, line: &VisLine) -> std::ops::Range<usize> {
        let text = self.buffer.text();
        let len = text.len();
        let mut start = line.start.min(len);
        let mut end = line.end.min(len).max(start);
        while start > 0 && !text.is_char_boundary(start) {
            start -= 1;
        }
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        start..end
    }

    /// 字节偏移在本行内的 x 偏移（物理像素）。
    fn x_in_line(&self, line_index: usize, byte: usize) -> f32 {
        let Some(line) = self.lines.get(line_index) else {
            return 0.0;
        };
        let range = self.line_range(line);
        let byte = byte.clamp(range.start, range.end);
        if let Some(shape) = self.line_shapes.get(line_index).and_then(Option::as_ref) {
            return shape.caret_x(byte - range.start);
        }
        let mut w = 0.0;
        for ch in self.buffer.text()[range.start..byte].chars() {
            w += self.char_w(ch);
        }
        w
    }

    /// 一条可视行内的选区视觉区间。
    ///
    /// shaped 路径按视觉 run 分段；只有没有 run 的兼容路径才退回首尾 min/max。
    fn selection_spans_for_line<M: TextMetrics + ?Sized>(
        &self,
        metrics: &M,
        line_index: usize,
        start: usize,
        end: usize,
    ) -> Vec<(f32, f32)> {
        let Some(line) = self.lines.get(line_index) else {
            return Vec::new();
        };
        let range = self.line_range(line);
        let selected_start = start.clamp(range.start, range.end);
        let selected_end = end.clamp(range.start, range.end);
        if selected_start >= selected_end {
            return Vec::new();
        }
        if !self.password {
            if let Some(shape) = self.line_shapes.get(line_index).and_then(Option::as_ref) {
                if !shape.runs.is_empty() {
                    if let Some(spans) = selection_spans_with_metrics(
                        metrics,
                        &self.buffer.text()[range.clone()],
                        &self.style,
                        &shape.runs,
                        selected_start - range.start,
                        selected_end - range.start,
                    ) {
                        return spans;
                    }
                }
            }
        }
        let x0 = self.x_in_line(line_index, selected_start);
        let x1 = self.x_in_line(line_index, selected_end);
        vec![(x0.min(x1), x0.max(x1))]
    }

    fn preedit_display_text(&self) -> String {
        if self.password {
            "*".repeat(self.preedit.chars().count())
        } else {
            self.preedit.clone()
        }
    }

    fn approximate_preedit_shape(&self) -> VisualLineShape {
        let display = self.preedit_display_text();
        let mut shape = visual_line_approx(&display, 0..display.len(), |ch| self.char_w(ch));
        if self.password {
            shape.direction = TextDirection::Ltr;
        }
        shape
    }

    fn preedit_after_in_line(&self, base_x: f32) -> f32 {
        let shape = self.approximate_preedit_shape();
        preedit_after_x(base_x, shape.direction, shape.width)
    }

    /// 某条可视行的**视觉**左/右端字节偏移。
    ///
    /// 逻辑行首尾与视觉首尾在 bidi 行里可能不同；Home/End 必须走 shaped caret
    /// 的 X 端点。重复 X 的平局规则：左端取更小逻辑偏移、右端取更大逻辑偏移。
    /// 非 shaped 行保持原有的逻辑首尾语义。
    fn line_visual_stop(&self, line_index: usize, left: bool) -> Option<(usize, f32)> {
        let line = self.lines.get(line_index)?;
        let range = self.line_range(line);
        let len = range.end - range.start;
        let shape = self.line_shapes.get(line_index).and_then(Option::as_ref)?;
        let mut carets = visual_caret_stops(shape).iter();
        let first = carets.next()?;
        let mut best = first;
        for stop in carets {
            let dx = stop.caret.x - best.caret.x;
            let better = if left {
                dx < -0.01 || (dx.abs() <= 0.01 && stop.caret.offset < best.caret.offset)
            } else {
                dx > 0.01 || (dx.abs() <= 0.01 && stop.caret.offset > best.caret.offset)
            };
            if better {
                best = stop;
            }
        }
        Some((range.start + best.caret.offset.min(len), best.caret.x))
    }

    fn line_visual_edge(&self, line_index: usize, left: bool) -> usize {
        if let Some((byte, _)) = self.line_visual_stop(line_index, left) {
            return byte;
        }
        let Some(line) = self.lines.get(line_index) else {
            return self.buffer.cursor();
        };
        let range = self.line_range(line);
        if left {
            range.start
        } else {
            range.end
        }
    }

    /// 把光标移到视觉水平目标；`extend` 时保留原锚点扩选。
    fn apply_horizontal_target(&mut self, target: usize, extend: bool) -> bool {
        let before = (self.buffer.anchor(), self.buffer.cursor());
        if extend {
            let anchor = self.buffer.anchor();
            self.buffer.set_selection(anchor, target);
        } else {
            self.buffer.set_cursor(target);
        }
        let moved = (self.buffer.anchor(), self.buffer.cursor()) != before;
        if moved {
            self.touch_caret();
        }
        moved
    }

    /// 按视觉相邻停靠点移动光标；`None` = 当前路径不支持视觉导航，调用方
    /// 应回退旧的逻辑字素移动。返回 `Some(false)` 表示已经处理但已到视觉边界。
    fn move_visual_horizontal(&mut self, left: bool, extend: bool) -> Option<bool> {
        if self.lines.is_empty() {
            return None;
        }
        let cursor = self.buffer.cursor();
        let index = self.line_index_of_byte(cursor);
        let line = self.lines.get(index)?;
        let range = self.line_range(line);
        if cursor < range.start || cursor > range.end {
            return None;
        }
        let local = cursor - range.start;
        let neighbor = {
            let shape = self.line_shapes.get(index).and_then(Option::as_ref)?;
            if !has_visual_caret_order(shape) {
                return None;
            }
            let hint_x = self
                .visual_caret_hint
                .filter(|(byte, _)| *byte == cursor)
                .map(|(_, x)| x);
            let current = visual_stop_for_offset(shape, local, hint_x, left)?.caret;
            visual_neighbor_caret(shape, current, left)
        };
        let target = if let Some(local_target) = neighbor {
            (
                range.start + local_target.offset.min(range.end - range.start),
                local_target.x,
            )
        } else if left {
            if index == 0 {
                return Some(false);
            }
            self.line_visual_stop(index - 1, false)
                .unwrap_or((self.line_visual_edge(index - 1, false), 0.0))
        } else {
            if index + 1 >= self.lines.len() {
                return Some(false);
            }
            self.line_visual_stop(index + 1, true)
                .unwrap_or((self.line_visual_edge(index + 1, true), 0.0))
        };
        let moved = self.apply_horizontal_target(target.0, extend);
        self.visual_caret_hint = (self.buffer.cursor() == target.0).then_some((target.0, target.1));
        Some(moved)
    }

    /// 单字符宽度。
    ///
    /// 事件/渲染阶段没有 `TextMetrics`，所以这里用**排版表推导出的近似**：
    /// 取同级字符的平均宽度会让 CJK 与 ASCII 混排点偏，因此按 Unicode 范围粗分
    /// （CJK/全角 = 2 倍宽，其它 = 1 倍宽）。它只影响点击落点与光标 x，
    /// 真实绘制仍走 `RenderCtx::draw_text` 的度量 —— 两者误差被限制在半个字符内。
    fn char_w(&self, ch: char) -> f32 {
        // 密码模式每个码点画一个 `*`（组合记号也不例外），命中用同一宽度。
        if self.password {
            return self.mask_w;
        }
        // **零宽组合记号不占格**：`TextBuffer::char_width` 对组合记号返回 0
        // （`y901_core::char_width`），排版按 0 走；若这里仍按一格算，
        // 光标与点击在 NFD/天城文这类文本上会逐字累计偏移。
        if is_zero_width_mark(ch) {
            return 0.0;
        }
        if (ch as u32) >= 0x2E80 {
            self.wide_w
        } else {
            self.cell_w
        }
    }

    /// 某条可视行的起始 y（相对可视区顶部，已含滚动）。
    fn line_top(&self, index: usize) -> f32 {
        index as f32 * self.line_h - self.scroll_y
    }

    /// 给定行内 x，返回最近的字节边界。
    fn byte_of_line_x(&self, line_index: usize, x: f32) -> usize {
        let Some(line) = self.lines.get(line_index) else {
            return self.buffer.cursor();
        };
        let line = *line;
        let range = self.line_range(&line);
        if let Some(shape) = self.line_shapes.get(line_index).and_then(Option::as_ref) {
            return range.start + shape.caret_offset(x).min(range.len());
        }
        let mut acc = 0.0;
        for (off, ch) in self.buffer.text()[range.start..range.end].char_indices() {
            let cw = self.char_w(ch);
            if x < acc + cw * 0.5 {
                return range.start + off;
            }
            acc += cw;
        }
        range.end
    }

    /// 把屏幕坐标（客户端坐标）映射成字节偏移。
    /// 这次按下是否算**双击**（与上一次按下同位置、间隔在平台窗口内）。
    ///
    /// 位置容差 4 逻辑像素：真实双击时手会抖一两个像素，要求严格相等几乎永不成立。
    fn is_double_click(&self, pos: Pos) -> bool {
        const TOLERANCE: f32 = 4.0;
        match self.last_click {
            Some((at, prev))
                if !self.double_click_window.is_zero()
                    && at.elapsed() <= self.double_click_window =>
            {
                (prev.x - pos.x).abs() <= TOLERANCE && (prev.y - pos.y).abs() <= TOLERANCE
            }
            _ => false,
        }
    }
    /// 未显式覆盖时跟随树级平台双击间隔。
    fn sync_double_click_window(&mut self, ctx: &EventCtx) {
        if !self.double_click_window_explicit {
            self.double_click_window = ctx.double_click_window();
        }
    }
    fn byte_at_screen(&self, pos: Pos) -> usize {
        let pad = self.padding_scaled(self.ui_scale);
        let text_left = self.rect.x + pad.left + self.gutter_w;
        let line_index = self.visual_line_at_screen(pos);
        if pos.x < text_left {
            // 行号槽本身已在事件入口单独处理；这里覆盖未开行号或槽左侧内边距，
            // 光标落到该可视行行首，而不是越过正文左边界乱跳。
            return self
                .lines
                .get(line_index)
                .map_or(self.buffer.cursor(), |line| line.start);
        }
        let local_x = pos.x - text_left + self.scroll_x;
        self.byte_of_line_x(line_index, local_x)
    }

    /// 保证光标在可视区内（垂直 + 不换行模式下的水平方向）。
    fn ensure_caret_visible(&mut self) {
        let index = self.line_index_of_byte(self.buffer.cursor());
        let top = index as f32 * self.line_h;
        let bottom = top + self.line_h;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if self.inner_h > 0.0 && bottom > self.scroll_y + self.inner_h {
            self.scroll_y = bottom - self.inner_h;
        }
        self.scroll_y = self.scroll_y.max(0.0);

        if self.wrap {
            self.scroll_x = 0.0;
        } else {
            let caret_x = self.x_in_line(index, self.buffer.cursor());
            let view_w = self.viewport_text_w();
            if caret_x < self.scroll_x {
                self.scroll_x = caret_x;
            } else if view_w > 0.0 && caret_x + CARET_W > self.scroll_x + view_w {
                self.scroll_x = caret_x + CARET_W - view_w;
            }
            self.scroll_x = self.scroll_x.clamp(0.0, self.max_scroll_x());
        }
    }

    /// 上下移动：保持目标 x（像素），跨可视行。
    fn move_vertical(&mut self, delta: i32, extend: bool) -> bool {
        if self.lines.is_empty() {
            return false;
        }
        let cursor = self.buffer.cursor();
        let index = self.line_index_of_byte(cursor) as i32;
        let goal = self
            .goal_x
            .unwrap_or_else(|| self.x_in_line(index as usize, cursor));
        let last = self.lines.len() as i32 - 1;
        // **越界时退化到文档首/尾**（与主流编辑器一致）：
        // 第一行再按 ↑ 回到全文开头，最后一行再按 ↓ 回到全文末尾。
        let byte = if index + delta < 0 {
            if extend {
                let anchor = self.buffer.anchor();
                self.buffer.set_selection(anchor, 0);
            } else {
                self.buffer.set_cursor(0);
            }
            0
        } else if index + delta > last {
            let end = self.buffer.text().len();
            if extend {
                let anchor = self.buffer.anchor();
                self.buffer.set_selection(anchor, end);
            } else {
                self.buffer.set_cursor(end);
            }
            end
        } else {
            let target = (index + delta) as usize;
            let b = self.byte_of_line_x(target, goal);
            if extend {
                let anchor = self.buffer.anchor();
                self.buffer.set_selection(anchor, b);
            } else {
                self.buffer.set_cursor(b);
            }
            b
        };
        self.goal_x = Some(goal);
        self.caret_visible = true;
        self.visual_caret_hint = None;
        byte != cursor
    }

    /// 一屏能完整容纳的可视行数（至少 1）。
    fn page_lines(&self) -> i32 {
        if self.line_h <= 0.0 {
            return 1;
        }
        (self.inner_h / self.line_h).floor().max(1.0) as i32
    }

    /// 跳到文档开头/末尾；`extend` 时保留锚点扩展选区。
    fn move_document_edge(&mut self, to_end: bool, extend: bool) -> bool {
        let before = (self.buffer.anchor(), self.buffer.cursor());
        let target = if to_end { self.buffer.text().len() } else { 0 };
        if extend {
            let anchor = self.buffer.anchor();
            self.buffer.set_selection(anchor, target);
        } else {
            self.buffer.set_cursor(target);
        }
        if (self.buffer.anchor(), self.buffer.cursor()) == before {
            return false;
        }
        self.goal_x = None;
        self.touch_caret();
        true
    }

    // ---------- 键盘 ----------

    fn handle_key(
        &mut self,
        ctx: &mut EventCtx,
        key: Key,
        mods: Modifiers,
        repeat: bool,
    ) -> EventResult {
        // 与 `TextInput` 同一规则：重复事件只允许导航/删字，字符走 `Text`。
        if repeat && !key.is_repeatable() {
            return EventResult::Handled;
        }
        // **组字中不碰正文**：预编辑串非空时，删字归输入法管。
        // 放在 Ctrl 分支前，确保 `Ctrl+Backspace/Delete` 也不能误删正文。
        if !self.preedit.is_empty() && matches!(key, Key::Backspace | Key::Delete) {
            return EventResult::Handled;
        }
        // **Tab 缩进**（仅 `tab_indents(true)` 时走到这里：框架会先问 `wants_tab()`，
        // 未开启时 Tab 早在 `UiTree::dispatch` 里被焦点遍历消费掉了）。
        // `Ctrl+Tab` 永远不会到这里 —— 框架把它固定为"切焦点"的逃生口。
        if key == Key::Tab && self.tab_indents && !mods.ctrl {
            let changed = if mods.shift {
                self.outdent()
            } else {
                self.indent()
            };
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Handled
            };
        }
        // Ctrl 组合优先（与 TextInput 同序：先组合键，再普通键）
        if mods.ctrl {
            match key {
                Key::Char('a') | Key::Char('A') => {
                    self.buffer.select_all();
                    return EventResult::Redraw;
                }
                Key::Char('c') | Key::Char('C') => {
                    if let Some(text) = self.buffer.selected_text() {
                        let owned = text.to_string();
                        self.clipboard.set(&owned);
                    }
                    return EventResult::Handled;
                }
                Key::Char('x') | Key::Char('X') => {
                    if let Some(text) = self.buffer.selected_text() {
                        let owned = text.to_string();
                        self.clipboard.set(&owned);
                        self.buffer.delete_selection();
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('v') | Key::Char('V') => {
                    if let Some(text) = self.clipboard.get() {
                        self.buffer.insert_str(&text);
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Z 撤销；Ctrl+Shift+Z / Ctrl+Y 重做。
                Key::Char('z') | Key::Char('Z') => {
                    let changed = if mods.shift {
                        self.buffer.redo()
                    } else {
                        self.buffer.undo()
                    };
                    if changed {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('y') | Key::Char('Y') => {
                    if self.buffer.redo() {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Backspace/Delete：按词删除；边界与 Ctrl+←/→ 共用。
                Key::Backspace => {
                    if self.buffer.delete_word_left() {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Delete => {
                    if self.buffer.delete_word_right() {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+←/→：按词移动（Shift 扩展选区）。
                Key::Left => {
                    if self.buffer.move_word_left(mods.shift) {
                        self.touch_caret();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Right => {
                    if self.buffer.move_word_right(mods.shift) {
                        self.touch_caret();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Home/End：跳到文档首/末（Shift 扩展选区）。
                Key::Home => {
                    if self.move_document_edge(false, mods.shift) {
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::End => {
                    if self.move_document_edge(true, mods.shift) {
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Enter = 提交；普通 Enter 仍由下面的换行分支处理。
                Key::Enter => {
                    self.notify_submit(ctx);
                    return EventResult::Handled;
                }
                _ => return EventResult::Ignored,
            }
        }

        match key {
            Key::Backspace => {
                if self.buffer.backspace() {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Delete => {
                if self.buffer.delete_forward() {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Left => {
                if let Some(moved) = self.move_visual_horizontal(true, mods.shift) {
                    return if moved {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                if self.buffer.move_left(mods.shift) {
                    self.touch_caret();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Right => {
                if let Some(moved) = self.move_visual_horizontal(false, mods.shift) {
                    return if moved {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                if self.buffer.move_right(mods.shift) {
                    self.touch_caret();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Up => {
                if self.move_vertical(-1, mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Down => {
                if self.move_vertical(1, mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::PageUp => {
                if self.move_vertical(-self.page_lines(), mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::PageDown => {
                if self.move_vertical(self.page_lines(), mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Home => {
                // 按**可视行**的视觉左端；bidi 行不能直接用逻辑行首。
                let index = self.line_index_of_byte(self.buffer.cursor());
                let start = self.line_visual_edge(index, true);
                if mods.shift {
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, start);
                } else {
                    self.buffer.set_cursor(start);
                }
                self.touch_caret();
                if let Some(stop) = self.line_visual_stop(index, true) {
                    self.visual_caret_hint = Some(stop);
                }
                EventResult::Redraw
            }
            Key::End => {
                // 按**可视行**的视觉右端；纯 RTL / 尾部 RTL run 的逻辑行尾
                // 通常落在视觉中间，不能作为 End 的终点。
                let index = self.line_index_of_byte(self.buffer.cursor());
                let end = self.line_visual_edge(index, false);
                if mods.shift {
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, end);
                } else {
                    self.buffer.set_cursor(end);
                }
                self.touch_caret();
                if let Some(stop) = self.line_visual_stop(index, false) {
                    self.visual_caret_hint = Some(stop);
                }
                EventResult::Redraw
            }
            // **回车真的换行**（与单行输入框的关键区别）。
            Key::Enter => {
                if self.auto_indent {
                    let indent = self.current_line_indent();
                    if indent.is_empty() {
                        self.buffer.insert_char('\n');
                    } else {
                        let mut inserted = String::with_capacity(1 + indent.len());
                        inserted.push('\n');
                        inserted.push_str(&indent);
                        self.buffer.insert_str(&inserted);
                    }
                } else {
                    self.buffer.insert_char('\n');
                }
                self.touch_text();
                EventResult::Redraw
            }
            Key::Char(c) if !c.is_control() => {
                self.buffer.insert_char(c);
                self.touch_text();
                EventResult::Redraw
            }
            _ => EventResult::Ignored,
        }
    }

    /// 光标移动（不改变文本）：只重置闪烁与目标列。
    fn touch_caret(&mut self) {
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.goal_x = None;
        self.visual_caret_hint = None;
    }
}

/// 多行编辑器跨整树重建时保留的内部状态。
///
/// `buffer` 是完整克隆：文本、光标/选区与撤销历史一起迁移，而不是只保存文本。
/// `password` 用于拒绝跨密码模式的迁移，避免明文状态泄漏到普通编辑器。
/// 进行中的 IME `preedit` 刻意不在快照里：整树重建会取消组合态，这是 v1 限制。
struct TextAreaState {
    buffer: TextBuffer,
    scroll_x: f32,
    scroll_y: f32,
    password: bool,
}

impl Widget for TextArea {
    /// 只在**显式开启** `tab_indents(true)` 时接管 Tab。
    ///
    /// **必须是 trait 方法**：写成 `impl TextArea` 里的同名方法只会形成一个"固有方法"，
    /// 框架通过 `&dyn Widget` 调的是 trait 的默认实现（`false`）—— 缩进看起来"完全没生效"，
    /// 而且编译器只会警告"方法从未被使用"。这个坑本轮踩过一次，记在这里。
    fn wants_tab(&self) -> bool {
        self.tab_indents
    }
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // WAI-ARIA 里多行输入是 `textbox`；用同一角色 + `state("multiline")` 标注，
        // 与 TextInput 保持同一套映射（`y901_a11y::aria` 只认 role 字符串）。
        Role::TEXT_INPUT
    }

    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        Some(y901_ui::ink_margin_for(metrics, &self.style))
    }

    fn focusable(&self) -> bool {
        true
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor(&self) -> y901_ui::Cursor {
        y901_ui::Cursor::Text
    }

    fn revision(&self) -> u64 {
        self.version
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn layout_version(&self) -> u64 {
        self.version
    }

    /// 保存完整文本缓冲（含选区与撤销历史）、滚动位置和密码模式。
    ///
    /// 不保存 IME 组合串：应用层整树重建会取消 `preedit`，本方法不伪造
    /// 无法恢复的平台输入法状态。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(TextAreaState {
            buffer: self.buffer.clone(),
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
            password: self.password,
        }))
    }

    /// 恢复与当前受控值一致时的内部编辑状态。
    ///
    /// 当前文本已由应用显式改过（与快照文本不同）时，整份状态不迁移，保留新值；
    /// 密码模式与保存时不一致时也整份拒绝，避免密码明文迁移到普通编辑器。
    /// 文本相同时才恢复完整 [`TextBuffer`]（含选区与撤销历史）和双向滚动，
    /// 并使真实软换行、行形状与 caret hint 缓存失效。
    ///
    /// 进行中的 IME `preedit` 不会恢复：应用层整树重建会取消 IME 组合态，
    /// 这是 v1 的已知限制；重建后的输入需要重新开始组合。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<TextAreaState>() else {
            return;
        };
        let TextAreaState {
            buffer,
            scroll_x,
            scroll_y,
            password,
        } = *state;
        if password != self.password || self.buffer.text() != buffer.text() {
            return;
        }
        self.buffer = buffer;
        self.preedit.clear();
        self.dragging = false;
        self.gutter_anchor = None;
        self.goal_x = None;
        self.last_click = None;
        self.scroll_x = if scroll_x.is_finite() {
            scroll_x.max(0.0)
        } else {
            0.0
        };
        self.scroll_y = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        self.version = self.version.wrapping_add(1);
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.visual_caret_hint = None;
        self.needs_relayout = true;
        self.cached_relayout = false;
        for shape in &mut self.line_shapes {
            *shape = None;
        }
    }

    fn wants_tick(&self) -> bool {
        self.focused
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn padding(&self) -> Edges {
        self.padding
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.ui_scale = metrics.scale();
        let pad = self.padding_scaled(metrics.scale());
        let padding_h = pad.horizontal();
        let padding_v = pad.vertical();
        self.line_h = metrics.line_height(&self.style).max(1.0);

        // 宽度口径与 `TextInput` 完全一致：**不跟着内容走**。
        // 内容变长只影响软换行与滚动，不触发布局（否则每敲一个字整屏重排）。
        let content_w = match self.item.width {
            Dimension::Px(v) => v,
            _ if constraints.max.w.is_finite() => constraints.max.w,
            _ => self.inner_w + padding_h,
        };
        // 高度：**默认只占 `rows` 行**，只有显式声明"要伸缩/百分比"时才吃满父级。
        //
        // 旧实现无条件 `constraints.max.h`（= 父容器整个内高），后果很实际：
        // `Flex::column([TextArea, Button])` 里 TextArea 报满高度、按顺序排下去，
        // 后面的按钮直接被挤到容器底部之外（看不见），而 `rows(4)` 永远不生效。
        // 这与 `TextInput` 的口径也不一致（它只报一行高）。
        //
        // 想让编辑器占满剩余空间时，用 `.flex_item(FlexItem::fill())` 显式表达。
        let default_h = self.line_h * self.rows as f32 + padding_v;
        let want_fill = matches!(self.item.height, Dimension::Flex(_) | Dimension::Percent(_));
        let content_h = if want_fill && constraints.max.h.is_finite() {
            constraints.max.h
        } else {
            default_h
        };
        constraints.constrain(Size::new(
            content_w.max(padding_h + 1.0),
            content_h.max(self.line_h + padding_v),
        ))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.ui_scale = metrics.scale();
        let pad = self.padding_scaled(metrics.scale());
        self.inner_w = (rect.w - pad.horizontal()).max(0.0);
        self.inner_h = (rect.h - pad.vertical()).max(0.0);
        self.relayout(metrics);
        self.needs_relayout = false;
        self.ensure_caret_visible();
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.gutter_anchor = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.sync_double_click_window(ctx);
        let epoch = self.text_epoch;
        // 事件主体放在一次性闭包里：这样 `return` 仍只结束本次处理，
        // 而文本真的变化后可以在外层统一回调 / 发命令。
        let result: EventResult = (|| {
            if self.disabled {
                return EventResult::Ignored;
            }
            // 编辑只返回 `Redraw`，下一次 `render` 才会用真实度量重排；但同一帧里
            // 可能马上来点击 / 方向键 / IME 组字。先用缓存格宽把行表推进到最新文本，
            // 保证命中与导航不会读旧换行。
            self.relayout_cached();
            match event {
                UiEvent::Focus(on) => {
                    if !*on {
                        self.last_click = None;
                        self.preedit.clear();
                        ctx.clear_ime_candidate();
                    }
                    self.focused = *on;
                    self.caret_visible = *on;
                    self.last_blink = Instant::now();
                    EventResult::Redraw
                }

                UiEvent::MouseDown {
                    pos,
                    button,
                    modifiers,
                } => {
                    if !matches!(button, y901_ui::MouseButton::Left) {
                        return EventResult::Ignored;
                    }
                    if !self.rect.contains(*pos) {
                        return EventResult::Ignored;
                    }
                    // 只**请求**焦点：是否真的给由框架（Modal 作用域）决定。
                    ctx.request_focus(self.id.clone());
                    ctx.set_pointer_capture(self.id.clone());
                    self.dragging = true;
                    if self.in_line_number_gutter(*pos) {
                        let visual_index = self.visual_line_at_screen(*pos);
                        let (start, end) = self.logical_line_bounds_inclusive(visual_index);
                        self.gutter_anchor = Some((start, end));
                        self.buffer.set_selection(start, end);
                        self.touch_caret();
                        // 行号槽不复用正文双击选词：连续点同一行号仍是整行选择。
                        self.last_click = None;
                        return EventResult::Redraw;
                    }
                    self.gutter_anchor = None;
                    let byte = self.byte_at_screen(*pos);
                    if modifiers.shift {
                        // Shift+点击：保留原锚点，把光标延伸到点击位置。
                        // 不参与双击选词，也不作为下一次双击的起点。
                        let anchor = self.buffer.anchor();
                        self.buffer.set_selection(anchor, byte);
                        self.last_click = None;
                    } else if self.is_double_click(*pos) {
                        // 双击 → 选中整词。
                        self.buffer.select_word_at(byte);
                        self.last_click = Some((Instant::now(), *pos));
                    } else {
                        self.buffer.set_cursor(byte);
                        self.last_click = Some((Instant::now(), *pos));
                    }
                    self.visual_caret_hint = None;
                    self.goal_x = None;
                    EventResult::Redraw
                }

                UiEvent::MouseMove { pos } => {
                    if !self.dragging {
                        return EventResult::Ignored;
                    }
                    if self.gutter_anchor.is_some() {
                        self.extend_gutter_selection(*pos);
                        return EventResult::Redraw;
                    }
                    let byte = self.byte_at_screen(*pos);
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, byte);
                    self.caret_visible = true;
                    self.visual_caret_hint = None;
                    EventResult::Redraw
                }

                UiEvent::MouseUp { .. } => {
                    if self.dragging {
                        self.dragging = false;
                        self.gutter_anchor = None;
                        ctx.release_pointer_capture();
                        return EventResult::Handled;
                    }
                    EventResult::Ignored
                }

                UiEvent::Text(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if text.is_empty() {
                        let had_preedit = !self.preedit.is_empty();
                        self.preedit.clear();
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    // 提交即消费预编辑串（否则候选串会叠在正文上重复显示）。
                    self.preedit.clear();
                    ctx.clear_ime_candidate();
                    self.buffer.insert_str(text);
                    self.touch_text();
                    EventResult::Redraw
                }

                UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                    ctx.clear_ime_candidate();
                    self.handle_key(ctx, *key, *modifiers, repeat)
                }

                UiEvent::Compose(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    self.preedit = text.clone();
                    // 把 IME 候选窗钉在完整 preedit 的视觉后端
                    // （多行必须用光标所在行的 y）。
                    let index = self.line_index_of_byte(self.buffer.cursor());
                    let text_left =
                        self.rect.x + self.padding_scaled(self.ui_scale).left + self.gutter_w;
                    let base_x = self.x_in_line(index, self.buffer.cursor());
                    let x = text_left + self.preedit_after_in_line(base_x) - self.scroll_x;
                    let y =
                        self.rect.y + self.padding_scaled(self.ui_scale).top + self.line_top(index);
                    ctx.set_ime_candidate(Pos::new(x, y + self.line_h));
                    EventResult::Redraw
                }

                UiEvent::Wheel { delta, mods, .. } => {
                    // 不换行模式下 Shift+滚轮横向滚动；Shift 在其它模式下仍交给
                    // 祖先（例如横向 ScrollView），避免抢走它们的语义。
                    if !self.wrap && mods.shift {
                        let max = self.max_scroll_x();
                        if max <= 0.0 {
                            return EventResult::Ignored;
                        }
                        let before = self.scroll_x;
                        self.scroll_x = (self.scroll_x - *delta).clamp(0.0, max);
                        return if (self.scroll_x - before).abs() > 0.01 {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    // 多行编辑器必须能滚：内容超过可视高度时，其它可滚动控件
                    // （ScrollView / ListView / Table / TreeView）都有 Wheel 分支，
                    // 这里缺了就只能靠移动光标来"滚"，鼠标滚轮会一路传给祖先。
                    let max_scroll =
                        (self.lines.len() as f32 * self.line_h - self.inner_h).max(0.0);
                    if max_scroll <= 0.0 {
                        return EventResult::Ignored;
                    }
                    let before = self.scroll_y;
                    // `delta` 为正 = 向上滚（与 `UiEvent::Wheel` 的约定一致）→ scroll_y 减小。
                    self.scroll_y = (self.scroll_y - *delta).clamp(0.0, max_scroll);
                    if (self.scroll_y - before).abs() > 0.01 {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }

                UiEvent::Tick => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if self.last_blink.elapsed() >= BLINK {
                        self.caret_visible = !self.caret_visible;
                        self.last_blink = Instant::now();
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }

                UiEvent::Action { name, args } => match name.as_str() {
                    "set_text" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        self.set_text(text);
                        EventResult::Redraw
                    }
                    "focus" => {
                        ctx.request_focus(self.id.clone());
                        EventResult::Redraw
                    }
                    "select_all" => {
                        self.buffer.select_all();
                        EventResult::Redraw
                    }
                    "insert_text" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        self.buffer.insert_str(&text);
                        self.touch_text();
                        EventResult::Redraw
                    }
                    // Web 多行代理（Phase B2）会用同一个整体快照动作写回；
                    // 这里先固定控件语义，避免将来在 DOM 层再做一次文本拼接。
                    "set_text_selection" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        let fallback = text.len();
                        let anchor = crate::action_arg_usize(args, "anchor", fallback);
                        let cursor = crate::action_arg_usize(args, "cursor", anchor);
                        let selection_before = (self.buffer.anchor(), self.buffer.cursor());
                        let had_preedit = !self.preedit.is_empty();
                        self.preedit.clear();
                        ctx.clear_ime_candidate();
                        let text_changed = self.buffer.replace_text(text, anchor, cursor);
                        let selection_changed =
                            selection_before != (self.buffer.anchor(), self.buffer.cursor());
                        if text_changed {
                            self.touch_text();
                            EventResult::Redraw
                        } else if selection_changed || had_preedit {
                            self.caret_visible = true;
                            self.last_blink = Instant::now();
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    }
                    _ => EventResult::Ignored,
                },

                _ => EventResult::Ignored,
            }
        })();
        if self.text_epoch != epoch {
            self.notify_text_change(ctx);
        }
        result
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let rect = self.rect;
        let pad = self.padding_scaled(self.ui_scale);
        let inner = Rect::new(
            rect.x + pad.left,
            rect.y + pad.top,
            (rect.w - pad.horizontal()).max(0.0),
            (rect.h - pad.vertical()).max(0.0),
        );
        if inner.is_empty() {
            return;
        }
        // 尺寸可能在 `arrange` 之后才变（例如父级二次分配），这里兜一次。
        self.inner_w = inner.w;
        self.inner_h = inner.h;

        // **软换行必须跟着文本走**：编辑只返回 `Redraw`（不触发布局），
        // 而 `RenderCtx` 恰好实现了 `TextMetrics`，所以重排放在这里。
        if self.needs_relayout
            || self.cached_relayout
            || (self.inner_w - self.inner_w_last).abs() > 0.01
        {
            self.inner_w_last = self.inner_w;
            self.relayout(ctx);
        }

        // 1) 背景（主题取色，disabled / focused 各有状态）
        let state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let themed = ctx.theme().style(Role::TEXT_INPUT, state);
        ctx.fill_rect(rect, themed.bg);
        if self.focused {
            ctx.stroke_round_rect(rect, themed.fg, 1.0, 0.0);
        }

        // 2) 光标跟随滚动（放在渲染期：编辑只返回 Redraw，不会再 arrange）
        if self.focused {
            self.ensure_caret_visible();
        }

        let line_h = self.line_h.max(1.0);
        let first = ((self.scroll_y / line_h).floor().max(0.0) as usize).min(self.lines.len());
        let visible = (inner.h / line_h).ceil() as usize + 2;
        let content_left = inner.x + self.gutter_w;
        let text_x = content_left - self.scroll_x;
        let text_w = (inner.w - self.gutter_w).max(0.0);

        // 3) 行号槽（画在正文裁剪区之外，避免文字压住数字）
        if self.line_numbers && self.gutter_w > 0.0 {
            let gutter_bg = Color::rgba(0.065, 0.075, 0.095, 1.0);
            let gutter_fg = Color::rgba(0.44, 0.48, 0.56, 1.0);
            ctx.fill_rect(
                Rect::new(inner.x, inner.y, self.gutter_w, inner.h),
                gutter_bg,
            );
            ctx.fill_rect(
                Rect::new(inner.x + self.gutter_w - 1.0, inner.y, 1.0, inner.h),
                Color::rgba(0.18, 0.20, 0.25, 1.0),
            );
            let mut gutter_style = self.style;
            gutter_style.fg = gutter_fg;
            gutter_style.bg = Color::TRANSPARENT;
            gutter_style.underline = false;
            for i in first..(first + visible).min(self.lines.len()) {
                let Some(number) = self.lines[i].number else {
                    continue;
                };
                let y = inner.y + self.line_top(i);
                if y + line_h < inner.y || y > inner.bottom() {
                    continue;
                }
                let label = number.to_string();
                let w = ctx.measure_text(&label, &gutter_style).w;
                let x = inner.x + self.gutter_w - GUTTER_RIGHT_PAD * self.ui_scale - w;
                if x >= inner.x {
                    ctx.draw_text(Pos::new(x, y), &label, &gutter_style);
                }
            }
        }

        // 4) 逐可视行画正文（只画可见范围：长文档也不会遍历全部行去画）
        ctx.push_clip(Rect::new(
            content_left,
            inner.y - 4.0,
            text_w,
            inner.h + 8.0,
        ));
        let text = self.buffer.text();
        for i in first..(first + visible).min(self.lines.len()) {
            let line = self.lines[i];
            let y = inner.y + self.line_top(i);
            if y + line_h < inner.y || y > inner.bottom() {
                continue;
            }
            if line.end > line.start {
                let mut style = self.style;
                style.bg = Color::TRANSPARENT;
                style.underline = false;
                let segment = &text[line.start..line.end];
                let masked;
                let display = if self.password {
                    masked = "*".repeat(segment.chars().count());
                    masked.as_str()
                } else {
                    segment
                };
                if let Some(shape) = self.line_shapes.get(i).and_then(Option::as_ref) {
                    ctx.draw_text_line(
                        Pos::new(text_x, y),
                        display,
                        &style,
                        &shape.runs,
                        shape.direction,
                    );
                } else {
                    ctx.draw_text(Pos::new(text_x, y), display, &style);
                }
            }
        }

        // 5) 选区高亮（画在文字上面、透明叠加，避免遮住墨迹）
        if let Some((sel_start, sel_end)) = self.buffer.selection() {
            for i in first..(first + visible).min(self.lines.len()) {
                let line = self.lines[i];
                let s = sel_start.max(line.start);
                let e = sel_end.min(line.end);
                let y = inner.y + self.line_top(i);
                if y + line_h < inner.y || y > inner.bottom() {
                    continue;
                }
                if s < e {
                    for (x0, x1) in self.selection_spans_for_line(&*ctx, i, s, e) {
                        let left = text_x + x0;
                        let right = text_x + x1;
                        if right <= content_left || left >= inner.right() {
                            continue;
                        }
                        let left = left.max(content_left);
                        let right = right.min(inner.right());
                        if right > left {
                            ctx.fill_rect(
                                Rect::new(left, y, (right - left).max(1.0), line_h),
                                self.selection_color,
                            );
                        }
                    }
                }
                // 选到行尾的换行符：把这一行剩余宽度也高亮，否则看不出"换行被选中"
                if sel_end > line.end && sel_start <= line.end {
                    let x0 = text_x + self.x_in_line(i, line.end);
                    if x0 < inner.right() {
                        ctx.fill_rect(
                            Rect::new(x0, y, inner.right() - x0, line_h),
                            self.selection_color,
                        );
                    }
                }
            }
        }

        // 6) IME 预编辑：画在光标处，带下划线
        let caret_index = self.line_index_of_byte(self.buffer.cursor());
        let caret_y = inner.y + self.line_top(caret_index);
        let mut caret_x = text_x + self.x_in_line(caret_index, self.buffer.cursor());
        if !self.preedit.is_empty() {
            let display = self.preedit_display_text();
            let mut preedit_style = self.style;
            preedit_style.bg = Color::TRANSPARENT;
            preedit_style.underline = false;
            let base_direction = if self.password {
                TextDirection::Ltr
            } else {
                TextDirection::Auto
            };
            let shape = shape_visual_text(&*ctx, &display, &preedit_style, base_direction);
            let preedit_x = preedit_origin_x(caret_x, shape.direction, shape.width);
            if shape.width > 0.0 {
                if shape.runs.is_empty() {
                    ctx.draw_text_directional(
                        Pos::new(preedit_x, caret_y),
                        &display,
                        &preedit_style,
                        shape.direction,
                    );
                } else {
                    ctx.draw_text_runs(
                        Pos::new(preedit_x, caret_y),
                        &display,
                        &preedit_style,
                        &shape.runs,
                    );
                }
                ctx.fill_rect(
                    Rect::new(preedit_x, caret_y + line_h - 2.0, shape.width, 1.5),
                    Color::rgba(0.55, 0.72, 1.0, 1.0),
                );
            }
            caret_x = preedit_after_x(caret_x, shape.direction, shape.width);
        }

        // 7) 光标
        if self.focused && self.caret_visible && caret_x >= content_left && caret_x <= inner.right()
        {
            ctx.fill_rect(
                Rect::new(caret_x, caret_y, CARET_W, line_h),
                self.caret_color,
            );
        }

        // 8) 占位提示（完全空时）
        if text.is_empty() && self.preedit.is_empty() {
            if let Some(hint) = self.placeholder.as_deref() {
                if !hint.is_empty() {
                    ctx.draw_text(
                        Pos::new(text_x, inner.y),
                        hint,
                        &TextStyle::fg(Color::rgba(0.55, 0.58, 0.64, 1.0)),
                    );
                }
            }
        }

        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        let raw = self.buffer.text();
        let logical_lines = y901_ui::logical_line_count(raw);
        // 密码模式：保留换行结构（多行语义仍正确），但每个可见字符都只暴露为 `*`。
        // 绝不能只把 `value` 打码而漏掉 `state("text")` —— 两条出口都会被外部工具读取。
        let text: String = if self.password {
            raw.chars()
                .map(|ch| if ch == '\n' { '\n' } else { '*' })
                .collect()
        } else {
            raw.to_string()
        };
        // **名字与内容分离**：名字来自 `.label(..)`；没设就留空（不再拿内容顶替）。
        Semantics::default()
            .exposed(true)
            .label(self.a11y_label.clone())
            .value(text.clone())
            .action_spec("set_text", y901_ui::InputKind::Text)
            .action("focus")
            .prop("multiline", "true")
            .prop("cursor", self.buffer.cursor().to_string())
            .prop("anchor", self.buffer.anchor().to_string())
            .prop("len", self.buffer.len_bytes().to_string())
            .prop("wrap", self.wrap.to_string())
            .prop("scroll_x", format!("{:.1}", self.scroll_x))
            // **逻辑行数**（按 Unicode 段落分隔符数），不是软换行后的可视行数：
            // 可视行只在 `render` 里算得出来（需要 `TextMetrics`），在没渲染过时
            // 恒为 1 —— 那会让读屏器对一段两行文本报"1 行"。逻辑行数不依赖排版，稳定可读。
            .prop("lines", logical_lines.to_string())
            .prop("focused", self.focused.to_string())
            .state("text", text)
            .state("multiline", true)
            .state("caret", self.buffer.cursor())
            .state("anchor", self.buffer.anchor())
            .disabled(self.disabled)
            .sensitive(self.password)
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if !self.focused {
            return None;
        }
        let index = self.line_index_of_byte(self.buffer.cursor());
        let text_left = self.rect.x + self.padding_scaled(self.ui_scale).left + self.gutter_w;
        let base_x = self.x_in_line(index, self.buffer.cursor());
        let x = text_left + self.preedit_after_in_line(base_x) - self.scroll_x;
        let y = self.rect.y + self.padding_scaled(self.ui_scale).top + self.line_top(index);
        Some(Pos::new(x, y + self.line_h))
    }
}

/// 非 shaped 逻辑行的软换行区间（相对逻辑行起点）。
///
/// ASCII 行保留原来的逐字节快路径：只按下标取宽度，不做任何 Unicode
/// cluster 扫描。含非 ASCII 的行才物化 grapheme cluster 边界，并按 cluster
/// 宽度贪心折行；断点经过共享避头尾 helper，切点最多前后挪一个 cluster。
///
/// 返回该逻辑行的未折行总宽（用于 `max_line_w`），区间写入 `context.ranges`。
struct CellWrapContext {
    width: f32,
    wrap: bool,
    password: bool,
    mask_w: f32,
    ascii_widths: [f32; 128],
    ascii_known: [bool; 128],
    ranges: Vec<std::ops::Range<usize>>,
}

impl CellWrapContext {
    fn new(width: f32, wrap: bool, password: bool, mask_w: f32) -> Self {
        Self {
            width,
            wrap,
            password,
            mask_w,
            ascii_widths: [0.0; 128],
            ascii_known: [false; 128],
            ranges: Vec::new(),
        }
    }
}

fn cell_wrap_ranges(
    logical: &str,
    context: &mut CellWrapContext,
    width_of: &mut impl FnMut(char) -> f32,
) -> f32 {
    let CellWrapContext {
        width,
        wrap,
        password,
        mask_w,
        ascii_widths,
        ascii_known,
        ranges: out,
    } = context;
    let (width, wrap, password, mask_w) = (*width, *wrap, *password, *mask_w);
    out.clear();

    // ---------- ASCII 快路径 ----------
    // 共享禁则表只含非 ASCII 标点，因此纯 ASCII 行不需要 cluster 扫描，
    // 也不会触发避头尾调整。这里保持原逐字节算法与宽度缓存。
    if logical.is_ascii() {
        let mut total = 0.0f32;
        let mut seg_start = 0usize;
        let mut w = 0.0f32;
        let mut last_break: Option<usize> = None;
        let mut since_break_w = 0.0f32;

        for (off, &byte) in logical.as_bytes().iter().enumerate() {
            let cw = if password {
                mask_w
            } else {
                let slot = byte as usize;
                if !ascii_known[slot] {
                    ascii_widths[slot] = width_of(byte as char);
                    ascii_known[slot] = true;
                }
                ascii_widths[slot]
            };
            total += cw;

            if wrap && w + cw > width && off > seg_start {
                let cut = match last_break {
                    Some(b) if b > seg_start && b <= off => b,
                    _ => off,
                };
                out.push(seg_start..cut);
                seg_start = cut;
                w = if last_break == Some(cut) {
                    since_break_w
                } else {
                    0.0
                };
            }

            if byte == b' ' && !password {
                last_break = Some(off + 1);
                since_break_w = 0.0;
            } else {
                since_break_w += cw;
            }
            w += cw;
        }
        out.push(seg_start..logical.len());
        return total;
    }

    // ---------- 非 ASCII：grapheme cluster ----------
    let boundaries = y901_ui::cluster_boundaries(logical);
    let cluster_count = boundaries.len() - 1;
    let break_indices = uax14_cluster_breaks(logical, &boundaries);
    let mut widths = Vec::with_capacity(cluster_count);
    let mut total = 0.0f32;
    for index in 0..cluster_count {
        let cluster = &logical[boundaries[index]..boundaries[index + 1]];
        let mut cw = 0.0f32;
        for ch in cluster.chars() {
            cw += if password {
                mask_w
            } else if ch.is_ascii() {
                let slot = ch as usize;
                if !ascii_known[slot] {
                    ascii_widths[slot] = width_of(ch);
                    ascii_known[slot] = true;
                }
                ascii_widths[slot]
            } else {
                width_of(ch)
            };
        }
        widths.push(cw);
        total += cw;
    }

    if !wrap || cluster_count == 0 {
        out.push(0..logical.len());
        return total;
    }

    let mut line_start = 0usize;
    while line_start < cluster_count {
        let mut fit_end = line_start;
        let mut w = 0.0f32;
        while fit_end < cluster_count {
            let cw = widths[fit_end];
            if w + cw > width && fit_end > line_start {
                break;
            }
            w += cw;
            fit_end += 1;
        }

        let mut cut = fit_end;
        if fit_end < cluster_count {
            if let Some(&candidate) = break_indices
                .iter()
                .take_while(|index| **index <= fit_end)
                .filter(|index| **index > line_start)
                .last()
            {
                cut = candidate;
            }
            cut = y901_ui::wrap::adjust_kinsoku_boundary(
                line_start,
                cut,
                cluster_count,
                |index| {
                    y901_ui::wrap::is_line_start_forbidden(
                        &logical[boundaries[index]..boundaries[index + 1]],
                    )
                },
                |index| {
                    y901_ui::wrap::is_line_end_forbidden(
                        &logical[boundaries[index]..boundaries[index + 1]],
                    )
                },
            );
        }
        // 单 cluster 超宽时上面会强制放入；这里再兜底，保证任何情况下都前进。
        if cut <= line_start {
            cut = line_start + 1;
        }
        out.push(boundaries[line_start]..boundaries[cut]);
        line_start = cut;
    }
    total
}

/// shaped 逻辑行的软换行区间（相对逻辑行起点）。
///
/// 以 grapheme cluster 为最小断点；测量使用调用方提供的 shaped `measure`，
/// 因此 RTL、连字与印度语系重排后的真实推进宽度会参与断行。每行先做局部
/// 指数探测，再只在上界附近二分，避免重扫剩余后缀。
fn max_shaped_fitting_end(
    boundaries: &[usize],
    start: usize,
    limit: usize,
    width: f32,
    measure: &impl Fn(usize, usize) -> f32,
) -> usize {
    debug_assert!(start < limit);
    let mut best = start;
    let mut step = 1usize;
    let bad;
    loop {
        let end = start.saturating_add(step).min(limit);
        if measure(boundaries[start], boundaries[end]) <= width {
            best = end;
            if end == limit {
                return limit;
            }
            let remaining = limit - start;
            step = step.saturating_mul(2).min(remaining);
        } else {
            bad = end;
            break;
        }
    }
    if best == start {
        // 单个字形簇都放不下：强制放一个，保证每轮都有进展。
        return (start + 1).min(limit);
    }
    let mut lo = best;
    let mut hi = bad;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if measure(boundaries[start], boundaries[mid]) <= width {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo.max(start + 1).min(limit)
}

fn shaped_wrap_ranges(
    text: &str,
    width: f32,
    wrap: bool,
    measure: impl Fn(usize, usize) -> f32,
) -> Vec<std::ops::Range<usize>> {
    if text.is_empty() {
        return std::iter::once(0..0).collect();
    }
    if !wrap || !width.is_finite() || width <= 0.0 {
        return std::iter::once(0..text.len()).collect();
    }

    let boundaries = y901_ui::cluster_boundaries(text);
    let cluster_count = boundaries.len() - 1;
    let break_indices = uax14_cluster_breaks(text, &boundaries);
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < cluster_count {
        let start_byte = boundaries[start];
        let fit_end = max_shaped_fitting_end(&boundaries, start, cluster_count, width, &measure);
        if fit_end == cluster_count {
            out.push(start_byte..text.len());
            break;
        }
        let mut end = fit_end;

        // 优先使用 UAX #14 词/字断机会；长 URL 等没有机会时才按簇硬切。
        if let Some(&candidate) = break_indices
            .iter()
            .take_while(|index| **index <= end)
            .filter(|index| **index > start)
            .last()
        {
            end = candidate;
        }

        // shaped 路径同样执行共享避头尾；切点只允许前后挪一个 cluster。
        end = y901_ui::wrap::adjust_kinsoku_boundary(
            start,
            end,
            cluster_count,
            |index| {
                y901_ui::wrap::is_line_start_forbidden(
                    &text[boundaries[index]..boundaries[index + 1]],
                )
            },
            |index| {
                y901_ui::wrap::is_line_end_forbidden(
                    &text[boundaries[index]..boundaries[index + 1]],
                )
            },
        );
        if end <= start {
            end = start + 1;
        }
        out.push(boundaries[start]..boundaries[end]);
        start = end;
    }
    if out.is_empty() {
        out.push(0..text.len());
    }
    out
}

/// 把 UAX #14 的字节机会点映射成簇下标，供 TextArea 的折行器使用。
fn uax14_cluster_breaks(text: &str, boundaries: &[usize]) -> Vec<usize> {
    let mut breaks: Vec<usize> = y901_ui::line_break_opportunities(text)
        .into_iter()
        .map(|offset| {
            boundaries
                .partition_point(|boundary| *boundary <= offset)
                .saturating_sub(1)
        })
        .filter(|index| *index > 0)
        .collect();
    breaks.sort_unstable();
    breaks.dedup();
    breaks
}

/// 是否为**不占格**的组合记号（近似判定：覆盖主要组合区段）。
///
/// 为什么用区段而不是 Unicode 类别表：框架不引入 `unicode-properties` 这类依赖，
/// 而这些区段已经涵盖实战中会遇到的组合记号（拉丁附加、希腊、希伯来点、阿拉伯元音、
/// 天城文/泰文附标、通用组合符号）。误判的代价是"少算一格"，比"多算一格"轻。
fn is_zero_width_mark(ch: char) -> bool {
    matches!(ch as u32,
        0x0300..=0x036F   // Combining Diacritical Marks
        | 0x0483..=0x0489 // Cyrillic 组合
        | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC
        | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x0711 | 0x0730..=0x074A
        | 0x07A6..=0x07B0 | 0x07EB..=0x07F3
        | 0x0816..=0x0819 | 0x081B..=0x0823 | 0x0825..=0x0827 | 0x0829..=0x082D
        | 0x0859..=0x085B | 0x08D3..=0x08E1 | 0x08E3..=0x0903
        | 0x093A..=0x093C | 0x093E..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963
        | 0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09C4 | 0x09C7..=0x09C8
        | 0x09CB..=0x09CD | 0x09D7 | 0x09E2..=0x09E3
        | 0x0A01..=0x0A03 | 0x0A3C | 0x0A3E..=0x0A42 | 0x0A47..=0x0A48
        | 0x0A4B..=0x0A4D | 0x0A51 | 0x0A70..=0x0A71 | 0x0A75
        | 0x0A81..=0x0A83 | 0x0ABC | 0x0ABE..=0x0AC5 | 0x0AC7..=0x0AC9
        | 0x0ACB..=0x0ACD | 0x0AE2..=0x0AE3
        | 0x0B01..=0x0B03 | 0x0B3C | 0x0B3E..=0x0B44 | 0x0B47..=0x0B48
        | 0x0B4B..=0x0B4D | 0x0B56..=0x0B57 | 0x0B62..=0x0B63
        | 0x0BBE..=0x0BC2 | 0x0BC6..=0x0BC8 | 0x0BCA..=0x0BCD | 0x0BD7
        | 0x0C00..=0x0C04 | 0x0C3E..=0x0C44 | 0x0C46..=0x0C48 | 0x0C4A..=0x0C4D
        | 0x0C55..=0x0C56 | 0x0C62..=0x0C63
        | 0x0D00..=0x0D03 | 0x0D3B..=0x0D3C | 0x0D3E..=0x0D44 | 0x0D46..=0x0D48
        | 0x0D4A..=0x0D4D | 0x0D57 | 0x0D62..=0x0D63
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD
        | 0x0F18..=0x0F19 | 0x0F35 | 0x0F37 | 0x0F39 | 0x0F71..=0x0F7E
        | 0x0F80..=0x0F84 | 0x0F86..=0x0F87
        | 0x102B..=0x103E | 0x1056..=0x1059
        | 0x135D..=0x135F
        | 0x1712..=0x1714 | 0x1732..=0x1734 | 0x1752..=0x1753
        | 0x1772..=0x1773 | 0x17B4..=0x17D3
        | 0x180B..=0x180D | 0x1885..=0x1886
        | 0x1A17..=0x1A1B | 0x1AB0..=0x1AFF
        | 0x1B00..=0x1B04 | 0x1B34..=0x1B44
        | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
        | 0x20D0..=0x20F0 // Combining Diacritical Marks for Symbols
        | 0x2CEF..=0x2CF1 | 0x2D7F | 0x2DE0..=0x2DFF
        | 0xA66F..=0xA672 | 0xA674..=0xA67D | 0xA69E..=0xA69F
        | 0xA6F0..=0xA6F1 | 0xA802 | 0xA806 | 0xA80B | 0xA823..=0xA827
        | 0xFE00..=0xFE0F // Variation Selectors
        | 0xFE20..=0xFE2F // Combining Half Marks
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::tree::TabRoute;
    use y901_ui::{MouseButton, ShapedLineMetrics, TextCaret, UiTree};

    /// 等宽度量：ASCII 8px、CJK 16px、行高 16px（与 TextInput 的测试口径一致）。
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

    /// 比例字体：确认 ASCII 宽度缓存不会把不同字形错误合并成同一格。
    struct Proportional;

    impl TextMetrics for Proportional {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            let mut w = 0.0;
            for ch in text.chars() {
                w += match ch {
                    'i' => 4.0,
                    'W' => 16.0,
                    _ => 8.0,
                };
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

    fn mount(widget: &mut TextArea, w: f32, h: f32) {
        let mut cache = LayoutCache::new();
        widget.measure(&Mono, Constraints::loose(Size::new(w, h)), &mut cache);
        widget.arrange(Rect::new(0.0, 0.0, w, h), &Mono, &mut cache);
    }

    fn ctx() -> EventCtx {
        EventCtx::new(None, Size::new(240.0, 120.0))
    }

    fn key(area: &mut TextArea, k: Key) -> EventResult {
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: k,
                modifiers: Modifiers::default(),
            },
        )
    }

    fn shift_key(area: &mut TextArea, k: Key) -> EventResult {
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: k,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        )
    }

    fn ctrl_key(area: &mut TextArea, k: Key) -> EventResult {
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: k,
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        )
    }

    fn ctrl_shift_key(area: &mut TextArea, k: Key) -> EventResult {
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: k,
                modifiers: Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                },
            },
        )
    }

    fn focus(area: &mut TextArea) {
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Focus(true));
    }

    #[test]
    fn empty_area_has_one_visual_line() {
        let mut area = TextArea::new("a");
        mount(&mut area, 240.0, 100.0);
        assert_eq!(area.visual_line_count(), 1);
    }

    #[test]
    fn long_line_soft_wraps_by_width() {
        let mut area = TextArea::new("a").with_text("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"); // 32 chars * 8px
                                                                                         // inner_w = 240 - 16 = 224 → 224/8 = 28 字符/行 → 32 字符要 2 行
        mount(&mut area, 240.0, 100.0);
        assert_eq!(
            area.visual_line_count(),
            2,
            "32 个 8px 字符在 224px 内应换行"
        );
    }

    #[test]
    fn soft_wrap_boundary_belongs_to_next_line_but_newline_belongs_to_previous() {
        let mut soft = TextArea::new("soft").with_text("abcdef");
        mount(&mut soft, 40.0, 100.0); // inner_w=24px，3 字符/行
        assert!(soft.lines.len() >= 2, "前置：文本必须发生软换行");
        let boundary = soft.lines[0].end;
        assert_eq!(soft.lines[1].start, boundary);
        assert_eq!(
            soft.line_index_of_byte(boundary),
            1,
            "软换行边界必须属于下一行起点"
        );

        let mut explicit = TextArea::new("newline").with_text("ab\ncd");
        mount(&mut explicit, 240.0, 100.0);
        let line_end = explicit.lines[0].end;
        assert_eq!(
            explicit.line_index_of_byte(line_end),
            0,
            "显式换行符仍归上一行"
        );
        assert_eq!(explicit.line_index_of_byte(line_end + 1), 1);
    }

    #[test]
    fn ascii_width_cache_keeps_proportional_glyph_widths_distinct() {
        let mut area = TextArea::new("a").with_text("iiiiWWWW");
        let mut cache = LayoutCache::new();
        area.measure(
            &Proportional,
            Constraints::loose(Size::new(56.0, 100.0)),
            &mut cache,
        );
        area.arrange(Rect::new(0.0, 0.0, 56.0, 100.0), &Proportional, &mut cache);
        // inner_w = 56 - 16 = 40：iiii(16)+W(16)=32 放得下；
        // 第二个 W 到 48 超宽，随后两个 W 再折成第三行。
        assert_eq!(
            area.visual_line_count(),
            3,
            "缓存必须按字符区分宽度，不能把 i 的 4px 套到 W 的 16px 上"
        );
    }

    #[test]
    fn word_wrap_keeps_segment_widths_without_rescan() {
        let mut area = TextArea::new("a").with_text("iiii WWWW iiii WWWW");
        let mut cache = LayoutCache::new();
        area.measure(
            &Proportional,
            Constraints::loose(Size::new(56.0, 100.0)),
            &mut cache,
        );
        area.arrange(Rect::new(0.0, 0.0, 56.0, 100.0), &Proportional, &mut cache);

        let starts: Vec<usize> = area.lines.iter().map(|line| line.start).collect();
        let ends: Vec<usize> = area.lines.iter().map(|line| line.end).collect();
        assert_eq!(starts, [0, 5, 7, 10, 15, 17]);
        assert_eq!(ends, [5, 7, 10, 15, 17, 19]);
    }

    fn cell_line_texts<'a>(area: &TextArea, text: &'a str) -> Vec<&'a str> {
        area.lines
            .iter()
            .map(|line| &text[line.start..line.end])
            .collect()
    }

    fn assert_no_kinsoku_edges(area: &TextArea, text: &str) {
        let lines = cell_line_texts(area, text);
        assert!(
            lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line)),
            "cell 路径行首不得是收尾标点：{lines:?}"
        );
        assert!(
            lines
                .iter()
                .all(|line| !y901_ui::wrap::line_ends_forbidden(line)),
            "cell 路径行尾不得是开启标点：{lines:?}"
        );
        assert_eq!(lines.concat(), text, "cell 路径软换行必须无损覆盖原文");
    }

    fn cell_width(ch: char) -> f32 {
        if (ch as u32) >= 0x2E80 {
            16.0
        } else {
            8.0
        }
    }

    #[test]
    fn cell_wrap_keeps_closing_punctuation_off_line_start() {
        let text = "中文，中文";
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 32.0, 100.0);
        assert_no_kinsoku_edges(&area, text);

        area.relayout_cells(cell_width);
        assert_no_kinsoku_edges(&area, text);
    }

    #[test]
    fn cell_wrap_keeps_opening_punctuation_off_line_end() {
        let text = "中《文";
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 32.0, 100.0);
        assert_no_kinsoku_edges(&area, text);

        area.relayout_cells(cell_width);
        assert_no_kinsoku_edges(&area, text);
    }

    #[test]
    fn cell_wrap_keeps_grapheme_clusters_whole() {
        for (text, cluster) in [
            ("e\u{301}x", "e\u{301}"),
            (
                "👨\u{200D}👩\u{200D}👧\u{200D}👦x",
                "👨\u{200D}👩\u{200D}👧\u{200D}👦",
            ),
        ] {
            let mut area = TextArea::new("a").with_text(text);
            // inner_w = 24 - 16 = 8；cluster 本身超宽，也必须整体前进。
            mount(&mut area, 24.0, 100.0);
            let lines = cell_line_texts(&area, text);
            assert_eq!(
                lines.first().copied(),
                Some(cluster),
                "cluster 被拆开了：{lines:?}"
            );
            assert_eq!(lines.concat(), text);

            area.relayout_cells(cell_width);
            let lines = cell_line_texts(&area, text);
            assert_eq!(
                lines.first().copied(),
                Some(cluster),
                "事件阶段 cell 路径拆开了 cluster：{lines:?}"
            );
            assert_eq!(lines.concat(), text);
        }
    }

    #[test]
    fn shaped_wrap_kinsoku_avoids_forbidden_line_edges() {
        for (text, width) in [("中文，中文", 16.0), ("中《文", 16.0), ("「你好」", 16.0)]
        {
            let ranges = shaped_wrap_ranges(text, width, true, |start, end| {
                text[start..end].chars().count() as f32 * 8.0
            });
            assert!(!ranges.is_empty());
            let lines: Vec<&str> = ranges.iter().map(|range| &text[range.clone()]).collect();
            assert!(
                lines.iter().all(|line| {
                    !y901_ui::wrap::line_starts_forbidden(line)
                        && !y901_ui::wrap::line_ends_forbidden(line)
                }),
                "{text:?} 的 shaped 切点违反禁则：{lines:?}"
            );
            assert_eq!(lines.concat(), text, "软换行区间必须无损覆盖原文");
        }
    }

    #[test]
    fn shaped_wrap_kinsoku_keeps_grapheme_cluster_whole() {
        let text = "e\u{301}x";
        let ranges = shaped_wrap_ranges(text, 10.0, true, |start, end| {
            text[start..end].chars().count() as f32 * 10.0
        });
        let lines: Vec<&str> = ranges.iter().map(|range| &text[range.clone()]).collect();
        assert_eq!(lines, vec!["e\u{301}", "x"]);
    }

    #[test]
    fn shaped_wrap_work_scales_near_linearly_for_long_narrow_text() {
        fn layout_work(text: &str) -> usize {
            let metrics = CountingShaped::new(8.0, 8.0);
            let mut area = TextArea::new("a").with_text(text);
            let mut cache = LayoutCache::new();
            area.measure(
                &metrics,
                Constraints::loose(Size::new(32.0, 400.0)),
                &mut cache,
            );
            area.arrange(Rect::new(0.0, 0.0, 32.0, 400.0), &metrics, &mut cache);

            let covered: String = area
                .lines
                .iter()
                .map(|line| &text[line.start..line.end])
                .collect();
            assert_eq!(covered, text, "shaped 软换行必须无损覆盖原文");
            metrics.total_work()
        }

        let small = "x".repeat(128);
        let large = "x".repeat(256);
        let small_work = layout_work(&small);
        let large_work = layout_work(&large);
        assert!(
            large_work <= small_work * 3,
            "窄宽长文本的测量工作量应近似线性增长，不能按行重扫剩余后缀：\
             small={small_work}, large={large_work}"
        );
    }

    #[test]
    fn shaped_wrap_shapes_one_line_probe_and_one_run_per_visual_line() {
        let metrics = CountingShaped::new(8.0, 8.0);
        let text = "x".repeat(1_024);
        let mut area = TextArea::new("a").with_text(&text).wrap(true);
        mount_with(&mut area, &metrics, 80.0, 100.0);

        let calls = metrics.shaped_calls.get();
        assert!(
            calls <= area.visual_line_count() + 2,
            "软换行不应为每个候选前缀重新 shape：calls={calls}, lines={}",
            area.visual_line_count()
        );
    }

    #[test]
    fn shaped_width_takes_priority_over_measure_text_when_wrapping() {
        let text = "abcdef";
        let metrics = CountingShaped::new(8.0, 64.0);
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &metrics, 32.0, 100.0);
        assert_eq!(
            cell_line_texts(&area, text),
            ["ab", "cd", "ef"],
            "shaped 路径必须按 shaped 推进宽度折行，不能采用 measure_text 的宽度"
        );
    }

    #[test]
    fn full_directional_shaping_drives_latin_wrap_and_hit_testing() {
        struct FullOnly;

        impl TextMetrics for FullOnly {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 90.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                Some(ShapedLineLayout {
                    width: text.chars().count() as f32 * 8.0,
                    carets: (0..=text.len())
                        .map(|offset| TextCaret {
                            offset,
                            x: offset as f32 * 8.0,
                        })
                        .collect(),
                    glyphs: Vec::new(),
                })
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let text = "aaaa bbbb";
        let mut area = TextArea::new("full").with_text(text).wrap(true);
        mount_with(&mut area, &FullOnly, 56.0, 72.0);

        assert_eq!(
            area.visual_line_count(),
            2,
            "40px 内容宽应让 8px 字形折成两行"
        );
        assert!(
            area.line_shapes.iter().all(Option::is_some),
            "完整方向化 shaping 必须为每条可视行留下行盒"
        );
        assert_eq!(
            area.line_shapes[0].as_ref().map(|shape| shape.direction),
            Some(TextDirection::Ltr)
        );
        assert_eq!(area.x_in_line(0, 2), 16.0);
        assert_eq!(area.byte_of_line_x(0, 16.0), 2);
        let lines = cell_line_texts(&area, text);
        assert_eq!(lines.concat(), text, "折行必须无损覆盖原文");
    }

    #[test]
    fn same_frame_approximate_relayout_keeps_rtl_runs() {
        let mut area = TextArea::new("rtl.approx").with_text("אבג");
        mount(&mut area, 240.0, 100.0);
        area.relayout_cells(cell_width);

        let shape = area.line_shapes[0]
            .as_ref()
            .expect("事件阶段近似也必须留下方向化行盒");
        assert_eq!(shape.direction, TextDirection::Rtl);
        assert_eq!(shape.runs[0].direction, TextDirection::Rtl);
        assert_eq!(area.x_in_line(0, 0), 24.0);
        assert_eq!(area.x_in_line(0, area.text().len()), 0.0);
    }

    #[test]
    fn mixed_bidi_selection_returns_multiple_rects_in_text_area() {
        struct DirectionalMono;

        impl TextMetrics for DirectionalMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                let width = text.chars().count() as f32 * 8.0;
                let carets = y901_ui::cluster_boundaries(text)
                    .into_iter()
                    .enumerate()
                    .map(|(index, offset)| TextCaret {
                        offset,
                        x: if direction == TextDirection::Rtl {
                            width - index as f32 * 8.0
                        } else {
                            index as f32 * 8.0
                        },
                    })
                    .collect();
                Some(ShapedLineLayout {
                    width,
                    carets,
                    glyphs: Vec::new(),
                })
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let text = "aאבb";
        let metrics = DirectionalMono;
        let mut area = TextArea::new("selection").with_text(text);
        mount_with(&mut area, &metrics, 240.0, 100.0);
        assert!(!area.line_shapes[0]
            .as_ref()
            .expect("应留下 shaped 行盒")
            .runs
            .is_empty());

        let spans = area.selection_spans_for_line(&metrics, 0, 0, 3);
        assert_eq!(spans.len(), 2, "混合 bidi 选区必须返回两个视觉区间");
        assert!((spans[0].0 - 0.0).abs() < 0.01);
        assert!((spans[0].1 - 8.0).abs() < 0.01);
        assert!((spans[1].0 - 16.0).abs() < 0.01);
        assert!((spans[1].1 - 24.0).abs() < 0.01);
    }

    #[test]
    fn shaped_text_area_applies_kinsoku_ranges() {
        let text = "中文，中文";
        let mut area = TextArea::new("a").with_text(text);
        // inner_w = 32 - 16 = 16，恰好两格；逗号不能落在下一行行首。
        mount_with(&mut area, &RtlShaped, 32.0, 100.0);
        let lines: Vec<&str> = area
            .lines
            .iter()
            .map(|line| &text[line.start..line.end])
            .collect();
        assert!(lines.len() >= 2, "前置：文本应发生软换行");
        assert!(
            lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line)),
            "TextArea shaped 行首不得是收尾标点：{lines:?}"
        );
        assert_eq!(lines.concat(), text);
        assert!(
            area.line_shapes.iter().all(Option::is_some),
            "每段都应由真实 shaped_line 结果驱动：{:?}",
            area.line_shapes
        );
    }

    #[test]
    fn newline_creates_visual_line() {
        let mut area = TextArea::new("a").with_text("ab\ncd");
        mount(&mut area, 240.0, 100.0);
        assert_eq!(area.visual_line_count(), 2);
    }

    #[test]
    fn unicode_paragraph_separators_create_numbered_visual_lines() {
        let text = "ab\r\ncd\u{2028}ef\u{2029}gh";
        let mut area = TextArea::new("a").with_text(text).line_numbers(true);
        mount(&mut area, 240.0, 100.0);

        assert_eq!(area.visual_line_count(), 4);
        assert_eq!(
            area.lines
                .iter()
                .map(|line| line.number)
                .collect::<Vec<_>>(),
            vec![Some(1), Some(2), Some(3), Some(4)],
            "CRLF、U+2028、U+2029 都必须开启新的逻辑行"
        );
        assert_eq!(
            area.lines
                .iter()
                .map(|line| &text[line.start..line.end])
                .collect::<Vec<_>>()
                .concat(),
            "abcdefgh",
            "分隔符不能进入正文行，也不能吞掉相邻文字"
        );

        area.buffer.set_cursor(10);
        focus(&mut area);
        key(&mut area, Key::Home);
        assert_eq!(area.cursor(), 9, "Home 只到 U+2028 之后的当前行行首");
        key(&mut area, Key::End);
        assert_eq!(area.cursor(), 11, "End 只到下一个段落分隔符之前");
    }

    #[test]
    fn shaped_wrap_uses_uax14_break_after_hyphen() {
        let text = "alpha-beta";
        let metrics = CountingShaped::new(8.0, 8.0);
        let mut area = TextArea::new("a").with_text(text).wrap(true);
        // 控件左右 padding 各 8px：72px 外框给出 56px 正文宽度。
        mount_with(&mut area, &metrics, 72.0, 100.0);

        assert_eq!(
            cell_line_texts(&area, text),
            ["alpha-", "beta"],
            "UAX #14 允许在连字符后断行；不可退化成 hard cut 的 alpha-b / eta"
        );
    }

    #[test]
    fn empty_lines_are_clickable() {
        let mut area = TextArea::new("a").with_text("a\n\nb");
        mount(&mut area, 240.0, 100.0);
        assert_eq!(area.visual_line_count(), 3, "空行也必须占一条可视行");
    }

    #[test]
    fn down_moves_to_next_visual_line_and_keeps_goal_column() {
        let mut area = TextArea::new("a").with_text("abcdefghij\nklmnopqrst");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        // 光标放到第一行第 5 个字符
        area.buffer.set_cursor(5);
        key(&mut area, Key::Down);
        assert_eq!(area.cursor(), 5 + 11, "应落在第二行同一列（跨过换行符）");
        // 最后一行再按 ↓：退化到全文末尾（主流编辑器行为）
        key(&mut area, Key::Down);
        assert_eq!(area.cursor(), area.text().len());
    }

    #[test]
    fn up_at_first_line_stays() {
        let mut area = TextArea::new("a").with_text("abc\ndef");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(2);
        key(&mut area, Key::Up);
        assert_eq!(area.cursor(), 0, "第一行按 ↑ 应回到全文开头而不是原地");
    }

    #[test]
    fn page_keys_move_and_extend_by_visible_page() {
        let mut area = TextArea::new("a").with_text("0\n1\n2\n3\n4\n5\n6\n7");
        // 高 40 - 上下 padding 8 = 32；行高 16 → 一页正好 2 行。
        mount(&mut area, 240.0, 40.0);
        focus(&mut area);
        area.buffer.set_cursor(0);

        key(&mut area, Key::PageDown);
        assert_eq!(area.cursor(), 4, "PageDown 应前进一屏（第 3 行行首）");
        key(&mut area, Key::PageDown);
        assert_eq!(area.cursor(), 8, "PageDown 再前进一屏（第 5 行行首）");
        key(&mut area, Key::PageUp);
        assert_eq!(area.cursor(), 4, "PageUp 应退回一屏");

        area.buffer.set_cursor(0);
        shift_key(&mut area, Key::PageDown);
        assert_eq!(
            area.selection(),
            Some((0, 4)),
            "Shift+PageDown 必须从锚点扩展一屏选区"
        );

        area.buffer.set_cursor(area.text().len());
        key(&mut area, Key::PageDown);
        assert_eq!(
            area.cursor(),
            area.text().len(),
            "末行 PageDown 必须钳在文末"
        );
    }

    #[test]
    fn ctrl_home_end_jump_to_document_bounds() {
        let mut area = TextArea::new("a").with_text("abc\ndef");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(2);

        ctrl_key(&mut area, Key::End);
        assert_eq!(area.cursor(), 7, "Ctrl+End 应跳到全文末尾");
        ctrl_key(&mut area, Key::Home);
        assert_eq!(area.cursor(), 0, "Ctrl+Home 应跳到全文开头");

        area.buffer.set_cursor(2);
        ctrl_shift_key(&mut area, Key::End);
        assert_eq!(area.selection(), Some((2, 7)), "Ctrl+Shift+End 应扩展选区");
        ctrl_shift_key(&mut area, Key::Home);
        assert_eq!(
            area.selection(),
            Some((0, 2)),
            "Ctrl+Shift+Home 应保留锚点、把光标移到文首"
        );
        ctrl_key(&mut area, Key::Home);
        assert_eq!(area.selection(), None, "Ctrl+Home 应折叠选区到文首");
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn ctrl_backspace_and_delete_remove_adjacent_words() {
        let mut area = TextArea::new("a").with_text("alpha beta  gamma");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        assert_eq!(ctrl_key(&mut area, Key::Backspace), EventResult::Redraw);
        assert_eq!(area.text(), "alpha beta  ");
        assert_eq!(area.cursor(), 12);

        area.buffer.set_cursor(0);
        assert_eq!(ctrl_key(&mut area, Key::Delete), EventResult::Redraw);
        assert_eq!(area.text(), "beta  ");
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn ctrl_tab_escapes_a_single_tab_indenting_text_area() {
        let mut tree = UiTree::new(Box::new(TextArea::new("editor").tab_indents(true)));
        tree.layout(Size::new(240.0, 120.0), &Mono);
        assert!(tree.set_focus(Some("editor".to_string())).is_ok());

        // 普通 Tab 交给控件自己缩进；Ctrl+Tab 永远按焦点遍历判定。
        assert_eq!(tree.tab_route(false, false, 0), TabRoute::Widget);
        assert_eq!(
            tree.tab_route(false, true, 0),
            TabRoute::Leave,
            "单一 wants_tab 控件不能成为键盘陷阱"
        );
        assert_eq!(tree.tab_route(true, true, 0), TabRoute::Leave);
    }

    #[test]
    fn enter_inserts_newline() {
        let mut area = TextArea::new("a").with_text("ab");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        key(&mut area, Key::Enter);
        assert_eq!(area.text(), "ab\n");
        // 编辑阶段没有度量，重排发生在 render；测试里直接调内部方法验证同一逻辑。
        area.relayout(&Mono);
        assert_eq!(area.visual_line_count(), 2, "换行后应变成两条可视行");
    }

    #[test]
    fn auto_indent_copies_spaces_and_tabs_on_enter() {
        let mut area = TextArea::new("a")
            .with_text("    \tif ready {")
            .auto_indent(true);
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        key(&mut area, Key::Enter);
        assert_eq!(area.text(), "    \tif ready {\n    \t");
        assert_eq!(area.cursor(), area.text().len());
    }

    #[test]
    fn auto_indent_is_off_by_default() {
        let mut area = TextArea::new("a").with_text("    indented");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        key(&mut area, Key::Enter);
        assert_eq!(
            area.text(),
            "    indented\n",
            "默认行为必须保持朴素换行，否则既有应用会被静默改变"
        );
    }

    #[test]
    fn click_after_enter_before_render_uses_the_new_line_table() {
        let mut area = TextArea::new("a").with_text("ab");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        key(&mut area, Key::Enter); // 文本/光标已更新，但还来不及 render
        assert_eq!(area.text(), "ab\n");

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            area.cursor(),
            3,
            "同一帧内编辑后点击第二行，必须按新行表落到 '\\n' 之后"
        );
        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            !area.cached_relayout,
            "缓存格宽只用于事件间过渡，下一次渲染必须用真实度量校准"
        );
    }

    #[test]
    fn backspace_at_line_start_merges_lines() {
        let mut area = TextArea::new("a").with_text("ab\ncd");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(3); // 第二行行首
        key(&mut area, Key::Backspace);
        assert_eq!(area.text(), "abcd");
        assert_eq!(area.cursor(), 2);
    }

    #[test]
    fn selection_across_lines_reports_range() {
        let mut area = TextArea::new("a").with_text("abc\ndef");
        mount(&mut area, 240.0, 100.0);
        area.buffer.set_selection(1, 5); // "bc\nd"
        assert_eq!(area.selection(), Some((1, 5)));
        assert_eq!(area.buffer.selected_text(), Some("bc\nd"));
    }

    #[test]
    fn typing_appends_and_bumps_revision() {
        let mut area = TextArea::new("a");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let before = area.revision();
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Text("你好".into()));
        assert_eq!(area.text(), "你好");
        assert!(area.revision() > before, "编辑必须 bump revision");
    }

    #[test]
    fn preedit_does_not_enter_buffer() {
        let mut area = TextArea::new("a");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("nihao".into()));
        assert_eq!(area.text(), "", "预编辑串不能写进缓冲区");
        assert_eq!(area.preedit(), "nihao");
        area.event(&mut c, &UiEvent::Text("你好".into()));
        assert_eq!(area.text(), "你好");
        assert!(area.preedit().is_empty(), "提交后必须清空预编辑串");
    }

    #[test]
    fn composing_preedit_blocks_ctrl_word_deletion() {
        let mut area = TextArea::new("ime.word").with_text("alpha beta");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(6);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("ni".into()));
        let revision = area.revision();
        let undo_depth = area.buffer.undo_depth();

        assert_eq!(ctrl_key(&mut area, Key::Backspace), EventResult::Handled);
        assert_eq!(ctrl_key(&mut area, Key::Delete), EventResult::Handled);

        assert_eq!(area.text(), "alpha beta", "组字中不得删除已提交正文");
        assert_eq!(area.cursor(), 6);
        assert_eq!(area.preedit(), "ni", "按键不得吞掉正在组合的预编辑串");
        assert_eq!(area.revision(), revision);
        assert_eq!(area.buffer.undo_depth(), undo_depth);
    }

    #[test]
    fn ime_preedit_shapes_full_rtl_run_and_moves_anchor() {
        let mut area = TextArea::new("ime.rtl").with_text("x");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("אב".into()));

        let anchor = area.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert!(
            anchor.x.abs() < 0.01,
            "RTL preedit 的锚点应在完整串的视觉末端，实际 {}",
            anchor.x
        );

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.texts.iter().any(|text| text == "אב"),
            "完整 RTL preedit 应作为一个视觉 run 绘制：{:?}",
            rec.texts
        );
        assert!(
            rec.origins
                .iter()
                .zip(rec.texts.iter())
                .any(|(origin, text)| text == "אב" && origin.x.abs() < 0.01),
            "RTL preedit 应从完整串的视觉左端绘制：{:?}/{:?}",
            rec.texts,
            rec.origins
        );
        assert!(
            rec.fills.iter().any(|rect| (rect.w - 16.0).abs() < 0.01),
            "下划线宽度必须基于完整 preedit：{:?}",
            rec.fills
        );
        assert!(
            !rec.texts.iter().any(|text| text == "א" || text == "ב"),
            "preedit 不能逐字符重排：{:?}",
            rec.texts
        );
    }

    #[test]
    fn empty_text_commit_only_clears_preedit() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let mut area = TextArea::new("a")
            .with_text("已有")
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("ni".into()));
        assert_eq!(area.preedit(), "ni");
        let before = area.revision();

        let result = area.event(&mut c, &UiEvent::Text(String::new()));
        assert_eq!(result, EventResult::Redraw, "清掉可见预编辑需要重绘");
        assert_eq!(area.text(), "已有", "空提交不得改动正文");
        assert_eq!(area.revision(), before, "空提交不得让 revision 增长");
        assert_eq!(calls.get(), 0, "空提交不得触发 on_change");
        assert!(area.preedit().is_empty(), "空提交必须清掉预编辑串");

        let result = area.event(&mut c, &UiEvent::Text(String::new()));
        assert_eq!(
            result,
            EventResult::Ignored,
            "无预编辑的空提交必须是无副作用 no-op"
        );
        assert_eq!(area.text(), "已有");
        assert_eq!(area.revision(), before);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn copy_and_paste_use_injected_clipboard() {
        let mut area = TextArea::new("a")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        area.set_text("hello");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_selection(1, 4); // "ell"
        let mut c = ctx();
        // Ctrl+C
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('c'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        area.buffer.set_cursor(5);
        // Ctrl+V
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('v'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(area.text(), "helloell");
    }

    #[test]
    fn cut_copies_selection_deletes_it_and_undo_restores_it() {
        let mut area = TextArea::new("a")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        area.set_text("hello\nworld");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_selection(0, 5); // "hello"

        let result = ctrl_key(&mut area, Key::Char('x'));
        assert!(result.needs_redraw(), "有选区时 Ctrl+X 应重画");
        assert_eq!(area.text(), "\nworld");
        assert_eq!(area.clipboard.get().as_deref(), Some("hello"));
        assert_eq!(area.buffer.undo_depth(), 1, "Ctrl+X 必须记录一次撤销");

        let result = ctrl_key(&mut area, Key::Char('z'));
        assert!(result.needs_redraw(), "Ctrl+Z 应恢复被剪切的正文");
        assert_eq!(area.text(), "hello\nworld");
        assert_eq!(area.buffer.undo_depth(), 0);
        assert!(area.buffer.can_redo(), "撤销剪切后应可重做");
    }

    #[test]
    fn disabled_area_ignores_events() {
        let mut area = TextArea::new("a").disabled(true);
        mount(&mut area, 240.0, 100.0);
        let mut c = ctx();
        let r = area.event(&mut c, &UiEvent::Text("x".into()));
        assert!(matches!(r, EventResult::Ignored));
        assert_eq!(area.text(), "");
    }

    #[test]
    fn click_places_caret_on_clicked_line() {
        let mut area = TextArea::new("a").with_text("abc\ndef");
        mount(&mut area, 240.0, 100.0);
        // 第二行行首：x 取 inner.x（= padding.left 8），y 取第二行中部
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.cursor(), 4, "点第二行行首应落在 'd' 之前");
    }

    #[test]
    fn shift_click_extends_selection_without_seeding_double_click() {
        let mut area = TextArea::new("a").with_text("abcdef");
        mount(&mut area, 240.0, 100.0);

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(area.cursor(), 0);
        assert_eq!(area.selection(), None);

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(32.0, 12.0),
                button: MouseButton::Left,
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            },
        );
        assert_eq!(area.buffer.anchor(), 0);
        assert_eq!(area.cursor(), 3);
        assert_eq!(area.selection(), Some((0, 3)));
        assert_eq!(area.buffer.selected_text(), Some("abc"));
        assert!(
            area.last_click.is_none(),
            "Shift+点击不得作为下一次双击选词的起点"
        );
    }

    #[test]
    fn line_number_gutter_offsets_text_hit_testing() {
        let mut area = TextArea::new("a").with_text("abcdef").line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let gutter = area.line_number_gutter_width();
        assert!(gutter > 0.0, "开启行号后必须预留槽宽");

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0 + gutter + 16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            area.cursor(),
            2,
            "命中必须扣掉行号槽宽度，否则会整体左移两格"
        );
    }

    #[test]
    fn clicking_the_gutter_selects_the_complete_last_line() {
        let mut area = TextArea::new("a").with_text("abc\ndef").line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let gutter = area.line_number_gutter_width();
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.selection(), Some((4, 7)));
        assert_eq!(area.buffer.selected_text(), Some("def"));
        assert_eq!(area.cursor(), 7, "末行没有实际换行符，不能造出越界选区");
    }

    #[test]
    fn clicking_padding_before_gutter_still_targets_the_visual_line_start() {
        let mut area = TextArea::new("a").with_text("abc\ndef").line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(4.0, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.selection(), None, "行号槽左侧内边距不算行号命中");
        assert_eq!(area.cursor(), 4, "内边距点击仍应落到该行行首");
    }

    #[test]
    fn line_number_click_includes_the_trailing_newline() {
        let mut area = TextArea::new("a")
            .with_text("abc\ndef\nghi")
            .line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let gutter = area.line_number_gutter_width();
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.selection(), Some((4, 8)), "整行选择必须包含行尾换行符");
        assert_eq!(area.buffer.selected_text(), Some("def\n"));
    }

    #[test]
    fn line_number_click_on_soft_wrap_selects_the_whole_logical_line() {
        let mut area = TextArea::new("a")
            .with_text("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nbb")
            .line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        assert_eq!(area.visual_line_count(), 3, "首行应折成两条可视行");
        assert_eq!(area.lines[1].number, None, "第二条是续行");
        let gutter = area.line_number_gutter_width();
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            area.selection(),
            Some((0, 33)),
            "点续行也必须选中完整逻辑行（32 个字符 + 换行）"
        );
    }

    #[test]
    fn dragging_line_numbers_selects_complete_lines_in_both_directions() {
        let mut area = TextArea::new("a")
            .with_text("aa\nbb\ncc\ndd")
            .line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let gutter = area.line_number_gutter_width();
        let mut c = ctx();

        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 16.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.selection(), Some((3, 6)), "第二行整行应含换行");

        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 32.0 + 8.0),
            },
        );
        assert_eq!(area.selection(), Some((3, 9)), "拖到第三行应扩至整行尾");

        // 指针进入正文区域后仍保持行号拖拽模式，不退回逐字符选择。
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(8.0 + gutter + 40.0, 4.0 + 48.0 + 8.0),
            },
        );
        assert_eq!(area.selection(), Some((3, 11)));
        assert_eq!(area.buffer.selected_text(), Some("bb\ncc\ndd"));
        area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(8.0 + gutter + 40.0, 4.0 + 48.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 48.0 + 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(8.0 + gutter * 0.5, 4.0 + 16.0 + 8.0),
            },
        );
        assert_eq!(
            area.selection(),
            Some((3, 11)),
            "向上拖拽必须同时纳入锚点行内容"
        );
    }

    #[test]
    fn double_clicking_a_line_number_keeps_the_whole_line_selection() {
        let mut area = TextArea::new("a")
            .with_text("hello world\nnext")
            .line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let gutter = area.line_number_gutter_width();
        let click = Pos::new(8.0 + gutter * 0.5, 12.0);
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: click,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: click,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.selection(), Some((0, 12)));
        assert_eq!(area.buffer.selected_text(), Some("hello world\n"));
    }

    #[test]
    fn line_numbers_draw_only_on_logical_line_starts() {
        let mut area = TextArea::new("a")
            .with_text("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        assert_eq!(
            area.visual_line_count(),
            2,
            "行号槽会压缩正文宽度，32 个 8px 字符仍应折成两行"
        );
        assert_eq!(area.lines[0].number, Some(1));
        assert_eq!(area.lines[1].number, None, "软换行的续行不能重复编号");

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert_eq!(
            rec.texts.iter().filter(|t| t.as_str() == "1").count(),
            1,
            "两段可视行只能画出一个逻辑行号"
        );
        let number_at = rec
            .texts
            .iter()
            .position(|t| t == "1")
            .expect("应画出逻辑行号");
        let text_at = rec
            .texts
            .iter()
            .position(|t| t.starts_with('a'))
            .expect("应画出正文");
        assert!(
            rec.origins[number_at].x < rec.origins[text_at].x,
            "行号必须画在正文左侧"
        );
        assert!(
            rec.origins[text_at].x >= area.line_number_gutter_width(),
            "正文原点必须让出行号槽"
        );
    }

    #[test]
    fn line_number_gutter_grows_when_digit_count_increases() {
        let mut area = TextArea::new("a").with_text("x").line_numbers(true);
        mount(&mut area, 240.0, 100.0);
        let one_digit = area.line_number_gutter_width();
        area.set_text(format!("{}x", "x\n".repeat(99)));
        area.relayout(&Mono);
        assert!(
            area.line_number_gutter_width() > one_digit,
            "100 行需要三位数，槽宽必须增长"
        );
    }

    #[test]
    fn caret_scrolls_into_view_when_moving_down() {
        let mut area = TextArea::new("a").with_text("1\n2\n3\n4\n5\n6\n7\n8\n9\n10");
        // 高度只够 2.5 行：inner_h = 48 - 8 = 40
        mount(&mut area, 240.0, 48.0);
        focus(&mut area);
        // 回到开头：此时不该有滚动
        area.buffer.set_cursor(0);
        area.ensure_caret_visible();
        assert_eq!(area.scroll_y(), 0.0);
        // 把光标放到末尾：必须滚到能看见最后一行
        area.buffer.set_cursor(area.text().len());
        area.ensure_caret_visible();
        assert!(
            area.scroll_y() > 0.0,
            "光标在最后一行时必须滚动，scroll_y={}",
            area.scroll_y()
        );
    }

    /// **回归（P0）**：编辑让文本变短后，同一帧内的坐标命中不能越界 panic。
    ///
    /// `lines` 只在 `relayout`（arrange/render）里重建，而编辑只回 `Redraw`；
    /// 一帧里"先删字、再点击"时行表还是旧的，切片 `text[start..end]` 会越界。
    /// **回归**：组合记号不占格，光标 x 不应把它算成一整格。
    ///
    /// 排版用的是 `TextBuffer::char_width`（组合记号 = 0 格），旧 `char_w`
    /// 却给它一整格 —— NFD/天城文里点击与光标会逐字累计偏移。
    #[test]
    fn combining_marks_do_not_advance_the_caret() {
        let mut area = TextArea::new("a").with_text("e\u{0301}x");
        mount(&mut area, 240.0, 100.0);
        // 光标放在 "e" 之后（字节 1），此时 x 应为一格宽（"e" 本身）
        area.buffer.set_cursor(1);
        let at_e = area.x_in_line(0, 1);
        assert!((at_e - area.cell_w).abs() < 0.01, "e 之后应为一格：{at_e}");
        // 越过后面的组合记号（字节 3，即 "e"+U+0301 之后）仍是同一格
        let after_mark = area.x_in_line(0, 3);
        assert!(
            (after_mark - area.cell_w).abs() < 0.01,
            "组合记号不应推进光标：{after_mark}"
        );
        // 到 "x" 之后才是两格
        let after_x = area.x_in_line(0, 4);
        assert!(
            (after_x - 2.0 * area.cell_w).abs() < 0.01,
            "x 之后应为两格：{after_x}"
        );
    }

    /// 纯 RTL 的 shaped 度量：每字符 8px，光标从右向左排列。
    struct RtlShaped;

    impl TextMetrics for RtlShaped {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            if text.is_empty() {
                return None;
            }
            let width = text.chars().count() as f32 * 8.0;
            let carets = y901_ui::cluster_boundaries(text)
                .into_iter()
                .map(|offset| TextCaret {
                    offset,
                    x: width - text[..offset].chars().count() as f32 * 8.0,
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    /// 混合 bidi：按 run 方向返回相反推进的 shaped caret，宽度固定 8px/簇。
    struct MixedBidiShaped;

    impl TextMetrics for MixedBidiShaped {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn shaped_line_full_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            let boundaries = y901_ui::cluster_boundaries(text);
            let width = (boundaries.len().saturating_sub(1) * 8) as f32;
            let carets = boundaries
                .into_iter()
                .enumerate()
                .map(|(index, offset)| TextCaret {
                    offset,
                    x: if direction == TextDirection::Rtl {
                        width - index as f32 * 8.0
                    } else {
                        index as f32 * 8.0
                    },
                })
                .collect();
            Some(ShapedLineLayout {
                width,
                carets,
                glyphs: Vec::new(),
            })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    /// 非均匀 shaped 度量：验证后续可视行按绝对区间量宽，而不是把
    /// 候选切片长度重新映射到逻辑行起点。`rtl` 同时覆盖非单调光标表。
    struct VariableShaped {
        rtl: bool,
    }

    impl VariableShaped {
        fn char_width(ch: char) -> f32 {
            match ch {
                'i' | 'ا' | 'ر' => 4.0,
                'W' | 'م' | 'ب' => 16.0,
                'ح' => 8.0,
                _ => 8.0,
            }
        }

        fn text_width(text: &str) -> f32 {
            text.chars().map(Self::char_width).sum()
        }
    }

    impl TextMetrics for VariableShaped {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(Self::text_width(text), 16.0)
        }

        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            if text.is_empty() {
                return None;
            }
            let total = Self::text_width(text);
            let carets = y901_ui::cluster_boundaries(text)
                .into_iter()
                .map(|offset| {
                    let prefix = Self::text_width(&text[..offset]);
                    TextCaret {
                        offset,
                        x: if self.rtl { total - prefix } else { prefix },
                    }
                })
                .collect();
            Some(ShapedLineMetrics {
                width: total,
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

    #[test]
    fn shaped_wrap_uses_absolute_ranges_for_later_visual_lines() {
        let text = "iiiiWWWW";
        let mut area = TextArea::new("a").with_text(text).wrap(true);
        // inner_w = 40 - 16 = 24：i=4px、W=16px。
        mount_with(&mut area, &VariableShaped { rtl: false }, 40.0, 100.0);

        assert_eq!(
            cell_line_texts(&area, text),
            ["iiii", "W", "W", "W", "W"],
            "第二条及后续行必须按绝对 start..end 查 shaped 表；\
             错误实现会把候选长度当成逻辑行前缀，第二行会塞入多个 W"
        );
    }

    #[test]
    fn rtl_shaped_wrap_uses_absolute_ranges_for_later_visual_lines() {
        let text = "مرحبا";
        let mut area = TextArea::new("a").with_text(text).wrap(true);
        // 宽度同上：م=16、ر=4、ح=8、ب=16、ا=4。
        mount_with(&mut area, &VariableShaped { rtl: true }, 40.0, 100.0);

        assert_eq!(
            cell_line_texts(&area, text),
            ["مر", "حب", "ا"],
            "纯 RTL 多行也必须按 [start,end) 的视觉推进量宽，不能从行首重查"
        );
    }

    /// 非单调 shaped 光标表必须走精确的 `shaped_line` 回退；该回退也要
    /// 接收绝对切片，不能把后续行的候选重新当成逻辑行前缀。
    struct NonMonotonicShaped;

    impl TextMetrics for NonMonotonicShaped {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            if text.is_empty() {
                return None;
            }
            let width = text.chars().count() as f32 * 8.0;
            let carets = y901_ui::cluster_boundaries(text)
                .into_iter()
                .enumerate()
                .map(|(index, offset)| TextCaret {
                    offset,
                    // 刻意制造非单调表，强制使用精确 shaped_line 回退。
                    x: if index % 2 == 0 { 0.0 } else { 8.0 },
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[test]
    fn nonmonotonic_shaped_table_keeps_exact_fallback_ranges() {
        let text = "abcdefghi";
        let mut area = TextArea::new("a").with_text(text).wrap(true);
        mount_with(&mut area, &NonMonotonicShaped, 40.0, 100.0);

        assert_eq!(
            cell_line_texts(&area, text),
            ["abc", "def", "ghi"],
            "非单调 bidi 表必须回退到精确 shaped_line，并且后续行按绝对区间测量"
        );
    }

    /// 分别统计 `measure_text` 与 `shaped_line` 实际处理的字符量。
    ///
    /// 宽度冲突测试同时复用该替身：`shaped_char_w != measured_char_w` 时，
    /// 可以从切点直接判断折行采用了哪一套契约。
    struct CountingShaped {
        shaped_char_w: f32,
        measured_char_w: f32,
        shaped_work: Cell<usize>,
        shaped_calls: Cell<usize>,
        measured_work: Cell<usize>,
    }

    impl CountingShaped {
        fn new(shaped_char_w: f32, measured_char_w: f32) -> Self {
            Self {
                shaped_char_w,
                measured_char_w,
                shaped_work: Cell::new(0),
                shaped_calls: Cell::new(0),
                measured_work: Cell::new(0),
            }
        }

        fn total_work(&self) -> usize {
            self.shaped_work.get() + self.measured_work.get()
        }
    }

    impl TextMetrics for CountingShaped {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            let chars = text.chars().count();
            self.measured_work.set(self.measured_work.get() + chars);
            Size::new(chars as f32 * self.measured_char_w, 16.0)
        }

        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            if text.is_empty() {
                return None;
            }
            let chars = text.chars().count();
            self.shaped_calls.set(self.shaped_calls.get() + 1);
            self.shaped_work.set(self.shaped_work.get() + chars);
            let width = chars as f32 * self.shaped_char_w;
            let carets = y901_ui::cluster_boundaries(text)
                .into_iter()
                .map(|offset| TextCaret {
                    offset,
                    x: text[..offset].chars().count() as f32 * self.shaped_char_w,
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn mount_with(area: &mut TextArea, metrics: &dyn TextMetrics, w: f32, h: f32) {
        let mut cache = LayoutCache::new();
        area.measure(metrics, Constraints::loose(Size::new(w, h)), &mut cache);
        area.arrange(Rect::new(0.0, 0.0, w, h), metrics, &mut cache);
    }

    fn click_area(area: &mut TextArea, x: f32, y: f32) {
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(x, y),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
    }

    #[test]
    fn shaped_rtl_area_click_uses_shaped_caret_positions() {
        let text = "مرحبا";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &RtlShaped, 360.0, 100.0);
        focus(&mut area);
        assert_eq!(area.cursor(), text.len());

        // padding.left = 8；纯 RTL 的行内最左端是逻辑末尾，最右端是逻辑起点。
        click_area(&mut area, 8.0, 12.0);
        assert_eq!(area.cursor(), text.len());
        click_area(&mut area, 8.0 + 39.0, 12.0);
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn shaped_rtl_area_wraps_by_shaped_width_and_maps_each_line() {
        let text = "مرحباا"; // 6 个 RTL 字母 → shaped 宽 48px
        let mut area = TextArea::new("a").with_text(text);
        // inner_w = 56 - 16 = 40 → 第一行 5 个字母（40px），第二行 1 个（8px）。
        mount_with(&mut area, &RtlShaped, 56.0, 100.0);
        assert_eq!(area.visual_line_count(), 2);
        focus(&mut area);

        click_area(&mut area, 8.0, 12.0);
        assert_eq!(area.cursor(), 10, "第一行最左端应落到该行逻辑末尾");

        click_area(&mut area, 8.0, 28.0);
        assert_eq!(area.cursor(), text.len(), "第二行最左端应落到全文末尾");

        click_area(&mut area, 15.0, 28.0);
        assert_eq!(area.cursor(), 10, "第二行最右端应落到该段逻辑起点");
    }

    #[test]
    fn shaped_rtl_selection_rect_is_normalized_to_visual_bounds() {
        let text = "مرحبا";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &RtlShaped, 100.0, 100.0);
        area.buffer.set_selection(0, text.len());

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.fills
                .iter()
                .any(|r| (r.w - 40.0).abs() < 0.01 && (r.h - 16.0).abs() < 0.01),
            "RTL 选区应按 min/max 归一化而不是画出负宽：{:?}",
            rec.fills
        );
    }

    #[test]
    fn shaped_rtl_arrows_follow_visual_caret_x_and_shift_extends() {
        let text = "مرحبا";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &RtlShaped, 360.0, 100.0);
        focus(&mut area);
        assert_eq!(area.cursor(), text.len());

        assert!(!key(&mut area, Key::Left).needs_redraw());
        assert_eq!(area.cursor(), text.len(), "视觉最左端必须停住");
        for expected in [8, 6, 4, 2, 0] {
            assert!(key(&mut area, Key::Right).needs_redraw());
            assert_eq!(area.cursor(), expected, "Right 必须按 shaped X 递增");
        }
        assert!(!key(&mut area, Key::Right).needs_redraw());
        assert_eq!(area.cursor(), 0, "视觉最左端必须停住");
        for expected in [2, 4, 6, 8, 10] {
            assert!(key(&mut area, Key::Left).needs_redraw());
            assert_eq!(area.cursor(), expected, "Left 必须按 shaped X 递减");
        }
        assert!(!key(&mut area, Key::Left).needs_redraw());
        assert_eq!(area.cursor(), text.len(), "视觉最右端必须停住");

        area.buffer.set_cursor(8);
        assert!(shift_key(&mut area, Key::Right).needs_redraw());
        assert_eq!(area.selection(), Some((6, 8)));
        assert!(shift_key(&mut area, Key::Right).needs_redraw());
        assert_eq!(area.selection(), Some((4, 8)), "Shift 必须保留锚点");
        assert!(key(&mut area, Key::Left).needs_redraw());
        assert_eq!(area.cursor(), 6);
        assert_eq!(area.selection(), None, "普通移动应折叠选区");
    }

    #[test]
    fn shaped_rtl_arrows_cross_soft_wrap_by_visual_edges() {
        let text = "مرحباا";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &RtlShaped, 56.0, 100.0);
        assert_eq!(area.visual_line_count(), 2);
        focus(&mut area);
        assert_eq!(area.cursor(), text.len());

        assert!(key(&mut area, Key::Left).needs_redraw());
        assert_eq!(area.cursor(), 0, "左移越界应到上一可视行视觉右端");
        assert!(key(&mut area, Key::Right).needs_redraw());
        assert_eq!(area.cursor(), text.len(), "右移越界应到下一可视行视觉左端");
    }

    #[test]
    fn mixed_bidi_arrows_follow_visual_neighbor_not_byte_order() {
        let text = "aאבb";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &MixedBidiShaped, 360.0, 100.0);
        focus(&mut area);
        assert_eq!(area.x_in_line(0, 5), 8.0);

        area.buffer.set_cursor(0);
        for expected in [1, 5, 3, 1, 5] {
            key(&mut area, Key::Right);
            assert_eq!(area.cursor(), expected, "Right 必须按完整视觉停靠点前进");
        }
        for expected in [1, 3, 5, 1, 0] {
            key(&mut area, Key::Left);
            assert_eq!(area.cursor(), expected, "Left 必须逐停靠点回退");
        }
    }

    #[test]
    fn click_right_after_shrinking_edit_does_not_panic() {
        let mut area = TextArea::new("a").with_text("abc");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        key(&mut area, Key::Backspace); // 文本变 "ab"，行表仍是 (0,3)
        assert_eq!(area.text(), "ab");

        let mut c = ctx();
        let r = area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(20.0, 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(matches!(r, EventResult::Redraw | EventResult::Handled));
        assert!(area.cursor() <= area.text().len(), "光标必须落在文本范围内");
    }

    /// **回归**：文本大幅变短后 `scroll_y` 必须跟着收回去。
    ///
    /// 否则第一条可视行被推到窗口外，`render` 画 0 行 —— 看起来像 set_text 没生效。
    #[test]
    fn shrinking_text_resets_scroll() {
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("line{i}\n"));
        }
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 48.0); // 只够 2.5 行
        focus(&mut area);
        area.buffer.set_cursor(area.text().len());
        area.ensure_caret_visible();
        assert!(area.scroll_y() > 0.0, "前置：应先滚动起来");

        area.set_text("hello");
        area.relayout(&Mono);
        assert_eq!(area.scroll_y(), 0.0, "内容只剩一行时必须回到顶部");
    }

    /// **回归**：鼠标滚轮应能滚动多行编辑器（其它可滚动控件都有 Wheel 分支）。
    ///
    /// 注意前置状态：`with_text` 把光标放在**末尾**，`arrange` 里的
    /// `ensure_caret_visible` 会把视图滚到底 —— 所以先向上滚、再向下滚，
    /// 两个方向都要能动（旧实现完全没有 Wheel 分支，两者都不动）。
    #[test]
    fn wheel_scrolls_the_editor() {
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("line{i}\n"));
        }
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 48.0); // 只够 2.5 行
        let at_bottom = area.scroll_y();
        assert!(at_bottom > 0.0, "前置：光标在末尾应已滚到底");

        let mut c = ctx();
        // delta 为正 = 向上滚
        area.event(
            &mut c,
            &UiEvent::Wheel {
                delta: 120.0,
                pos: Pos::new(10.0, 10.0),
                mods: Modifiers::default(),
            },
        );
        let after_up = area.scroll_y();
        assert!(
            after_up < at_bottom,
            "向上滚轮应减小 scroll_y（旧实现没有 Wheel 分支，纹丝不动）：{at_bottom} -> {after_up}"
        );

        // 再向下滚回去
        area.event(
            &mut c,
            &UiEvent::Wheel {
                delta: -120.0,
                pos: Pos::new(10.0, 10.0),
                mods: Modifiers::default(),
            },
        );
        assert!(
            area.scroll_y() > after_up,
            "向下滚轮应增大 scroll_y：{} -> {}",
            after_up,
            area.scroll_y()
        );
    }

    #[test]
    fn wrap_off_keeps_long_line_single_and_scrolls_caret_into_view() {
        let mut area = TextArea::new("a")
            .with_text("abcdefghijklmnopqrst")
            .wrap(false);
        // 内宽 84；20 个 8px 字符共 160px，必然超宽。
        mount(&mut area, 100.0, 40.0);
        assert_eq!(
            area.visual_line_count(),
            1,
            "wrap(false) 必须保持一条逻辑行，不得折成多条可视行"
        );
        focus(&mut area);
        area.buffer.set_cursor(area.text().len());
        area.ensure_caret_visible();
        assert!(
            area.scroll_x() > 0.0,
            "光标在超宽行末时必须把视口横向推过去：scroll_x={}",
            area.scroll_x()
        );
        assert!(
            area.scroll_x() <= 76.0 + 0.01,
            "滚动不能超过 160 - 84 = 76px：{}",
            area.scroll_x()
        );
    }

    #[test]
    fn wrap_off_hit_testing_accounts_for_horizontal_scroll() {
        let mut area = TextArea::new("a")
            .with_text("abcdefghijklmnopqrst")
            .wrap(false);
        mount(&mut area, 100.0, 40.0);
        focus(&mut area);
        area.buffer.set_cursor(area.text().len());
        area.ensure_caret_visible();
        // 视口已右移 76px；屏幕 x=20 对应文本世界坐标 20 - 8 + 76 = 88 → 第 11 个字节。
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(20.0, 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            area.cursor(),
            11,
            "点击命中必须加上 scroll_x，否则会落到视口最左侧的旧坐标"
        );

        // 行号槽（正文左侧）不受横向滚动影响，仍落到该可视行行首。
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(2.0, 8.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(area.cursor(), 0, "点行号槽应回到行首");
    }

    #[test]
    fn shift_wheel_scrolls_horizontally_only_when_wrap_is_off() {
        let mut area = TextArea::new("a")
            .with_text("abcdefghijklmnopqrst")
            .wrap(false);
        mount(&mut area, 100.0, 40.0);
        focus(&mut area);
        area.buffer.set_cursor(0);
        area.ensure_caret_visible();
        assert_eq!(area.scroll_x(), 0.0);

        let wheel = |delta: f32, shift: bool| UiEvent::Wheel {
            delta,
            pos: Pos::new(20.0, 8.0),
            mods: Modifiers {
                shift,
                ..Default::default()
            },
        };
        let mut c = ctx();
        area.event(&mut c, &wheel(-16.0, true));
        let right = area.scroll_x();
        assert!(right > 0.0, "Shift+滚轮向下应向右滚动：{right}");
        area.event(&mut c, &wheel(16.0, true));
        assert!(
            area.scroll_x() < right,
            "Shift+滚轮向上应向左回滚：{right} -> {}",
            area.scroll_x()
        );

        let before = area.scroll_x();
        area.event(&mut c, &wheel(-16.0, false));
        assert_eq!(
            area.scroll_x(),
            before,
            "普通滚轮在无垂直溢出时不得改变横向偏移"
        );
    }
    #[test]
    fn shift_down_extends_selection() {
        let mut area = TextArea::new("a").with_text("ab\ncd");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(0);
        shift_key(&mut area, Key::Down);
        let sel = area.selection().expect("应形成选区");
        assert_eq!(sel.0, 0);
        assert!(sel.1 > 0);
    }

    /// 记录绘制指令的后端（同时提供度量）。
    #[derive(Default)]
    struct Recorder {
        fills: Vec<Rect>,
        texts: Vec<String>,
        origins: Vec<Pos>,
    }

    impl TextMetrics for Recorder {
        fn measure_text(&self, t: &str, s: &TextStyle) -> Size {
            Mono.measure_text(t, s)
        }
        fn line_height(&self, s: &TextStyle) -> f32 {
            Mono.line_height(s)
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for Recorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }
        fn fill_rect(&mut self, r: Rect, _c: Color) {
            self.fills.push(r);
        }
        fn stroke_rect(&mut self, r: Rect, _c: Color, _w: f32) {
            self.fills.push(r);
        }
        fn draw_text(&mut self, o: Pos, t: &str, _s: &TextStyle) -> f32 {
            self.texts.push(t.to_string());
            self.origins.push(o);
            t.chars().count() as f32 * 8.0
        }
        fn push_clip(&mut self, _r: Rect) {}
        fn pop_clip(&mut self) {}
    }

    /// **渲染路径必须自己重排**：编辑只返回 `Redraw`，不触发布局，
    /// 所以"换行后立即渲染"必须看到两行（否则界面会停在旧排版上）。
    #[test]
    fn render_relayouts_after_edit() {
        let mut area = TextArea::new("a");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Text("ab".into()));
        area.event(&mut c, &UiEvent::Text("\n".into()));
        area.event(&mut c, &UiEvent::Text("cd".into()));

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.texts.iter().any(|t| t == "ab"),
            "第一行应被画出：{:?}",
            rec.texts
        );
        assert!(
            rec.texts.iter().any(|t| t == "cd"),
            "第二行应被画出（重排生效）：{:?}",
            rec.texts
        );
        assert_eq!(area.visual_line_count(), 2);
    }

    /// 画出来的行数受可视高度约束：长文档只画可见行（虚拟化）。
    #[test]
    fn render_only_draws_visible_lines() {
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!("line{i}\n"));
        }
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 48.0); // 只够 2.5 行
        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.texts.len() < 20,
            "200 行文本只应画可见的几行，实际画了 {} 行",
            rec.texts.len()
        );
    }

    /// 二分定位覆盖换行符（归上一行）、空行与软换行边界（归下一行起点）。
    #[test]
    fn line_index_matches_visual_line_ownership_at_every_byte() {
        let text = "ascii wrap ".repeat(12) + "\n\n中文 mixed line\nlast";
        for wrap in [true, false] {
            let mut area = TextArea::new("a").with_text(text.clone()).wrap(wrap);
            mount(&mut area, 120.0, 80.0);
            for byte in 0..=text.len() {
                let mut expected = area
                    .lines
                    .iter()
                    .position(|line| byte >= line.start && byte <= line.end)
                    .unwrap_or_else(|| area.lines.len().saturating_sub(1));
                if let Some(next) = area.lines.get(expected + 1) {
                    if area.lines[expected].end == byte
                        && next.start == byte
                        && next.number.is_none()
                    {
                        expected += 1;
                    }
                }
                assert_eq!(
                    area.line_index_of_byte(byte),
                    expected,
                    "byte={byte} wrap={wrap} text={text:?}"
                );
            }
        }
    }

    /// 大文档缩小时，重排必须复用行表容量，不能每帧重新分配并逐级扩容。
    #[test]
    fn relayout_reuses_visual_line_capacity() {
        let mut text = String::with_capacity(20_000);
        for _ in 0..10_000 {
            text.push_str("x\n");
        }
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 100.0);
        let capacity = area.lines.capacity();
        assert!(capacity >= 10_000);

        area.set_text("short");
        area.relayout(&Mono);
        assert_eq!(area.lines.len(), 1);
        assert!(
            area.lines.capacity() >= capacity,
            "行表容量从 {capacity} 缩到 {}，说明重排又分配了新 Vec",
            area.lines.capacity()
        );
    }

    /// 大型文档的重排与行定位基准。
    ///
    /// 手动运行：
    /// `cargo test -p y901-widgets --release text_area_large_document_perf -- --ignored --nocapture`
    #[test]
    #[ignore = "性能测试：手动运行 cargo test -p y901-widgets --release text_area_large_document_perf -- --ignored --nocapture"]
    fn text_area_large_document_perf() {
        use std::fmt::Write as _;
        use std::hint::black_box;

        const LOGICAL_LINES: usize = 20_000;

        let mut line = String::with_capacity(160);
        let mut text = String::with_capacity(LOGICAL_LINES * 150);
        for i in 0..LOGICAL_LINES {
            line.clear();
            write!(&mut line, "line {i:05} ").unwrap();
            while line.len() < 140 {
                line.push_str("abcdefghij");
            }
            text.push_str(&line);
            text.push('\n');
        }

        let mut area = TextArea::new("bench").with_text(text);
        mount(&mut area, 720.0, 600.0);
        let visual_lines = area.visual_line_count();

        let mut relayout_best = Duration::MAX;
        for _ in 0..7 {
            let started = Instant::now();
            for _ in 0..3 {
                area.relayout(&Mono);
            }
            relayout_best = relayout_best.min(started.elapsed() / 3);
        }

        let bytes = area.text().len();
        let probes: Vec<usize> = (0..2_048).map(|i| i * bytes / 2_048).collect();
        let mut lookup_best = Duration::MAX;
        for _ in 0..7 {
            let started = Instant::now();
            let mut checksum = 0usize;
            for i in 0..probes.len() * 4 {
                checksum = checksum.wrapping_add(area.line_index_of_byte(probes[i % probes.len()]));
            }
            black_box(checksum);
            lookup_best = lookup_best.min(started.elapsed() / (probes.len() * 4) as u32);
        }

        eprintln!(
            "[perf] TextArea large document: logical_lines={LOGICAL_LINES} \
             visual_lines={visual_lines} relayout_best={relayout_best:?} \
             line_lookup_best={lookup_best:?}"
        );
    }

    #[test]
    fn change_callback_and_command_cover_newline_and_non_text_toggles() {
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = seen.clone();
        let mut area = TextArea::new("editor")
            .with_text("abc")
            .on_change(move |text| sink.borrow_mut().push(text.to_string()))
            .change_command(Command::app("editor:changed", Json::Null));
        mount(&mut area, 240.0, 120.0);
        focus(&mut area);

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(area.text(), "abc\n");
        assert_eq!(*seen.borrow(), vec!["abc\n".to_string()]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("换行也是文本变化，必须发命令");
        };
        assert_eq!(name, "editor:changed");
        assert_eq!(args.get("text").and_then(Json::as_str), Some("abc\n"));

        // 光标移动、软换行与行号槽切换都不算文本变化。
        let before = seen.borrow().len();
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(c.commands.is_empty());
        assert_eq!(seen.borrow().len(), before);

        area.set_wrap(false);
        area.set_line_numbers(true);
        assert_eq!(seen.borrow().len(), before, "显示模式切换不能伪造变更");

        // 撤销是真实文本变化，必须再次通知。
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('z'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(area.text(), "abc");
        assert_eq!(seen.borrow().last().map(String::as_str), Some("abc"));
        assert_eq!(c.commands.len(), 1);
    }

    #[test]
    fn ctrl_enter_submits_but_plain_enter_still_inserts_a_newline() {
        let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = submitted.clone();
        let mut area = TextArea::new("editor")
            .with_text("第一行")
            .on_submit(move |text| sink.borrow_mut().push(text.to_string()))
            .submit_command(Command::app("editor:submit", Json::Null));
        mount(&mut area, 240.0, 120.0);
        focus(&mut area);

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(area.text(), "第一行\n");
        assert!(submitted.borrow().is_empty(), "普通 Enter 不能劫持为提交");

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(area.text(), "第一行\n", "Ctrl+Enter 不能插入换行");
        assert_eq!(*submitted.borrow(), vec!["第一行\n".to_string()]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("Ctrl+Enter 必须发出提交命令");
        };
        assert_eq!(name, "editor:submit");
        assert_eq!(args.get("text").and_then(Json::as_str), Some("第一行\n"));
    }

    #[test]
    fn programmatic_set_text_does_not_echo_change() {
        let calls = Rc::new(RefCell::new(0usize));
        let counter = calls.clone();
        let mut area = TextArea::new("editor")
            .with_text("a")
            .on_change(move |_| *counter.borrow_mut() += 1);
        mount(&mut area, 240.0, 120.0);
        focus(&mut area);
        area.preedit = "ni".into();
        area.dragging = true;
        area.gutter_anchor = Some((0, 1));
        area.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));
        area.set_text("external");
        assert!(area.preedit.is_empty(), "整体替换必须清掉旧 IME 组合串");
        assert!(!area.dragging, "整体替换必须结束旧拖拽态");
        assert!(area.gutter_anchor.is_none(), "整体替换必须清掉旧行号槽锚点");
        assert!(
            area.last_click.is_none(),
            "程序化整体替换必须清掉旧文本上的双击判定"
        );

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(*calls.borrow(), 0, "应用回写文本不应产生伪变更事件");

        area.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text".into(),
                args: Json::obj().set("text", "rpc"),
            },
        );
        assert!(
            area.last_click.is_none(),
            "RPC set_text 同样必须清掉旧文本上的双击判定"
        );

        area.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));
        area.preedit = "ni".into();
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Focus(false));
        assert!(area.preedit.is_empty(), "失焦必须清掉 IME 组合串");
        assert!(
            area.last_click.is_none(),
            "失焦后不得保留上一次点击的双击判定"
        );
    }

    #[test]
    fn double_click_window_follows_tree_and_explicit_override_wins() {
        let mut area = TextArea::new("editor");
        assert_eq!(area.get_double_click_window(), DEFAULT_DOUBLE_CLICK_WINDOW);

        let mut c = ctx();
        c.double_click_window = Duration::ZERO;
        area.event(&mut c, &UiEvent::Tick);
        assert!(
            area.get_double_click_window().is_zero(),
            "未显式覆盖时应跟随树级平台值"
        );

        let mut explicit = TextArea::new("explicit").double_click_window(Duration::from_secs(10));
        let mut c = ctx();
        c.double_click_window = Duration::ZERO;
        explicit.event(&mut c, &UiEvent::Tick);
        assert_eq!(
            explicit.get_double_click_window(),
            Duration::from_secs(10),
            "控件显式间隔必须优先于平台值"
        );
    }

    #[test]
    fn state_roundtrip_restores_selection_scroll_and_undo_history() {
        let mut source = TextArea::new("editor").with_text("alpha\nbeta\ngamma");
        source.buffer.insert_str("\ndelta");
        source.buffer.set_selection(2, 9);
        source.scroll_x = 12.5;
        source.scroll_y = 24.5;
        source.focused = true;

        let state = source.save_state().expect("text area state");
        let mut restored = TextArea::new("editor").with_text("alpha\nbeta\ngamma\ndelta");
        restored.needs_relayout = false;
        restored.cached_relayout = true;
        restored.restore_state(state);

        assert_eq!(restored.text(), "alpha\nbeta\ngamma\ndelta");
        assert_eq!(restored.selection(), Some((2, 9)));
        assert_eq!(restored.cursor(), 9);
        assert_eq!(restored.scroll_x(), 12.5);
        assert_eq!(restored.scroll_y(), 24.5);
        assert!(restored.needs_relayout, "恢复文本后必须重新软换行");
        assert!(
            !restored.cached_relayout,
            "恢复后必须等真实 TextMetrics 校准，不能复用事件近似"
        );
        assert!(!restored.is_focused(), "焦点由 UiTree 恢复，不属于控件状态");

        assert!(restored.buffer.can_undo(), "恢复后必须保留撤销历史");
        assert!(restored.buffer.undo());
        assert_eq!(
            restored.text(),
            "alpha\nbeta\ngamma",
            "恢复撤销栈后 undo 应回到上一步"
        );

        restored.restore_state(Box::new(7u32));
        assert_eq!(
            restored.text(),
            "alpha\nbeta\ngamma",
            "类型不匹配时必须安全忽略"
        );
    }

    #[test]
    fn state_restore_keeps_externally_reset_or_replaced_text() {
        let mut source = TextArea::new("editor").with_text("alpha\nbeta");
        source.buffer.insert_str("\ngamma");
        source.buffer.set_selection(2, 9);
        source.scroll_x = 12.5;
        source.scroll_y = 24.5;

        let state = source.save_state().expect("text area state");
        let mut reset = TextArea::new("editor").with_text("");
        reset.restore_state(state);
        assert_eq!(reset.text(), "", "外部重置为空时必须保留空值");
        assert_eq!(reset.selection(), None, "外部重置后不得恢复旧选区");
        assert_eq!(reset.scroll_x(), 0.0, "外部重置后不得恢复旧水平滚动");
        assert_eq!(reset.scroll_y(), 0.0, "外部重置后不得恢复旧垂直滚动");
        assert!(
            !reset.buffer.can_undo(),
            "外部重置后不得把旧撤销历史带进新值"
        );

        let state = source.save_state().expect("text area state");
        let mut replaced = TextArea::new("editor").with_text("external\nvalue");
        replaced.restore_state(state);
        assert_eq!(
            replaced.text(),
            "external\nvalue",
            "外部写入新值时旧快照不得覆盖"
        );
        assert_eq!(replaced.selection(), None, "新值不得继承旧选区");
        assert_eq!(replaced.scroll_x(), 0.0, "新值不得继承旧水平滚动");
        assert_eq!(replaced.scroll_y(), 0.0, "新值不得继承旧垂直滚动");
        assert!(!replaced.buffer.can_undo(), "新值不得继承旧撤销历史");
    }

    #[test]
    fn state_restore_rejects_password_mode_mismatch_in_both_directions() {
        let mut secret = TextArea::new("secret").password(true).with_text("s3cret");
        secret.buffer.insert_str("!");
        secret.buffer.set_selection(0, 3);
        secret.scroll_x = 21.0;
        secret.scroll_y = 34.0;

        let state = secret.save_state().expect("password text area state");
        let mut plain = TextArea::new("secret").with_text("s3cret!");
        plain.restore_state(state);
        assert_eq!(plain.text(), "s3cret!");
        assert_eq!(plain.selection(), None, "密码模式不一致时不得恢复选区");
        assert_eq!(plain.scroll_x(), 0.0, "密码模式不一致时不得恢复水平滚动");
        assert_eq!(plain.scroll_y(), 0.0, "密码模式不一致时不得恢复垂直滚动");
        assert!(!plain.buffer.can_undo(), "密码模式不一致时不得恢复撤销历史");

        let mut public = TextArea::new("public").with_text("plain");
        public.buffer.insert_str("-edit");
        public.buffer.set_selection(1, 4);
        public.scroll_x = 7.0;
        public.scroll_y = 9.0;

        let state = public.save_state().expect("plain text area state");
        let mut masked = TextArea::new("public")
            .password(true)
            .with_text("plain-edit");
        masked.restore_state(state);
        assert_eq!(masked.text(), "plain-edit");
        assert_eq!(masked.selection(), None, "密码模式不一致时不得恢复选区");
        assert_eq!(masked.scroll_x(), 0.0, "密码模式不一致时不得恢复水平滚动");
        assert_eq!(masked.scroll_y(), 0.0, "密码模式不一致时不得恢复垂直滚动");
        assert!(
            !masked.buffer.can_undo(),
            "密码模式不一致时不得恢复撤销历史"
        );
    }
}
