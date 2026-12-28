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

use std::ops::Range;
use std::time::Duration;

use web_time::Instant;

use y901_ui::text::TextBuffer;
use y901_ui::text_bidi::{shape_line_runs_outcome, ShapingFailure};
use y901_ui::theme::ThemeTokens;
use y901_ui::typography::TypographyMetrics;
use y901_ui::{
    cluster_boundaries, rectangular_selection_rects, BidiParagraph, Color, Command, Composition,
    Constraints, Dimension, DocumentSelection, Edges, EventCtx, EventResult, FlexItem,
    FontGeneration, Json, Key, LaidOutText, LineBox, Modifiers, Pos, Rect, RectangularSelection,
    RenderCtx, Role, Semantics, ShapedLineLayout, Size, State, TextCaret, TextDirection, TextEdit,
    TextGlyph, TextMetrics, TextRun, TextStoreCapabilities, TextStoreRevision, TextStoreSnapshot,
    TextStyle, TypographyStyle, UiEvent, VisualCaretStop, Widget, DEFAULT_DOUBLE_CLICK_WINDOW,
};

use crate::text_input::{
    ime_surrounding_window, merge_visual_spans, paint_preedit_composition, preedit_after_x,
    preedit_cursor_x_in_shape, preedit_origin_x, selection_spans_from_carets,
    selection_spans_from_shaped_layout, selection_spans_with_metrics, shape_visual_text,
    visual_line_approx, visual_line_approx_in_bidi, Clipboard, NullClipboard, PreeditMetricsCache,
    VisualLineShape,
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
    /// 已完成定位的字形；矩形选区用它把边界扩展到完整 shaping 簇，
    /// 避免把连字切成两半。逐字符近似路径为空。
    glyphs: Vec<TextGlyph>,
    /// 塑造与绘制共用的基础方向。
    direction: TextDirection,
    /// 段落级 Bidi 解析后、相对本可视行起点的视觉 run。
    runs: Vec<TextRun>,
    /// 含字面 `\t` 的行按制表符拆分后的真实 shaped 分段。
    ///
    /// 这些分段按逻辑列从左到右依次落在各自制表位上；每个分段内部仍使用
    /// 完整的段落级 Bidi 解析与 shaping，因此 Tab 不再把整行降级为逐字符
    /// cell 路径。
    segments: Vec<LineSegmentShape>,
    /// 本行内每个字面制表符占据的视觉间隙。
    tabs: Vec<LineTabStop>,
}

/// 制表符分隔的一段 shaped 文本。
#[derive(Clone, Debug)]
struct LineSegmentShape {
    /// 相对可视行起点的字节区间。
    range: Range<usize>,
    /// 分段左缘相对可视行起点的 X。
    x: f32,
    /// 分段 shaped 推进宽度。
    width: f32,
    /// 分段的 shaped 光标与字形；偏移/坐标均相对本分段。
    layout: ShapedLineLayout,
    /// 分段的视觉停靠点；偏移/坐标均相对本分段。
    visual_carets: Vec<VisualCaretStop>,
    direction: TextDirection,
    /// 分段内视觉 run；区间相对本分段。
    runs: Vec<TextRun>,
}

/// 一个制表符的视觉跨度；`x0` 为跳转前，`x1` 为跳转后。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LineTabStop {
    /// 制表符在可视行内的字节偏移。
    offset: usize,
    x0: f32,
    x1: f32,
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
            glyphs: Vec::new(),
            direction: TextDirection::Auto,
            runs: Vec::new(),
            segments: Vec::new(),
            tabs: Vec::new(),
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
            glyphs: shape.glyphs,
            direction,
            runs,
            segments: Vec::new(),
            tabs: Vec::new(),
        }
    }

    fn from_visual(shape: VisualLineShape) -> Self {
        let mut visual_carets = shape.visual_carets;
        sort_visual_carets(&mut visual_carets);
        Self {
            width: shape.width,
            carets: shape.carets,
            visual_carets,
            glyphs: Vec::new(),
            direction: shape.direction,
            runs: shape.runs,
            segments: Vec::new(),
            tabs: Vec::new(),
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

fn finite_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// 将 `text[line]` 按字面制表符拆成连续分段；即使相邻制表符也会产生空段。
fn split_tab_ranges(text: &str, line: &Range<usize>) -> Vec<Range<usize>> {
    let mut start = line.start.min(text.len());
    let mut end = line.end.min(text.len()).max(start);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut ranges = Vec::new();
    let mut segment_start = start;
    for (relative, ch) in text[start..end].char_indices() {
        if ch == '\t' {
            let tab = start + relative;
            ranges.push(segment_start..tab);
            segment_start = tab + 1;
        }
    }
    ranges.push(segment_start..end);
    ranges
}

fn next_tab_stop(pen: f32, cell_w: f32, tab_width: usize) -> f32 {
    let stop = (tab_width.max(1) as f32 * cell_w).max(1.0);
    let pen = finite_extent(pen);
    (pen / stop).floor() * stop + stop
}

fn segment_run_span(segment: &LineSegmentShape) -> usize {
    let visual_runs = segment
        .visual_carets
        .iter()
        .map(|stop| stop.run_index.saturating_add(1))
        .max()
        .unwrap_or(0);
    segment.runs.len().max(visual_runs).max(1)
}

/// 把按 tab 拆分的逻辑分段装配成一条完整可视行。
///
/// 每个非空分段内部保持 shaped/Bidi 视觉顺序；分段之间由制表符按当前
/// 像素位置推进到下一个 `tab_width × cell_w` 整数倍。`carets` 按逻辑
/// 偏移去重，`visual_carets` 则保留 run/制表符边界上的双重落点。
fn assemble_tabbed_line(
    line_len: usize,
    direction: TextDirection,
    parts: Vec<LineSegmentShape>,
    cell_w: f32,
    tab_width: usize,
) -> LineShape {
    let part_count = parts.len();
    if part_count == 0 {
        return LineShape {
            carets: vec![TextCaret { offset: 0, x: 0.0 }],
            visual_carets: vec![VisualCaretStop {
                caret: TextCaret { offset: 0, x: 0.0 },
                run_index: 0,
            }],
            direction,
            ..LineShape::default()
        };
    }

    let mut pen = 0.0f32;
    let mut run_cursor = 0usize;
    let mut carets = Vec::new();
    let mut visual_carets = Vec::new();
    let mut glyphs = Vec::new();
    let mut runs = Vec::new();
    let mut segments = Vec::new();
    let mut tabs = Vec::new();

    for (index, mut part) in parts.into_iter().enumerate() {
        let segment_start = part.range.start;
        let segment_end = part.range.end;
        part.x = pen;

        if !part.range.is_empty() {
            part.width = finite_extent(part.width);
            let segment_x = pen;
            for caret in &part.layout.carets {
                carets.push(TextCaret {
                    offset: segment_start.saturating_add(caret.offset),
                    x: segment_x + finite_extent(caret.x),
                });
            }
            let run_span = segment_run_span(&part);
            for stop in &part.visual_carets {
                visual_carets.push(VisualCaretStop {
                    caret: TextCaret {
                        offset: segment_start.saturating_add(stop.caret.offset),
                        x: segment_x + finite_extent(stop.caret.x),
                    },
                    run_index: run_cursor.saturating_add(stop.run_index),
                });
            }
            for glyph in &part.layout.glyphs {
                glyphs.push(TextGlyph {
                    offset: segment_start.saturating_add(glyph.offset),
                    x: segment_x + finite_extent(glyph.x),
                    ..*glyph
                });
            }
            for run in &part.runs {
                runs.push(TextRun {
                    range: segment_start.saturating_add(run.range.start)
                        ..segment_start.saturating_add(run.range.end),
                    direction: run.direction,
                });
            }
            run_cursor = run_cursor.saturating_add(run_span);
            pen += part.width;
            segments.push(part);
        } else {
            carets.push(TextCaret {
                offset: segment_end,
                x: pen,
            });
        }

        if index + 1 < part_count {
            let tab_offset = segment_end;
            let x0 = pen;
            let x1 = next_tab_stop(pen, cell_w, tab_width);
            let tab_run = run_cursor;
            run_cursor = run_cursor.saturating_add(1);
            tabs.push(LineTabStop {
                offset: tab_offset,
                x0,
                x1,
            });
            visual_carets.push(VisualCaretStop {
                caret: TextCaret {
                    offset: tab_offset,
                    x: x0,
                },
                run_index: tab_run,
            });
            visual_carets.push(VisualCaretStop {
                caret: TextCaret {
                    offset: tab_offset.saturating_add(1),
                    x: x1,
                },
                run_index: tab_run,
            });
            pen = x1;
            carets.push(TextCaret {
                offset: tab_offset.saturating_add(1),
                x: pen,
            });
        }
    }

    if carets.is_empty() {
        carets.push(TextCaret {
            offset: line_len,
            x: pen,
        });
    }
    carets.sort_by(|left, right| {
        left.offset
            .cmp(&right.offset)
            .then_with(|| left.x.total_cmp(&right.x))
    });
    carets.dedup_by_key(|caret| caret.offset);
    sort_visual_carets(&mut visual_carets);
    if visual_carets.is_empty() {
        for caret in &carets {
            visual_carets.push(VisualCaretStop {
                caret: *caret,
                run_index: 0,
            });
        }
        sort_visual_carets(&mut visual_carets);
    }

    LineShape {
        width: finite_extent(pen),
        carets,
        visual_carets,
        glyphs,
        direction,
        runs,
        segments,
        tabs,
    }
}

/// 对含字面制表符的逻辑行执行真实 shaping。
///
/// 返回 `Ok(None)` 表示当前度量后端不支持 shaped 契约，调用方应保留既有
/// 逐字符 cell 制表位路径；`Err` 表示已经启用的 shaping 发生结构失败，必须
/// fail closed，禁止静默降级。
fn shape_tabbed_line<M: TextMetrics + ?Sized>(
    metrics: &M,
    paragraph: &str,
    bidi: &BidiParagraph<'_>,
    line: Range<usize>,
    style: &TextStyle,
    cell_w: f32,
    tab_width: usize,
) -> Result<Option<LineShape>, ShapingFailure> {
    let pieces = split_tab_ranges(paragraph, &line);
    let direction = bidi.direction();
    let mut parts = Vec::with_capacity(pieces.len());

    for absolute in &pieces {
        let relative =
            absolute.start.saturating_sub(line.start)..absolute.end.saturating_sub(line.start);
        if absolute.is_empty() {
            parts.push(LineSegmentShape {
                range: relative,
                x: 0.0,
                width: 0.0,
                layout: ShapedLineLayout::default(),
                visual_carets: Vec::new(),
                direction,
                runs: Vec::new(),
            });
            continue;
        }

        let text = &paragraph[absolute.clone()];
        let runs = bidi.runs_for_line(absolute.clone());
        let (layout, visual_carets) = match shape_line_runs_outcome(metrics, text, style, &runs) {
            Ok(Some(shape)) => shape,
            Err(failure) => return Err(failure),
            Ok(None) => {
                let Some(layout) = metrics
                    .shaped_line_full_directional(text, style, direction)
                    .or_else(|| metrics.shaped_line_full(text, style))
                    .or_else(|| {
                        metrics
                            .shaped_line(text, style)
                            .map(|shape| ShapedLineLayout {
                                width: shape.width,
                                carets: shape.carets,
                                glyphs: Vec::new(),
                            })
                    })
                else {
                    return Ok(None);
                };
                if layout.carets.is_empty() {
                    return Ok(None);
                }
                let visual_carets = layout
                    .carets
                    .iter()
                    .copied()
                    .map(|caret| VisualCaretStop {
                        caret,
                        run_index: 0,
                    })
                    .collect();
                (layout, visual_carets)
            }
        };
        if layout.carets.is_empty() {
            return Ok(None);
        }
        parts.push(LineSegmentShape {
            range: relative,
            x: 0.0,
            width: finite_extent(layout.width),
            layout,
            visual_carets,
            direction,
            runs,
        });
    }

    Ok(Some(assemble_tabbed_line(
        line.end.saturating_sub(line.start),
        direction,
        parts,
        cell_w,
        tab_width,
    )))
}

/// 事件阶段的制表符行近似：与真实 shaped 路径使用同一组 tab 分段和
/// 制表位装配规则，只把分段内部字宽替换为缓存字宽。
fn approximate_tabbed_line(
    paragraph: &str,
    bidi: &BidiParagraph<'_>,
    line: Range<usize>,
    cell_w: f32,
    tab_width: usize,
    mut width_of: impl FnMut(char) -> f32,
) -> LineShape {
    let pieces = split_tab_ranges(paragraph, &line);
    let base_direction = bidi.direction();
    let mut parts = Vec::with_capacity(pieces.len());
    for absolute in &pieces {
        let relative =
            absolute.start.saturating_sub(line.start)..absolute.end.saturating_sub(line.start);
        if absolute.is_empty() {
            parts.push(LineSegmentShape {
                range: relative,
                x: 0.0,
                width: 0.0,
                layout: ShapedLineLayout::default(),
                visual_carets: Vec::new(),
                direction: base_direction,
                runs: Vec::new(),
            });
            continue;
        }
        let visual = visual_line_approx_in_bidi(bidi, paragraph, absolute.clone(), &mut width_of);
        let layout = ShapedLineLayout {
            width: visual.width,
            carets: visual.carets,
            glyphs: Vec::new(),
        };
        parts.push(LineSegmentShape {
            range: relative,
            x: 0.0,
            width: finite_extent(layout.width),
            layout,
            visual_carets: visual.visual_carets,
            direction: visual.direction,
            runs: visual.runs,
        });
    }
    assemble_tabbed_line(
        line.end.saturating_sub(line.start),
        base_direction,
        parts,
        cell_w,
        tab_width,
    )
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
    /// 事件路径拿不到主题，但点击命中、光标与 IME 几何必须和绘制内框同源。
    theme_tokens: ThemeTokens,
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
    /// 软换行策略：`Word`（默认）按 UAX #14 词边界，`Character` 只在
    /// 字素簇边界硬切，`NoWrap` 等价于关闭软换行。
    wrap_mode: y901_ui::WrapMode,
    /// 当前最长逻辑行的宽度（物理像素），用于钳制水平滚动。
    max_line_w: f32,
    focused: bool,
    /// 焦点环是否可见（`:focus-visible`）：指针点击聚焦为 false，键盘/程序化聚焦为 true。
    focus_visible: bool,
    disabled: bool,
    caret_visible: bool,
    last_blink: Instant,
    preedit: Composition,
    /// 最近一次真实渲染的 preedit 度量；不回写正文布局表。
    preedit_metrics: Option<PreeditMetricsCache>,
    clipboard: Box<dyn Clipboard>,
    version: u64,
    /// IME surrounding-text 快照修订号；已提交正文或选区变化时递增，瞬时 preedit 不推进。
    text_store_revision: TextStoreRevision,
    dragging: bool,
    /// 本控件是否发起并仍持有指针捕获（与 `TextInput` 同口径）。
    capture_owned: bool,
    /// 行号槽拖拽锚点：`(逻辑行首, 含行尾换行符的逻辑行尾)`。
    ///
    /// 与正文拖拽分开存：一旦从行号槽开始拖拽，指针即使进入正文区域
    /// 也仍按完整逻辑行扩选，不会退化成逐字符选区。
    gutter_anchor: Option<(usize, usize)>,
    /// Alt+拖拽产生的矩形选区（内容坐标：x 相对正文左缘、y 相对首行顶部，
    /// 均不含滚动偏移）。`None` 时使用 `TextBuffer` 的连续选区。
    ///
    /// 矩形选区可能对应多段不连续逻辑区间，`TextBuffer` 只能表达单个连续
    /// 选区；因此这里独立保存几何矩形，在复制/删除/替换时通过
    /// `rectangular_ranges` 临时换算成逻辑区间。坐标不含滚动偏移，
    /// 滚动时无需改写选区。
    rect_selection: Option<RectangularSelection>,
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
    /// 上次真实排版使用的 DPI / 字体代次；变化时必须重排。
    layout_scale: f32,
    layout_generation: Option<FontGeneration>,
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
            style_explicit: false,
            theme_fg: None,
            typography: None,
            padding: Edges::ZERO,
            padding_explicit: false,
            theme_tokens: ThemeTokens::DEFAULT,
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
            wrap_mode: y901_ui::WrapMode::Word,
            max_line_w: 0.0,
            focused: false,
            focus_visible: false,
            disabled: false,
            caret_visible: true,
            last_blink: Instant::now(),
            preedit: Composition::empty(),
            preedit_metrics: None,
            clipboard: Box::new(NullClipboard),
            version: 0,
            text_store_revision: TextStoreRevision::new(0),
            dragging: false,
            capture_owned: false,
            gutter_anchor: None,
            rect_selection: None,
            goal_x: None,
            last_click: None,
            double_click_window: DEFAULT_DOUBLE_CLICK_WINDOW,
            double_click_window_explicit: false,
            placeholder: None,
            rows: DEFAULT_ROWS,
            needs_relayout: true,
            inner_w_last: 0.0,
            layout_scale: 0.0,
            layout_generation: None,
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
        self.rect_selection = None;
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

    /// 设置软换行策略（默认 [`y901_ui::WrapMode::Word`]）。
    ///
    /// `Character` 只在字素簇边界断行（适合代码、URL 与窄列）；
    /// `NoWrap` 等价于 [`TextArea::wrap`]`(false)`，保留显式换行。
    /// 只在软换行开启时生效；切换后调用方仍需 `invalidate(id)`。
    pub fn wrap_mode(mut self, mode: y901_ui::WrapMode) -> Self {
        self.wrap_mode = mode;
        self.needs_relayout = true;
        self
    }

    /// 运行时切换软换行策略。
    pub fn set_wrap_mode(&mut self, mode: y901_ui::WrapMode) {
        if self.wrap_mode == mode {
            return;
        }
        self.wrap_mode = mode;
        self.rect_selection = None;
        self.touch();
    }

    /// 运行时切换软换行。调用方仍需 `invalidate(id)`。
    pub fn set_wrap(&mut self, on: bool) {
        if self.wrap == on {
            return;
        }
        self.wrap = on;
        self.scroll_x = 0.0;
        self.rect_selection = None;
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
        // 行末 caret 自身占 CARET_W；只按文本右缘做上限会把 caret 整个或
        // 一半裁到正文裁剪框外（与 `TextInput::ensure_caret_visible` 同口径）。
        (self.max_line_w + CARET_W - self.viewport_text_w()).max(0.0)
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
        let mut column = 0usize;
        for ch in self.buffer.text()[start..cursor].chars() {
            column = cell_column_span(ch, column, self.tab_width, false);
        }
        column
    }

    /// `Tab`：插到下一个制表位（不足一个制表位也补齐）。
    fn indent(&mut self) -> bool {
        if let Some((start, end)) = self.buffer.selection() {
            // 有选区时只能走行缩进；选区仅覆盖段落分隔符（例如只选中 "\n"）时
            // 没有可缩进的行，必须保持文本不变，不能落回单点插入把换行替换成空格。
            return self.indent_selected_lines(start, end).unwrap_or(false);
        }
        let col = self.caret_column();
        let n = self.tab_width - (col % self.tab_width);
        let changed = self.buffer.insert_str(&" ".repeat(n));
        if changed {
            self.touch_text();
        }
        changed
    }

    /// `Shift+Tab`：删掉光标前最多一个制表位的缩进。
    ///
    /// 行首是**字面制表符**时整颗删掉（与多行版本的规则一致）；否则只吃空格。
    /// 不吃别的字符：缩进操作不能意外删掉正文。
    fn outdent(&mut self) -> bool {
        if let Some((start, end)) = self.buffer.selection() {
            return self.outdent_selected_lines(start, end);
        }
        let cursor = self.buffer.cursor();
        if cursor == 0 {
            return false;
        }
        let start = self.buffer.line_start(cursor);
        let text = self.buffer.text();
        let mut remove = 0usize;
        let mut idx = cursor;
        while idx > start && remove < self.tab_width {
            let (i, ch) = text[..idx].char_indices().next_back().unwrap();
            if ch == '\t' {
                // 一颗制表符就是一级缩进，直接整颗吃掉。
                idx = i;
                remove += 1;
                break;
            }
            if ch != ' ' {
                break;
            }
            idx = i;
            remove += 1;
        }
        if remove == 0 {
            return false;
        }
        let text = self.buffer.text();
        let mut new_text = String::with_capacity(text.len() - remove);
        new_text.push_str(&text[..idx]);
        new_text.push_str(&text[cursor..]);
        let changed = self.buffer.replace_text(new_text, idx, idx);
        if changed {
            self.touch_text();
        }
        changed
    }

    /// 与选区相交的逻辑行范围（行内容不含段落分隔符）。
    fn selected_line_ranges(&self, start: usize, end: usize) -> Vec<std::ops::Range<usize>> {
        let text = self.buffer.text();
        y901_ui::paragraph_ranges(text)
            .into_iter()
            .filter(|range| range.start < end && (range.end > start || range.start >= start))
            .collect()
    }

    /// 多行选区 `Tab`：给每条被选中的逻辑行加一个制表位缩进，整体只记一步撤销。
    fn indent_selected_lines(&mut self, start: usize, end: usize) -> Option<bool> {
        let spaces = " ".repeat(self.tab_width);
        let ranges = self.selected_line_ranges(start, end);
        if ranges.is_empty() {
            return None;
        }
        let offsets: Vec<usize> = ranges.iter().map(|range| range.start).collect();
        let text = self.buffer.text();
        let mut new_text = String::with_capacity(text.len() + offsets.len() * spaces.len());
        let mut copied = 0;
        for &offset in &offsets {
            new_text.push_str(&text[copied..offset]);
            new_text.push_str(&spaces);
            copied = offset;
        }
        new_text.push_str(&text[copied..]);

        let shift = |pos: usize| -> usize {
            let count = offsets.iter().filter(|&&offset| offset < pos).count();
            pos + count * spaces.len()
        };
        let new_start = shift(start);
        let new_end = shift(end);
        let (anchor, cursor) = if self.buffer.anchor() <= self.buffer.cursor() {
            (new_start, new_end)
        } else {
            (new_end, new_start)
        };
        let changed = self.buffer.replace_text(new_text, anchor, cursor);
        if changed {
            self.touch_text();
        }
        Some(changed)
    }

    /// 多行选区 `Shift+Tab`：每条被选中的逻辑行移除最多一个制表位的行首缩进。
    fn outdent_selected_lines(&mut self, start: usize, end: usize) -> bool {
        let ranges = self.selected_line_ranges(start, end);
        if ranges.is_empty() {
            return false;
        }
        let text = self.buffer.text().to_string();
        let mut removals: Vec<(usize, usize)> = Vec::new();
        for range in ranges {
            let tail = &text[range.start..range.end];
            if let Some(first) = tail.chars().next() {
                if first == '\t' {
                    removals.push((range.start, 1));
                    continue;
                }
            }
            let count = tail
                .bytes()
                .take(self.tab_width)
                .take_while(|byte| *byte == b' ')
                .count();
            if count > 0 {
                removals.push((range.start, count));
            }
        }
        if removals.is_empty() {
            return false;
        }
        let mut new_text = String::with_capacity(text.len());
        let mut copied = 0;
        for &(offset, count) in &removals {
            new_text.push_str(&text[copied..offset]);
            copied = offset + count;
        }
        new_text.push_str(&text[copied..]);

        let map = |pos: usize| -> usize {
            let removed: usize = removals
                .iter()
                .map(|&(offset, count)| count.min(pos.saturating_sub(offset)))
                .sum();
            pos.saturating_sub(removed)
        };
        let new_start = map(start);
        let new_end = map(end);
        let (anchor, cursor) = if self.buffer.anchor() <= self.buffer.cursor() {
            (new_start, new_end)
        } else {
            (new_end, new_start)
        };
        let changed = self.buffer.replace_text(new_text, anchor, cursor);
        if changed {
            self.touch_text();
        }
        changed
    }

    /// 设置初始文本，光标落在末尾。
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.buffer = TextBuffer::from_text(text);
        self.version += 1;
        self.bump_text_store_revision();
        self
    }

    /// 覆盖文本样式（前景/字号等）。
    pub fn style(mut self, style: TextStyle) -> Self {
        self.style = style;
        self.style_explicit = true;
        self
    }

    /// 设置完整 Typography 样式（font family / weight / style / fallback /
    /// language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，度量、shaping、光标/选区、
    /// IME 预编辑与绘制都绑定到该样式的字体轴；前景色、背景色与装饰仍来自
    /// [`TextArea::style`]。与 [`TextLabel::typography`](crate::TextLabel::typography)
    /// 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self.needs_relayout = true;
        self.cached_relayout = false;
        self
    }

    /// 显式设置内边距，优先于主题控件令牌。
    ///
    /// **单位是 DIP**，实际值乘 `metrics.scale()`，与 `TextInput`/`Flex` 同口径。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self.padding_explicit = true;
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
        self.rect_selection = None;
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

    /// 只在本控件确实持有捕获时请求释放。
    fn release_own_capture(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.capture_owned {
            return false;
        }
        self.capture_owned = false;
        ctx.release_pointer_capture();
        true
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

    /// 当前只读文本存储修订号。
    ///
    /// 已提交正文、可线性表达的正文选区或矩形选区存在状态变化时递增；瞬时
    /// preedit 生命周期、纯滚动、DPI 与光标闪烁不推进。矩形选区存在时快照会 fail closed。
    pub fn text_store_revision(&self) -> TextStoreRevision {
        self.text_store_revision
    }

    /// 截取一个经校验的只读 IME surrounding-text 快照。
    ///
    /// `window` 是完整正文中的 UTF-8 字节半开区间，两端必须落在字素簇边界；
    /// 正文选区必须完整落在窗口内。密码模式、活动 IME 组合态、矩形选区、
    /// 禁用状态及非法窗口一律 fail closed 返回 `None`。
    pub fn text_store_snapshot(
        &self,
        window: Range<usize>,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        if self.password || self.disabled || self.rect_selection.is_some() {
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
        self.preedit.text()
    }

    /// 每次编辑 +1（供增量语义推送感知变化）。
    fn touch(&mut self) {
        self.version = self.version.wrapping_add(1);
        self.bump_text_store_revision();
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.goal_x = None;
        self.visual_caret_hint = None;
        self.needs_relayout = true;
    }

    fn bump_text_store_revision(&mut self) {
        self.text_store_revision = self.text_store_revision.next();
    }

    /// 事件处理期间会被已提交正文、线性选区或矩形选区改变的最小状态。
    ///
    /// 瞬时 preedit 生命周期不推进已提交修订号；平台在组合前捕获的快照在
    /// 组合期间仍可校验，活动组合态的新快照查询仍保持 fail closed。
    fn text_store_signature(&self) -> (u64, usize, usize, bool) {
        (
            self.text_epoch,
            self.buffer.anchor(),
            self.buffer.cursor(),
            self.rect_selection.is_some(),
        )
    }

    /// 文本真的被编辑时调用：常规脏标记 + 变更计数。
    fn touch_text(&mut self) {
        self.rect_selection = None;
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

    /// 实际内边距（DIP → 物理像素）。
    fn padding_scaled(&self, scale: f32) -> Edges {
        let padding = self.padding_dip();
        Edges {
            left: padding.left * scale,
            top: padding.top * scale,
            right: padding.right * scale,
            bottom: padding.bottom * scale,
        }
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

    // ---------- 排版 ----------

    /// 按当前 `inner_w` 做软换行，重建 `lines`。
    ///
    /// 规则：
    /// - 先按 Unicode 段落分隔符切**逻辑行**，再在逻辑行内按宽度切**可视行**；
    /// - 断行优先取最近一个空格之后（词边界），没有空格就硬断（与主流编辑器一致）；
    /// - 空逻辑行也占一条可视行（否则空行无法点进去）。
    fn relayout(&mut self, metrics: &dyn TextMetrics) {
        self.ui_scale = metrics.scale();
        self.layout_scale = metrics.scale();
        self.layout_generation = Some(metrics.font_generation());
        self.line_h = self.line_height_with(metrics).max(1.0);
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
        self.cell_w = metrics.measure_text("M", &style).w.max(1.0);
        self.wide_w = metrics.measure_text("中", &style).w.max(self.cell_w);
        self.mask_w = metrics.measure_text("*", &style).w.max(1.0);
        self.relayout_metrics(metrics, style);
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
            if is_zero_width_mark(ch) || ch == '\u{00AD}' {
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
    fn relayout_metrics(&mut self, metrics: &dyn TextMetrics, style: TextStyle) {
        let password = self.password;
        let mask_w = self.mask_w;
        let wrap = self.wrap && self.wrap_mode != y901_ui::WrapMode::NoWrap;
        let word_wrap = self.wrap_mode == y901_ui::WrapMode::Word;
        let mut lines = std::mem::take(&mut self.lines);
        lines.clear();
        let mut shapes = std::mem::take(&mut self.line_shapes);
        shapes.clear();
        let text = self.buffer.text();
        let gutter_w = self.gutter_width_for(text);
        let width = (self.inner_w - gutter_w).max(1.0);
        let mut max_line_w = 0.0f32;
        let mut cell_wrap = CellWrapContext::new(
            width,
            wrap,
            word_wrap,
            password,
            mask_w,
            self.cell_w,
            self.tab_width,
        );
        let mut width_of = |ch| TextBuffer::char_width(ch, metrics, &style);
        let cell_w = self.cell_w;
        let tab_width = self.tab_width;

        for (logical_index, logical_range) in
            y901_ui::paragraph_ranges(text).into_iter().enumerate()
        {
            let logical_number = logical_index + 1;
            let logical_start = logical_range.start;
            let logical = &text[logical_range];
            // 含字面制表符的行按 tab 拆成 shaped 分段，再在分段之间执行
            // 像素空间制表位推进；旧 shaping 后端不支持时仍回退到 cell 路径。
            if !password && !logical.contains('\t') {
                let bidi = BidiParagraph::new(logical, TextDirection::Auto);
                let direction = bidi.direction();
                let full_runs = bidi.runs_for_line(0..logical.len());
                let full = match shape_line_runs_outcome(metrics, logical, &style, &full_runs) {
                    Ok(Some((layout, _))) => Some(layout),
                    Ok(None) => None,
                    Err(ShapingFailure) => {
                        self.finish_shaping_failure(lines, shapes, gutter_w);
                        return;
                    }
                };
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
                    let hyphen_w = metrics.measure_text("-", &style).w.max(0.0);
                    let shaping_failure = std::cell::Cell::new(false);
                    let measure_candidate = |start: usize, end: usize| {
                        let candidate = &logical[start..end];
                        let measured = if let Some(width) = prefix_measure.prefix_width(start, end)
                        {
                            Some(width)
                        } else {
                            let runs = bidi.runs_for_line(start..end);
                            match shape_line_runs_outcome(metrics, candidate, &style, &runs) {
                                Ok(Some((line, _))) => {
                                    Some(line.width).filter(|width| width.is_finite())
                                }
                                Err(ShapingFailure) => {
                                    shaping_failure.set(true);
                                    None
                                }
                                Ok(None) => match metrics
                                    .shaped_line_full_directional(candidate, &style, direction)
                                {
                                    Some(line) => {
                                        Some(line.width).filter(|width| width.is_finite())
                                    }
                                    None if metrics.shaping_fail_closed() => {
                                        shaping_failure.set(true);
                                        None
                                    }
                                    None => metrics
                                        .shaped_line(candidate, &style)
                                        .map(|line| line.width)
                                        .filter(|width| width.is_finite()),
                                },
                            }
                        }
                        .unwrap_or_else(|| metrics.measure_text(candidate, &style).w);
                        let extra = if password {
                            0.0
                        } else {
                            soft_hyphen_extra_width(logical, start, end, hyphen_w)
                        };
                        if measured.is_finite() {
                            measured.max(0.0) + extra
                        } else {
                            extra
                        }
                    };
                    let ranges =
                        shaped_wrap_ranges(logical, width, wrap, word_wrap, measure_candidate);
                    if shaping_failure.get() {
                        self.finish_shaping_failure(lines, shapes, gutter_w);
                        return;
                    }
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
                        } else {
                            match shape_line_runs_outcome(metrics, segment, &style, &runs) {
                                Ok(Some((layout, _))) => {
                                    LineShape::from_full(layout, direction, runs)
                                }
                                Ok(None) => metrics
                                    .shaped_line(segment, &style)
                                    .map(LineShape::from_metrics)
                                    .unwrap_or_default(),
                                Err(ShapingFailure) => {
                                    self.finish_shaping_failure(lines, shapes, gutter_w);
                                    return;
                                }
                            }
                        };
                        if has_visual_caret_order(&shape) && !shape.runs.is_empty() {
                            match shape_line_runs_outcome(metrics, segment, &style, &shape.runs) {
                                Ok(Some((_, stops))) => {
                                    shape.visual_carets = stops;
                                    sort_visual_carets(&mut shape.visual_carets);
                                }
                                Ok(None) => {}
                                Err(ShapingFailure) => {
                                    self.finish_shaping_failure(lines, shapes, gutter_w);
                                    return;
                                }
                            }
                        }
                        let segment_w = if shape.carets.is_empty() {
                            metrics.measure_text(segment, &style).w
                        } else {
                            shape.width
                        };
                        let extra = if password {
                            0.0
                        } else {
                            soft_hyphen_extra_width(logical, range.start, range.end, hyphen_w)
                        };
                        max_line_w = max_line_w.max(segment_w + extra);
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
            } else if !password {
                let bidi = BidiParagraph::new(logical, TextDirection::Auto);
                let full = match shape_tabbed_line(
                    metrics,
                    logical,
                    &bidi,
                    0..logical.len(),
                    &style,
                    cell_w,
                    tab_width,
                ) {
                    Ok(Some(shape)) => Some(shape),
                    Ok(None) => None,
                    Err(ShapingFailure) => {
                        self.finish_shaping_failure(lines, shapes, gutter_w);
                        return;
                    }
                };
                if let Some(full) = full {
                    let hyphen_w = metrics.measure_text("-", &style).w.max(0.0);
                    let shaping_failure = std::cell::Cell::new(false);
                    let measure_candidate = |start: usize, end: usize| {
                        if shaping_failure.get() {
                            return 0.0;
                        }
                        let measured = match shape_tabbed_line(
                            metrics,
                            logical,
                            &bidi,
                            start..end,
                            &style,
                            cell_w,
                            tab_width,
                        ) {
                            Ok(Some(shape)) => shape.width,
                            Ok(None) => {
                                let mut width_of = |ch| TextBuffer::char_width(ch, metrics, &style);
                                approximate_tabbed_line(
                                    logical,
                                    &bidi,
                                    start..end,
                                    cell_w,
                                    tab_width,
                                    &mut width_of,
                                )
                                .width
                            }
                            Err(ShapingFailure) => {
                                shaping_failure.set(true);
                                0.0
                            }
                        };
                        let extra = soft_hyphen_extra_width(logical, start, end, hyphen_w);
                        if measured.is_finite() {
                            measured.max(0.0) + extra
                        } else {
                            extra
                        }
                    };
                    let ranges =
                        shaped_wrap_ranges(logical, width, wrap, word_wrap, measure_candidate);
                    if shaping_failure.get() {
                        self.finish_shaping_failure(lines, shapes, gutter_w);
                        return;
                    }
                    let mut first_segment = true;
                    for range in ranges {
                        let shape = if range.start == 0 && range.end == logical.len() {
                            Some(full.clone())
                        } else {
                            match shape_tabbed_line(
                                metrics,
                                logical,
                                &bidi,
                                range.clone(),
                                &style,
                                cell_w,
                                tab_width,
                            ) {
                                Ok(Some(shape)) => Some(shape),
                                Ok(None) => {
                                    let mut width_of =
                                        |ch| TextBuffer::char_width(ch, metrics, &style);
                                    Some(approximate_tabbed_line(
                                        logical,
                                        &bidi,
                                        range.clone(),
                                        cell_w,
                                        tab_width,
                                        &mut width_of,
                                    ))
                                }
                                Err(ShapingFailure) => {
                                    self.finish_shaping_failure(lines, shapes, gutter_w);
                                    return;
                                }
                            }
                        };
                        let segment = &logical[range.clone()];
                        let segment_w = shape
                            .as_ref()
                            .map(|shape| shape.width)
                            .unwrap_or_else(|| metrics.measure_text(segment, &style).w);
                        let extra =
                            soft_hyphen_extra_width(logical, range.start, range.end, hyphen_w);
                        max_line_w = max_line_w.max(segment_w + extra);
                        lines.push(VisLine {
                            start: logical_start + range.start,
                            end: logical_start + range.end,
                            number: first_segment.then_some(logical_number),
                        });
                        shapes.push(shape.filter(|shape| !shape.carets.is_empty()));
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
        let wrap = self.wrap && self.wrap_mode != y901_ui::WrapMode::NoWrap;
        let word_wrap = self.wrap_mode == y901_ui::WrapMode::Word;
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
        let mut cell_wrap = CellWrapContext::new(
            width,
            wrap,
            word_wrap,
            password,
            mask_w,
            self.cell_w,
            self.tab_width,
        );

        for (logical_index, logical_range) in
            y901_ui::paragraph_ranges(text).into_iter().enumerate()
        {
            let logical_number = logical_index + 1;
            let logical_start = logical_range.start;
            let logical = &text[logical_range];
            let bidi = (!password).then(|| BidiParagraph::new(logical, TextDirection::Auto));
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
                    let bidi = bidi.as_ref().expect("非密码路径必须已解析段落");
                    let shape = if logical.contains('\t') {
                        approximate_tabbed_line(
                            logical,
                            bidi,
                            range.clone(),
                            self.cell_w,
                            self.tab_width,
                            &mut width_of,
                        )
                    } else {
                        LineShape::from_visual(visual_line_approx_in_bidi(
                            bidi,
                            logical,
                            range.clone(),
                            &mut width_of,
                        ))
                    };
                    (!shape.carets.is_empty()).then_some(shape)
                });
                first_segment = false;
            }
            max_line_w = max_line_w.max(logical_w);
        }
        self.finish_relayout(lines, shapes, gutter_w, max_line_w);
    }

    /// 真实 Typography shaping 结构失败时的 fail-closed 布局。
    ///
    /// 保留一条空可视行供光标/滚动状态安全查询，但不保留任何文字范围、
    /// shaped caret 或近似几何，确保后续绘制不会把失败文本退回 cell 路径。
    fn finish_shaping_failure(
        &mut self,
        mut lines: Vec<VisLine>,
        mut shapes: Vec<Option<LineShape>>,
        gutter_w: f32,
    ) {
        lines.clear();
        shapes.clear();
        lines.push(VisLine {
            start: 0,
            end: 0,
            number: Some(1),
        });
        shapes.push(None);
        self.finish_relayout(lines, shapes, gutter_w, 0.0);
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
        // 纯重排（首次 render 校准、DPI/字体变化）不主动丢弃 Bidi 亲和性：
        // 提示中的 (byte, x) 会在绘制前对照新 `visual_carets`，仍匹配则保留，
        // 几何已变则自然失配回退。文本/显式光标编辑已在 `touch()` 中清除。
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

    /// 屏幕位置 → 矩形选区使用的内容坐标。
    ///
    /// x 相对正文左缘（已扣除内边距与行号槽），y 相对首行顶部；两者都不含
    /// 滚动偏移，因此滚动后同一矩形仍指向同一批文字。
    fn content_pos(&self, pos: Pos) -> Pos {
        let pad = self.padding_scaled(self.ui_scale);
        Pos::new(
            pos.x - (self.rect.x + pad.left + self.gutter_w) + self.scroll_x,
            pos.y - (self.rect.y + pad.top) + self.scroll_y,
        )
    }

    /// 把当前可视行表转换成 `LaidOutText`，供 `y901_ui` 的矩形选区几何
    /// 基础函数复用同一套停靠点/行盒契约。
    fn rectangular_layout_snapshot(&self) -> LaidOutText {
        let text = self.buffer.text();
        let mut lines = Vec::with_capacity(self.lines.len());
        for (index, line) in self.lines.iter().enumerate() {
            let range = self.line_range(line);
            let (width, carets, direction, runs) = if let Some(shape) =
                self.line_shapes.get(index).and_then(Option::as_ref)
            {
                (
                    shape.width.max(0.0),
                    shape.carets.clone(),
                    shape.direction,
                    shape.runs.clone(),
                )
            } else {
                let segment = &text[range.clone()];
                let boundaries = cluster_boundaries(segment);
                let mut carets = Vec::with_capacity(boundaries.len());
                let mut width = 0.0;
                let mut column = 0usize;
                for (boundary_index, &offset) in boundaries.iter().enumerate() {
                    carets.push(TextCaret { offset, x: width });
                    if let Some(&next) = boundaries.get(boundary_index + 1) {
                        for ch in segment[offset..next].chars() {
                            let (advance, next_column) = self.advance_in_line(ch, column, width);
                            width += advance;
                            column = next_column;
                        }
                    }
                }
                (width, carets, TextDirection::Auto, Vec::new())
            };
            lines.push(LineBox {
                start: range.start,
                end: range.end,
                top: index as f32 * self.line_h,
                width,
                height: self.line_h,
                baseline: self.line_h,
                carets,
                glyphs: Vec::new(),
                direction,
                runs,
            });
        }
        LaidOutText {
            lines,
            size: Size::new(self.max_line_w, self.lines.len() as f32 * self.line_h),
            max_width: self.inner_w,
            text_len: text.len(),
        }
    }

    /// 某条可视行的全部视觉停靠点（offset 相对该行起点）。
    ///
    /// 优先消费 shaped 行的 `visual_carets`：它保留 bidi run 边界上同一逻辑偏移
    /// 的两个视觉 X，这是矩形选区按视觉列切片时不可丢失的信息。没有 shaping
    /// 结果（事件阶段近似尚未建立或密码模式）时，按字素簇边界与缓存字宽合成
    /// 一套单 run 停靠点，保证命中与绘制仍使用同一套簇宽度。
    fn rectangular_visual_stops(&self, index: usize, range: &Range<usize>) -> Vec<VisualCaretStop> {
        if let Some(shape) = self.line_shapes.get(index).and_then(Option::as_ref) {
            if !shape.visual_carets.is_empty() {
                return shape.visual_carets.clone();
            }
            return shape
                .carets
                .iter()
                .copied()
                .map(|caret| VisualCaretStop {
                    caret,
                    run_index: 0,
                })
                .collect();
        }
        let text = self.buffer.text();
        let segment = &text[range.clone()];
        let boundaries = cluster_boundaries(segment);
        let mut stops = Vec::with_capacity(boundaries.len());
        let mut width = 0.0;
        let mut column = 0usize;
        for (boundary_index, &offset) in boundaries.iter().enumerate() {
            stops.push(VisualCaretStop {
                caret: TextCaret { offset, x: width },
                run_index: 0,
            });
            if let Some(&next) = boundaries.get(boundary_index + 1) {
                for ch in segment[offset..next].chars() {
                    let (advance, next_column) = self.advance_in_line(ch, column, width);
                    width += advance;
                    column = next_column;
                }
            }
        }
        stops
    }

    /// 当前矩形选区覆盖的逻辑字节区间（按逻辑顺序、彼此不重叠）。
    ///
    /// 与 `y901_ui::rectangular_selection_ranges` 的差别：这里直接消费控件内部的
    /// `visual_carets`（含 run 归属），因此 bidi run 边界上同一逻辑偏移的两个视觉
    /// 停靠点不会被“按 offset 去重”抹掉。切片按**视觉 run 内**相邻 X 列进行，
    /// 每个切片覆盖两列之间的全部逻辑偏移；候选边界再吸附到完整字素簇，绝不
    /// 切开组合记号、连字或 emoji ZWJ 序列。跨可视行的区间保持独立，供复制时
    /// 按逻辑行插入换行。
    fn rectangular_ranges(&self) -> Vec<Range<usize>> {
        let Some(selection) = self.rect_selection else {
            return Vec::new();
        };
        let bounds = selection.bounds();
        if bounds.w <= 0.0 || bounds.h <= 0.0 {
            return Vec::new();
        }
        let text = self.buffer.text();
        let mut out: Vec<Range<usize>> = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            let top = index as f32 * self.line_h;
            let bottom = top + self.line_h;
            if bounds.bottom() <= top || bounds.y >= bottom {
                continue;
            }
            let range = self.line_range(line);
            if range.start >= range.end {
                continue;
            }
            let segment = &text[range.clone()];
            let boundaries = cluster_boundaries(segment);
            let snap_start = |offset: usize| -> usize {
                boundaries
                    .iter()
                    .copied()
                    .take_while(|&boundary| boundary <= offset)
                    .last()
                    .unwrap_or(0)
            };
            let snap_end = |offset: usize| -> usize {
                boundaries
                    .iter()
                    .copied()
                    .find(|&boundary| boundary >= offset)
                    .unwrap_or(segment.len())
            };
            let stops = self.rectangular_visual_stops(index, &range);
            if stops.is_empty() {
                continue;
            }
            // shaping 簇（连字/复杂脚本重排）可能跨越多个字素；把候选边界再
            // 向外扩到完整字形簇，避免矩形选区只选中连字的一半。
            let mut shaping_starts: Vec<usize> = self
                .line_shapes
                .get(index)
                .and_then(Option::as_ref)
                .map(|shape| {
                    shape
                        .glyphs
                        .iter()
                        .map(|glyph| glyph.offset)
                        .filter(|&offset| offset < segment.len())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            shaping_starts.sort_unstable();
            shaping_starts.dedup();
            let expand_shaping_cluster = |mut start: usize, mut end: usize| {
                for (cluster_index, &cluster_start) in shaping_starts.iter().enumerate() {
                    let cluster_end = shaping_starts
                        .get(cluster_index + 1)
                        .copied()
                        .unwrap_or(segment.len());
                    if start > cluster_start && start < cluster_end {
                        start = cluster_start;
                    }
                    if end > cluster_start && end < cluster_end {
                        end = cluster_end;
                    }
                }
                (start, end)
            };
            // 按视觉 run 分组：同一 run 内 X 单调，跨 run 的同一 X 不能合并，
            // 否则会把两个方向的字素混进同一个切片。
            let mut by_run: Vec<(usize, Vec<VisualCaretStop>)> = Vec::new();
            for stop in stops {
                if !stop.caret.x.is_finite() || stop.caret.offset > segment.len() {
                    continue;
                }
                match by_run.iter_mut().find(|(run, _)| *run == stop.run_index) {
                    Some((_, list)) => list.push(stop),
                    None => by_run.push((stop.run_index, vec![stop])),
                }
            }
            let mut line_ranges: Vec<Range<usize>> = Vec::new();
            for (_, mut run_stops) in by_run {
                run_stops.sort_by(|a, b| a.caret.x.total_cmp(&b.caret.x));
                // 合并同一 X 的停靠点：连字/零宽簇会在同一位置给出多个逻辑偏移，
                // 它们必须作为一个整体列参与切片。
                let mut columns: Vec<(f32, usize, usize)> = Vec::new();
                for stop in run_stops {
                    let x = stop.caret.x;
                    let offset = stop.caret.offset;
                    match columns.last_mut() {
                        Some((last_x, min, max)) if (x - *last_x).abs() <= 0.01 => {
                            *min = (*min).min(offset);
                            *max = (*max).max(offset);
                        }
                        _ => columns.push((x, offset, offset)),
                    }
                }
                for pair in columns.windows(2) {
                    let (x0, a_min, a_max) = pair[0];
                    let (x1, b_min, b_max) = pair[1];
                    let (span_x0, span_x1) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
                    if span_x1 <= span_x0 {
                        continue;
                    }
                    if span_x1 <= bounds.x || span_x0 >= bounds.right() {
                        continue;
                    }
                    let start = snap_start(a_min.min(b_min));
                    let end = snap_end(a_max.max(b_max));
                    let (start, end) = expand_shaping_cluster(start, end);
                    let start = start.min(segment.len());
                    let end = end.min(segment.len());
                    if start < end
                        && segment.is_char_boundary(start)
                        && segment.is_char_boundary(end)
                    {
                        line_ranges.push(range.start + start..range.start + end);
                    }
                }
            }
            // 同一可视行内合并重叠/相邻区间；跨可视行保持独立。
            line_ranges.sort_by_key(|range| (range.start, range.end));
            let mut merged: Vec<Range<usize>> = Vec::with_capacity(line_ranges.len());
            for range in line_ranges {
                match merged.last_mut() {
                    Some(last) if range.start <= last.end => {
                        last.end = last.end.max(range.end);
                    }
                    _ => merged.push(range),
                }
            }
            out.extend(merged);
        }
        out.sort_by_key(|range| (range.start, range.end));
        out
    }

    /// 当前矩形选区可复制文本。
    ///
    /// 同一逻辑行内的多个不连续区间（包括软换行产生的续行）按逻辑顺序直接
    /// 拼接；只有跨越**逻辑行**时才插入一个换行符。用可视行下标判断会把软换行
    /// 误当成硬换行，复制出原文不存在的 `\n`。
    fn rectangular_selected_text(&self) -> Option<String> {
        let selection = self.rect_selection?;
        let bounds = selection.bounds();
        if bounds.w <= 0.0 || bounds.h <= 0.0 {
            return None;
        }
        let ranges = self.rectangular_ranges();
        let text = self.buffer.text();
        // 可视行 → 逻辑行：软换行续行沿用上一逻辑行。
        let mut logical_lines = Vec::with_capacity(self.lines.len());
        let mut logical = 0usize;
        for line in &self.lines {
            if let Some(number) = line.number {
                logical = number.saturating_sub(1);
            }
            logical_lines.push(logical);
        }
        // 按**逻辑行**收集本次矩形覆盖到的区间。空逻辑行没有任何字符，
        // `rectangular_ranges` 会跳过它；但复制必须保留这行换行占位，
        // 否则纵向跨过空行时 `a\nc` 会冒充 `a\n\nc`。
        let mut entries: Vec<(usize, Vec<Range<usize>>)> = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            let top = index as f32 * self.line_h;
            let bottom = top + self.line_h;
            if bounds.bottom() <= top || bounds.y >= bottom {
                continue;
            }
            let Some(&logical) = logical_lines.get(index) else {
                continue;
            };
            if entries.last().map(|(last, _)| *last) != Some(logical) {
                entries.push((logical, Vec::new()));
            }
            let range = self.line_range(line);
            for covered in &ranges {
                if covered.start >= range.start && covered.end <= range.end {
                    entries.last_mut().unwrap().1.push(covered.clone());
                }
            }
        }
        if entries.is_empty() {
            return None;
        }
        let mut out = String::new();
        let mut first = true;
        for (_, mut line_ranges) in entries {
            if !first {
                out.push('\n');
            }
            first = false;
            // 同一逻辑行内按逻辑顺序拼接；软换行续行不插额外换行。
            line_ranges.sort_by_key(|range| (range.start, range.end));
            for range in line_ranges {
                out.push_str(&text[range]);
            }
        }
        Some(out)
    }

    /// 矩形选区覆盖到的**逻辑行**区间（含首行起点与末行行尾换行符）。
    ///
    /// 空逻辑行没有字符，`rectangular_ranges` 会跳过它；块缩进必须按逻辑行
    /// 处理，否则跨空行时会少缩进一行。
    fn rectangular_logical_span(&self) -> Option<(usize, usize)> {
        let selection = self.rect_selection?;
        let bounds = selection.bounds();
        if bounds.w <= 0.0 || bounds.h <= 0.0 {
            return None;
        }
        let mut covered = self.lines.iter().enumerate().filter(|(index, _)| {
            let top = *index as f32 * self.line_h;
            let bottom = top + self.line_h;
            bounds.bottom() > top && bounds.y < bottom
        });
        let (first, _) = covered.next()?;
        let last = covered.next_back().map_or(first, |(index, _)| index);
        Some((
            self.logical_line_bounds_inclusive(first).0,
            self.logical_line_bounds_inclusive(last).1,
        ))
    }

    /// 用 `insertion` 替换当前矩形选区并清除矩形状态。
    ///
    /// 矩形区间在逻辑上是多段的；本轮采用保守且可撤销的语义：删除全部选中区间，
    /// 只在最靠前的区间起点插入一次 `insertion`（空串即删除）。整个结果通过
    /// [`TextBuffer::replace_text`] 一次写回，因此只产生一个撤销步骤。
    /// 返回 `None` 表示当前没有矩形选区；`Some(changed)` 表示矩形状态已清除，
    /// 且（有覆盖区间时）按矩形替换结果，或（零面积矩形）按普通光标插入结果
    /// 更新了文本。
    fn replace_rectangular_selection(&mut self, insertion: &str) -> Option<bool> {
        self.rect_selection?;
        let ranges = self.rectangular_ranges();
        self.rect_selection = None;
        if ranges.is_empty() {
            if insertion.is_empty() {
                return Some(false);
            }
            return Some(self.buffer.insert_str(insertion));
        }
        let text = self.buffer.text();
        let removed: usize = ranges.iter().map(|range| range.end - range.start).sum();
        let capacity = text
            .len()
            .saturating_sub(removed)
            .saturating_add(insertion.len());
        let mut rewritten = String::with_capacity(capacity);
        let mut cursor = 0usize;
        for (index, range) in ranges.iter().enumerate() {
            rewritten.push_str(&text[cursor..range.start]);
            if index == 0 {
                rewritten.push_str(insertion);
            }
            cursor = range.end;
        }
        rewritten.push_str(&text[cursor..]);
        let new_cursor = ranges[0]
            .start
            .saturating_add(insertion.len())
            .min(rewritten.len());
        Some(self.buffer.replace_text(rewritten, new_cursor, new_cursor))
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
        let mut column = 0usize;
        for ch in self.buffer.text()[range.start..byte].chars() {
            let (advance, next_column) = self.advance_in_line(ch, column, w);
            w += advance;
            column = next_column;
        }
        w
    }

    /// **当前光标**在本行内的视觉 X；Bidi run 边界保留最近导航选中的一侧。
    ///
    /// shaped 行的去重 `carets` 每个逻辑偏移只留一个 X，但视觉停靠点
    /// `visual_carets` 可能在同一偏移保留两个 X。若最近左右移动留下了
    /// `visual_caret_hint`，绘制、滚动、IME 锚点与预编辑基点都必须沿用该侧，
    /// 否则导航落点与视觉 caret 会分离。
    fn cursor_x_in_line(&self, line_index: usize, byte: usize) -> f32 {
        let Some(line) = self.lines.get(line_index) else {
            return 0.0;
        };
        let range = self.line_range(line);
        let byte = byte.clamp(range.start, range.end);
        if let Some((hint_byte, hint_x)) = self.visual_caret_hint {
            if hint_byte == byte {
                if let Some(shape) = self.line_shapes.get(line_index).and_then(Option::as_ref) {
                    let local = byte - range.start;
                    if shape.visual_carets.iter().any(|stop| {
                        stop.caret.offset == local && (stop.caret.x - hint_x).abs() <= 0.01
                    }) {
                        return hint_x;
                    }
                }
            }
        }
        self.x_in_line(line_index, byte)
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
                if !shape.segments.is_empty() || !shape.tabs.is_empty() {
                    let line_text = &self.buffer.text()[range.clone()];
                    let local_start = selected_start - range.start;
                    let local_end = selected_end - range.start;
                    if local_end <= line_text.len() {
                        let mut spans = Vec::new();
                        let mut geometry_valid = true;
                        for segment in &shape.segments {
                            if segment.range.end > line_text.len() {
                                geometry_valid = false;
                                break;
                            }
                            let segment_start = local_start.max(segment.range.start);
                            let segment_end = local_end.min(segment.range.end);
                            if segment_start >= segment_end {
                                continue;
                            }
                            let local_segment_start = segment_start - segment.range.start;
                            let local_segment_end = segment_end - segment.range.start;
                            let segment_spans = selection_spans_from_shaped_layout(
                                segment.range.len(),
                                &segment.runs,
                                &segment.layout,
                                &segment.visual_carets,
                                local_segment_start,
                                local_segment_end,
                            )
                            .unwrap_or_else(|| {
                                selection_spans_from_carets(
                                    &segment.layout.carets,
                                    local_segment_start,
                                    local_segment_end,
                                )
                            });
                            spans.extend(
                                segment_spans
                                    .into_iter()
                                    .map(|(x0, x1)| (segment.x + x0, segment.x + x1)),
                            );
                        }
                        for tab in &shape.tabs {
                            if local_start <= tab.offset
                                && local_end >= tab.offset.saturating_add(1)
                            {
                                spans.push((tab.x0.min(tab.x1), tab.x0.max(tab.x1)));
                            }
                        }
                        if geometry_valid {
                            return merge_visual_spans(spans);
                        }
                    }
                } else if !shape.runs.is_empty() {
                    let text = self.buffer.text();
                    let style = match &self.typography {
                        Some(typography) => self.styled_text_style(typography),
                        None => self.resolved_text_style(),
                    };
                    let spans = match &self.typography {
                        Some(typography) => {
                            let styled = TypographyMetrics::new(metrics, typography);
                            selection_spans_with_metrics(
                                &styled,
                                &text[range.clone()],
                                &style,
                                &shape.runs,
                                selected_start - range.start,
                                selected_end - range.start,
                            )
                        }
                        None => selection_spans_with_metrics(
                            metrics,
                            &text[range.clone()],
                            &style,
                            &shape.runs,
                            selected_start - range.start,
                            selected_end - range.start,
                        ),
                    };
                    if let Some(spans) = spans {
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

    fn preedit_base_direction(&self) -> TextDirection {
        if self.password {
            TextDirection::Ltr
        } else {
            TextDirection::Auto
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
        if !self.preedit.is_active() {
            return base_x;
        }
        let display = self.preedit_display_text();
        let shape = self.approximate_preedit_shape();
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
            return cache.after_x(&self.preedit, &display, base_x, &shape);
        }
        let origin = preedit_origin_x(base_x, shape.direction, shape.width);
        preedit_cursor_x_in_shape(&shape, &self.preedit, &display, self.password, origin)
            .unwrap_or_else(|| preedit_after_x(base_x, shape.direction, shape.width))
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

    /// 当前 caret 的完整视觉状态：选区端点 + 解析后的视觉 X。
    ///
    /// 同一逻辑字节在 Bidi run 边界可能有两个视觉 X。只比较字节会漏掉
    /// “换到另一侧”的移动，导致 hint 已变、屏幕却不重绘。
    fn caret_visual_state(&self) -> (usize, usize, f32) {
        let cursor = self.buffer.cursor();
        let index = self.line_index_of_byte(cursor);
        (
            self.buffer.anchor(),
            cursor,
            self.cursor_x_in_line(index, cursor),
        )
    }

    /// 把光标移到视觉目标；`extend` 时保留原锚点扩选。
    ///
    /// 返回值按**视觉状态**判断：同一字节换到 Bidi 另一侧也算移动，必须
    /// 请求重绘。完全没有变化时回滚 hint，避免“几何变了但没重绘”。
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
        // 只重置闪烁与目标列，保留刚选定的 Bidi 一侧。
        self.reset_caret_blink();
        true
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
        let moved = self.move_caret_to(target.0, Some((target.0, target.1)), extend);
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
        // SOFT HYPHEN 零推进：断行点的可见 `-` 由 `render` 单独补画。
        if ch == '\u{00AD}' {
            return 0.0;
        }
        if (ch as u32) >= 0x2E80 {
            self.wide_w
        } else {
            self.cell_w
        }
    }

    /// 字符在当前显示列上的 `(像素推进, 新列)`。
    ///
    /// 与 [`Self::char_w`] 的唯一差别是字面制表符：它必须按**当前列**跳到
    /// 下一个制表位。普通字符的推进与列跨度分开返回，因为宽字的实测宽度
    /// 不一定恰好等于两倍格宽，而制表位按格对齐。
    fn advance_in_line(&self, ch: char, column: usize, pen: f32) -> (f32, usize) {
        if self.password {
            return (self.mask_w, column + 1);
        }
        if ch == '\t' {
            let tab_width = self.tab_width.max(1);
            // 制表位在**像素空间**按 `tab_width × cell_w` 的整数倍对齐：
            // 宽字/比例字宽可能使 `pen` 与 `column × cell_w` 略有偏差，
            // 以像素为准才能保证画面上的制表位真的对齐。
            let stop = (tab_width as f32 * self.cell_w).max(1.0);
            let target = (pen / stop).floor() * stop + stop;
            let next_column = (target / self.cell_w).round().max(0.0) as usize;
            return ((target - pen).max(0.0), next_column);
        }
        let span = cell_column_span(ch, column, self.tab_width, false);
        (self.char_w(ch), column + span)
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
        let mut column = 0usize;
        for (off, ch) in self.buffer.text()[range.start..range.end].char_indices() {
            let (cw, next_column) = self.advance_in_line(ch, column, acc);
            if x < acc + cw * 0.5 {
                return range.start + off;
            }
            acc += cw;
            column = next_column;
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
            let base_x = self.cursor_x_in_line(index, self.buffer.cursor());
            let mut left = base_x;
            let mut right = base_x;
            let mut content_right = self.max_line_w;
            if self.preedit.is_active() {
                let display = self.preedit_display_text();
                let shape = self.approximate_preedit_shape();
                let origin = preedit_origin_x(base_x, shape.direction, shape.width);
                let end = origin + shape.width;
                let cursor_x = preedit_cursor_x_in_shape(
                    &shape,
                    &self.preedit,
                    &display,
                    self.password,
                    origin,
                )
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
            let view_w = self.viewport_text_w();
            let max_scroll = if view_w > 0.0 {
                (content_right + CARET_W - view_w).max(0.0)
            } else {
                0.0
            };
            if view_w > 0.0 && right + CARET_W > self.scroll_x + view_w {
                self.scroll_x = right + CARET_W - view_w;
            } else if left < self.scroll_x {
                self.scroll_x = left;
            }
            self.scroll_x = self.scroll_x.clamp(0.0, max_scroll);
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
            .unwrap_or_else(|| self.cursor_x_in_line(index as usize, cursor));
        let last = self.lines.len() as i32 - 1;
        // **越界时退化到文档首/尾**（与主流编辑器一致）：
        // 第一行再按 ↑ 回到全文开头，最后一行再按 ↓ 回到全文末尾。
        // 越界后不再保留 goal_x：文档首/尾没有“目标列”可延续，继续钉住旧
        // x 会让下一次同向移动仍然落在边缘，和主流编辑器不一致。
        let byte = if index + delta < 0 {
            if extend {
                let anchor = self.buffer.anchor();
                self.buffer.set_selection(anchor, 0);
            } else {
                self.buffer.set_cursor(0);
            }
            self.goal_x = None;
            0
        } else if index + delta > last {
            let end = self.buffer.text().len();
            if extend {
                let anchor = self.buffer.anchor();
                self.buffer.set_selection(anchor, end);
            } else {
                self.buffer.set_cursor(end);
            }
            self.goal_x = None;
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
            self.goal_x = Some(goal);
            b
        };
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
        // **组字中不碰正文或选区**：预编辑串非空时，导航、删除、剪贴板、
        // 撤销、缩进与提交都归输入法管；只有 Escape 显式取消组字。
        if self.preedit.is_active() {
            if key == Key::Escape {
                self.preedit.clear();
                ctx.clear_ime_candidate();
                return EventResult::Redraw;
            }
            return EventResult::Handled;
        }
        ctx.clear_ime_candidate();
        // **Tab 缩进**（仅 `tab_indents(true)` 时走到这里：框架会先问 `wants_tab()`，
        // 未开启时 Tab 早在 `UiTree::dispatch` 里被焦点遍历消费掉了）。
        // `Ctrl+Tab` 永远不会到这里 —— 框架把它固定为"切焦点"的逃生口。
        if key == Key::Tab && self.tab_indents && !mods.ctrl {
            // 矩形选区下 Tab 是**块缩进**，不是替换整块正文：先按矩形覆盖的
            // 逻辑行范围缩进，再清掉矩形状态，避免落回单点插入。
            if let Some((start, end)) = self.rectangular_logical_span() {
                self.rect_selection = None;
                let changed = if mods.shift {
                    self.outdent_selected_lines(start, end)
                } else {
                    self.indent_selected_lines(start, end).unwrap_or(false)
                };
                return if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                };
            }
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
        // **矩形选区**：文本替换、复制/剪切与删除必须消费整块区间，不能落回
        // `TextBuffer` 的单个连续选区。其余导航键清除矩形后走普通路径。
        if self.rect_selection.is_some() {
            if mods.ctrl {
                match key {
                    Key::Char('c') | Key::Char('C') => {
                        if let Some(text) = self.rectangular_selected_text() {
                            self.clipboard.set(&text);
                        }
                        return EventResult::Handled;
                    }
                    Key::Char('x') | Key::Char('X') => {
                        if let Some(text) = self.rectangular_selected_text() {
                            self.clipboard.set(&text);
                        }
                        let changed = self.replace_rectangular_selection("").unwrap_or(false);
                        if changed {
                            self.touch_text();
                        }
                        return EventResult::Redraw;
                    }
                    Key::Char('v') | Key::Char('V') => {
                        if let Some(text) = self.clipboard.get() {
                            let changed =
                                self.replace_rectangular_selection(&text).unwrap_or(false);
                            if changed {
                                self.touch_text();
                            }
                            return EventResult::Redraw;
                        }
                        return EventResult::Handled;
                    }
                    Key::Char('a') | Key::Char('A') => {
                        self.rect_selection = None;
                        self.buffer.select_all();
                        return EventResult::Redraw;
                    }
                    _ => {
                        self.rect_selection = None;
                    }
                }
            } else {
                match key {
                    Key::Escape => {
                        self.rect_selection = None;
                        self.touch_caret();
                        return EventResult::Redraw;
                    }
                    Key::Backspace | Key::Delete => {
                        let changed = self.replace_rectangular_selection("").unwrap_or(false);
                        if changed {
                            self.touch_text();
                        }
                        return EventResult::Redraw;
                    }
                    Key::Enter => {
                        let changed = self.replace_rectangular_selection("\n").unwrap_or(false);
                        if changed {
                            self.touch_text();
                        }
                        return EventResult::Redraw;
                    }
                    Key::Char(c) if !c.is_control() => {
                        let mut encoded = [0u8; 4];
                        let changed = self
                            .replace_rectangular_selection(c.encode_utf8(&mut encoded))
                            .unwrap_or(false);
                        if changed {
                            self.touch_text();
                        }
                        return EventResult::Redraw;
                    }
                    _ => {
                        self.rect_selection = None;
                    }
                }
            }
        }
        // Ctrl 组合优先（与 TextInput 同序：先组合键，再普通键）
        if mods.ctrl {
            match key {
                Key::Char('a') | Key::Char('A') => {
                    self.buffer.select_all();
                    return EventResult::Redraw;
                }
                Key::Char('c') | Key::Char('C') => {
                    let Self {
                        buffer,
                        preedit,
                        clipboard,
                        ..
                    } = self;
                    TextEdit::new(buffer, preedit).copy(clipboard.as_mut());
                    return EventResult::Handled;
                }
                Key::Char('x') | Key::Char('X') => {
                    let outcome = {
                        let Self {
                            buffer,
                            preedit,
                            clipboard,
                            ..
                        } = self;
                        TextEdit::new(buffer, preedit).cut(clipboard.as_mut())
                    };
                    if outcome.text_changed() {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('v') | Key::Char('V') => {
                    let outcome = {
                        let Self {
                            buffer,
                            preedit,
                            clipboard,
                            ..
                        } = self;
                        TextEdit::new(buffer, preedit).paste(clipboard.as_mut())
                    };
                    if outcome.text_changed() {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Z 撤销；Ctrl+Shift+Z / Ctrl+Y 重做。
                Key::Char('z') | Key::Char('Z') => {
                    let changed = {
                        let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                        let outcome = if mods.shift { edit.redo() } else { edit.undo() };
                        outcome.text_changed()
                    };
                    if changed {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Char('y') | Key::Char('Y') => {
                    let changed = TextEdit::new(&mut self.buffer, &mut self.preedit)
                        .redo()
                        .text_changed();
                    if changed {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // Ctrl+Backspace/Delete：按词删除；边界与 Ctrl+←/→ 共用。
                Key::Backspace => {
                    let changed = TextEdit::new(&mut self.buffer, &mut self.preedit)
                        .delete_word_left()
                        .text_changed();
                    if changed {
                        self.touch_text();
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                Key::Delete => {
                    let changed = TextEdit::new(&mut self.buffer, &mut self.preedit)
                        .delete_word_right()
                        .text_changed();
                    if changed {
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
                let changed = TextEdit::new(&mut self.buffer, &mut self.preedit)
                    .backspace()
                    .text_changed();
                if changed {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Delete => {
                let changed = TextEdit::new(&mut self.buffer, &mut self.preedit)
                    .delete_forward()
                    .text_changed();
                if changed {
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
                let hint = self.line_visual_stop(index, true);
                // 已在行首时是无位移操作：不要重置闪烁、不要请求重绘。
                if self.move_caret_to(start, hint, mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::End => {
                // 按**可视行**的视觉右端；纯 RTL / 尾部 RTL run 的逻辑行尾
                // 通常落在视觉中间，不能作为 End 的终点。
                let index = self.line_index_of_byte(self.buffer.cursor());
                let end = self.line_visual_edge(index, false);
                let hint = self.line_visual_stop(index, false);
                if self.move_caret_to(end, hint, mods.shift) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            // **回车真的换行**（与单行输入框的关键区别）。
            Key::Enter => {
                let changed = if self.auto_indent {
                    let indent = self.current_line_indent();
                    if indent.is_empty() {
                        self.buffer.insert_str("\n")
                    } else {
                        let mut inserted = String::with_capacity(1 + indent.len());
                        inserted.push('\n');
                        inserted.push_str(&indent);
                        self.buffer.insert_str(&inserted)
                    }
                } else {
                    self.buffer.insert_str("\n")
                };
                if changed {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            Key::Char(c) if !c.is_control() => {
                let mut buf = [0u8; 4];
                if self.buffer.insert_str(c.encode_utf8(&mut buf)) {
                    self.touch_text();
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    /// 光标移动（不改变文本）：只重置闪烁与目标列。
    fn touch_caret(&mut self) {
        self.reset_caret_blink();
        self.visual_caret_hint = None;
    }

    /// 只重置闪烁与目标列，**不清视觉 hint**（Bidi 换侧后还要沿用新一侧）。
    fn reset_caret_blink(&mut self) {
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.goal_x = None;
    }
}

/// 多行编辑器跨整树重建时保留的内部状态。
///
/// `buffer` 是完整克隆：文本、光标/选区与撤销历史一起迁移，而不是只保存文本。
/// `password` 用于拒绝跨密码模式的迁移，避免明文状态泄漏到普通编辑器。
/// `preedit` 也随快照迁移；候选窗位置由新控件在下一帧按自己的几何重新计算。
struct TextAreaState {
    buffer: TextBuffer,
    scroll_x: f32,
    scroll_y: f32,
    password: bool,
    rect_selection: Option<RectangularSelection>,
    preedit: Composition,
    dragging: bool,
    capture_owned: bool,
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

    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn layout_version(&self) -> u64 {
        self.version
    }

    /// 保存完整文本缓冲（含选区与撤销历史）、滚动位置、密码模式和 IME 组合串。
    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(TextAreaState {
            buffer: self.buffer.clone(),
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
            password: self.password,
            rect_selection: self.rect_selection,
            preedit: self.preedit.clone(),
            dragging: self.dragging,
            capture_owned: self.capture_owned,
        }))
    }

    /// 恢复与当前受控值一致时的内部编辑状态。
    ///
    /// 当前文本已由应用显式改过（与快照文本不同）时，整份状态不迁移，保留新值；
    /// 密码模式与保存时不一致时也整份拒绝，避免密码明文迁移到普通编辑器。
    /// 文本相同时才恢复完整 [`TextBuffer`]（含选区与撤销历史）和双向滚动，
    /// 并使真实软换行、行形状与 caret hint 缓存失效。
    ///
    /// IME `preedit` 随同一份快照恢复；候选窗锚点仍由恢复后的控件按当前
    /// 度量重新计算，不依赖旧控件的几何。
    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<TextAreaState>() else {
            return;
        };
        let TextAreaState {
            buffer,
            scroll_x,
            scroll_y,
            password,
            rect_selection,
            preedit,
            dragging,
            capture_owned,
        } = *state;
        if password != self.password || self.buffer.text() != buffer.text() {
            return;
        }
        self.buffer = buffer;
        self.rect_selection = rect_selection;
        self.preedit = preedit;
        self.dragging = dragging;
        self.capture_owned = capture_owned;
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
        self.bump_text_store_revision();
        self.caret_visible = true;
        self.last_blink = Instant::now();
        self.visual_caret_hint = None;
        self.needs_relayout = true;
        self.cached_relayout = false;
        self.layout_scale = 0.0;
        self.layout_generation = None;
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
        self.padding_dip()
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.theme_tokens = metrics.theme_tokens();
        self.ui_scale = metrics.scale();
        let pad = self.padding_scaled(metrics.scale());
        let padding_h = pad.horizontal();
        let padding_v = pad.vertical();
        self.line_h = self.line_height_with(metrics).max(1.0);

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
        self.theme_tokens = metrics.theme_tokens();
        self.ui_scale = metrics.scale();
        let pad = self.padding_scaled(metrics.scale());
        self.inner_w = (rect.w - pad.horizontal()).max(0.0);
        self.inner_h = (rect.h - pad.vertical()).max(0.0);
        self.relayout(metrics);
        // `arrange` 已经用真实度量重排过；记住该宽度，避免首次 `render`
        // 因 `inner_w_last == 0` 再重排一次并丢弃刚建立的 Bidi 亲和性。
        self.inner_w_last = self.inner_w;
        self.needs_relayout = false;
        self.ensure_caret_visible();
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
        self.capture_owned = false;
        self.gutter_anchor = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        self.sync_double_click_window(ctx);
        let epoch = self.text_epoch;
        let store_revision = self.text_store_revision;
        let store_signature = self.text_store_signature();
        // 事件主体放在一次性闭包里：这样 `return` 仍只结束本次处理，
        // 而文本真的变化后可以在外层统一回调 / 发命令。
        let result: EventResult = (|| {
            if matches!(event, UiEvent::Focus(false)) {
                let was_focused = self.focused;
                let was_visible = self.focus_visible;
                let was_dragging = self.dragging;
                let had_gutter_anchor = self.gutter_anchor.is_some();
                let had_preedit = self.preedit.clear();
                self.dragging = false;
                self.gutter_anchor = None;
                let released = self.release_own_capture(ctx);
                self.focused = false;
                self.focus_visible = false;
                self.caret_visible = false;
                self.last_blink = Instant::now();
                ctx.clear_ime_candidate();
                self.last_click = None;
                return if was_focused
                    || was_visible
                    || had_preedit
                    || was_dragging
                    || had_gutter_anchor
                    || released
                {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                };
            }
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
                    self.focus_visible = *on && ctx.is_focus_visible();
                    self.caret_visible = *on;
                    self.last_blink = Instant::now();
                    EventResult::Redraw
                }

                UiEvent::MouseDown {
                    pos,
                    button,
                    modifiers,
                } => {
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
                    self.rect_selection = None;
                    // 只**请求**焦点：是否真的给由框架（Modal 作用域）决定。
                    ctx.request_focus(self.id.clone());
                    ctx.set_pointer_capture(self.id.clone());
                    self.capture_owned = true;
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
                    if modifiers.alt {
                        // Alt+拖拽：建立矩形选区。订阅指针捕获后，拖出窗口也能
                        // 继续扩展（选区保存在内容坐标，不随滚动漂移）。
                        let anchor = self.content_pos(*pos);
                        self.rect_selection = Some(RectangularSelection::new(anchor, anchor));
                        let byte = self.byte_at_screen(*pos);
                        self.buffer.set_cursor(byte);
                        self.visual_caret_hint = None;
                        self.goal_x = None;
                        self.last_click = None;
                        self.caret_visible = true;
                        self.last_blink = Instant::now();
                        return EventResult::Redraw;
                    }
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
                    if self.rect_selection.is_some() {
                        let focus = self.content_pos(*pos);
                        if let Some(selection) = self.rect_selection.as_mut() {
                            selection.focus = focus;
                        }
                        return EventResult::Redraw;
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

                UiEvent::MouseUp {
                    button: y901_ui::MouseButton::Left,
                    ..
                } => {
                    if !ctx.is_target() {
                        return EventResult::Ignored;
                    }
                    let was_dragging = self.dragging;
                    self.dragging = false;
                    self.gutter_anchor = None;
                    let released = self.release_own_capture(ctx);
                    if was_dragging || released {
                        return EventResult::Handled;
                    }
                    EventResult::Ignored
                }

                UiEvent::Text(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if text.is_empty() {
                        let had_preedit =
                            TextEdit::new(&mut self.buffer, &mut self.preedit).cancel_composition();
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    // 矩形选区是多区间扩展，`TextEdit` 只能表达单个连续选区；
                    // 这一支保留原实现，但仍先通过会话结束预编辑态。
                    if self.rect_selection.is_some() {
                        let _ =
                            TextEdit::new(&mut self.buffer, &mut self.preedit).cancel_composition();
                        ctx.clear_ime_candidate();
                        let changed = self.replace_rectangular_selection(text).unwrap_or(false);
                        if changed {
                            self.touch_text();
                        }
                        return EventResult::Redraw;
                    }
                    // `Text` 在已有预编辑时代表 IME 提交：整次提交必须是一个
                    // 独立撤销步骤，并消费预编辑态。没有预编辑时则是普通键入，
                    // 继续使用 `TextBuffer` 的连续打字合并规则。
                    let had_preedit = self.preedit.is_active();
                    let changed = {
                        let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                        let outcome = if had_preedit {
                            if edit.composition().text() == text.as_str() {
                                edit.commit_composition()
                            } else {
                                edit.set_composition(text.clone(), None, None);
                                edit.commit_composition()
                            }
                        } else {
                            edit.insert(text)
                        };
                        outcome.text_changed()
                    };
                    ctx.clear_ime_candidate();
                    if changed {
                        self.touch_text();
                    }
                    EventResult::Redraw
                }

                UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                    self.handle_key(ctx, *key, *modifiers, repeat)
                }

                UiEvent::Compose(text) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if self.rect_selection.take().is_some() {
                        let cursor = self.buffer.cursor();
                        self.buffer.set_cursor(cursor);
                    }
                    let had_preedit = {
                        let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                        let had_preedit = edit.composition().is_active();
                        edit.set_composition(text.clone(), None, None);
                        had_preedit
                    };
                    if !self.preedit.is_active() {
                        ctx.clear_ime_candidate();
                        return if had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        };
                    }
                    self.ensure_caret_visible();
                    // 把 IME 候选窗钉在完整 preedit 的视觉后端
                    // （多行必须用光标所在行的 y）。
                    let index = self.line_index_of_byte(self.buffer.cursor());
                    let text_left =
                        self.rect.x + self.padding_scaled(self.ui_scale).left + self.gutter_w;
                    let base_x = self.cursor_x_in_line(index, self.buffer.cursor());
                    let x = text_left + self.preedit_after_in_line(base_x) - self.scroll_x;
                    let y =
                        self.rect.y + self.padding_scaled(self.ui_scale).top + self.line_top(index);
                    ctx.set_ime_candidate(Pos::new(x, y + self.line_h));
                    EventResult::Redraw
                }

                UiEvent::ComposeSnapshot(preedit) => {
                    if !self.focused {
                        return EventResult::Ignored;
                    }
                    if self.rect_selection.take().is_some() {
                        let cursor = self.buffer.cursor();
                        self.buffer.set_cursor(cursor);
                    }
                    let had_preedit = self.preedit.is_active();
                    TextEdit::new(&mut self.buffer, &mut self.preedit)
                        .set_composition_with_metadata(
                            preedit.text().to_owned(),
                            preedit.selection(),
                            preedit.cursor(),
                            preedit.attributes().iter().copied(),
                            preedit.clauses().iter().copied(),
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
                    let index = self.line_index_of_byte(self.buffer.cursor());
                    let text_left =
                        self.rect.x + self.padding_scaled(self.ui_scale).left + self.gutter_w;
                    let base_x = self.cursor_x_in_line(index, self.buffer.cursor());
                    let x = text_left + self.preedit_after_in_line(base_x) - self.scroll_x;
                    let y =
                        self.rect.y + self.padding_scaled(self.ui_scale).top + self.line_top(index);
                    ctx.set_ime_candidate(Pos::new(x, y + self.line_h));
                    EventResult::Redraw
                }
                UiEvent::DeleteSurroundingText(request) => {
                    if !self.focused || self.password || self.rect_selection.is_some() {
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
                    let changed = {
                        let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                        if had_preedit {
                            let _ = edit.cancel_composition();
                        }
                        edit.delete_absolute_range(request.range()).text_changed()
                    };
                    if changed {
                        self.gutter_anchor = None;
                        self.goal_x = None;
                        self.visual_caret_hint = None;
                        self.touch_text();
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else if had_preedit {
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
                UiEvent::ReplaceTextRange(request) => {
                    if !self.focused || self.password || self.rect_selection.is_some() {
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
                    let changed = {
                        let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                        if had_preedit {
                            let _ = edit.cancel_composition();
                        }
                        edit.replace_absolute_range(request.range(), request.replacement())
                            .text_changed()
                    };
                    if changed {
                        self.gutter_anchor = None;
                        self.goal_x = None;
                        self.visual_caret_hint = None;
                        self.touch_text();
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else if had_preedit {
                        ctx.clear_ime_candidate();
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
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

                // ---- 无障碍平台选区 ----
                UiEvent::SetTextSelection { anchor, focus } => {
                    if self.password {
                        return EventResult::Ignored;
                    }
                    let len = self.buffer.len_bytes();
                    let anchor = (*anchor).min(len);
                    let focus = (*focus).min(len);
                    let before = (self.buffer.anchor(), self.buffer.cursor());
                    let had_preedit = self.preedit.clear();
                    let had_rect_selection = self.rect_selection.is_some();
                    if had_preedit {
                        ctx.clear_ime_candidate();
                    }
                    self.rect_selection = None;
                    self.buffer.set_selection(anchor, focus);
                    let changed = before != (self.buffer.anchor(), self.buffer.cursor());
                    if changed || had_preedit || had_rect_selection {
                        if self.focused {
                            self.caret_visible = true;
                            self.last_blink = Instant::now();
                        }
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
                        self.release_own_capture(ctx);
                        EventResult::Redraw
                    }
                    "focus" => {
                        ctx.request_focus(self.id.clone());
                        EventResult::Redraw
                    }
                    "select_all" => {
                        self.rect_selection = None;
                        let _ = TextEdit::new(&mut self.buffer, &mut self.preedit).select_all();
                        EventResult::Redraw
                    }
                    "insert_text" => {
                        let text = args
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        // 插入是一次新的文本提交：旧组合串与候选窗锚点都不能留下。
                        ctx.clear_ime_candidate();
                        if let Some(changed) = self.replace_rectangular_selection(&text) {
                            let _ = TextEdit::new(&mut self.buffer, &mut self.preedit)
                                .cancel_composition();
                            if changed {
                                self.touch_text();
                            }
                            return EventResult::Redraw;
                        }
                        let (had_preedit, changed) = {
                            let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                            let had_preedit = edit.cancel_composition();
                            let changed = edit.insert(&text).text_changed();
                            (had_preedit, changed)
                        };
                        if changed {
                            self.touch_text();
                        }
                        if changed || had_preedit {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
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
                        let (had_preedit, text_changed, selection_changed) = {
                            let mut edit = TextEdit::new(&mut self.buffer, &mut self.preedit);
                            let had_preedit = edit.cancel_composition();
                            let outcome = edit.replace_text(text, anchor, cursor);
                            (
                                had_preedit,
                                outcome.text_changed(),
                                outcome.selection_changed(),
                            )
                        };
                        ctx.clear_ime_candidate();
                        let had_rect_selection = self.rect_selection.take().is_some();
                        if text_changed {
                            self.touch_text();
                            EventResult::Redraw
                        } else if selection_changed || had_preedit || had_rect_selection {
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
        // **先同步 DPI**：`arrange` 之后窗口可能只发生缩放（父级 rect 不变），
        // 此时内边距仍按旧 `ui_scale` 计算，文字与光标会相对边框偏移。
        let scale = ctx.scale();
        if scale.is_finite() && scale > 0.0 {
            self.ui_scale = scale;
        }
        let tokens = *ctx.theme().tokens();
        self.theme_tokens = tokens;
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
        let metrics_changed = (ctx.scale() - self.layout_scale).abs() > 0.0001
            || self.layout_generation != Some(ctx.font_generation());
        if self.needs_relayout
            || self.cached_relayout
            || (self.inner_w - self.inner_w_last).abs() > 0.01
            || metrics_changed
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
        self.theme_fg = Some(themed.fg);
        let radius = tokens.radius.md.max(0.0) * self.ui_scale;
        let border_width = tokens.border.width.max(0.0) * self.ui_scale;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        ctx.fill_round_rect(rect, themed.bg, radius);
        ctx.stroke_round_rect(rect, themed.border, border_width, radius);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, rect, radius);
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
        let typography = self.typography.clone();
        let styled_line_style = typography
            .as_ref()
            .map(|typography| self.styled_text_style(typography));
        let styled_baseline = typography
            .as_ref()
            .map(|typography| ctx.baseline_offset_styled(typography))
            .unwrap_or(0.0);

        // 3) 行号槽（画在正文裁剪区之外，避免文字压住数字）
        if self.line_numbers && self.gutter_w > 0.0 {
            let (gutter_bg, gutter_fg, gutter_separator) = {
                let theme = ctx.theme();
                (
                    theme.style(Role::PANEL, State::Normal).bg,
                    theme.muted_text_color(),
                    theme.divider_color(),
                )
            };
            ctx.fill_rect(
                Rect::new(inner.x, inner.y, self.gutter_w, inner.h),
                gutter_bg,
            );
            ctx.fill_rect(
                Rect::new(inner.x + self.gutter_w - 1.0, inner.y, 1.0, inner.h),
                gutter_separator,
            );
            let mut gutter_style = match styled_line_style {
                Some(style) => style,
                None => self.resolved_text_style(),
            };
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
                let w = match typography.as_ref() {
                    Some(typography) => ctx.measure_text_styled(&label, typography).w,
                    None => ctx.measure_text(&label, &gutter_style).w,
                };
                let x = inner.x + self.gutter_w - GUTTER_RIGHT_PAD * self.ui_scale - w;
                if x >= inner.x {
                    match typography.as_ref() {
                        Some(typography) => {
                            ctx.draw_text_styled(Pos::new(x, y), &label, &gutter_style, typography)
                        }
                        None => ctx.draw_text(Pos::new(x, y), &label, &gutter_style),
                    };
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
                let mut style = match styled_line_style {
                    Some(style) => style,
                    None => self.resolved_text_style(),
                };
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
                    if !shape.segments.is_empty() {
                        for segment_shape in &shape.segments {
                            let Some(piece) = display.get(segment_shape.range.clone()) else {
                                continue;
                            };
                            if piece.is_empty() {
                                continue;
                            }
                            match typography.as_ref() {
                                Some(typography) => {
                                    ctx.draw_text_line_styled(
                                        Pos::new(text_x + segment_shape.x, y),
                                        styled_baseline,
                                        piece,
                                        &style,
                                        typography,
                                        &segment_shape.runs,
                                        segment_shape.direction,
                                    );
                                }
                                None => {
                                    ctx.draw_text_line(
                                        Pos::new(text_x + segment_shape.x, y),
                                        piece,
                                        &style,
                                        &segment_shape.runs,
                                        segment_shape.direction,
                                    );
                                }
                            }
                        }
                    } else {
                        match typography.as_ref() {
                            Some(typography) => {
                                ctx.draw_text_line_styled(
                                    Pos::new(text_x, y),
                                    styled_baseline,
                                    display,
                                    &style,
                                    typography,
                                    &shape.runs,
                                    shape.direction,
                                );
                            }
                            None => {
                                ctx.draw_text_line(
                                    Pos::new(text_x, y),
                                    display,
                                    &style,
                                    &shape.runs,
                                    shape.direction,
                                );
                            }
                        }
                    }
                } else if !self.password && display.contains('\t') {
                    // **字面制表符**：后端不知道制表位，直接把 `\t` 交给
                    // `draw_text` 会按字体自带的（通常为零）推进画，后续文字
                    // 全部叠在制表符位置。这里按制表位分段绘制：每段起点由
                    // `x_in_line` 的列感知推进算出，制表符本身不绘制。
                    let mut piece_start = 0usize;
                    for (offset, ch) in display.char_indices() {
                        if ch != '\t' {
                            continue;
                        }
                        if offset > piece_start {
                            let piece = &display[piece_start..offset];
                            let x = text_x + self.x_in_line(i, line.start + piece_start);
                            match typography.as_ref() {
                                Some(typography) => {
                                    ctx.draw_text_styled(Pos::new(x, y), piece, &style, typography)
                                }
                                None => ctx.draw_text(Pos::new(x, y), piece, &style),
                            };
                        }
                        piece_start = offset + ch.len_utf8();
                    }
                    if piece_start < display.len() {
                        let piece = &display[piece_start..];
                        let x = text_x + self.x_in_line(i, line.start + piece_start);
                        match typography.as_ref() {
                            Some(typography) => {
                                ctx.draw_text_styled(Pos::new(x, y), piece, &style, typography)
                            }
                            None => ctx.draw_text(Pos::new(x, y), piece, &style),
                        };
                    }
                } else {
                    match typography.as_ref() {
                        Some(typography) => {
                            ctx.draw_text_styled(Pos::new(text_x, y), display, &style, typography)
                        }
                        None => ctx.draw_text(Pos::new(text_x, y), display, &style),
                    };
                }
                // **Soft hyphen 只在真实断行点可见**：源文本、光标偏移与选区
                // 都仍使用 U+00AD 的原始字节位置，这里只在行尾补画一个 `-`。
                // U+00AD 本身零推进，所以这个位置就是连字符应占的起点。
                if !self.password && soft_hyphen_break_at(text, line.end) {
                    let hyphen_x = text_x + self.x_in_line(i, line.end).max(0.0);
                    match typography.as_ref() {
                        Some(typography) => {
                            ctx.draw_text_styled(Pos::new(hyphen_x, y), "-", &style, typography)
                        }
                        None => ctx.draw_char(Pos::new(hyphen_x, y), '-', &style),
                    };
                }
            }
        }

        // 5) 选区高亮（画在文字上面、透明叠加，避免遮住墨迹）
        if let Some(selection) = self.rect_selection {
            let snapshot = self.rectangular_layout_snapshot();
            let viewport = Rect::new(content_left, inner.y, text_w, inner.h);
            let mut paint = Vec::new();
            for rect in rectangular_selection_rects(&snapshot, selection) {
                let screen = Rect::new(
                    text_x + rect.x,
                    inner.y - self.scroll_y + rect.y,
                    rect.w,
                    rect.h,
                );
                let clipped = screen.intersect(viewport);
                if clipped.w > 0.0 && clipped.h > 0.0 {
                    paint.push(clipped);
                }
            }
            // 几何并集：同一区域只混合一次，避免重叠矩形把半透明选区画深。
            for rect in y901_ui::text_layout::union_paint_rects(paint) {
                ctx.fill_rect(rect, themed.selection);
            }
        } else if let Some((sel_start, sel_end)) = self.buffer.selection() {
            let viewport = Rect::new(content_left, inner.y, text_w, inner.h);
            let mut paint = Vec::new();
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
                        let clipped = Rect::new(left, y, right - left, line_h).intersect(viewport);
                        if clipped.w > 0.0 && clipped.h > 0.0 {
                            paint.push(clipped);
                        }
                    }
                }
                // 选到行尾的换行符：把这一行剩余宽度也高亮，否则看不出"换行被选中"
                if sel_end > line.end && sel_start <= line.end {
                    let x0 = text_x + self.x_in_line(i, line.end);
                    if x0 < inner.right() {
                        let clipped =
                            Rect::new(x0, y, inner.right() - x0, line_h).intersect(viewport);
                        if clipped.w > 0.0 && clipped.h > 0.0 {
                            paint.push(clipped);
                        }
                    }
                }
            }
            // 几何并集：同一位置只混合一次，避免重叠 span / 换行高亮把半透明选区画深。
            for rect in y901_ui::text_layout::union_paint_rects(paint) {
                ctx.fill_rect(rect, themed.selection);
            }
        }

        // 6) IME 预编辑：画在光标处，带下划线
        let caret_index = self.line_index_of_byte(self.buffer.cursor());
        let caret_y = inner.y + self.line_top(caret_index);
        let mut caret_x = text_x + self.cursor_x_in_line(caret_index, self.buffer.cursor());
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
            let preedit_x = preedit_origin_x(caret_x, shape.direction, shape.width);
            if shape.width > 0.0 {
                paint_preedit_composition(
                    ctx,
                    &self.preedit,
                    &display,
                    self.password,
                    &preedit_style,
                    typography.as_ref(),
                    &shape,
                    Pos::new(preedit_x, caret_y),
                    line_h,
                );
            }
            let base_x = caret_x;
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

        // 7) 光标
        if self.focused
            && self.caret_visible
            && self.rect_selection.is_none()
            && caret_x >= content_left
            && caret_x <= inner.right()
        {
            ctx.fill_rect(Rect::new(caret_x, caret_y, CARET_W, line_h), themed.caret);
        }

        // 8) 占位提示（完全空时）
        if text.is_empty() && !self.preedit.is_active() {
            if let Some(hint) = self.placeholder.as_deref() {
                if !hint.is_empty() {
                    let placeholder = ctx.theme().muted_text_color();
                    if let Some(typography) = typography.as_ref() {
                        let mut hint_style = self.styled_text_style(typography);
                        hint_style.fg = placeholder;
                        hint_style.bg = Color::TRANSPARENT;
                        hint_style.underline = false;
                        ctx.draw_text_styled(
                            Pos::new(text_x, inner.y),
                            hint,
                            &hint_style,
                            typography,
                        );
                    } else {
                        ctx.draw_text(Pos::new(text_x, inner.y), hint, &TextStyle::fg(placeholder));
                    }
                }
            }
        }

        ctx.pop_clip();
        if self.disabled {
            ctx.pop_opacity();
        }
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
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.a11y_label.clone())
            .value(text.clone())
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
            .sensitive(self.password);
        if !self.disabled {
            sem = sem
                .action_spec("set_text", y901_ui::InputKind::Text)
                .action("focus");
        }
        if self.password {
            sem
        } else {
            // 选区偏移相对 `state("text")` / `value` 的 UTF-8 字节序列；
            // 密码模式的字符掩码会改变字节长度，因此不导出选区。
            sem.text_selection(self.buffer.anchor(), self.buffer.cursor())
        }
    }

    fn ime_anchor(&self) -> Option<Pos> {
        if !self.focused {
            return None;
        }
        let index = self.line_index_of_byte(self.buffer.cursor());
        let text_left = self.rect.x + self.padding_scaled(self.ui_scale).left + self.gutter_w;
        let base_x = self.cursor_x_in_line(index, self.buffer.cursor());
        let x = text_left + self.preedit_after_in_line(base_x) - self.scroll_x;
        let y = self.rect.y + self.padding_scaled(self.ui_scale).top + self.line_top(index);
        Some(Pos::new(x, y + self.line_h))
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
        let index = self.line_index_of_byte(self.buffer.cursor());
        let text_left = self.rect.x + self.padding_scaled(self.ui_scale).left + self.gutter_w;
        let base_x = self.cursor_x_in_line(index, self.buffer.cursor());
        let x = text_left + self.preedit_after_in_line(base_x) - self.scroll_x;
        let y = self.rect.y + self.padding_scaled(self.ui_scale).top + self.line_top(index);
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        Some(Rect::new(x, y, CARET_W, self.line_h))
    }

    fn ime_text_store_snapshot(
        &self,
        capabilities: TextStoreCapabilities,
    ) -> Option<TextStoreSnapshot> {
        let selection = DocumentSelection::new(self.buffer.anchor(), self.buffer.cursor());
        let window = ime_surrounding_window(self.buffer.text(), selection)?;
        self.text_store_snapshot(window, capabilities)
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
    /// 是否按 UAX #14 词边界断行；`false` 时只在字素簇边界硬切。
    word_wrap: bool,
    password: bool,
    mask_w: f32,
    cell_w: f32,
    tab_width: usize,
    ascii_widths: [f32; 128],
    ascii_known: [bool; 128],
    ranges: Vec<std::ops::Range<usize>>,
}

impl CellWrapContext {
    fn new(
        width: f32,
        wrap: bool,
        word_wrap: bool,
        password: bool,
        mask_w: f32,
        cell_w: f32,
        tab_width: usize,
    ) -> Self {
        Self {
            width,
            wrap,
            word_wrap,
            password,
            mask_w,
            cell_w,
            tab_width: tab_width.max(1),
            ascii_widths: [0.0; 128],
            ascii_known: [false; 128],
            ranges: Vec::new(),
        }
    }
}

/// 整个字素簇是否只由 Unicode 空白组成。
fn cluster_is_whitespace(slice: &str) -> bool {
    !slice.is_empty() && slice.chars().all(char::is_whitespace)
}

/// 行尾 U+00AD 是否表示一次**真实软断行**（后面还有同一段落内的正文）。
///
/// 段落末尾（或紧接任一 Unicode 段落分隔符）的 U+00AD 不是断行点：显示它
/// 会在换行符前多画一条连字符。可视行 `end` 只到段落内容末尾，下一字节就是
/// 段落分隔符。
fn soft_hyphen_break_at(text: &str, end: usize) -> bool {
    end < text.len()
        && text[..end].ends_with('\u{00AD}')
        && text[end..]
            .chars()
            .next()
            .is_some_and(|ch| !y901_ui::is_paragraph_separator(ch))
}

/// 候选行尾是 soft hyphen 且后面还有正文时，绘制需要额外预留的连字符宽度。
fn soft_hyphen_extra_width(text: &str, start: usize, end: usize, hyphen_w: f32) -> f32 {
    if end > start && soft_hyphen_break_at(text, end) {
        hyphen_w.max(0.0)
    } else {
        0.0
    }
}

/// 行首禁则：跳过候选行首的空白簇后再判定。
fn kinsoku_line_start_forbidden(text: &str, boundaries: &[usize], mut index: usize) -> bool {
    let cluster_count = boundaries.len().saturating_sub(1);
    while index < cluster_count
        && cluster_is_whitespace(&text[boundaries[index]..boundaries[index + 1]])
    {
        index += 1;
    }
    index < cluster_count
        && y901_ui::wrap::is_line_start_forbidden(&text[boundaries[index]..boundaries[index + 1]])
}

/// 行尾禁则：跳过候选行尾的空白簇后再判定。
fn kinsoku_line_end_forbidden(
    text: &str,
    boundaries: &[usize],
    first_cluster: usize,
    mut index: usize,
) -> bool {
    let cluster_count = boundaries.len().saturating_sub(1);
    while index > first_cluster
        && index < cluster_count
        && cluster_is_whitespace(&text[boundaries[index]..boundaries[index + 1]])
    {
        index -= 1;
    }
    index < cluster_count
        && y901_ui::wrap::is_line_end_forbidden(&text[boundaries[index]..boundaries[index + 1]])
}

fn cell_wrap_ranges(
    logical: &str,
    context: &mut CellWrapContext,
    width_of: &mut impl FnMut(char) -> f32,
) -> f32 {
    // 含字面制表符的行必须按“当前行内像素位置”计算推进；宽度不再是字符的
    // 纯函数，因此绕过按字符缓存的快路径，改用制表位感知的簇折行。
    if !context.password && logical.contains('\t') {
        return cell_wrap_ranges_tabs(logical, context, width_of);
    }
    let CellWrapContext {
        width,
        wrap,
        word_wrap,
        password,
        mask_w,
        ascii_widths,
        ascii_known,
        ranges: out,
        ..
    } = context;
    let (width, wrap, word_wrap, password, mask_w) =
        (*width, *wrap, *word_wrap, *password, *mask_w);
    out.clear();

    // ---------- ASCII 快路径 ----------
    // 共享禁则表只含非 ASCII 标点，因此纯 ASCII 行不需要 cluster 扫描，
    // 也不会触发避头尾调整；但连字符/标点后的 UAX #14 断行机会仍必须生效，
    // 否则 `alpha-beta` 会被硬切成 `alpha-b` / `eta`。纯字母数字与空格
    // 的常见行继续走不分配机会表的原快路径。
    if logical.is_ascii() {
        let uax14_breaks: Vec<usize> = if wrap
            && word_wrap
            && !password
            && logical
                .bytes()
                .any(|byte| !byte.is_ascii_alphanumeric() && byte != b' ')
        {
            y901_ui::line_break_opportunities(logical)
                .into_iter()
                .filter(|offset| *offset > 0 && *offset < logical.len())
                .collect()
        } else {
            Vec::new()
        };
        let mut next_break = 0usize;
        let mut total = 0.0f32;
        let mut seg_start = 0usize;
        let mut w = 0.0f32;
        let mut last_break: Option<usize> = None;
        let mut since_break_w = 0.0f32;

        for (off, &byte) in logical.as_bytes().iter().enumerate() {
            while next_break < uax14_breaks.len() && uax14_breaks[next_break] <= off {
                let candidate = uax14_breaks[next_break];
                if candidate > seg_start {
                    last_break = Some(candidate);
                    since_break_w = 0.0;
                }
                next_break += 1;
            }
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
                let mut cut = match last_break {
                    Some(b) if word_wrap && b > seg_start && b <= off => b,
                    _ => off,
                };
                // 两种模式都不得产出纯空白行：字符模式仍按簇硬切，但
                // “整行只有空格”会让行数虚增且无法点中，和共享 wrap 语义冲突。
                if logical[seg_start..cut].trim_end().is_empty() {
                    cut = extend_past_ascii_whitespace(logical, cut);
                }
                if cut <= seg_start {
                    cut = (off + 1).min(logical.len());
                }
                out.push(seg_start..cut);
                seg_start = cut;
                w = if last_break == Some(cut) {
                    since_break_w
                } else {
                    0.0
                };
            }

            if word_wrap && byte == b' ' && !password {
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
            // SOFT HYPHEN 是零宽格式字符；断行点额外预留的 `-` 宽度在下面的
            // `hyphen_w` 里单独计入，不能再按普通字符累计一次。
            if ch == '\u{00AD}' {
                continue;
            }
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
            let hyphen_w = if !password
                && fit_end + 1 < cluster_count
                && logical[..boundaries[fit_end + 1]].ends_with('\u{00AD}')
            {
                width_of('-')
            } else {
                0.0
            };
            if w + cw + hyphen_w > width && fit_end > line_start {
                break;
            }
            w += cw;
            fit_end += 1;
        }

        let mut cut = fit_end;
        if word_wrap && fit_end < cluster_count {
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
                |index| kinsoku_line_start_forbidden(logical, &boundaries, index),
                |index| kinsoku_line_end_forbidden(logical, &boundaries, line_start, index),
            );
        }
        // 单 cluster 超宽时上面会强制放入；这里再兜底，保证任何情况下都前进。
        if cut <= line_start {
            cut = line_start + 1;
        }
        if logical[boundaries[line_start]..boundaries[cut]]
            .trim_end()
            .is_empty()
        {
            cut = extend_past_whitespace_clusters(logical, &boundaries, cut);
        }
        out.push(boundaries[line_start]..boundaries[cut]);
        line_start = cut;
    }
    total
}

/// 含字面制表符的逻辑行折行：制表位按**行内列**对齐。
///
/// 普通字符的宽度仍是逐字符实测值；`\t` 的推进是“跳到下一个制表位”，
/// 即 `(下一制表位列 × cell_w − 当前像素位置)`。因此宽度不再是字符的纯函数，
/// 不能复用上面的按字符缓存或预先物化的 `widths` 数组，必须在每一行内
/// 同时推进像素位置与列号。
fn cell_wrap_ranges_tabs(
    logical: &str,
    context: &mut CellWrapContext,
    width_of: &mut impl FnMut(char) -> f32,
) -> f32 {
    let CellWrapContext {
        width,
        wrap,
        word_wrap,
        password,
        mask_w,
        cell_w,
        tab_width,
        ranges: out,
        ..
    } = context;
    let (width, wrap, word_wrap, password, mask_w) =
        (*width, *wrap, *word_wrap, *password, *mask_w);
    let (cell_w, tab_width) = (*cell_w, (*tab_width).max(1));
    out.clear();

    let boundaries = y901_ui::cluster_boundaries(logical);
    let cluster_count = boundaries.len().saturating_sub(1);
    if cluster_count == 0 {
        out.push(0..logical.len());
        return 0.0;
    }
    let break_indices = uax14_cluster_breaks(logical, &boundaries);

    // 未折行的总宽（用于 `max_line_w` / 水平滚动）。
    let mut total = 0.0f32;
    let mut column = 0usize;
    for index in 0..cluster_count {
        let cluster = &logical[boundaries[index]..boundaries[index + 1]];
        for ch in cluster.chars() {
            let (advance, next_column) = tab_advance(
                ch, column, total, cell_w, tab_width, password, mask_w, width_of,
            );
            total += advance;
            column = next_column;
        }
    }

    if !wrap || width <= 0.0 {
        out.push(0..logical.len());
        return total;
    }

    let mut line_start = 0usize;
    while line_start < cluster_count {
        let mut fit_end = line_start;
        let mut pen = 0.0f32;
        let mut column = 0usize;
        while fit_end < cluster_count {
            let cluster = &logical[boundaries[fit_end]..boundaries[fit_end + 1]];
            let mut cw = 0.0f32;
            let mut next_pen = pen;
            let mut next_column = column;
            for ch in cluster.chars() {
                let (advance, after) = tab_advance(
                    ch,
                    next_column,
                    next_pen,
                    cell_w,
                    tab_width,
                    password,
                    mask_w,
                    width_of,
                );
                next_pen += advance;
                next_column = after;
                cw += advance;
            }
            // 断行判定用“推进后是否超过可用宽度”，与 ASCII/cell 快路径一致：
            // 恰好填满不算溢出。
            if pen + cw > width && fit_end > line_start {
                break;
            }
            pen = next_pen;
            column = next_column;
            fit_end += 1;
        }

        let mut cut = fit_end;
        if word_wrap && fit_end < cluster_count {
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
                |index| kinsoku_line_start_forbidden(logical, &boundaries, index),
                |index| kinsoku_line_end_forbidden(logical, &boundaries, line_start, index),
            );
        }
        if cut <= line_start {
            cut = line_start + 1;
        }
        if logical[boundaries[line_start]..boundaries[cut]]
            .trim_end()
            .is_empty()
        {
            cut = extend_past_whitespace_clusters(logical, &boundaries, cut);
        }
        out.push(boundaries[line_start]..boundaries[cut]);
        line_start = cut;
    }
    total
}

/// 一个字符在制表位折行中的推进量（像素）与推进后的列号。
///
/// `pen` 是当前行内像素位置，`column` 是当前显示列；制表位按
/// `column × cell_w` 的整数倍对齐，因此 `\t` 的推进是
/// `下一制表位列 × cell_w − pen`，不会因前面的宽字/比例字宽而漂移。
#[allow(clippy::too_many_arguments)]
fn tab_advance(
    ch: char,
    column: usize,
    pen: f32,
    cell_w: f32,
    tab_width: usize,
    password: bool,
    mask_w: f32,
    width_of: &mut impl FnMut(char) -> f32,
) -> (f32, usize) {
    if password {
        return (mask_w, column + 1);
    }
    if ch == '\t' {
        // 与 `TextArea::advance_in_line` 同一口径：制表位是像素空间的
        // `tab_width × cell_w` 整数倍，不是“列号 × 格宽”。
        let stop = (tab_width as f32 * cell_w).max(1.0);
        let target = (pen / stop).floor() * stop + stop;
        let next_column = (target / cell_w.max(1e-6)).round().max(0.0) as usize;
        return ((target - pen).max(0.0), next_column);
    }
    let span = cell_column_span(ch, column, tab_width, false);
    let advance = if ch == '\u{00AD}' {
        0.0
    } else {
        width_of(ch).max(0.0)
    };
    (advance, column + span)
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
    word_wrap: bool,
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
        // Character 模式跳过词机会，只在字素簇边界硬切。
        if word_wrap {
            if let Some(&candidate) = break_indices
                .iter()
                .take_while(|index| **index <= end)
                .filter(|index| **index > start)
                .last()
            {
                end = candidate;
            }
        }

        // shaped 路径同样执行共享避头尾；切点只允许前后挪一个 cluster。
        end = y901_ui::wrap::adjust_kinsoku_boundary(
            start,
            end,
            cluster_count,
            |index| kinsoku_line_start_forbidden(text, &boundaries, index),
            |index| kinsoku_line_end_forbidden(text, &boundaries, start, index),
        );
        if end <= start {
            end = start + 1;
        }
        if text[boundaries[start]..boundaries[end]]
            .trim_end()
            .is_empty()
        {
            end = extend_past_whitespace_clusters(text, &boundaries, end);
        }
        out.push(boundaries[start]..boundaries[end]);
        start = end;
    }
    if out.is_empty() {
        out.push(0..text.len());
    }
    out
}

/// 当前行只含空白时，把切点扩到首个非空白字素簇之后。
fn extend_past_whitespace_clusters(text: &str, boundaries: &[usize], cut: usize) -> usize {
    let cluster_count = boundaries.len().saturating_sub(1);
    let mut cluster = cut;
    while cluster < cluster_count {
        let slice = &text[boundaries[cluster]..boundaries[cluster + 1]];
        cluster += 1;
        if !slice.chars().all(char::is_whitespace) {
            break;
        }
    }
    cluster
}

/// ASCII 快路径版本：跳过后随空格并包含一个可见字节。
fn extend_past_ascii_whitespace(text: &str, mut cut: usize) -> usize {
    while cut < text.len() && text.as_bytes()[cut].is_ascii_whitespace() {
        cut += 1;
    }
    if cut < text.len() {
        cut += 1;
    }
    cut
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

/// 一个字符在当前显示列上的占格数（含 `\t` 跳到下一个制表位）。
///
/// `tab_width` 为制表位宽度（以**格**计）；密码模式下每个码点只占一格。
/// 返回值是**列跨度**，不是像素宽度：调用方用各自的格宽把它换算成像素。
fn cell_column_span(ch: char, column: usize, tab_width: usize, password: bool) -> usize {
    if password {
        return 1;
    }
    if ch == '\t' {
        let tab_width = tab_width.max(1);
        return tab_width - column % tab_width;
    }
    if is_zero_width_mark(ch) || ch == '\u{00AD}' {
        return 0;
    }
    if (ch as u32) >= 0x2E80 {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::Theme;
    use y901_ui::tree::TabRoute;
    use y901_ui::{
        CompositionAttribute, CompositionAttributeRange, EventPhase, FontGeneration, FontLanguage,
        FontMetrics, FontStyle, FontWeight, MouseButton, ShapedLineMetrics, TextCaret, UiTree,
    };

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
        if !widget.padding_explicit {
            widget.padding = Edges::symmetric(8.0, 4.0);
            widget.padding_explicit = true;
        }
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
        let mut area = TextArea::new("a")
            .with_text("iiiiWWWW")
            .padding(Edges::symmetric(8.0, 4.0));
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
        let mut area = TextArea::new("a")
            .with_text("iiii WWWW iiii WWWW")
            .padding(Edges::symmetric(8.0, 4.0));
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

    #[test]
    fn character_wrap_mode_ignores_word_boundaries() {
        // inner_w = 56 - 16 = 40 → 每行 5 个 ASCII 字符。
        let text = "aa bb cc";
        let mut word = TextArea::new("w").with_text(text);
        mount(&mut word, 56.0, 100.0);
        assert_eq!(
            cell_line_texts(&word, text),
            vec!["aa ", "bb cc"],
            "Word 模式优先在空格后的 UAX #14 机会断行"
        );

        let mut character = TextArea::new("c")
            .with_text(text)
            .wrap_mode(y901_ui::WrapMode::Character);
        mount(&mut character, 56.0, 100.0);
        assert_eq!(
            cell_line_texts(&character, text),
            vec!["aa bb", " cc"],
            "Character 模式只在字素簇边界硬切，不回到词边界"
        );
    }

    #[test]
    fn no_wrap_mode_keeps_a_long_line_single_until_scrolled() {
        let text = "aa bb cc dd";
        let mut area = TextArea::new("n")
            .with_text(text)
            .wrap_mode(y901_ui::WrapMode::NoWrap);
        mount(&mut area, 56.0, 100.0);
        assert_eq!(
            cell_line_texts(&area, text),
            vec![text],
            "NoWrap 不得自动折行，超宽部分靠水平滚动"
        );
        assert!(area.max_line_w > area.viewport_text_w());
    }

    #[test]
    fn shaped_wrap_respects_character_mode_without_break_opportunities() {
        let text = "aa bb cc";
        let word = shaped_wrap_ranges(text, 40.0, true, true, |start, end| {
            text[start..end].chars().count() as f32 * 8.0
        });
        let character = shaped_wrap_ranges(text, 40.0, true, false, |start, end| {
            text[start..end].chars().count() as f32 * 8.0
        });
        let word_lines: Vec<&str> = word.iter().map(|range| &text[range.clone()]).collect();
        let character_lines: Vec<&str> =
            character.iter().map(|range| &text[range.clone()]).collect();
        assert_eq!(word_lines, vec!["aa ", "bb cc"]);
        assert_eq!(character_lines, vec!["aa bb", " cc"]);
        assert_eq!(word_lines.concat(), text);
        assert_eq!(character_lines.concat(), text);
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

    /// 软连字符只在真实断行点显示：行内不显示，段落末尾也不显示。
    #[test]
    fn text_area_paints_hyphen_only_at_soft_hyphen_wrap() {
        let text = "hy\u{00AD}phen";
        let mut area = TextArea::new("a").with_text(text);
        // 正文宽 = 48 - 16 = 32px：`hy-` 与 `phen` 各占 24/32px，
        // 整行 `hyphen` 需要 48px，因此应在 soft hyphen 处断行。
        mount(&mut area, 48.0, 100.0);
        let lines = cell_line_texts(&area, text);
        assert_eq!(lines, ["hy\u{00AD}", "phen"], "应在 soft hyphen 后断行");

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.texts.iter().any(|line| line == "-"),
            "断行点必须补画可见连字符：{:?}",
            rec.texts
        );
        assert!(
            rec.texts.iter().any(|line| line == "phen"),
            "第二行正文应正常绘制：{:?}",
            rec.texts
        );
        assert_eq!(
            rec.texts.iter().filter(|line| *line == "-").count(),
            1,
            "只应在真实断行点画一个连字符：{:?}",
            rec.texts
        );
    }

    #[test]
    fn text_area_keeps_soft_hyphen_invisible_when_line_fits() {
        let text = "hy\u{00AD}phen";
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 100.0);
        assert_eq!(area.visual_line_count(), 1);

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            !rec.texts.iter().any(|line| line == "-"),
            "未断行时不得显示 soft hyphen：{:?}",
            rec.texts
        );
    }

    #[test]
    fn text_area_keeps_trailing_soft_hyphen_invisible_before_newline() {
        let text = "hy\u{00AD}\nnext";
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 100.0);

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            !rec.texts.iter().any(|line| line == "-"),
            "段落末尾的 soft hyphen 不是断行点：{:?}",
            rec.texts
        );
    }

    #[test]
    fn text_area_keeps_trailing_soft_hyphen_invisible_before_all_paragraph_separators() {
        for separator in [
            "\n", "\r", "\r\n", "\u{001C}", "\u{001D}", "\u{001E}", "\u{0085}", "\u{2028}",
            "\u{2029}",
        ] {
            let text = format!("hy\u{00AD}{separator}next");
            let mut area = TextArea::new(format!("a.sep.{separator:?}")).with_text(text);
            mount(&mut area, 240.0, 100.0);
            assert_eq!(area.visual_line_count(), 2, "分隔符 {separator:?}");

            let mut rec = Recorder::default();
            area.render(&mut rec);
            assert!(
                !rec.texts.iter().any(|line| line == "-"),
                "分隔符 {separator:?} 前的段落末尾 soft hyphen 不是断行点：{:?}",
                rec.texts
            );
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
    fn cell_wrap_kinsoku_skips_intervening_spaces() {
        let text = "中 ，中";
        let mut area = TextArea::new("a").with_text(text);
        // 外框 40px - 左右 padding 16px = 24px 正文宽：恰好放下“中 + 空格”。
        mount(&mut area, 40.0, 100.0);
        let lines = cell_line_texts(&area, text);
        assert_eq!(
            lines,
            ["中 ，", "中"],
            "避开空白后仍不得让逗号落到下一行行首"
        );
        assert!(
            lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line.trim_start())),
            "行首（跳过空白）不得是收尾标点：{lines:?}"
        );
        assert_eq!(lines.concat(), text);
    }

    #[test]
    fn shaped_wrap_kinsoku_skips_intervening_spaces() {
        let text = "中 ，中";
        let metrics = CountingShaped::new(8.0, 8.0);
        let mut area = TextArea::new("a").with_text(text).wrap(true);
        // 外框 32px - 左右 padding 16px = 16px 正文宽：恰好放下“中 + 空格”。
        mount_with(&mut area, &metrics, 32.0, 100.0);
        let lines = cell_line_texts(&area, text);
        assert_eq!(
            lines,
            ["中 ，", "中"],
            "shaped 路径的避头尾也必须跳过中间空白判定下一行行首"
        );
        assert!(
            lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line.trim_start())),
            "shaped 行首（跳过空白）不得是收尾标点：{lines:?}"
        );
        assert_eq!(lines.concat(), text);
    }

    #[test]
    fn shaped_wrap_kinsoku_avoids_forbidden_line_edges() {
        for (text, width) in [("中文，中文", 16.0), ("中《文", 16.0), ("「你好」", 16.0)]
        {
            let ranges = shaped_wrap_ranges(text, width, true, true, |start, end| {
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
        let ranges = shaped_wrap_ranges(text, 10.0, true, true, |start, end| {
            text[start..end].chars().count() as f32 * 10.0
        });
        let lines: Vec<&str> = ranges.iter().map(|range| &text[range.clone()]).collect();
        assert_eq!(lines, vec!["e\u{301}", "x"]);
    }

    #[test]
    fn shaped_wrap_never_emits_a_whitespace_only_line() {
        for text in ["  abc", " \t abc"] {
            let ranges = shaped_wrap_ranges(text, 8.0, true, true, |start, end| {
                text[start..end].chars().count() as f32 * 8.0
            });
            let lines: Vec<&str> = ranges.iter().map(|range| &text[range.clone()]).collect();
            assert!(
                lines.iter().all(|line| !line.trim_end().is_empty()),
                "{text:?} 不应产生纯空白行：{lines:?}"
            );
            assert_eq!(lines.concat(), text, "{text:?} 的软换行必须无损");
        }
    }

    #[test]
    fn cell_wrap_never_emits_a_whitespace_only_line() {
        for text in ["  abc", " \t abc"] {
            let mut area = TextArea::new("a").with_text(text);
            let mut cell_width = |_ch: char| 8.0f32;
            area.relayout_cells(&mut cell_width);
            let lines = cell_line_texts(&area, text);
            assert!(
                lines.iter().all(|line| !line.trim_end().is_empty()),
                "{text:?} 不应产生纯空白行：{lines:?}"
            );
            assert_eq!(lines.concat(), text, "{text:?} 的 cell 折行必须无损");
        }
    }

    #[test]
    fn shaped_wrap_work_scales_near_linearly_for_long_narrow_text() {
        fn layout_work(text: &str) -> usize {
            let metrics = CountingShaped::new(8.0, 8.0);
            let mut area = TextArea::new("a")
                .with_text(text)
                .padding(Edges::symmetric(8.0, 4.0));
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
    fn cell_wrap_uses_uax14_break_after_hyphen() {
        let text = "alpha-beta";
        let mut area = TextArea::new("a").with_text(text).wrap(true);
        // 72px 外框给出 56px 正文宽度（7 个 8px 等宽格）。
        mount(&mut area, 72.0, 100.0);
        assert_eq!(
            cell_line_texts(&area, text),
            ["alpha-", "beta"],
            "未启用 shaping 的 ASCII 快路径也必须消费 UAX #14 连字符断点"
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
    fn vertical_edge_jump_goal_column_semantics() {
        let text = "abcdef\nab\nabcdef";
        let mut area = TextArea::new("a").with_text(text);
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        // 第二行（"ab"，起始字节 7）第 1 列 → 按 ↓ 到第三行同列。
        area.buffer.set_cursor(8);
        area.goal_x = None;
        key(&mut area, Key::Down);
        assert_eq!(area.cursor(), 11, "第二行第 1 列下移到第三行同列");
        assert_eq!(area.goal_x, Some(8.0));

        // 最后一行再按 ↓：退化到全文末尾并清空目标列。
        key(&mut area, Key::Down);
        assert_eq!(area.cursor(), text.len(), "最后一行 ↓ 应退化到全文末尾");
        assert_eq!(area.goal_x, None, "越界跳转后不得保留旧的目标列");

        // 清空 goal_x 后 ↑ 必须按文末列（6 字符 = 48px）重新计算，
        // 而不是继续钉住上一步的列 1；第二行只有 2 列，应钳到行尾。
        key(&mut area, Key::Up);
        assert_eq!(
            area.cursor(),
            9,
            "清空 goal_x 后 ↑ 从文末列出发并钳到第二行行尾"
        );
        assert_eq!(area.goal_x, Some(48.0));

        // 第一行越界 ↑ 同样清空目标列：后续 ↓ 必须从文首列 0 出发。
        area.buffer.set_cursor(3);
        area.goal_x = None;
        key(&mut area, Key::Up);
        assert_eq!(area.cursor(), 0, "第一行 ↑ 应退化到全文开头");
        assert_eq!(area.goal_x, None);
        key(&mut area, Key::Down);
        assert_eq!(area.cursor(), 7, "越界后 ↓ 从文首列 0 落到第二行行首");
        assert_eq!(area.goal_x, Some(0.0));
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
    fn linear_replacement_preserves_selection_direction_and_one_undo_step() {
        let mut area = TextArea::new("linear.direction").with_text("abc\ndef");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_selection(5, 2);
        assert!(
            area.buffer.anchor() > area.buffer.cursor(),
            "测试必须从反向连续选区开始"
        );

        let revision = area.revision();
        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::Text("X".into())),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "abXef");
        assert_eq!((area.buffer.anchor(), area.buffer.cursor()), (3, 3));
        assert_eq!(area.buffer.undo_depth(), 1, "替换选区只能记一步撤销");
        assert!(area.revision() > revision, "真实正文修改必须 bump revision");

        assert_eq!(ctrl_key(&mut area, Key::Char('z')), EventResult::Redraw);
        assert_eq!(area.text(), "abc\ndef");
        assert_eq!(
            (area.buffer.anchor(), area.buffer.cursor()),
            (5, 2),
            "撤销必须恢复原选区方向"
        );
        assert_eq!(area.buffer.undo_depth(), 0);
        assert!(area.buffer.can_redo());

        assert_eq!(ctrl_key(&mut area, Key::Char('y')), EventResult::Redraw);
        assert_eq!(area.text(), "abXef");
        assert_eq!((area.buffer.anchor(), area.buffer.cursor()), (3, 3));
        assert_eq!(area.buffer.undo_depth(), 1);
    }

    #[test]
    fn noop_linear_edits_keep_revision_history_and_callbacks_unchanged() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let mut area = TextArea::new("linear.noop")
            .with_text("one\ntwo")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()))
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(0);
        let revision = area.revision();
        let text_epoch = area.text_epoch;

        assert_eq!(key(&mut area, Key::Backspace), EventResult::Handled);
        assert_eq!(
            ctrl_key(&mut area, Key::Backspace),
            EventResult::Handled,
            "文首按词退格必须是 no-op"
        );
        area.buffer.set_cursor(area.text().len());
        assert_eq!(key(&mut area, Key::Delete), EventResult::Handled);
        assert_eq!(
            ctrl_key(&mut area, Key::Delete),
            EventResult::Handled,
            "文末按词删除必须是 no-op"
        );
        assert_eq!(
            ctrl_key(&mut area, Key::Char('c')),
            EventResult::Handled,
            "无选区复制仍由控件消费"
        );
        assert_eq!(
            ctrl_key(&mut area, Key::Char('v')),
            EventResult::Handled,
            "空剪贴板粘贴必须是 no-op"
        );
        assert_eq!(ctrl_key(&mut area, Key::Char('z')), EventResult::Handled);
        assert_eq!(ctrl_key(&mut area, Key::Char('y')), EventResult::Handled);
        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::Text(String::new())),
            EventResult::Ignored
        );

        assert_eq!(area.text(), "one\ntwo");
        assert_eq!(area.revision(), revision);
        assert_eq!(area.text_epoch, text_epoch);
        assert_eq!(area.buffer.undo_depth(), 0);
        assert!(!area.buffer.can_redo());
        assert_eq!(calls.get(), 0, "no-op 不得触发 on_change");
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
    fn compose_snapshot_commit_is_one_undo_step_and_consumes_metadata() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let mut area = TextArea::new("ime.commit")
            .with_text("A")
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(1);

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "中",
            Some((0, 3)),
            Some(3),
            [y901_ui::CompositionAttributeRange {
                start: 0,
                end: 3,
                attribute: y901_ui::CompositionAttribute::TargetConverted,
            }],
            [y901_ui::CompositionClauseRange { start: 0, end: 3 }],
        ));
        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "A");
        assert_eq!(area.buffer.undo_depth(), 0);
        assert_eq!(area.preedit(), "中");

        let revision = area.revision();
        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::Text("中".into())),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "A中");
        assert!(area.preedit().is_empty());
        assert!(area.preedit.attributes().is_empty());
        assert!(area.preedit.clauses().is_empty());
        assert!(c.ime_candidate.is_none(), "提交后必须清掉候选窗锚点");
        assert_eq!(area.buffer.undo_depth(), 1, "IME 提交必须独立记一步撤销");
        assert_eq!(calls.get(), 1, "IME 提交必须触发一次 on_change");
        assert!(area.revision() > revision);

        assert_eq!(ctrl_key(&mut area, Key::Char('z')), EventResult::Redraw);
        assert_eq!(area.text(), "A");
        assert_eq!(area.buffer.undo_depth(), 0);
        assert_eq!(ctrl_key(&mut area, Key::Char('y')), EventResult::Redraw);
        assert_eq!(area.text(), "A中");
        assert_eq!(area.buffer.undo_depth(), 1);
    }

    #[test]
    fn ime_commit_prefers_text_event_over_stale_preedit() {
        let mut area = TextArea::new("ime.commit.text");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut preedit = Composition::empty();
        assert!(preedit.set("候補", Some((0, 6)), Some(6)));
        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(area.preedit(), "候補");

        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::Text("选".into())),
            EventResult::Redraw
        );
        assert_eq!(
            area.text(),
            "选",
            "平台提交文本就是最终正文，不能被旧 preedit 覆盖"
        );
        assert!(area.preedit().is_empty());
        assert_eq!(area.buffer.undo_depth(), 1);
        assert_eq!(ctrl_key(&mut area, Key::Char('z')), EventResult::Redraw);
        assert_eq!(area.text(), "");
    }

    #[test]
    fn compose_snapshot_retains_cursor_selection_and_candidate_anchor_in_text_area() {
        let mut area = TextArea::new("ime.snapshot.area");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut preedit = Composition::empty();
        assert!(preedit.set_with_metadata(
            "中a",
            Some((0, 3)),
            Some(3),
            [y901_ui::CompositionAttributeRange {
                start: 0,
                end: 3,
                attribute: y901_ui::CompositionAttribute::TargetConverted,
            }],
            [y901_ui::CompositionClauseRange { start: 0, end: 3 }],
        ));
        let mut c = ctx();
        let result = area.event(&mut c, &UiEvent::ComposeSnapshot(preedit));

        assert_eq!(result, EventResult::Redraw);
        assert_eq!(area.text(), "", "结构化预编辑不得进入多行正文");
        assert_eq!(area.preedit(), "中a");
        assert_eq!(area.preedit.cursor(), Some(3));
        assert_eq!(area.preedit.selection(), Some((0, 3)));
        assert_eq!(
            area.preedit.attributes(),
            &[y901_ui::CompositionAttributeRange {
                start: 0,
                end: 3,
                attribute: y901_ui::CompositionAttribute::TargetConverted,
            }],
            "多行控件必须保留组合属性元数据"
        );
        assert_eq!(
            area.preedit.clauses(),
            &[y901_ui::CompositionClauseRange { start: 0, end: 3 }]
        );
        let candidate = c.ime_candidate.expect("多行预编辑必须产生候选窗锚点");
        assert!(
            (candidate.x - 24.0).abs() < 0.01,
            "候选窗必须落在 preedit 光标后：8px padding + 16px CJK 宽度，实际 {}",
            candidate.x
        );
        assert!((candidate.y - 20.0).abs() < 0.01);

        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.fills
                .iter()
                .any(|rect| (rect.x - 24.0).abs() < 0.01 && (rect.w - 1.5).abs() < 0.01),
            "多行光标必须画在预编辑光标处：{:?}",
            rec.fills
        );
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
    fn rpc_insert_text_clears_preedit_and_redraws() {
        let mut area = TextArea::new("rpc.insert.text").with_text("a");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("ni".into()));
        assert_eq!(area.preedit(), "ni");

        let mut c = ctx();
        let result = area.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", "你"),
            },
        );
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(area.text(), "a你");
        assert!(
            area.preedit().is_empty(),
            "RPC insert_text 必须消费旧组合串"
        );
        assert!(c.ime_candidate.is_none(), "必须清掉候选窗锚点");
    }

    #[test]
    fn rpc_insert_text_noop_still_redraws_when_clearing_preedit() {
        let mut area = TextArea::new("rpc.insert.noop").with_text("a");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("ni".into()));

        let mut c = ctx();
        let result = area.event(
            &mut c,
            &UiEvent::Action {
                name: "insert_text".into(),
                args: Json::obj().set("text", ""),
            },
        );
        assert_eq!(result, EventResult::Redraw, "清掉可见预编辑必须重绘");
        assert_eq!(area.text(), "a", "空插入不得改动正文");
        assert!(area.preedit().is_empty());
        assert!(c.ime_candidate.is_none());

        let mut c = ctx();
        let result = area.event(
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
    fn set_text_selection_clearing_rect_selection_requests_redraw() {
        let mut area = TextArea::new("rect.selection.clear").with_text("abc");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.rect_selection = Some(RectangularSelection::new(
            Pos::new(8.0, 8.0),
            Pos::new(32.0, 24.0),
        ));

        let mut c = ctx();
        let result = area.event(
            &mut c,
            &UiEvent::Action {
                name: "set_text_selection".into(),
                args: Json::obj()
                    .set("text", "abc")
                    .set("anchor", 3usize)
                    .set("cursor", 3usize),
            },
        );
        assert_eq!(result, EventResult::Redraw, "清除矩形选区也必须重绘");
        assert!(area.rect_selection.is_none());
        assert_eq!(area.text(), "abc");
        assert_eq!(area.selection(), None);
        assert_eq!(area.buffer().undo_depth(), 0, "同文本写回不得产生撤销步骤");
    }

    #[test]
    fn char_and_enter_noop_at_length_cap_do_not_touch_epoch_or_callbacks() {
        let calls = Rc::new(Cell::new(0));
        let calls_for = Rc::clone(&calls);
        let limit = y901_ui::text::MAX_TEXT_LEN;
        let near_full = "a".repeat(limit - 1);
        let mut area = TextArea::new("limit.noop")
            .with_text(near_full)
            .on_change(move |_| calls_for.set(calls_for.get() + 1));
        focus(&mut area);
        area.buffer.set_cursor(area.text().len());
        let epoch = area.text_epoch;

        assert_eq!(
            key(&mut area, Key::Char('中')),
            EventResult::Handled,
            "剩余 1 字节放不下 3 字节字符，必须是 no-op"
        );
        assert_eq!(area.text().len(), limit - 1);
        assert_eq!(area.text_epoch, epoch);
        assert_eq!(calls.get(), 0, "no-op 不得触发 on_change");

        assert_eq!(key(&mut area, Key::Char('a')), EventResult::Redraw);
        assert_eq!(area.text().len(), limit);
        assert_eq!(area.text_epoch, epoch + 1);
        assert_eq!(calls.get(), 1);

        let full_epoch = area.text_epoch;
        assert_eq!(
            key(&mut area, Key::Char('b')),
            EventResult::Handled,
            "达到上限后的字符输入是 no-op"
        );
        assert_eq!(
            key(&mut area, Key::Enter),
            EventResult::Handled,
            "达到上限后的换行输入是 no-op"
        );
        assert_eq!(area.text().len(), limit);
        assert_eq!(area.text_epoch, full_epoch, "no-op 不得推进 text_epoch");
        assert_eq!(calls.get(), 1, "no-op 不得触发 on_change");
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
    fn paste_is_its_own_undo_step() {
        let mut area = TextArea::new("paste.undo")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        // 先连续打字，再立刻粘贴：两者不得合并成同一步撤销。
        area.buffer.insert_str("abc");
        assert_eq!(area.buffer.undo_depth(), 1, "连续打字应只有一步");
        area.clipboard.set("PASTE");
        assert!(ctrl_key(&mut area, Key::Char('v')).needs_redraw());
        assert_eq!(area.text(), "abcPASTE");
        assert_eq!(area.buffer.undo_depth(), 2, "粘贴必须另起一步撤销");

        assert!(ctrl_key(&mut area, Key::Char('z')).needs_redraw());
        assert_eq!(area.text(), "abc", "第一次撤销只撤粘贴");
        assert!(ctrl_key(&mut area, Key::Char('z')).needs_redraw());
        assert_eq!(area.text(), "", "第二次撤销才撤连续打字");
    }

    #[test]
    fn home_at_line_start_is_noop_without_redraw() {
        let mut area = TextArea::new("home.noop").with_text("abc\ndef");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(4); // 第二行行首
        assert!(
            !key(&mut area, Key::Home).needs_redraw(),
            "已在行首按 Home 不应请求重绘"
        );
        assert_eq!(area.cursor(), 4);

        area.buffer.set_cursor(7); // 第二行行尾
        assert!(
            !key(&mut area, Key::End).needs_redraw(),
            "已在行尾按 End 不应请求重绘"
        );
        assert_eq!(area.cursor(), 7);

        area.buffer.set_cursor(0);
        assert!(key(&mut area, Key::End).needs_redraw(), "真正移动才重绘");
        assert_eq!(area.cursor(), 3);
    }

    #[test]
    fn single_line_outdent_removes_leading_tab() {
        let mut area = TextArea::new("tab.outdent").with_text("\tab");
        mount(&mut area, 240.0, 100.0);
        area.buffer.set_cursor(1);
        assert!(area.outdent());
        assert_eq!(area.text(), "ab", "Shift+Tab 必须吃掉行首字面制表符");
        assert_eq!(area.cursor(), 0);
        assert!(area.buffer.undo());
        assert_eq!(area.text(), "\tab");
    }

    #[test]
    fn tab_advances_to_next_stop_in_hit_test() {
        // Mono：ASCII 8px、制表位 4 格 → 32px 一个制表位。
        let mut area = TextArea::new("tab.hit").with_text("\ta").tab_width(4);
        mount(&mut area, 240.0, 100.0);
        area.relayout(&Mono);
        assert!(
            (area.x_in_line(0, 1) - 32.0).abs() <= 0.01,
            "制表符后的字符必须从 32px 开始：{}",
            area.x_in_line(0, 1)
        );
        assert_eq!(
            area.byte_of_line_x(0, 10.0),
            0,
            "落在制表符前半段应吸附到制表符之前"
        );
        assert_eq!(
            area.byte_of_line_x(0, 20.0),
            1,
            "越过制表符中点应吸附到制表符之后"
        );
    }

    #[test]
    fn tab_stop_depends_on_current_column_not_a_fixed_width() {
        // "ab\tc"：a/b 各 8px，制表符从 16px 跳到 32px（4 格 × 8px）。
        let mut area = TextArea::new("tab.column").with_text("ab\tc").tab_width(4);
        mount(&mut area, 240.0, 100.0);
        area.relayout(&Mono);
        assert!(
            (area.x_in_line(0, 3) - 32.0).abs() <= 0.01,
            "制表位必须按当前列对齐：{}",
            area.x_in_line(0, 3)
        );
        // 行首制表符同样跳到 32px，而不是固定加 32px。
        let mut leading = TextArea::new("tab.leading").with_text("\ta").tab_width(4);
        mount(&mut leading, 240.0, 100.0);
        leading.relayout(&Mono);
        assert!((leading.x_in_line(0, 1) - 32.0).abs() <= 0.01);
    }

    #[test]
    fn tab_wrap_breaks_after_the_stop_and_keeps_source_offsets() {
        // 正文宽 32px：`a`(8) + 制表位跳到 32 + `b`(8) 超过宽度，
        // 断点必须在制表符之后、`b` 之前，且源码偏移保持为 0..2 / 2..3。
        let mut area = TextArea::new("tab.wrap")
            .with_text("a\tb")
            .tab_width(4)
            .wrap(true);
        mount(&mut area, 48.0, 100.0);
        area.relayout(&Mono);
        assert_eq!(area.visual_line_count(), 2, "{:?}", area.lines);
        assert_eq!(area.lines[0].start, 0);
        assert_eq!(area.lines[0].end, 2, "第一行必须包含制表符");
        assert_eq!(area.lines[1].start, 2);
        assert_eq!(area.lines[1].end, 3);
    }

    #[test]
    fn tab_is_not_drawn_and_following_text_starts_at_the_stop() {
        let mut area = TextArea::new("tab.render").with_text("a\tb").tab_width(4);
        mount(&mut area, 240.0, 100.0);
        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.texts.iter().any(|t| t == "a"),
            "制表符前的片段必须绘制：{:?}",
            rec.texts
        );
        assert!(
            rec.texts.iter().any(|t| t == "b"),
            "制表符后的片段必须绘制：{:?}",
            rec.texts
        );
        assert!(
            rec.texts.iter().all(|t| !t.contains('\t')),
            "制表符本身不得交给后端：{:?}",
            rec.texts
        );
        let b_index = rec.texts.iter().position(|t| t == "b").expect("第二个片段");
        // 正文左缘 = 内边距 8px；`b` 从制表位 32px 开始 → 屏幕 x = 40。
        assert!(
            (rec.origins[b_index].x - 40.0).abs() <= 0.01,
            "制表符后的文字必须从制表位开始：{}",
            rec.origins[b_index].x
        );
    }

    #[test]
    fn tabbed_shaped_line_builds_segments_and_paints_at_tab_stops() {
        let mut area = TextArea::new("tab.shaped").with_text("a\tb").tab_width(4);
        mount_with(&mut area, &MixedBidiShaped, 240.0, 100.0);

        let shape = area.line_shapes[0]
            .as_ref()
            .expect("含制表符的行必须保留 shaped 分段");
        assert_eq!(shape.segments.len(), 2);
        assert_eq!(shape.segments[0].range, 0..1);
        assert_eq!(shape.segments[0].x, 0.0);
        assert_eq!(shape.segments[0].width, 8.0);
        assert_eq!(shape.segments[1].range, 2..3);
        assert_eq!(shape.segments[1].x, 32.0);
        assert_eq!(shape.segments[1].width, 8.0);
        assert_eq!(
            shape.tabs,
            vec![LineTabStop {
                offset: 1,
                x0: 8.0,
                x1: 32.0,
            }]
        );
        assert_eq!(shape.width, 40.0);
        assert_eq!(
            shape.carets,
            vec![
                TextCaret { offset: 0, x: 0.0 },
                TextCaret { offset: 1, x: 8.0 },
                TextCaret { offset: 2, x: 32.0 },
                TextCaret { offset: 3, x: 40.0 },
            ]
        );

        assert_eq!(area.x_in_line(0, 2), 32.0);
        assert_eq!(area.byte_of_line_x(0, 12.0), 1);
        assert_eq!(area.byte_of_line_x(0, 25.0), 2);
        assert_eq!(
            area.selection_spans_for_line(&MixedBidiShaped, 0, 1, 2),
            vec![(8.0, 32.0)],
            "选中制表符必须高亮完整制表位间隙"
        );
        assert_eq!(
            area.selection_spans_for_line(&MixedBidiShaped, 0, 0, 3),
            vec![(0.0, 40.0)],
            "跨制表符选区必须覆盖两端分段与间隙"
        );

        let mut rec = ShapedRecorder::default();
        area.render(&mut rec);
        assert_eq!(
            rec.lines.len(),
            2,
            "每个非空 shaped 分段各调用一次 draw_text_line：{:?}",
            rec.lines
        );
        assert_eq!(rec.lines[0].1, "a");
        assert_eq!(rec.lines[1].1, "b");
        assert!((rec.lines[0].0.x - 8.0).abs() <= 0.01);
        assert!((rec.lines[1].0.x - 40.0).abs() <= 0.01);
        assert!(
            rec.plain.is_empty(),
            "shaped 制表符行不得退回 draw_text：{:?}",
            rec.plain
        );
        assert!(
            rec.lines.iter().all(|line| !line.1.contains('\t')),
            "制表符本身不得交给文本后端"
        );
    }

    #[test]
    fn tabbed_shaped_line_preserves_mixed_bidi_run_geometry() {
        let text = "aאב\tb";
        let mut area = TextArea::new("tab.bidi").with_text(text).tab_width(4);
        mount_with(&mut area, &MixedBidiShaped, 260.0, 100.0);

        let shape = area.line_shapes[0]
            .as_ref()
            .expect("混合 bidi + tab 行必须使用 shaped 分段");
        assert_eq!(shape.direction, TextDirection::Ltr);
        assert_eq!(shape.segments.len(), 2);
        assert_eq!(shape.segments[0].range, 0..5);
        assert_eq!(shape.segments[0].width, 24.0);
        assert_eq!(shape.segments[1].range, 6..7);
        assert_eq!(shape.segments[1].x, 32.0);
        assert_eq!(
            shape.tabs,
            vec![LineTabStop {
                offset: 5,
                x0: 24.0,
                x1: 32.0,
            }]
        );
        assert_eq!(shape.width, 40.0);
        assert!(
            shape.segments[0]
                .runs
                .iter()
                .any(|run| run.direction == TextDirection::Rtl),
            "分段内必须保留 RTL 视觉 run：{:?}",
            shape.segments[0].runs
        );
        assert_eq!(
            area.selection_spans_for_line(&MixedBidiShaped, 0, 1, 5),
            vec![(8.0, 24.0)],
            "选中的希伯来字母必须落在其 shaped 视觉 run 内"
        );
        assert_eq!(
            area.byte_of_line_x(0, 18.0),
            3,
            "命中 RTL 分段内部时使用 shaped 光标几何"
        );
        assert_eq!(area.x_in_line(0, 6), 32.0);
    }

    #[test]
    fn rtl_paragraph_with_tab_keeps_bidi_segments_and_stop_geometry() {
        let text = "אב\tc";
        let mut area = TextArea::new("tab.rtl").with_text(text).tab_width(4);
        mount_with(&mut area, &MixedBidiShaped, 260.0, 100.0);

        let shape = area.line_shapes[0]
            .as_ref()
            .expect("RTL 段落同样必须走 shaped 制表符路径");
        assert_eq!(shape.direction, TextDirection::Rtl);
        assert_eq!(shape.segments.len(), 2);
        assert_eq!(shape.segments[0].range, 0..4);
        assert_eq!(shape.segments[0].width, 16.0);
        assert_eq!(shape.segments[1].range, 5..6);
        assert_eq!(shape.segments[1].x, 32.0);
        assert_eq!(
            shape.tabs,
            vec![LineTabStop {
                offset: 4,
                x0: 16.0,
                x1: 32.0,
            }]
        );
        assert_eq!(shape.width, 40.0);
        assert_eq!(
            area.selection_spans_for_line(&MixedBidiShaped, 0, 0, 4),
            vec![(0.0, 16.0)]
        );
        assert_eq!(area.x_in_line(0, 5), 32.0);
    }

    #[test]
    fn tabbed_shaped_wrap_resets_stops_on_continuation_and_keeps_offsets() {
        let text = "a\tb\tc";
        let mut area = TextArea::new("tab.wrap.shaped")
            .with_text(text)
            .tab_width(4)
            .wrap(true)
            .wrap_mode(y901_ui::WrapMode::Character);
        // 正文宽 32px：`a\t`、`b\t` 各占满一行，`c` 落到第三行。
        mount_with(&mut area, &MixedBidiShaped, 48.0, 100.0);

        assert_eq!(area.visual_line_count(), 3);
        assert_eq!(
            area.lines
                .iter()
                .map(|line| line.start..line.end)
                .collect::<Vec<_>>(),
            vec![0..2, 2..4, 4..5]
        );

        let first = area.line_shapes[0].as_ref().expect("第一行 shaped");
        assert_eq!(first.segments.len(), 1);
        assert_eq!(first.segments[0].range, 0..1);
        assert_eq!(first.tabs[0].offset, 1);
        assert_eq!((first.tabs[0].x0, first.tabs[0].x1), (8.0, 32.0));
        assert_eq!(first.width, 32.0);

        let second = area.line_shapes[1].as_ref().expect("续行 shaped");
        assert_eq!(second.segments.len(), 1);
        assert_eq!(second.segments[0].range, 0..1);
        assert_eq!(second.segments[0].x, 0.0);
        assert_eq!(second.segments[0].width, 8.0);
        assert_eq!(second.tabs[0].offset, 1);
        assert_eq!(
            (second.tabs[0].x0, second.tabs[0].x1),
            (8.0, 32.0),
            "续行的制表位必须从可视行左缘重新计算"
        );
        assert_eq!(second.width, 32.0);
        assert_eq!(area.x_in_line(1, 4), 32.0);
        assert_eq!(
            area.selection_spans_for_line(&MixedBidiShaped, 1, 2, 4),
            vec![(0.0, 32.0)]
        );

        let third = area.line_shapes[2].as_ref().expect("第三行 shaped");
        assert_eq!(third.segments.len(), 1);
        assert!(third.tabs.is_empty());
        assert_eq!(third.width, 8.0);

        let mut rec = ShapedRecorder::default();
        area.render(&mut rec);
        assert_eq!(
            rec.lines
                .iter()
                .map(|line| line.1.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
        assert!(rec.plain.is_empty());
    }

    #[test]
    fn tabbed_shaped_no_wrap_keeps_full_advance_and_one_visual_line() {
        let text = "a\tbbbbbb";
        let mut area = TextArea::new("tab.nowrap.shaped")
            .with_text(text)
            .tab_width(4)
            .wrap(true)
            .wrap_mode(y901_ui::WrapMode::NoWrap);
        mount_with(&mut area, &MixedBidiShaped, 48.0, 100.0);

        assert_eq!(area.visual_line_count(), 1);
        let shape = area.line_shapes[0].as_ref().expect("NoWrap 仍须 shaped");
        assert_eq!(shape.segments.len(), 2);
        assert_eq!(shape.segments[1].x, 32.0);
        assert_eq!(shape.segments[1].width, 48.0);
        assert_eq!(shape.width, 80.0);
        assert_eq!(area.max_line_w, 80.0);
    }

    #[test]
    fn tabbed_shaped_word_wrap_uses_uax14_break_after_tab() {
        let text = "a\tbb cc";
        let mut area = TextArea::new("tab.word.shaped")
            .with_text(text)
            .tab_width(4)
            .wrap(true)
            .wrap_mode(y901_ui::WrapMode::Word);
        // 正文宽 40px：`a\tb` 恰好填满，但 Tab 后是 UAX #14 词边界，
        // 因此第一行停在制表符后，后一行放完整的 `bb cc`。
        mount_with(&mut area, &MixedBidiShaped, 56.0, 100.0);

        assert_eq!(area.visual_line_count(), 2);
        assert_eq!(
            area.lines
                .iter()
                .map(|line| line.start..line.end)
                .collect::<Vec<_>>(),
            vec![0..2, 2..7]
        );
        let first = area.line_shapes[0].as_ref().expect("第一行 shaped");
        assert_eq!(first.width, 32.0);
        assert_eq!(first.segments.len(), 1);
        assert_eq!(first.tabs.len(), 1);
        let second = area.line_shapes[1].as_ref().expect("续行 shaped");
        assert_eq!(second.width, 40.0);
        assert!(second.tabs.is_empty());
        assert_eq!(area.x_in_line(1, 3), 8.0, "制表符后的续行从第一列重新开始");
    }

    #[test]
    fn same_frame_approximate_relayout_keeps_tabbed_bidi_geometry() {
        let mut area = TextArea::new("tab.approx").with_text("aאב\tb").tab_width(4);
        mount_with(&mut area, &MixedBidiShaped, 260.0, 100.0);
        area.relayout_cells(cell_width);

        let shape = area.line_shapes[0]
            .as_ref()
            .expect("事件阶段近似也必须保留 shaped 制表符几何");
        assert_eq!(shape.direction, TextDirection::Ltr);
        assert_eq!(shape.segments.len(), 2);
        assert_eq!(shape.segments[0].width, 24.0);
        assert_eq!(shape.segments[1].x, 32.0);
        assert_eq!(
            shape.tabs,
            vec![LineTabStop {
                offset: 5,
                x0: 24.0,
                x1: 32.0,
            }]
        );
        assert_eq!(shape.width, 40.0);
        assert_eq!(area.x_in_line(0, 6), 32.0);
    }

    #[test]
    fn bidi_same_byte_affinity_move_requests_redraw() {
        // "aאבb" 的 byte 1 有两个视觉停靠点（x=8 与 x=24）。去重表只保留
        // x=8；导航选中另一侧时字节不变、X 变，必须仍然算移动并请求重绘。
        let text = "aאבb";
        let mut area = TextArea::new("bidi.affinity").with_text(text);
        mount_with(&mut area, &MixedBidiShaped, 360.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(1);
        assert!(
            (area.cursor_x_in_line(0, 1) - 8.0).abs() <= 0.01,
            "无 hint 时走去重表的一侧"
        );

        // 同一字节换到另一视觉侧：字节没变，但几何变了。
        assert!(
            area.move_caret_to(1, Some((1, 24.0)), false),
            "同字节换侧必须报告为移动"
        );
        assert_eq!(area.buffer.cursor(), 1);
        assert!(
            (area.cursor_x_in_line(0, 1) - 24.0).abs() <= 0.01,
            "换侧后 cursor_x 必须沿用新 hint"
        );

        // 同一字节、同一侧：真正的 no-op，不得报告移动。
        assert!(
            !area.move_caret_to(1, Some((1, 24.0)), false),
            "同字节同侧不应报告移动"
        );

        // 键盘路径仍按视觉停靠点前进，并且每次几何变化都请求重绘。
        area.buffer.set_cursor(0);
        let mut previous_x = area.cursor_x_in_line(0, 0);
        let mut same_byte_affinity_seen = false;
        for _ in 0..4 {
            assert!(key(&mut area, Key::Right).needs_redraw());
            let x = area.cursor_x_in_line(0, area.cursor());
            if (x - previous_x).abs() > 0.01 && area.buffer.cursor() == 1 {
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
    fn rectangular_copy_preserves_blank_lines() {
        let mut area = TextArea::new("rect.blank")
            .with_text("ab\n\ncd")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        // 从第一行第 0 列拖到第三行第 1 列，纵向跨过空逻辑行。
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 4.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(16.0, 40.5),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(16.0, 40.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        assert_eq!(
            area.rectangular_ranges(),
            vec![0..1, 4..5],
            "空逻辑行没有字符，不产生区间"
        );
        assert!(ctrl_key(&mut area, Key::Char('c')).is_handled());
        assert_eq!(
            area.clipboard.get().as_deref(),
            Some("a\n\nc"),
            "块复制必须保留空行占位"
        );
    }

    #[test]
    fn tab_with_rect_selection_indents_lines_not_inserts_text() {
        let mut area = TextArea::new("rect.tab")
            .with_text("ab\ncd")
            .tab_indents(true);
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut c = ctx();
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(8.0, 4.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(16.0, 24.5),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(16.0, 24.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        assert!(!area.rectangular_ranges().is_empty());
        let undo_depth = area.buffer.undo_depth();
        assert!(key(&mut area, Key::Tab).needs_redraw());
        assert_eq!(
            area.text(),
            "    ab\n    cd",
            "矩形选区下 Tab 必须按逻辑行缩进，而不是替换整块正文"
        );
        assert!(area.rect_selection.is_none(), "缩进后应清除矩形状态");
        assert_eq!(
            area.buffer.undo_depth(),
            undo_depth + 1,
            "块缩进仍必须只形成一个撤销步骤"
        );
    }

    #[test]
    fn alt_drag_rectangular_selection_maps_columns_ranges_and_render_rects() {
        let mut area = TextArea::new("a")
            .with_text("abc\ndef")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut c = ctx();
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 4.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        assert!(area.rectangular_ranges().is_empty(), "按下瞬间选区宽度为 0");
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(32.0, 35.5),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(32.0, 35.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );

        assert_eq!(area.rectangular_ranges(), vec![1..3, 5..7]);
        assert_eq!(area.buffer.selection(), None, "矩形选区不复用连续选区");
        assert_eq!(area.selection(), None);

        let result = ctrl_key(&mut area, Key::Char('c'));
        assert!(matches!(result, EventResult::Handled));
        assert_eq!(area.clipboard.get().as_deref(), Some("bc\nef"));

        let mut rec = Recorder::default();
        area.render(&mut rec);
        let expected_selection = Theme::DARK.style(Role::TEXT_INPUT, State::Normal).selection;
        let selection_fills: Vec<Rect> = rec
            .colored_fills
            .iter()
            .filter(|(_, color)| *color == expected_selection)
            .map(|(rect, _)| *rect)
            .collect();
        // 两条被覆盖行的矩形在 y=20 处相接；绘制前取几何并集，因此应得到
        // 一个不重叠的矩形，而不是两次半透明混合出更深的交界带。
        assert_eq!(
            selection_fills.len(),
            1,
            "相接的矩形必须合并为一次合成：{selection_fills:?}"
        );
        let actual = selection_fills[0];
        let expected = Rect::new(16.0, 4.5, 16.0, 31.0);
        assert!((actual.x - expected.x).abs() < 0.01, "{actual:?}");
        assert!((actual.y - expected.y).abs() < 0.01, "{actual:?}");
        assert!((actual.w - expected.w).abs() < 0.01, "{actual:?}");
        assert!((actual.h - expected.h).abs() < 0.01, "{actual:?}");
    }

    #[test]
    fn alt_drag_rectangular_cut_typing_and_escape_follow_rectangular_ranges() {
        let mut area = TextArea::new("a")
            .with_text("abc\ndef\nghi")
            .with_clipboard(Box::new(crate::text_input::MemoryClipboard::default()));
        mount(&mut area, 240.0, 120.0);
        focus(&mut area);
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 4.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(24.0, 51.5),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(24.0, 51.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        assert_eq!(area.rectangular_ranges(), vec![1..2, 5..6, 9..10]);

        assert!(ctrl_key(&mut area, Key::Char('x')).needs_redraw());
        assert_eq!(area.clipboard.get().as_deref(), Some("b\ne\nh"));
        assert_eq!(area.text(), "ac\ndf\ngi");
        assert_eq!(area.buffer.undo_depth(), 1, "整个矩形剪切只记一步撤销");
        assert!(area.rect_selection.is_none());

        assert!(ctrl_key(&mut area, Key::Char('z')).needs_redraw());
        assert_eq!(area.text(), "abc\ndef\nghi");
        assert!(ctrl_key(&mut area, Key::Char('y')).needs_redraw());
        assert_eq!(area.text(), "ac\ndf\ngi");

        area.set_text("abc\ndef\nghi");
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 4.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(24.0, 51.5),
            },
        );
        assert_eq!(area.rectangular_ranges(), vec![1..2, 5..6, 9..10]);
        area.event(&mut c, &UiEvent::Text("Z".into()));
        assert_eq!(area.text(), "aZc\ndf\ngi");
        assert_eq!(area.buffer.cursor(), 2);
        assert_eq!(area.buffer.undo_depth(), 1, "替换整块矩形只记一步撤销");
        assert!(area.rect_selection.is_none());

        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(16.0, 4.5),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(24.0, 51.5),
            },
        );
        let escaped = key(&mut area, Key::Escape);
        assert!(escaped.needs_redraw());
        assert!(area.rect_selection.is_none(), "Escape 必须退出矩形选区");
        assert_eq!(area.buffer.selection(), None);
        assert_eq!(area.text(), "aZc\ndf\ngi", "Escape 不修改正文");
    }

    #[test]
    fn rectangular_copy_does_not_insert_fake_newlines_at_soft_wraps() {
        let mut area = TextArea::new("a").with_text("abcdef").wrap(true);
        // inner_w = 24px、每字符 8px：视觉行是 "abc" 与 "def"。
        mount(&mut area, 40.0, 100.0);
        assert_eq!(cell_line_texts(&area, "abcdef"), ["abc", "def"]);
        assert!(
            area.lines
                .iter()
                .all(|line| line.number.is_none() || line.number == Some(1)),
            "两条可视行必须属于同一逻辑行"
        );

        // 选第二列（x ∈ [8,16)），两段都覆盖到。
        area.rect_selection = Some(RectangularSelection::new(
            Pos::new(8.0, 0.0),
            Pos::new(16.0, area.line_h * 2.0),
        ));
        assert_eq!(area.rectangular_ranges(), vec![1..2, 4..5]);
        assert_eq!(
            area.rectangular_selected_text().as_deref(),
            Some("be"),
            "软换行不是硬换行，复制不得插入原文不存在的 \\n"
        );

        // 真逻辑行之间仍必须插入一个换行。
        let mut multiline = TextArea::new("a").with_text("ab\ncd");
        mount(&mut multiline, 240.0, 100.0);
        multiline.rect_selection = Some(RectangularSelection::new(
            Pos::new(0.0, 0.0),
            Pos::new(16.0, multiline.line_h * 2.0),
        ));
        assert_eq!(
            multiline.rectangular_selected_text().as_deref(),
            Some("ab\ncd")
        );
    }

    #[test]
    fn rectangular_ranges_keep_both_visual_stops_at_a_bidi_run_boundary() {
        let text = "aאבb";
        let mut area = TextArea::new("bidi.rect").with_text(text);
        mount(&mut area, 240.0, 100.0);
        // 手工给出段落级视觉 run 与全部停靠点：逻辑偏移 1 与 5 都各有两个
        // 视觉 X（离开/进入相邻 run）。按 offset 去重会丢掉其中一个。
        area.lines = vec![VisLine {
            start: 0,
            end: text.len(),
            number: Some(1),
        }];
        area.line_shapes = vec![Some(LineShape {
            width: 32.0,
            carets: vec![
                TextCaret { offset: 0, x: 0.0 },
                TextCaret { offset: 1, x: 8.0 },
                TextCaret { offset: 3, x: 16.0 },
                TextCaret { offset: 5, x: 24.0 },
                TextCaret { offset: 6, x: 32.0 },
            ],
            visual_carets: vec![
                VisualCaretStop {
                    caret: TextCaret { offset: 0, x: 0.0 },
                    run_index: 0,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 1, x: 8.0 },
                    run_index: 0,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 1, x: 24.0 },
                    run_index: 1,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 3, x: 16.0 },
                    run_index: 1,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 5, x: 8.0 },
                    run_index: 1,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 5, x: 24.0 },
                    run_index: 2,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 6, x: 32.0 },
                    run_index: 2,
                },
            ],
            glyphs: Vec::new(),
            direction: TextDirection::Ltr,
            runs: vec![
                TextRun {
                    range: 0..1,
                    direction: TextDirection::Ltr,
                },
                TextRun {
                    range: 1..5,
                    direction: TextDirection::Rtl,
                },
                TextRun {
                    range: 5..6,
                    direction: TextDirection::Ltr,
                },
            ],
            segments: Vec::new(),
            tabs: Vec::new(),
        })];

        // 视觉列 [16,24) 正好覆盖 RTL run 的 "א"（逻辑 1..3）。
        // 若按逻辑 offset 去重，会错误地把相邻的 "a" 与 "b" 也纳入。
        area.rect_selection = Some(RectangularSelection::new(
            Pos::new(16.0, 0.0),
            Pos::new(24.0, 16.0),
        ));
        assert_eq!(
            area.rectangular_ranges(),
            vec![1..3],
            "bidi run 边界的两个视觉停靠点必须都参与切片"
        );
        assert_eq!(area.rectangular_selected_text().as_deref(), Some("א"));
    }

    #[test]
    fn rectangular_ranges_expand_partial_ligature_to_the_full_shaping_cluster() {
        let text = "fix";
        let mut area = TextArea::new("lig").with_text(text);
        mount(&mut area, 240.0, 100.0);
        area.lines = vec![VisLine {
            start: 0,
            end: text.len(),
            number: Some(1),
        }];
        area.line_shapes = vec![Some(LineShape {
            width: 24.0,
            carets: vec![
                TextCaret { offset: 0, x: 0.0 },
                TextCaret { offset: 1, x: 8.0 },
                TextCaret { offset: 2, x: 16.0 },
                TextCaret { offset: 3, x: 24.0 },
            ],
            visual_carets: vec![
                VisualCaretStop {
                    caret: TextCaret { offset: 0, x: 0.0 },
                    run_index: 0,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 1, x: 8.0 },
                    run_index: 0,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 2, x: 16.0 },
                    run_index: 0,
                },
                VisualCaretStop {
                    caret: TextCaret { offset: 3, x: 24.0 },
                    run_index: 0,
                },
            ],
            // "fi" 连字：字形簇从 0 开始，下一簇从 2 开始。
            glyphs: vec![
                TextGlyph {
                    offset: 0,
                    face: 0,
                    glyph: 1,
                    x: 0.0,
                    y: 0.0,
                },
                TextGlyph {
                    offset: 2,
                    face: 0,
                    glyph: 2,
                    x: 16.0,
                    y: 0.0,
                },
            ],
            direction: TextDirection::Ltr,
            runs: vec![TextRun {
                range: 0..3,
                direction: TextDirection::Ltr,
            }],
            segments: Vec::new(),
            tabs: Vec::new(),
        })];

        area.rect_selection = Some(RectangularSelection::new(
            Pos::new(8.0, 0.0),
            Pos::new(16.0, 16.0),
        ));
        assert_eq!(
            area.rectangular_ranges(),
            vec![0..2],
            "只命中连字的一半时必须扩到完整 shaping 簇"
        );
        assert_eq!(area.rectangular_selected_text().as_deref(), Some("fi"));
    }

    #[test]
    fn alt_click_without_drag_keeps_caret_position_for_followup_typing() {
        let mut area = TextArea::new("a").with_text("abc");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(24.0, 12.0),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(24.0, 12.0),
            },
        );
        area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(24.0, 12.0),
                button: MouseButton::Left,
                modifiers: alt,
            },
        );
        assert_eq!(area.buffer.cursor(), 2);
        assert!(area.rectangular_ranges().is_empty());

        area.event(&mut c, &UiEvent::Text("Z".into()));
        assert_eq!(area.text(), "abZc");
        assert_eq!(area.buffer.cursor(), 3);
        assert!(area.rect_selection.is_none());
        assert_eq!(area.buffer.undo_depth(), 1);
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
    fn disabled_area_keeps_state_and_omits_actions() {
        let enabled = TextArea::new("a").label("Notes").semantics();
        assert!(enabled
            .actions
            .iter()
            .any(|action| action.name == "set_text"));
        assert!(enabled.actions.iter().any(|action| action.name == "focus"));

        let disabled = TextArea::new("a")
            .label("Notes")
            .with_text("hello")
            .disabled(true)
            .semantics();
        assert!(disabled.disabled);
        assert_eq!(disabled.value, "hello");
        assert!(disabled.actions.is_empty());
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
        if !area.padding_explicit {
            area.padding = Edges::symmetric(8.0, 4.0);
            area.padding_explicit = true;
        }
        let mut cache = LayoutCache::new();
        area.measure(metrics, Constraints::loose(Size::new(w, h)), &mut cache);
        area.arrange(Rect::new(0.0, 0.0, w, h), metrics, &mut cache);
    }

    #[derive(Default)]
    struct StrictFailureMetrics {
        measured: RefCell<Vec<String>>,
        legacy_shaped: RefCell<Vec<String>>,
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
    fn strict_shaping_failure_clears_text_area_without_legacy_fallback() {
        let text = "e\u{301}x";
        let metrics = StrictFailureMetrics::default();
        let mut area = TextArea::new("strict.area").with_text(text);
        mount_with(&mut area, &metrics, 240.0, 100.0);

        assert_eq!(area.visual_line_count(), 1);
        assert_eq!(
            area.lines,
            vec![VisLine {
                start: 0,
                end: 0,
                number: Some(1),
            }],
            "严格失败只保留一条空可视行，供光标与滚动安全查询"
        );
        assert_eq!(area.line_shapes.len(), 1);
        assert!(
            area.line_shapes[0].is_none(),
            "失败行不得保留近似或遗留 shaped 几何"
        );
        assert_eq!(area.max_line_w, 0.0);
        assert!(
            metrics
                .measured
                .borrow()
                .iter()
                .all(|measured| matches!(measured.as_str(), "M" | "中" | "*")),
            "严格失败只能读取格宽探针，不能回退测量正文：{:?}",
            metrics.measured.borrow()
        );
        assert!(
            metrics.legacy_shaped.borrow().is_empty(),
            "严格失败不得转入旧 shaped_line：{:?}",
            metrics.legacy_shaped.borrow()
        );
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

    fn assert_disjoint_selection_fills(fills: &[Rect]) {
        for (index, left) in fills.iter().enumerate() {
            for right in &fills[index + 1..] {
                let overlap = left.intersect(*right);
                assert!(
                    overlap.w <= 0.0 || overlap.h <= 0.0,
                    "半透明选区填充不得有正面积重叠：{left:?} 与 {right:?}"
                );
            }
        }
    }

    fn assert_selection_point_fills(fills: &[Rect], point: Pos, expected: usize) {
        let count = fills.iter().filter(|rect| rect.contains(point)).count();
        assert_eq!(
            count, expected,
            "点 {point:?} 应被选区填充 {expected} 次，实际 {count} 次：{fills:?}"
        );
    }

    /// 线性选区同样必须走几何并集：RTL 行的逻辑行尾在视觉左缘，选中换行符时
    /// 行内 span 与“剩余宽度”高亮会在同一区域重叠，直接两次填充会把半透明
    /// 选区画深。
    #[test]
    fn linear_selection_paint_unions_rtl_newline_overlap() {
        let text = "مرحبا\nx";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &RtlShaped, 100.0, 100.0);
        area.buffer.set_selection(0, 11);

        let mut rec = Recorder::default();
        area.render(&mut rec);
        let expected_selection = Theme::DARK.style(Role::TEXT_INPUT, State::Normal).selection;
        let fills: Vec<Rect> = rec
            .colored_fills
            .iter()
            .filter(|(_, color)| *color == expected_selection)
            .map(|(rect, _)| *rect)
            .collect();
        assert_eq!(
            fills,
            vec![
                Rect::new(8.0, 4.0, 40.0, 16.0),
                Rect::new(48.0, 4.0, 44.0, 16.0),
            ],
            "重叠 span 与换行高亮应合并为不重叠并集：{fills:?}"
        );
        assert_disjoint_selection_fills(&fills);
        let covered: f32 = fills.iter().map(|rect| rect.w * rect.h).sum();
        let expected_area = 84.0 * 16.0;
        assert!(
            (covered - expected_area).abs() < 0.01,
            "并集面积必须只覆盖整行一次：{covered} vs {expected_area}"
        );
        assert_selection_point_fills(&fills, Pos::new(9.0, 5.0), 1);
        assert_selection_point_fills(&fills, Pos::new(80.0, 5.0), 1);
        assert_selection_point_fills(&fills, Pos::new(9.0, 25.0), 0);
    }

    /// 跨多行、混合 Bidi 的线性选区在最终渲染结果中保持互不重叠且精确覆盖：
    /// 第一行选中整行与换行符，第二行只选中前缀 "aא" 的两个不连续视觉段。
    #[test]
    fn linear_selection_paint_unions_multiline_bidi_spans() {
        struct BidiRecorder {
            colored_fills: Vec<(Rect, Color)>,
        }

        impl BidiRecorder {
            fn new() -> Self {
                Self {
                    colored_fills: Vec::new(),
                }
            }
        }

        impl TextMetrics for BidiRecorder {
            fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
                MixedBidiShaped.measure_text(text, style)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                style: &TextStyle,
                direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                MixedBidiShaped.shaped_line_full_directional(text, style, direction)
            }

            fn line_height(&self, style: &TextStyle) -> f32 {
                MixedBidiShaped.line_height(style)
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        impl RenderCtx for BidiRecorder {
            fn size(&self) -> Size {
                Size::new(240.0, 100.0)
            }

            fn fill_rect(&mut self, rect: Rect, color: Color) {
                self.colored_fills.push((rect, color));
            }

            fn fill_round_rect(&mut self, rect: Rect, color: Color, _radius: f32) {
                self.colored_fills.push((rect, color));
            }

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn stroke_round_rect(&mut self, _rect: Rect, _color: Color, _width: f32, _radius: f32) {
            }

            fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * 8.0
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let text = "aאבb\naאבb";
        let mut area = TextArea::new("a").with_text(text);
        mount_with(&mut area, &MixedBidiShaped, 240.0, 100.0);
        area.buffer.set_selection(0, 10);

        let mut rec = BidiRecorder::new();
        area.render(&mut rec);
        let expected_selection = Theme::DARK.style(Role::TEXT_INPUT, State::Normal).selection;
        let fills: Vec<Rect> = rec
            .colored_fills
            .iter()
            .filter(|(_, color)| *color == expected_selection)
            .map(|(rect, _)| *rect)
            .collect();
        assert_eq!(
            fills,
            vec![
                Rect::new(8.0, 4.0, 8.0, 32.0),
                Rect::new(16.0, 4.0, 8.0, 16.0),
                Rect::new(24.0, 4.0, 8.0, 32.0),
                Rect::new(32.0, 4.0, 8.0, 16.0),
                Rect::new(40.0, 4.0, 192.0, 16.0),
            ],
            "多行 Bidi 选区应分解为精确的不重叠并集：{fills:?}"
        );
        assert_disjoint_selection_fills(&fills);
        let covered: f32 = fills.iter().map(|rect| rect.w * rect.h).sum();
        let expected_area = 224.0 * 16.0 + 8.0 * 16.0 * 2.0;
        assert!(
            (covered - expected_area).abs() < 0.01,
            "并集面积必须等于选区真实面积：{covered} vs {expected_area}"
        );
        // 第一行整行（含换行高亮）只混合一次。
        assert_selection_point_fills(&fills, Pos::new(12.0, 10.0), 1);
        assert_selection_point_fills(&fills, Pos::new(20.0, 10.0), 1);
        assert_selection_point_fills(&fills, Pos::new(100.0, 10.0), 1);
        // 第二行前缀 "aא" 的两个视觉段分别覆盖，中间是未选中的 "ב"。
        assert_selection_point_fills(&fills, Pos::new(12.0, 28.0), 1);
        assert_selection_point_fills(&fills, Pos::new(28.0, 28.0), 1);
        assert_selection_point_fills(&fills, Pos::new(20.0, 28.0), 0);
        assert_selection_point_fills(&fills, Pos::new(100.0, 28.0), 0);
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
        let mut saw_duplicate_boundary_affinity = false;
        for expected in [1, 5, 3, 1, 5] {
            key(&mut area, Key::Right);
            assert_eq!(area.cursor(), expected, "Right 必须按完整视觉停靠点前进");
            let (hint_byte, hint_x) = area.visual_caret_hint.expect("导航必须保留视觉亲和性");
            assert_eq!(hint_byte, expected);
            assert!(
                (area.cursor_x_in_line(0, expected) - hint_x).abs() <= 0.01,
                "光标几何必须沿用导航选中的 Bidi 一侧"
            );
            if (hint_x - area.x_in_line(0, expected)).abs() > 0.01 {
                saw_duplicate_boundary_affinity = true;
            }
        }
        assert!(
            saw_duplicate_boundary_affinity,
            "测试必须经过同一逻辑字节对应双视觉 X 的 Bidi 边界"
        );
        assert_eq!(area.cursor(), 5);
        assert!(
            (area.x_in_line(0, 5) - 8.0).abs() <= 0.01,
            "去重表保留另一侧，用于证明 cursor_x 未被旧查表绕过"
        );
        assert!(
            (area.cursor_x_in_line(0, 5) - 24.0).abs() <= 0.01,
            "光标必须停在亲和性一侧"
        );
        let anchor = area.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert!(
            (anchor.x - 32.0).abs() <= 0.01,
            "IME 候选锚点必须与亲和 caret X 一致"
        );
        let mut rec = Recorder::default();
        area.render(&mut rec);
        assert!(
            rec.fills
                .iter()
                .any(|rect| { (rect.x - 32.0).abs() <= 0.01 && (rect.w - CARET_W).abs() <= 0.01 }),
            "实际绘制的 caret X 必须与导航 hint 一致：{:?}",
            rec.fills
        );

        for expected in [1, 3, 5, 1, 0] {
            key(&mut area, Key::Left);
            assert_eq!(area.cursor(), expected, "Left 必须逐停靠点回退");
            let (hint_byte, hint_x) = area.visual_caret_hint.expect("Left 导航必须保留视觉亲和性");
            assert_eq!(hint_byte, expected);
            assert!(
                (area.cursor_x_in_line(0, expected) - hint_x).abs() <= 0.01,
                "Left 导航后的几何必须沿用视觉 hint"
            );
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
            area.scroll_x() <= 77.5 + 0.01,
            "滚动不能超过 160 + 1.5 - 84 = 77.5px：{}",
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
        // 视口已右移 77.5px；屏幕 x=20 对应文本世界坐标 20 - 8 + 77.5 = 89.5
        // → 第 11 个字节（88..96）。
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
        colored_fills: Vec<(Rect, Color)>,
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
        fn fill_rect(&mut self, r: Rect, c: Color) {
            self.fills.push(r);
            self.colored_fills.push((r, c));
        }
        fn fill_round_rect(&mut self, r: Rect, c: Color, _radius: f32) {
            self.fills.push(r);
            self.colored_fills.push((r, c));
        }
        fn stroke_rect(&mut self, r: Rect, _c: Color, _w: f32) {
            self.fills.push(r);
        }
        fn stroke_round_rect(&mut self, r: Rect, _c: Color, _w: f32, _radius: f32) {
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

    #[derive(Clone, Copy)]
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

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<TokenFill>,
        strokes: Vec<TokenStroke>,
        texts: Vec<TokenText>,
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

    /// 记录 shaped 行绘制指令的后端；用于直接验证 TextArea 对每个 tab
    /// 分段调用的是 `draw_text_line`，而不是退回整行/分段 `draw_text`。
    #[derive(Default)]
    struct ShapedRecorder {
        lines: Vec<(Pos, String, Vec<TextRun>, TextDirection)>,
        plain: Vec<(Pos, String)>,
    }

    impl TextMetrics for ShapedRecorder {
        fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
            MixedBidiShaped.measure_text(text, style)
        }

        fn shaped_line_full_directional(
            &self,
            text: &str,
            style: &TextStyle,
            direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            MixedBidiShaped.shaped_line_full_directional(text, style, direction)
        }

        fn line_height(&self, style: &TextStyle) -> f32 {
            MixedBidiShaped.line_height(style)
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for ShapedRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.plain.push((origin, text.to_string()));
            text.chars().count() as f32 * 8.0
        }

        fn draw_text_line(
            &mut self,
            origin: Pos,
            text: &str,
            _style: &TextStyle,
            runs: &[TextRun],
            direction: TextDirection,
        ) -> f32 {
            self.lines
                .push((origin, text.to_string(), runs.to_vec(), direction));
            text.chars().count() as f32 * 8.0
        }

        fn push_clip(&mut self, _rect: Rect) {}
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

    #[test]
    fn focus_ring_follows_focus_visibility() {
        let tokens = ThemeTokens::DEFAULT;
        let mut area = TextArea::new("focus.area");
        mount(&mut area, 240.0, 100.0);

        let mut c = ctx();
        c.focus_visible = false;
        assert_eq!(
            area.event(&mut c, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = TokenRecorder::new(Theme::DARK, 1.0);
        area.render(&mut rec);
        assert!(
            rec.strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针点击聚焦不得画焦点环"
        );

        let mut c = ctx();
        c.focus_visible = true;
        assert_eq!(
            area.event(&mut c, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一控件再次聚焦、仅可见性变化也必须重绘"
        );
        let mut rec = TokenRecorder::new(Theme::DARK, 1.0);
        area.render(&mut rec);
        let ring = rec
            .strokes
            .iter()
            .find(|stroke| stroke.color == tokens.focus_ring.color)
            .expect("键盘/程序化聚焦必须画焦点环");
        assert_eq!(ring.radius, tokens.radius.md - tokens.focus_ring.offset);

        let mut c = ctx();
        assert_eq!(
            area.event(&mut c, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut rec = TokenRecorder::new(Theme::DARK, 1.0);
        area.render(&mut rec);
        assert!(
            rec.strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "失焦后焦点环必须消失"
        );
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
        area.preedit.set("ni", None, None);
        area.dragging = true;
        area.gutter_anchor = Some((0, 1));
        area.last_click = Some((Instant::now(), Pos::new(8.0, 8.0)));
        area.set_text("external");
        assert!(area.preedit().is_empty(), "整体替换必须清掉旧 IME 组合串");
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
        area.preedit.set("ni", None, None);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Focus(false));
        assert!(area.preedit().is_empty(), "失焦必须清掉 IME 组合串");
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
        assert!(source.preedit.set_with_metadata(
            "中a",
            Some((0, 3)),
            Some(3),
            [y901_ui::CompositionAttributeRange {
                start: 0,
                end: 3,
                attribute: y901_ui::CompositionAttribute::InputError,
            }],
            [y901_ui::CompositionClauseRange { start: 0, end: 3 }],
        ));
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
        assert_eq!(
            restored.preedit(),
            "中a",
            "IME 组合串必须随多行编辑状态迁移"
        );
        assert_eq!(restored.preedit.cursor(), Some(3));
        assert_eq!(restored.preedit.selection(), Some((0, 3)));
        assert_eq!(
            restored.preedit.attributes(),
            &[y901_ui::CompositionAttributeRange {
                start: 0,
                end: 3,
                attribute: y901_ui::CompositionAttribute::InputError,
            }],
            "IME 属性区间必须随状态快照迁移"
        );
        assert_eq!(
            restored.preedit.clauses(),
            &[y901_ui::CompositionClauseRange { start: 0, end: 3 }],
            "IME 子句区间必须随状态快照迁移"
        );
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

    #[test]
    fn indent_and_outdent_are_each_one_undo_step() {
        let mut area = TextArea::new("editor").with_text("ab");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(1);
        let depth = area.buffer.undo_depth();
        assert!(area.indent());
        assert_eq!(area.text(), "a   b");
        assert_eq!(area.buffer.undo_depth(), depth + 1);
        assert!(area.buffer.undo());
        assert_eq!(area.text(), "ab");
        assert_eq!(area.cursor(), 1);

        // 选区覆盖整行时，Tab 缩进整条被选中的逻辑行，并只形成一个撤销步骤。
        area.buffer.set_selection(0, 2);
        let depth = area.buffer.undo_depth();
        assert!(area.indent());
        assert_eq!(area.text(), "    ab");
        assert_eq!(area.buffer.undo_depth(), depth + 1);
        assert_eq!(area.selection(), Some((0, 6)));
        assert!(area.buffer.undo());
        assert_eq!(area.text(), "ab");
        assert_eq!(area.selection(), Some((0, 2)));

        // 多行选区逐行缩进，仍只记一个撤销步骤。
        let mut multi = TextArea::new("multi").with_text("a\nb\nc");
        mount(&mut multi, 240.0, 100.0);
        multi.buffer.set_selection(0, 5);
        let depth = multi.buffer.undo_depth();
        assert!(multi.indent());
        assert_eq!(multi.text(), "    a\n    b\n    c");
        assert_eq!(multi.buffer.undo_depth(), depth + 1);
        assert!(multi.buffer.undo());
        assert_eq!(multi.text(), "a\nb\nc");
        assert_eq!(multi.selection(), Some((0, 5)));

        // 连续退格也合并为一步。
        let mut area = TextArea::new("outdent").with_text("    ab");
        mount(&mut area, 240.0, 100.0);
        area.buffer.set_cursor(4);
        let depth = area.buffer.undo_depth();
        assert!(area.outdent());
        assert_eq!(area.text(), "ab");
        assert_eq!(area.buffer.undo_depth(), depth + 1);
        assert!(area.buffer.undo());
        assert_eq!(area.text(), "    ab");
        assert_eq!(area.cursor(), 4);

        let mut selected = TextArea::new("outdent.multi").with_text("    a\n    b");
        mount(&mut selected, 240.0, 100.0);
        selected.buffer.set_selection(0, 11);
        let depth = selected.buffer.undo_depth();
        assert!(selected.outdent());
        assert_eq!(selected.text(), "a\nb");
        assert_eq!(selected.buffer.undo_depth(), depth + 1);
        assert!(selected.buffer.undo());
        assert_eq!(selected.text(), "    a\n    b");
    }

    #[test]
    fn tab_with_newline_only_selection_preserves_the_newline() {
        let mut area = TextArea::new("editor").tab_indents(true).with_text("a\nb");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_selection(1, 2);
        let depth = area.buffer.undo_depth();
        assert_eq!(key(&mut area, Key::Tab), EventResult::Handled);
        assert_eq!(
            area.text(),
            "a\nb",
            "只选中换行符时 Tab 不得把换行替换成空格"
        );
        assert_eq!(area.selection(), Some((1, 2)));
        assert_eq!(area.buffer.undo_depth(), depth, "无变化不得产生撤销记录");
    }

    #[test]
    fn composing_preedit_blocks_editing_navigation_and_pointer() {
        let mut area = TextArea::new("ime").with_text("abc");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        area.buffer.set_cursor(1);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Compose("ni".into()));
        let revision = area.revision();
        let depth = area.buffer.undo_depth();
        let selection = area.selection();

        for key_press in [
            Key::Left,
            Key::Right,
            Key::Home,
            Key::End,
            Key::Backspace,
            Key::Delete,
            Key::Enter,
            Key::Tab,
        ] {
            let mut c = ctx();
            let result = area.event(
                &mut c,
                &UiEvent::Key {
                    key: key_press,
                    modifiers: Modifiers::default(),
                },
            );
            assert_eq!(result, EventResult::Handled, "{key_press:?}");
        }
        assert_eq!(ctrl_key(&mut area, Key::Char('a')), EventResult::Handled);
        assert_eq!(ctrl_key(&mut area, Key::Char('x')), EventResult::Handled);
        assert_eq!(ctrl_key(&mut area, Key::Char('v')), EventResult::Handled);
        let mut c = ctx();
        let clicked = area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(24.0, 24.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(clicked, EventResult::Handled);
        assert!(c.focus_request.is_none());
        assert!(c.pointer_capture.is_none());

        assert_eq!(area.text(), "abc");
        assert_eq!(area.cursor(), 1);
        assert_eq!(area.selection(), selection);
        assert_eq!(area.preedit(), "ni");
        assert_eq!(area.revision(), revision);
        assert_eq!(area.buffer.undo_depth(), depth);

        let mut c = ctx();
        assert_eq!(
            area.event(
                &mut c,
                &UiEvent::Key {
                    key: Key::Escape,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Redraw
        );
        assert!(area.preedit().is_empty());
        assert_eq!(area.text(), "abc");
    }

    #[test]
    fn pointer_capture_is_owned_and_released_after_programmatic_text_changes() {
        let mut area = TextArea::new("editor").with_text("abcdef");
        mount(&mut area, 240.0, 100.0);
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(24.0, 24.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("editor".to_string()))
        );
        assert!(area.capture_owned);

        area.set_text("replacement");
        assert!(!area.dragging, "程序化替换必须清掉旧拖拽态");
        let mut c = ctx();
        let released = area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(1000.0, 500.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(released, EventResult::Handled);
        assert_eq!(
            c.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "拖拽被整体替换后，MouseUp 仍须释放本控件持有的捕获"
        );
        assert!(!area.capture_owned);

        // 未持有捕获时不能在 MouseUp 上误释放其他控件的捕获。
        let mut c = ctx();
        let ignored = area.event(
            &mut c,
            &UiEvent::MouseUp {
                pos: Pos::new(24.0, 24.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(ignored, EventResult::Ignored);
        assert!(c.pointer_capture.is_none());
    }

    #[test]
    fn focus_loss_releases_pointer_capture_and_clears_drag_state() {
        let mut area = TextArea::new("editor").with_text("abcdef");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let mut down = ctx();
        area.event(
            &mut down,
            &UiEvent::MouseDown {
                pos: Pos::new(24.0, 24.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(area.capture_owned);
        assert!(area.dragging);
        area.gutter_anchor = Some((0, 1));
        area.disabled = true;

        let mut blur = ctx();
        assert_eq!(
            area.event(&mut blur, &UiEvent::Focus(false)),
            EventResult::Redraw,
            "失焦即使发生在禁用态也必须清理指针捕获与拖拽状态"
        );
        assert_eq!(blur.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(!area.capture_owned);
        assert!(!area.dragging);
        assert!(area.gutter_anchor.is_none());
    }

    #[test]
    fn non_left_release_does_not_end_drag_selection() {
        let mut area = TextArea::new("editor").with_text("abcdef");
        mount(&mut area, 240.0, 100.0);
        let mut c = ctx();
        area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(24.0, 24.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(area.dragging);
        area.event(
            &mut c,
            &UiEvent::MouseMove {
                pos: Pos::new(1000.0, 500.0),
            },
        );
        let selection_before = area.selection();
        assert!(selection_before.is_some(), "拖拽应产生选区");

        let mut right_ctx = ctx();
        assert_eq!(
            area.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(area.dragging, "非左键抬起不得结束左键拖拽选区");
        assert!(area.capture_owned, "非左键抬起不得放弃指针捕获");
        assert!(right_ctx.pointer_capture.is_none());
        assert_eq!(area.selection(), selection_before);

        let mut up_ctx = ctx();
        assert_eq!(
            area.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(!area.dragging);
        assert!(!area.capture_owned);
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn state_roundtrip_continues_active_drag_and_preserves_capture() {
        let mut source = TextArea::new("editor").with_text("abcdef");
        mount(&mut source, 240.0, 100.0);
        let mut focus_ctx = ctx();
        source.event(&mut focus_ctx, &UiEvent::Focus(true));
        let mut down_ctx = ctx();
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(24.0, 24.0),
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(source.dragging);
        assert!(source.capture_owned);
        let anchor = source.buffer.anchor();
        let state = source.save_state().expect("text area state");

        let mut restored = TextArea::new("editor").with_text("abcdef");
        mount(&mut restored, 240.0, 100.0);
        restored.restore_state(state);
        assert!(restored.dragging, "活动拖拽必须随快照迁移");
        assert!(restored.capture_owned, "捕获归属必须随快照迁移");
        let mut focus_ctx = ctx();
        restored.event(&mut focus_ctx, &UiEvent::Focus(true));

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
            Some((anchor, 6)),
            "恢复后的多行编辑器必须继续扩展同一拖拽选区"
        );

        let mut up_ctx = ctx();
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(1000.0, 500.0),
                    button: MouseButton::Left,
                    modifiers: Default::default(),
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

        let state = source.save_state().expect("text area state");
        let mut replaced = TextArea::new("editor").with_text("external");
        mount(&mut replaced, 240.0, 100.0);
        replaced.restore_state(state);
        assert!(
            !replaced.dragging && !replaced.capture_owned,
            "外部文本替换拒绝旧快照时也不得继承旧拖拽或捕获归属"
        );
    }

    #[test]
    fn bubbled_mouse_down_does_not_take_focus_or_capture() {
        let mut area = TextArea::new("editor").with_text("abc");
        mount(&mut area, 240.0, 100.0);
        area.buffer.set_cursor(0);
        let mut c = ctx();
        c.phase = EventPhase::Bubble;
        let result = area.event(
            &mut c,
            &UiEvent::MouseDown {
                pos: Pos::new(24.0, 24.0),
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(result, EventResult::Ignored);
        assert!(c.focus_request.is_none());
        assert!(c.pointer_capture.is_none());
        assert_eq!(area.cursor(), 0);
    }

    #[test]
    fn render_rebuilds_layout_when_scale_or_font_generation_changes() {
        struct ScaledRender {
            scale: f32,
            glyph_w: f32,
            generation: FontGeneration,
        }

        impl TextMetrics for ScaledRender {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(
                    text.chars().count() as f32 * self.glyph_w,
                    16.0 * self.scale,
                )
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0 * self.scale
            }

            fn scale(&self) -> f32 {
                self.scale
            }

            fn font_generation(&self) -> FontGeneration {
                self.generation
            }
        }

        impl RenderCtx for ScaledRender {
            fn size(&self) -> Size {
                Size::new(240.0, 100.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * self.glyph_w
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}
        }

        let metrics = ScaledRender {
            scale: 1.0,
            glyph_w: 8.0,
            generation: FontGeneration::legacy(1),
        };
        let mut area = TextArea::new("editor").with_text("abcd");
        mount_with(&mut area, &metrics, 240.0, 100.0);
        assert_eq!(area.layout_scale, 1.0);
        assert_eq!(area.line_h, 16.0);

        let mut scaled = ScaledRender {
            scale: 2.0,
            glyph_w: 16.0,
            generation: FontGeneration::legacy(1),
        };
        area.render(&mut scaled);
        assert_eq!(area.layout_scale, 2.0);
        assert_eq!(area.line_h, 32.0);

        let mut regenerated = ScaledRender {
            scale: 2.0,
            glyph_w: 24.0,
            generation: FontGeneration::legacy(2),
        };
        area.render(&mut regenerated);
        assert_eq!(area.layout_generation, Some(FontGeneration::legacy(2)));
        assert!(area.x_in_line(0, 2) >= 47.0, "新代次字宽必须进入行表");
    }

    #[test]
    fn render_only_scale_change_updates_padding_and_text_origin() {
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
                Size::new(240.0, 100.0)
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

        let mut area = TextArea::new("dpi.render").with_text("abc");
        mount_with(
            &mut area,
            &ScaledRender {
                scale: 1.0,
                origins: Vec::new(),
            },
            240.0,
            100.0,
        );
        assert_eq!(area.ui_scale, 1.0);

        // 只渲染、不重新 arrange：模拟窗口仅缩放 DPI 的场景。
        let mut scaled = ScaledRender {
            scale: 2.0,
            origins: Vec::new(),
        };
        area.render(&mut scaled);
        assert_eq!(area.ui_scale, 2.0, "render 必须先同步 DPI");
        assert_eq!(area.line_h, 32.0);
        let origin = *scaled.origins.first().expect("应绘制正文");
        assert!(
            (origin.x - 16.0).abs() < 0.01,
            "正文 x 必须使用缩放后的 padding.left：{origin:?}"
        );
        assert!(
            (origin.y - 8.0).abs() < 0.01,
            "正文 y 必须使用缩放后的 padding.top：{origin:?}"
        );
    }

    #[test]
    fn accessibility_text_selection_updates_multiline_buffer_and_semantics() {
        let mut area = TextArea::new("area.a11y").with_text("e\u{0301}x\nz");
        mount(&mut area, 240.0, 120.0);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Focus(true));

        assert!(area
            .event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 0,
                    focus: 4,
                },
            )
            .needs_redraw());
        assert_eq!(area.buffer.selection(), Some((0, 4)));
        assert_eq!(
            area.semantics().text_selection,
            Some(y901_ui::TextSelectionSemantics {
                anchor: 0,
                focus: 4
            })
        );

        // 越界收敛到字节末尾（6），仍必须落在合法 UTF-8 边界。
        assert!(area
            .event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 999,
                    focus: 1,
                },
            )
            .needs_redraw());
        assert_eq!(area.buffer.selection(), Some((0, 6)));

        // 字素内部偏移吸附到起点。
        assert!(area
            .event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 1,
                    focus: 2,
                },
            )
            .needs_redraw());
        assert_eq!(area.buffer.selection(), None);
        assert_eq!(area.buffer.cursor(), 0);
    }

    #[test]
    fn password_text_area_ignores_accessibility_selection() {
        let mut area = TextArea::new("area.pw").password(true).with_text("秘密");
        mount(&mut area, 240.0, 120.0);
        let mut c = ctx();
        area.event(&mut c, &UiEvent::Focus(true));
        let before = area.buffer.cursor();
        assert_eq!(
            area.event(
                &mut c,
                &UiEvent::SetTextSelection {
                    anchor: 0,
                    focus: 3,
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(area.buffer.cursor(), before);
        assert!(area.semantics().text_selection.is_none());
    }

    #[test]
    fn custom_tokens_drive_area_measure_click_ime_and_render_geometry() {
        let (tokens, theme) = custom_tokens();
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut area = TextArea::new("tokens.area").with_text("ab");
        let mut cache = LayoutCache::new();
        let measured = area.measure(
            &metrics,
            Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)),
            &mut cache,
        );
        assert_eq!(
            measured.h,
            16.0 * DEFAULT_ROWS as f32 + tokens.control.padding_y * 2.0,
            "measure 高度必须消费令牌垂直内距"
        );

        let rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        area.arrange(rect, &metrics, &mut cache);
        assert_eq!(
            area.padding_dip(),
            Edges::symmetric(tokens.control.padding_x, tokens.control.padding_y)
        );
        assert_eq!(area.inner_w, rect.w - tokens.control.padding_x * 2.0);
        assert_eq!(area.inner_h, rect.h - tokens.control.padding_y * 2.0);

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 100.0));
        area.event(&mut event_ctx, &UiEvent::Focus(true));
        area.event(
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
        assert_eq!(area.cursor(), 1, "点击命中必须使用令牌内距");
        let anchor = area.ime_anchor().expect("聚焦后应有 IME 锚点");
        assert_eq!(anchor.x, tokens.control.padding_x + 8.0);
        assert_eq!(anchor.y, tokens.control.padding_y + 16.0);

        let mut recorder = TokenRecorder::new(theme, 1.0);
        area.render(&mut recorder);
        let fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == rect)
            .expect("编辑框背景");
        assert_eq!(fill.radius, tokens.radius.md);
        let themed = theme.style(Role::TEXT_INPUT, State::Focused);
        let border = recorder
            .strokes
            .iter()
            .find(|stroke| stroke.rect == rect && stroke.width == tokens.border.width)
            .expect("编辑框边框");
        assert_eq!(border.radius, tokens.radius.md);
        assert_eq!(border.color, themed.border);
        let text = recorder
            .texts
            .iter()
            .find(|text| text.text == "ab")
            .expect("正文");
        assert_eq!(
            text.origin,
            Pos::new(tokens.control.padding_x, tokens.control.padding_y)
        );
        assert_eq!(recorder.clip_depth, 0);
        assert!(recorder.opacity_pushes.is_empty());

        let mut explicit = TextArea::new("tokens.area.explicit")
            .with_text("ab")
            .padding(Edges::symmetric(3.0, 2.0));
        let measured = explicit.measure(
            &metrics,
            Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)),
            &mut cache,
        );
        assert_eq!(
            measured.h,
            16.0 * DEFAULT_ROWS as f32 + 4.0,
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
        assert_eq!(text.origin, Pos::new(3.0, 2.0));
    }

    #[test]
    fn focus_ring_radius_comes_from_tokens_and_pointer_focus_hides_it() {
        let (tokens, theme) = custom_tokens();
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut area = TextArea::new("tokens.area.focus").with_text("ab");
        let mut cache = LayoutCache::new();
        area.measure(
            &metrics,
            Constraints::loose(Size::new(240.0, 100.0)),
            &mut cache,
        );
        area.arrange(Rect::new(0.0, 0.0, 240.0, 100.0), &metrics, &mut cache);

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 100.0));
        event_ctx.focus_visible = false;
        area.event(&mut event_ctx, &UiEvent::Focus(true));
        let mut recorder = TokenRecorder::new(theme, 1.0);
        area.render(&mut recorder);
        assert!(
            recorder
                .strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针聚焦不得画焦点环"
        );
        assert!(area.caret_visible, "指针聚焦仍应保留插入符");

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 100.0));
        event_ctx.focus_visible = true;
        area.event(&mut event_ctx, &UiEvent::Focus(true));
        let mut recorder = TokenRecorder::new(theme, 1.0);
        area.render(&mut recorder);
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
    fn disabled_area_applies_opacity_token_to_all_draws() {
        let (tokens, theme) = custom_tokens();
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut area = TextArea::new("tokens.area.disabled")
            .with_text("ab")
            .disabled(true);
        let mut cache = LayoutCache::new();
        area.measure(
            &metrics,
            Constraints::loose(Size::new(240.0, 100.0)),
            &mut cache,
        );
        area.arrange(Rect::new(0.0, 0.0, 240.0, 100.0), &metrics, &mut cache);

        let mut recorder = TokenRecorder::new(theme, 1.0);
        area.render(&mut recorder);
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
    fn ime_caret_rect_requires_layout_and_tracks_lines_and_scroll() {
        let mut area = TextArea::new("ime.rect").with_text("a\nb");
        let mut event_ctx = ctx();
        area.event(&mut event_ctx, &UiEvent::Focus(true));
        assert_eq!(
            area.ime_caret_rect(),
            None,
            "尚未 arrange 时不得伪造 IME 矩形"
        );

        mount(&mut area, 240.0, 100.0);
        assert_eq!(ctrl_key(&mut area, Key::Home), EventResult::Redraw);
        let first = area.ime_caret_rect().expect("首行 caret 矩形");
        assert_eq!(
            (first.x, first.y, first.w, first.h),
            (8.0, 4.0, CARET_W, 16.0)
        );

        assert_eq!(ctrl_key(&mut area, Key::End), EventResult::Redraw);
        let anchor = area.ime_anchor().expect("文末应有 IME 锚点");
        let rect = area.ime_caret_rect().expect("布局后应有完整 caret 矩形");
        assert_eq!(
            (rect.x, rect.y, rect.w, rect.h),
            (16.0, 20.0, CARET_W, 16.0),
            "第二行末尾 caret 必须同时包含行内 x、行高并扣除纵向内边距"
        );
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);

        let mut scrolled = TextArea::new("ime.rect.scroll")
            .with_text("abcdefghijklmnopqrstuvwxyz0123456789")
            .wrap(false);
        mount(&mut scrolled, 120.0, 100.0);
        focus(&mut scrolled);
        assert_eq!(ctrl_key(&mut scrolled, Key::Home), EventResult::Redraw);
        assert_eq!(ctrl_key(&mut scrolled, Key::End), EventResult::Redraw);
        assert!(scrolled.scroll_x() > 0.0, "长行必须水平滚动到光标");
        let anchor = scrolled.ime_anchor().expect("滚动后 IME 锚点");
        let rect = scrolled.ime_caret_rect().expect("滚动后 caret 矩形");
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        assert!(
            (rect.x + rect.w - 112.0).abs() <= 0.01,
            "caret 必须留在右内框内：scroll={} rect={:?}",
            scrolled.scroll_x(),
            rect
        );
    }

    #[test]
    fn ime_caret_rect_follows_active_preedit_cursor_in_text_area() {
        let mut area = TextArea::new("ime.rect.preedit").with_text("ab");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let plain = area.ime_caret_rect().expect("plain caret");
        assert_eq!(plain.x, 24.0);

        let mut preedit = Composition::empty();
        preedit.set("中a", Some((0, 3)), Some(3));
        let mut event_ctx = ctx();
        area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit));
        let anchor = area.ime_anchor().expect("preedit anchor");
        let rect = area.ime_caret_rect().expect("preedit caret rect");
        assert_eq!(rect.x, 40.0);
        assert_eq!(rect.x, anchor.x);
        assert_eq!(rect.bottom(), anchor.y);
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );
    }

    #[test]
    fn masked_preedit_cursor_maps_source_offsets_to_display_stars_in_text_area() {
        let mut area = TextArea::new("ime.rect.preedit.masked")
            .password(true)
            .with_text("ab");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut preedit = Composition::empty();
        assert!(preedit.set("中a", None, Some(3)));
        let mut event_ctx = ctx();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let anchor = area.ime_anchor().expect("masked preedit anchor");
        let rect = area.ime_caret_rect().expect("masked preedit caret rect");
        assert_eq!(area.preedit(), "中a");
        assert_eq!(rect.x, 32.0, "源 UTF-8 偏移 3 必须映射到第一个 `*` 之后");
        assert_eq!(anchor.x, rect.x);
        assert_eq!(anchor.y, rect.bottom());
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        area.render(&mut recorder);
        assert!(recorder.texts.iter().any(|text| text == "**"));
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
    fn rtl_preedit_explicit_cursor_uses_directional_origin_in_text_area() {
        let mut area = TextArea::new("ime.rect.preedit.rtl").with_text("x");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut preedit = Composition::empty();
        assert!(preedit.set("אב", None, Some(2)));
        let mut event_ctx = ctx();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let anchor = area.ime_anchor().expect("RTL preedit anchor");
        let rect = area.ime_caret_rect().expect("RTL preedit caret rect");
        assert_eq!(rect.x, 8.0);
        assert_eq!(anchor.x, rect.x);
        assert_eq!(anchor.y, rect.bottom());
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        area.render(&mut recorder);
        assert!(recorder
            .origins
            .iter()
            .zip(recorder.texts.iter())
            .any(|(origin, text)| text == "אב" && origin.x.abs() < 0.01));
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
    fn ltr_preedit_width_extends_horizontal_scroll_extent_in_text_area() {
        let mut area = TextArea::new("ime.scroll.preedit.ltr")
            .with_text("ab")
            .wrap(false);
        mount(&mut area, 80.0, 100.0);
        focus(&mut area);
        assert_eq!(area.scroll_x(), 0.0);

        let mut preedit = Composition::empty();
        assert!(preedit.set("abcdefgh", None, None));
        let mut event_ctx = EventCtx::new(None, Size::new(80.0, 100.0));
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        assert!(
            (area.scroll_x() - 17.5).abs() < 0.01,
            "LTR preedit 右边界必须进入水平滚动范围：{}",
            area.scroll_x()
        );
        let anchor = area.ime_anchor().expect("scrolled preedit anchor");
        let rect = area.ime_caret_rect().expect("scrolled preedit caret rect");
        assert!((rect.x - 70.5).abs() < 0.01);
        assert!(rect.x + rect.w <= 72.01);
        assert_eq!(anchor.x, rect.x);
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        area.render(&mut recorder);
        assert!(
            recorder
                .origins
                .iter()
                .zip(recorder.texts.iter())
                .any(|(origin, text)| text == "abcdefgh" && (origin.x - 6.5).abs() < 0.01),
            "texts={:?} origins={:?}",
            recorder.texts,
            recorder.origins
        );
        assert!(recorder
            .fills
            .iter()
            .any(|fill| (fill.x - 70.5).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01));
    }

    #[test]
    fn rtl_preedit_left_edge_participates_in_horizontal_scroll_in_text_area() {
        let mut area = TextArea::new("ime.scroll.preedit.rtl")
            .with_text("abcdefghij")
            .wrap(false);
        mount(&mut area, 80.0, 100.0);
        focus(&mut area);
        assert!(
            (area.scroll_x() - 17.5).abs() < 0.01,
            "提交文本末尾先把视口推到右侧：{}",
            area.scroll_x()
        );

        let mut preedit = Composition::empty();
        assert!(preedit.set("אבגדהוזחטי", None, None));
        let mut event_ctx = EventCtx::new(None, Size::new(80.0, 100.0));
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        assert_eq!(
            area.scroll_x(),
            0.0,
            "RTL preedit 左边界在 x=0，必须回滚水平滚动"
        );
        let anchor = area.ime_anchor().expect("RTL scrolled preedit anchor");
        let rect = area
            .ime_caret_rect()
            .expect("RTL scrolled preedit caret rect");
        assert!((rect.x - 8.0).abs() < 0.01);
        assert_eq!(anchor.x, rect.x);
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(rect.x, rect.bottom()))
        );

        let mut recorder = Recorder::default();
        area.render(&mut recorder);
        assert!(
            recorder
                .origins
                .iter()
                .zip(recorder.texts.iter())
                .any(|(origin, text)| text == "אבגדהוזחטי" && (origin.x - 8.0).abs() < 0.01),
            "texts={:?} origins={:?}",
            recorder.texts,
            recorder.origins
        );
        assert!(recorder
            .fills
            .iter()
            .any(|fill| (fill.x - 8.0).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01));
    }

    #[test]
    fn ime_anchor_reuses_last_rendered_shaped_preedit_metrics_in_text_area() {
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
                    carets: y901_ui::cluster_boundaries(text)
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
                Size::new(400.0, 200.0)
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

        let mut area = TextArea::new("ime.cache.shaped").with_text("ab");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);

        let mut preedit = Composition::empty();
        assert!(preedit.set("ab", None, Some(1)));
        let mut event_ctx = ctx();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        assert_eq!(
            event_ctx.ime_candidate,
            Some(Pos::new(32.0, 20.0)),
            "尚未 render 时只能使用 8px 近似宽度"
        );

        let mut recorder = WidePreeditRender::default();
        area.render(&mut recorder);
        assert!(
            recorder
                .fills
                .iter()
                .any(|fill| (fill.x - 36.0).abs() < 0.01 && (fill.w - CARET_W).abs() < 0.01),
            "真实 shaped caret 必须画在 text_left(8)+base(16)+12：{:?}",
            recorder.fills
        );
        let rect = area.ime_caret_rect().expect("shaped preedit caret rect");
        assert_eq!(rect.x, 36.0, "render 后锚点必须复用真实 shaped 度量");
        assert_eq!(area.ime_anchor().expect("anchor").x, 36.0);

        let mut moved_cursor = Composition::empty();
        assert!(moved_cursor.set("ab", None, Some(2)));
        let mut second_ctx = ctx();
        assert_eq!(
            area.event(&mut second_ctx, &UiEvent::ComposeSnapshot(moved_cursor)),
            EventResult::Redraw
        );
        assert_eq!(
            second_ctx.ime_candidate,
            Some(Pos::new(48.0, 20.0)),
            "同一显示串的纯光标更新也必须复用真实 shaped caret 表"
        );
    }

    #[test]
    fn text_store_snapshot_preserves_direction_and_rejects_non_linear_state() {
        let mut area = TextArea::new("ime.store").with_text("e\u{0301}x");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let initial_revision = area.text_store_revision();
        let full = area
            .text_store_snapshot(
                0.."e\u{0301}x".len(),
                TextStoreCapabilities::READ_ONLY_SURROUNDING,
            )
            .expect("完整窗口应产生只读快照");
        assert_eq!(full.revision(), initial_revision);
        assert_eq!(full.text(), "e\u{0301}x");
        assert_eq!(full.selection(), DocumentSelection::new(4, 4));
        assert!(full.is_full_document());

        assert_eq!(shift_key(&mut area, Key::Home), EventResult::Redraw);
        assert_eq!(area.selection(), Some((0, 4)));
        assert!(area.text_store_revision() > initial_revision);
        let selected = area
            .text_store_snapshot(0..4, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .expect("覆盖反向选区的窗口");
        assert_eq!(selected.selection(), DocumentSelection::new(4, 0));
        assert_eq!(selected.selection().range(), (0, 4));
        assert!(area
            .text_store_snapshot(0..1, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .is_none());

        let mut event_ctx = ctx();
        area.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert!(!area.preedit().is_empty(), "组合串必须处于活动态");
        assert!(area
            .text_store_snapshot(0..4, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .is_none());
        area.preedit.clear();
        assert!(area
            .text_store_snapshot(0..4, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .is_some());

        area.rect_selection = Some(RectangularSelection::new(
            Pos::new(0.0, 0.0),
            Pos::new(12.0, 16.0),
        ));
        assert!(area
            .text_store_snapshot(0..4, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .is_none());
        area.rect_selection = None;

        let secret = TextArea::new("ime.store.secret")
            .password(true)
            .with_text("secret");
        assert!(secret
            .text_store_snapshot(0..6, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .is_none());
        let disabled = TextArea::new("ime.store.disabled")
            .disabled(true)
            .with_text("plain");
        assert!(disabled
            .text_store_snapshot(0..5, TextStoreCapabilities::READ_ONLY_SURROUNDING)
            .is_none());
    }

    #[test]
    fn widget_ime_surrounding_snapshot_is_bounded_in_text_area() {
        let text = format!("{}e\u{0301}x{}", "a".repeat(600), "b".repeat(600));
        let mut area = TextArea::new("ime.bounded").with_text(&text);
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING;
        let snapshot = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("多行控件应产生有界 surrounding 快照");
        assert!(!snapshot.is_full_document());
        assert!(snapshot.text().len() <= crate::text_input::IME_SURROUNDING_MAX_BYTES);
        assert_eq!(snapshot.window_end(), text.len());
        assert_eq!(snapshot.document_len(), text.len());
        assert_eq!(
            y901_ui::snap(&text, snapshot.window_start()),
            snapshot.window_start()
        );

        let mut event_ctx = ctx();
        area.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert!(Widget::ime_text_store_snapshot(&area, capabilities).is_none());

        let secret = TextArea::new("ime.bounded.secret")
            .password(true)
            .with_text("secret");
        assert!(Widget::ime_text_store_snapshot(&secret, capabilities).is_none());
        let disabled = TextArea::new("ime.bounded.disabled")
            .disabled(true)
            .with_text("plain");
        assert!(Widget::ime_text_store_snapshot(&disabled, capabilities).is_none());
    }

    #[test]
    fn ime_delete_surrounding_text_is_revision_checked_and_undoable_in_text_area() {
        let mut area = TextArea::new("ime.delete.area").with_text("a中e\u{0301}x");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = area.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("focused text area must expose a writable snapshot");
        let cursor = snapshot.selection().cursor();
        let request = y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, 23, 1, 0)
            .expect("deleting the trailing x is valid");

        let mut event_ctx = ctx();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "a中e\u{0301}");
        assert_eq!(area.cursor(), cursor - 1);
        assert!(area.text_store_revision() > revision);
        assert!(area.buffer().can_undo());

        let before_stale = area.text().to_owned();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::DeleteSurroundingText(request)),
            EventResult::Ignored
        );
        assert_eq!(area.text(), before_stale);

        let next = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("fresh revision after delete");
        let delete_cluster = y901_ui::TextStoreDeleteRequest::from_wayland(&next, 24, 3, 0)
            .expect("delete the complete e + combining acute cluster");
        assert_eq!(
            area.event(
                &mut event_ctx,
                &UiEvent::DeleteSurroundingText(delete_cluster)
            ),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "a中");
        assert_eq!(area.cursor(), 4);

        let before_compose = area.text().to_owned();
        let fresh = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("snapshot before composition");
        let stale_after_compose = y901_ui::TextStoreDeleteRequest::from_wayland(&fresh, 25, 3, 0)
            .expect("delete 中 for the pre-composition revision");
        let revision_before_composition = area.text_store_revision();
        let _ = area.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(
            area.text_store_revision(),
            revision_before_composition,
            "preedit lifecycle must not advance the committed revision"
        );
        assert_eq!(
            area.event(
                &mut event_ctx,
                &UiEvent::DeleteSurroundingText(stale_after_compose)
            ),
            EventResult::Redraw
        );
        assert_ne!(area.text(), before_compose);
        assert_eq!(area.text(), "a");
        assert_eq!(area.cursor(), 1);
        assert_eq!(area.preedit(), "");
        assert!(area.text_store_revision() > revision_before_composition);
    }

    #[test]
    fn ime_replace_text_range_supports_multiline_atomic_commit_and_fails_closed() {
        let mut area = TextArea::new("ime.replace.area").with_text("a中b\nc");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
        let capabilities =
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);
        let revision = area.text_store_revision();
        let snapshot = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("focused text area must expose a writable snapshot");
        let request = y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, 23, 1..4, "文\n")
            .expect("multiline replacement is valid in a text area");

        let mut event_ctx = ctx();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request.clone())),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "a文\nb\nc");
        assert_eq!(area.cursor(), 8);
        assert!(area.text_store_revision() > revision);
        assert!(area.buffer().can_undo());

        let before_stale = area.text().to_owned();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ReplaceTextRange(request)),
            EventResult::Ignored
        );
        assert_eq!(area.text(), before_stale);

        let fresh = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("fresh snapshot after multiline replacement");
        let preedit_request =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&fresh, 24, 0..1, "甲")
                .expect("replace leading scalar while composing");
        let revision_before_compose = area.text_store_revision();
        let _ = area.event(&mut event_ctx, &UiEvent::Compose("ni".into()));
        assert_eq!(area.text_store_revision(), revision_before_compose);
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ReplaceTextRange(preedit_request)),
            EventResult::Redraw
        );
        assert_eq!(area.text(), "甲文\nb\nc");
        assert_eq!(area.preedit(), "");
        assert!(area.text_store_revision() > revision_before_compose);

        let rect_snapshot = Widget::ime_text_store_snapshot(&area, capabilities)
            .expect("snapshot before entering rectangular selection");
        let rect_request =
            y901_ui::TextStoreReplaceRequest::from_snapshot(&rect_snapshot, 25, 0..3, "乙")
                .expect("replace first CJK scalar");
        area.rect_selection = Some(RectangularSelection::new(
            Pos::new(0.0, 0.0),
            Pos::new(12.0, 16.0),
        ));
        let before_rect = area.text().to_owned();
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ReplaceTextRange(rect_request)),
            EventResult::Ignored,
            "rectangular selections must fail closed for linear IME replacement"
        );
        assert_eq!(area.text(), before_rect);
    }

    #[test]
    fn ime_preedit_attributes_draw_error_background_and_foreground_in_text_area() {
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
                Size::new(240.0, 100.0)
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

        let mut area = TextArea::new("ime.attrs.area");
        mount(&mut area, 240.0, 100.0);
        focus(&mut area);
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
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );

        let mut recorder = AttrRecorder::default();
        area.render(&mut recorder);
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
        let foreground = Color::from_rgb8(255, 0, 0);
        assert!(recorder.texts.iter().any(|(text, color, clip)| {
            text == "abcdef"
                && *color == foreground
                && clip.is_some_and(|rect| (rect.w - 16.0).abs() < 0.01)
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
            Size::new(240.0, 120.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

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

    #[test]
    fn typography_text_area_uses_styled_measure_and_render_hooks() {
        let typography = styled_probe_typography();
        let mut area = TextArea::new("styled.area")
            .with_text("abc")
            .typography(typography.clone());
        let probe = StyledProbe::default();
        mount_with(&mut area, &probe, 240.0, 120.0);
        assert_eq!(
            area.line_h, STYLED_PROBE_HEIGHT,
            "styled 行高必须来自 line_height_styled"
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(
            area.x_in_line(0, 3),
            3.0 * STYLED_PROBE_ADVANCE,
            "命中/选区几何必须使用 styled 格宽"
        );
        assert_eq!(area.ink_overflow(&probe), Some(6.0));
        assert!(probe.ink_bounds_styled_calls.get() > 0);

        let mut probe = probe;
        area.render(&mut probe);
        assert_eq!(
            probe.legacy_draws.get(),
            0,
            "styled TextArea 不得调用 legacy draw_text"
        );
        let calls = probe.styled_calls.borrow();
        let call = calls
            .iter()
            .find(|call| call.text == "abc" && call.typography == typography)
            .expect("正文必须带完整 TypographyStyle 走 styled 绘制");
        assert_eq!(call.style.size, Some(18.0));
        assert!(call.style.italic);
        assert!(!call.style.bold);

        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        let _ = area.event(&mut event_ctx, &UiEvent::Focus(true));
        let mut preedit = Composition::empty();
        assert!(preedit.set("xy", None, None));
        let mut event_ctx = EventCtx::new(None, Size::new(240.0, 120.0));
        assert_eq!(
            area.event(&mut event_ctx, &UiEvent::ComposeSnapshot(preedit)),
            EventResult::Redraw
        );
        drop(calls);
        let before = probe.measure_styled_calls.get();
        area.render(&mut probe);
        assert!(
            probe.measure_styled_calls.get() > before,
            "TextArea preedit shaping 必须走 styled 度量"
        );
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        let preedit = calls
            .iter()
            .find(|call| call.text == "xy" && call.typography == typography)
            .unwrap_or_else(|| panic!("preedit 必须带完整 TypographyStyle 绘制：{:?}", *calls));
        assert!(
            preedit.via_line,
            "带 runs 的 preedit 必须走 draw_text_line_styled"
        );
        assert_eq!(preedit.baseline_offset, STYLED_PROBE_BASELINE);
    }

    #[test]
    fn legacy_text_area_without_typography_never_uses_styled_hooks() {
        let mut area = TextArea::new("legacy.area").with_text("abc");
        let mut probe = StyledProbe::default();
        mount_with(&mut area, &probe, 240.0, 120.0);
        assert_eq!(area.line_h, 16.0);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(area.x_in_line(0, 3), 3.0 * 10.0);

        area.render(&mut probe);
        assert!(probe.legacy_draws.get() > 0);
        assert!(
            probe.styled_calls.borrow().is_empty(),
            "未 opt-in typography 的 TextArea 不得进入 styled 绘制"
        );
    }

    #[test]
    fn render_uses_theme_for_placeholder_gutter_and_body_text() {
        for theme in [Theme::DARK, Theme::LIGHT, Theme::HIGH_CONTRAST] {
            let metrics = TokenRecorder::new(theme, 1.0);
            let mut area = TextArea::new("theme.area.placeholder")
                .placeholder("hint")
                .line_numbers(true);
            let mut cache = LayoutCache::new();
            area.measure(
                &metrics,
                Constraints::loose(Size::new(240.0, 100.0)),
                &mut cache,
            );
            area.arrange(Rect::new(0.0, 0.0, 240.0, 100.0), &metrics, &mut cache);
            let mut rec = TokenRecorder::new(theme, 1.0);
            area.render(&mut rec);

            let muted = theme.muted_text_color();
            let hint = rec
                .texts
                .iter()
                .find(|text| text.text == "hint")
                .expect("占位提示");
            assert_eq!(hint.fg, muted, "占位提示必须使用主题 muted 色");
            let line_number = rec
                .texts
                .iter()
                .find(|text| text.text == "1")
                .expect("行号 1");
            assert_eq!(line_number.fg, muted, "行号文字必须使用主题 muted 色");
            assert!(
                rec.fills.iter().any(|fill| {
                    fill.color == theme.style(Role::PANEL, State::Normal).bg
                        && (fill.rect.w - area.gutter_w).abs() < 0.01
                }),
                "行号槽底色必须来自主题 panel 表面"
            );
            assert!(
                rec.fills.iter().any(|fill| {
                    fill.color == theme.divider_color() && (fill.rect.w - 1.0).abs() < 0.01
                }),
                "行号槽分隔线必须来自主题 divider 色"
            );

            let mut body = TextArea::new("theme.area.body").with_text("ab");
            let mut cache = LayoutCache::new();
            body.measure(
                &metrics,
                Constraints::loose(Size::new(240.0, 100.0)),
                &mut cache,
            );
            body.arrange(Rect::new(0.0, 0.0, 240.0, 100.0), &metrics, &mut cache);
            let mut rec = TokenRecorder::new(theme, 1.0);
            body.render(&mut rec);
            let text = rec
                .texts
                .iter()
                .find(|text| text.text == "ab")
                .expect("正文");
            assert_eq!(
                text.fg,
                theme.style(Role::TEXT_INPUT, State::Normal).fg,
                "正文前景色必须跟随主题"
            );
        }
    }

    #[test]
    fn render_uses_theme_selection_caret_and_explicit_style_override() {
        for theme in [Theme::DARK, Theme::LIGHT, Theme::HIGH_CONTRAST] {
            let themed = theme.style(Role::TEXT_INPUT, State::Focused);
            let metrics = TokenRecorder::new(theme, 1.0);
            let mut area = TextArea::new("theme.area.selection").with_text("ab");
            let mut cache = LayoutCache::new();
            area.measure(
                &metrics,
                Constraints::loose(Size::new(240.0, 100.0)),
                &mut cache,
            );
            area.arrange(Rect::new(0.0, 0.0, 240.0, 100.0), &metrics, &mut cache);
            let mut event_ctx = ctx();
            let _ = area.event(&mut event_ctx, &UiEvent::Focus(true));
            area.buffer.set_selection(0, 1);

            let mut rec = TokenRecorder::new(theme, 1.0);
            area.render(&mut rec);
            let body = rec
                .texts
                .iter()
                .find(|text| text.text == "ab")
                .expect("正文");
            assert_eq!(body.fg, themed.fg, "聚焦正文色必须来自主题 Focused 状态");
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
        }

        let explicit = Color::rgba(0.9, 0.2, 0.1, 1.0);
        let metrics = TokenRecorder::new(Theme::LIGHT, 1.0);
        let mut area = TextArea::new("theme.area.explicit")
            .with_text("ab")
            .style(TextStyle::fg(explicit));
        let mut cache = LayoutCache::new();
        area.measure(
            &metrics,
            Constraints::loose(Size::new(240.0, 100.0)),
            &mut cache,
        );
        area.arrange(Rect::new(0.0, 0.0, 240.0, 100.0), &metrics, &mut cache);
        let mut rec = TokenRecorder::new(Theme::LIGHT, 1.0);
        area.render(&mut rec);
        let body = rec
            .texts
            .iter()
            .find(|text| text.text == "ab")
            .expect("正文");
        assert_eq!(body.fg, explicit, "显式 .style(...) 前景色必须优先于主题");
    }
}
