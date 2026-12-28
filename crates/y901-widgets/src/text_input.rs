//! 单行文本输入框。
//!
//! 完全不依赖平台：键盘、鼠标、IME 都只是 `UiEvent`，
//! 出图只经 `RenderCtx`，文本逻辑全在 [`TextBuffer`]。
//!
//! 关键设计：**事件里没有字体度量**，所以鼠标点击无法直接调用
//! `offset_for_x`。解决办法是在 measure/render 时缓存一份"字符 → X"的排版表，
//! 事件阶段查表即可，O(log n) 定位，不需要把 `TextMetrics` 塞进事件。

use std::ops::Range;
use std::time::Duration;
use web_time::Instant;

use y901_ui::text::TextBuffer;
use y901_ui::text_bidi::{shape_line_runs_outcome, ShapingFailure};
use y901_ui::theme::ThemeTokens;
use y901_ui::typography::TypographyMetrics;
use y901_ui::{
    cluster_boundaries, BidiParagraph, Color, Command, Composition, CompositionAttribute,
    CompositionAttributeRange, CompositionClauseRange, Constraints, Dimension, DocumentSelection,
    Edges, EventCtx, EventResult, FlexItem, FontGeneration, Json, Key, Modifiers, Pos,
    ProportionalEngine, Rect, RenderCtx, Role, Semantics, Size, State, TextCaret, TextDirection,
    TextEdit, TextGlyph, TextMetrics, TextRun, TextStoreCapabilities, TextStoreRevision,
    TextStoreSnapshot, TextStyle, TypographyStyle, UiEvent, VisualCaretStop, Widget,
    DEFAULT_DOUBLE_CLICK_WINDOW,
};

use crate::{is_single_line_separator, single_line_text};

pub use crate::clipboard::{Clipboard, MemoryClipboard, NullClipboard};

#[cfg(all(test, feature = "shaping"))]
mod acceptance;

/// 光标闪烁周期。
const BLINK: Duration = Duration::from_millis(530);
/// 光标线宽。
const CARET_W: f32 = 1.5;
/// 平台 IME surrounding-text 最多携带的 UTF-8 字节数（Wayland 协议上限 4000）。
pub(crate) const IME_SURROUNDING_MAX_BYTES: usize = 4000;
/// 光标/选区前后优先保留的上下文预算。
const IME_SURROUNDING_CONTEXT_BYTES: usize = 128;

/// 文本变化 / 提交回调的统一签名。
type TextCallback = Box<dyn FnMut(&str)>;

/// 排版表里的一项：某个逻辑边界的起始字节与行内 X。
#[derive(Clone, Copy, Debug)]
struct GlyphX {
    byte: usize,
    x: f32,
}

#[derive(Clone, Copy, Debug)]
struct VisualStop {
    byte: usize,
    x: f32,
    run_index: usize,
}

fn sort_visual_stops(stops: &mut Vec<VisualStop>) {
    stops.sort_by(|a, b| {
        a.x.total_cmp(&b.x)
            .then_with(|| a.run_index.cmp(&b.run_index))
            .then_with(|| a.byte.cmp(&b.byte))
    });
    stops.dedup_by(|a, b| {
        a.byte == b.byte && a.run_index == b.run_index && (a.x - b.x).abs() <= 0.01
    });
}

/// 为平台 IME 截取包含完整选区的有界 UTF-8 窗口。
///
/// 两端吸附到扩展字素簇边界；选区本身超过平台消息上限或无法构成合法窗口时
/// 返回 `None`，由调用方 fail closed，不得裁剪选区或猜测文本。
pub(crate) fn ime_surrounding_window(
    text: &str,
    selection: DocumentSelection,
) -> Option<Range<usize>> {
    let (selection_start, selection_end) = selection.range();
    if selection_end > text.len()
        || !text.is_char_boundary(selection_start)
        || !text.is_char_boundary(selection_end)
    {
        return None;
    }
    let selection_len = selection_end - selection_start;
    if selection_len > IME_SURROUNDING_MAX_BYTES {
        return None;
    }
    let remaining = IME_SURROUNDING_MAX_BYTES - selection_len;
    let before_budget = remaining.min(IME_SURROUNDING_CONTEXT_BYTES);
    let after_budget = remaining
        .saturating_sub(before_budget)
        .min(IME_SURROUNDING_CONTEXT_BYTES);
    let mut start = y901_ui::snap(text, selection_start.saturating_sub(before_budget));
    let end = y901_ui::snap(
        text,
        selection_end.saturating_add(after_budget).min(text.len()),
    )
    .max(selection_end);
    if end.saturating_sub(start) > IME_SURROUNDING_MAX_BYTES {
        start = selection_start;
    }
    (end.saturating_sub(start) <= IME_SURROUNDING_MAX_BYTES).then_some(start..end)
}

/// 事件阶段可复用的方向化行近似。
///
/// 它不冒充真实 shaping：字形宽度仍来自缓存的单字度量，但 run、基础方向与
/// 每个 run 内的视觉推进顺序来自段落级 bidi 解析。这样编辑后的同帧命中不会
/// 退回“逻辑偏移越大、x 越大”的 LTR 线性假设。
#[derive(Clone, Debug, Default)]
pub(crate) struct VisualLineShape {
    pub(crate) width: f32,
    pub(crate) carets: Vec<TextCaret>,
    /// 未按逻辑偏移去重的全部视觉停靠点；用于 bidi 光标视觉移动。
    pub(crate) visual_carets: Vec<VisualCaretStop>,
    pub(crate) direction: TextDirection,
    pub(crate) runs: Vec<TextRun>,
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// 文本行 / caret 行盒在缩放后内框里的垂直居中顶部。
///
/// 绘制正文、绘制 caret、IME 锚点、候选窗与 IME caret 矩形都必须取
/// 这一份几何，避免容器高度与行高不同时彼此错位。
fn centered_line_top(inner: Rect, line_h: f32) -> f32 {
    inner.y + (inner.h - finite_non_negative(line_h)) * 0.5
}

/// 用缓存字符宽度近似一条方向化行盒。
///
/// `line` 是 `paragraph` 内的一条可视行范围；返回值中的 caret offset 相对
/// `line.start`，与 `LineShape` / `draw_text_runs` 的既有约定一致。
pub(crate) fn visual_line_approx(
    paragraph: &str,
    line: Range<usize>,
    width_of: impl FnMut(char) -> f32,
) -> VisualLineShape {
    let bidi = BidiParagraph::new(paragraph, TextDirection::Auto);
    visual_line_approx_in_bidi(&bidi, paragraph, line, width_of)
}

/// 复用已解析段落 Bidi 的近似行盒。
///
/// TextArea 的制表符行按 tab 拆成多个视觉分段；所有分段必须共享同一份
/// 段落级 Bidi 解析，不能在每段上重新做 P2/P3 方向判定。
pub(crate) fn visual_line_approx_in_bidi(
    bidi: &BidiParagraph<'_>,
    paragraph: &str,
    line: Range<usize>,
    mut width_of: impl FnMut(char) -> f32,
) -> VisualLineShape {
    let line_start = line.start.min(paragraph.len());
    let mut line_end = line.end.min(paragraph.len()).max(line_start);
    if line_start > 0 && !paragraph.is_char_boundary(line_start) {
        // 调用方应当传入 cluster 边界；这里只做最后一道防 panic。
        return VisualLineShape::default();
    }
    while line_end > line_start && !paragraph.is_char_boundary(line_end) {
        line_end -= 1;
    }
    if line_start >= line_end {
        let carets = vec![TextCaret { offset: 0, x: 0.0 }];
        return VisualLineShape {
            direction: TextDirection::Ltr,
            visual_carets: vec![VisualCaretStop {
                caret: carets[0],
                run_index: 0,
            }],
            carets,
            ..VisualLineShape::default()
        };
    }

    let direction = bidi.direction();
    let runs = bidi.runs_for_line(line_start..line_end);
    let mut pen = 0.0f32;
    let mut carets = Vec::new();
    let mut visual_carets = Vec::new();
    for (run_index, run) in runs.iter().enumerate() {
        let start = line_start + run.range.start;
        let end = line_start + run.range.end;
        let Some(slice) = paragraph.get(start..end) else {
            continue;
        };
        if slice.is_empty() {
            continue;
        }
        let boundaries = cluster_boundaries(slice);
        let mut prefix = 0.0f32;
        let mut widths = Vec::with_capacity(boundaries.len().saturating_sub(1));
        for pair in boundaries.windows(2) {
            let width = slice[pair[0]..pair[1]]
                .chars()
                .map(&mut width_of)
                .fold(0.0f32, |sum, width| sum + finite_non_negative(width));
            widths.push(width);
            prefix += width;
        }
        let run_width = finite_non_negative(prefix);
        let run_direction = match run.direction {
            TextDirection::Auto => direction,
            explicit => explicit,
        };
        let mut advance = 0.0f32;
        for (index, boundary) in boundaries.iter().copied().enumerate() {
            let x = match run_direction {
                TextDirection::Rtl => pen + run_width - advance,
                _ => pen + advance,
            };
            let caret = TextCaret {
                offset: run.range.start + boundary,
                x,
            };
            carets.push(caret);
            visual_carets.push(VisualCaretStop { caret, run_index });
            if let Some(width) = widths.get(index) {
                advance += *width;
            }
        }
        pen += run_width;
    }
    carets.sort_by_key(|caret| caret.offset);
    carets.dedup_by_key(|caret| caret.offset);
    if carets.is_empty() {
        carets.push(TextCaret { offset: 0, x: 0.0 });
        visual_carets.push(VisualCaretStop {
            caret: TextCaret { offset: 0, x: 0.0 },
            run_index: 0,
        });
    }
    visual_carets.sort_by(|a, b| {
        a.caret
            .x
            .total_cmp(&b.caret.x)
            .then_with(|| a.run_index.cmp(&b.run_index))
            .then_with(|| a.caret.offset.cmp(&b.caret.offset))
    });
    VisualLineShape {
        width: finite_non_negative(pen),
        carets,
        visual_carets,
        direction,
        runs,
    }
}

/// 用真实度量完整 shaping 一段独立文本（IME preedit 等）。
pub(crate) fn shape_visual_text<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    base_direction: TextDirection,
) -> VisualLineShape {
    let bidi = BidiParagraph::new(text, base_direction);
    let direction = bidi.direction();
    let runs = bidi.runs_for_line(0..text.len());
    match shape_line_runs_outcome(metrics, text, style, &runs) {
        Ok(Some((shape, visual_carets))) => {
            return VisualLineShape {
                width: finite_non_negative(shape.width),
                carets: shape.carets,
                visual_carets,
                direction,
                runs,
            };
        }
        Err(ShapingFailure) => {
            return VisualLineShape {
                width: 0.0,
                carets: Vec::new(),
                visual_carets: Vec::new(),
                direction,
                runs,
            };
        }
        Ok(None) => {}
    }
    let width = if runs.is_empty() {
        metrics.measure_text(text, style).w
    } else {
        runs.iter()
            .filter_map(|run| text.get(run.range.clone()))
            .map(|slice| metrics.measure_text(slice, style).w)
            .sum()
    };
    VisualLineShape {
        width: finite_non_negative(width),
        carets: Vec::new(),
        visual_carets: Vec::new(),
        direction,
        runs,
    }
}

pub(crate) fn merge_visual_spans(mut spans: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    spans.retain(|(x0, x1)| x1 - x0 > 0.01);
    spans.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut merged: Vec<(f32, f32)> = Vec::with_capacity(spans.len());
    for (x0, x1) in spans {
        match merged.last_mut() {
            Some(last) if x0 <= last.1 + 0.01 => last.1 = last.1.max(x1),
            _ => merged.push((x0, x1)),
        }
    }
    merged
}

/// 同一方向的 caret 表中，选出区间对应的视觉 x 段。
pub(crate) fn selection_spans_from_carets(
    carets: &[TextCaret],
    start: usize,
    end: usize,
) -> Vec<(f32, f32)> {
    if start >= end {
        return Vec::new();
    }
    let mut spans = Vec::new();
    for pair in carets.windows(2) {
        let left = pair[0];
        let right = pair[1];
        if right.offset <= start || left.offset >= end {
            continue;
        }
        let x0 = left.x.min(right.x);
        let x1 = left.x.max(right.x);
        if x1 - x0 > 0.01 {
            spans.push((x0, x1));
        }
    }
    merge_visual_spans(spans)
}

/// 从视觉 run 的停靠点推导每个 run 的连续视觉盒。
///
/// Bidi 视觉 run 按 `runs` 顺序从左到右连续落笔；某个 run 若被 split
/// grapheme 截断，可能只有起点或终点一侧存在全局 grapheme 停靠点。这里先
/// 从边界停靠点识别已知边，再用相邻 run 共边关系补齐另一侧。无法证明的
/// run 保留 `None`，调用方不能猜测其几何。
fn visual_run_bounds(
    text_len: usize,
    runs: &[TextRun],
    visual_carets: &[VisualCaretStop],
    line_width: f32,
) -> Option<Vec<Option<(f32, f32)>>> {
    if runs.is_empty() {
        return None;
    }
    let mut logical_ranges = runs.iter().map(|run| run.range.clone()).collect::<Vec<_>>();
    logical_ranges.sort_by_key(|range| (range.start, range.end));
    let mut cursor = 0usize;
    for range in logical_ranges {
        if range.start > range.end || range.end > text_len {
            return None;
        }
        if range.start == range.end {
            continue;
        }
        if range.start != cursor {
            return None;
        }
        cursor = range.end;
    }
    if cursor != text_len {
        return None;
    }

    let mut left = vec![None; runs.len()];
    let mut right = vec![None; runs.len()];
    left[0] = Some(0.0);
    right[runs.len() - 1] = Some(finite_non_negative(line_width));

    for stop in visual_carets {
        let Some(run) = runs.get(stop.run_index) else {
            continue;
        };
        let x = finite_non_negative(stop.caret.x);
        let at_start = stop.caret.offset == run.range.start;
        let at_end = stop.caret.offset == run.range.end;
        match run.direction {
            TextDirection::Ltr => {
                if at_start {
                    left[stop.run_index] = Some(x);
                }
                if at_end {
                    right[stop.run_index] = Some(x);
                }
            }
            TextDirection::Rtl => {
                if at_start {
                    right[stop.run_index] = Some(x);
                }
                if at_end {
                    left[stop.run_index] = Some(x);
                }
            }
            TextDirection::Auto => {}
        }
    }

    // Adjacent visual runs share an edge: right[i] == left[i + 1].
    loop {
        let mut changed = false;
        for index in 0..runs.len().saturating_sub(1) {
            if left[index + 1].is_none() {
                if let Some(x) = right[index] {
                    left[index + 1] = Some(x);
                    changed = true;
                }
            }
            if right[index].is_none() {
                if let Some(x) = left[index + 1] {
                    right[index] = Some(x);
                    changed = true;
                }
            }
        }
        for index in (1..runs.len()).rev() {
            if right[index - 1].is_none() {
                if let Some(x) = left[index] {
                    right[index - 1] = Some(x);
                    changed = true;
                }
            }
            if left[index].is_none() {
                if let Some(x) = right[index - 1] {
                    left[index] = Some(x);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    Some(
        left.into_iter()
            .zip(right)
            .map(|(left, right)| match (left, right) {
                (Some(left), Some(right)) if left <= right => Some((left, right)),
                _ => None,
            })
            .collect(),
    )
}

/// 按段落级视觉 run 切分选区。
///
/// 整行只 shaping 一次；随后按 `VisualCaretStop::run_index` 把每个 run 自己的
/// 视觉停靠点分组，因此混合 bidi 选区可以返回多个不连续矩形，而不是用逻辑
/// 首尾做一次 min/max，也不会在选区阶段重新逐 run shaping。
pub(crate) fn selection_spans_with_metrics<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    runs: &[TextRun],
    start: usize,
    end: usize,
) -> Option<Vec<(f32, f32)>> {
    let start = start.min(text.len());
    let end = end.min(text.len());
    if start >= end {
        return Some(Vec::new());
    }
    if runs.is_empty() {
        return None;
    }

    let (layout, visual_carets) = match shape_line_runs_outcome(metrics, text, style, runs) {
        Ok(Some(shape)) => shape,
        Ok(None) => return None,
        Err(ShapingFailure) => return Some(Vec::new()),
    };
    selection_spans_from_shaped_layout(text.len(), runs, &layout, &visual_carets, start, end)
}

/// 从已经缓存的 shaped 行数据切分选区，不再次调用 shaping。
///
/// TextArea 的制表符行把行拆成多个 tab-free 视觉分段；每段都必须复用
/// 排版阶段保存的 glyph/caret 数据，避免选区高亮与最终绘制消费不同的
/// shaping 结果。返回值中的 X 相对所属分段。
pub(crate) fn selection_spans_from_shaped_layout(
    text_len: usize,
    runs: &[TextRun],
    layout: &y901_ui::ShapedLineLayout,
    visual_carets: &[VisualCaretStop],
    start: usize,
    end: usize,
) -> Option<Vec<(f32, f32)>> {
    let start = start.min(text_len);
    let end = end.min(text_len);
    if start >= end {
        return Some(Vec::new());
    }
    if runs.is_empty() {
        return None;
    }
    let run_bounds = visual_run_bounds(text_len, runs, visual_carets, layout.width);
    let mut stops_by_run = vec![Vec::<TextCaret>::new(); runs.len()];
    for stop in visual_carets {
        if let Some(stops) = stops_by_run.get_mut(stop.run_index) {
            stops.push(stop.caret);
        }
    }
    let mut spans = Vec::new();
    let mut unresolved_selection = false;
    for (run_index, run) in runs.iter().enumerate() {
        let selected_start = start.max(run.range.start);
        let selected_end = end.min(run.range.end);
        if selected_start < selected_end {
            let (selected_start, selected_end) = expand_selection_to_shaping_clusters(
                run,
                &layout.glyphs,
                text_len,
                selected_start,
                selected_end,
            );
            let bounds = run_bounds
                .as_ref()
                .and_then(|bounds| bounds.get(run_index))
                .copied()
                .flatten();
            if selected_start <= run.range.start && selected_end >= run.range.end {
                if let Some((x0, x1)) = bounds {
                    spans.push((x0, x1));
                    continue;
                }
            }
            let stops = &mut stops_by_run[run_index];
            stops.sort_by_key(|caret| caret.offset);
            if let Some((left, right)) = bounds {
                let boundary_x = |offset: usize| {
                    stops
                        .iter()
                        .find(|caret| caret.offset == offset)
                        .map(|caret| caret.x)
                        .or(match (run.direction, offset == run.range.start) {
                            (TextDirection::Ltr, true) => Some(left),
                            (TextDirection::Rtl, true) => Some(right),
                            _ if offset == run.range.end => match run.direction {
                                TextDirection::Ltr => Some(right),
                                TextDirection::Rtl => Some(left),
                                TextDirection::Auto => None,
                            },
                            _ => None,
                        })
                };
                let (Some(start_x), Some(end_x)) =
                    (boundary_x(selected_start), boundary_x(selected_end))
                else {
                    let segment = selection_spans_from_carets(stops, selected_start, selected_end);
                    unresolved_selection |= segment.is_empty();
                    spans.extend(segment);
                    continue;
                };
                let mut selected_stops = Vec::with_capacity(stops.len() + 2);
                selected_stops.push(TextCaret {
                    offset: selected_start,
                    x: start_x,
                });
                selected_stops.extend(
                    stops.iter().copied().filter(|caret| {
                        caret.offset > selected_start && caret.offset < selected_end
                    }),
                );
                selected_stops.push(TextCaret {
                    offset: selected_end,
                    x: end_x,
                });
                let segment =
                    selection_spans_from_carets(&selected_stops, selected_start, selected_end);
                unresolved_selection |= segment.is_empty();
                spans.extend(segment);
                continue;
            }
            let segment = selection_spans_from_carets(stops, selected_start, selected_end);
            unresolved_selection |= segment.is_empty();
            spans.extend(segment);
        }
    }
    if spans.is_empty() || unresolved_selection {
        spans.extend(selection_spans_from_carets(&layout.carets, start, end));
    }
    Some(merge_visual_spans(spans))
}

/// 扩展选区，使其完整覆盖被部分命中的 shaping cluster。
///
/// 连字会让多个 grapheme 共享同一个字形；src 内第二个 grapheme 的起止 caret
/// 往往落在同一 X 上，单靠停靠点会得到零宽选区。这里从当前视觉 run 内实际
/// 出现的 glyph cluster 起点推导逻辑区间 `[cluster_start, next_cluster_start)`，
/// 把落在区间内部的选区边界向外吸附到整个 cluster，再交给既有的停靠点几何。
fn expand_selection_to_shaping_clusters(
    run: &TextRun,
    glyphs: &[TextGlyph],
    text_len: usize,
    mut selected_start: usize,
    mut selected_end: usize,
) -> (usize, usize) {
    let run_end = run.range.end.min(text_len);
    if run.range.start >= run_end {
        return (selected_start, selected_end);
    }
    let mut cluster_starts = glyphs
        .iter()
        .filter(|glyph| glyph.offset >= run.range.start && glyph.offset < run_end)
        .map(|glyph| glyph.offset)
        .collect::<Vec<_>>();
    cluster_starts.sort_unstable();
    cluster_starts.dedup();
    for (index, &cluster_start) in cluster_starts.iter().enumerate() {
        let cluster_end = cluster_starts.get(index + 1).copied().unwrap_or(run_end);
        if cluster_end <= cluster_start {
            continue;
        }
        if selected_start > cluster_start && selected_start < cluster_end {
            selected_start = cluster_start;
        }
        if selected_end > cluster_start && selected_end < cluster_end {
            selected_end = cluster_end;
        }
    }
    (selected_start, selected_end)
}

pub(crate) fn preedit_origin_x(caret_x: f32, direction: TextDirection, width: f32) -> f32 {
    if direction == TextDirection::Rtl {
        caret_x - width
    } else {
        caret_x
    }
}

pub(crate) fn preedit_after_x(caret_x: f32, direction: TextDirection, width: f32) -> f32 {
    if direction == TextDirection::Rtl {
        caret_x - width
    } else {
        caret_x + width
    }
}

fn preedit_display_cursor(preedit: &Composition, display: &str, masked: bool) -> Option<usize> {
    let cursor = preedit.cursor()?;
    if !masked {
        return (cursor <= display.len() && display.is_char_boundary(cursor)).then_some(cursor);
    }
    let mapped = preedit.text().get(..cursor)?.chars().count();
    (mapped <= display.len()).then_some(mapped)
}

fn composition_cursor_x(shape: &VisualLineShape, cursor: Option<usize>) -> Option<f32> {
    let cursor = cursor?;
    shape
        .carets
        .iter()
        .find(|caret| caret.offset == cursor)
        .map(|caret| caret.x)
}

/// 把组合态光标映射到显示串坐标，并叠加 preedit 的方向化起点。
///
/// 密码模式的显示串由 `*` 组成，必须先把源文本 UTF-8 字节偏移换算为字符数，
/// 再在 shaped 显示串中查 caret；RTL preedit 的起点则必须从基础光标向左减去
/// 整段宽度。
pub(crate) fn preedit_cursor_x_in_shape(
    shape: &VisualLineShape,
    preedit: &Composition,
    display: &str,
    masked: bool,
    origin_x: f32,
) -> Option<f32> {
    let cursor = preedit_display_cursor(preedit, display, masked)?;
    composition_cursor_x(shape, Some(cursor)).map(|cursor_x| origin_x + cursor_x)
}

/// 最近一次 render 使用真实 `TextMetrics` 得到的 preedit 几何。
///
/// 事件阶段拿不到 `TextMetrics`，但同一份 preedit（仅光标移动/选区变化）的
/// IME 候选锚点仍应与绘制保持同源。缓存把真实宽度、方向与 caret X 表与显示串、
/// 文本样式、缩放和字体代次绑定；任一身份变化都立即退回近似路径。
#[derive(Clone, Debug)]
pub(crate) struct PreeditMetricsCache {
    display: String,
    style: TextStyle,
    typography: Option<TypographyStyle>,
    scale: f32,
    generation: FontGeneration,
    masked: bool,
    direction: TextDirection,
    width: f32,
    carets: Vec<TextCaret>,
}

impl PreeditMetricsCache {
    pub(crate) fn capture(
        display: &str,
        style: &TextStyle,
        typography: Option<&TypographyStyle>,
        scale: f32,
        generation: FontGeneration,
        masked: bool,
        shape: &VisualLineShape,
    ) -> Self {
        Self {
            display: display.to_owned(),
            style: *style,
            typography: typography.cloned(),
            scale,
            generation,
            masked,
            direction: shape.direction,
            width: shape.width,
            carets: shape.carets.clone(),
        }
    }

    pub(crate) fn matches(
        &self,
        display: &str,
        style: &TextStyle,
        typography: Option<&TypographyStyle>,
        scale: f32,
        generation: Option<FontGeneration>,
        masked: bool,
    ) -> bool {
        self.display == display
            && self.style == *style
            && self.typography.as_ref() == typography
            && (self.scale - scale).abs() <= 0.0001
            && generation == Some(self.generation)
            && self.masked == masked
    }

    pub(crate) fn after_x(
        &self,
        preedit: &Composition,
        display: &str,
        base_x: f32,
        approximate: &VisualLineShape,
    ) -> f32 {
        let cursor = preedit_display_cursor(preedit, display, self.masked);
        let origin = preedit_origin_x(base_x, self.direction, self.width);
        cursor
            .and_then(|cursor| {
                self.carets
                    .iter()
                    .find(|caret| caret.offset == cursor)
                    .map(|caret| origin + caret.x)
            })
            .or_else(|| {
                cursor.and_then(|cursor| {
                    approximate
                        .carets
                        .iter()
                        .find(|caret| caret.offset == cursor)
                        .map(|caret| origin + caret.x)
                })
            })
            .unwrap_or_else(|| preedit_after_x(base_x, self.direction, self.width))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PreeditPaintStyle {
    underline: Color,
    underline_width: f32,
    foreground: Option<Color>,
    background: Option<Color>,
}

fn composition_color(value: u32) -> Color {
    Color::from_rgb8(
        ((value >> 16) & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        (value & 0xFF) as u8,
    )
}

fn preedit_display_attributes(
    preedit: &Composition,
    display: &str,
    masked: bool,
) -> Vec<CompositionAttributeRange> {
    if preedit.attributes().is_empty() {
        return Vec::new();
    }
    if !masked || display == preedit.text() {
        return preedit.attributes().to_vec();
    }

    let mut offsets = Vec::with_capacity(preedit.text().chars().count() + 1);
    let mut masked_offset = 0usize;
    for (source_offset, _) in preedit.text().char_indices() {
        offsets.push((source_offset, masked_offset));
        masked_offset += 1;
    }
    offsets.push((preedit.text().len(), masked_offset));

    let map = |source: usize| {
        offsets.iter().find_map(|(source_offset, masked_offset)| {
            (*source_offset == source).then_some(*masked_offset)
        })
    };
    let mut remapped = Vec::with_capacity(preedit.attributes().len());
    for range in preedit.attributes() {
        let (Some(start), Some(end)) = (map(range.start), map(range.end)) else {
            continue;
        };
        if start < end && end <= display.len() {
            remapped.push(CompositionAttributeRange {
                start,
                end,
                attribute: range.attribute,
            });
        }
    }
    remapped.sort_unstable();
    remapped.dedup();
    remapped
}

fn preedit_paint_style(
    attributes: &[CompositionAttributeRange],
    start: usize,
    end: usize,
    underline_color: Color,
    error_color: Color,
) -> PreeditPaintStyle {
    let mut error = false;
    let mut emphasis = false;
    let mut thin = false;
    let mut foreground = None;
    let mut background = None;
    for range in attributes {
        if range.end <= start || range.start >= end {
            continue;
        }
        match range.attribute {
            CompositionAttribute::Input | CompositionAttribute::Underline => {}
            CompositionAttribute::TargetConverted | CompositionAttribute::TargetNotConverted => {
                emphasis = true
            }
            CompositionAttribute::Converted | CompositionAttribute::FixedConverted => thin = true,
            CompositionAttribute::InputError | CompositionAttribute::UnderlineError => {
                error = true;
            }
            CompositionAttribute::Foreground(value) => foreground = Some(composition_color(value)),
            CompositionAttribute::Background(value) => background = Some(composition_color(value)),
        }
    }
    let (underline, underline_width) = if error {
        (error_color, 2.0)
    } else if emphasis {
        (underline_color, 2.0)
    } else if thin {
        (underline_color, 1.0)
    } else {
        (underline_color, 1.5)
    };
    PreeditPaintStyle {
        underline,
        underline_width,
        foreground,
        background,
    }
}

fn preedit_cluster_spans(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    shape: &VisualLineShape,
) -> Vec<(Range<usize>, f32, f32)> {
    if text.is_empty() || shape.width <= 0.0 {
        return Vec::new();
    }
    let styled;
    let metrics: &dyn TextMetrics = match typography {
        Some(typography) => {
            styled = TypographyMetrics::new(metrics, typography);
            &styled
        }
        None => metrics,
    };
    let runs = if shape.runs.is_empty() {
        vec![TextRun {
            range: 0..text.len(),
            direction: shape.direction,
        }]
    } else {
        shape.runs.clone()
    };
    let semantic_bounds = visual_run_bounds(text.len(), &runs, &shape.visual_carets, shape.width);
    let mut fallback_bounds = Vec::with_capacity(runs.len());
    let mut pen = 0.0f32;
    for run in &runs {
        let start = run.range.start.min(text.len());
        let end = run.range.end.min(text.len()).max(start);
        let width = if start < end && text.is_char_boundary(start) && text.is_char_boundary(end) {
            finite_non_negative(metrics.measure_text(&text[start..end], style).w)
        } else {
            0.0
        };
        fallback_bounds.push((pen, pen + width));
        pen += width;
    }

    let boundaries = cluster_boundaries(text);
    let mut pieces = Vec::new();
    for (run_index, run) in runs.iter().enumerate() {
        let run_start = run.range.start.min(text.len());
        let run_end = run.range.end.min(text.len()).max(run_start);
        if run_end <= run_start
            || !text.is_char_boundary(run_start)
            || !text.is_char_boundary(run_end)
        {
            continue;
        }
        let (left, right) = semantic_bounds
            .as_ref()
            .and_then(|bounds| bounds.get(run_index).copied().flatten())
            .or_else(|| fallback_bounds.get(run_index).copied())
            .unwrap_or((0.0, 0.0));
        if right <= left {
            continue;
        }

        let mut stops: Vec<(usize, f32)> = Vec::new();
        for stop in &shape.visual_carets {
            if stop.run_index == run_index
                && stop.caret.offset >= run_start
                && stop.caret.offset <= run_end
            {
                stops.push((stop.caret.offset, stop.caret.x));
            }
        }
        for caret in &shape.carets {
            if caret.offset > run_start && caret.offset < run_end {
                stops.push((caret.offset, caret.x));
            }
        }
        stops.sort_by_key(|(offset, _)| *offset);
        stops.dedup_by_key(|(offset, _)| *offset);

        let mut run_pieces: Vec<(Range<usize>, f32)> = Vec::new();
        for pair in boundaries.windows(2) {
            let start = pair[0].max(run_start);
            let end = pair[1].min(run_end);
            if start >= end {
                continue;
            }
            let width = finite_non_negative(metrics.measure_text(&text[start..end], style).w);
            run_pieces.push((start..end, width));
        }
        if run_pieces.is_empty() {
            continue;
        }

        let all_stops = run_pieces.iter().all(|(range, _)| {
            let has_start = stops.iter().any(|(offset, _)| *offset == range.start);
            let has_end = stops.iter().any(|(offset, _)| *offset == range.end);
            has_start && has_end
        });
        if all_stops {
            for (range, _) in run_pieces {
                let start_x = stops
                    .iter()
                    .find(|(offset, _)| *offset == range.start)
                    .map(|(_, x)| *x)
                    .unwrap_or(left);
                let end_x = stops
                    .iter()
                    .find(|(offset, _)| *offset == range.end)
                    .map(|(_, x)| *x)
                    .unwrap_or(right);
                let x0 = start_x.min(end_x).clamp(left.min(right), left.max(right));
                let x1 = start_x.max(end_x).clamp(left.min(right), left.max(right));
                pieces.push((range, x0, x1));
            }
        } else {
            let total_measured: f32 = run_pieces.iter().map(|(_, width)| *width).sum();
            let span_width = finite_non_negative(right - left);
            let scale = if total_measured > 0.0 {
                span_width / total_measured
            } else {
                0.0
            };
            let rtl = matches!(run.direction, TextDirection::Rtl)
                || (run.direction == TextDirection::Auto && shape.direction == TextDirection::Rtl);
            let mut advance = 0.0f32;
            for (range, width) in run_pieces {
                let start = finite_non_negative(advance * scale);
                advance += width;
                let end = finite_non_negative(advance * scale);
                let (x0, x1) = if rtl {
                    (right - end, right - start)
                } else {
                    (left + start, left + end)
                };
                pieces.push((range, x0.min(x1), x0.max(x1)));
            }
        }
    }
    pieces.sort_by(|left, right| {
        left.1
            .total_cmp(&right.1)
            .then_with(|| left.2.total_cmp(&right.2))
    });
    pieces
}

fn draw_preedit_text(
    ctx: &mut dyn RenderCtx,
    display: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    shape: &VisualLineShape,
    origin: Pos,
) {
    if let Some(typography) = typography {
        if shape.runs.is_empty() {
            ctx.draw_text_directional_styled(origin, display, style, typography, shape.direction);
        } else {
            let baseline_offset = ctx.baseline_offset_styled(typography);
            ctx.draw_text_line_styled(
                origin,
                baseline_offset,
                display,
                style,
                typography,
                &shape.runs,
                shape.direction,
            );
        }
        return;
    }
    if shape.runs.is_empty() {
        ctx.draw_text_directional(origin, display, style, shape.direction);
    } else {
        ctx.draw_text_runs(origin, display, style, &shape.runs);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_preedit_text_clipped(
    ctx: &mut dyn RenderCtx,
    display: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    shape: &VisualLineShape,
    origin: Pos,
    x0: f32,
    x1: f32,
    line_h: f32,
) {
    if x1 - x0 <= 0.01 {
        return;
    }
    ctx.push_clip(Rect::new(
        origin.x + x0,
        origin.y - 4.0,
        x1 - x0,
        line_h + 8.0,
    ));
    draw_preedit_text(ctx, display, style, typography, shape, origin);
    ctx.pop_clip();
}

fn merge_colored_spans(mut spans: Vec<(f32, f32, Color)>) -> Vec<(f32, f32, Color)> {
    spans.retain(|(x0, x1, _)| x1 - x0 > 0.01);
    spans.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    let mut merged: Vec<(f32, f32, Color)> = Vec::with_capacity(spans.len());
    for (x0, x1, color) in spans {
        if let Some(last) = merged.last_mut() {
            if last.2 == color && x0 <= last.1 + 0.01 {
                last.1 = last.1.max(x1);
                continue;
            }
        }
        merged.push((x0, x1, color));
    }
    merged
}

/// 按 IME 属性分段绘制活动预编辑串。
///
/// 无属性时保持原有的整段绘制与统一下划线；有属性时按字素/视觉 run 分段
/// 绘制背景、前景色与下划线。前景色通过同一 shaping 结果的分区裁剪重绘实现，
/// 不重新 shaping 或重排字形；语义属性只影响装饰，不修改提交文本。
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_preedit_composition(
    ctx: &mut dyn RenderCtx,
    preedit: &Composition,
    display: &str,
    masked: bool,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    shape: &VisualLineShape,
    origin: Pos,
    line_h: f32,
) {
    if display.is_empty() || shape.width <= 0.0 {
        return;
    }
    let (underline_color, error_color) = {
        let theme = ctx.theme();
        (
            theme.style(Role::TEXT_INPUT, State::Focused).caret,
            theme.error_color(),
        )
    };
    let attributes = preedit_display_attributes(preedit, display, masked);
    if attributes.is_empty() {
        draw_preedit_text(ctx, display, style, typography, shape, origin);
        ctx.fill_rect(
            Rect::new(origin.x, origin.y + line_h - 2.0, shape.width, 1.5),
            underline_color,
        );
        return;
    }

    let ctx_metrics: &dyn TextMetrics = &*ctx;
    let pieces = preedit_cluster_spans(ctx_metrics, display, style, typography, shape);
    if pieces.is_empty() {
        draw_preedit_text(ctx, display, style, typography, shape, origin);
        ctx.fill_rect(
            Rect::new(origin.x, origin.y + line_h - 2.0, shape.width, 1.5),
            underline_color,
        );
        return;
    }
    let styled: Vec<_> = pieces
        .into_iter()
        .map(|(range, x0, x1)| {
            let paint = preedit_paint_style(
                &attributes,
                range.start,
                range.end,
                underline_color,
                error_color,
            );
            (range, x0, x1, paint)
        })
        .collect();

    let backgrounds = merge_colored_spans(
        styled
            .iter()
            .filter_map(|(_, x0, x1, paint)| paint.background.map(|color| (*x0, *x1, color)))
            .collect(),
    );
    for (x0, x1, color) in backgrounds {
        ctx.fill_rect(Rect::new(origin.x + x0, origin.y, x1 - x0, line_h), color);
    }

    let foregrounds = merge_colored_spans(
        styled
            .iter()
            .filter_map(|(_, x0, x1, paint)| paint.foreground.map(|color| (*x0, *x1, color)))
            .collect(),
    );
    if foregrounds.is_empty() {
        draw_preedit_text(ctx, display, style, typography, shape, origin);
    } else {
        let covered =
            merge_visual_spans(foregrounds.iter().map(|(x0, x1, _)| (*x0, *x1)).collect());
        let mut cursor = 0.0f32;
        for (x0, x1) in covered {
            let x0 = x0.clamp(0.0, shape.width);
            let x1 = x1.clamp(0.0, shape.width);
            if x0 > cursor + 0.01 {
                draw_preedit_text_clipped(
                    ctx, display, style, typography, shape, origin, cursor, x0, line_h,
                );
            }
            cursor = cursor.max(x1);
        }
        if cursor + 0.01 < shape.width {
            draw_preedit_text_clipped(
                ctx,
                display,
                style,
                typography,
                shape,
                origin,
                cursor,
                shape.width,
                line_h,
            );
        }

        let mut groups: Vec<(Color, Vec<(f32, f32)>)> = Vec::new();
        for (x0, x1, color) in foregrounds {
            if let Some((_, spans)) = groups.iter_mut().find(|(existing, _)| *existing == color) {
                spans.push((x0, x1));
            } else {
                groups.push((color, vec![(x0, x1)]));
            }
        }
        for (color, spans) in groups {
            let mut colored_style = *style;
            colored_style.fg = color;
            for (x0, x1) in spans {
                draw_preedit_text_clipped(
                    ctx,
                    display,
                    &colored_style,
                    typography,
                    shape,
                    origin,
                    x0.clamp(0.0, shape.width),
                    x1.clamp(0.0, shape.width),
                    line_h,
                );
            }
        }
    }

    let mut underlines: Vec<(f32, f32, Color, f32)> = styled
        .iter()
        .filter_map(|(_, x0, x1, paint)| {
            (x1 - x0 > 0.01).then_some((*x0, *x1, paint.underline, paint.underline_width))
        })
        .collect();
    underlines.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    let mut merged: Vec<(f32, f32, Color, f32)> = Vec::with_capacity(underlines.len());
    for (x0, x1, color, width) in underlines {
        if let Some(last) = merged.last_mut() {
            if last.2 == color && (last.3 - width).abs() <= 0.01 && x0 <= last.1 + 0.01 {
                last.1 = last.1.max(x1);
                continue;
            }
        }
        merged.push((x0, x1, color, width));
    }
    let underline_y = origin.y + line_h - 2.0;
    for (x0, x1, color, width) in merged {
        ctx.fill_rect(Rect::new(origin.x + x0, underline_y, x1 - x0, width), color);
    }
}

/// 把原串字节偏移映射到单行归一化后的字节偏移。
///
/// - 普通字符保持字节偏移；
/// - 分隔符本身映射为空格，长度可能变化（U+0085 2→1，U+2028/9 3→1）；
/// - CRLF 的中点（落在 CR 与 LF 之间）仍映射到空格之前，跨过 LF 后才算
///   跨过整个分隔符。
pub(crate) fn single_line_offset(text: &str, offset: usize) -> usize {
    let mut limit = offset.min(text.len());
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let mut source = 0usize;
    let mut normalized = 0usize;
    while source < limit {
        let ch = text[source..].chars().next().unwrap_or('\0');
        if ch == '\r' {
            source += 1;
            if text.as_bytes().get(source) == Some(&b'\n') {
                if source < limit {
                    source += 1;
                    normalized += 1;
                }
            } else {
                normalized += 1;
            }
        } else if is_single_line_separator(ch) {
            source += ch.len_utf8();
            normalized += 1;
        } else {
            source += ch.len_utf8();
            normalized += ch.len_utf8();
        }
    }
    normalized
}

fn single_line_snapshot(text: impl Into<String>, offsets: [usize; 2]) -> (String, [usize; 2]) {
    let text = text.into();
    if !text.chars().any(is_single_line_separator) {
        let len = text.len();
        return (text, offsets.map(|offset| offset.min(len)));
    }
    let offsets = offsets.map(|offset| single_line_offset(&text, offset));
    (single_line_text(text), offsets)
}

/// 单行输入的角色参数化实现；对外请使用 [`TextInput`] 或 [`SearchField`]。
///
/// `SEARCH` 只选择无障碍语义：`false` 报 [`Role::TEXT_INPUT`]，`true`
/// 报 [`Role::SEARCH_INPUT`]。布局、事件、IME、剪贴板与全部编辑 API
/// 完全共用同一实现。
pub struct TextInputBase<const SEARCH: bool> {
    id: String,
    /// **无障碍名称**（读屏器念的名字；空 = 未提供）。
    ///
    /// 与 `value` 分开：`value` 是**内容**（"可编辑文本"），名字是"这个框是干什么的"（"备注"）。
    /// 旧实现没有名字时拿内容顶替，读屏器只会念内容，用户不知道输入框的用途。
    a11y_label: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    buffer: TextBuffer,
    style: TextStyle,
    /// `true` = 应用显式调用过 `.style(..)`；正文前景/背景与装饰不再从主题派生。
    style_explicit: bool,
    /// 最近一次 `render` 读取的主题正文色；事件/IME 近似路径复用它保持缓存一致。
    theme_fg: Option<Color>,
    /// 可选的完整 Typography 样式（font family / weight / style / fallback /
    /// language / 行高）。未设置时继续走旧 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    padding: Edges,
    /// `true` = 应用显式调用过 `.padding(..)`，令牌默认内距不得覆盖。
    padding_explicit: bool,
    /// 最近一次 measure/arrange/render 使用的主题令牌。
    ///
    /// 事件与 IME 路径拿不到主题，但点击命中、光标与绘制内框必须和布局同源，
    /// 因此在布局/绘制时缓存一份。
    theme_tokens: ThemeTokens,
    /// **最近一次布局用到的 DPI 缩放**：`render`/`event` 路径拿不到 `metrics`，
    /// 但内边距要按同一口径缩放，所以在 measure/arrange 时缓存下来。
    ui_scale: f32,
    item: FlexItem,
    rect: Rect,

    /// 字符排版表（measure/render 时按需重建）。
    layout: Vec<GlyphX>,
    /// 未按逻辑字节去重的全部视觉停靠点；仅 bidi 左右导航使用。
    visual_stops: Vec<VisualStop>,
    /// 当前光标最近一次落到的视觉停靠点（字节 + X），用于 bidi 边界亲和性。
    visual_caret_hint: Option<(usize, f32)>,
    /// 最近一次排版使用的视觉 run；选区按 run 切分时复用。
    layout_runs: Vec<TextRun>,
    layout_width: f32,
    /// 当前单行文本的基础方向；绘制必须与排版使用同一 shaping 上下文。
    layout_direction: TextDirection,
    /// 最近一次真实排版的首行基线偏移（`line.baseline - line.top`），
    /// 供 styled 单行绘制与排版几何保持一致。
    layout_baseline: f32,
    /// 权威排版表需要按 `TextMetrics` 重建。
    ///
    /// 事件阶段的近似表不能清这个标记：它只够命中测试兜底，
    /// 真正的 shaped caret / glyph 位置必须等下一次 `measure` / `render`。
    layout_dirty: bool,
    /// 事件阶段使用的近似排版表需要重建。
    ///
    /// 与 `layout_dirty` 分开：编辑后可以先重建近似表处理同帧点击，
    /// 但下一次 render 仍必须走真实 `TextMetrics` 重排。
    layout_approx_dirty: bool,
    /// 半角/全角字符宽度（最近一次按真实度量排版时实测）。
    ///
    /// 为什么缓存：**事件阶段拿不到 `TextMetrics`**，而编辑只返回 `Redraw`
    /// （不会重排），于是"同一帧里先删字、再点击"会用**旧排版表**映射坐标 ——
    /// 光标/选区落点偏移一个字符。有了这两个宽度，事件里可以就地重建排版表。
    cell_w: f32,
    wide_w: f32,
    /// 上次真实排版使用的 DPI / 字体代次；任一变化都必须重排。
    layout_scale: f32,
    layout_generation: Option<FontGeneration>,

    /// 水平滚动：文本比可视区宽时，保证光标可见。
    scroll_x: f32,
    /// 最近一次 arrange 得到的内容宽度。
    inner_w: f32,
    /// 最近一次布局的行高（物理像素）；IME 候选锚点必须与文字同一 DPI。
    line_h: f32,

    focused: bool,
    /// 焦点环是否可见（`:focus-visible`）：指针点击聚焦为 false，键盘/程序化聚焦为 true。
    focus_visible: bool,
    /// 外部注入的控件样式（`None` = 走主题）。
    /// 注意：不能叫 `style`——本结构已有 `style: TextStyle`（文本样式）。
    widget_style: Option<crate::style::WidgetStyle>,
    dragging: bool,
    /// 本控件是否发起并仍持有指针捕获。
    ///
    /// `UiTree` 只保存一个全局捕获者；组件必须自己记录所有权。MouseUp
    /// 会沿 Capture → Target → Bubble 路由，祖先也可能收到事件；无条件
    /// 请求 `Release` 会误清子控件或其他控件的捕获。
    capture_owned: bool,
    caret_visible: bool,
    last_blink: Instant,
    /// 上一次左键按下的时间与位置：用于识别**双击**（选词）。
    last_click: Option<(Instant, Pos)>,
    /// 双击选词的最大间隔；未显式设置时跟随 `EventCtx` 中的平台值。
    double_click_window: Duration,
    /// `true` = 应用显式设置过间隔，平台注入值不得覆盖。
    double_click_window_explicit: bool,

    /// IME 组合态：画成覆盖层，不进 buffer。
    preedit: Composition,
    /// 最近一次真实渲染的 preedit 度量；不回写正文布局表。
    preedit_metrics: Option<PreeditMetricsCache>,

    clipboard: Box<dyn Clipboard>,
    /// 内容版本：文本变化时 +1，供布局缓存判断。
    version: u64,
    /// IME surrounding-text 快照修订号；已提交正文或选区变化时递增，瞬时 preedit 不推进。
    text_store_revision: TextStoreRevision,
    /// 禁用：不参与 Tab，也不接收事件。
    disabled: bool,
    /// 密码模式：渲染与语义全部打码（原文仍可从 `text()` 读到）。
    password: bool,
    /// 占位提示（不进 buffer，空文本时临时绘制）。
    placeholder: Option<String>,
    /// 文本变化回调：用户编辑、粘贴、撤销、IME 提交与 RPC 写入都会触发。
    ///
    /// 程序侧 [`TextInput::set_text`] / [`TextInput::clear`] 是"外部同步状态"，
    /// 不触发回调，避免应用在回写自己的数据时收到伪事件。
    on_change: Option<TextCallback>,
    /// 文本变化命令：参数为 `{"text", "len", "cursor", "anchor"}`。
    change_command: Option<Command>,
    /// 提交回调：单行输入按 Enter 时触发（字符不插入缓冲区）。
    on_submit: Option<TextCallback>,
    /// 提交命令：参数同变化命令；单行输入按 Enter 时发出。
    submit_command: Option<Command>,
    /// 真实文本编辑计数；光标移动、选区变化与滚动不会递增。
    text_epoch: u64,
}

/// 单行文本输入框：光标、选区、滚动、剪贴板、IME。
///
/// 无障碍角色为 [`Role::TEXT_INPUT`]；搜索语义请用 [`SearchField`]。
pub type TextInput = TextInputBase<false>;

/// 搜索输入框。
///
/// 与 [`TextInput`] 复用单行编辑、IME、剪贴板、光标/选区与全部编辑 API；
/// 唯一区别是 [`Widget::role`] 报 [`Role::SEARCH_INPUT`]。搜索建议与提交
/// 逻辑由应用层通过同一事件/命令契约接入。
pub type SearchField = TextInputBase<true>;

impl<const SEARCH: bool> TextInputBase<SEARCH> {
    /// 新建一个空输入框，默认样式（深色底 + 白字），未聚焦。
    ///
    /// 输入：`id`（树内唯一）。返回：未挂载的组件。
    /// 副作用：无（不读剪贴板、不订阅）。
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            id,
            a11y_label: String::new(),
            key,
            buffer: TextBuffer::new(),
            style: TextStyle::fg(Color::WHITE).with_bg(Color::rgba(0.10, 0.11, 0.14, 1.0)),
            style_explicit: false,
            theme_fg: None,
            typography: None,
            padding: Edges::ZERO,
            padding_explicit: false,
            theme_tokens: ThemeTokens::DEFAULT,
            ui_scale: 1.0,
            item: FlexItem::default(),
            rect: Rect::ZERO,
            layout: Vec::new(),
            visual_stops: Vec::new(),
            visual_caret_hint: None,
            layout_runs: Vec::new(),
            layout_width: 0.0,
            layout_direction: TextDirection::Ltr,
            layout_baseline: 0.0,
            layout_dirty: true,
            layout_approx_dirty: true,
            cell_w: 8.0,
            wide_w: 16.0,
            layout_scale: 0.0,
            layout_generation: None,
            scroll_x: 0.0,
            inner_w: 0.0,
            line_h: 16.0,
            focused: false,
            focus_visible: false,
            widget_style: None,
            dragging: false,
            capture_owned: false,
            caret_visible: true,
            last_blink: Instant::now(),
            last_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            preedit: Composition::empty(),
            preedit_metrics: None,
            clipboard: Box::new(NullClipboard),
            version: 0,
            text_store_revision: TextStoreRevision::new(0),
            disabled: false,
            password: false,
            placeholder: None,
            on_change: None,
            change_command: None,
            on_submit: None,
            submit_command: None,
            text_epoch: 0,
        }
    }

    /// 无障碍名称（读屏器念的名字）。
    ///
    /// 见 `Switch::label` 的说明：没有名字时**不再拿内容顶替** —— 内容属于 `value`。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.a11y_label = text.into();
        self
    }

    /// 密码模式（构建器）：渲染与 `semantics()` 全部打码，`text()` 仍返回原文。
    ///
    /// 打码范围：正文每个字符画 `*`（空格也画，否则长度不可见）、IME 预编辑串
    /// 同样打码、`semantics().label/value/state("text")` 全部替换为 `*`，
    /// 并置 `sensitive = true`（网关二次脱敏）。
    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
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

    /// 运行时开关密码模式（**不自动标脏**：调用方随后必须 `invalidate(id)`，
    /// 因为渲染结果变了但尺寸不变，不需要 `mark_layout_dirty`）。
    pub fn set_password(&mut self, on: bool) {
        if self.password == on {
            return;
        }
        self.password = on;
        // **布局表必须重建**：密码模式画的是 `*`，字宽与明文不同（CJK 尤其明显）。
        // 只让调用方 `invalidate(id)` 只能刷新像素，命中测试/光标位置仍按明文宽度算。
        self.mark_layout_dirty();
        self.bump_text_store_revision();
    }

    /// 占位提示（构建器）：**不进 `TextBuffer`**，只在
    /// `buffer.text().is_empty() && !preedit.is_active()` 时以暗灰绘制。
    ///
    /// 不参与布局、不参与语义；文本一变就自动消失。
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }

    /// 文本变化回调：`(最新全文)`。
    ///
    /// 触发时机包括键入、粘贴、剪切、退格/删除、撤销/重做、IME 提交，以及
    /// RPC/无障碍的 `set_text` / `insert_text`。光标移动、选区变化、滚动和
    /// 密码/占位提示切换**不会**触发。
    ///
    /// 程序侧 [`TextInput::set_text`] / [`TextInput::clear`] 不触发：那是应用
    /// 把自己的状态同步给控件，不应再收到一条"用户改了文本"的伪事件。
    /// 密码模式下回调拿到的是原文（应用仍需要提交真实值）；语义树与渲染才打码。
    pub fn on_change(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 文本变化命令：每次真实编辑发出一条，参数为
    /// `{"text": String, "len": usize, "cursor": usize, "anchor": usize}`。
    ///
    /// 适合单向数据流：应用在 `Host::command` 中接收全文，不需要每帧轮询控件。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 提交回调：单行输入按 `Enter` 时触发，参数为当前全文。
    ///
    /// `Enter` 不会插入换行；聚焦、未聚焦时都只有真实按键路径会触发。
    /// 自动重复的 Enter 会被框架的重复键规则吞掉，不会连续提交。
    pub fn on_submit(mut self, f: impl FnMut(&str) + 'static) -> Self {
        self.on_submit = Some(Box::new(f));
        self
    }

    /// 提交命令：单行输入按 `Enter` 时发出，参数同 [`TextInput::change_command`]。
    pub fn submit_command(mut self, cmd: Command) -> Self {
        self.submit_command = Some(cmd);
        self
    }

    /// 设置初始文本，并把光标放到末尾。
    ///
    /// 输入：任意文本（含中文/emoji）。返回：自身（构建器）。
    /// 副作用：版本号 +1、标记布局失效（挂载后调用会触发一次重排）。
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.reset_text_state(text);
        self.touch();
        self
    }

    /// 覆盖文本样式（前景/背景/粗体等）。
    ///
    /// 返回：自身。副作用：标记布局失效（字体变化会影响测量宽度）。
    pub fn style(mut self, style: TextStyle) -> Self {
        self.style = style;
        self.style_explicit = true;
        self.mark_layout_dirty();
        self
    }

    /// 设置完整 Typography 样式（font family / weight / style / fallback /
    /// language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，度量、shaping、光标/选区、
    /// IME 预编辑与绘制都绑定到该样式的字体轴；前景色、背景色与装饰仍来自
    /// [`TextInputBase::style`]。与 [`TextLabel::typography`](crate::TextLabel::typography)
    /// 采用同一 opt-in 契约。
    ///
    /// 返回：自身。副作用：标记布局失效。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self.mark_layout_dirty();
        self
    }

    /// 显式设置内边距（文字与边框的距离），优先于主题控件令牌。
    ///
    /// **量的单位是 DIP**：实际值 = `padding × metrics.scale()`（与 `Flex` 同口径）。
    ///
    /// 返回：自身。副作用：影响 `measure` 结果，挂载后改需自行触发重排。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self.padding_explicit = true;
        self
    }

    /// 当前内边距（DIP）：显式配置优先，否则读取 `ControlMetrics` 令牌。
    fn padding_dip(&self) -> Edges {
        if self.padding_explicit {
            self.padding
        } else {
            Edges::symmetric(
                self.theme_tokens.control.padding_x,
                self.theme_tokens.control.padding_y,
            )
        }
    }

    /// **实际内边距**：DIP 值乘 `scale`（DPI 策略同 `Flex`）。
    ///
    /// 为什么必须缩放：容器 `Flex::padding` 自 v0.2.0 起按 DPI 缩放，而输入框内部
    /// padding 若还是固定像素，125% 下输入框内边距会比周围留白更紧 ——
    /// "一半缩放一半不缩放"的问题会从容器搬进控件（审查 P1-6）。
    fn padding_scaled(&self, scale: f32) -> Edges {
        let padding = self.padding_dip();
        Edges {
            left: padding.left * scale,
            top: padding.top * scale,
            right: padding.right * scale,
            bottom: padding.bottom * scale,
        }
    }

    /// 设置 flex 伸缩参数（宽/高策略）。
    ///
    /// 返回：自身。副作用：无（只在父容器 `measure` 时被读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 禁用后不参与 Tab 遍历，也不接收任何事件。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 替换剪贴板实现（默认 `NullClipboard`：Ctrl+C/V 无效果）。
    ///
    /// 输入：`Box<dyn Clipboard>`（应用层接系统剪贴板）。
    /// 返回：自身。副作用：无（只换实现，不读写）。
    pub fn with_clipboard(mut self, clipboard: Box<dyn Clipboard>) -> Self {
        self.clipboard = clipboard;
        self
    }

    // ---------- 只读访问（测试 / 语义树） ----------

    /// 运行时设置文本（预填用）：重置光标到末尾、清空选区与预编辑。
    ///
    /// 输入：任意文本（含中文/emoji；非法 UTF-8 由 `&str` 类型排除）。
    /// 副作用：`version += 1` → `layout_version()` 变 → 测量缓存失效；
    /// **不自动标脏**（组件碰不到 `UiTree`）：调用方随后必须
    /// `tree.mark_layout_dirty(id)` + `tree.invalidate(id)`。
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.reset_text_state(text);
        self.touch();
    }

    /// 清空文本、光标、选区与预编辑（等价于 `set_text("")`）。
    ///
    /// 副作用：同 [`TextInput::set_text`]（版本 +1、需调用方标脏）。
    pub fn clear(&mut self) {
        self.set_text("");
    }

    /// 当前文本内容（不含 IME 预编辑串）。
    ///
    /// 返回：`&str`（借用内部缓冲，零拷贝）。副作用：无。
    /// 当前预编辑串（IME 组字中的拼音）。
    ///
    /// **读取用**：预编辑串与 `buffer` 是两份独立状态，提交（`UiEvent::Text`）
    /// 时必须清空，否则会与提交后的正文重叠渲染。
    pub fn preedit(&self) -> &str {
        self.preedit.text()
    }

    /// 当前正文（不含预编辑串）。
    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// 底层文本缓冲（含光标/选择/撤销等全部状态）。
    ///
    /// 返回：只读引用。副作用：无。复杂编辑逻辑（按行取文本等）走它。
    pub fn buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    /// 光标字节偏移（不是字符数；中文/emoji 各占多字节）。
    ///
    /// 返回：`0..=len_bytes()`。副作用：无。
    /// 注意：用它切字符串前必须确认落在 UTF-8 边界上（`TextBuffer` 保证是）。
    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    /// 选择锚点（Shift+方向键选区的另一端）。
    ///
    /// 返回：字节偏移；没有选区时等于 `cursor()`。副作用：无。
    pub fn anchor(&self) -> usize {
        self.buffer.anchor()
    }

    /// 当前选区（已排序的 `[start, end)` 字节区间）。
    ///
    /// 返回：`None` = 无选区（光标与锚点重合）。副作用：无。
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.buffer.selection()
    }

    /// 当前只读文本存储修订号。
    ///
    /// 已提交正文或正文选区变化时递增；瞬时 preedit 生命周期、纯滚动、DPI 与
    /// 光标闪烁不推进。异步平台回调必须携带并核对该值，过期结果不得写回。
    pub fn text_store_revision(&self) -> TextStoreRevision {
        self.text_store_revision
    }

    /// 截取一个经校验的只读 IME surrounding-text 快照。
    ///
    /// `window` 是完整正文中的 UTF-8 字节半开区间，两端必须落在字素簇边界；
    /// 正文选区必须完整落在窗口内。密码模式、活动 IME 组合态、禁用状态及
    /// 非法窗口一律 fail closed 返回 `None`，不会返回明文、裁剪或猜测结果。
    pub fn text_store_snapshot(
        &self,
        window: Range<usize>,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.password || self.disabled {
            return None;
        }
        TextStoreSnapshot::capture(
            self.text_store_revision,
            self.buffer.text(),
            window,
            DocumentSelection::new(self.buffer.anchor(), self.buffer.cursor()),
            true,
            self.preedit.is_active(),
            capabilities,
        )
    }

    /// 组件自己记录的聚焦状态（框架 `Focus` 事件的镜像）。
    ///
    /// 返回：`true` 表示正在接收键盘输入。副作用：无。
    ///
    /// **契约**：权威来源是 `UiTree::focus()`；正常路径下两者一致
    /// （框架派发 `UiEvent::Focus(bool)` 时本字段同步更新）。
    /// 若出现不一致，说明有代码绕过了框架直接改 `focused` 字段——那是调用方的 bug，
    /// 不是 `is_focused` 的责任（它只如实反映镜像值）。
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// 水平滚动偏移（文本比可视区宽时，为保证光标可见而滚动）。
    ///
    /// 返回：像素偏移（0 表示没滚动）。副作用：无。
    pub fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    // ---------- 内部 ----------

    /// 用新文本整体替换缓冲，并丢弃所有只对旧文本有意义的临时状态。
    ///
    /// 选区/光标由新的 [`TextBuffer`] 重置到末尾；IME 预编辑串、拖拽与
    /// 双击判定、水平滚动都必须一起清掉。否则一次程序化替换后，下一帧仍可能
    /// 画出上一个组合串，或把新输入拼到早已删除的旧文本位置上。
    fn reset_text_state(&mut self, text: impl Into<String>) {
        self.buffer = TextBuffer::from_text(single_line_text(text));
        self.preedit.clear();
        self.dragging = false;
        self.last_click = None;
        self.scroll_x = 0.0;
    }

    /// 只在本控件确实持有捕获时请求释放。
    ///
    /// 返回：`true` = 这次调用发出了 `Release`。无论是否发出，所有权标记
    /// 都会在调用后清掉，避免同一次拖拽重复释放。
    fn release_own_capture(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.capture_owned {
            return false;
        }
        self.capture_owned = false;
        ctx.release_pointer_capture();
        true
    }

    fn touch(&mut self) {
        self.version += 1;
        self.bump_text_store_revision();
        self.mark_layout_dirty();
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.visual_caret_hint = None;
    }

    fn bump_text_store_revision(&mut self) {
        self.text_store_revision = self.text_store_revision.next();
    }

    /// 事件处理期间会被已提交正文或选区改变的最小状态。
    ///
    /// 用前后签名补齐导航/鼠标/平台选区等不经过 `touch()` 的路径，避免平台
    /// 异步 surrounding-text 回调拿旧修订号覆盖新状态。瞬时 preedit 生命周期
    /// 不属于已提交状态，不能推进修订号，否则组合前的删除事务会被错误拒绝。
    fn text_store_signature(&self) -> (u64, usize, usize) {
        (self.text_epoch, self.buffer.anchor(), self.buffer.cursor())
    }

    fn mark_layout_dirty(&mut self) {
        self.layout_dirty = true;
        self.layout_approx_dirty = true;
    }

    /// 解析正文文字样式：未显式调用 `.style(..)` 时前景色跟随当前主题状态；
    /// 显式样式（含颜色/背景/装饰）始终优先。
    fn resolved_text_style(&self) -> TextStyle {
        let mut style = self.style;
        if !self.style_explicit {
            if let Some(fg) = self.theme_fg {
                style.fg = fg;
            }
        }
        style
    }

    /// 把旧 [`TextStyle`] 的字体轴投影到完整 [`TypographyStyle`]。
    ///
    /// 未显式覆盖时颜色来自主题，显式 `.style(..)` 时颜色、背景与装饰
    /// 保持调用方设置；字号、字重与斜体由 typography 决定。
    fn styled_text_style(&self, typography: &TypographyStyle) -> TextStyle {
        let mut style = self.resolved_text_style();
        style.size = typography.size();
        style.bold = typography.weight().get() >= 600;
        style.italic = matches!(
            typography.style(),
            y901_ui::FontStyle::Italic | y901_ui::FontStyle::Oblique
        );
        style
    }

    /// 当前文本样式的行高（物理像素）：未设置 typography 时走旧路径，
    /// 设置后按 `TypographyStyle` 的 line-height 策略应用于 styled 行高。
    fn line_height_with(&self, metrics: &dyn TextMetrics) -> f32 {
        match &self.typography {
            Some(typography) => typography
                .line_height()
                .resolve(metrics.line_height_styled(typography)),
            None => metrics.line_height(&self.style),
        }
    }

    /// 文本真的被编辑时调用：常规脏标记 + 变更计数。
    fn touch_text(&mut self) {
        self.touch();
        self.text_epoch = self.text_epoch.wrapping_add(1);
    }

    fn apply_text_edit(&mut self, edit: impl FnOnce(&mut TextEdit<'_>) -> bool) -> bool {
        let changed = {
            let mut session = TextEdit::new(&mut self.buffer, &mut self.preedit);
            edit(&mut session)
        };
        if changed {
            self.touch_text();
        }
        changed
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

    /// `Enter` 的统一提交出口。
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

    /// 用任意"字符 → 宽度"函数重建排版表。
    ///
    /// 只写表，不负责清脏标记：调用方必须明确这次是近似表还是权威表。
    fn layout_with(&mut self, mut width_of: impl FnMut(char) -> f32) {
        self.layout.clear();
        self.layout_runs.clear();
        let text_len = self.buffer.text().len();
        let mut pen = 0.0;
        // **密码模式按 `*` 的宽度排版**：渲染时每个字符画一个 `*`，
        // 而旧实现仍按**原文**逐字量宽 —— 一个 CJK/emoji 是两格宽，
        // 于是"画出来的 `*` 串"比"算出来的坐标"窄一半：光标浮在文字右侧，
        // 选区高亮越过可见文本，点击也映射到错误的字节。
        // 每个字符仍保留一条 `GlyphX`（字节位置来自原文），
        // 所以光标/选区/命中的字节偏移语义不变。
        // 先实测两类代表字符：事件阶段没有度量能力，靠这两个值就地重排。
        self.cell_w = width_of('M').max(0.0);
        self.wide_w = width_of('中').max(self.cell_w);
        let mask_w = if self.password {
            Some(width_of('*').max(0.0))
        } else {
            None
        };
        for (byte, ch) in self.buffer.text().char_indices() {
            let w = mask_w.unwrap_or_else(|| width_of(ch).max(0.0));
            self.layout.push(GlyphX { byte, x: pen });
            pen += w;
        }
        // 末尾也保留一个停靠点：shaped RTL 的末尾光标可能在 x=0，
        // 不能再靠“查不到就返回 layout_width”的旧约定。
        self.layout.push(GlyphX {
            byte: text_len,
            x: pen,
        });
        if text_len > 0 {
            self.layout_runs.push(TextRun {
                range: 0..text_len,
                direction: TextDirection::Ltr,
            });
        }
        self.layout_width = pen;
        self.visual_stops.clear();
        self.visual_stops
            .extend(self.layout.iter().map(|glyph| VisualStop {
                byte: glyph.byte,
                x: glyph.x,
                run_index: 0,
            }));
        self.visual_caret_hint = None;
    }

    /// 用**缓存的字符宽度**就地重建排版表（事件阶段用，不需要 `TextMetrics`）。
    ///
    /// 精度：与真实度量同阶（分类宽度来自上一次实测），足以让"编辑后立刻点击"
    /// 的落点正确；下一次 `render` 仍会用真实度量重建一次。
    fn relayout_cached(&mut self) {
        if !self.layout_approx_dirty {
            return;
        }
        let (cell_w, wide_w) = (self.cell_w, self.wide_w);
        if self.password {
            self.layout_with(|ch| {
                if (ch as u32) >= 0x2E80 {
                    wide_w
                } else {
                    cell_w
                }
            });
            self.layout_direction = TextDirection::Ltr;
        } else {
            let text = self.buffer.text();
            let shape = visual_line_approx(text, 0..text.len(), |ch| {
                if (ch as u32) >= 0x2E80 {
                    wide_w
                } else {
                    cell_w
                }
            });
            self.layout = shape
                .carets
                .iter()
                .map(|caret| GlyphX {
                    byte: caret.offset.min(text.len()),
                    x: finite_non_negative(caret.x),
                })
                .collect();
            if self.layout.is_empty() {
                self.layout.push(GlyphX { byte: 0, x: 0.0 });
            }
            self.visual_stops = if shape.visual_carets.is_empty() {
                self.layout
                    .iter()
                    .map(|glyph| VisualStop {
                        byte: glyph.byte,
                        x: glyph.x,
                        run_index: 0,
                    })
                    .collect()
            } else {
                shape
                    .visual_carets
                    .iter()
                    .map(|stop| VisualStop {
                        byte: stop.caret.offset.min(text.len()),
                        x: finite_non_negative(stop.caret.x),
                        run_index: stop.run_index,
                    })
                    .collect()
            };
            sort_visual_stops(&mut self.visual_stops);
            self.visual_caret_hint = None;
            self.layout_width = shape.width;
            self.layout_direction = shape.direction;
            self.layout_runs = shape.runs;
        }
        // 近似表只服务当前事件里的命中/IME；权威 shaped 排版仍待
        // `measure` / `render` 用 TextMetrics 重建。
        self.layout_approx_dirty = false;
    }

    fn layout_from_metrics(&mut self, metrics: &dyn TextMetrics) {
        self.ui_scale = metrics.scale();
        // 行高属于度量身份的一部分：只发生 DPI/字体变化时，render 不会重新
        // arrange，必须在这里同步，否则光标、IME 锚点与选区仍用旧行高。
        self.line_h = self.line_height_with(metrics);
        let metrics_changed = (metrics.scale() - self.layout_scale).abs() > 0.0001
            || self.layout_generation != Some(metrics.font_generation());
        if !self.layout_dirty && !metrics_changed {
            return;
        }
        self.layout_scale = metrics.scale();
        self.layout_generation = Some(metrics.font_generation());
        let typography = self.typography.clone();
        let styled;
        let metrics: &dyn TextMetrics = match &typography {
            Some(typography) => {
                styled = TypographyMetrics::new(metrics, typography);
                &styled
            }
            None => metrics,
        };
        let style = match &typography {
            Some(typography) => self.styled_text_style(typography),
            None => self.resolved_text_style(),
        };
        if self.password {
            self.layout_with(|ch| TextBuffer::char_width(ch, metrics, &style));
            self.layout_direction = TextDirection::Ltr;
            self.layout_baseline = metrics.baseline_offset(&style);
            self.layout_dirty = false;
            self.layout_approx_dirty = false;
            return;
        }

        self.cell_w = TextBuffer::char_width('M', metrics, &style).max(0.0);
        self.wide_w = TextBuffer::char_width('中', metrics, &style).max(self.cell_w);

        let text = self.buffer.text();
        // 单行输入只需要一行行盒；`max_width = 0` 明确关闭自动折行。
        // 比例引擎优先使用完整方向化 shaping，其次兼容旧 `shaped_line`，
        // 最后按字素簇线性增量度量——三条路径都不会逐个前缀重测。
        let engine = match &typography {
            Some(typography) => ProportionalEngine::new(metrics)
                .with_line_height(typography.line_height())
                .with_typography_geometry(),
            None => ProportionalEngine::new(metrics),
        };
        let laid = engine.layout_shared(text, &style, 0.0);
        self.layout_baseline = laid
            .lines
            .first()
            .map(|line| line.baseline - line.top)
            .unwrap_or(0.0);
        let mut layout = Vec::new();
        let mut visual_stops = Vec::new();
        let mut layout_width = laid.size.w.max(0.0);
        let mut direction = TextDirection::Ltr;
        let mut runs = Vec::new();
        let mut shaping_failed = false;
        for (index, line) in laid.lines.iter().enumerate() {
            if index == 0 {
                direction = line.direction;
                runs = line.runs.clone();
            }
            for caret in &line.carets {
                let x = caret.x.max(0.0);
                layout_width = layout_width.max(x);
                layout.push(GlyphX {
                    byte: (line.start + caret.offset).min(text.len()),
                    x,
                });
            }
            let visual_line = line.direction == TextDirection::Rtl
                || line
                    .runs
                    .iter()
                    .any(|run| run.direction == TextDirection::Rtl)
                || line
                    .carets
                    .windows(2)
                    .any(|pair| pair[1].x + 0.01 < pair[0].x);
            let line_text = text
                .get(line.start..line.end)
                .filter(|slice| visual_line && !slice.is_empty());
            let shaped_stops =
                line_text.map(|slice| shape_line_runs_outcome(metrics, slice, &style, &line.runs));
            match shaped_stops {
                Some(Ok(Some((_, stops)))) => {
                    visual_stops.extend(stops.into_iter().map(|stop| VisualStop {
                        byte: (line.start + stop.caret.offset).min(text.len()),
                        x: finite_non_negative(stop.caret.x),
                        run_index: stop.run_index,
                    }));
                }
                Some(Err(ShapingFailure)) => {
                    shaping_failed = true;
                    break;
                }
                Some(Ok(None)) | None => {
                    visual_stops.extend(line.carets.iter().map(|caret| VisualStop {
                        byte: (line.start + caret.offset).min(text.len()),
                        x: caret.x.max(0.0),
                        run_index: 0,
                    }));
                }
            }
        }
        if shaping_failed {
            layout.clear();
            visual_stops.clear();
            layout_width = 0.0;
            self.layout_baseline = 0.0;
            direction = TextDirection::Ltr;
            runs.clear();
        }
        if layout.is_empty() {
            layout.push(GlyphX { byte: 0, x: 0.0 });
        }
        if visual_stops.is_empty() {
            visual_stops.push(VisualStop {
                byte: 0,
                x: 0.0,
                run_index: 0,
            });
        }
        layout.sort_by_key(|glyph| glyph.byte);
        layout.dedup_by_key(|glyph| glyph.byte);
        sort_visual_stops(&mut visual_stops);
        self.layout_direction = direction;
        self.layout = layout;
        self.visual_stops = visual_stops;
        self.visual_caret_hint = None;
        self.layout_runs = runs;
        self.layout_width = layout_width;
        self.layout_dirty = false;
        self.layout_approx_dirty = false;
    }

    /// 字节偏移 → 行内 X。落不到字符上时按文本末尾处理。
    fn x_of_byte(&self, byte: usize) -> f32 {
        if self.layout.is_empty() {
            return 0.0;
        }
        match self.layout.binary_search_by_key(&byte, |g| g.byte) {
            Ok(idx) => self.layout[idx].x,
            Err(_) => self.layout_width,
        }
    }

    /// **当前光标**的视觉 X（相对文本行起点）。
    ///
    /// 同一逻辑字节在 Bidi run 边界可能对应两个视觉停靠点；该边界最近一次
    /// 左右导航会选择并保留一侧亲和性。绘制、滚动、IME 锚点与预编辑基点都必须
    /// 使用这个解析结果，否则导航停在一侧，而 caret 画到去重表里的另一侧。
    fn cursor_x(&self) -> f32 {
        let cursor = self.buffer.cursor();
        if let Some((hint_byte, hint_x)) = self.visual_caret_hint {
            if hint_byte == cursor {
                if let Some(stop) = self
                    .visual_stops
                    .iter()
                    .find(|stop| stop.byte == cursor && (stop.x - hint_x).abs() <= 0.01)
                {
                    return stop.x;
                }
            }
        }
        self.x_of_byte(cursor)
    }

    /// 行内 X → 最近的插入点（字符左半边取前、右半边取后）。
    fn byte_at_x(&self, x: f32) -> usize {
        let Some(first) = self.visual_stops.first() else {
            return 0;
        };
        let mut best_dist = (x - first.x).abs();
        for stop in self.visual_stops.iter().skip(1) {
            best_dist = best_dist.min((x - stop.x).abs());
        }
        let target_x = self
            .visual_stops
            .iter()
            .find(|stop| ((x - stop.x).abs() - best_dist).abs() <= 0.01)
            .map_or(first.x, |stop| stop.x);
        let mut best: Option<VisualStop> = None;
        for stop in self
            .visual_stops
            .iter()
            .filter(|stop| ((x - stop.x).abs() - best_dist).abs() <= 0.01)
        {
            let replace = match best {
                None => true,
                Some(best) if x > target_x + 0.01 => {
                    stop.run_index > best.run_index
                        || (stop.run_index == best.run_index && stop.byte < best.byte)
                }
                Some(best) if x < target_x - 0.01 => {
                    stop.run_index < best.run_index
                        || (stop.run_index == best.run_index && stop.byte < best.byte)
                }
                Some(best) => stop.byte < best.byte,
            };
            if replace {
                best = Some(*stop);
            }
        }
        best.map_or(0, |stop| stop.byte)
    }

    /// 当前行的**视觉**左/右端 caret。
    ///
    /// bidi 行的逻辑首尾不一定等于视觉首尾（纯 RTL 行正好相反）。Home/End 是
    /// 视觉导航键，必须按 shaped caret 的 X 取端点，而不是按逻辑字节取。
    /// 端点有重复 X 时，左端取更小逻辑偏移、右端取更大逻辑偏移，保证结果稳定。
    fn visual_edge_byte(&self, left: bool) -> usize {
        let Some(first) = self.visual_stops.first() else {
            return 0;
        };
        let mut best = first;
        for glyph in self.visual_stops.iter().skip(1) {
            let dx = glyph.x - best.x;
            let better = if left {
                dx < -0.01 || (dx.abs() <= 0.01 && glyph.byte < best.byte)
            } else {
                dx > 0.01 || (dx.abs() <= 0.01 && glyph.byte > best.byte)
            };
            if better {
                best = glyph;
            }
        }
        best.byte
    }

    /// 某字节在视觉左/右端的亲和性提示（同 X 取更外侧的停靠点）。
    fn visual_edge_hint(&self, byte: usize, left: bool) -> Option<(usize, f32)> {
        let mut candidates = self
            .visual_stops
            .iter()
            .copied()
            .filter(|glyph| glyph.byte == byte);
        let first = candidates.next()?;
        let mut best = first;
        for glyph in candidates {
            let better = if left {
                glyph.x < best.x - 0.01
            } else {
                glyph.x > best.x + 0.01
            };
            if better {
                best = glyph;
            }
        }
        Some((byte, best.x))
    }

    /// 当前 caret 的完整视觉状态：选区端点 + 解析后的视觉 X。
    fn caret_visual_state(&self) -> (usize, usize, f32) {
        (self.buffer.anchor(), self.buffer.cursor(), self.cursor_x())
    }

    /// 把光标移到视觉目标；返回是否发生了**视觉**变化。
    ///
    /// 同一字节换到 Bidi 另一侧也算移动。完全没有变化时回滚 hint，
    /// 避免几何变了却不重绘。
    fn move_caret_to(&mut self, target: usize, hint: Option<(usize, f32)>, extend: bool) -> bool {
        let before = self.caret_visual_state();
        let previous_hint = self.visual_caret_hint;
        if extend {
            let anchor = self.buffer.anchor();
            self.buffer.set_selection(anchor, target);
        } else {
            self.buffer.set_cursor(target);
        }
        self.visual_caret_hint = hint.filter(|(byte, _)| *byte == self.buffer.cursor());
        if self.caret_visual_state() == before {
            self.visual_caret_hint = previous_hint;
            return false;
        }
        self.caret_visible = true;
        true
    }

    /// 当前排版是否出现“视觉 X 与逻辑字节顺序不一致”。
    ///
    /// 纯 LTR 仍走 `TextBuffer` 的字素簇移动：它处理零宽标记与兼容 cell 路径
    /// 更直接。只有 shaped RTL / 混合 bidi（caret X 随字节下降或存在 RTL run）
    /// 才需要按视觉停靠点导航。
    fn has_visual_caret_order(&self) -> bool {
        self.layout_direction == TextDirection::Rtl
            || self
                .layout_runs
                .iter()
                .any(|run| run.direction == TextDirection::Rtl)
            || self
                .layout
                .windows(2)
                .any(|pair| pair[1].x + 0.01 < pair[0].x)
    }

    /// 当前光标对应的视觉停靠点。
    ///
    /// bidi run 边界的同一逻辑字节可能有两个 X；优先使用上一次移动留下的
    /// 亲和性提示。没有提示时，左移取最右停靠点、右移取最左停靠点，保证
    /// 第一次按键进入文字而不是在边界原地打转。
    fn visual_stop_for_cursor(&self, left: bool) -> Option<VisualStop> {
        let cursor = self.buffer.cursor();
        let mut candidates = self
            .visual_stops
            .iter()
            .copied()
            .filter(|glyph| glyph.byte == cursor);
        let first = candidates.next()?;
        if let Some((hint_byte, hint_x)) = self.visual_caret_hint {
            if hint_byte == cursor && (first.x - hint_x).abs() <= 0.01 {
                return Some(first);
            }
        }
        let mut best = first;
        for glyph in candidates {
            let hint_matches = self.visual_caret_hint.is_some_and(|(hint_byte, hint_x)| {
                hint_byte == cursor && (glyph.x - hint_x).abs() <= 0.01
            });
            if hint_matches {
                return Some(glyph);
            }
            let better = if left {
                glyph.x > best.x + 0.01
            } else {
                glyph.x < best.x - 0.01
            };
            if better {
                best = glyph;
            }
        }
        Some(best)
    }

    /// 当前视觉停靠点的左/右相邻停靠点。
    fn visual_neighbor_stop(&self, current: VisualStop, left: bool) -> Option<VisualStop> {
        let index = self
            .visual_stops
            .iter()
            .position(|glyph| glyph.byte == current.byte && (glyph.x - current.x).abs() <= 0.01)?;
        let neighbor = if left {
            self.visual_stops[..index]
                .iter()
                .rev()
                .find(|glyph| glyph.byte != current.byte || (glyph.x - current.x).abs() > 0.01)
        } else {
            self.visual_stops[index + 1..]
                .iter()
                .find(|glyph| glyph.byte != current.byte || (glyph.x - current.x).abs() > 0.01)
        }?;
        Some(*neighbor)
    }

    /// 按视觉相邻停靠点移动光标；`None` = 当前路径不支持视觉导航，调用方
    /// 应回退旧的逻辑字素移动。返回 `Some(false)` 表示已经处理但已到视觉边界。
    fn move_visual_horizontal(&mut self, left: bool, extend: bool) -> Option<bool> {
        if !self.has_visual_caret_order() {
            return None;
        }
        let current = self.visual_stop_for_cursor(left)?;
        let Some(target) = self.visual_neighbor_stop(current, left) else {
            return Some(false);
        };
        let before = (self.buffer.anchor(), self.buffer.cursor(), self.cursor_x());
        let previous_hint = self.visual_caret_hint;
        if extend {
            let anchor = self.buffer.anchor();
            self.buffer.set_selection(anchor, target.byte);
        } else {
            self.buffer.set_cursor(target.byte);
        }
        self.visual_caret_hint =
            (self.buffer.cursor() == target.byte).then_some((target.byte, target.x));
        // 同一字节换到 Bidi 另一侧时字节没变，但 caret X 变了：必须重绘。
        if (self.buffer.anchor(), self.buffer.cursor(), self.cursor_x()) == before {
            self.visual_caret_hint = previous_hint;
            return Some(false);
        }
        self.caret_visible = true;
        Some(true)
    }

    /// 让光标保持在可视区内。
    fn ensure_caret_visible(&mut self) {
        if self.inner_w <= 0.0 {
            return;
        }
        let base_x = self.cursor_x();
        let mut left = base_x;
        let mut right = base_x;
        let mut content_right = self.layout_width;
        if self.preedit.is_active() {
            let display = self.preedit_display_text();
            let shape = self.approximate_preedit_shape();
            let origin = preedit_origin_x(base_x, shape.direction, shape.width);
            let end = origin + shape.width;
            let cursor_x =
                preedit_cursor_x_in_shape(&shape, &self.preedit, &display, self.password, origin)
                    .unwrap_or_else(|| preedit_after_x(base_x, shape.direction, shape.width));
            if shape.direction == TextDirection::Rtl {
                left = cursor_x.min(origin);
                right = cursor_x;
            } else {
                left = cursor_x;
                right = cursor_x.max(end);
            }
            content_right = content_right.max(end).max(right);
        }
        // 末尾要留出 caret 自身的宽度：`max_scroll` 只按文本右边缘算时，
        // 光标停在文末会被夹在右边界外 1.5px（竖线只画出一半）。
        let max_scroll = (content_right + CARET_W - self.inner_w).max(0.0);

        // 右侧要把 caret 自身的宽度算进去：只按 caret 左边缘判断时，
        // 光标停在最右端会被裁掉半个竖线（1.5px 的 caret 在 1x 下可见）。
        if right + CARET_W - self.scroll_x > self.inner_w {
            self.scroll_x = right + CARET_W - self.inner_w;
        } else if left < self.scroll_x {
            self.scroll_x = left;
        }
        self.scroll_x = self.scroll_x.clamp(0.0, max_scroll);
    }

    /// 这次按下是否算**双击**（与上一次按下同位置、间隔在平台窗口内）。
    ///
    /// 位置容差 4 逻辑像素：真实双击时手会抖一两个像素，严格相等几乎永远不成立。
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

    /// 鼠标 X（屏幕坐标）→ 字节偏移。
    fn byte_at_screen_x(&self, x: f32) -> usize {
        let pad = self.padding_scaled(self.ui_scale);
        let inner_x = self.rect.x + pad.left;
        let local = x - inner_x + self.scroll_x;
        self.byte_at_x(local)
    }

    fn preedit_display_text(&self) -> String {
        if self.password {
            "*".repeat(self.preedit.text().chars().count())
        } else {
            self.preedit.text().to_owned()
        }
    }

    fn preedit_paint_style(&self) -> TextStyle {
        let mut style = match &self.typography {
            Some(typography) => self.styled_text_style(typography),
            None => self.resolved_text_style(),
        };
        style.bg = Color::TRANSPARENT;
        style.underline = false;
        style
    }

    /// 用当前排版 runs 切分选区；styled 模式下把度量绑定到完整
    /// `TypographyStyle`，避免选区几何与字体轴脱节。
    fn selection_spans_current(
        &self,
        metrics: &dyn TextMetrics,
        text: &str,
        start: usize,
        end: usize,
    ) -> Option<Vec<(f32, f32)>> {
        match &self.typography {
            Some(typography) => {
                let styled = TypographyMetrics::new(metrics, typography);
                selection_spans_with_metrics(
                    &styled,
                    text,
                    &self.styled_text_style(typography),
                    &self.layout_runs,
                    start,
                    end,
                )
            }
            None => selection_spans_with_metrics(
                metrics,
                text,
                &self.style,
                &self.layout_runs,
                start,
                end,
            ),
        }
    }

    fn preedit_base_direction(&self) -> TextDirection {
        if self.password {
            TextDirection::Ltr
        } else {
            TextDirection::Auto
        }
    }

    /// 事件阶段没有 `TextMetrics`：按完整 preedit 的 bidi run 与缓存字宽近似。
    fn approximate_preedit_shape(&self) -> VisualLineShape {
        let display = self.preedit_display_text();
        let width_of = |ch: char| {
            if (ch as u32) >= 0x2E80 {
                self.wide_w
            } else {
                self.cell_w
            }
        };
        let mut shape = visual_line_approx(&display, 0..display.len(), width_of);
        if self.password {
            shape.direction = TextDirection::Ltr;
        }
        shape
    }

    fn ime_anchor_x(&self) -> f32 {
        let pad = self.padding_scaled(self.ui_scale);
        let base_x = self.rect.x + pad.left + self.cursor_x() - self.scroll_x;
        if !self.preedit.is_active() {
            return base_x;
        }
        let display = self.preedit_display_text();
        let preedit = self.approximate_preedit_shape();
        let preedit_style = self.preedit_paint_style();
        if let Some(cache) = self.preedit_metrics.as_ref().filter(|cache| {
            cache.matches(
                &display,
                &preedit_style,
                self.typography.as_ref(),
                self.layout_scale,
                self.layout_generation,
                self.password,
            )
        }) {
            return cache.after_x(&self.preedit, &display, base_x, &preedit);
        }
        let origin = preedit_origin_x(base_x, preedit.direction, preedit.width);
        preedit_cursor_x_in_shape(&preedit, &self.preedit, &display, self.password, origin)
            .unwrap_or_else(|| preedit_after_x(base_x, preedit.direction, preedit.width))
    }

    /// 当前 IME caret 的行盒：与 `render` 的正文行、绘制 caret 同源。
    fn ime_line_rect(&self, caret_x: f32) -> Rect {
        let inner = self.rect.inset(self.padding_scaled(self.ui_scale));
        let line_h = finite_non_negative(self.line_h);
        Rect::new(caret_x, centered_line_top(inner, line_h), CARET_W, line_h)
    }

    fn handle_key(
        &mut self,
        ctx: &mut EventCtx,
        key: Key,
        mods: Modifiers,
        repeat: bool,
    ) -> EventResult {
        // 自动重复只驱动导航/删字。字符由 `Text` 事件插入；Enter/Tab/Escape/
        // 剪贴板/撤销等一次性动作在长按时必须被吞掉，不能重复执行。
        if repeat && !key.is_repeatable() {
            return EventResult::Handled;
        }
        // **组字中不碰正文或选区**：预编辑串非空时，导航、删字、剪贴板、
        // 撤销与提交都归输入法管；只有 Escape 显式取消组字。
        if self.preedit.is_active() {
            if key == Key::Escape {
                self.preedit.clear();
                ctx.clear_ime_candidate();
                return EventResult::Redraw;
            }
            return EventResult::Handled;
        }
        ctx.clear_ime_candidate();
        // Ctrl 组合优先
        if mods.ctrl {
            match key {
                Key::Char('a') | Key::Char('A') => {
                    self.buffer.select_all();
                    return EventResult::Redraw;
                }
                Key::Char('c') | Key::Char('C') => {
                    let session = TextEdit::new(&mut self.buffer, &mut self.preedit);
                    let _ = session.copy(&mut *self.clipboard);
                    return EventResult::Handled;
                }
                Key::Char('x') | Key::Char('X') => {
                    let changed = {
                        let mut session = TextEdit::new(&mut self.buffer, &mut self.preedit);
                        session.cut(&mut *self.clipboard).text_changed()
                    };
                    if changed {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('v') | Key::Char('V') => {
                    if let Some(text) = self.clipboard.get() {
                        let text = single_line_text(text);
                        let changed = self.apply_text_edit(|session| {
                            session.begin_transaction();
                            let changed = session.insert(&text).text_changed();
                            let _ = session.commit_transaction();
                            changed
                        });
                        return if changed {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        };
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Z 撤销；Ctrl+Shift+Z 重做（与 Ctrl+Y 等价，两种习惯都支持）。
                Key::Char('z') | Key::Char('Z') => {
                    let changed = self.apply_text_edit(|session| {
                        if mods.shift {
                            session.redo().text_changed()
                        } else {
                            session.undo().text_changed()
                        }
                    });
                    if changed {
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('y') | Key::Char('Y') => {
                    if self.apply_text_edit(|session| session.redo().text_changed()) {
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Backspace/Delete：按词删除，和 Ctrl+←/→ 使用同一套
                // 字素簇安全的词边界。
                Key::Backspace => {
                    if self.apply_text_edit(|session| session.delete_word_left().text_changed()) {
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Delete => {
                    if self.apply_text_edit(|session| session.delete_word_right().text_changed()) {
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+←/→：按**词**移动（Shift 同时扩展选区）。
                Key::Left => {
                    if self.buffer.move_word_left(mods.shift) {
                        self.caret_visible = true;
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Right => {
                    if self.buffer.move_word_right(mods.shift) {
                        self.caret_visible = true;
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Home/End：跳到缓冲文首/文末（Shift 扩展选区）。
                // 单行的普通 Home/End 是**视觉**行首/行尾（bidi 下可能不是
                // 逻辑首尾）；带 Ctrl 的版本按用户预期固定走文档边界。
                Key::Home => {
                    let target = 0;
                    let hint = self.visual_edge_hint(target, true);
                    return if self.move_caret_to(target, hint, mods.shift) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                Key::End => {
                    let target = self.buffer.len_bytes();
                    let hint = self.visual_edge_hint(target, false);
                    return if self.move_caret_to(target, hint, mods.shift) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    };
                }
                _ => return EventResult::Ignored,
            }
        }

        match key {
            Key::Backspace => {
                if self.apply_text_edit(|session| session.backspace().text_changed()) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Delete => {
                if self.apply_text_edit(|session| session.delete_forward().text_changed()) {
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
                    self.caret_visible = true;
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
                    self.caret_visible = true;
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Home => {
                let target = self.visual_edge_byte(true);
                let hint = self.visual_edge_hint(target, true);
                if self.move_caret_to(target, hint, mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::End => {
                let target = self.visual_edge_byte(false);
                let hint = self.visual_edge_hint(target, false);
                if self.move_caret_to(target, hint, mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            // 单行输入：回车不插入换行，只提交。
            Key::Enter => {
                self.notify_submit(ctx);
                EventResult::Handled
            }
            Key::Char(c) if !c.is_control() => {
                let inserted = if is_single_line_separator(c) { ' ' } else { c };
                let mut encoded = [0u8; 4];
                let text = inserted.encode_utf8(&mut encoded);
                if self.apply_text_edit(|session| session.insert(text).text_changed()) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    /// 注入控件样式（背景/圆角/描边/焦点圈）。返回 `self` 便于链式构造。
    ///
    /// 与 [`TextInput::style`] 的区别：那个是**文本**样式（字色/字体），
    /// 这个是**控件**样式（背景/圆角/描边）。
    pub fn widget_style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.widget_style = Some(style);
        self
    }
}

/// 单行输入跨整树重建时保留的内部状态。
///
/// `buffer` 是完整克隆：文本、光标/选区与撤销历史一起迁移，而不是只保存文本。
/// `password` 用于拒绝跨密码模式的迁移，避免明文状态泄漏到普通输入框。
/// `preedit` 也随快照迁移；候选窗位置由新控件在下一帧按自己的几何重新计算。
struct TextInputState {
    buffer: TextBuffer,
    scroll_x: f32,
    password: bool,
    preedit: Composition,
    dragging: bool,
    capture_owned: bool,
}

impl<const SEARCH: bool> Widget for TextInputBase<SEARCH> {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        if SEARCH {
            Role::SEARCH_INPUT
        } else {
            Role::TEXT_INPUT
        }
    }

    /// 按输入框**自己的**文本样式算墨迹溢出（脏区外扩用）。
    ///
    /// 树级默认按 16px 算；输入框可以通过 `.style(TextStyle::fg(..).size(28.0))`
    /// 放大字号，那时真实溢出更大，用默认值会在局部重绘时留下下伸笔画残影。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        if let Some(typography) = &self.typography {
            let (_, ink_depth) = metrics.ink_bounds_styled(typography);
            let line_h = metrics.line_height_styled(typography);
            let ink_depth = if ink_depth.is_finite() {
                ink_depth.max(0.0)
            } else {
                0.0
            };
            let line_h = if line_h.is_finite() {
                line_h.max(0.0)
            } else {
                0.0
            };
            return Some((ink_depth - line_h).max(2.0).min(line_h));
        }
        Some(y901_ui::ink_margin_for(metrics, &self.style))
    }

    fn focusable(&self) -> bool {
        !self.disabled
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

    /// 向下转型：Host 需要拿到 `&mut TextInput` 本体（例如读光标、设选区）时用。
    ///
    /// 只读文本**优先**走 `semantics().value`（不需要 downcast）。
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn layout_version(&self) -> u64 {
        self.version
    }

    /// 保存完整文本缓冲（含选区与撤销历史）、水平滚动、密码模式和 IME 组合串。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(TextInputState {
            buffer: self.buffer.clone(),
            scroll_x: self.scroll_x,
            password: self.password,
            preedit: self.preedit.clone(),
            dragging: self.dragging,
            capture_owned: self.capture_owned,
        }))
    }

    /// 恢复与当前受控值一致时的内部编辑状态。
    ///
    /// 当前文本已由应用显式改过（与快照文本不同）时，整份状态不迁移，保留新值；
    /// 密码模式与保存时不一致时也整份拒绝，避免密码明文迁移到普通输入框。
    /// 文本相同时才恢复完整 [`TextBuffer`]（含选区与撤销历史）和滚动，并使
    /// 真实排版、事件近似、visual stops 与 caret hint 缓存失效。
    ///
    /// IME `preedit` 随同一份快照恢复；候选窗锚点仍由恢复后的控件按当前
    /// 度量重新计算，不依赖旧控件的几何。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<TextInputState>() else {
            return;
        };
        let TextInputState {
            buffer,
            scroll_x,
            password,
            preedit,
            dragging,
            capture_owned,
        } = *state;
        if password != self.password || self.buffer.text() != buffer.text() {
            return;
        }
        self.buffer = buffer;
        self.preedit = preedit;
        self.dragging = dragging;
        self.capture_owned = capture_owned;
        self.last_click = None;
        self.scroll_x = finite_non_negative(scroll_x);
        self.version = self.version.wrapping_add(1);
        self.bump_text_store_revision();
        self.mark_layout_dirty();
        self.layout.clear();
        self.layout_runs.clear();
        self.visual_stops.clear();
        self.visual_caret_hint = None;
        self.layout_width = 0.0;
        self.layout_scale = 0.0;
        self.layout_generation = None;
        self.caret_visible = true;
        self.last_blink = Instant::now();
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.theme_tokens = metrics.theme_tokens();
        self.layout_from_metrics(metrics);

        self.ui_scale = metrics.scale();
        let line_h = self.line_height_with(metrics);
        self.line_h = line_h;
        let pad = self.padding_scaled(metrics.scale());
        let padding_h = pad.horizontal();
        let padding_v = pad.vertical();

        // **宽度不能跟着内容走**。
        //
        // 旧实现：非定宽时返回 `layout_width + padding_h`，于是每敲一个字，
        // measure 就变宽 → 父 Flex 重算分配 → 整棵子树的 rect 变化 →
        // `layout()` 的"旧 ∪ 新"把卡片（昪 26%）甚至全屏标脏。
        // web 上表现就是"打字卡一下"。
        //
        // 现在：**单行输入框的宽度由父级分配决定**。
        // - 定宽（`Dimension::Px`）→ 用那个宽度；
        // - 有效上界（Flex 分配的剩余空间）→ **直接填满它**；
        // - 上界无限（例如被 loose 测量）→ 才回退到内容宽度。
        // 内容变长只影响内部滚动（`ensure_caret_visible`），不再影响布局。
        let content_w = match self.item.width {
            Dimension::Px(v) => v,
            _ if constraints.max.w.is_finite() => constraints.max.w,
            _ => self.layout_width + padding_h,
        };
        constraints.constrain(Size::new(
            content_w.max(padding_h + 1.0),
            line_h + padding_v,
        ))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.theme_tokens = metrics.theme_tokens();
        self.ui_scale = metrics.scale();
        self.line_h = self.line_height_with(metrics);
        self.inner_w = (rect.w - self.padding_scaled(metrics.scale()).horizontal()).max(0.0);
        self.layout_from_metrics(metrics);
        self.ensure_caret_visible();
    }

    /// 只有获焦时才需要每帧 `Tick`（光标闪烁）；未获焦时不占用每帧广播。
    fn wants_tick(&self) -> bool {
        self.focused
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.capture_owned = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.sync_double_click_window(ctx);
        let epoch = self.text_epoch;
        let store_revision = self.text_store_revision;
        let store_signature = self.text_store_signature();
        // 事件主体放在一次性闭包里：这样 `return` 仍只结束本次处理，
        // 而文本真的变化后可以在外层统一回调 / 发命令。
        let result: EventResult = (|| {
            // 失焦必须清掉 IME 组合态：平台收回焦点后，下一次 Focus(true)
            // 前旧的 preedit 不能继续挂在游标上。即使控件此刻已禁用也要清，
            // 否则“组字中被禁用/失焦”会留下看不见但仍在绘制的残串。
            if matches!(event, UiEvent::Focus(false)) {
                let was_focused = self.focused;
                let was_visible = self.focus_visible;
                let was_dragging = self.dragging;
                let had_preedit = self.preedit.clear();
                self.dragging = false;
                let released = self.release_own_capture(ctx);
                self.focused = false;
                self.focus_visible = false;
                self.caret_visible = false;
                self.last_blink = Instant::now();
                ctx.clear_ime_candidate();
                self.last_click = None;
                return if was_focused || was_visible || had_preedit || was_dragging || released {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                };
            }
            if self.disabled {
                return EventResult::Ignored;
            }
            // **先保证排版表与当前文本一致**：编辑只返回 `Redraw`，重排要等下一次
            // `render`；而一帧里可能"先编辑、再点击/按键"，那时坐标映射必须用新表。
            self.relayout_cached();
            match event {
                UiEvent::Focus(on) => {
                    self.focused = *on;
                    self.focus_visible = *on && ctx.is_focus_visible();
                    self.caret_visible = *on;
                    self.last_blink = Instant::now();
                    EventResult::Redraw
                }

                // ---- 鼠标 ----
                UiEvent::MouseDown {
                    pos,
                    button,
                    modifiers,
                } => {
                    // 只有命中目标才能改光标/请求捕获。Capture/Bubble 阶段的
                    // 祖先输入框只是事件路径上的一站，不能抢走子控件的输入。
                    if !ctx.is_target() {
                        return EventResult::Ignored;
                    }
                    if !matches!(button, y901_ui::MouseButton::Left) {
                        return EventResult::Ignored;
                    }
                    if !self.rect.contains(*pos) {
                        return EventResult::Ignored;
                    }
                    // 组字中点击正文不得改光标/选区；让输入法先完成或取消组字。
                    if self.preedit.is_active() {
                        return EventResult::Handled;
                    }
                    // 只**请求**焦点，不在这里假定成功：请求可能被 Modal 作用域拒绝。
                    // 真正的 focused 只由框架的 Focus(true) 事件设置（单一真相）。
                    ctx.request_focus(self.id.clone());
                    // 捕获指针：拖出控件后仍能收到 MouseMove（拖拽选中靠它）
                    ctx.set_pointer_capture(self.id.clone());
                    self.capture_owned = true;
                    self.dragging = true;

                    let byte = self.byte_at_screen_x(pos.x);
                    if modifiers.shift {
                        // Shift+点击：保留原锚点，把光标延伸到点击位置。
                        // 它不参与双击选词，也不应作为下一次双击的起点。
                        let anchor = self.buffer.anchor();
                        self.buffer.set_selection(anchor, byte);
                        self.last_click = None;
                    } else if self.is_double_click(*pos) {
                        // 双击（同一位置附近、两次间隔在阈值内）→ 选中整词。
                        self.buffer.select_word_at(byte);
                        self.last_click = Some((Instant::now(), *pos));
                    } else {
                        self.buffer.set_cursor(byte);
                        self.last_click = Some((Instant::now(), *pos));
                    }
                    self.visual_caret_hint = None;
                    EventResult::Redraw
                }

                UiEvent::MouseMove { pos } => {
                    if !self.dragging {
                        return EventResult::Ignored;
                    }
                    // 拖拽扩选：锚点保持按下时的位置，光标跟随鼠标
                    let byte = self.byte_at_screen_x(pos.x);
                    let anchor = self.buffer.anchor();
                    self.buffer.set_selection(anchor, byte);
                    self.caret_visible = true;
                    self.visual_caret_hint = None;
                    EventResult::Redraw
                }

                UiEvent::MouseUp {
                    button: y901_ui::MouseButton::Left,
                    ..
                } => {
                    if !ctx.is_target() {
                        return EventResult::Ignored;
                    }
                    let was_dragging = self.dragging;
                    self.dragging = false;
                    // 即使 `dragging` 已被程序化 `set_text` 清掉，只要捕获
                    // 仍是本控件持有，MouseUp 就必须释放；否则会卡住。
                    let released = self.release_own_capture(ctx);
                    if was_dragging || released {
                        EventResult::Handled
                    } else {
                        EventResult::Ignored
                    }
                }

                // ---- 文本（键盘输入 / 粘贴 / IME 提交）----
                UiEvent::Text(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    let text = single_line_text(text.clone());
                    if text.is_empty() {
                        let had_preedit = self.preedit.clear();
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    // **提交即消费预编辑串**：`Compose` 只写 `preedit`，`Text` 才写 `buffer`。
                    // 若不清，上一次 `compositionupdate` 的字串会继续被画在游标处，
                    // 看上去就像"多出一个字"。
                    ctx.clear_ime_candidate();
                    let had_preedit = self.preedit.is_active();
                    let commits_preedit = had_preedit && self.preedit.text() == text;
                    let changed = self.apply_text_edit(|session| {
                        if commits_preedit {
                            session.commit_composition().text_changed()
                        } else if had_preedit {
                            session.cancel_composition();
                            session.begin_transaction();
                            let changed = session.insert(&text).text_changed();
                            let _ = session.commit_transaction();
                            changed
                        } else {
                            session.insert(&text).text_changed()
                        }
                    });
                    // **布局不变**：宽度已由父级锁死（见 `measure`），
                    // 文字变长只影响内部滚动，那在 `render` 里完成。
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

                // ---- IME 预编辑 ----
                UiEvent::Compose(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    let had_preedit = self.preedit.is_active();
                    self.preedit.set(single_line_text(text.clone()), None, None);
                    if !self.preedit.is_active() {
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    self.ensure_caret_visible();
                    let line = self.ime_line_rect(self.ime_anchor_x());
                    ctx.set_ime_candidate(Pos::new(line.x, line.bottom()));
                    EventResult::Redraw
                }
                UiEvent::ComposeSnapshot(preedit) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    let source = preedit.text();
                    let normalized_text = single_line_text(preedit.text().to_owned());
                    let selection = preedit.selection().map(|(start, end)| {
                        (
                            single_line_offset(source, start),
                            single_line_offset(source, end),
                        )
                    });
                    let cursor = preedit
                        .cursor()
                        .map(|offset| single_line_offset(source, offset));
                    let attributes = preedit
                        .attributes()
                        .iter()
                        .filter_map(|range| {
                            let start = single_line_offset(source, range.start);
                            let end = single_line_offset(source, range.end);
                            (start < end).then_some(CompositionAttributeRange {
                                start,
                                end,
                                attribute: range.attribute,
                            })
                        })
                        .collect::<Vec<_>>();
                    let clauses = preedit
                        .clauses()
                        .iter()
                        .filter_map(|range| {
                            let start = single_line_offset(source, range.start);
                            let end = single_line_offset(source, range.end);
                            (start < end).then_some(CompositionClauseRange { start, end })
                        })
                        .collect::<Vec<_>>();
                    let had_preedit = self.preedit.is_active();
                    TextEdit::new(&mut self.buffer, &mut self.preedit)
                        .set_composition_with_metadata(
                            normalized_text,
                            selection,
                            cursor,
                            attributes,
                            clauses,
                        );
                    if !self.preedit.is_active() {
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    self.ensure_caret_visible();
                    // 让应用层把 IME 候选窗钉在完整 preedit 的视觉后端。
                    let line = self.ime_line_rect(self.ime_anchor_x());
                    ctx.set_ime_candidate(Pos::new(line.x, line.bottom()));
                    EventResult::Redraw
                }
                UiEvent::DeleteSurroundingText(request) => {
                    if !self.focused || self.password {
                        return EventResult::Ignored;
                    }
                    let selection =
                        DocumentSelection::new(self.buffer.anchor(), self.buffer.cursor());
                    if !request.matches_buffer(
                        self.text_store_revision,
                        self.buffer.text(),
                        selection,
                    ) {
                        return EventResult::Ignored;
                    }
                    let had_preedit = self.preedit.is_active();
                    let changed = self.apply_text_edit(|session| {
                        if had_preedit {
                            let _ = session.cancel_composition();
                        }
                        session
                            .delete_absolute_range(request.range())
                            .text_changed()
                    });
                    if changed || had_preedit {
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
                UiEvent::ReplaceTextRange(request) => {
                    if !self.focused || self.password {
                        return EventResult::Ignored;
                    }
                    let replacement = single_line_text(request.replacement().to_owned());
                    if replacement != request.replacement() {
                        return EventResult::Ignored;
                    }
                    let selection =
                        DocumentSelection::new(self.buffer.anchor(), self.buffer.cursor());
                    if !request.matches_buffer(
                        self.text_store_revision,
                        self.buffer.text(),
                        selection,
                    ) {
                        return EventResult::Ignored;
                    }
                    let had_preedit = self.preedit.is_active();
                    let changed = self.apply_text_edit(|session| {
                        if had_preedit {
                            let _ = session.cancel_composition();
                        }
                        session
                            .replace_absolute_range(request.range(), &replacement)
                            .text_changed()
                    });
                    if changed || had_preedit {
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }

                // ---- 光标闪烁 ----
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

                // ---- 无障碍平台选区 ----
                UiEvent::SetTextSelection { anchor, focus } => {
                    // 密码框不导出选区（掩码字节长度与原文不等），也不要让
                    // 外部动作改动密码框的选区状态。
                    if self.password {
                        return EventResult::Ignored;
                    }
                    let len = self.buffer.len_bytes();
                    let anchor = (*anchor).min(len);
                    let focus = (*focus).min(len);
                    let before = (self.buffer.anchor(), self.buffer.cursor());
                    let had_preedit = self.preedit.clear();
                    if had_preedit {
                        ctx.clear_ime_candidate();
                    }
                    self.buffer.set_selection(anchor, focus);
                    let changed = before != (self.buffer.anchor(), self.buffer.cursor());
                    if changed || had_preedit {
                        if self.focused {
                            self.caret_visible = true;
                            self.last_blink = Instant::now();
                        }
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }

                // ---- RPC 动作 ----
                UiEvent::Action { name, args } => match name.as_str() {
                    "set_text" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        self.reset_text_state(text);
                        self.touch_text();
                        // 整体替换清掉了拖拽态，之后不能依赖 MouseUp 再释放；
                        // 但只在本控件确实持有捕获时 Release，不能误清别人。
                        self.release_own_capture(ctx);
                        EventResult::Redraw
                    }
                    "focus" => {
                        // 同上：只请求，等框架的 Focus(true) 回来再置位
                        ctx.request_focus(self.id.clone());
                        EventResult::Redraw
                    }
                    "select_all" => {
                        self.buffer.select_all();
                        EventResult::Redraw
                    }
                    "insert_text" => {
                        let text = single_line_text(
                            args.get("text")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        );
                        // 插入是新的文本提交，旧组合串不能继续叠在游标上。
                        ctx.clear_ime_candidate();
                        let mut had_preedit = false;
                        let changed = self.apply_text_edit(|session| {
                            had_preedit = session.cancel_composition();
                            session.insert(&text).text_changed()
                        });
                        if changed || had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    // 浏览器隐藏输入代理的整体写回：正文与选区必须来自同一次
                    // DOM `input`/`compositionend` 快照，不能拆成两个事件。
                    "set_text_selection" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        let fallback = text.len();
                        let anchor = crate::action_arg_usize(args, "anchor", fallback);
                        let cursor = crate::action_arg_usize(args, "cursor", anchor);
                        let (text, [anchor, cursor]) = single_line_snapshot(text, [anchor, cursor]);
                        let selection_before = (self.buffer.anchor(), self.buffer.cursor());
                        let had_preedit = self.preedit.clear();
                        ctx.clear_ime_candidate();
                        let text_changed = self.buffer.replace_text(text, anchor, cursor);
                        let selection_changed =
                            selection_before != (self.buffer.anchor(), self.buffer.cursor());
                        if text_changed {
                            self.touch_text();
                            self.release_own_capture(ctx);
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
        if self.text_store_revision == store_revision
            && self.text_store_signature() != store_signature
        {
            self.bump_text_store_revision();
        }
        if self.text_epoch != epoch {
            self.notify_text_change(ctx);
        }
        result
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let rect = self.rect;
        // **先同步 DPI**：`arrange` 之后窗口可能只缩放、不重新分配 rect。
        // 若继续用旧 `ui_scale` 算内边距，文字/光标会相对边框偏移一个 padding 差。
        let scale = ctx.scale();
        if scale.is_finite() && scale > 0.0 {
            self.ui_scale = scale;
        }
        let tokens = *ctx.theme().tokens();
        self.theme_tokens = tokens;
        let inner = rect.inset(self.padding_scaled(self.ui_scale));
        if inner.is_empty() {
            return;
        }
        self.inner_w = inner.w.max(0.0);

        // **0) 光标跟随内部滚动**。
        //
        // 为什么放在渲染而不是 `arrange`：新状态机里编辑只返回
        // `Redraw`（宽度已锁死，布局不会变），因此 `arrange` 不会被再次调用。
        // 把 `ensure_caret_visible` 放在这里，"Redraw 也能让光标跑进可视区"。
        if self.focused && !self.inner_w.is_nan() {
            self.ensure_caret_visible();
        }

        // 1) 排版表（借用 ctx 的度量能力，用完立即释放）。
        //
        // 条件必须同时看 `layout_dirty` 与度量身份：窗口缩放/换字体后
        // `arrange` 可能没有重跑，只有 render 拿到新的 scale/generation。
        if self.layout_dirty
            || (ctx.scale() - self.layout_scale).abs() > 0.0001
            || self.layout_generation != Some(ctx.font_generation())
        {
            {
                let metrics: &dyn TextMetrics = &*ctx;
                self.layout_from_metrics(metrics);
            }
        }
        self.ensure_caret_visible();

        // 2) 背景（来自主题）
        let state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let themed = ctx.theme().style(Role::TEXT_INPUT, state);
        self.theme_fg = Some(themed.fg);
        let radius = tokens.radius.md.max(0.0) * self.ui_scale;
        let border_width = tokens.border.width.max(0.0) * self.ui_scale;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        if let Some(style) = self.widget_style {
            let style_radius = if style.radius.is_finite() {
                style.radius.max(0.0)
            } else {
                radius
            };
            if style.has_bg() {
                style.paint_bg(ctx, rect);
            } else if style_radius > 0.0 {
                ctx.fill_round_rect(rect, themed.bg, style_radius);
            } else {
                ctx.fill_rect(rect, themed.bg);
            }
            style.paint_border(ctx, rect);
            if self.focused && self.focus_visible && !self.disabled {
                if style.focus_border.is_some() {
                    style.paint_focus(ctx, rect, true);
                } else {
                    crate::style::paint_focus_ring(ctx, rect, style_radius);
                }
            }
        } else {
            ctx.fill_round_rect(rect, themed.bg, radius);
            ctx.stroke_round_rect(rect, themed.border, border_width, radius);
            if self.focused && self.focus_visible && !self.disabled {
                crate::style::paint_focus_ring(ctx, rect, radius);
            }
        }

        // **裁剪区向上撑 4px**：字形的上挑量可能超出 `inner` 顶边，
        // 严格按 `inner` 裁会把它切掉（"8080" → "ouou"）。
        ctx.push_clip(Rect::new(inner.x, inner.y - 4.0, inner.w, inner.h + 4.0));

        let typography = self.typography.clone();
        let line_h = self.line_height_with(&*ctx);
        // **行框在 `inner` 里绝对居中**：不再 `max(0.0)`（它会在容器偏矮时
        // 退化为贴顶），也不再按字形高取小（那会把字往下推到溢出）。
        // 实测：inner=[222,242] (h=20)、line_h=16 → text_y = 224，行框 [224,240]，上下各 2px。
        let text_y = centered_line_top(inner, line_h);
        let caret_h = finite_non_negative(line_h);
        let origin_x = inner.x - self.scroll_x;

        // 占位提示：只在"真的一点内容都没有"时画（含 IME 预编辑也算内容）。
        // 不参与布局，画完就结束——后续选区/正文/光标逻辑完全不感知它。
        if self.buffer.text().is_empty() && !self.preedit.is_active() {
            if let Some(hint) = self.placeholder.as_deref() {
                if !hint.is_empty() {
                    let placeholder = ctx.theme().muted_text_color();
                    if let Some(typography) = typography.as_ref() {
                        let mut hint_style = self.styled_text_style(typography);
                        hint_style.fg = placeholder;
                        hint_style.bg = Color::TRANSPARENT;
                        hint_style.underline = false;
                        ctx.draw_text_styled(
                            Pos::new(inner.x, text_y),
                            hint,
                            &hint_style,
                            typography,
                        );
                    } else {
                        ctx.draw_text(Pos::new(inner.x, text_y), hint, &TextStyle::fg(placeholder));
                    }
                }
            }
        }

        // 3) 选区高亮（画在文字下面）
        if let Some((start, end)) = self.buffer.selection() {
            let fallback = || {
                let sx = self.x_of_byte(start);
                let ex = self.x_of_byte(end);
                vec![(sx.min(ex), sx.max(ex))]
            };
            let spans = if self.password || self.layout_runs.is_empty() {
                fallback()
            } else {
                self.selection_spans_current(&*ctx, self.buffer.text(), start, end)
                    .unwrap_or_else(fallback)
            };
            for (x0, x1) in spans {
                let sx = origin_x + x0;
                let ex = origin_x + x1;
                if ex > inner.x && sx < inner.right() {
                    let clipped_x0 = sx.max(inner.x);
                    let clipped_x1 = ex.min(inner.right());
                    if clipped_x1 > clipped_x0 {
                        ctx.fill_rect(
                            Rect::new(clipped_x0, inner.y, clipped_x1 - clipped_x0, inner.h),
                            themed.selection,
                        );
                    }
                }
            }
        }

        // 4) **整串交给渲染层排版**。
        //
        // 为什么不再逐字符画：组件层一旦自己算 x，就与渲染层的
        // `advance` 形成“两份布局”——比例字体下一旦不一致，就会出现
        // "有的字空隙大、有的字挤在一起"。现在 pen 推进只有一个来源：
        // `SoftBackend::draw_text`。`self.layout` 仅用于光标 / 选区 / 点击命中，
        // 它们与渲染层用**同一个** `measure_text`。
        //
        // 注意：字形样式必须用 `self.style`（**包含 `size`**）。
        // 旧代码用 `TextStyle::fg(fg)` 重建了一个样式，把 `size` 丢了 →
        // 排版按 A 字号、绘制按 B 字号。
        {
            let mut text = match typography.as_ref() {
                Some(typography) => self.styled_text_style(typography),
                None => self.resolved_text_style(),
            };
            text.bg = Color::TRANSPARENT;
            text.underline = false;
            let display: String;
            let draw_str: &str = if self.password {
                display = "*".repeat(self.buffer.text().chars().count());
                &display
            } else {
                self.buffer.text()
            };
            if !draw_str.is_empty() {
                ctx.push_clip(Rect::new(inner.x, inner.y - 4.0, inner.w, inner.h + 4.0));
                if let Some(typography) = typography.as_ref() {
                    if self.password {
                        ctx.draw_text_styled(
                            Pos::new(origin_x, text_y),
                            draw_str,
                            &text,
                            typography,
                        );
                    } else if !self.layout_runs.is_empty() {
                        ctx.draw_text_line_styled(
                            Pos::new(origin_x, text_y),
                            self.layout_baseline,
                            draw_str,
                            &text,
                            typography,
                            &self.layout_runs,
                            self.layout_direction,
                        );
                    } else {
                        ctx.draw_text_directional_styled(
                            Pos::new(origin_x, text_y),
                            draw_str,
                            &text,
                            typography,
                            self.layout_direction,
                        );
                    }
                } else if self.password {
                    ctx.draw_text(Pos::new(origin_x, text_y), draw_str, &text);
                } else if !self.layout_runs.is_empty() {
                    ctx.draw_text_line(
                        Pos::new(origin_x, text_y),
                        draw_str,
                        &text,
                        &self.layout_runs,
                        self.layout_direction,
                    );
                } else {
                    ctx.draw_text_directional(
                        Pos::new(origin_x, text_y),
                        draw_str,
                        &text,
                        self.layout_direction,
                    );
                }
                ctx.pop_clip();
            }
        }

        // 5) IME 预编辑（完整 preedit 方向化 shaping，再画下划线）
        let mut caret_x = origin_x + self.cursor_x();
        if self.preedit.is_active() {
            let display = self.preedit_display_text();
            let preedit_style = self.preedit_paint_style();
            let base_direction = self.preedit_base_direction();
            let shape = match typography.as_ref() {
                Some(typography) => {
                    let view = TypographyMetrics::new(&*ctx, typography);
                    shape_visual_text(&view, &display, &preedit_style, base_direction)
                }
                None => shape_visual_text(&*ctx, &display, &preedit_style, base_direction),
            };
            let scale = ctx.scale();
            let generation = ctx.font_generation();
            self.preedit_metrics = Some(PreeditMetricsCache::capture(
                &display,
                &preedit_style,
                typography.as_ref(),
                scale,
                generation,
                self.password,
                &shape,
            ));
            let base_x = origin_x + self.cursor_x();
            let preedit_x = preedit_origin_x(base_x, shape.direction, shape.width);
            if shape.width > 0.0 {
                paint_preedit_composition(
                    ctx,
                    &self.preedit,
                    &display,
                    self.password,
                    &preedit_style,
                    typography.as_ref(),
                    &shape,
                    Pos::new(preedit_x, text_y),
                    line_h,
                );
            }
            caret_x = preedit_cursor_x_in_shape(
                &shape,
                &self.preedit,
                &display,
                self.password,
                preedit_x,
            )
            .or_else(|| {
                let approximate = self.approximate_preedit_shape();
                let approximate_x =
                    preedit_origin_x(base_x, approximate.direction, approximate.width);
                preedit_cursor_x_in_shape(
                    &approximate,
                    &self.preedit,
                    &display,
                    self.password,
                    approximate_x,
                )
            })
            .unwrap_or_else(|| preedit_after_x(base_x, shape.direction, shape.width));
        }

        // 6) 光标：只有聚焦时才画
        if self.focused
            && self.caret_visible
            && caret_x >= inner.x - 1.0
            && caret_x <= inner.right()
        {
            ctx.fill_rect(Rect::new(caret_x, text_y, CARET_W, caret_h), themed.caret);
        }

        ctx.pop_clip();
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        // 密码模式：**原文一个字都不能出现在语义里**（外部工具只读语义）。
        // 掩码长度用字符数而非字节数——"中" 显示 1 个 `*`，不是 3 个。
        let masked: String = if self.password {
            "*".repeat(self.buffer.text().chars().count())
        } else {
            self.buffer.text().to_string()
        };
        // **名字与内容分开**：
        // - 名字（`label`，读屏器念"这个框是干什么的"）来自 `.label(..)`；
        // - 内容（`value`，念"里面是什么"）来自缓冲区。
        //
        // 旧实现把**内容当名字**（空时退化成 "TextInput"），于是读屏器只会念
        // "可编辑文本"，用户不知道这个输入框的用途；而密码模式下名字恒为 "password"。
        // 现在没显式给名字就**不编名字**（`password_placeholder.rs` 也要求占位提示
        // 不得进语义），由使用方补 `.label(..)`。
        let mut sem = Semantics::default()
            .exposed(true)
            // **焦点是顶层语义字段**：外部工具/读屏器直接读 `sem.focused`，
            // 而不是去 `props` 里翻字符串。此前只写了 `prop("focused")`，
            // 于是"语义说没焦点、props 说有焦点"—— 同一件事两个来源。
            .focused(self.focused)
            .label(self.a11y_label.clone())
            .value(masked.clone())
            .prop("multiline", "false")
            .prop("cursor", self.buffer.cursor().to_string())
            .prop("anchor", self.buffer.anchor().to_string())
            .prop("len", self.buffer.len_bytes().to_string())
            .prop("focused", self.focused.to_string())
            .prop("scroll_x", format!("{:.1}", self.scroll_x))
            .state("text", masked)
            .state("caret", self.buffer.cursor())
            .state("anchor", self.buffer.anchor())
            // focused 是框架拥有的语义字段，由 UiTree 注入顶层；不进 state
            // disabled 是顶层语义字段，不进 state（与 Button 保持一致）
            .disabled(self.disabled)
            .sensitive(self.password);
        if !self.disabled {
            sem = sem
                .action_spec("set_text", y901_ui::InputKind::Text)
                .action("focus");
        }
        if self.password {
            sem
        } else {
            // 选区偏移相对 `value` 的 UTF-8 字节序列；密码模式不导出，
            // 因为掩码长度与原文的字节长度并不等价。
            sem.text_selection(self.buffer.anchor(), self.buffer.cursor())
        }
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if !self.focused {
            return None;
        }
        let line = self.ime_line_rect(self.ime_anchor_x());
        Some(Pos::new(line.x, line.bottom()))
    }

    fn ime_caret_rect(&self) -> Option<Rect> {
        if !self.focused
            || self.line_h <= 0.0
            || self.inner_w <= 0.0
            || !self.rect.x.is_finite()
            || !self.rect.y.is_finite()
            || !self.rect.w.is_finite()
            || !self.rect.h.is_finite()
            || !self.line_h.is_finite()
            || !self.inner_w.is_finite()
        {
            return None;
        }
        let caret_x = self.ime_anchor_x();
        if !caret_x.is_finite() {
            return None;
        }
        Some(self.ime_line_rect(caret_x))
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        let selection = DocumentSelection::new(self.buffer.anchor(), self.buffer.cursor());
        let window = ime_surrounding_window(self.buffer.text(), selection)?;
        self.text_store_snapshot(window, capabilities)
    }

    fn padding(&self) -> Edges {
        self.padding_dip()
    }
}

/// 便捷构造：给 RPC `set_text` 用的参数。
pub fn set_text_args(text: impl Into<String>) -> Json {
    Json::obj().set("text", text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::Theme;
    use y901_ui::{
        cluster_boundaries, Axis, CompositionAttribute, CompositionAttributeRange,
        CompositionClauseRange, EventPhase, FontGeneration, FontLanguage, FontMetrics, FontStyle,
        FontWeight, MouseButton, ShapedLineLayout, ShapedLineMetrics, TextCaret, UiTree,
    };

    /// 等宽度量：ASCII 8px，CJK 16px。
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

    /// 模拟纯 RTL shaped 度量：逻辑偏移 0 在最右，末尾在 x=0。
    struct RtlProbe;

    impl TextMetrics for RtlProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }
        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            let width = text.chars().count() as f32 * 8.0;
            let carets = cluster_boundaries(text)
                .into_iter()
                .map(|offset| TextCaret {
                    offset,
                    x: width - text[..offset].chars().count() as f32 * 8.0,
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }
        fn caret_x(&self, text: &str, offset: usize, _style: &TextStyle) -> f32 {
            (text.chars().count() - offset) as f32 * 8.0
        }
        fn caret_offset(&self, text: &str, x: f32, _style: &TextStyle) -> usize {
            let mut best = 0;
            let mut best_dist = f32::INFINITY;
            for offset in 0..=text.chars().count() {
                let dist = (self.caret_x(text, offset, &TextStyle::default()) - x).abs();
                if dist < best_dist {
                    best = offset;
                    best_dist = dist;
                }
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

    /// 记录绘制指令的后端。
    #[derive(Default)]
    struct Recorder {
        fills: Vec<Rect>,
        texts: Vec<(f32, String)>,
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
        fn fill_round_rect(&mut self, r: Rect, _c: Color, _radius: f32) {
            self.fills.push(r);
        }
        fn stroke_rect(&mut self, r: Rect, _c: Color, _w: f32) {
            self.fills.push(r);
        }
        fn stroke_round_rect(&mut self, r: Rect, _c: Color, _w: f32, _radius: f32) {
            self.fills.push(r);
        }
        fn draw_text(&mut self, o: Pos, t: &str, _s: &TextStyle) -> f32 {
            self.texts.push((o.x, t.to_string()));
            t.chars().count() as f32 * 8.0
        }
        fn push_clip(&mut self, _r: Rect) {}
        fn pop_clip(&mut self) {}
    }

    #[derive(Default)]
    struct PreeditPaintRecorder {
        clip_stack: Vec<Rect>,
        fills: Vec<(Rect, Color)>,
        texts: Vec<(Pos, String, Color, Option<Rect>)>,
    }

    impl TextMetrics for PreeditPaintRecorder {
        fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
            Mono.measure_text(text, style)
        }

        fn line_height(&self, style: &TextStyle) -> f32 {
            Mono.line_height(style)
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for PreeditPaintRecorder {
        fn size(&self) -> Size {
            Size::new(240.0, 24.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.texts.push((
                origin,
                text.to_string(),
                style.fg,
                self.clip_stack.last().copied(),
            ));
            text.chars().count() as f32 * 8.0
        }

        fn push_clip(&mut self, rect: Rect) {
            self.clip_stack.push(rect);
        }

        fn pop_clip(&mut self) {
            self.clip_stack.pop();
        }

        fn theme(&self) -> &Theme {
            &Theme::DARK
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct TokenFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    #[derive(Clone, Copy)]
    struct TokenStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct TokenText {
        origin: Pos,
        text: String,
        fg: Color,
        opacity: f32,
    }

    type RecordedGradient = (Rect, Color, Color, (f32, f32), f32, f32);

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<TokenFill>,
        strokes: Vec<TokenStroke>,
        texts: Vec<TokenText>,
        gradients: Vec<RecordedGradient>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
        clip_depth: i32,
    }

    impl TokenRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                gradients: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
                clip_depth: 0,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.iter().copied().product()
        }
    }

    impl TextMetrics for TokenRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 8.0 * self.scale,
                16.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0 * self.scale
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for TokenRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push(TokenFill {
                rect,
                color,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push(TokenFill {
                rect,
                color,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn fill_gradient_round_rect(
            &mut self,
            rect: Rect,
            from: Color,
            to: Color,
            dir: (f32, f32),
            radius: f32,
        ) {
            self.gradients
                .push((rect, from, to, dir, radius, self.current_opacity()));
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(TokenStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(TokenStroke {
                rect,
                color,
                width,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.texts.push(TokenText {
                origin,
                text: text.to_string(),
                fg: style.fg,
                opacity: self.current_opacity(),
            });
            text.chars().count() as f32 * 8.0 * self.scale
        }

        fn push_clip(&mut self, _rect: Rect) {
            self.clip_depth += 1;
        }

        fn pop_clip(&mut self) {
            self.clip_depth -= 1;
        }

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_stack.push(opacity);
            self.opacity_pushes.push(opacity);
        }

        fn pop_opacity(&mut self) {
            if self.opacity_stack.pop().is_none() {
                self.opacity_mismatch = true;
            }
        }

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    fn custom_tokens() -> (ThemeTokens, Theme) {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.padding_x = 20.0;
        tokens.control.padding_y = 8.0;
        tokens.radius.md = 9.0;
        tokens.border.width = 3.0;
        tokens.focus_ring.width = 3.0;
        tokens.focus_ring.offset = 2.0;
        tokens.focus_ring.color = Color::rgba(0.93, 0.24, 0.37, 1.0);
        tokens.disabled_opacity = 0.58;
        (tokens, Theme::DARK.with_tokens(tokens))
    }

    fn mount_sized<const SEARCH: bool>(widget: &mut TextInputBase<SEARCH>, w: f32, h: f32) {
        if !widget.padding_explicit {
            widget.padding = Edges::symmetric(8.0, 4.0);
            widget.padding_explicit = true;
        }
        let mut cache = LayoutCache::new();
        widget.measure(&Mono, Constraints::loose(Size::new(w, h)), &mut cache);
        widget.arrange(Rect::new(0.0, 0.0, w, h), &Mono, &mut cache);
    }

    fn mount<const SEARCH: bool>(widget: &mut TextInputBase<SEARCH>) {
        mount_sized(widget, 240.0, 24.0);
    }

    fn ctx() -> EventCtx {
        EventCtx::new(None, Size::new(240.0, 24.0))
    }

    fn mount_focused_sized<const SEARCH: bool>(widget: &mut TextInputBase<SEARCH>, w: f32, h: f32) {
        mount_sized(widget, w, h);
        let mut c = EventCtx::new(None, Size::new(w, h));
        let _ = widget.event(&mut c, &UiEvent::Focus(true));
    }

    /// 挂载并让"框架"授予焦点。
    ///
    /// 生产路径里 `focused` **只**由框架的 `Focus(true)` 事件设置；
    /// 单元测试里没有 UiTree，所以显式模拟一次。
    fn mount_focused<const SEARCH: bool>(widget: &mut TextInputBase<SEARCH>) {
        mount(widget);
        let mut c = ctx();
        let _ = widget.event(&mut c, &UiEvent::Focus(true));
    }

    #[test]
    fn soft_hyphen_is_invisible_and_zero_advance_in_text_input() {
        let mut plain = TextInput::new("soft.plain").with_text("ab");
        mount(&mut plain);
        plain.buffer.set_cursor(2);
        let plain_x = plain.cursor_x();

        let mut soft = TextInput::new("soft.hyphen").with_text("a\u{00AD}b");
        mount(&mut soft);
        soft.buffer.set_cursor(soft.buffer.text().len());
        assert_eq!(soft.buffer.text(), "a\u{00AD}b");
        assert!(
            (soft.cursor_x() - plain_x).abs() <= 0.01,
            "U+00AD 不得推进光标：{} vs {}",
            soft.cursor_x(),
            plain_x
        );
        soft.buffer.set_cursor(2);
        assert!(
            (soft.cursor_x() - 8.0).abs() <= 0.01,
            "光标越过 U+00AD 后仍停在 `a` 之后：{}",
            soft.cursor_x()
        );

        let mut rec = Recorder::default();
        soft.render(&mut rec);
        assert!(
            rec.texts.iter().all(|(_, text)| !text.contains('-')),
            "未断行时不得画出可见连字符：{:?}",
            rec.texts
        );
    }

    fn ctrl_key<const SEARCH: bool>(
        w: &mut TextInputBase<SEARCH>,
        ctx: &mut EventCtx,
        key: Key,
        shift: bool,
    ) -> EventResult {
        w.event(
            ctx,
            &UiEvent::Key {
                key,
                modifiers: Modifiers {
                    ctrl: true,
                    shift,
                    ..Modifiers::default()
                },
            },
        )
    }

    fn key<const SEARCH: bool>(
        w: &mut TextInputBase<SEARCH>,
        key: Key,
        shift: bool,
    ) -> EventResult {
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::Key {
                key,
                modifiers: Modifiers {
                    shift,
                    ..Modifiers::default()
                },
            },
        )
    }

    #[test]
    fn ime_anchor_and_caret_rect_share_scaled_centered_text_line() {
        struct ScaledMono;

        impl TextMetrics for ScaledMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 16.0, 32.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                32.0
            }
            fn scale(&self) -> f32 {
                2.0
            }
        }

        struct ScaledProbe {
            scale: f32,
            line_h: f32,
            fills: Vec<Rect>,
            texts: Vec<(Pos, String)>,
        }

        impl TextMetrics for ScaledProbe {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 16.0 * self.scale, self.line_h)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                self.line_h
            }

            fn scale(&self) -> f32 {
                self.scale
            }
        }

        impl RenderCtx for ScaledProbe {
            fn size(&self) -> Size {
                Size::new(480.0, 48.0)
            }

            fn fill_rect(&mut self, rect: Rect, _color: Color) {
                self.fills.push(rect);
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                self.texts.push((origin, text.to_string()));
                text.chars().count() as f32 * 16.0 * self.scale
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let mut input = TextInput::new("scaled.ime");
        let mut cache = LayoutCache::new();
        input.measure(
            &ScaledMono,
            Constraints::loose(Size::new(480.0, 48.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 480.0, 48.0), &ScaledMono, &mut cache);
        let mut c = ctx();
        let _ = input.event(&mut c, &UiEvent::Focus(true));

        let anchor = input.ime_anchor().expect("聚焦后应有 IME 锚点");
        let caret = input.ime_caret_rect().expect("聚焦后应有完整 caret 矩形");
        let tokens = ThemeTokens::DEFAULT;
        let inner = Rect::new(0.0, 0.0, 480.0, 48.0).inset(input.padding_scaled(input.ui_scale));
        let expected_top = inner.y + (inner.h - 32.0) * 0.5;
        assert_eq!(
            anchor.x,
            tokens.control.padding_x * 2.0,
            "padding.left 必须取令牌并按 DPI 缩放"
        );
        assert_eq!(
            caret,
            Rect::new(tokens.control.padding_x * 2.0, expected_top, CARET_W, 32.0),
            "IME caret 必须落在缩放后的内框里、按 32px 行高垂直居中"
        );
        assert_eq!(anchor, Pos::new(caret.x, caret.bottom()));
        assert_eq!(anchor.y, expected_top + 32.0);

        let mut preedit = Composition::empty();
        preedit.set("a", None, Some(0));
        let mut compose_ctx = ctx();
        assert_eq!(
            input.event(&mut compose_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(
            compose_ctx.ime_candidate,
            Some(Pos::new(caret.x, caret.bottom())),
            "候选窗锚点必须与 IME caret / 文本行同源"
        );
        let compose_anchor = input.ime_anchor().expect("预编辑后仍有锚点");
        let compose_caret = input.ime_caret_rect().expect("预编辑后仍有 caret 矩形");
        assert_eq!(compose_anchor, anchor);
        assert_eq!(compose_caret, caret);

        let mut probe = ScaledProbe {
            scale: 2.0,
            line_h: 32.0,
            fills: Vec::new(),
            texts: Vec::new(),
        };
        input.render(&mut probe);
        assert!(
            probe.fills.contains(&caret),
            "实际绘制的 caret 必须使用同一行盒：{:?}",
            probe.fills
        );
        assert!(
            probe
                .texts
                .iter()
                .any(|(origin, text)| text == "a" && (origin.y - expected_top).abs() < 0.01),
            "正文行顶部必须与 caret 行盒同源：{:?}",
            probe.texts
        );
    }

    #[test]
    fn layout_uses_metrics_caret_positions_for_rtl() {
        let mut input = TextInput::new("rtl.layout");
        input.set_text("abc");
        let mut cache = LayoutCache::new();
        input.measure(
            &RtlProbe,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 24.0), &RtlProbe, &mut cache);

        assert_eq!(input.x_of_byte(0), 24.0);
        assert_eq!(input.x_of_byte(1), 16.0);
        assert_eq!(input.x_of_byte(3), 0.0);
        assert_eq!(input.byte_at_x(0.0), 3);
        assert_eq!(input.byte_at_x(23.0), 0);
    }

    #[test]
    fn rtl_arrow_keys_follow_visual_x_and_shift_extends() {
        let mut input = TextInput::new("rtl.arrows").with_text("abc");
        let mut cache = LayoutCache::new();
        input.measure(
            &RtlProbe,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 24.0), &RtlProbe, &mut cache);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Focus(true));
        assert_eq!(input.cursor(), 3);

        for expected in [2, 1, 0] {
            assert!(key(&mut input, Key::Right, false).needs_redraw());
            assert_eq!(input.cursor(), expected, "Right 必须按 shaped X 递增");
        }
        assert!(!key(&mut input, Key::Right, false).needs_redraw());
        assert_eq!(input.cursor(), 0, "视觉最左端必须停住");
        assert!(key(&mut input, Key::Left, false).needs_redraw());
        assert_eq!(input.cursor(), 1);

        input.buffer.set_cursor(0);
        assert!(key(&mut input, Key::Left, true).needs_redraw());
        assert_eq!(input.selection(), Some((0, 1)));
        assert!(key(&mut input, Key::Left, true).needs_redraw());
        assert_eq!(input.selection(), Some((0, 2)), "Shift 必须保留锚点");
        assert!(key(&mut input, Key::Right, false).needs_redraw());
        assert_eq!(input.cursor(), 1);
        assert_eq!(input.selection(), None, "普通移动应折叠选区");
    }

    #[test]
    fn mixed_bidi_arrow_keys_follow_visual_neighbor_not_byte_order() {
        struct MixedBidiMono;

        impl TextMetrics for MixedBidiMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                let boundaries = cluster_boundaries(text);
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

        let text = "aאבb";
        let mut input = TextInput::new("mixed.arrows").with_text(text);
        let mut cache = LayoutCache::new();
        input.measure(
            &MixedBidiMono,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 24.0), &MixedBidiMono, &mut cache);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Focus(true));
        assert_eq!(input.x_of_byte(5), 8.0);
        assert_eq!(input.x_of_byte(1), 8.0);
        assert_eq!(input.x_of_byte(3), 16.0);

        input.buffer.set_cursor(0);
        let mut saw_duplicate_boundary_affinity = false;
        for expected in [1, 5, 3, 1, 5] {
            key(&mut input, Key::Right, false);
            assert_eq!(input.cursor(), expected, "Right 必须按完整视觉停靠点前进");
            let (hint_byte, hint_x) = input.visual_caret_hint.expect("导航必须保留视觉亲和性");
            assert_eq!(hint_byte, expected);
            assert!(
                (input.cursor_x() - hint_x).abs() <= 0.01,
                "绘制/IME/滚动共用的 cursor_x 必须沿用导航选中的 X"
            );
            if (hint_x - input.x_of_byte(expected)).abs() > 0.01 {
                saw_duplicate_boundary_affinity = true;
            }
        }
        assert!(
            saw_duplicate_boundary_affinity,
            "该测试必须真实经过同一逻辑字节对应双视觉 X 的 Bidi 边界"
        );
        // 当前停在上轮（5）的反向侧：byte=5 的去重 X 是 8，而亲和停靠点在 24 一侧。
        assert_eq!(input.cursor(), 5);
        assert!(
            (input.x_of_byte(5) - 8.0).abs() <= 0.01,
            "去重表保留另一侧，正好用于验证亲和建议未被绕过"
        );
        assert!(
            (input.cursor_x() - 24.0).abs() <= 0.01,
            "光标必须停在 Bidi 边界选中的 24 一侧"
        );
        let anchor = input.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert!(
            (anchor.x - (ThemeTokens::DEFAULT.control.padding_x + 24.0)).abs() <= 0.01,
            "IME 锚点必须使用默认令牌水平内距加 24(亲和 X)，而不是去重表的 8"
        );
        let mut rec = Recorder::default();
        input.render(&mut rec);
        let caret_x = ThemeTokens::DEFAULT.control.padding_x + 24.0;
        assert!(
            rec.fills.iter().any(|rect| {
                (rect.x - caret_x).abs() <= 0.01 && (rect.w - CARET_W).abs() <= 0.01
            }),
            "实际绘制 caret 的 X 必须与 navigator hint 一致：{:?}",
            rec.fills
        );

        for expected in [1, 3, 5, 1, 0] {
            key(&mut input, Key::Left, false);
            assert_eq!(input.cursor(), expected, "Left 必须逐停靠点回退");
            let (hint_byte, hint_x) = input
                .visual_caret_hint
                .expect("Left 导航必须保留视觉亲和性");
            assert_eq!(hint_byte, expected);
            assert!(
                (input.cursor_x() - hint_x).abs() <= 0.01,
                "Left 导航后的 cursor_x 必须与 hint 一致"
            );
        }
    }

    #[test]
    fn reversed_shaped_arrows_stay_on_emoji_cluster_boundaries() {
        struct ReversedClusters;

        impl TextMetrics for ReversedClusters {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
                let boundaries = cluster_boundaries(text);
                let width = (boundaries.len().saturating_sub(1) * 8) as f32;
                Some(ShapedLineMetrics {
                    width,
                    carets: boundaries
                        .into_iter()
                        .enumerate()
                        .map(|(index, offset)| TextCaret {
                            offset,
                            x: width - index as f32 * 8.0,
                        })
                        .collect(),
                })
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let family = "👨‍👩‍👧‍👦";
        let text = format!("{family}a");
        let boundaries = cluster_boundaries(&text);
        let mut input = TextInput::new("emoji.arrows").with_text(&text);
        let mut cache = LayoutCache::new();
        input.measure(
            &ReversedClusters,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(
            Rect::new(0.0, 0.0, 240.0, 24.0),
            &ReversedClusters,
            &mut cache,
        );
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Focus(true));

        key(&mut input, Key::Right, false);
        assert_eq!(input.cursor(), family.len());
        assert!(
            boundaries.contains(&input.cursor()),
            "光标不能落进 ZWJ 序列"
        );
        key(&mut input, Key::Right, false);
        assert_eq!(input.cursor(), 0);
        key(&mut input, Key::Left, false);
        assert_eq!(input.cursor(), family.len());
    }

    #[test]
    fn layout_uses_proportional_shaped_advances_for_carets_and_hit_testing() {
        struct ProportionalProbe;

        impl TextMetrics for ProportionalProbe {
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
                    width: text.chars().count() as f32 * 7.0,
                    carets: (0..=text.len())
                        .map(|offset| TextCaret {
                            offset,
                            x: offset as f32 * 7.0,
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

        let mut input = TextInput::new("prop.layout").with_text("abc");
        let mut cache = LayoutCache::new();
        input.measure(
            &ProportionalProbe,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(
            Rect::new(0.0, 0.0, 240.0, 24.0),
            &ProportionalProbe,
            &mut cache,
        );

        assert_eq!(input.x_of_byte(1), 7.0, "光标必须用 shaped 推进");
        assert_eq!(input.x_of_byte(3), 21.0);
        assert_eq!(input.byte_at_x(7.0), 1);
        assert_eq!(input.byte_at_x(14.0), 2);
        assert_eq!(input.layout_width, 21.0);
    }

    #[test]
    fn duplicate_visual_x_is_walked_as_complete_stop_sequence() {
        struct DuplicateStops;

        impl TextMetrics for DuplicateStops {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }
            fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
                if text != "abc" {
                    return None;
                }
                Some(ShapedLineMetrics {
                    width: 20.0,
                    carets: vec![
                        TextCaret { offset: 0, x: 0.0 },
                        TextCaret { offset: 1, x: 10.0 },
                        TextCaret { offset: 2, x: 10.0 },
                        TextCaret { offset: 3, x: 20.0 },
                    ],
                })
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }

        let mut input = TextInput::new("tie").with_text("abc");
        input.layout_from_metrics(&DuplicateStops);
        assert_eq!(
            input.byte_at_x(10.0),
            1,
            "同一个视觉 X 必须与 render/TextArea 一样取更早逻辑边界"
        );
        input.buffer.set_cursor(0);
        let current = input
            .visual_stop_for_cursor(false)
            .expect("光标应有视觉停靠点");
        assert_eq!(
            input
                .visual_neighbor_stop(current, false)
                .map(|glyph| glyph.byte),
            Some(1),
            "向右必须先经过重复 X 的第一个逻辑停靠点"
        );
        input.buffer.set_cursor(1);
        let current = input
            .visual_stop_for_cursor(false)
            .expect("光标应有视觉停靠点");
        assert_eq!(
            input
                .visual_neighbor_stop(current, false)
                .map(|glyph| glyph.byte),
            Some(2),
            "重复 X 上的两个逻辑停靠点都必须可达"
        );
        input.buffer.set_cursor(2);
        let current = input
            .visual_stop_for_cursor(false)
            .expect("光标应有视觉停靠点");
        assert_eq!(
            input
                .visual_neighbor_stop(current, false)
                .map(|glyph| glyph.byte),
            Some(3),
            "越过重复 X 后继续到下一个视觉停靠点"
        );
        input.buffer.set_cursor(3);
        let current = input
            .visual_stop_for_cursor(true)
            .expect("光标应有视觉停靠点");
        assert_eq!(
            input
                .visual_neighbor_stop(current, true)
                .map(|glyph| glyph.byte),
            Some(2),
            "向左必须先经过重复 X 的第二个逻辑停靠点"
        );
        input.buffer.set_cursor(2);
        let current = input
            .visual_stop_for_cursor(true)
            .expect("光标应有视觉停靠点");
        assert_eq!(
            input
                .visual_neighbor_stop(current, true)
                .map(|glyph| glyph.byte),
            Some(1),
            "向左保留重复 X 上的每一个逻辑停靠点"
        );
        input.buffer.set_cursor(1);
        let current = input
            .visual_stop_for_cursor(true)
            .expect("光标应有视觉停靠点");
        assert_eq!(
            input
                .visual_neighbor_stop(current, true)
                .map(|glyph| glyph.byte),
            Some(0),
            "向左越过重复 X 后回到起点"
        );
    }

    #[test]
    fn single_line_inputs_normalize_newlines_on_every_text_entry() {
        struct ClipboardWithNewlines;
        impl Clipboard for ClipboardWithNewlines {
            fn get(&mut self) -> Option<String> {
                Some("g\r\nh".to_string())
            }
            fn set(&mut self, _text: &str) {}
        }

        let mut input = TextInput::new("newline")
            .with_text("a\r\nb")
            .with_clipboard(Box::new(ClipboardWithNewlines));
        assert_eq!(input.text(), "a b");

        input.set_text("c\rd\ne");
        assert_eq!(input.text(), "c d e");
        mount_focused(&mut input);
        let mut c = ctx();

        input.event(&mut c, &UiEvent::Text("f\r\ng".into()));
        assert_eq!(input.text(), "c d ef g");

        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('v'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
            },
        );
        assert_eq!(input.text(), "c d ef gg h");

        input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", "i\r\nj"),
            },
        );
        assert_eq!(input.text(), "c d ef gg hi j");

        input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text".into(),
                args: Json::obj().set("text", "k\rl\nm"),
            },
        );
        assert_eq!(input.text(), "k l m");
        assert!(!input.text().contains(['\r', '\n']));
    }

    #[test]
    fn single_line_normalization_covers_all_unicode_paragraph_separators() {
        for (source, expected) in [
            ("a\r\nb", "a b"),
            ("a\rb", "a b"),
            ("a\nb", "a b"),
            ("a\u{001C}b", "a b"),
            ("a\u{001D}b", "a b"),
            ("a\u{001E}b", "a b"),
            ("a\u{0085}b", "a b"),
            ("a\u{2028}b", "a b"),
            ("a\u{2029}b", "a b"),
            ("a\u{000B}b", "a b"),
            ("a\u{000C}b", "a b"),
        ] {
            assert_eq!(single_line_text(source), expected, "{source:?}");
        }

        let source = "a\u{0085}b\u{2028}c";
        assert_eq!(single_line_text(source), "a b c");
        assert_eq!(single_line_offset(source, 0), 0);
        assert_eq!(single_line_offset(source, 1), 1, "NEL 之前");
        assert_eq!(single_line_offset(source, 3), 2, "NEL 之后变成空格");
        assert_eq!(single_line_offset(source, 4), 3, "U+2028 之前");
        assert_eq!(single_line_offset(source, 7), 4, "U+2028 之后变成空格");
        assert_eq!(single_line_offset(source, 8), 5, "尾字符保持可达");

        assert_eq!(single_line_offset("a\r\nb", 2), 1, "CRLF 中点仍在空格前");
        assert_eq!(single_line_offset("a\r\nb", 3), 2, "跨过 LF 后才越过空格");

        let (text, [anchor, cursor]) = single_line_snapshot("a\u{0085}bc", [1, 3]);
        assert_eq!(text, "a bc");
        assert_eq!([anchor, cursor], [1, 2]);
    }

    #[test]
    fn normalized_nel_keeps_following_text_laid_out_and_rendered() {
        let mut input = TextInput::new("nel.visible").with_text("a\u{0085}b");
        assert_eq!(input.text(), "a b");

        mount(&mut input);
        assert_eq!(input.x_of_byte(0), 0.0);
        assert_eq!(input.x_of_byte(1), 8.0);
        assert_eq!(input.x_of_byte(2), 16.0);
        assert_eq!(input.x_of_byte(3), 24.0, "NEL 后的 b 必须有 caret");
        assert_eq!(input.byte_at_x(16.0), 2, "点击 b 必须命中其后字符");

        let mut recorder = Recorder::default();
        input.render(&mut recorder);
        assert!(
            recorder.texts.iter().any(|(_, text)| text == "a b"),
            "渲染必须画出 NEL 后的 b：{:?}",
            recorder.texts
        );

        let forced = TextInput::new("forced.breaks").with_text("a\u{000B}b\u{000C}c");
        assert_eq!(
            forced.text(),
            "a b c",
            "VT/FF 是 mandatory break，不能留在单行 buffer 里"
        );
    }

    #[test]
    fn key_char_line_separator_is_normalized_to_space() {
        let mut input = TextInput::new("zl").with_text("a");
        mount_focused(&mut input);
        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('\u{2028}'),
                modifiers: Modifiers::default(),
            },
        );
        assert!(result.needs_redraw());
        assert_eq!(input.text(), "a ");
        assert!(!input.text().contains('\u{2028}'));
    }

    #[test]
    fn set_text_selection_normalizes_newlines_and_remaps_offsets() {
        let mut input = TextInput::new("snapshot").with_text("old");
        mount_focused(&mut input);
        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "a\r\nb")
                    .set("anchor", 3usize)
                    .set("cursor", 4usize),
            },
        );
        assert!(result.needs_redraw());
        assert_eq!(input.text(), "a b");
        assert_eq!(input.selection(), Some((2, 3)));
    }

    #[test]
    fn approximate_relayout_keeps_rtl_run_geometry() {
        let mut input = TextInput::new("rtl.approx").with_text("אבג");
        input.cell_w = 8.0;
        input.wide_w = 16.0;
        input.layout_approx_dirty = true;
        input.relayout_cached();

        assert_eq!(input.layout_direction, TextDirection::Rtl);
        assert_eq!(input.x_of_byte(0), 24.0);
        assert_eq!(input.x_of_byte(input.text().len()), 0.0);
        assert_eq!(input.layout_runs.len(), 1);
        assert_eq!(input.layout_runs[0].direction, TextDirection::Rtl);
    }

    #[test]
    fn mixed_bidi_selection_returns_disjoint_visual_spans() {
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
                let count = text.chars().count() as f32;
                let width = count * 8.0;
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
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        let runs = bidi.runs_for_line(0..text.len());
        let spans = selection_spans_with_metrics(
            &DirectionalMono,
            text,
            &TextStyle::default(),
            &runs,
            0,
            3,
        )
        .expect("方向化度量应返回视觉区间");
        assert_eq!(spans.len(), 2, "混合 bidi 选区不能合并成首尾 min/max");
        assert!((spans[0].0 - 0.0).abs() < 0.01);
        assert!((spans[0].1 - 8.0).abs() < 0.01);
        assert!((spans[1].0 - 16.0).abs() < 0.01);
        assert!((spans[1].1 - 24.0).abs() < 0.01);
    }

    #[test]
    fn selection_spans_cover_split_grapheme_fragments() {
        struct SplitGraphemeMetrics;

        impl TextMetrics for SplitGraphemeMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_with_runs(
                &self,
                text: &str,
                _style: &TextStyle,
                runs: &[TextRun],
            ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
                let mut left = Vec::with_capacity(runs.len());
                let mut pen = 0.0f32;
                for run in runs {
                    left.push(pen);
                    pen += text.get(run.range.clone())?.chars().count() as f32 * 8.0;
                }
                let boundaries = y901_ui::cluster_boundaries(text);
                let grapheme_starts = boundaries[..boundaries.len() - 1].to_vec();
                let x_at = |run_index: usize, byte: usize| {
                    let run = &runs[run_index];
                    let run_width = text
                        .get(run.range.clone())
                        .map_or(0.0, |slice| slice.chars().count() as f32 * 8.0);
                    let right = left[run_index] + run_width;
                    let before = text
                        .get(run.range.start..byte)
                        .map_or(0.0, |slice| slice.chars().count() as f32 * 8.0);
                    match run.direction {
                        TextDirection::Ltr | TextDirection::Auto => left[run_index] + before,
                        TextDirection::Rtl => right - before,
                    }
                };

                let mut visual_carets = Vec::new();
                for (run_index, run) in runs.iter().enumerate() {
                    for &byte in &grapheme_starts {
                        if byte >= run.range.start && byte < run.range.end {
                            visual_carets.push(VisualCaretStop {
                                caret: TextCaret {
                                    offset: byte,
                                    x: x_at(run_index, byte),
                                },
                                run_index,
                            });
                        }
                    }
                    if run.range.end == text.len() || grapheme_starts.contains(&run.range.end) {
                        visual_carets.push(VisualCaretStop {
                            caret: TextCaret {
                                offset: run.range.end,
                                x: x_at(run_index, run.range.end),
                            },
                            run_index,
                        });
                    }
                }

                let mut carets = Vec::new();
                for &byte in &grapheme_starts {
                    let run_index = runs
                        .iter()
                        .position(|run| byte >= run.range.start && byte < run.range.end)?;
                    carets.push(TextCaret {
                        offset: byte,
                        x: x_at(run_index, byte),
                    });
                }
                let end_run = runs.iter().position(|run| run.range.end == text.len())?;
                carets.push(TextCaret {
                    offset: text.len(),
                    x: x_at(end_run, text.len()),
                });

                Some((
                    ShapedLineLayout {
                        width: pen,
                        carets,
                        glyphs: Vec::new(),
                    },
                    visual_carets,
                ))
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let text = "\u{0600}\u{0627}x";
        let bidi = BidiParagraph::new(text, TextDirection::Auto);
        let runs = bidi.runs_for_line(0..text.len());
        let spans = selection_spans_with_metrics(
            &SplitGraphemeMetrics,
            text,
            &TextStyle::default(),
            &runs,
            0,
            text.len(),
        )
        .expect("整行选区的 split-grapheme 视觉区间");

        assert_eq!(
            spans,
            vec![(0.0, 24.0)],
            "整行选区的视觉 run 边界必须连续覆盖，不能漏掉 split-grapheme 的一半"
        );

        let split_grapheme = selection_spans_with_metrics(
            &SplitGraphemeMetrics,
            text,
            &TextStyle::default(),
            &runs,
            0,
            4,
        )
        .expect("split-grapheme 选区");
        assert_eq!(split_grapheme, vec![(8.0, 24.0)]);

        let tail = selection_spans_with_metrics(
            &SplitGraphemeMetrics,
            text,
            &TextStyle::default(),
            &runs,
            4,
            text.len(),
        )
        .expect("split-grapheme 之后的普通选区");
        assert_eq!(tail, vec![(0.0, 8.0)]);

        let partial_text = "\u{0600}\u{0627}\u{0628}x";
        let partial_bidi = BidiParagraph::new(partial_text, TextDirection::Auto);
        let partial_runs = partial_bidi.runs_for_line(0..partial_text.len());
        assert_eq!(
            partial_runs
                .iter()
                .map(|run| (run.range.clone(), run.direction))
                .collect::<Vec<_>>(),
            vec![
                (6..7, TextDirection::Ltr),
                (2..6, TextDirection::Rtl),
                (0..2, TextDirection::Ltr),
            ],
            "测试必须覆盖 split grapheme 的第二个 run 被部分选中的真实视觉顺序"
        );
        let partial = selection_spans_with_metrics(
            &SplitGraphemeMetrics,
            partial_text,
            &TextStyle::default(),
            &partial_runs,
            0,
            4,
        )
        .expect("部分 split-grapheme 选区");
        assert_eq!(
            partial,
            vec![(16.0, 32.0)],
            "选中首个 grapheme 时必须同时覆盖 Arabic 基字与前置记号，不能只高亮右侧一半"
        );

        let ltr_split_text = "z\u{0600}ax";
        let ltr_split_runs = [
            TextRun {
                range: 0..1,
                direction: TextDirection::Ltr,
            },
            TextRun {
                range: 1..3,
                direction: TextDirection::Ltr,
            },
            TextRun {
                range: 3..5,
                direction: TextDirection::Ltr,
            },
        ];
        let ltr_split = selection_spans_with_metrics(
            &SplitGraphemeMetrics,
            ltr_split_text,
            &TextStyle::default(),
            &ltr_split_runs,
            0,
            4,
        )
        .expect("无法重建视觉盒的 LTR split-grapheme 选区");
        assert_eq!(
            ltr_split,
            vec![(0.0, 24.0)],
            "视觉盒未知时必须回退到全局停靠点，不能因其他 run 已有 span 就漏选区"
        );
    }

    #[derive(Default)]
    struct StrictFailureMetrics {
        measured: RefCell<Vec<String>>,
        legacy_shaped: RefCell<Vec<String>>,
    }

    impl StrictFailureMetrics {
        fn reset(&self) {
            self.measured.borrow_mut().clear();
            self.legacy_shaped.borrow_mut().clear();
        }
    }

    impl TextMetrics for StrictFailureMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            self.measured.borrow_mut().push(text.to_owned());
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
            self.legacy_shaped.borrow_mut().push(text.to_owned());
            Some(ShapedLineMetrics {
                width: 777.0,
                carets: vec![
                    TextCaret { offset: 0, x: 0.0 },
                    TextCaret {
                        offset: text.len(),
                        x: 777.0,
                    },
                ],
            })
        }

        fn shaped_line_full_with_runs(
            &self,
            _text: &str,
            _style: &TextStyle,
            _runs: &[TextRun],
        ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
            None
        }

        fn shaping_fail_closed(&self) -> bool {
            true
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[test]
    fn strict_shaping_failure_clears_text_input_without_legacy_fallback() {
        let text = "e\u{301}x";
        let style = TextStyle::default();
        let metrics = StrictFailureMetrics::default();

        let mut input = TextInput::new("strict.input").with_text(text);
        input.layout_from_metrics(&metrics);
        assert_eq!(input.layout.len(), 1, "严格失败只保留一个零位停靠点");
        assert_eq!(input.layout[0].byte, 0);
        assert_eq!(input.layout[0].x, 0.0);
        assert_eq!(input.layout_width, 0.0);
        assert_eq!(input.layout_direction, TextDirection::Ltr);
        assert!(
            input.layout_runs.is_empty(),
            "严格失败不得保留可触发逐 run 回退的布局 run"
        );
        assert_eq!(input.visual_stops.len(), 1);
        assert_eq!(input.visual_stops[0].byte, 0);
        assert_eq!(input.visual_stops[0].x, 0.0);
        assert_eq!(input.visual_stops[0].run_index, 0);
        assert_eq!(input.visual_caret_hint, None);
        assert!(
            metrics
                .measured
                .borrow()
                .iter()
                .all(|measured| measured == "M" || measured == "中"),
            "严格失败只能读取格宽探针，不能回退测量正文：{:?}",
            metrics.measured.borrow()
        );
        assert!(
            metrics.legacy_shaped.borrow().is_empty(),
            "严格失败不得转入旧 shaped_line：{:?}",
            metrics.legacy_shaped.borrow()
        );

        metrics.reset();
        let runs = [TextRun {
            range: 0..text.len(),
            direction: TextDirection::Ltr,
        }];
        assert_eq!(
            selection_spans_with_metrics(&metrics, text, &style, &runs, 0, text.len()),
            Some(Vec::new()),
            "严格失败时选区几何必须为空，不能按 legacy 文本宽度猜测"
        );
        assert!(metrics.measured.borrow().is_empty());
        assert!(metrics.legacy_shaped.borrow().is_empty());

        metrics.reset();
        let preedit = shape_visual_text(&metrics, text, &style, TextDirection::Auto);
        assert_eq!(preedit.width, 0.0);
        assert!(preedit.carets.is_empty());
        assert!(preedit.visual_carets.is_empty());
        assert_eq!(preedit.direction, TextDirection::Ltr);
        assert_eq!(preedit.runs, runs);
        assert!(metrics.measured.borrow().is_empty());
        assert!(metrics.legacy_shaped.borrow().is_empty());
    }

    #[test]
    fn ime_preedit_shapes_full_rtl_run_and_advances_anchor() {
        let mut input = TextInput::new("ime.rtl").with_text("x");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("אב".into()));

        let anchor = input.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert!(
            anchor.x.abs() < 0.01,
            "RTL preedit 的锚点应在完整串的视觉末端，实际 {}",
            anchor.x
        );

        let mut rec = Recorder::default();
        input.render(&mut rec);
        assert!(
            rec.texts
                .iter()
                .any(|(x, text)| text == "אב" && x.abs() < 0.01),
            "完整 RTL preedit 应一次按视觉 run 绘制：{:?}",
            rec.texts
        );
        assert!(
            rec.fills.iter().any(|rect| (rect.w - 16.0).abs() < 0.01),
            "下划线宽度必须基于完整 preedit：{:?}",
            rec.fills
        );
        assert!(
            !rec.texts.iter().any(|(_, text)| text == "א" || text == "ב"),
            "preedit 不能逐字符重排：{:?}",
            rec.texts
        );
    }

    /// 大文本排版必须按 cluster 增量量宽，不能对每个边界重走整段前缀。
    ///
    /// 旧实现逐个调用默认 `caret_x`，每个前缀都从 0 重新量，整体 O(n²)；
    /// 20 万字符的光标护栏测试因此从毫秒级变成数分钟。
    #[test]
    fn large_text_layout_measures_each_cluster_once() {
        struct CountingMono {
            calls: Cell<u64>,
        }
        impl TextMetrics for CountingMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                self.calls.set(self.calls.get() + 1);
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }

        let metrics = CountingMono {
            calls: Cell::new(0),
        };
        let text = "x".repeat(512);
        let mut input = TextInput::new("linear.layout").with_text(text);
        input.layout_from_metrics(&metrics);
        assert_eq!(input.layout.len(), 513, "每个 cluster 边界一条停靠点");
        assert!(
            metrics.calls.get() <= 520,
            "512 个 ASCII 字符触发了 {} 次 measure_text，说明又在重走前缀",
            metrics.calls.get()
        );
    }

    // ---------- 综合流程 ----------

    /// **回归**：编辑之后**同一帧内**的点击必须用新排版表映射。
    ///
    /// 编辑只返回 `Redraw`（不触发布局），旧实现在这一帧里仍用编辑前的排版表。
    /// 用"追加两个字符再点击"来区分：旧表只有 `a/b` 两格（中点在 4/12），
    /// 点行内 x=14 会一路走到"末尾"→ 光标 4；新表有 `a/b/c/d` 四格，
    /// x=14 落在 `c` 的左半边 → 光标 2。
    #[test]
    fn click_after_edit_in_the_same_frame_uses_fresh_layout() {
        let mut w = TextInput::new("input").with_text("ab");
        mount_focused(&mut w);
        // 渲染一次，让排版表按真实度量建好并缓存 cell 宽度
        let mut rec = Recorder::default();
        w.render(&mut rec);

        // 光标到末尾后追加两个字符：文本变 "abcd"，但**没有重排**
        w.buffer.set_cursor(w.buffer.len_bytes());
        for ch in ['c', 'd'] {
            let mut c = ctx();
            w.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Char(ch),
                    modifiers: Modifiers::default(),
                },
            );
        }
        assert_eq!(w.text(), "abcd");

        // 同一帧内点击：padding.left = 8，点 x = 22 → 行内 14
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(22.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            w.cursor(),
            2,
            "编辑后点击必须用新排版表（旧排版表里只有两格，会落到末尾 4）"
        );
    }

    #[test]
    fn shift_click_extends_selection_without_seeding_double_click() {
        let mut w = TextInput::new("input").with_text("abcdef");
        mount_focused(&mut w);

        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.cursor(), 0);
        assert_eq!(w.selection(), None);

        let mut c = ctx();
        w.event(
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
        assert_eq!(w.anchor(), 0);
        assert_eq!(w.cursor(), 3);
        assert_eq!(w.selection(), Some((0, 3)));
        assert_eq!(w.buffer().selected_text(), Some("abc"));
        assert!(
            w.last_click.is_none(),
            "Shift+点击不得作为下一次双击选词的起点"
        );
    }

    #[test]
    fn full_flow_click_shift_select_replace_backspace() {
        let mut w = TextInput::new("input").with_text("abc中");
        mount_focused(&mut w);

        // 1) 点击：padding.left=8，文字起点 x=8；点 x=30 → 行内 22
        //    边界 0/8/16/24/40，22 更靠近 24（不是 16/24 的正中平局）→ byte 3
        let mut c = ctx();
        let r = w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(30.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(r.needs_redraw());
        // 新契约：点击只"请求"焦点，focused 由框架的 Focus(true) 设置\n        assert!(!w.is_focused(), "点击本身不应直接置位 focused");
        assert_eq!(c.focus_request.as_deref(), Some("input"));
        assert_eq!(w.cursor(), 3);
        assert_eq!(w.anchor(), 3);
        assert_eq!(w.selection(), None);

        // 2) Shift+Right 两次：先选 '中'，再尝试右移（已到末尾）
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.selection(), Some((3, 6)), "应选中整个 '中'");
        assert_eq!(w.buffer().selected_text(), Some("中"));

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.selection(), Some((3, 6)), "已在末尾，选区不变");

        // 3) 输入替换选区
        let r = w.event(&mut c, &UiEvent::Text("X".to_string()));
        // **新状态机：编辑只需 `Redraw`**。
        // 宽度已由父级锁死（`measure` 不再跟内容走），所以文字变化
        // 不会改变布局；旧期望 `Relayout` 是"宽度跟内容走"那个时代的产物，
        // 而那正是打字引发整窗重绘的根因，已被废弃。
        assert!(r.needs_redraw() && !r.needs_relayout());
        assert_eq!(w.text(), "abcX");
        assert_eq!(w.cursor(), 4);
        assert_eq!(w.anchor(), 4);
        assert_eq!(w.selection(), None);

        // 4) 退格删除 'X'
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.text(), "abc");
        assert_eq!(w.cursor(), 3);
        assert_eq!(w.anchor(), 3);
    }

    #[test]
    fn shift_selection_then_ctrl_a_then_replace() {
        let mut w = TextInput::new("i").with_text("hello");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.cursor(), 0);

        // Shift+Right 三次 → 选中 "hel"
        for _ in 0..3 {
            w.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Right,
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                },
            );
        }
        assert_eq!(w.selection(), Some((0, 3)));
        assert_eq!(w.buffer().selected_text(), Some("hel"));

        // Ctrl+A 全选
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('a'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.selection(), Some((0, 5)));

        // 输入替换全部
        w.event(&mut c, &UiEvent::Text("Y901".to_string()));
        assert_eq!(w.text(), "Y901");
        assert_eq!(w.cursor(), 4);
    }

    // ---------- 鼠标拖拽 ----------

    #[test]
    fn drag_creates_selection() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();

        // 按下在 x=8（byte 0）
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.anchor(), 0);

        // 拖到 x=8+24 → byte 3
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(32.0, 12.0),
            },
        );
        assert_eq!(w.selection(), Some((0, 3)));
        assert_eq!(w.buffer().selected_text(), Some("abc"));

        // 拖回 x=8+8 → byte 1（反向选择，锚点不动）
        // 拖回 x=8+8 → byte 1（反向选择，锚点不动；选区被规范化为 (0,1)）
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(16.0, 12.0),
            },
        );
        assert_eq!(w.selection(), Some((0, 1)));

        // 松开后继续移动不再改选区
        w.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(100.0, 12.0),
            },
        );
        assert_eq!(w.selection(), Some((0, 1)), "松开后选区保持");
    }

    // ---------- 键盘细节 ----------

    #[test]
    fn home_end_and_delete() {
        let mut w = TextInput::new("i").with_text("abc中");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::End,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.cursor(), 6);

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Home,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.cursor(), 0);

        // Delete 删掉光标后的 'a'
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Delete,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.text(), "bc中");
        assert_eq!(w.cursor(), 0);
    }

    #[test]
    fn ctrl_home_end_jump_to_document_bounds_and_extend_selection() {
        let mut w = TextInput::new("i").with_text("abc中");
        mount_focused(&mut w);
        let mut c = ctx();

        ctrl_key(&mut w, &mut c, Key::Home, false);
        assert_eq!(w.cursor(), 0, "Ctrl+Home 应到文首");
        ctrl_key(&mut w, &mut c, Key::End, false);
        assert_eq!(w.cursor(), 6, "Ctrl+End 应到文末");
        assert_eq!(w.selection(), None);

        ctrl_key(&mut w, &mut c, Key::Home, false);
        ctrl_key(&mut w, &mut c, Key::End, true);
        assert_eq!(w.selection(), Some((0, 6)), "Ctrl+Shift+End 应扩选到文末");
        ctrl_key(&mut w, &mut c, Key::Home, true);
        assert_eq!(
            w.selection(),
            None,
            "锚点已在文首时 Ctrl+Shift+Home 折叠选区"
        );

        // 反向扩选也要生效：从文末把锚点留在文末，光标移到文首。
        ctrl_key(&mut w, &mut c, Key::End, false);
        ctrl_key(&mut w, &mut c, Key::Home, true);
        assert_eq!(w.selection(), Some((0, 6)));
    }

    #[test]
    fn backspace_across_cjk() {
        let mut w = TextInput::new("i").with_text("a中");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(200.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(w.cursor(), 4, "点最右侧应落到末尾");

        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(w.text(), "a", "一次退格删掉整个 '中'");
        assert_eq!(w.cursor(), 1);
    }

    #[test]
    fn ctrl_backspace_and_delete_remove_adjacent_words() {
        let mut back = TextInput::new("i.back").with_text("alpha beta  gamma");
        mount_focused(&mut back);
        let mut c = ctx();

        assert_eq!(
            ctrl_key(&mut back, &mut c, Key::Backspace, false),
            EventResult::Redraw
        );
        assert_eq!(back.text(), "alpha beta  ");
        assert_eq!(back.cursor(), 12);

        let mut forward = TextInput::new("i.forward").with_text("alpha beta  gamma");
        mount_focused(&mut forward);
        forward.buffer.set_cursor(0);
        assert_eq!(
            ctrl_key(&mut forward, &mut c, Key::Delete, false),
            EventResult::Redraw
        );
        assert_eq!(forward.text(), "beta  gamma");
        assert_eq!(forward.cursor(), 0);

        forward.buffer.set_selection(0, 5);
        ctrl_key(&mut forward, &mut c, Key::Backspace, false);
        assert_eq!(forward.text(), " gamma");
        assert_eq!(forward.cursor(), 0);
    }

    #[test]
    fn unfocused_ignores_keyboard() {
        let mut w = TextInput::new("i").with_text("x");
        mount(&mut w);
        let mut c = ctx();

        let r = w.event(&mut c, &UiEvent::Text("z".to_string()));
        assert_eq!(r, EventResult::Ignored);
        assert_eq!(w.text(), "x");

        let r = w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Default::default(),
            },
        );
        assert_eq!(r, EventResult::Ignored);
        assert_eq!(w.text(), "x");
    }

    // ---------- 剪贴板 ----------

    #[test]
    fn copy_paste_through_clipboard() {
        let mut w = TextInput::new("i")
            .with_text("hello world")
            .with_clipboard(Box::new(MemoryClipboard::default()));
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        // 选中 "hello"
        for _ in 0..5 {
            w.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Right,
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                },
            );
        }
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('c'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );

        // 移到末尾粘贴
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::End,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('v'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(w.text(), "hello worldhello");
    }

    #[test]
    fn cut_copies_selection_and_undo_restores_it() {
        let mut w = TextInput::new("i")
            .with_text("hello world")
            .with_clipboard(Box::new(MemoryClipboard::default()));
        mount_focused(&mut w);
        let mut c = ctx();

        ctrl_key(&mut w, &mut c, Key::Char('a'), false);
        let r = ctrl_key(&mut w, &mut c, Key::Char('x'), false);
        assert!(r.needs_redraw(), "有选区时 Ctrl+X 应重画");
        assert_eq!(w.text(), "");
        assert_eq!(w.clipboard.get().as_deref(), Some("hello world"));
        assert_eq!(w.buffer().undo_depth(), 1, "Ctrl+X 必须记录一次撤销");

        let r = ctrl_key(&mut w, &mut c, Key::Char('z'), false);
        assert!(r.needs_redraw(), "Ctrl+Z 应恢复被剪切的正文");
        assert_eq!(w.text(), "hello world");
        assert_eq!(w.buffer().undo_depth(), 0);
        assert!(w.buffer().can_redo(), "撤销剪切后应可重做");
    }

    // ---------- 渲染 ----------

    #[test]
    fn render_draws_background_selection_caret() {
        let mut w = TextInput::new("i").with_text("ab");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
        );

        let mut rec = Recorder::default();
        w.render(&mut rec);

        assert!(
            rec.fills
                .iter()
                .any(|r| *r == Rect::new(0.0, 0.0, 240.0, 24.0)),
            "应画背景"
        );
        assert!(
            rec.fills.iter().any(|r| r.x == 8.0 && r.w == 8.0),
            "应有 8px 宽的选区高亮"
        );
        // **新行为：整串一次绘制**（不再逐字符），
        // 因此断言"画了整串"，而不是"画了单个 'a'"。
        // 逐字符绘制会让组件层与渲染层各自算一套字宽，
        // 比例字体下就会出现"有的字空隙大、有的字挤在一起"。
        assert!(
            rec.texts.iter().any(|(_, t)| t == "ab"),
            "应整串绘制文本，实际: {:?}",
            rec.texts
        );
        // 整串绘制：内容已在上一条断言里覆盖，这里只需确认没有逐字拆开。
        assert!(
            !rec.texts.iter().any(|(_, t)| t == "b"),
            "不应再逐字符绘制（否则字宽会被计两次）"
        );
        // 光标线（1.5px 宽）
        assert!(rec.fills.iter().any(|r| (r.w - 1.5).abs() < 0.01));
    }

    #[test]
    fn render_only_scale_change_recomputes_padding_and_origin() {
        struct ScaledRender {
            scale: f32,
            origins: Vec<Pos>,
        }

        impl TextMetrics for ScaledRender {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(
                    text.chars().count() as f32 * 8.0 * self.scale,
                    16.0 * self.scale,
                )
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.scale
            }

            fn scale(&self) -> f32 {
                self.scale
            }
        }

        impl RenderCtx for ScaledRender {
            fn size(&self) -> Size {
                Size::new(240.0, 48.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                self.origins.push(origin);
                text.chars().count() as f32 * 8.0 * self.scale
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let mut input = TextInput::new("dpi.render").with_text("abc");
        let mut cache = LayoutCache::new();
        let initial = ScaledRender {
            scale: 1.0,
            origins: Vec::new(),
        };
        input.measure(
            &initial,
            Constraints::loose(Size::new(240.0, 48.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 48.0), &initial, &mut cache);
        assert_eq!(input.ui_scale, 1.0);

        // 只 render：不重新 measure/arrange。
        let mut scaled = ScaledRender {
            scale: 2.0,
            origins: Vec::new(),
        };
        input.render(&mut scaled);
        assert_eq!(input.ui_scale, 2.0, "render 必须先同步 DPI");
        assert_eq!(input.line_h, 32.0);
        let origin = *scaled.origins.first().expect("应绘制正文");
        let tokens = ThemeTokens::DEFAULT;
        let padding = input.padding_scaled(input.ui_scale);
        assert_eq!(
            padding,
            Edges::symmetric(
                tokens.control.padding_x * 2.0,
                tokens.control.padding_y * 2.0
            ),
            "render 必须按缩放后的令牌内距计算绘制内框"
        );
        let inner_h = 48.0 - padding.vertical();
        let expected_y = padding.top + (inner_h - input.line_h) * 0.5;
        assert!(
            (origin.x - padding.left).abs() < 0.01,
            "正文 x 必须使用缩放后的令牌 padding.left：{origin:?}"
        );
        assert!(
            (origin.y - expected_y).abs() < 0.01,
            "正文 y 必须在缩放后的令牌内框里垂直居中：{origin:?}"
        );
    }

    #[test]
    fn long_text_scrolls_to_follow_caret() {
        let mut w = TextInput::new("i");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        // 输入 40 个字符 = 320px，远超 224px 可视宽度
        w.event(&mut c, &UiEvent::Text("x".repeat(40)));
        assert_eq!(w.text().len(), 40);

        let mut rec = Recorder::default();
        w.render(&mut rec);
        assert!(w.scroll_x() > 0.0, "光标应把视口推着走");
        // 光标必须落在可视区内
        let caret_world = 8.0 + 40.0 * 8.0 - w.scroll_x();
        assert!(caret_world <= 240.0 - 8.0 + 1.0);
    }

    #[test]
    fn caret_at_right_edge_stays_fully_visible() {
        let mut w = TextInput::new("i");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(&mut c, &UiEvent::Text("x".repeat(40)));
        // 滚动在 render 里校准（编辑只请求重绘）。
        let mut rec = Recorder::default();
        w.render(&mut rec);
        // 可视宽度 224（240 - 左右各 8）。滚动必须把 caret 的右边缘也带进来，
        // 而不是只让左边缘刚好贴住右边。
        let caret_right = 8.0 + 40.0 * 8.0 - w.scroll_x() + CARET_W;
        assert!(
            caret_right <= 240.0 - 8.0 + 0.01,
            "caret 右边缘必须完整可见：{caret_right}"
        );
    }

    #[test]
    fn paste_is_its_own_undo_step() {
        let mut w = TextInput::new("i")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        mount_focused(&mut w);
        w.buffer.insert_str("abc");
        assert_eq!(w.buffer.undo_depth(), 1);
        w.clipboard.set("PASTE");
        let mut c = ctx();
        assert!(ctrl_key(&mut w, &mut c, Key::Char('v'), false).needs_redraw());
        assert_eq!(w.text(), "abcPASTE");
        assert_eq!(w.buffer.undo_depth(), 2, "粘贴必须另起一步撤销");
        assert!(ctrl_key(&mut w, &mut c, Key::Char('z'), false).needs_redraw());
        assert_eq!(w.text(), "abc");
    }

    #[test]
    fn paste_with_newline_replaces_reversed_selection_in_one_undo_step() {
        let mut input = TextInput::new("edit.paste.selection")
            .with_text("abcdef")
            .with_clipboard(Box::new(MemoryClipboard::default()));
        mount_focused(&mut input);
        input.clipboard.set("XY\r\nZ");
        input.buffer.set_selection(5, 2);
        let revision = input.revision();
        let mut c = ctx();

        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('v'), false),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "abXY Zf");
        assert_eq!(input.cursor(), 6);
        assert_eq!(input.anchor(), 6);
        assert_eq!(input.revision(), revision + 1);
        assert_eq!(input.buffer().undo_depth(), 1);

        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('z'), false),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "abcdef");
        assert_eq!(input.anchor(), 5);
        assert_eq!(input.cursor(), 2);
        assert_eq!(input.selection(), Some((2, 5)));
        assert_eq!(input.buffer().undo_depth(), 0);
        assert!(input.buffer().can_redo());
    }

    #[test]
    fn home_at_line_start_is_noop_without_redraw() {
        let mut w = TextInput::new("i").with_text("abc");
        mount_focused(&mut w);
        w.buffer.set_cursor(0);
        assert!(!key(&mut w, Key::Home, false).needs_redraw());
        assert_eq!(w.cursor(), 0);
        w.buffer.set_cursor(3);
        assert!(!key(&mut w, Key::End, false).needs_redraw());
        assert_eq!(w.cursor(), 3);
        w.buffer.set_cursor(0);
        assert!(key(&mut w, Key::End, false).needs_redraw());
        assert_eq!(w.cursor(), 3);
    }

    #[test]
    fn bidi_same_byte_affinity_move_requests_redraw() {
        struct MixedBidiMono;

        impl TextMetrics for MixedBidiMono {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                let boundaries = cluster_boundaries(text);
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

        let text = "aאבb";
        let mut input = TextInput::new("bidi.affinity").with_text(text);
        let mut cache = LayoutCache::new();
        input.measure(
            &MixedBidiMono,
            Constraints::loose(Size::new(240.0, 24.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 24.0), &MixedBidiMono, &mut cache);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Focus(true));

        input.buffer.set_cursor(1);
        assert!((input.cursor_x() - 8.0).abs() <= 0.01);
        assert!(
            input.move_caret_to(1, Some((1, 24.0)), false),
            "同字节换侧必须报告为移动"
        );
        assert_eq!(input.cursor(), 1);
        assert!((input.cursor_x() - 24.0).abs() <= 0.01);
        assert!(
            !input.move_caret_to(1, Some((1, 24.0)), false),
            "同字节同侧不应报告移动"
        );

        input.buffer.set_cursor(0);
        let mut same_byte_affinity_seen = false;
        let mut previous_x = input.cursor_x();
        for _ in 0..4 {
            assert!(key(&mut input, Key::Right, false).needs_redraw());
            let x = input.cursor_x();
            if (x - previous_x).abs() > 0.01 && input.cursor() == 1 {
                same_byte_affinity_seen = true;
            }
            previous_x = x;
        }
        assert!(
            same_byte_affinity_seen,
            "导航必须真实经过 byte 1 的另一视觉侧"
        );
    }

    #[test]
    fn drag_outside_widget_still_selects_via_pointer_capture() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();

        // 在 x=16（byte 1）按下 → 请求指针捕获
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("i".to_string())),
            "MouseDown 必须请求指针捕获"
        );
        assert_eq!(w.cursor(), 1);

        // 拖到控件之外（x、y 都越界）：仍然要更新选区
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(1000.0, 500.0),
            },
        );
        assert_eq!(w.selection(), Some((1, 6)), "越界拖拽应扩选到末尾");

        // 在控件外抬起 → 释放捕获
        w.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(1000.0, 500.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "MouseUp 必须释放指针捕获"
        );
        assert!(!w.dragging);
    }

    #[test]
    fn non_left_release_does_not_end_drag_selection() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        w.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(1000.0, 500.0),
            },
        );
        assert_eq!(w.selection(), Some((1, 6)));

        let mut right_ctx = ctx();
        assert_eq!(
            w.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(w.dragging, "非左键抬起不得结束左键拖拽选区");
        assert!(w.capture_owned, "非左键抬起不得放弃指针捕获");
        assert!(right_ctx.pointer_capture.is_none());
        assert_eq!(w.selection(), Some((1, 6)));

        let mut up_ctx = ctx();
        assert_eq!(
            w.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(!w.dragging);
        assert!(!w.capture_owned);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn set_text_during_drag_does_not_leave_pointer_capture_stuck() {
        let mut w = TextInput::new("i").with_text("abcdef");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(w.dragging);
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("i".to_string()))
        );

        w.set_text("new");
        assert!(!w.dragging, "整体替换必须清掉旧拖拽态");
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(1000.0, 500.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "拖拽态被 set_text 清掉后，MouseUp 仍必须释放捕获"
        );
    }

    #[test]
    fn semantics_expose_editor_state() {
        let mut w = TextInput::new("i").with_text("hi");
        mount_focused(&mut w);
        let mut c = ctx();
        w.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let sem = w.semantics();
        assert_eq!(sem.value, "hi");
        assert!(sem.actions.iter().any(|a| a.name == "set_text"));
        assert!(sem.props.iter().any(|(k, v)| k == "cursor" && v == "0"));
        assert!(sem.props.iter().any(|(k, _)| k == "focused"));
        assert_eq!(w.role(), Role::TEXT_INPUT);
        assert_eq!(Axis::Horizontal, Axis::Horizontal);
        let _ = set_text_args("x");
    }

    #[test]
    fn disabled_input_keeps_state_and_omits_actions() {
        let enabled = TextInput::new("i").label("Name").semantics();
        assert!(enabled
            .actions
            .iter()
            .any(|action| action.name == "set_text"));
        assert!(enabled.actions.iter().any(|action| action.name == "focus"));

        let disabled = TextInput::new("i")
            .label("Name")
            .with_text("hi")
            .disabled(true)
            .semantics();
        assert!(disabled.disabled);
        assert_eq!(disabled.value, "hi");
        assert!(disabled.actions.is_empty());
    }

    #[test]
    fn search_field_reports_search_role_while_text_input_stays_text_input() {
        assert_eq!(TextInput::new("input").role(), Role::TEXT_INPUT);
        assert_eq!(SearchField::new("search").role(), Role::SEARCH_INPUT);
    }

    #[test]
    fn accessibility_text_selection_updates_buffer_and_semantics() {
        let mut w = TextInput::new("i.a11y").with_text("e\u{0301}x");
        mount_focused(&mut w);
        let mut c = ctx();

        assert!(w
            .event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 0,
                    focus: 3,
                },
            )
            .needs_redraw());
        assert_eq!(w.buffer.selection(), Some((0, 3)));
        assert_eq!(
            w.semantics().text_selection,
            Some(y901_ui::TextSelectionSemantics {
                anchor: 0,
                focus: 3
            })
        );

        // 越界偏移必须收敛到文本末尾，不能 panic 或切坏 UTF-8。
        assert!(w
            .event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 999,
                    focus: 3,
                },
            )
            .needs_redraw());
        assert_eq!(w.buffer.selection(), Some((3, 4)));

        // 落在字素内部的偏移吸附到字素起点：e + 组合重音是一个字素。
        assert!(w
            .event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 1,
                    focus: 2,
                },
            )
            .needs_redraw());
        assert_eq!(w.buffer.selection(), None);
        assert_eq!(w.buffer.cursor(), 0);
    }

    #[test]
    fn password_input_ignores_accessibility_selection() {
        let mut w = TextInput::new("pw.a11y").password(true).with_text("é");
        mount_focused(&mut w);
        assert_eq!(w.buffer.cursor(), 2);
        let mut c = ctx();
        assert_eq!(
            w.event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 0,
                    focus: 1,
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(w.buffer.cursor(), 2);
        assert!(w.semantics().text_selection.is_none());
    }

    /// **提交即消费预编辑串**：`Compose` 写 `preedit`，`Text` 写 `buffer` 并清 `preedit`。
    ///
    /// 为何要测：真机上曾出现"多出一个字"，就是因为提交后 `preedit`
    /// 没清，界面把它叠在正文上又画了一遍。
    #[test]
    fn text_commit_clears_preedit() {
        let mut input = TextInput::new("t");
        let mut ctx = EventCtx::new(None, Size::new(200.0, 60.0));

        input.event(&mut ctx, &UiEvent::Focus(true));
        input.event(&mut ctx, &UiEvent::Compose("shezhi".into()));
        assert_eq!(input.preedit(), "shezhi", "组字中应显示拼音");

        let revision = input.revision();
        input.event(&mut ctx, &UiEvent::Text("设置".into()));
        assert_eq!(input.text(), "设置", "提交的正文应进 buffer");
        assert!(input.preedit().is_empty(), "提交后必须清空预编辑串");
        assert_eq!(input.revision(), revision + 1);
        assert_eq!(
            input.buffer().undo_depth(),
            1,
            "最终提交串与预编辑串不同时仍必须只形成一个撤销步骤"
        );
        assert_eq!(
            ctrl_key(&mut input, &mut ctx, Key::Char('z'), false),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "");
        assert_eq!(input.buffer().undo_depth(), 0);
        assert!(input.buffer().can_redo());
    }

    #[test]
    fn compose_snapshot_commit_is_one_undo_step_and_keeps_normalized_metadata() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let mut input = TextInput::new("ime.snapshot.commit")
            .with_text("A")
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        mount_focused(&mut input);
        input.buffer.set_cursor(1);
        let revision = input.revision();

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "é\r\nx",
            Some((2, 4)),
            Some(4),
            [
                CompositionAttributeRange {
                    start: 0,
                    end: 4,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 4,
                    end: 5,
                    attribute: CompositionAttribute::Underline,
                },
            ],
            [
                CompositionClauseRange { start: 0, end: 2 },
                CompositionClauseRange { start: 2, end: 5 },
            ],
        ));

        let mut c = ctx();
        assert_eq!(
            input.event(&mut c, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "A");
        assert_eq!(input.preedit(), "é x");
        assert_eq!(input.preedit.cursor(), Some(3));
        assert_eq!(input.preedit.selection(), Some((2, 3)));
        assert_eq!(
            input.preedit.attributes(),
            &[
                CompositionAttributeRange {
                    start: 0,
                    end: 3,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: CompositionAttribute::Underline,
                },
            ]
        );
        assert_eq!(
            input.preedit.clauses(),
            &[
                CompositionClauseRange { start: 0, end: 2 },
                CompositionClauseRange { start: 2, end: 4 },
            ]
        );
        assert_eq!(input.revision(), revision);
        assert_eq!(input.buffer().undo_depth(), 0);
        assert_eq!(calls.get(), 0);

        assert_eq!(
            input.event(&mut c, &UiEvent::Text("é x".into())),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "Aé x");
        assert!(input.preedit().is_empty());
        assert_eq!(input.revision(), revision + 1);
        assert_eq!(input.buffer().undo_depth(), 1);
        assert_eq!(calls.get(), 1);

        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('z'), false),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "A");
        assert_eq!(input.buffer().undo_depth(), 0);
        assert!(input.buffer().can_redo());
    }

    #[test]
    fn text_edit_replaces_reversed_selection_and_undo_restores_direction() {
        let mut input = TextInput::new("edit.selection").with_text("hello");
        mount_focused(&mut input);
        input.buffer.set_selection(4, 1);
        let revision = input.revision();
        let mut c = ctx();

        assert_eq!(
            input.event(&mut c, &UiEvent::Text("i".into())),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "hio");
        assert_eq!(input.cursor(), 2);
        assert_eq!(input.anchor(), 2);
        assert_eq!(input.selection(), None);
        assert_eq!(input.revision(), revision + 1);
        assert_eq!(input.buffer().undo_depth(), 1);

        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('z'), false),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "hello");
        assert_eq!(input.anchor(), 4);
        assert_eq!(input.cursor(), 1);
        assert_eq!(input.selection(), Some((1, 4)));
        assert_eq!(input.buffer().undo_depth(), 0);
        assert!(input.buffer().can_redo());
    }

    #[test]
    fn linear_edit_noops_do_not_advance_revision_or_history() {
        let mut input = TextInput::new("edit.noop")
            .with_text("abc")
            .with_clipboard(Box::new(MemoryClipboard::default()));
        mount_focused(&mut input);
        input.buffer.set_cursor(0);
        let revision = input.revision();
        let mut c = ctx();

        assert_eq!(key(&mut input, Key::Backspace, false), EventResult::Handled);
        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('z'), false),
            EventResult::Handled
        );
        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('z'), true),
            EventResult::Handled
        );
        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Char('v'), false),
            EventResult::Handled
        );

        input.buffer.set_cursor(input.buffer.len_bytes());
        assert_eq!(key(&mut input, Key::Delete, false), EventResult::Handled);
        assert_eq!(
            input.event(&mut c, &UiEvent::Text(String::new())),
            EventResult::Ignored
        );
        assert_eq!(
            input.event(
                &mut c,
                &UiEvent::Action {
                    name: "insert_text".into(),
                    args: Json::obj().set("text", ""),
                }
            ),
            EventResult::Handled
        );

        assert_eq!(input.text(), "abc");
        assert_eq!(input.revision(), revision);
        assert_eq!(input.buffer().undo_depth(), 0);
        assert!(!input.buffer().can_redo());
    }

    #[test]
    fn compose_snapshot_retains_normalized_cursor_selection_and_candidate_anchor() {
        let mut input = TextInput::new("ime.snapshot");
        mount_focused(&mut input);

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "é\r\nx",
            Some((2, 4)),
            Some(4),
            [
                CompositionAttributeRange {
                    start: 0,
                    end: 4,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 4,
                    end: 5,
                    attribute: CompositionAttribute::Underline,
                },
            ],
            [
                CompositionClauseRange { start: 0, end: 2 },
                CompositionClauseRange { start: 2, end: 5 },
            ],
        ));
        let mut c = ctx();
        let result = input.event(&mut c, &UiEvent::ComposeSnapshot(preedit));

        assert_eq!(result, EventResult::Redraw);
        assert_eq!(input.text(), "", "结构化预编辑不得写入正文");
        assert_eq!(input.preedit(), "é x", "单行控件必须把 CRLF 归一成一个空格");
        assert_eq!(
            input.preedit.cursor(),
            Some(3),
            "光标跨过 CRLF 后必须映射到归一化串的字节偏移"
        );
        assert_eq!(
            input.preedit.selection(),
            Some((2, 3)),
            "选区端点必须映射到归一化后的空格前后"
        );
        assert_eq!(
            input.preedit.attributes(),
            &[
                CompositionAttributeRange {
                    start: 0,
                    end: 3,
                    attribute: CompositionAttribute::Input,
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 4,
                    attribute: CompositionAttribute::Underline,
                },
            ],
            "属性区间必须随单行分隔符归一化重映射"
        );
        assert_eq!(
            input.preedit.clauses(),
            &[
                CompositionClauseRange { start: 0, end: 2 },
                CompositionClauseRange { start: 2, end: 4 },
            ],
            "子句区间必须随单行分隔符归一化重映射"
        );
        let candidate = c.ime_candidate.expect("预编辑必须产生候选窗锚点");
        assert!(
            (candidate.x - 24.0).abs() < 0.01,
            "候选窗必须跟随 preedit 光标（8px padding + 16px 视觉偏移），实际 {}",
            candidate.x
        );
        assert!((candidate.y - 20.0).abs() < 0.01);

        let mut rec = Recorder::default();
        input.render(&mut rec);
        assert!(
            rec.fills
                .iter()
                .any(|rect| (rect.x - 24.0).abs() < 0.01 && (rect.w - 1.5).abs() < 0.01),
            "绘制光标线时必须使用预编辑光标位置：{:?}",
            rec.fills
        );
    }

    #[test]
    fn compose_snapshot_replaces_previous_metadata_and_empty_snapshot_clears_preedit() {
        let mut input = TextInput::new("ime.snapshot.replace");
        mount_focused(&mut input);

        let mut with_metadata = Composition::empty();
        with_metadata.set("ni", Some((0, 1)), Some(1));
        let mut c = ctx();
        input.event(&mut c, &UiEvent::ComposeSnapshot(with_metadata));
        assert_eq!(input.preedit.cursor(), Some(1));
        assert_eq!(input.preedit.selection(), Some((0, 1)));

        let mut metadata_free = Composition::empty();
        metadata_free.set("hao", None, None);
        let mut c = ctx();
        assert_eq!(
            input.event(&mut c, &UiEvent::ComposeSnapshot(metadata_free)),
            EventResult::Redraw
        );
        assert_eq!(input.preedit(), "hao");
        assert_eq!(
            input.preedit.cursor(),
            None,
            "完整快照缺少光标时必须清掉旧光标，而不是沿用上一帧"
        );
        assert_eq!(input.preedit.selection(), None);

        let mut c = ctx();
        assert_eq!(
            input.event(&mut c, &UiEvent::ComposeSnapshot(Composition::empty())),
            EventResult::Redraw
        );
        assert!(input.preedit().is_empty());
        assert!(c.ime_candidate.is_none(), "空快照不得继续请求候选窗位置");
        assert_eq!(
            input.event(&mut ctx(), &UiEvent::ComposeSnapshot(Composition::empty())),
            EventResult::Ignored,
            "重复空快照必须是无副作用 no-op"
        );
    }

    #[test]
    fn composing_preedit_blocks_ctrl_word_deletion() {
        let mut input = TextInput::new("ime.word").with_text("alpha beta");
        mount_focused(&mut input);
        input.buffer.set_cursor(6);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("ni".into()));
        let revision = input.revision();
        let undo_depth = input.buffer.undo_depth();

        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Backspace, false),
            EventResult::Handled
        );
        assert_eq!(
            ctrl_key(&mut input, &mut c, Key::Delete, false),
            EventResult::Handled
        );

        assert_eq!(input.text(), "alpha beta", "组字中不得删除已提交正文");
        assert_eq!(input.cursor(), 6);
        assert_eq!(input.preedit(), "ni", "按键不得吞掉正在组合的预编辑串");
        assert_eq!(input.revision(), revision);
        assert_eq!(input.buffer.undo_depth(), undo_depth);
    }

    #[test]
    fn text_commit_clears_tree_pending_ime_candidate() {
        let mut tree = UiTree::new(Box::new(TextInput::new("ime.tree")));
        tree.layout(Size::new(240.0, 24.0), &Mono);
        tree.set_focus(Some("ime.tree".to_string()))
            .expect("文本框应可聚焦");

        tree.dispatch(&UiEvent::Compose("ni".into()));
        assert!(
            tree.take_pending_ime().is_some(),
            "组字事件必须产生候选窗请求"
        );

        tree.dispatch(&UiEvent::Compose("ni".into()));
        tree.dispatch(&UiEvent::Text("你".into()));
        assert_eq!(
            tree.take_pending_ime(),
            None,
            "提交后不得把提交前的候选窗坐标留给下一帧"
        );
    }

    #[test]
    fn empty_compose_snapshot_clears_tree_pending_ime_candidate() {
        let mut tree = UiTree::new(Box::new(TextInput::new("ime.tree.snapshot")));
        tree.layout(Size::new(240.0, 24.0), &Mono);
        tree.set_focus(Some("ime.tree.snapshot".to_string()))
            .expect("文本框应可聚焦");

        let mut preedit = Composition::empty();
        preedit.set("中a", Some((0, 3)), Some(3));
        tree.dispatch(&UiEvent::ComposeSnapshot(preedit));
        assert!(
            tree.take_pending_ime().is_some(),
            "结构化组字必须产生候选窗请求"
        );

        tree.dispatch(&UiEvent::ComposeSnapshot(Composition::empty()));
        assert_eq!(
            tree.take_pending_ime(),
            None,
            "空预编辑快照必须清掉树里悬挂的候选窗请求"
        );
    }

    #[test]
    fn empty_text_commit_only_clears_preedit() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let mut input = TextInput::new("t")
            .with_text("已有")
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        mount_focused(&mut input);

        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("ni".into()));
        assert_eq!(input.preedit(), "ni");
        let before = input.revision();

        let result = input.event(&mut c, &UiEvent::Text(String::new()));
        assert_eq!(result, EventResult::Redraw, "清掉可见预编辑需要重绘");
        assert_eq!(input.text(), "已有", "空提交不得改动正文");
        assert_eq!(input.revision(), before, "空提交不得让 revision 增长");
        assert_eq!(calls.get(), 0, "空提交不得触发 on_change");
        assert!(input.preedit().is_empty(), "空提交必须清掉预编辑串");

        let result = input.event(&mut c, &UiEvent::Text(String::new()));
        assert_eq!(
            result,
            EventResult::Ignored,
            "无预编辑的空提交必须是无副作用 no-op"
        );
        assert_eq!(input.text(), "已有");
        assert_eq!(input.revision(), before);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn focus_loss_clears_preedit_even_when_disabled() {
        let mut input = TextInput::new("t").with_text("abc");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("nihao".into()));
        assert_eq!(input.preedit(), "nihao");
        input.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));

        let mut c = ctx();
        let result = input.event(&mut c, &UiEvent::Focus(false));
        assert_eq!(result, EventResult::Redraw);
        assert!(!input.is_focused());
        assert!(input.preedit().is_empty(), "失焦不得保留 IME 组合串");
        assert!(
            input.last_click.is_none(),
            "失焦后不得保留上一次点击的双击判定"
        );

        let mut disabled = TextInput::new("d").with_text("abc").disabled(true);
        disabled.focused = true;
        disabled.preedit.set("遗留", None, None);
        disabled.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));
        let mut c = ctx();
        let result = disabled.event(&mut c, &UiEvent::Focus(false));
        assert_eq!(result, EventResult::Redraw);
        assert!(!disabled.is_focused());
        assert!(
            disabled.preedit().is_empty(),
            "禁用状态收到迟到的失焦也必须清理组合串"
        );
        assert!(
            disabled.last_click.is_none(),
            "禁用状态收到迟到的失焦也必须清理双击判定"
        );
    }

    #[test]
    fn focus_loss_releases_pointer_capture_and_clears_drag_state() {
        let mut input = TextInput::new("t").with_text("abcdef");
        mount_focused(&mut input);
        let mut down = ctx();
        input.event(
            &mut down,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(input.capture_owned);
        assert!(input.dragging);
        input.disabled = true;

        let mut blur = ctx();
        assert_eq!(
            input.event(&mut blur, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert_eq!(blur.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(!input.capture_owned);
        assert!(!input.dragging);
    }

    #[test]
    fn rpc_insert_text_clears_preedit() {
        let mut input = TextInput::new("t").with_text("a");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("zhong".into()));
        assert_eq!(input.preedit(), "zhong");

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", "中"),
            },
        );
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(input.text(), "a中");
        assert!(
            input.preedit().is_empty(),
            "RPC insert_text 是提交，旧组合串必须被消费"
        );
    }

    #[test]
    fn rpc_insert_text_noop_still_redraws_when_clearing_preedit() {
        let mut input = TextInput::new("t").with_text("a");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("zhong".into()));
        assert_eq!(input.preedit(), "zhong");

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", ""),
            },
        );
        assert_eq!(
            result,
            EventResult::Redraw,
            "清掉可见预编辑就必须请求重绘，即使正文没有变化"
        );
        assert_eq!(input.text(), "a", "空插入不得改动正文");
        assert!(input.preedit().is_empty());
        assert!(c.ime_candidate.is_none());

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", ""),
            },
        );
        assert_eq!(
            result,
            EventResult::Handled,
            "既无正文变化也无预编辑清理时保持 no-op"
        );
    }

    #[test]
    fn composing_preedit_blocks_navigation_selection_edits_and_mouse() {
        let mut input = TextInput::new("ime.gate").with_text("alpha beta");
        mount_focused(&mut input);
        input.buffer.set_selection(0, 5);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("ni".into()));
        let before = (
            input.text().to_string(),
            input.anchor(),
            input.cursor(),
            input.buffer.undo_depth(),
            input.revision(),
        );

        for code in [
            Key::Left,
            Key::Right,
            Key::Home,
            Key::End,
            Key::Backspace,
            Key::Delete,
            Key::Enter,
        ] {
            assert_eq!(
                key(&mut input, code, false),
                EventResult::Handled,
                "组字中 {code:?} 必须被吞掉"
            );
        }
        for code in [
            Key::Char('a'),
            Key::Char('c'),
            Key::Char('x'),
            Key::Char('v'),
            Key::Char('z'),
            Key::Char('y'),
        ] {
            let mut c = ctx();
            assert_eq!(
                ctrl_key(&mut input, &mut c, code, false),
                EventResult::Handled,
                "组字中 Ctrl+{code:?} 不得改动正文或选区"
            );
        }

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(200.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(result, EventResult::Handled);
        assert!(c.pointer_capture.is_none(), "组字中点击不得抢指针捕获");
        assert_eq!(input.preedit(), "ni");
        assert_eq!(
            (
                input.text().to_string(),
                input.anchor(),
                input.cursor(),
                input.buffer.undo_depth(),
                input.revision()
            ),
            before,
            "组字中所有导航/编辑/点击都必须保持正文、选区与撤销栈不变"
        );

        let result = key(&mut input, Key::Escape, false);
        assert_eq!(result, EventResult::Redraw);
        assert!(input.preedit().is_empty());
        assert_eq!(
            (input.text().to_string(), input.anchor(), input.cursor()),
            (before.0, before.1, before.2)
        );
    }

    #[test]
    fn metrics_scale_and_font_generation_changes_invalidate_input_layout() {
        struct ScaledMetrics(f32, FontGeneration);
        impl TextMetrics for ScaledMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0 * self.0, 16.0 * self.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
            fn font_generation(&self) -> FontGeneration {
                self.1
            }
        }

        let mut input = TextInput::new("scale.cache").with_text("abc");
        let mut cache = LayoutCache::new();
        let first = ScaledMetrics(1.0, FontGeneration::legacy(1));
        input.measure(
            &first,
            Constraints::loose(Size::new(480.0, 48.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 480.0, 48.0), &first, &mut cache);
        assert_eq!(input.cell_w, 8.0);
        assert_eq!(input.layout_width, 24.0);

        let second = ScaledMetrics(2.0, FontGeneration::legacy(1));
        input.measure(
            &second,
            Constraints::loose(Size::new(480.0, 48.0)),
            &mut cache,
        );
        assert_eq!(input.cell_w, 16.0, "DPI 变化必须重建字符缓存");
        assert_eq!(input.layout_width, 48.0, "DPI 变化必须重建 caret 表");

        let third = ScaledMetrics(2.0, FontGeneration::legacy(2));
        input.measure(
            &third,
            Constraints::loose(Size::new(480.0, 48.0)),
            &mut cache,
        );
        assert_eq!(
            input.layout_generation,
            Some(FontGeneration::legacy(2)),
            "字体 generation 变化必须触发重排"
        );
    }

    #[test]
    fn set_text_selection_applies_one_browser_snapshot() {
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen_for = Rc::clone(&seen);
        let mut input = TextInput::new("browser-snapshot")
            .with_text("old")
            .on_change(move |text| seen_for.borrow_mut().push(text.to_string()));
        mount_focused(&mut input);
        input.preedit.set("ni", None, None);

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "ab你cd")
                    .set("anchor", 7usize)
                    .set("cursor", 2usize),
            },
        );
        assert!(result.needs_redraw());
        assert_eq!(input.text(), "ab你cd");
        assert_eq!(input.selection(), Some((2, 7)));
        assert_eq!(input.cursor(), 2);
        assert!(input.preedit().is_empty());
        assert_eq!(&*seen.borrow(), &["ab你cd".to_string()]);

        let depth = input.buffer().undo_depth();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "ab你cd")
                    .set("anchor", 0usize)
                    .set("cursor", 7usize),
            },
        );
        assert!(result.needs_redraw(), "只移动选区也要重画光标");
        assert_eq!(input.selection(), Some((0, 7)));
        assert_eq!(input.buffer().undo_depth(), depth, "选区移动不记撤销");
        assert_eq!(seen.borrow().len(), 1, "纯选区变化不得重复回调 on_change");

        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "ab你cd")
                    .set("anchor", 0usize)
                    .set("cursor", 7usize),
            },
        );
        assert!(!result.needs_redraw(), "同文本同选区必须是无副作用 no-op");
        assert_eq!(input.selection(), Some((0, 7)));
        assert_eq!(seen.borrow().len(), 1);
    }

    #[test]
    fn double_click_window_follows_tree_and_explicit_override_wins() {
        let mut input = TextInput::new("input");
        assert_eq!(input.get_double_click_window(), DEFAULT_DOUBLE_CLICK_WINDOW);

        let mut c = ctx();
        c.double_click_window = Duration::ZERO;
        input.event(&mut c, &UiEvent::Tick);
        assert!(
            input.get_double_click_window().is_zero(),
            "未显式覆盖时应跟随树级平台值"
        );

        let mut explicit = TextInput::new("explicit").double_click_window(Duration::from_secs(10));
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
    fn mouse_up_without_own_capture_does_not_release_another_owner() {
        let mut input = TextInput::new("i").with_text("abc");
        mount(&mut input);

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        assert_eq!(result, EventResult::Ignored);
        assert!(
            c.pointer_capture.is_none(),
            "没有自己的捕获时，MouseUp 不得请求 Release（会误清祖先/其他控件）"
        );
    }

    #[test]
    fn rpc_set_text_without_own_capture_does_not_release_another_owner() {
        let mut input = TextInput::new("i").with_text("abc");
        mount_focused(&mut input);

        let mut c = ctx();
        let result = input.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text".into(),
                args: Json::obj().set("text", "external"),
            },
        );

        assert_eq!(result, EventResult::Redraw);
        assert_eq!(input.text(), "external");
        assert!(
            c.pointer_capture.is_none(),
            "RPC set_text 没有本控件捕获时不得误清其他捕获者"
        );
    }

    #[test]
    fn bubbled_mouse_down_does_not_take_focus_or_capture() {
        let mut input = TextInput::new("i").with_text("abc");
        mount(&mut input);
        input.buffer.set_cursor(0);

        let mut c = ctx();
        c.phase = EventPhase::Bubble;
        let result = input.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 12.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );

        assert_eq!(result, EventResult::Ignored);
        assert!(c.focus_request.is_none());
        assert!(c.pointer_capture.is_none());
        assert_eq!(input.cursor(), 0, "冒泡阶段的祖先不得改子控件的落点");
    }

    #[test]
    fn change_callback_and_command_follow_real_edits_only() {
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = seen.clone();
        let mut input = TextInput::new("input")
            .with_text("a")
            .on_change(move |text| sink.borrow_mut().push(text.to_string()))
            .change_command(Command::app("text:changed", Json::Null));
        mount_focused(&mut input);

        let mut c = ctx();
        input.event(&mut c, &UiEvent::Text("b".into()));
        assert_eq!(input.text(), "ab");
        assert_eq!(*seen.borrow(), vec!["ab".to_string()]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("文本变化必须发出应用命令");
        };
        assert_eq!(name, "text:changed");
        assert_eq!(args.get("text").and_then(Json::as_str), Some("ab"));
        assert_eq!(args.get("cursor").and_then(Json::as_f64), Some(2.0));

        // 光标移动与选区变化不是文本变化。
        let before = seen.borrow().len();
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(c.commands.is_empty());
        assert_eq!(seen.borrow().len(), before);

        // 退格是真编辑，必须再次通知。
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Backspace,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(input.text(), "b");
        assert_eq!(seen.borrow().last().map(String::as_str), Some("b"));
        assert_eq!(c.commands.len(), 1);

        // RPC / 无障碍写入同样属于外部可见的文本变化。
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", "!"),
            },
        );
        // 退格后光标停在开头，insert_text 应插在当前位置。
        assert_eq!(input.text(), "!b");
        assert_eq!(seen.borrow().last().map(String::as_str), Some("!b"));
        assert_eq!(c.commands.len(), 1);
    }

    #[test]
    fn programmatic_set_text_does_not_echo_change() {
        let calls = Rc::new(RefCell::new(0usize));
        let counter = calls.clone();
        let mut input = TextInput::new("input")
            .with_text("a")
            .on_change(move |_| *counter.borrow_mut() += 1);
        mount_focused(&mut input);
        input.set_text("external");

        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(*calls.borrow(), 0, "应用回写文本不应产生伪变更事件");
    }

    #[test]
    fn programmatic_set_text_clears_preedit_selection_and_transient_state() {
        let mut input = TextInput::new("input").with_text("旧文本");
        mount_focused(&mut input);
        let mut c = ctx();
        input.event(&mut c, &UiEvent::Compose("nihao".into()));
        assert_eq!(input.preedit(), "nihao");
        input.buffer.select_all();
        assert!(input.selection().is_some());
        input.scroll_x = 24.0;
        input.dragging = true;
        input.last_click = Some((Instant::now(), Pos::new(2.0, 2.0)));

        input.set_text("外部");
        assert_eq!(input.text(), "外部");
        assert!(input.preedit().is_empty(), "程序化整体替换必须清掉旧组合串");
        assert_eq!(input.selection(), None, "旧选区不能跨整体替换保留");
        assert_eq!(input.cursor(), "外部".len());
        assert_eq!(input.scroll_x(), 0.0, "新文本应从左侧开始显示");
        assert!(!input.dragging, "旧拖拽态不能跨文本替换继承");
        assert!(input.last_click.is_none(), "旧双击判定不能作用到新文本");

        let mut c = ctx();
        input.event(&mut c, &UiEvent::Text("X".into()));
        assert_eq!(input.text(), "外部X", "下一次输入必须接在替换后的文本上");
    }

    #[test]
    fn enter_submits_without_inserting_a_newline() {
        let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = submitted.clone();
        let mut input = TextInput::new("input")
            .with_text("query")
            .on_submit(move |text| sink.borrow_mut().push(text.to_string()))
            .submit_command(Command::app("search:submit", Json::Null));
        mount_focused(&mut input);

        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(input.text(), "query", "单行输入不能插入换行");
        assert_eq!(*submitted.borrow(), vec!["query".to_string()]);
        let Some(Command::App { name, args }) = c.commands.last() else {
            panic!("Enter 必须发出提交命令");
        };
        assert_eq!(name, "search:submit");
        assert_eq!(args.get("text").and_then(Json::as_str), Some("query"));

        // 自动重复的 Enter 不能连续提交。
        let mut c = ctx();
        input.event(
            &mut c,
            &UiEvent::KeyRepeat {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(submitted.borrow().len(), 1);
        assert!(c.commands.is_empty());
    }

    #[test]
    fn search_field_keeps_text_editing_submit_clear_and_ime_contract() {
        let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = submitted.clone();
        let mut search = SearchField::new("search")
            .label("查找")
            .with_text("old")
            .on_submit(move |text| sink.borrow_mut().push(text.to_string()));
        mount_focused(&mut search);

        let mut c = ctx();
        assert_eq!(
            search.event(&mut c, &UiEvent::Text("新".into())),
            EventResult::Redraw
        );
        assert_eq!(search.text(), "old新");
        assert_eq!(search.role(), Role::SEARCH_INPUT);
        assert_eq!(search.semantics().label, "查找");

        let mut c = ctx();
        assert_eq!(
            search.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Enter,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Handled
        );
        assert_eq!(search.text(), "old新", "搜索框回车不得插入换行");
        assert_eq!(*submitted.borrow(), vec!["old新".to_string()]);

        let mut c = ctx();
        assert_eq!(
            search.event(&mut c, &UiEvent::Compose("cha".into())),
            EventResult::Redraw
        );
        assert_eq!(search.preedit(), "cha");
        assert_eq!(
            search.event(&mut c, &UiEvent::Text("查".into())),
            EventResult::Redraw
        );
        assert_eq!(search.text(), "old新查");
        assert!(search.preedit().is_empty(), "IME 提交后必须清空预编辑串");

        search.clear();
        assert_eq!(search.text(), "");
        assert_eq!(search.cursor(), 0);
        assert_eq!(search.selection(), None);
        assert_eq!(search.role(), Role::SEARCH_INPUT);
    }

    #[test]
    fn state_roundtrip_restores_selection_scroll_and_undo_history() {
        let mut source = TextInput::new("input").with_text("before");
        source.buffer.insert_str(" after");
        source.buffer.set_selection(2, 7);
        source.scroll_x = 37.5;
        source.focused = true;

        let state = source.save_state().expect("input state");
        let mut restored = TextInput::new("input").with_text("before after");
        restored.layout_dirty = false;
        restored.layout_approx_dirty = false;
        restored.restore_state(state);

        assert_eq!(restored.text(), "before after");
        assert_eq!(restored.selection(), Some((2, 7)));
        assert_eq!(restored.cursor(), 7);
        assert_eq!(restored.anchor(), 2);
        assert_eq!(restored.scroll_x(), 37.5);
        assert!(
            restored.layout_dirty && restored.layout_approx_dirty,
            "恢复文本后必须让真实排版与事件近似表都失效"
        );
        assert!(
            restored.layout.is_empty()
                && restored.layout_runs.is_empty()
                && restored.visual_stops.is_empty(),
            "恢复后不得复用旧文本的排版与 visual stops 缓存"
        );
        assert!(!restored.is_focused(), "焦点由 UiTree 恢复，不属于控件状态");

        restored.focused = true;
        let mut c = ctx();
        restored.event(
            &mut c,
            &UiEvent::Key {
                key: Key::Char('z'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(
            restored.text(),
            "before",
            "恢复撤销栈后 Ctrl+Z 应回到上一步"
        );

        restored.restore_state(Box::new(7u32));
        assert_eq!(restored.text(), "before", "类型不匹配时必须安全忽略");
    }

    #[test]
    fn state_roundtrip_continues_active_drag_and_preserves_capture() {
        let mut source = TextInput::new("input").with_text("abcdef");
        mount_focused(&mut source);
        let mut down_ctx = ctx();
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(16.0, 12.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(source.dragging);
        assert!(source.capture_owned);
        let state = source.save_state().expect("input state");

        let mut restored = TextInput::new("input").with_text("abcdef");
        restored.restore_state(state);
        assert!(restored.dragging, "活动拖拽必须随快照迁移");
        assert!(restored.capture_owned, "捕获归属必须随快照迁移");
        mount_focused(&mut restored);

        let mut move_ctx = ctx();
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(1000.0, 500.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            restored.selection(),
            Some((1, 6)),
            "恢复后的输入框必须继续扩展同一拖拽选区"
        );

        let mut up_ctx = ctx();
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
        assert!(!restored.dragging);
        assert!(!restored.capture_owned);

        let state = source.save_state().expect("input state");
        let mut replaced = TextInput::new("input").with_text("external");
        replaced.restore_state(state);
        assert!(
            !replaced.dragging && !replaced.capture_owned,
            "外部文本替换拒绝旧快照时也不得继承旧拖拽或捕获归属"
        );
    }

    #[test]
    fn state_restore_recomputes_ime_anchor_from_the_restored_preedit() {
        let mut source = TextInput::new("ime-state").with_text("abc");
        source.preedit.set("中a", Some((0, 3)), Some(3));
        mount_focused(&mut source);
        let old_anchor = source.ime_anchor().expect("focused source anchor");

        let state = source.save_state().expect("input state");
        let mut restored = TextInput::new("ime-state").with_text("abc");
        restored.restore_state(state);
        mount_focused(&mut restored);

        assert_eq!(restored.preedit(), "中a");
        assert_eq!(restored.preedit.cursor(), Some(3));
        assert_eq!(restored.preedit.selection(), Some((0, 3)));
        let new_anchor = restored.ime_anchor().expect("restored anchor");
        assert!(new_anchor.x.is_finite() && new_anchor.y.is_finite());
        assert_eq!(
            new_anchor, old_anchor,
            "相同文本/preedit/几何下，恢复后的候选锚点必须重新算出同一位置"
        );
    }

    #[test]
    fn state_restore_keeps_externally_reset_or_replaced_text() {
        let mut source = TextInput::new("input").with_text("old");
        source.buffer.insert_str("-edit");
        source.buffer.set_selection(1, 4);
        source.scroll_x = 19.0;

        let state = source.save_state().expect("input state");
        let mut reset = TextInput::new("input").with_text("");
        reset.restore_state(state);
        assert_eq!(reset.text(), "", "外部重置为空时必须保留空值");
        assert_eq!(reset.selection(), None, "外部重置后不得恢复旧选区");
        assert_eq!(reset.scroll_x(), 0.0, "外部重置后不得恢复旧滚动");
        assert!(
            !reset.buffer.can_undo(),
            "外部重置后不得把旧撤销历史带进新值"
        );

        let state = source.save_state().expect("input state");
        let mut replaced = TextInput::new("input").with_text("external");
        replaced.restore_state(state);
        assert_eq!(replaced.text(), "external", "外部写入新值时旧快照不得覆盖");
        assert_eq!(replaced.selection(), None, "新值不得继承旧选区");
        assert_eq!(replaced.scroll_x(), 0.0, "新值不得继承旧滚动");
        assert!(!replaced.buffer.can_undo(), "新值不得继承旧撤销历史");
    }

    #[test]
    fn state_restore_rejects_password_mode_mismatch_in_both_directions() {
        let mut secret = TextInput::new("secret").password(true).with_text("s3cret");
        secret.buffer.insert_str("!");
        secret.buffer.set_selection(0, 3);
        secret.scroll_x = 21.0;

        let state = secret.save_state().expect("password input state");
        let mut plain = TextInput::new("secret").with_text("s3cret!");
        plain.restore_state(state);
        assert_eq!(plain.text(), "s3cret!");
        assert_eq!(plain.selection(), None, "密码模式不一致时不得恢复选区");
        assert_eq!(plain.scroll_x(), 0.0, "密码模式不一致时不得恢复滚动");
        assert!(!plain.buffer.can_undo(), "密码模式不一致时不得恢复撤销历史");

        let mut public = TextInput::new("secret").with_text("plain");
        public.buffer.insert_str("-edit");
        public.buffer.set_selection(1, 4);
        public.scroll_x = 7.0;

        let state = public.save_state().expect("plain input state");
        let mut masked = TextInput::new("secret")
            .password(true)
            .with_text("plain-edit");
        masked.restore_state(state);
        assert_eq!(masked.text(), "plain-edit");
        assert_eq!(masked.selection(), None, "密码模式不一致时不得恢复选区");
        assert_eq!(masked.scroll_x(), 0.0, "密码模式不一致时不得恢复滚动");
        assert!(
            !masked.buffer.can_undo(),
            "密码模式不一致时不得恢复撤销历史"
        );
    }

    #[test]
    fn non_password_render_uses_precomputed_shaped_runs() {
        #[derive(Default)]
        struct RunRecorder {
            lines: Vec<(String, Vec<TextRun>, TextDirection)>,
            directional_calls: usize,
        }

        impl TextMetrics for RunRecorder {
            fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
                Mono.measure_text(text, style)
            }

            fn line_height(&self, style: &TextStyle) -> f32 {
                Mono.line_height(style)
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        impl RenderCtx for RunRecorder {
            fn size(&self) -> Size {
                Size::new(240.0, 24.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
                0.0
            }

            fn draw_text_directional(
                &mut self,
                _origin: Pos,
                _text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> f32 {
                self.directional_calls += 1;
                0.0
            }

            fn draw_text_line(
                &mut self,
                _origin: Pos,
                text: &str,
                _style: &TextStyle,
                runs: &[TextRun],
                direction: TextDirection,
            ) -> f32 {
                self.lines
                    .push((text.to_string(), runs.to_vec(), direction));
                0.0
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let mut input = TextInput::new("runs").with_text("aאבb");
        mount(&mut input);
        let mut recorder = RunRecorder::default();
        input.render(&mut recorder);

        assert_eq!(recorder.directional_calls, 0);
        assert_eq!(recorder.lines.len(), 1);
        let (text, runs, _) = &recorder.lines[0];
        assert_eq!(text, "aאבb");
        assert!(runs.iter().any(|run| run.direction == TextDirection::Rtl));
        assert!(runs.iter().any(|run| run.direction == TextDirection::Ltr));
    }

    #[test]
    fn focus_ring_visibility_follows_focus_source_and_keeps_caret() {
        let tokens = ThemeTokens::DEFAULT;
        let mut input = TextInput::new("focus.ring");
        mount(&mut input);

        let mut c = ctx();
        c.focus_visible = false;
        assert_eq!(
            input.event(&mut c, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(input.is_focused());
        let mut rec = TokenRecorder::new(Theme::DARK, 1.0);
        input.render(&mut rec);
        assert!(
            rec.strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针聚焦不得画焦点环"
        );
        assert!(input.caret_visible, "指针聚焦仍应保留文本插入符");

        let mut c = ctx();
        c.focus_visible = true;
        assert_eq!(
            input.event(&mut c, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一输入框再次聚焦、仅可见性变化也必须重绘"
        );
        let mut rec = TokenRecorder::new(Theme::DARK, 1.0);
        input.render(&mut rec);
        let ring = rec
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘/程序化聚焦必须画焦点环");
        assert_eq!(ring.radius, tokens.radius.md - tokens.focus_ring.offset);
        assert!(
            rec.fills
                .iter()
                .any(|fill| (fill.rect.w - CARET_W).abs() < 0.01),
            "焦点环不得吞掉文本插入符"
        );

        let mut c = ctx();
        assert_eq!(
            input.event(&mut c, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!input.is_focused());
        let mut rec = TokenRecorder::new(Theme::DARK, 1.0);
        input.render(&mut rec);
        assert!(
            rec.strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "失焦后焦点环必须消失"
        );
    }

    #[test]
    fn widget_style_radius_and_border_apply_without_background_override() {
        let mut input = TextInput::new("style.radius").widget_style(
            crate::style::WidgetStyle::default()
                .radius(11.0)
                .border(Color::WHITE, 2.5),
        );
        mount(&mut input);
        let mut event_ctx = ctx();
        event_ctx.focus_visible = true;
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );

        let theme = Theme::DARK;
        let mut rec = TokenRecorder::new(theme, 1.0);
        input.render(&mut rec);
        let themed = theme.style(Role::TEXT_INPUT, State::Focused).bg;
        assert!(rec.fills.iter().any(|fill| {
            fill.rect == input.rect && fill.color == themed && fill.radius == 11.0
        }));
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == input.rect
                && stroke.color == Color::WHITE
                && stroke.width == 2.5
                && stroke.radius == 11.0
        }));
        let ring = theme.tokens().focus_ring;
        let ring_rect = Rect::new(
            input.rect.x + ring.offset,
            input.rect.y + ring.offset,
            input.rect.w - ring.offset * 2.0,
            input.rect.h - ring.offset * 2.0,
        );
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == ring_rect
                && stroke.color == ring.color
                && stroke.width == ring.width
                && (stroke.radius - (11.0 - ring.offset)).abs() < 0.001
        }));
    }

    #[test]
    fn widget_style_gradient_and_custom_focus_border_render_directly() {
        let from = Color::rgba(0.2, 0.4, 0.8, 1.0);
        let to = Color::rgba(0.8, 0.3, 0.5, 1.0);
        let focus = Color::rgba(1.0, 0.9, 0.2, 1.0);
        let mut input = TextInput::new("style.gradient").widget_style(
            crate::style::WidgetStyle::default()
                .gradient(from, to, (0.0, 1.0))
                .radius(4.0)
                .focus_border(focus, 3.0),
        );
        mount(&mut input);
        let mut event_ctx = ctx();
        event_ctx.focus_visible = true;
        input.event(&mut event_ctx, &UiEvent::Focus(true));

        let theme = Theme::DARK;
        let mut rec = TokenRecorder::new(theme, 1.0);
        input.render(&mut rec);
        assert_eq!(
            rec.gradients,
            vec![(input.rect, from, to, (0.0, 1.0), 4.0, 1.0)]
        );
        assert!(rec.strokes.iter().any(|stroke| {
            stroke.rect == input.rect
                && stroke.color == focus
                && stroke.width == 3.0
                && stroke.radius == 4.0
        }));
        let ring = theme.tokens().focus_ring;
        assert!(rec.strokes.iter().all(|stroke| stroke.color != ring.color));
    }

    #[test]
    fn custom_tokens_drive_input_measure_click_ime_and_render_geometry() {
        let (tokens, theme) = custom_tokens();
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut input = TextInput::new("tokens.input").with_text("ab");
        let mut cache = LayoutCache::new();
        let measured = input.measure(
            &metrics,
            Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)),
            &mut cache,
        );
        assert_eq!(
            measured,
            Size::new(
                16.0 + tokens.control.padding_x * 2.0,
                16.0 + tokens.control.padding_y * 2.0,
            ),
            "measure 必须消费令牌内距"
        );

        let rect = Rect::new(0.0, 0.0, 200.0, 48.0);
        input.arrange(rect, &metrics, &mut cache);
        assert_eq!(
            input.padding_dip(),
            Edges::symmetric(tokens.control.padding_x, tokens.control.padding_y)
        );
        assert_eq!(input.inner_w, rect.w - tokens.control.padding_x * 2.0);

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 48.0));
        input.event(&mut event_ctx, &UiEvent::Focus(true));
        input.event(
            &mut event_ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(
                    tokens.control.padding_x + 8.0,
                    tokens.control.padding_y + 8.0,
                ),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(input.cursor(), 1, "点击命中必须使用令牌水平内距");
        let anchor = input.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert_eq!(anchor.x, tokens.control.padding_x + 8.0);
        let inner_h = rect.h - tokens.control.padding_y * 2.0;
        let expected_text_top = tokens.control.padding_y + (inner_h - 16.0) * 0.5;
        assert_eq!(
            anchor.y,
            expected_text_top + 16.0,
            "IME 锚点必须落在垂直居中后的文本行底边"
        );

        let mut recorder = TokenRecorder::new(theme, 1.0);
        input.render(&mut recorder);
        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == rect)
            .expect("输入框背景");
        assert_eq!(fill.radius, tokens.radius.md);
        let themed = theme.style(Role::TEXT_INPUT, State::Focused);
        let border = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == rect && stroke.width == tokens.border.width)
            .expect("输入框边框");
        assert_eq!(border.radius, tokens.radius.md);
        assert_eq!(border.color, themed.border);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "ab")
            .expect("正文");
        assert_eq!(text.origin.x, tokens.control.padding_x);
        assert_eq!(text.origin.y, expected_text_top);
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder.opacity_pushes.is_empty());

        let mut explicit = TextInput::new("tokens.explicit")
            .with_text("ab")
            .padding(Edges::symmetric(3.0, 2.0));
        let measured = explicit.measure(
            &metrics,
            Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)),
            &mut cache,
        );
        assert_eq!(
            measured,
            Size::new(16.0 + 6.0, 16.0 + 4.0),
            "显式 padding 必须优先于令牌"
        );
        explicit.arrange(rect, &metrics, &mut cache);
        let mut recorder = TokenRecorder::new(theme, 1.0);
        explicit.render(&mut recorder);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "ab")
            .expect("显式内距正文");
        assert_eq!(text.origin.x, 3.0);
    }

    #[test]
    fn focus_ring_radius_comes_from_tokens_and_pointer_focus_hides_it() {
        let (tokens, theme) = custom_tokens();
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut input = TextInput::new("tokens.focus").with_text("ab");
        let mut cache = LayoutCache::new();
        input.measure(
            &metrics,
            Constraints::loose(Size::new(240.0, 48.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 48.0), &metrics, &mut cache);

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 48.0));
        event_ctx.focus_visible = false;
        input.event(&mut event_ctx, &UiEvent::Focus(true));
        let mut recorder = TokenRecorder::new(theme, 1.0);
        input.render(&mut recorder);
        assert!(
            recorder
                .strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针聚焦不得画焦点环"
        );
        assert!(input.caret_visible, "指针聚焦仍应保留插入符");

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 48.0));
        event_ctx.focus_visible = true;
        input.event(&mut event_ctx, &UiEvent::Focus(true));
        let mut recorder = TokenRecorder::new(theme, 1.0);
        input.render(&mut recorder);
        let ring = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘聚焦必须画焦点环");
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.radius,
            (tokens.radius.md - tokens.focus_ring.offset).max(0.0),
            "焦点环半径必须来自令牌圆角"
        );
        assert_eq!(recorder.clip_depth, 0);
    }

    #[test]
    fn disabled_input_applies_opacity_token_to_all_draws() {
        let (tokens, theme) = custom_tokens();
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut input = TextInput::new("tokens.disabled")
            .with_text("ab")
            .disabled(true);
        let mut cache = LayoutCache::new();
        input.measure(
            &metrics,
            Constraints::loose(Size::new(240.0, 48.0)),
            &mut cache,
        );
        input.arrange(Rect::new(0.0, 0.0, 240.0, 48.0), &metrics, &mut cache);

        let mut recorder = TokenRecorder::new(theme, 1.0);
        input.render(&mut recorder);
        let alpha = tokens.disabled_alpha();
        assert_eq!(recorder.opacity_pushes, vec![alpha]);
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert!(!recorder.fills.is_empty());
        assert!(recorder
            .fills
            .iter()
            .all(|fill| (fill.opacity - alpha).abs() < 0.0001));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| (stroke.opacity - alpha).abs() < 0.0001));
        assert!(recorder.texts.iter().any(|text| text.text == "ab"));
        assert!(recorder
            .texts
            .iter()
            .all(|text| (text.opacity - alpha).abs() < 0.0001));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
        assert_eq!(recorder.clip_depth, 0);
    }

    #[test]
    fn ime_caret_rect_requires_layout_and_tracks_scroll_and_anchor() {
        let mut input = TextInput::new("ime.rect").with_text("ab");
        let mut event_ctx = ctx();
        input.event(&mut event_ctx, &UiEvent::Focus(true));
        assert_eq!(
            input.ime_caret_rect(),
            None,
            "尚未 arrange 时不得伪造 IME 矩形"
        );

        mount(&mut input);
        let anchor = input.ime_anchor().expect("聚焦输入框应有 IME 锚点");
        let rect = input.ime_caret_rect().expect("布局后应有完整 caret 矩形");
        assert_eq!(anchor, Pos::new(24.0, 20.0));
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (24.0, 4.0, CARET_W, 16.0));
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);

        assert_eq!(key(&mut input, Key::Home, false), EventResult::Redraw);
        let anchor = input.ime_anchor().expect("Home 后仍有 IME 锚点");
        let rect = input.ime_caret_rect().expect("Home 后仍有 caret 矩形");
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (8.0, 4.0, CARET_W, 16.0));
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);

        input.set_text("abcdefghijklmnopqrstuvwxyz0123456789");
        mount(&mut input);
        assert!(input.scroll_x() > 0.0, "长文本必须水平滚动到光标");
        let anchor = input.ime_anchor().expect("滚动后仍有 IME 锚点");
        let rect = input.ime_caret_rect().expect("滚动后仍有 caret 矩形");
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        assert!(
            (rect.x - 230.5).abs() <= 0.01,
            "滚动后的 caret X：{}",
            rect.x
        );
        assert!(rect.x + rect.w <= 232.0, "caret 必须留在内框右侧以内");
    }

    #[test]
    fn ime_caret_rect_follows_active_preedit_cursor() {
        let mut input = TextInput::new("ime.rect.preedit").with_text("ab");
        mount_focused(&mut input);
        let plain = input.ime_caret_rect().expect("plain caret");
        assert_eq!(plain.x, 24.0);

        let mut preedit = Composition::empty();
        preedit.set("中a", Some((0, 3)), Some(3));
        let mut event_ctx = ctx();
        input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit));
        assert_eq!(input.preedit(), "中a");
        let anchor = input.ime_anchor().expect("preedit anchor");
        let rect = input.ime_caret_rect().expect("preedit caret rect");
        // "中a" 的 UTF-8 字节 3 位于“中”之后；preedit 光标必须落在 16px 处，
        // 不能错误地钉在整串末尾（24px）。
        assert_eq!(rect.x, 40.0, "候选矩形必须落在完整 preedit 的光标处");
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );
    }

    #[test]
    fn masked_preedit_cursor_maps_source_offsets_to_display_stars() {
        let mut input = TextInput::new("ime.rect.preedit.masked")
            .password(true)
            .with_text("ab");
        mount_focused(&mut input);

        let mut preedit = Composition::empty();
        assert!(preedit.set("中a", None, Some(3)));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let anchor = input.ime_anchor().expect("masked preedit anchor");
        let rect = input.ime_caret_rect().expect("masked preedit caret rect");
        assert_eq!(input.preedit(), "中a");
        assert_eq!(
            rect.x, 32.0,
            "源 UTF-8 偏移 3 必须映射到第一个 `*` 之后，而不是整串末尾"
        );
        assert_eq!(anchor.x, rect.x);
        assert_eq!(anchor.y, rect.bottom());
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        input.render(&mut recorder);
        assert!(recorder.texts.iter().any(|(_, text)| text == "**"));
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| (fill.x - 32.0).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01),
            "绘制 caret 也必须落在第一个打码字符之后：{:?}",
            recorder.fills
        );
    }

    #[test]
    fn rtl_preedit_explicit_cursor_uses_directional_origin() {
        let mut input = TextInput::new("ime.rect.preedit.rtl").with_text("x");
        mount_focused(&mut input);

        let mut preedit = Composition::empty();
        assert!(preedit.set("אב", None, Some(2)));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let anchor = input.ime_anchor().expect("RTL preedit anchor");
        let rect = input.ime_caret_rect().expect("RTL preedit caret rect");
        assert_eq!(
            rect.x, 8.0,
            "RTL preedit 起点为 base-width=0，逻辑偏移 2 的显示 caret 在 x=8"
        );
        assert_eq!(anchor.x, rect.x);
        assert_eq!(anchor.y, rect.bottom());
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        input.render(&mut recorder);
        assert!(recorder
            .texts
            .iter()
            .any(|(x, text)| text == "אב" && x.abs() < 0.01));
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| (fill.x - 8.0).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01),
            "RTL preedit 的显式光标必须画在方向化起点之后：{:?}",
            recorder.fills
        );
    }

    #[test]
    fn ltr_preedit_width_extends_horizontal_scroll_extent() {
        let mut input = TextInput::new("ime.scroll.preedit.ltr").with_text("ab");
        mount_focused_sized(&mut input, 80.0, 24.0);
        assert_eq!(input.scroll_x(), 0.0);

        let mut preedit = Composition::empty();
        assert!(preedit.set("abcdefgh", None, None));
        let mut event_ctx = EventCtx::new(None, Size::new(80.0, 24.0));
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        assert!(
            (input.scroll_x() - 17.5).abs() < 0.01,
            "LTR preedit 右边界必须推动水平滚动：{}",
            input.scroll_x()
        );
        let anchor = input.ime_anchor().expect("scrolled preedit anchor");
        let rect = input.ime_caret_rect().expect("scrolled preedit caret rect");
        assert!((rect.x - 70.5).abs() < 0.01, "preedit 后边界必须在视口右缘");
        assert!(rect.x + rect.w <= 72.01);
        assert_eq!(anchor.x, rect.x);
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        input.render(&mut recorder);
        assert!(recorder
            .texts
            .iter()
            .any(|(x, text)| text == "abcdefgh" && (x - 6.5).abs() < 0.01));
        assert!(recorder
            .fills
            .iter()
            .any(|fill| (fill.x - 70.5).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01));
    }

    #[test]
    fn rtl_preedit_left_edge_participates_in_horizontal_scroll() {
        let mut input = TextInput::new("ime.scroll.preedit.rtl").with_text("abcdefghij");
        mount_focused_sized(&mut input, 80.0, 24.0);
        assert!(
            (input.scroll_x() - 17.5).abs() < 0.01,
            "提交文本末尾先把视口推到右侧：{}",
            input.scroll_x()
        );

        let mut preedit = Composition::empty();
        assert!(preedit.set("אבגדהוזחטי", None, None));
        let mut event_ctx = EventCtx::new(None, Size::new(80.0, 24.0));
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        assert_eq!(
            input.scroll_x(),
            0.0,
            "RTL preedit 左边界在 x=0，必须回滚水平滚动以露出完整方向终点"
        );
        let anchor = input.ime_anchor().expect("RTL scrolled preedit anchor");
        let rect = input
            .ime_caret_rect()
            .expect("RTL scrolled preedit caret rect");
        assert!((rect.x - 8.0).abs() < 0.01);
        assert_eq!(anchor.x, rect.x);
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        input.render(&mut recorder);
        assert!(recorder
            .texts
            .iter()
            .any(|(x, text)| text == "אבגדהוזחטי" && (x - 8.0).abs() < 0.01));
        assert!(recorder
            .fills
            .iter()
            .any(|fill| (fill.x - 8.0).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01));
    }

    #[test]
    fn ime_anchor_reuses_last_rendered_shaped_preedit_metrics() {
        #[derive(Default)]
        struct WidePreeditRender {
            fills: Vec<Rect>,
        }

        impl TextMetrics for WidePreeditRender {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 8.0, 16.0)
            }

            fn shaped_line_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineMetrics> {
                let width = text.chars().count() as f32 * 12.0;
                Some(ShapedLineMetrics {
                    width,
                    carets: cluster_boundaries(text)
                        .into_iter()
                        .enumerate()
                        .map(|(index, offset)| TextCaret {
                            offset,
                            x: index as f32 * 12.0,
                        })
                        .collect(),
                })
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        impl RenderCtx for WidePreeditRender {
            fn size(&self) -> Size {
                Size::new(240.0, 24.0)
            }

            fn fill_rect(&mut self, rect: Rect, _color: Color) {
                self.fills.push(rect);
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * 12.0
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let mut input = TextInput::new("ime.cache.shaped").with_text("ab");
        mount_focused(&mut input);

        let mut preedit = Composition::empty();
        assert!(preedit.set("ab", None, Some(1)));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(32.0, 20.0)),
            "尚未 render 时只能使用 8px 近似宽度"
        );

        let mut recorder = WidePreeditRender::default();
        input.render(&mut recorder);
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| (fill.x - 36.0).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01),
            "真实 shaped caret 必须画在 base(24)+12：{:?}",
            recorder.fills
        );
        let rect = input.ime_caret_rect().expect("shaped preedit caret rect");
        assert_eq!(rect.x, 36.0, "render 后锚点必须复用真实 shaped 度量");
        assert_eq!(input.ime_anchor().expect("anchor").x, 36.0);

        let mut moved_cursor = Composition::empty();
        assert!(moved_cursor.set("ab", None, Some(2)));
        let mut second_ctx = ctx();
        assert_eq!(
            input.event(&mut second_ctx, &UiEvent::ComposeSnapshot(moved_cursor)),
            EventResult::Redraw
        );
        assert_eq!(
            second_ctx.ime_candidate,
            Some(Pos::new(48.0, 20.0)),
            "同一显示串的纯光标更新也必须复用真实 shaped caret 表"
        );
    }

    #[test]
    fn text_store_snapshot_preserves_direction_revision_and_fails_closed() {
        let mut input = TextInput::new("ime.store").with_text("e\u{0301}x");
        mount_focused(&mut input);
        let initial_revision = input.text_store_revision();
        let full = input
            .text_store_snapshot(
                0.."e\u{0301}x".len(),
                TextStoreCapabilities::READ_ONLY_SURROUNDING,
            )
            .expect("完整窗口应产生只读快照");
        assert_eq!(full.revision(), initial_revision);
        assert_eq!(full.text(), "e\u{0301}x");
        assert_eq!(full.window_start(), 0);
        assert_eq!(full.window_end(), 4);
        assert_eq!(full.document_len(), 4);
        assert_eq!(full.selection(), DocumentSelection::new(4, 4));
        assert!(full.is_editable());
        assert!(full.is_full_document());

        assert_eq!(key(&mut input, Key::Home, true), EventResult::Redraw);
        assert_eq!(input.selection(), Some((0, 4)));
        assert!(
            input.text_store_revision() > initial_revision,
            "反向选区变化必须推进快照修订号"
        );
        let selected = input
            .text_store_snapshot(0..4, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .expect("覆盖选区的窗口");
        assert_eq!(selected.selection(), DocumentSelection::new(4, 0));
        assert_eq!(selected.selection().range(), (0, 4));

        assert!(
            input
                .text_store_snapshot(0..1, TextStoreCapabilities::READ_ONLY_SURROUNDING)
                .is_none(),
            "字素簇内部窗口必须拒绝"
        );
        assert!(
            input
                .text_store_snapshot(0..3, TextStoreCapabilities::READ_ONLY_SURROUNDING)
                .is_none(),
            "未覆盖完整选区的窗口必须拒绝"
        );

        let mut event_ctx = ctx();
        input.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert!(!input.preedit().is_empty(), "组合串必须处于活动态");
        assert!(
            input
                .text_store_snapshot(0..4, TextStoreCapabilities::READ_ONLY_SURROUNDING)
                .is_none(),
            "活动组合态不得伪装成已提交正文"
        );

        let secret = TextInput::new("ime.store.secret")
            .password(true)
            .with_text("secret");
        assert!(
            secret
                .text_store_snapshot(0..6, TextStoreCapabilities::READ_ONLY_SURROUNDING)
                .is_none(),
            "密码框不得导出 surrounding text"
        );
        let disabled = TextInput::new("ime.store.disabled")
            .disabled(true)
            .with_text("plain");
        assert!(
            disabled
                .text_store_snapshot(0..5, TextStoreCapabilities::READ_ONLY_SURROUNDING)
                .is_none(),
            "禁用控件不得导出可写 surrounding text"
        );
    }

    #[test]
    fn widget_ime_surrounding_snapshot_is_bounded_and_fail_closed() {
        let text = format!("{}e\u{0301}x{}", "a".repeat(600), "b".repeat(600));
        let mut input = TextInput::new("ime.bounded").with_text(&text);
        mount_focused(&mut input);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("长文本应产生包含插入符的有界 surrounding 快照");
        assert!(
            !snapshot.is_full_document(),
            "平台 surrounding 快照必须限制在插入符附近，不能泄露/发送整篇正文"
        );
        assert!(snapshot.text().len() <= IME_SURROUNDING_MAX_BYTES);
        assert_eq!(snapshot.window_end(), text.len());
        assert_eq!(snapshot.document_len(), text.len());
        assert_eq!(
            snapshot.selection(),
            DocumentSelection::new(text.len(), text.len())
        );
        assert_eq!(
            y901_ui::snap(&text, snapshot.window_start()),
            snapshot.window_start(),
            "surrounding 窗口起点必须落在字素簇边界"
        );

        let huge = "a".repeat(IME_SURROUNDING_MAX_BYTES + 1);
        assert!(
            ime_surrounding_window(&huge, DocumentSelection::new(0, huge.len())).is_none(),
            "选区超过协议上限时不得裁剪或猜测"
        );

        let mut event_ctx = ctx();
        input.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert!(
            Widget::ime_text_store_snapshot(&input, capabilities).is_none(),
            "活动组合态必须对平台 surrounding-text 查询 fail closed"
        );

        let mut secret = TextInput::new("ime.bounded.secret")
            .password(true)
            .with_text("secret");
        mount_focused(&mut secret);
        assert!(Widget::ime_text_store_snapshot(&secret, capabilities).is_none());
        let mut disabled = TextInput::new("ime.bounded.disabled")
            .disabled(true)
            .with_text("plain");
        mount_focused(&mut disabled);
        assert!(Widget::ime_text_store_snapshot(&disabled, capabilities).is_none());
    }

    #[test]
    fn ime_delete_surrounding_text_is_revision_checked_and_undoable() {
        let mut input = TextInput::new("ime.delete").with_text("a中e\u{0301}x");
        mount_focused(&mut input);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = input.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("focused input must expose a writable surrounding snapshot");
        let cursor = snapshot.selection().cursor();
        let request = y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, 17, 1, 0)
            .expect("deleting the final x is a valid adjacent UTF-8 range");

        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "a中e\u{0301}");
        assert_eq!(input.cursor(), cursor - 1);
        assert!(input.text_store_revision() > revision);
        assert!(input.buffer().can_undo());

        let before_stale = input.text().to_owned();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored,
            "a request for an older revision must fail closed"
        );
        assert_eq!(input.text(), before_stale);

        let next = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("post-edit revision has a fresh snapshot");
        let delete_cluster = y901_ui::TextStoreDeleteRequest::from_wayland(&next, 18, 3, 0)
            .expect("e + combining acute is one complete grapheme range");
        let revision_before_composition = input.text_store_revision();
        let _ = input.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(
            input.text_store_revision(),
            revision_before_composition,
            "preedit lifecycle must not advance the committed revision"
        );
        assert_eq!(
            input.event(
                &mut event_ctx,
                &UiEvent::DeleteSurroundingText(delete_cluster)
            ),
            EventResult::Redraw,
            "a pre-composition snapshot remains valid for a surrounding-delete transaction"
        );
        assert_eq!(input.text(), "a中");
        assert_eq!(input.cursor(), 4);
        assert_eq!(input.preedit(), "");
        assert!(input.text_store_revision() > revision_before_composition);
        assert!(input.buffer().can_undo());
    }

    #[test]
    fn ime_replace_text_range_is_revision_checked_and_fails_closed_when_invalid() {
        let mut input = TextInput::new("ime.replace").with_text("a中e\u{0301}x");
        mount_focused(&mut input);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = input.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("focused input must expose a writable surrounding snapshot");
        let request = y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, 19, 1..4, "文")
            .expect("replace a complete CJK cluster");

        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Redraw
        );
        assert_eq!(input.text(), "a文e\u{0301}x");
        assert_eq!(input.cursor(), 8);
        assert!(input.text_store_revision() > revision);
        assert_eq!(input.buffer().undo_depth(), 1);

        let before_stale = input.text().to_owned();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request)),
            EventResult::Ignored
        );
        assert_eq!(input.text(), before_stale);

        let fresh = Widget::ime_text_store_snapshot(&input, capabilities)
            .expect("fresh snapshot after replacement");
        let newline = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 20, 0..1, "\n")
            .expect("request itself is range-valid; the single-line widget must reject it");
        let revision_before_invalid = input.text_store_revision();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(newline)),
            EventResult::Ignored
        );
        assert_eq!(input.text(), before_stale);
        assert_eq!(input.text_store_revision(), revision_before_invalid);

        let cluster = y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 21, 4..7, "好")
            .expect("replace the complete e + combining acute cluster");
        let revision_before_compose = input.text_store_revision();
        let _ = input.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(input.text_store_revision(), revision_before_compose);
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ReplaceTextRange(cluster)),
            EventResult::Redraw,
            "a pre-composition snapshot remains valid for an atomic commit"
        );
        assert_eq!(input.text(), "a文好x");
        assert_eq!(input.preedit(), "");
        assert!(input.text_store_revision() > revision_before_compose);
        assert_eq!(input.buffer().undo_depth(), 2);

        let mut secret = TextInput::new("ime.replace.secret")
            .password(true)
            .with_text("secret");
        mount_focused(&mut secret);
        let secret_snapshot = Widget::ime_text_store_snapshot(
            &input,
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true),
        )
        .expect("base input snapshot");
        let secret_request =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&secret_snapshot, 22, 0..1, "x")
                .expect("base request");
        assert_eq!(
            secret.event(&mut event_ctx, &UiEvent::ReplaceTextRange(secret_request)),
            EventResult::Ignored,
            "password fields must reject direct IME replacement"
        );
        assert_eq!(secret.text(), "secret");
    }

    #[test]
    fn ime_preedit_attributes_draw_error_background_and_foreground_segments() {
        #[derive(Default)]
        struct AttrRecorder {
            clip_stack: Vec<Rect>,
            fills: Vec<(Rect, Color)>,
            texts: Vec<(String, Color, Option<Rect>)>,
        }

        impl TextMetrics for AttrRecorder {
            fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
                Mono.measure_text(text, style)
            }

            fn line_height(&self, style: &TextStyle) -> f32 {
                Mono.line_height(style)
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        impl RenderCtx for AttrRecorder {
            fn size(&self) -> Size {
                Size::new(240.0, 24.0)
            }

            fn fill_rect(&mut self, rect: Rect, color: Color) {
                self.fills.push((rect, color));
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
                self.texts
                    .push((text.to_string(), style.fg, self.clip_stack.last().copied()));
                text.chars().count() as f32 * 8.0
            }

            fn push_clip(&mut self, rect: Rect) {
                self.clip_stack.push(rect);
            }

            fn pop_clip(&mut self) {
                self.clip_stack.pop();
            }

            fn theme(&self) -> &Theme {
                &Theme::DARK
            }
        }

        let mut input = TextInput::new("ime.attrs");
        mount_focused(&mut input);
        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "abcdef",
            None,
            None,
            [
                CompositionAttributeRange {
                    start: 1,
                    end: 2,
                    attribute: CompositionAttribute::Background(0x0000_00FF),
                },
                CompositionAttributeRange {
                    start: 2,
                    end: 4,
                    attribute: CompositionAttribute::UnderlineError,
                },
                CompositionAttributeRange {
                    start: 4,
                    end: 6,
                    attribute: CompositionAttribute::Foreground(0x00FF_0000),
                },
            ],
            [],
        ));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let mut recorder = AttrRecorder::default();
        input.render(&mut recorder);
        assert!(recorder.clip_stack.is_empty(), "前景着色剪辑必须完整配对");

        let background = Color::from_rgb8(0, 0, 255);
        assert!(recorder
            .fills
            .iter()
            .any(|(rect, color)| { *color == background && (rect.w - 8.0).abs() < 0.01 }));

        let error = Theme::DARK.error_color();
        assert!(recorder.fills.iter().any(|(rect, color)| {
            *color == error && (rect.w - 16.0).abs() < 0.01 && (rect.h - 2.0).abs() < 0.01
        }));
        assert!(recorder.fills.iter().any(|(rect, color)| {
            *color == Theme::DARK.style(Role::TEXT_INPUT, State::Focused).caret
                && (rect.w - 16.0).abs() < 0.01
        }));

        let foreground = Color::from_rgb8(255, 0, 0);
        assert!(recorder.texts.iter().any(|(text, color, clip)| {
            text == "abcdef"
                && *color == foreground
                && clip.is_some_and(|rect| (rect.w - 16.0).abs() < 0.01)
        }));
        assert!(recorder.texts.iter().any(|(text, color, clip)| {
            text == "abcdef" && *color != foreground && clip.is_some()
        }));
    }

    #[test]
    fn masked_preedit_remaps_attributes_to_display_offsets() {
        let mut input = TextInput::new("ime.attrs.mask").password(true);
        mount_focused(&mut input);
        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "中ab",
            None,
            None,
            [CompositionAttributeRange {
                start: 3,
                end: 5,
                attribute: CompositionAttribute::UnderlineError,
            }],
            [],
        ));
        let mut event_ctx = ctx();
        input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit));
        let attributes =
            preedit_display_attributes(&input.preedit, input.preedit_display_text().as_str(), true);
        assert_eq!(
            attributes,
            vec![CompositionAttributeRange {
                start: 1,
                end: 3,
                attribute: CompositionAttribute::UnderlineError,
            }]
        );
    }

    #[test]
    fn ime_preedit_attributes_follow_rtl_visual_order() {
        let mut input = TextInput::new("ime.attrs.rtl");
        mount_focused(&mut input);
        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "אב",
            None,
            None,
            [
                CompositionAttributeRange {
                    start: 0,
                    end: 2,
                    attribute: CompositionAttribute::Background(0x0000_00FF),
                },
                CompositionAttributeRange {
                    start: 2,
                    end: 4,
                    attribute: CompositionAttribute::UnderlineError,
                },
            ],
            [],
        ));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let mut recorder = PreeditPaintRecorder::default();
        input.render(&mut recorder);
        assert!(recorder.clip_stack.is_empty());
        let origin = recorder
            .texts
            .iter()
            .find(|(_, text, _, _)| text == "אב")
            .map(|(origin, _, _, _)| *origin)
            .expect("RTL preedit 必须整 run 绘制");

        let background = Color::from_rgb8(0, 0, 255);
        let background_rect = recorder
            .fills
            .iter()
            .find_map(|(rect, color)| (*color == background).then_some(*rect))
            .expect("逻辑首字 א 的背景必须绘制");
        assert!(
            (background_rect.x - (origin.x + 8.0)).abs() < 0.01
                && (background_rect.w - 8.0).abs() < 0.01,
            "RTL 逻辑首字应落在视觉右侧：{background_rect:?}，preedit origin={origin:?}"
        );

        let error = Theme::DARK.error_color();
        let error_rect = recorder
            .fills
            .iter()
            .find_map(|(rect, color)| {
                (*color == error && (rect.h - 2.0).abs() < 0.01).then_some(*rect)
            })
            .expect("错误下划线必须绘制");
        assert!(
            (error_rect.x - origin.x).abs() < 0.01 && (error_rect.w - 8.0).abs() < 0.01,
            "错误下划线必须跟随逻辑次字 ב 的视觉左侧位置：{error_rect:?}"
        );
        assert!(
            recorder.fills.iter().any(|(rect, color)| {
                *color == Theme::DARK.style(Role::TEXT_INPUT, State::Focused).caret
                    && (rect.x - (origin.x + 8.0)).abs() < 0.01
                    && (rect.w - 8.0).abs() < 0.01
            }),
            "未标记错误的 ב 必须保留默认下划线：{:?}",
            recorder.fills
        );
    }

    #[test]
    fn ime_preedit_attributes_render_masked_display() {
        let mut input = TextInput::new("ime.attrs.mask.render").password(true);
        mount_focused(&mut input);
        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "中ab",
            None,
            None,
            [
                CompositionAttributeRange {
                    start: 3,
                    end: 5,
                    attribute: CompositionAttribute::Background(0x0000_00FF),
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 5,
                    attribute: CompositionAttribute::UnderlineError,
                },
                CompositionAttributeRange {
                    start: 3,
                    end: 5,
                    attribute: CompositionAttribute::Foreground(0x00FF_0000),
                },
            ],
            [],
        ));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let mut recorder = PreeditPaintRecorder::default();
        input.render(&mut recorder);
        assert!(recorder.clip_stack.is_empty(), "着色剪辑必须完整配对");
        assert!(
            recorder
                .texts
                .iter()
                .all(|(_, text, _, _)| !text.contains('中') && !text.contains('a')),
            "密码模式不得泄露原始 preedit：{:?}",
            recorder.texts
        );
        let origin = recorder
            .texts
            .iter()
            .find(|(_, text, _, _)| text == "***")
            .map(|(origin, _, _, _)| *origin)
            .expect("打码 preedit 必须绘制为三个星号");

        let background = Color::from_rgb8(0, 0, 255);
        assert!(
            recorder.fills.iter().any(|(rect, color)| {
                *color == background
                    && (rect.x - (origin.x + 8.0)).abs() < 0.01
                    && (rect.w - 16.0).abs() < 0.01
            }),
            "属性必须按显示串字节重映射到后两个星号：{:?}",
            recorder.fills
        );

        let error = Theme::DARK.error_color();
        assert!(recorder.fills.iter().any(|(rect, color)| {
            *color == error
                && (rect.x - (origin.x + 8.0)).abs() < 0.01
                && (rect.w - 16.0).abs() < 0.01
                && (rect.h - 2.0).abs() < 0.01
        }));

        let foreground = Color::from_rgb8(255, 0, 0);
        assert!(recorder.texts.iter().any(|(_, text, color, clip)| {
            text == "***"
                && *color == foreground
                && clip.is_some_and(|rect| {
                    (rect.x - (origin.x + 8.0)).abs() < 0.01 && (rect.w - 16.0).abs() < 0.01
                })
        }));
    }

    const STYLED_PROBE_ADVANCE: f32 = 7.0;
    const STYLED_PROBE_HEIGHT: f32 = 20.0;
    const STYLED_PROBE_BASELINE: f32 = 12.0;

    #[derive(Clone, Debug)]
    struct StyledDrawCall {
        text: String,
        style: TextStyle,
        typography: TypographyStyle,
        baseline_offset: f32,
        via_line: bool,
    }

    #[derive(Default)]
    struct StyledProbe {
        measure_styled_calls: Cell<usize>,
        line_height_styled_calls: Cell<usize>,
        ink_bounds_styled_calls: Cell<usize>,
        legacy_draws: Cell<usize>,
        styled_calls: RefCell<Vec<StyledDrawCall>>,
        fills: RefCell<Vec<Rect>>,
    }

    impl StyledProbe {
        fn record(
            &self,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
            baseline_offset: f32,
            via_line: bool,
        ) -> f32 {
            self.styled_calls.borrow_mut().push(StyledDrawCall {
                text: text.to_owned(),
                style: *style,
                typography: typography.clone(),
                baseline_offset,
                via_line,
            });
            text.chars().count() as f32 * STYLED_PROBE_ADVANCE
        }
    }

    impl TextMetrics for StyledProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn font_metrics(&self, _style: &TextStyle) -> FontMetrics {
            FontMetrics::new(8.0, 4.0, 0.0, 16.0, 0)
        }

        fn styled_metrics_supported(&self) -> bool {
            true
        }

        fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
            self.measure_styled_calls
                .set(self.measure_styled_calls.get() + 1);
            Size::new(
                text.chars().count() as f32 * STYLED_PROBE_ADVANCE,
                STYLED_PROBE_HEIGHT,
            )
        }

        fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
            self.line_height_styled_calls
                .set(self.line_height_styled_calls.get() + 1);
            STYLED_PROBE_HEIGHT
        }

        fn baseline_offset_styled(&self, _style: &TypographyStyle) -> f32 {
            STYLED_PROBE_BASELINE
        }

        fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
            self.ink_bounds_styled_calls
                .set(self.ink_bounds_styled_calls.get() + 1);
            (0.0, 26.0)
        }

        fn font_metrics_styled(&self, _style: &TypographyStyle) -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 20.0, 1000)
        }

        fn line_font_metrics_directional_styled(
            &self,
            _text: &str,
            _style: &TypographyStyle,
            _direction: TextDirection,
        ) -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 20.0, 1000)
        }

        fn line_font_metrics_with_runs_styled(
            &self,
            _text: &str,
            _style: &TypographyStyle,
            _runs: &[TextRun],
        ) -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 20.0, 1000)
        }
    }

    impl RenderCtx for StyledProbe {
        fn size(&self) -> Size {
            Size::new(240.0, 80.0)
        }

        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.fills.borrow_mut().push(rect);
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _pos: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.legacy_draws.set(self.legacy_draws.get() + 1);
            text.chars().count() as f32 * 10.0
        }

        fn draw_text_styled(
            &mut self,
            _origin: Pos,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
        ) -> f32 {
            self.record(text, style, typography, 0.0, false)
        }

        fn draw_text_directional_styled(
            &mut self,
            _origin: Pos,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.record(text, style, typography, 0.0, false)
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_text_line_styled(
            &mut self,
            _origin: Pos,
            baseline_offset: f32,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
            _runs: &[TextRun],
            _direction: TextDirection,
        ) -> f32 {
            self.record(text, style, typography, baseline_offset, true)
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn styled_probe_typography() -> TypographyStyle {
        TypographyStyle::new("DejaVu Sans")
            .with_weight(FontWeight::NORMAL)
            .with_style(FontStyle::Italic)
            .with_size(18.0)
            .with_language(FontLanguage::parse("tr").expect("Turkish language tag"))
    }

    fn mount_with_probe<const SEARCH: bool>(
        widget: &mut TextInputBase<SEARCH>,
        probe: &StyledProbe,
    ) -> Size {
        if !widget.padding_explicit {
            widget.padding = Edges::symmetric(8.0, 4.0);
            widget.padding_explicit = true;
        }
        let mut cache = LayoutCache::new();
        let measured = widget.measure(
            probe,
            Constraints::loose(Size::new(240.0, 60.0)),
            &mut cache,
        );
        widget.arrange(Rect::new(0.0, 0.0, 240.0, 60.0), probe, &mut cache);
        measured
    }

    #[test]
    fn typography_input_uses_styled_measure_and_render_hooks() {
        let typography = styled_probe_typography();
        let mut input = TextInput::new("styled.input")
            .with_text("abc")
            .typography(typography.clone());
        let mut probe = StyledProbe::default();
        let measured = mount_with_probe(&mut input, &probe);
        assert_eq!(
            measured.h,
            STYLED_PROBE_HEIGHT + 8.0,
            "styled 行高必须来自 line_height_styled，而不是 legacy 16px"
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(input.line_h, STYLED_PROBE_HEIGHT);
        assert_eq!(
            input.cursor_x(),
            3.0 * STYLED_PROBE_ADVANCE,
            "光标 X 必须使用绑定 TypographyStyle 的 styled 度量"
        );
        assert_eq!(input.ink_overflow(&probe), Some(6.0));
        assert!(probe.ink_bounds_styled_calls.get() > 0);

        input.buffer.set_selection(0, 2);
        input.render(&mut probe);
        assert_eq!(
            probe.legacy_draws.get(),
            0,
            "styled 输入框不得调用 legacy draw_text"
        );
        let fills = probe.fills.borrow();
        assert!(
            fills.iter().any(|rect| {
                (rect.x - 8.0).abs() < 0.01
                    && (rect.y - 4.0).abs() < 0.01
                    && (rect.w - 2.0 * STYLED_PROBE_ADVANCE).abs() < 0.01
                    && (rect.h - 52.0).abs() < 0.01
            }),
            "选区高亮几何必须来自 styled 度量：{:?}",
            *fills
        );
        drop(fills);
        let calls = probe.styled_calls.borrow();
        let call = calls
            .iter()
            .find(|call| call.text == "abc" && call.typography == typography)
            .expect("正文必须带完整 TypographyStyle 走 styled 绘制");
        assert_eq!(call.style.size, Some(18.0));
        assert!(call.style.italic);
        assert!(!call.style.bold);
        assert!(call.via_line, "带 runs 的整行必须走 draw_text_line_styled");
        assert_eq!(call.baseline_offset, STYLED_PROBE_BASELINE);
    }

    #[test]
    fn legacy_input_without_typography_never_uses_styled_hooks() {
        let mut input = TextInput::new("legacy.input").with_text("abc");
        let mut probe = StyledProbe::default();
        let measured = mount_with_probe(&mut input, &probe);
        assert_eq!(
            measured.h,
            16.0 + 8.0,
            "未设置 typography 时行高必须保持 legacy 16px"
        );
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(input.cursor_x(), 3.0 * 10.0);

        input.render(&mut probe);
        assert!(probe.legacy_draws.get() > 0);
        assert!(
            probe.styled_calls.borrow().is_empty(),
            "未 opt-in typography 的输入框不得进入 styled 绘制"
        );
    }

    #[test]
    fn typography_input_preedit_uses_styled_metrics_and_draw() {
        let typography = styled_probe_typography();
        let mut input = TextInput::new("styled.preedit")
            .with_text("")
            .typography(typography.clone());
        let mut probe = StyledProbe::default();
        let _ = mount_with_probe(&mut input, &probe);
        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 60.0));
        let _ = input.event(&mut event_ctx, &UiEvent::Focus(true));
        let mut preedit = Composition::empty();
        assert!(preedit.set("ab", None, None));
        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 60.0));
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let before = probe.measure_styled_calls.get();
        input.render(&mut probe);
        assert!(
            probe.measure_styled_calls.get() > before,
            "preedit shaping 必须走绑定 TypographyStyle 的度量"
        );
        assert_eq!(
            probe.legacy_draws.get(),
            0,
            "styled 输入框的 preedit 绘制不得回落 legacy draw_text"
        );
        let calls = probe.styled_calls.borrow();
        assert!(
            calls
                .iter()
                .any(|call| call.text == "ab" && call.typography == typography),
            "preedit 必须以完整 TypographyStyle 绘制：{:?}",
            *calls
        );
    }

    #[test]
    fn render_uses_theme_for_body_placeholder_selection_and_caret() {
        for theme in [Theme::DARK, Theme::LIGHT, Theme::HIGH_CONTRAST] {
            let themed = theme.style(Role::TEXT_INPUT, State::Focused);
            let mut input = TextInput::new("theme.input").with_text("ab");
            mount_focused(&mut input);
            input.buffer.set_selection(0, 1);

            let mut rec = TokenRecorder::new(theme, 1.0);
            input.render(&mut rec);
            let body = rec
                .texts
                .iter()
                .find(|text| text.text == "ab")
                .expect("正文");
            assert_eq!(body.fg, themed.fg, "正文前景色必须跟随主题");
            assert!(
                rec.fills
                    .iter()
                    .any(|fill| fill.color == themed.selection && fill.rect.w > 0.0),
                "选区必须使用主题 Style::selection"
            );
            assert!(
                rec.fills.iter().any(|fill| {
                    fill.color == themed.caret && (fill.rect.w - CARET_W).abs() < 0.01
                }),
                "光标必须使用主题 Style::caret"
            );

            let mut hint_input = TextInput::new("theme.input.hint").placeholder("hint");
            mount(&mut hint_input);
            let mut hint_rec = TokenRecorder::new(theme, 1.0);
            hint_input.render(&mut hint_rec);
            let hint = hint_rec
                .texts
                .iter()
                .find(|text| text.text == "hint")
                .expect("占位提示");
            assert_eq!(
                hint.fg,
                theme.muted_text_color(),
                "占位提示必须使用主题 muted 文字色"
            );
            assert_ne!(
                theme.muted_text_color(),
                themed.fg,
                "占位提示与正文必须保持层次"
            );
        }
    }

    #[test]
    fn preedit_underline_follows_custom_theme_caret_color() {
        let base = Theme::LIGHT;
        let mut custom = base.style(Role::TEXT_INPUT, State::Focused);
        custom.selection = Color::rgba(0.45, 0.55, 0.65, 0.5);
        custom.caret = Color::rgba(0.12, 0.34, 0.56, 1.0);
        let theme = base.with_role_style(Role::TEXT_INPUT, State::Focused, custom);

        let mut input = TextInput::new("theme.preedit");
        mount_focused(&mut input);
        input.buffer.set_selection(0, 0);
        let mut preedit = Composition::empty();
        assert!(preedit.set("ab", None, None));
        let mut event_ctx = ctx();
        assert_eq!(
            input.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let mut rec = TokenRecorder::new(theme, 1.0);
        input.render(&mut rec);
        assert!(
            rec.fills.iter().any(|fill| {
                fill.color == custom.caret
                    && (fill.rect.w - 16.0).abs() < 0.01
                    && (fill.rect.h - 1.5).abs() < 0.01
            }),
            "无属性 preedit 下划线必须使用当前主题的 caret 色：{:?}",
            rec.fills
        );
        assert!(
            rec.fills
                .iter()
                .all(|fill| fill.color != Color::rgba(0.55, 0.72, 1.0, 1.0)),
            "不得回退旧的硬编码 preedit 下划线色"
        );
    }

    #[test]
    fn explicit_text_input_style_overrides_theme_foreground() {
        let explicit = Color::rgba(0.8, 0.2, 0.1, 1.0);
        let mut input = TextInput::new("theme.input.explicit")
            .with_text("ab")
            .style(TextStyle::fg(explicit));
        mount_focused(&mut input);
        let mut rec = TokenRecorder::new(Theme::LIGHT, 1.0);
        input.render(&mut rec);
        let body = rec
            .texts
            .iter()
            .find(|text| text.text == "ab")
            .expect("正文");
        assert_eq!(body.fg, explicit, "显式 .style(...) 前景色必须优先于主题");
    }
}
