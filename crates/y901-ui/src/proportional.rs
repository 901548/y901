//! 比例字形排版引擎。
//!
//! 与 [`CellGridEngine`](crate::CellGridEngine) 共用 [`TextLayoutEngine`] 契约：
//! 断行使用 UAX #14，字素簇使用 UAX #29，段落方向使用 Unicode Bidi P2/P3；
//! 后端提供 shaped 行时直接消费真实 advance/kerning/ligature，否则退回
//! [`TextMetrics`](crate::TextMetrics) 的逐簇度量。
//!
//! 本模块**不改控件**。控件迁移仍按阶段计划逐个进行；这里先提供可单测、可缓存、
//! 可导出字形位置的排版核心。

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use unicode_bidi::BidiInfo;
use unicode_linebreak::{linebreaks, BreakOpportunity};

use crate::cluster;
use crate::color::TextStyle;
use crate::geometry::{Pos, Rect, Size};
use crate::text_bidi::{clip_line_runs, shape_line_runs_outcome, BidiParagraph, ShapingFailure};
use crate::text_layout::{
    laid_out_text_retained_bytes, line_index_at_y, CaretRect, LaidOutText, LineBox,
    LineBoxGeometry, LineHeight, TextAlign, TextLayoutEngine, TextMeasurement,
};
use crate::typography::{FontGeneration, TypographyMetrics, TypographyStyle};
use crate::widget::{
    ShapedLineLayout, TextCaret, TextDirection, TextGlyph, TextLayoutReportLookup, TextMetrics,
    TextRun, VisualCaretStop,
};
use crate::wrap::WrapMode;

const DEFAULT_CACHE_CAPACITY: usize = 64;
const DEFAULT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_CACHED_LAYOUT_BYTES: usize = 1024 * 1024;

/// 折行候选探测策略。
///
/// 默认 [`Linear`](Self::Linear) 逐候选扫描，并在**首次溢出**时回退到最后
/// 一个可放下的机会点；即使字体度量/前缀宽度不单调，也保持这一既有语义。
///
/// [`Exponential`](Self::Exponential) 使用指数步长 + 二分，把候选探测次数从
/// O(k) 降到 O(log k)。它假设“前缀宽度随候选终点单调不减”；若后端存在
/// 非单调前缀（例如异常 kerning/字体回退），可能越过中间已溢出的候选。
/// 因此该策略必须显式启用，调用方应先确认自己的 `TextMetrics` 满足单调性。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WrapProbeStrategy {
    /// 逐候选扫描，首次溢出即停止；保留旧折行语义。
    #[default]
    Linear,
    /// 指数步长 + 二分探测；要求前缀宽度单调。
    Exponential,
}

impl WrapProbeStrategy {
    fn key(self) -> u8 {
        match self {
            Self::Linear => 0,
            Self::Exponential => 1,
        }
    }
}

/// 一条待排版的视觉行。
///
/// `width` 是折行阶段已经算好的可见宽度；`layout` 仅在所选范围没有行尾空白、
/// 后端返回 full-shaping 时保留，供 [`ProportionalEngine::layout_line`] 直接复用，
/// 避免同一个前缀在“测量”和“成行”两个阶段各 shape 一次。
struct LinePlan {
    range: Range<usize>,
    direction: TextDirection,
    width: f32,
    layout: Option<ShapedLineLayout>,
    visual_stops: Vec<VisualCaretStop>,
    runs: Vec<TextRun>,
    indent: f32,
    paragraph_start: bool,
    paragraph_end: bool,
}

struct LineCandidate {
    cut: usize,
    width: f32,
    layout: Option<ShapedLineLayout>,
    visual_stops: Vec<VisualCaretStop>,
    runs: Vec<TextRun>,
    mandatory: bool,
}

/// 两端对齐所需的行级上下文。
struct JustifyRequest<'a> {
    text: &'a str,
    direction: TextDirection,
    runs: &'a [TextRun],
    visual_stops: &'a [VisualCaretStop],
    offset_x: f32,
    extra: f32,
    target_right: f32,
}

/// 比例排版策略。
///
/// 该引擎借用任意 [`TextMetrics`]：真实字体后端覆盖
/// [`TextMetrics::shaped_line_full_directional`] 后，Latin 的 kerning/ligature 与
/// 复杂脚本的 bidi glyph 顺序都会进入行盒；测试替身未覆盖时退回逐簇度量，
/// 行为仍然确定。
pub struct ProportionalEngine<'a, M: TextMetrics + ?Sized> {
    metrics: &'a M,
    line_height: LineHeight,
    geometry: LineBoxGeometry,
    direction: TextDirection,
    wrap_probe_strategy: WrapProbeStrategy,
    wrap_mode: WrapMode,
    align: TextAlign,
    first_line_indent: f32,
    paragraph_spacing: f32,
    cache: Mutex<LayoutCache>,
}

impl<'a, M: TextMetrics + ?Sized> ProportionalEngine<'a, M> {
    /// 构造比例排版引擎，默认行高 `Normal`、方向 `Auto`、线性折行探测、
    /// LRU 容量 64。
    pub fn new(metrics: &'a M) -> Self {
        Self {
            metrics,
            line_height: LineHeight::Normal,
            geometry: LineBoxGeometry::Legacy,
            direction: TextDirection::Auto,
            wrap_probe_strategy: WrapProbeStrategy::Linear,
            wrap_mode: WrapMode::Word,
            align: TextAlign::Left,
            first_line_indent: 0.0,
            paragraph_spacing: 0.0,
            cache: Mutex::new(LayoutCache::new(DEFAULT_CACHE_CAPACITY)),
        }
    }

    /// 设置行高策略。
    pub fn with_line_height(mut self, line_height: LineHeight) -> Self {
        self.line_height = line_height;
        self
    }

    /// 启用 T1 Typography 行盒几何（显式 opt-in）。
    ///
    /// 关闭（默认）时保持既有行为：所有行盒高度等于解析后的行高，
    /// `LineBox::height == LineAdvance`。启用后：
    /// - `LineBox::height = max_ascent + max_descent + primary_line_gap`；
    /// - `baseline = top + max_ascent`；
    /// - `Fixed` 只控制 LineAdvance，允许相邻行盒重叠；
    /// - `LaidOutText::size.h = last.top + last.height`。
    ///
    /// 旧控件与 CellGrid 路径不会自动启用本模式。
    pub fn with_typography_geometry(mut self) -> Self {
        self.geometry = LineBoxGeometry::Typography;
        self
    }

    /// 显式设置行盒几何模式。
    pub fn with_geometry(mut self, geometry: LineBoxGeometry) -> Self {
        self.geometry = geometry;
        self
    }

    /// 设置全局基础方向；`Auto` 时逐段落执行 P2/P3。
    pub fn with_direction(mut self, direction: TextDirection) -> Self {
        self.direction = direction;
        self
    }

    /// 设置折行候选探测策略；默认 [`WrapProbeStrategy::Linear`]。
    ///
    /// 只有确认前缀宽度随候选终点单调后，才应启用
    /// [`WrapProbeStrategy::Exponential`]。
    pub fn with_wrap_probe_strategy(mut self, strategy: WrapProbeStrategy) -> Self {
        self.wrap_probe_strategy = strategy;
        self
    }

    /// 设置自动折行模式；默认 [`WrapMode::Word`]。
    ///
    /// [`WrapMode::NoWrap`] 与 `max_width <= 0` 的行为一致：只按段落分隔符切行。
    pub fn with_wrap_mode(mut self, mode: WrapMode) -> Self {
        self.wrap_mode = mode;
        self
    }

    /// 设置行内水平对齐；默认 [`TextAlign::Left`]。
    ///
    /// 居中/右对齐以有限的 `max_width` 为容器宽度，通过平移每个行盒的
    /// caret/glyph X 实现；[`LineBox::content_left`] 返回实际绘制起点。
    pub fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    /// 设置每个段落首页行的左缩进（逻辑像素，非有限/负数按 0 处理）。
    ///
    /// 缩进同时从首行可用宽度中扣除；后续软换行行不缩进。
    pub fn with_first_line_indent(mut self, indent: f32) -> Self {
        self.first_line_indent = finite_non_negative(indent);
        self
    }

    /// 设置段与段之间的额外垂直间距（逻辑像素，非有限/负数按 0 处理）。
    pub fn with_paragraph_spacing(mut self, spacing: f32) -> Self {
        self.paragraph_spacing = finite_non_negative(spacing);
        self
    }

    /// 设置布局缓存容量；`0` 关闭缓存。
    pub fn with_cache_capacity(mut self, capacity: usize) -> Self {
        self.cache = Mutex::new(LayoutCache::new(capacity));
        self
    }

    /// 被包装的字体度量。
    pub fn metrics(&self) -> &M {
        self.metrics
    }

    /// 当前行高策略。
    pub fn line_height(&self) -> LineHeight {
        self.line_height
    }

    /// 当前行盒几何模式。
    pub fn geometry(&self) -> LineBoxGeometry {
        self.geometry
    }

    /// 当前基础方向。
    pub fn direction(&self) -> TextDirection {
        self.direction
    }

    /// 当前折行候选探测策略。
    pub fn wrap_probe_strategy(&self) -> WrapProbeStrategy {
        self.wrap_probe_strategy
    }

    /// 当前自动折行模式。
    pub fn wrap_mode(&self) -> WrapMode {
        self.wrap_mode
    }

    /// 当前行内水平对齐。
    pub fn align(&self) -> TextAlign {
        self.align
    }

    /// 当前段落首行缩进。
    pub fn first_line_indent(&self) -> f32 {
        self.first_line_indent
    }

    /// 当前段间距。
    pub fn paragraph_spacing(&self) -> f32 {
        self.paragraph_spacing
    }

    /// 当前缓存项数（开发者诊断）。
    pub fn cached_layout_count(&self) -> usize {
        self.cache().len
    }

    /// 查询与真实 shaping 同源的只读 layout report。
    ///
    /// **Experimental / layout-local**：本方法只按引擎当前基础方向转调
    /// [`TextMetrics::shaped_layout_report_directional`]，不会在 UI 层重算映射。
    /// 返回的 `Arc` 与字体后端的 shaped-layout 缓存共享同一份 ledger；
    /// 旧 cell 后端或 shaping 失败会显式得到
    /// [`TextLayoutReportLookup::Unavailable`]。
    pub fn shaped_layout_report(&self, text: &str, style: &TextStyle) -> TextLayoutReportLookup {
        self.metrics
            .shaped_layout_report_directional(text, style, self.direction)
    }

    /// 清空布局缓存。
    pub fn clear_layout_cache(&self) {
        let mut cache = self.cache();
        cache.clear();
    }

    /// 返回缓存中的共享排版结果。
    ///
    /// 控件若只需要读行盒，应使用本方法避免每个 frame 克隆整个 `LaidOutText`。
    /// [`TextLayoutEngine::layout`] 保留 owned 返回以维持契约兼容。
    pub fn layout_shared(&self, text: &str, style: &TextStyle, max_width: f32) -> Arc<LaidOutText> {
        let max_width = normalize_width(max_width);
        if self.cache().capacity == 0 {
            return match self.layout_uncached(text, style, max_width) {
                Ok(layout) => Arc::new(layout),
                Err(ShapingFailure) => Arc::new(LaidOutText {
                    lines: Vec::new(),
                    size: Size::new(0.0, 0.0),
                    max_width,
                    text_len: text.len(),
                }),
            };
        }
        let query = LayoutQuery::new(
            text,
            style,
            max_width,
            self.line_height,
            self.geometry,
            self.direction,
            self.wrap_probe_strategy,
            self.wrap_mode,
            self.align,
            self.first_line_indent,
            self.paragraph_spacing,
            self.metrics.scale(),
            self.metrics.font_generation(),
        );
        let hash = layout_hash(&query);
        if let Some(hit) = self.cache().get(hash, &query) {
            return hit;
        }
        let layout = match self.layout_uncached(text, style, max_width) {
            Ok(layout) => Arc::new(layout),
            Err(ShapingFailure) => {
                return Arc::new(LaidOutText {
                    lines: Vec::new(),
                    size: Size::new(0.0, 0.0),
                    max_width,
                    text_len: text.len(),
                });
            }
        };
        self.cache()
            .insert(hash, LayoutKey::from_query(query), Arc::clone(&layout));
        layout
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, LayoutCache> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn layout_uncached(
        &self,
        text: &str,
        style: &TextStyle,
        max_width: f32,
    ) -> Result<LaidOutText, ShapingFailure> {
        let legacy_line_height =
            finite_non_negative(self.line_height.resolve(self.metrics.line_height(style)));
        let legacy_baseline_offset = finite_non_negative(self.metrics.baseline_offset(style));
        let wrap_enabled =
            max_width.is_finite() && max_width > 0.0 && self.wrap_mode != WrapMode::NoWrap;
        let first_line_indent = finite_non_negative(self.first_line_indent);
        let paragraph_spacing = finite_non_negative(self.paragraph_spacing);

        let mut line_plans: Vec<LinePlan> = Vec::new();
        for (paragraph_index, content) in
            crate::wrap::paragraph_ranges(text).into_iter().enumerate()
        {
            self.wrap_paragraph(
                text,
                content,
                style,
                self.direction,
                max_width,
                wrap_enabled,
                paragraph_index > 0,
                first_line_indent,
                &mut line_plans,
            )?;
        }
        if line_plans.is_empty() {
            line_plans.push(LinePlan {
                range: 0..0,
                direction: TextDirection::Ltr,
                width: 0.0,
                layout: None,
                visual_stops: Vec::new(),
                runs: Vec::new(),
                indent: 0.0,
                paragraph_start: false,
                paragraph_end: true,
            });
        }
        for index in 0..line_plans.len() {
            line_plans[index].paragraph_end = line_plans
                .get(index + 1)
                .is_none_or(|next| next.paragraph_start);
        }

        let mut lines = Vec::with_capacity(line_plans.len());
        let mut width = 0.0f32;
        match self.geometry {
            LineBoxGeometry::Legacy => {
                let mut top = 0.0f32;
                for plan in line_plans {
                    if plan.paragraph_start {
                        top += paragraph_spacing;
                    }
                    let line = self.layout_line(
                        text,
                        plan,
                        style,
                        top,
                        legacy_line_height,
                        top + legacy_baseline_offset,
                        max_width,
                    )?;
                    width = width.max(line.width);
                    lines.push(line);
                    top += legacy_line_height;
                }
                let height = lines.last().map_or(0.0, |line| line.top + line.height);
                let size_width = if wrap_enabled && self.align != TextAlign::Left {
                    max_width
                } else {
                    width
                };
                Ok(LaidOutText {
                    size: Size::new(size_width, height),
                    lines,
                    max_width,
                    text_len: text.len(),
                })
            }
            LineBoxGeometry::Typography => {
                let primary = self.metrics.font_metrics(style);
                let primary_line_gap = finite_non_negative(primary.line_gap());
                let mut top = 0.0f32;
                for plan in line_plans {
                    if plan.paragraph_start {
                        top += paragraph_spacing;
                    }
                    let line_metrics = if plan.range.is_empty() {
                        primary
                    } else if plan.runs.is_empty() {
                        self.metrics.line_font_metrics_directional(
                            &text[plan.range.clone()],
                            style,
                            plan.direction,
                        )
                    } else {
                        self.metrics.line_font_metrics_with_runs(
                            &text[plan.range.clone()],
                            style,
                            &plan.runs,
                        )
                    };
                    let ascent = finite_non_negative(line_metrics.ascent());
                    let descent = finite_non_negative(line_metrics.descent());
                    let height = finite_non_negative(ascent + descent + primary_line_gap);
                    let advance = match self.line_height {
                        LineHeight::Normal => height,
                        LineHeight::Fixed(px) if px.is_finite() && px > 0.0 => px,
                        LineHeight::Multiple(multiple)
                            if multiple.is_finite() && multiple > 0.0 =>
                        {
                            let resolved = height * multiple;
                            if resolved.is_finite() && resolved > 0.0 {
                                resolved
                            } else {
                                height
                            }
                        }
                        LineHeight::Fixed(_) | LineHeight::Multiple(_) => height,
                    };
                    let line =
                        self.layout_line(text, plan, style, top, height, top + ascent, max_width)?;
                    width = width.max(line.width);
                    lines.push(line);
                    top += advance;
                }
                let height = lines.last().map_or(0.0, |line| line.top + line.height);
                let size_width = if wrap_enabled && self.align != TextAlign::Left {
                    max_width
                } else {
                    width
                };
                Ok(LaidOutText {
                    size: Size::new(size_width, height),
                    lines,
                    max_width,
                    text_len: text.len(),
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_paragraph(
        &self,
        text: &str,
        range: Range<usize>,
        style: &TextStyle,
        base_direction: TextDirection,
        max_width: f32,
        wrap_enabled: bool,
        paragraph_start: bool,
        first_line_indent: f32,
        out: &mut Vec<LinePlan>,
    ) -> Result<(), ShapingFailure> {
        let paragraph = &text[range.clone()];
        let bidi = BidiParagraph::new(paragraph, base_direction);
        let direction = bidi.direction();
        if range.is_empty() || !wrap_enabled {
            let runs = bidi.runs_for_line(0..paragraph.len());
            let (width, layout, visual_stops) = if range.is_empty() {
                (0.0, None, Vec::new())
            } else {
                self.probe_visible(text, range.clone(), style, direction, &runs)?
            };
            out.push(LinePlan {
                range,
                direction,
                width,
                layout,
                visual_stops,
                runs,
                indent: first_line_indent,
                paragraph_start,
                paragraph_end: false,
            });
            return Ok(());
        }

        let boundaries: Vec<usize> = cluster::cluster_boundaries(paragraph)
            .into_iter()
            .map(|offset| range.start + offset)
            .collect();
        let mut opportunities: Vec<(usize, bool)> = linebreaks(paragraph)
            .map(|(offset, opportunity)| {
                let global = range.start + offset;
                (
                    boundary_at_or_before(&boundaries, global),
                    opportunity == BreakOpportunity::Mandatory,
                )
            })
            .filter(|(end, _)| *end > range.start && *end <= range.end)
            .collect();
        opportunities.sort_by_key(|(end, _)| *end);
        opportunities.dedup_by(|right, left| {
            if right.0 == left.0 {
                left.1 |= right.1;
                true
            } else {
                false
            }
        });
        if opportunities.last().map(|(end, _)| *end) != Some(range.end) {
            opportunities.push((range.end, true));
        } else if let Some(last) = opportunities.last_mut() {
            last.0 = range.end;
            last.1 = true;
        }

        let mut line_start = range.start;
        while line_start < range.end {
            let first_line = line_start == range.start;
            let line_limit = if first_line {
                (max_width - first_line_indent).max(0.0)
            } else {
                max_width
            };
            let first = opportunities.partition_point(|(end, _)| *end <= line_start);
            // 第一个强制机会（显式换行或段尾）。段尾可能离当前行很远，
            // 不能在探测前就 shape 整段剩余文本。
            let mandatory_index = opportunities[first..]
                .iter()
                .position(|(_, mandatory)| *mandatory)
                .map(|offset| first + offset)
                .unwrap_or(opportunities.len() - 1);
            let mandatory_end = opportunities[mandatory_index].0;
            let mut probe = |candidate_end: usize| -> Result<LineCandidate, ShapingFailure> {
                let runs =
                    bidi.runs_for_line((line_start - range.start)..(candidate_end - range.start));
                let (width, layout, visual_stops) =
                    self.probe_visible(text, line_start..candidate_end, style, direction, &runs)?;
                Ok(LineCandidate {
                    cut: candidate_end,
                    width,
                    layout,
                    visual_stops,
                    runs,
                    mandatory: false,
                })
            };
            let decision = if self.wrap_mode == WrapMode::Character {
                None
            } else {
                self.select_soft_candidate(
                    text,
                    line_start,
                    &opportunities,
                    first,
                    mandatory_index,
                    line_limit,
                    &mut probe,
                )?
            };

            let selected = match decision {
                Some(candidate) => candidate,
                None => {
                    // 所有 UAX #14 机会都放不下时（典型：单个超长英文单词），
                    // 仍要按字素簇**贪心填满**当前行，而不是每次只前进一个簇。
                    // 否则一个 9 字母单词在 40px 宽里会变成 9 行。
                    let first = boundaries.partition_point(|end| *end <= line_start);
                    self.select_grapheme_candidate(
                        &boundaries,
                        first,
                        opportunities[mandatory_index].0,
                        line_limit,
                        &mut probe,
                    )?
                }
            };
            let LineCandidate {
                mut cut,
                mut width,
                mut layout,
                mut visual_stops,
                mut runs,
                mandatory,
            } = selected;
            let mut needs_reprobe = false;
            if cut > line_start {
                let bounded = cut.min(range.end);
                if bounded != cut {
                    cut = bounded;
                    needs_reprobe = true;
                }
            } else {
                cut = next_boundary(&boundaries, line_start, range.end);
                runs = bidi.runs_for_line((line_start - range.start)..(cut - range.start));
                let probed = self.probe_visible(text, line_start..cut, style, direction, &runs)?;
                width = probed.0;
                layout = probed.1;
                visual_stops = probed.2;
            }
            // 行首空白不应独占一条视觉行：若候选只覆盖空白，把首个非空白
            // 字素簇一并收进来。字符范围仍连续，光标/选区不会丢失空白。
            let visible_cut =
                extend_whitespace_only_cut(text, &boundaries, line_start, cut, mandatory_end);
            if visible_cut != cut {
                cut = visible_cut;
                needs_reprobe = true;
            }
            // 与 `wrap.rs` 共用避头尾判定；只在软断点上调整，强制断点保持
            // UAX #14 的语义。
            if !mandatory && cut > line_start && cut < range.end {
                let start_cluster = boundary_index(&boundaries, line_start);
                let cut_cluster = boundary_index(&boundaries, cut);
                let limit_cluster = boundary_index(&boundaries, mandatory_end.max(cut));
                let cluster_count = boundaries.len().saturating_sub(1);
                let starts_forbidden = |mut index: usize| {
                    while index < cluster_count
                        && text[boundaries[index]..boundaries[index + 1]]
                            .chars()
                            .all(char::is_whitespace)
                    {
                        index += 1;
                    }
                    index < cluster_count
                        && crate::wrap::is_line_start_forbidden(
                            &text[boundaries[index]..boundaries[index + 1]],
                        )
                };
                let ends_forbidden = |mut index: usize| {
                    while index > start_cluster
                        && text[boundaries[index]..boundaries[index + 1]]
                            .chars()
                            .all(char::is_whitespace)
                    {
                        index -= 1;
                    }
                    index < cluster_count
                        && crate::wrap::is_line_end_forbidden(
                            &text[boundaries[index]..boundaries[index + 1]],
                        )
                };
                let adjusted = crate::wrap::adjust_kinsoku_boundary(
                    start_cluster,
                    cut_cluster,
                    limit_cluster,
                    starts_forbidden,
                    ends_forbidden,
                );
                if adjusted > start_cluster && adjusted != cut_cluster {
                    let adjusted_cut = boundaries[adjusted.min(boundaries.len() - 1)];
                    if adjusted_cut > line_start {
                        cut = adjusted_cut;
                        needs_reprobe = true;
                    }
                }
            }
            // 避头尾可能把切点移回空白；再次保证当前行包含可见内容。
            let visible_cut =
                extend_whitespace_only_cut(text, &boundaries, line_start, cut, mandatory_end);
            if visible_cut != cut {
                cut = visible_cut;
                needs_reprobe = true;
            }
            if needs_reprobe {
                runs = bidi.runs_for_line((line_start - range.start)..(cut - range.start));
                let probed = self.probe_visible(text, line_start..cut, style, direction, &runs)?;
                width = probed.0;
                layout = probed.1;
                visual_stops = probed.2;
            }
            out.push(LinePlan {
                range: line_start..cut,
                direction,
                width,
                layout,
                visual_stops,
                runs,
                indent: if first_line { first_line_indent } else { 0.0 },
                paragraph_start: paragraph_start && first_line,
                paragraph_end: false,
            });
            line_start = cut;
            if mandatory && line_start >= range.end {
                break;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn select_soft_candidate(
        &self,
        text: &str,
        line_start: usize,
        opportunities: &[(usize, bool)],
        first: usize,
        mandatory_index: usize,
        max_width: f32,
        probe: &mut impl FnMut(usize) -> Result<LineCandidate, ShapingFailure>,
    ) -> Result<Option<LineCandidate>, ShapingFailure> {
        let candidates: Vec<usize> = opportunities[first..mandatory_index]
            .iter()
            .map(|(end, _)| *end)
            .filter(|end| line_has_visible_content(text, line_start, *end))
            .collect();
        match self.wrap_probe_strategy {
            WrapProbeStrategy::Linear => {
                let mut last_fit = None;
                for &end in &candidates {
                    let candidate = probe(end)?;
                    if candidate.width <= max_width {
                        last_fit = Some(candidate);
                    } else {
                        // 保留旧语义：首次溢出就停止，不能因为后续候选又变窄
                        // 而跨过它。
                        return Ok(last_fit);
                    }
                }
                let mut mandatory = probe(opportunities[mandatory_index].0)?;
                mandatory.mandatory = true;
                Ok(if mandatory.width <= max_width {
                    Some(mandatory)
                } else {
                    last_fit
                })
            }
            WrapProbeStrategy::Exponential => {
                let candidate_count = candidates.len();
                let mut last_fit: Option<LineCandidate> = None;
                let mut last_fit_offset: Option<usize> = None;
                let mut overflow_offset: Option<usize> = None;
                // 该分支假设前缀宽度单调。候选探测是 O(log k)；每次探测仍需
                // shape 一个前缀，因此这里的 k 指候选次数，不是总 shaping 成本。
                let mut step = 1usize;
                while step <= candidate_count {
                    let offset = step - 1;
                    let candidate = probe(candidates[offset])?;
                    if candidate.width <= max_width {
                        last_fit = Some(candidate);
                        last_fit_offset = Some(offset);
                        if step == candidate_count {
                            break;
                        }
                        step = step.saturating_mul(2).min(candidate_count);
                    } else {
                        overflow_offset = Some(offset);
                        break;
                    }
                }
                if let Some(overflow) = overflow_offset {
                    if let Some(fit_offset) = last_fit_offset {
                        let mut lo = fit_offset + 1;
                        let mut hi = overflow;
                        while lo < hi {
                            let mid = lo + (hi - lo) / 2;
                            let candidate = probe(candidates[mid])?;
                            if candidate.width <= max_width {
                                last_fit = Some(candidate);
                                lo = mid + 1;
                            } else {
                                hi = mid;
                            }
                        }
                    }
                    Ok(last_fit)
                } else {
                    // 所有非强制机会都放得下，再检查第一个强制机会。若它放不下，
                    // 仍回退到最后一个可放下的软断点。
                    let mut mandatory = probe(opportunities[mandatory_index].0)?;
                    mandatory.mandatory = true;
                    Ok(if mandatory.width <= max_width {
                        Some(mandatory)
                    } else {
                        last_fit
                    })
                }
            }
        }
    }

    fn select_grapheme_candidate(
        &self,
        boundaries: &[usize],
        first: usize,
        mandatory_end: usize,
        max_width: f32,
        probe: &mut impl FnMut(usize) -> Result<LineCandidate, ShapingFailure>,
    ) -> Result<LineCandidate, ShapingFailure> {
        let limit = boundaries.partition_point(|end| *end <= mandatory_end);
        if limit <= first || first >= boundaries.len() {
            return probe(mandatory_end);
        }
        let candidates = &boundaries[first..limit];
        let selected = match self.wrap_probe_strategy {
            WrapProbeStrategy::Linear => {
                let mut last_fit = None;
                for end in candidates {
                    let candidate = probe(*end)?;
                    if candidate.width <= max_width {
                        last_fit = Some(candidate);
                    } else {
                        break;
                    }
                }
                last_fit
            }
            WrapProbeStrategy::Exponential => {
                let count = candidates.len();
                let mut last_fit: Option<LineCandidate> = None;
                let mut last_fit_offset: Option<usize> = None;
                let mut overflow_offset: Option<usize> = None;
                let mut step = 1usize;
                while step <= count {
                    let offset = step - 1;
                    let candidate = probe(candidates[offset])?;
                    if candidate.width <= max_width {
                        last_fit = Some(candidate);
                        last_fit_offset = Some(offset);
                        if step == count {
                            break;
                        }
                        step = step.saturating_mul(2).min(count);
                    } else {
                        overflow_offset = Some(offset);
                        break;
                    }
                }
                if let (Some(overflow), Some(fit_offset)) = (overflow_offset, last_fit_offset) {
                    let mut lo = fit_offset + 1;
                    let mut hi = overflow;
                    while lo < hi {
                        let mid = lo + (hi - lo) / 2;
                        let candidate = probe(candidates[mid])?;
                        if candidate.width <= max_width {
                            last_fit = Some(candidate);
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                }
                last_fit
            }
        };
        let mut selected = match selected {
            Some(candidate) => candidate,
            None => probe(candidates[0])?,
        };
        selected.mandatory = selected.cut == mandatory_end;
        Ok(selected)
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_line(
        &self,
        text: &str,
        plan: LinePlan,
        style: &TextStyle,
        top: f32,
        height: f32,
        baseline: f32,
        container_width: f32,
    ) -> Result<LineBox, ShapingFailure> {
        let LinePlan {
            range,
            direction,
            width,
            layout,
            visual_stops,
            runs,
            indent,
            paragraph_start: _,
            paragraph_end,
        } = plan;
        let line_text = &text[range.clone()];
        let (mut full, visual_stops) = if self.align == TextAlign::Justify
            && !paragraph_end
            && visual_stops.is_empty()
            && !line_text.is_empty()
            && !runs.is_empty()
        {
            match shape_line_runs_outcome(self.metrics, line_text, style, &runs)? {
                Some((layout, stops)) => (Some(layout), stops),
                None => (layout, Vec::new()),
            }
        } else {
            (layout, visual_stops)
        };
        if full.is_none() {
            full = match shape_line_runs_outcome(self.metrics, line_text, style, &runs)? {
                Some((layout, _)) => Some(layout),
                None => match self
                    .metrics
                    .shaped_line_full_directional(line_text, style, direction)
                {
                    Some(layout) => Some(layout),
                    None if self.metrics.shaping_fail_closed() => {
                        return Err(ShapingFailure);
                    }
                    None => None,
                },
            };
        }
        // 兼容只实现旧 `shaped_line` 的后端（RTL 测试替身、第三方后端）：
        // 完整方向化接口优先，其次旧接口，最后才是逐簇度量。
        let simple = if full.is_none() {
            self.metrics.shaped_line(line_text, style)
        } else {
            None
        };
        let mut carets = if let Some(layout) = &full {
            normalize_carets(layout.carets.clone(), line_text, style, self.metrics)
        } else if let Some(layout) = &simple {
            normalize_carets(layout.carets.clone(), line_text, style, self.metrics)
        } else {
            self.fallback_carets(line_text, style, direction, &runs)
        };
        if carets.is_empty() {
            carets.push(TextCaret { offset: 0, x: 0.0 });
        }
        let mut glyphs = full
            .as_ref()
            .map(|layout| layout.glyphs.clone())
            .unwrap_or_default();
        if glyphs.is_empty() {
            glyphs = carets
                .iter()
                .map(|caret| TextGlyph {
                    offset: caret.offset,
                    face: 0,
                    glyph: 0,
                    x: caret.x,
                    y: 0.0,
                })
                .collect();
        }

        let width = finite_non_negative(width);
        let indent = finite_non_negative(indent);
        let shift = if container_width.is_finite() && container_width > 0.0 {
            match self.align {
                TextAlign::Left => indent,
                TextAlign::Center => indent + ((container_width - indent - width).max(0.0) * 0.5),
                TextAlign::Right => indent + (container_width - indent - width).max(0.0),
                TextAlign::Justify => indent,
            }
        } else {
            indent
        };
        if shift != 0.0 {
            for caret in &mut carets {
                caret.x += shift;
            }
            for glyph in &mut glyphs {
                glyph.x += shift;
            }
        }
        if self.align == TextAlign::Justify && !paragraph_end && container_width.is_finite() {
            let available = (container_width - indent).max(0.0);
            let extra = (available - width).max(0.0);
            Self::justify_positions(
                &mut carets,
                &mut glyphs,
                &JustifyRequest {
                    text: line_text,
                    direction,
                    runs: &runs,
                    visual_stops: &visual_stops,
                    offset_x: shift,
                    extra,
                    target_right: container_width,
                },
            );
        }
        let draw_runs = if !runs.is_empty() {
            runs
        } else {
            vec![TextRun {
                range: 0..line_text.len(),
                direction,
            }]
        };
        Ok(LineBox {
            start: range.start,
            end: range.end,
            top,
            width,
            height,
            baseline,
            carets,
            glyphs,
            direction,
            runs: draw_runs,
        })
    }

    /// 在光标/字形坐标上分配两端对齐的剩余空间。
    ///
    /// 有空白簇时只在词间空白后增加间距；没有空白簇（例如 CJK）时退化为
    /// 字素簇间分配。字形与 caret 使用同一组视觉锚点，保证绘制、命中与
    /// selection 不会互相错位。段落末行不调用本函数。
    fn justify_positions(
        carets: &mut [TextCaret],
        glyphs: &mut [TextGlyph],
        request: &JustifyRequest<'_>,
    ) {
        let JustifyRequest {
            text,
            direction,
            runs,
            visual_stops,
            offset_x,
            extra,
            target_right,
        } = *request;
        if extra <= 0.0 || carets.len() < 2 || text.is_empty() || !extra.is_finite() {
            return;
        }
        let visible_end = trim_trailing_spaces(text, 0, text.len());
        if visible_end == 0 {
            return;
        }

        let ltr = direction != TextDirection::Rtl;
        let mut anchors = Self::visual_justify_anchors(text, visible_end, runs, visual_stops, ltr);
        if !anchors.is_empty() {
            for anchor in &mut anchors {
                *anchor += offset_x;
            }
        } else if !visual_stops.is_empty() {
            // CJK 等没有词间空白的混排行：按视觉顺序取内部停靠点。不能按
            // 逻辑偏移取首尾，否则 bidi run 边界上的双 X 会选错边缘。
            let mut visual_x: Vec<f32> = visual_stops
                .iter()
                .filter(|stop| stop.caret.x.is_finite())
                .map(|stop| stop.caret.x + offset_x)
                .collect();
            visual_x.sort_by(|left, right| left.total_cmp(right));
            visual_x.dedup_by(|left, right| (*left - *right).abs() <= 0.001);
            if visual_x.len() > 2 {
                anchors.extend_from_slice(&visual_x[1..visual_x.len() - 1]);
            }
        }

        let mut stops: Vec<(usize, f32)> = carets
            .iter()
            .filter(|caret| caret.offset <= visible_end && caret.x.is_finite())
            .map(|caret| (caret.offset, caret.x))
            .collect();
        stops.sort_by_key(|(offset, _)| *offset);
        stops.dedup_by_key(|(offset, _)| *offset);
        if stops.len() < 2 {
            return;
        }

        if anchors.is_empty() {
            // 旧后端没有 visual stop 时保留逻辑偏移回退。对单方向文本结果
            // 与视觉路径一致；混排路径必须优先走上面的 visual stops。
            for pair in stops.windows(2) {
                let (left, right) = (pair[0], pair[1]);
                if left.0 >= visible_end || right.0 <= left.0 {
                    continue;
                }
                let end = right.0.min(visible_end);
                if end <= left.0 || !text[left.0..end].chars().all(char::is_whitespace) {
                    continue;
                }
                // LTR 用空白簇的右边缘作切割点，让右侧内容右移；RTL 用左边缘，
                // 让左侧内容左移。这样扩大的始终是空白本身，而不是字形推进。
                anchors.push(if ltr {
                    left.1.max(right.1)
                } else {
                    left.1.min(right.1)
                });
            }
            if anchors.is_empty() {
                // 没有 visual stops 且没有空白：每个内部字素边界都是一个可
                // 分配间隙。首尾停靠点不是间隙，不能把行外空间算进去。
                for (_, x) in &stops[1..stops.len() - 1] {
                    anchors.push(*x);
                }
            }
        }
        if anchors.is_empty() {
            return;
        }
        anchors.sort_by(|left, right| left.total_cmp(right));
        anchors.dedup_by(|left, right| (*left - *right).abs() <= 0.001);

        let per_gap = extra / anchors.len() as f32;
        let adjust = |x: f32| {
            let rank = if ltr {
                anchors
                    .iter()
                    .filter(|anchor| **anchor <= x + 0.001)
                    .count()
            } else {
                anchors
                    .iter()
                    .filter(|anchor| **anchor >= x - 0.001)
                    .count()
            };
            if ltr {
                x + per_gap * rank as f32
            } else {
                x - per_gap * rank as f32
            }
        };
        for caret in carets.iter_mut() {
            caret.x = adjust(caret.x);
        }
        for glyph in glyphs.iter_mut() {
            glyph.x = adjust(glyph.x);
        }
        if !ltr {
            // RTL 行以右边缘为锚；扩展后的可见内容必须收回容器内，避免把
            // 行首推到负 X。只按可见停靠点计算右边界，尾随空格不参与。
            let visible_max = carets
                .iter()
                .filter(|caret| caret.offset <= visible_end && caret.x.is_finite())
                .map(|caret| caret.x)
                .fold(f32::NEG_INFINITY, f32::max);
            if visible_max.is_finite() {
                let delta = target_right - visible_max;
                for caret in carets.iter_mut() {
                    caret.x += delta;
                }
                for glyph in glyphs.iter_mut() {
                    glyph.x += delta;
                }
            }
        }
        // 正常路径下 RTL 在右对齐修正后不会越界；这里只兜底非有限容器与
        // 异常后端返回的超宽行，不能让负 X 穿透到绘制/命中。
        for caret in carets.iter_mut() {
            caret.x = caret.x.max(0.0);
        }
        for glyph in glyphs.iter_mut() {
            glyph.x = glyph.x.max(0.0);
        }
    }

    fn visual_justify_anchors(
        text: &str,
        visible_end: usize,
        runs: &[TextRun],
        visual_stops: &[VisualCaretStop],
        ltr: bool,
    ) -> Vec<f32> {
        if runs.is_empty() || visual_stops.is_empty() {
            return Vec::new();
        }
        let mut anchors = Vec::new();
        for (run_index, run) in runs.iter().enumerate() {
            let run_end = run.range.end.min(visible_end);
            if run.range.start >= run_end {
                continue;
            }
            let Some(slice) = text.get(run.range.start..run_end) else {
                continue;
            };
            let boundaries = cluster::cluster_boundaries(slice);
            for pair in boundaries.windows(2) {
                let (start, end) = (pair[0], pair[1]);
                if !slice[start..end].chars().all(char::is_whitespace) {
                    continue;
                }
                let global_start = run.range.start + start;
                let global_end = run.range.start + end;
                let x_for = |offset: usize| {
                    visual_stops.iter().find_map(|stop| {
                        (stop.run_index == run_index
                            && stop.caret.offset == offset
                            && stop.caret.x.is_finite())
                        .then_some(stop.caret.x)
                    })
                };
                let (Some(x_start), Some(x_end)) = (x_for(global_start), x_for(global_end)) else {
                    continue;
                };
                // 段落方向决定扩展侧：LTR 段落保持左边缘，向右扩；RTL 段落
                // 保持右边缘，向左扩。用视觉区间的实际两端，而不是逻辑
                // 偏移去重后的 caret X。
                anchors.push(if ltr {
                    x_start.max(x_end)
                } else {
                    x_start.min(x_end)
                });
            }
        }
        anchors.sort_by(|left, right| left.total_cmp(right));
        anchors.dedup_by(|left, right| (*left - *right).abs() <= 0.001);
        anchors
    }

    fn fallback_carets(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
        runs: &[TextRun],
    ) -> Vec<TextCaret> {
        // 每个字素簇只量一次。run 顺序已经是视觉顺序；RTL run 的光标 X 从
        // run 右端向左递减，不能再用逻辑顺序的线性推进。
        let synthesized;
        let runs = if runs.is_empty() {
            synthesized = [TextRun {
                range: 0..text.len(),
                direction,
            }];
            &synthesized[..]
        } else {
            runs
        };

        let mut carets = Vec::new();
        let mut pen = 0.0f32;
        for run in runs {
            let Some(slice) = text.get(run.range.clone()) else {
                continue;
            };
            if slice.is_empty() {
                continue;
            }
            let boundaries = cluster::cluster_boundaries(slice);
            let mut widths = Vec::with_capacity(boundaries.len().saturating_sub(1));
            let mut run_width = 0.0f32;
            for pair in boundaries.windows(2) {
                let width = cluster_advance(self.metrics, &slice[pair[0]..pair[1]], style);
                widths.push(width);
                run_width += width;
            }

            let run_direction = match run.direction {
                TextDirection::Auto => direction,
                explicit => explicit,
            };
            let mut logical_x = 0.0f32;
            for (index, offset) in boundaries.iter().enumerate() {
                let x = match run_direction {
                    TextDirection::Rtl => pen + run_width - logical_x,
                    TextDirection::Auto | TextDirection::Ltr => pen + logical_x,
                };
                carets.push(TextCaret {
                    offset: run.range.start + *offset,
                    x: finite_non_negative(x),
                });
                if let Some(width) = widths.get(index) {
                    logical_x += *width;
                }
            }
            pen += run_width;
        }
        carets.sort_by_key(|caret| caret.offset);
        carets.dedup_by_key(|caret| caret.offset);
        carets
    }

    fn probe_visible(
        &self,
        text: &str,
        range: Range<usize>,
        style: &TextStyle,
        direction: TextDirection,
        runs: &[TextRun],
    ) -> Result<(f32, Option<ShapedLineLayout>, Vec<VisualCaretStop>), ShapingFailure> {
        let end = trim_trailing_spaces(text, range.start, range.end);
        if end <= range.start {
            return Ok((0.0, None, Vec::new()));
        }
        let hyphen_extra =
            soft_hyphen_extra_width(self.metrics, text, range.start, range.end, style);
        let slice = &text[range.start..end];
        let visible_runs = if end == range.end {
            runs.to_vec()
        } else {
            clip_line_runs(runs, end - range.start)
        };
        if let Some((layout, stops)) =
            shape_line_runs_outcome(self.metrics, slice, style, &visible_runs)?
        {
            let width = finite_non_negative(layout.width) + hyphen_extra;
            let visual_stops = if self.align == TextAlign::Justify && end == range.end {
                stops
            } else {
                Vec::new()
            };
            return Ok((width, (end == range.end).then_some(layout), visual_stops));
        }
        if let Some(layout) = self
            .metrics
            .shaped_line_full_directional(slice, style, direction)
        {
            return Ok((
                finite_non_negative(layout.width) + hyphen_extra,
                (end == range.end).then_some(layout),
                Vec::new(),
            ));
        }
        if self.metrics.shaping_fail_closed() {
            return Err(ShapingFailure);
        }
        if let Some(layout) = self.metrics.shaped_line(slice, style) {
            return Ok((
                finite_non_negative(layout.width) + hyphen_extra,
                None,
                Vec::new(),
            ));
        }
        Ok((
            measure_visible_text(self.metrics, slice, style) + hyphen_extra,
            None,
            Vec::new(),
        ))
    }
}

impl<M: TextMetrics + ?Sized> TextLayoutEngine for ProportionalEngine<'_, M> {
    fn layout(&self, text: &str, style: &TextStyle, max_width: f32) -> LaidOutText {
        (*self.layout_shared(text, style, max_width)).clone()
    }

    fn measure(&self, text: &str, style: &TextStyle, max_width: f32) -> TextMeasurement {
        self.layout_shared(text, style, max_width).measurement()
    }

    fn caret_position(&self, layout: &LaidOutText, cluster_index: usize) -> CaretRect {
        if layout.lines.is_empty() {
            return CaretRect::default();
        }
        let offset = cluster_index.min(layout.text_len);
        let mut line_index = layout
            .lines
            .iter()
            .position(|line| offset <= line.end)
            .unwrap_or(layout.lines.len() - 1);
        if line_index + 1 < layout.lines.len()
            && offset == layout.lines[line_index].end
            && layout.lines[line_index].start < layout.lines[line_index].end
            && layout.lines[line_index + 1].start == offset
        {
            line_index += 1;
        }
        let line = &layout.lines[line_index];
        let (local, x) = nearest_cluster_offset(line, offset.saturating_sub(line.start));
        CaretRect {
            line: line_index,
            offset: line.start + local,
            rect: Rect::new(x, line.top, 0.0, line.height),
            baseline: line.baseline,
        }
    }

    fn cluster_at(&self, layout: &LaidOutText, point: Pos) -> usize {
        let Some(line_index) = line_index_at_y(&layout.lines, point.y) else {
            return 0;
        };
        let line = &layout.lines[line_index];
        let x = finite_non_negative(point.x);
        (line.start + nearest_caret_by_x(line, x)).min(layout.text_len)
    }

    fn selection_rects(&self, layout: &LaidOutText, cluster_range: Range<usize>) -> Vec<Rect> {
        let start = cluster_range.start.min(layout.text_len);
        let end = cluster_range.end.min(layout.text_len);
        if start >= end {
            return Vec::new();
        }

        let mut rects = Vec::new();
        for line in &layout.lines {
            if end <= line.start {
                continue;
            }
            let selected_start = start.max(line.start);
            let selected_end = end.min(line.end);
            if selected_start >= selected_end {
                // 只选中换行符、或选区跨过空视觉行时，仍返回零宽行高矩形。
                if start <= line.end && end > line.start {
                    let (_, x) =
                        nearest_cluster_offset(line, selected_start.saturating_sub(line.start));
                    rects.push(Rect::new(x, line.top, 0.0, line.height));
                }
                continue;
            }
            let (local_start, _) =
                nearest_cluster_offset(line, selected_start.saturating_sub(line.start));
            let (local_end, _) =
                nearest_cluster_offset(line, selected_end.saturating_sub(line.start));
            if local_start >= local_end {
                continue;
            }

            let mut spans = Vec::new();
            for pair in line.carets.windows(2) {
                let left = pair[0];
                let right = pair[1];
                if right.offset <= local_start || left.offset >= local_end {
                    continue;
                }
                let x0 = left.x.min(right.x);
                let x1 = left.x.max(right.x);
                if x1 - x0 > 0.01 {
                    spans.push((x0, x1));
                }
            }
            spans.sort_by(|left, right| left.0.total_cmp(&right.0));
            let mut merged: Vec<(f32, f32)> = Vec::with_capacity(spans.len());
            for (x0, x1) in spans {
                match merged.last_mut() {
                    Some(last) if x0 <= last.1 + 0.01 => last.1 = last.1.max(x1),
                    _ => merged.push((x0, x1)),
                }
            }
            if merged.is_empty() {
                let (_, x) =
                    nearest_cluster_offset(line, selected_start.saturating_sub(line.start));
                merged.push((x, x));
            }
            rects.extend(
                merged
                    .into_iter()
                    .map(|(x0, x1)| Rect::new(x0, line.top, x1 - x0, line.height)),
            );
        }
        rects
    }

    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        finite_non_negative(self.metrics.baseline_offset(style))
    }
}

/// 计算文本的 `min-content` 宽度。
///
/// 每条 UAX #14 断行机会之间是**不可再拆**的最小片段；取这些片段 shaped 后的
/// 最大推进宽度，就是控件在"不劈开单词/字素簇"前提下的理论最窄宽度。中文等
/// 可在字间断行的脚本会得到单个字素簇的宽度，拉丁文则得到最长单词宽度。
///
/// 行尾空格不产生墨迹，按规定裁掉；显式换行只分隔段落，不参与宽度。
pub fn min_content_width<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
) -> f32 {
    min_content_width_directional(metrics, text, style, TextDirection::Auto)
}

/// 带 [`TypographyStyle`] 的 `min-content` 宽度。
///
/// 与 [`TextLayoutCache::layout_shared_typography_with_options`] 使用同一份
/// [`TypographyMetrics`] 绑定，因此 styled 后端的折行最小宽度与最终行盒同源；
/// 未实现 styled hooks 的后端按 `legacy_text_style()` 兼容路径计算。
#[doc(hidden)]
pub fn min_content_width_typography(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TypographyStyle,
) -> f32 {
    let styled = TypographyMetrics::new(metrics, style);
    min_content_width_directional(
        &styled,
        text,
        &style.legacy_text_style(),
        TextDirection::Auto,
    )
}

/// 计算文本在指定基础方向下的 `min-content` 宽度。
///
/// `TextDirection::Auto` 逐段落执行 Unicode Bidi P2/P3；显式 `Ltr`/`Rtl`
/// 用于调用方已知上下文、但段内主要字符是中性标点的场景。
pub fn min_content_width_directional<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
    base_direction: TextDirection,
) -> f32 {
    let mut width = 0.0f32;
    for range in crate::wrap::paragraph_ranges(text) {
        let paragraph = &text[range];
        if paragraph.is_empty() {
            continue;
        }
        let bidi = BidiParagraph::new(paragraph, base_direction);
        let direction = bidi.direction();
        let boundaries = cluster::cluster_boundaries(paragraph);
        let mut opportunities: Vec<usize> = linebreaks(paragraph)
            .map(|(offset, _)| boundary_at_or_before(&boundaries, offset.min(paragraph.len())))
            .filter(|offset| *offset > 0)
            .collect();
        opportunities.push(paragraph.len());
        opportunities.sort_unstable();
        opportunities.dedup();

        let mut start = 0usize;
        for end in opportunities {
            if end <= start {
                continue;
            }
            let visible_end = trim_trailing_spaces(paragraph, start, end);
            if visible_end > start {
                let slice = &paragraph[start..visible_end];
                let runs = bidi.runs_for_line(start..visible_end);
                let shaped = match shape_line_runs_outcome(metrics, slice, style, &runs) {
                    Ok(shaped) => shaped,
                    Err(ShapingFailure) => return 0.0,
                };
                let mut piece = if let Some((layout, _)) = shaped {
                    finite_non_negative(layout.width)
                } else if let Some(layout) =
                    metrics.shaped_line_full_directional(slice, style, direction)
                {
                    finite_non_negative(layout.width)
                } else if metrics.shaping_fail_closed() {
                    return 0.0;
                } else {
                    measure_visible_text(metrics, slice, style)
                };
                piece += soft_hyphen_extra_width(metrics, paragraph, start, end, style);
                width = width.max(piece);
            }
            start = end;
        }
    }
    width
}

/// 返回文本中可用的 UAX #14 断行机会（UTF-8 字节偏移）。
///
/// 每个偏移都吸附到 UAX #29 字素簇边界；结果按升序去重，包含文本末尾，
/// 不包含 `0`。调用方可在这些机会点之间贪心填充，既不会劈开 emoji/组合字符，
/// 也不会把拉丁单词从中间切开。
pub fn line_break_opportunities(text: &str) -> Vec<usize> {
    let boundaries = cluster::cluster_boundaries(text);
    let mut out: Vec<usize> = linebreaks(text)
        .map(|(offset, _)| boundary_at_or_before(&boundaries, offset.min(text.len())))
        .filter(|offset| *offset > 0)
        .collect();
    out.push(text.len());
    out.sort_unstable();
    out.dedup();
    out
}

fn auto_paragraph_direction(paragraph: &str) -> TextDirection {
    let info = BidiInfo::new(paragraph, None);
    match info.paragraphs.first() {
        Some(para) if para.level.is_rtl() => TextDirection::Rtl,
        _ => TextDirection::Ltr,
    }
}

/// 按 Unicode Bidi P2/P3 判定单段文本的基础方向。
///
/// 供需要把同一方向传给塑造与绘制的控件使用：`Auto` 只表示“由文本决定”，
/// 而 shaped 行与 `draw_text_directional` 需要一个确定的 LTR/RTL 上下文。
pub fn bidi_paragraph_direction(text: &str) -> TextDirection {
    auto_paragraph_direction(text)
}

fn normalize_width(width: f32) -> f32 {
    if width.is_finite() && width > 0.0 {
        width
    } else {
        0.0
    }
}

fn trim_trailing_spaces(text: &str, start: usize, end: usize) -> usize {
    let mut end = end.min(text.len()).max(start);
    while end > start {
        let Some((offset, ch)) = text[start..end].char_indices().next_back() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        end = start + offset;
    }
    end
}

fn boundary_index(boundaries: &[usize], offset: usize) -> usize {
    boundaries
        .partition_point(|boundary| *boundary <= offset)
        .saturating_sub(1)
        .min(boundaries.len().saturating_sub(1))
}

/// 若 `cut` 之前只有空白，把切点扩到首个非空白字素簇之后。
///
/// 扩展不越过 `limit`（通常是下一个 UAX #14 强制断点），也不改变行范围的
/// 连续性；纯空白段落没有非空白簇时原样返回。
fn extend_whitespace_only_cut(
    text: &str,
    boundaries: &[usize],
    start: usize,
    cut: usize,
    limit: usize,
) -> usize {
    if cut <= start || cut >= limit || trim_trailing_spaces(text, start, cut) > start {
        return cut;
    }
    let cluster_count = boundaries.len().saturating_sub(1);
    let mut cluster = boundary_index(boundaries, cut);
    while cluster < cluster_count {
        let cluster_start = boundaries[cluster];
        let cluster_end = boundaries[cluster + 1].min(limit);
        if cluster_start >= limit {
            break;
        }
        let slice = &text[cluster_start..cluster_end];
        if !slice.chars().all(char::is_whitespace) {
            return cluster_end;
        }
        cluster += 1;
    }
    cut
}

fn boundary_at_or_before(boundaries: &[usize], offset: usize) -> usize {
    let index = boundaries.partition_point(|boundary| *boundary <= offset);
    boundaries
        .get(index.saturating_sub(1))
        .copied()
        .unwrap_or(0)
}

fn next_boundary(boundaries: &[usize], after: usize, end: usize) -> usize {
    let index = boundaries.partition_point(|boundary| *boundary <= after);
    boundaries
        .get(index)
        .copied()
        .filter(|boundary| *boundary <= end)
        .unwrap_or(end)
}

fn normalize_carets<M: TextMetrics + ?Sized>(
    mut carets: Vec<TextCaret>,
    text: &str,
    style: &TextStyle,
    metrics: &M,
) -> Vec<TextCaret> {
    for caret in &mut carets {
        caret.offset = caret.offset.min(text.len());
        caret.x = finite_non_negative(caret.x);
    }
    carets.sort_by_key(|caret| caret.offset);
    carets.dedup_by_key(|caret| caret.offset);
    if carets.first().is_none_or(|caret| caret.offset != 0) {
        carets.insert(
            0,
            TextCaret {
                offset: 0,
                x: finite_non_negative(metrics.caret_x(text, 0, style)),
            },
        );
    }
    if carets.last().is_none_or(|caret| caret.offset != text.len()) {
        let x = finite_non_negative(metrics.caret_x(text, text.len(), style));
        carets.push(TextCaret {
            offset: text.len(),
            x,
        });
    }
    carets
}

fn nearest_cluster_offset(line: &LineBox, local: usize) -> (usize, f32) {
    let local = local.min(line.end.saturating_sub(line.start));
    line.carets
        .iter()
        .map(|caret| (caret.offset, caret.x))
        .min_by_key(|(offset, _)| offset.abs_diff(local))
        .unwrap_or((0, 0.0))
}

fn nearest_caret_by_x(line: &LineBox, x: f32) -> usize {
    line.carets
        .iter()
        .min_by(|left, right| {
            let left_dist = (left.x - x).abs();
            let right_dist = (right.x - x).abs();
            left_dist
                .total_cmp(&right_dist)
                .then_with(|| left.offset.cmp(&right.offset))
        })
        .map_or(0, |caret| caret.offset)
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// 单个字素簇的可见推进宽度。
///
/// U+00AD SOFT HYPHEN 是零宽格式字符：字体通常给它一个连字符推进，
/// 但它只在“恰好断行”时由排版层补画 `-`。若按整簇直接 `measure_text`，
/// 未断行位置会出现幽灵宽度，光标与命中随之偏移。因此这里先把 U+00AD
/// 从簇里剔除再测量；整簇只有 U+00AD 时返回 0。
fn cluster_advance<M: TextMetrics + ?Sized>(metrics: &M, cluster: &str, style: &TextStyle) -> f32 {
    if !cluster.contains('\u{00AD}') {
        return finite_non_negative(metrics.measure_text(cluster, style).w);
    }
    let mut visible = String::with_capacity(cluster.len());
    for ch in cluster.chars() {
        if ch != '\u{00AD}' {
            visible.push(ch);
        }
    }
    if visible.is_empty() {
        0.0
    } else {
        finite_non_negative(metrics.measure_text(&visible, style).w)
    }
}

/// 一段（可能含 U+00AD 的）可见文本宽度。
///
/// 与 [`cluster_advance`] 同一口径：U+00AD 不计入推进。用于 shaped
/// 不可用时的兜底测量，保证“量出来的宽度”与“画出来的宽度”一致。
fn measure_visible_text<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    style: &TextStyle,
) -> f32 {
    if !text.contains('\u{00AD}') {
        return finite_non_negative(metrics.measure_text(text, style).w);
    }
    let visible: String = text.chars().filter(|ch| *ch != '\u{00AD}').collect();
    finite_non_negative(metrics.measure_text(&visible, style).w)
}

/// 当前行是否在段内真实断于 U+00AD，并需要显示可见 `-`。
///
/// - 行尾必须是 `U+00AD`，而不是包含它的更长候选（行尾空白也不触发）；
/// - 后续字符必须存在且不是 Unicode 段落分隔符；
/// - 行内必须有除 `U+00AD`/空白外的可见内容，避免只含软连字符的应急行被
///   替换成可见连字符。
///
/// 与 `y901_ui::wrap::visible_text` 和 `TextArea` 的软连字符语义一致；这里
/// 需要 `start`，因为比例排版可能从 `U+00AD` 之后或之前切出独立行。
fn soft_hyphen_break_at(text: &str, start: usize, end: usize) -> bool {
    if end <= start || end > text.len() {
        return false;
    }
    let Some(line) = text.get(start..end) else {
        return false;
    };
    if !line.ends_with('\u{00AD}') {
        return false;
    }
    let Some(rest) = text.get(end..) else {
        return false;
    };
    let Some(next) = rest.chars().next() else {
        return false;
    };
    if crate::wrap::is_paragraph_separator(next) {
        return false;
    }
    let before = &line[..line.len() - '\u{00AD}'.len_utf8()];
    before
        .chars()
        .any(|ch| ch != '\u{00AD}' && !ch.is_whitespace())
}

/// 候选行是否包含除 `U+00AD` 与空白外的可见内容。
///
/// 软连字符断点可能让窗口从 `U+00AD` 开始；若再把同一字符后作为可选断点，
/// 会生成宽度为零的空视觉行。可选 UAX #14 候选必须排除这种切片。
fn line_has_visible_content(text: &str, start: usize, end: usize) -> bool {
    text.get(start..end).is_some_and(|slice| {
        slice
            .chars()
            .any(|ch| ch != '\u{00AD}' && !ch.is_whitespace())
    })
}

/// 段内软断行需要额外计入的可见连字符宽度。
fn soft_hyphen_extra_width<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    start: usize,
    end: usize,
    style: &TextStyle,
) -> f32 {
    if soft_hyphen_break_at(text, start, end) {
        finite_non_negative(metrics.measure_text("-", style).w)
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StyleKey {
    size_bits: Option<u32>,
    bold: bool,
    italic: bool,
}

impl StyleKey {
    fn from_style(style: &TextStyle) -> Self {
        Self {
            size_bits: style.size.map(f32::to_bits),
            bold: style.bold,
            italic: style.italic,
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct LayoutKey {
    text: Box<str>,
    style: StyleKey,
    max_width_bits: u32,
    line_height_bits: u64,
    geometry: u8,
    direction: u8,
    wrap_probe_strategy: u8,
    wrap_mode: u8,
    align: u8,
    first_line_indent_bits: u32,
    paragraph_spacing_bits: u32,
    scale_bits: u32,
    font_generation: FontGeneration,
}

impl LayoutKey {
    fn from_query(query: LayoutQuery<'_>) -> Self {
        Self {
            text: query.text.into(),
            style: query.style,
            max_width_bits: query.max_width_bits,
            line_height_bits: query.line_height_bits,
            geometry: query.geometry,
            direction: query.direction,
            wrap_probe_strategy: query.wrap_probe_strategy,
            wrap_mode: query.wrap_mode,
            align: query.align,
            first_line_indent_bits: query.first_line_indent_bits,
            paragraph_spacing_bits: query.paragraph_spacing_bits,
            scale_bits: query.scale_bits,
            font_generation: query.font_generation,
        }
    }

    fn matches(&self, query: &LayoutQuery<'_>) -> bool {
        self.text.as_ref() == query.text
            && self.style == query.style
            && self.max_width_bits == query.max_width_bits
            && self.line_height_bits == query.line_height_bits
            && self.geometry == query.geometry
            && self.direction == query.direction
            && self.wrap_probe_strategy == query.wrap_probe_strategy
            && self.wrap_mode == query.wrap_mode
            && self.align == query.align
            && self.first_line_indent_bits == query.first_line_indent_bits
            && self.paragraph_spacing_bits == query.paragraph_spacing_bits
            && self.scale_bits == query.scale_bits
            && self.font_generation == query.font_generation
    }
}

#[derive(Clone, Copy, Debug, Hash)]
struct LayoutQuery<'a> {
    text: &'a str,
    style: StyleKey,
    max_width_bits: u32,
    line_height_bits: u64,
    geometry: u8,
    direction: u8,
    wrap_probe_strategy: u8,
    wrap_mode: u8,
    align: u8,
    first_line_indent_bits: u32,
    paragraph_spacing_bits: u32,
    scale_bits: u32,
    font_generation: FontGeneration,
}

impl<'a> LayoutQuery<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        text: &'a str,
        style: &TextStyle,
        max_width: f32,
        line_height: LineHeight,
        geometry: LineBoxGeometry,
        direction: TextDirection,
        wrap_probe_strategy: WrapProbeStrategy,
        wrap_mode: WrapMode,
        align: TextAlign,
        first_line_indent: f32,
        paragraph_spacing: f32,
        scale: f32,
        font_generation: FontGeneration,
    ) -> Self {
        Self {
            text,
            style: StyleKey::from_style(style),
            max_width_bits: max_width.to_bits(),
            line_height_bits: line_height_bits(line_height),
            geometry: match geometry {
                LineBoxGeometry::Legacy => 0,
                LineBoxGeometry::Typography => 1,
            },
            direction: match direction {
                TextDirection::Auto => 0,
                TextDirection::Ltr => 1,
                TextDirection::Rtl => 2,
            },
            wrap_probe_strategy: wrap_probe_strategy.key(),
            wrap_mode: match wrap_mode {
                WrapMode::Word => 0,
                WrapMode::Character => 1,
                WrapMode::NoWrap => 2,
            },
            align: match align {
                TextAlign::Left => 0,
                TextAlign::Center => 1,
                TextAlign::Right => 2,
                TextAlign::Justify => 3,
            },
            first_line_indent_bits: first_line_indent.to_bits(),
            paragraph_spacing_bits: paragraph_spacing.to_bits(),
            scale_bits: scale.to_bits(),
            font_generation,
        }
    }
}

fn layout_hash(query: &LayoutQuery<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    query.hash(&mut hasher);
    hasher.finish()
}

fn line_height_bits(line_height: LineHeight) -> u64 {
    match line_height {
        LineHeight::Normal => 0,
        LineHeight::Fixed(px) => (1u64 << 32) | u64::from(px.to_bits()),
        LineHeight::Multiple(multiple) => (2u64 << 32) | u64::from(multiple.to_bits()),
    }
}

struct CacheEntry {
    key: LayoutKey,
    layout: Arc<LaidOutText>,
    last_used: u64,
    bytes: usize,
}

struct LayoutCache {
    capacity: usize,
    max_bytes: usize,
    max_entry_bytes: usize,
    clock: u64,
    len: usize,
    bytes: usize,
    entries: HashMap<u64, Vec<CacheEntry>>,
}

impl LayoutCache {
    fn new(capacity: usize) -> Self {
        Self::with_budgets(capacity, DEFAULT_CACHE_MAX_BYTES, MAX_CACHED_LAYOUT_BYTES)
    }

    fn with_budgets(capacity: usize, max_bytes: usize, max_entry_bytes: usize) -> Self {
        Self {
            capacity,
            max_bytes,
            max_entry_bytes,
            clock: 0,
            len: 0,
            bytes: 0,
            entries: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.len = 0;
        self.bytes = 0;
    }

    fn get(&mut self, hash: u64, query: &LayoutQuery<'_>) -> Option<Arc<LaidOutText>> {
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        let entry = self
            .entries
            .get_mut(&hash)?
            .iter_mut()
            .find(|entry| entry.key.matches(query))?;
        entry.last_used = clock;
        Some(Arc::clone(&entry.layout))
    }

    fn insert(&mut self, hash: u64, key: LayoutKey, layout: Arc<LaidOutText>) {
        if self.capacity == 0 || self.max_bytes == 0 || self.max_entry_bytes == 0 {
            return;
        }
        let retained_bytes = std::mem::size_of::<CacheEntry>()
            .saturating_add(key.text.len())
            .saturating_add(laid_out_text_retained_bytes(&layout));
        if retained_bytes > self.max_entry_bytes || retained_bytes > self.max_bytes {
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        let existing = self
            .entries
            .get(&hash)
            .and_then(|bucket| bucket.iter().position(|entry| entry.key == key));
        if let Some(index) = existing {
            let bucket = self
                .entries
                .get_mut(&hash)
                .expect("bucket is present while replacing");
            let entry = &mut bucket[index];
            let previous_bytes = entry.bytes;
            entry.layout = layout;
            entry.last_used = clock;
            entry.bytes = retained_bytes;
            self.bytes = self
                .bytes
                .saturating_sub(previous_bytes)
                .saturating_add(retained_bytes);
            while self.bytes > self.max_bytes {
                if !self.evict_oldest() {
                    break;
                }
            }
            return;
        }
        while self.len >= self.capacity
            || self.bytes.saturating_add(retained_bytes) > self.max_bytes
        {
            if !self.evict_oldest() {
                break;
            }
        }
        if self.len >= self.capacity || self.bytes.saturating_add(retained_bytes) > self.max_bytes {
            return;
        }
        self.entries.entry(hash).or_default().push(CacheEntry {
            key,
            layout,
            last_used: clock,
            bytes: retained_bytes,
        });
        self.len += 1;
        self.bytes = self.bytes.saturating_add(retained_bytes);
    }

    fn evict_oldest(&mut self) -> bool {
        let oldest = self
            .entries
            .iter()
            .flat_map(|(bucket_hash, bucket)| {
                bucket
                    .iter()
                    .enumerate()
                    .map(move |(index, entry)| (*bucket_hash, index, entry.last_used))
            })
            .min_by_key(|(_, _, last_used)| *last_used);
        let Some((bucket_hash, index, _)) = oldest else {
            return false;
        };
        let (removed, bucket_empty) = {
            let bucket = self
                .entries
                .get_mut(&bucket_hash)
                .expect("bucket is present while evicting");
            let removed = bucket.swap_remove(index);
            (removed, bucket.is_empty())
        };
        self.len -= 1;
        self.bytes = self.bytes.saturating_sub(removed.bytes);
        if bucket_empty {
            self.entries.remove(&bucket_hash);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::color::Color;
    use crate::widget::{ShapedLineLayout, ShapedLineMetrics};

    struct FakeMetrics {
        calls: Cell<usize>,
        font_revision: Cell<u64>,
    }

    impl Default for FakeMetrics {
        fn default() -> Self {
            Self {
                calls: Cell::new(0),
                font_revision: Cell::new(0),
            }
        }
    }

    fn char_width(ch: char) -> f32 {
        match ch {
            'i' | 'l' => 3.0,
            'm' => 12.0,
            'W' => 14.0,
            ' ' => 4.0,
            '\t' => 8.0,
            ch if ch.is_ascii() => 8.0,
            _ if (ch as u32) < 0x1F000 => 16.0,
            _ => 20.0,
        }
    }

    impl TextMetrics for FakeMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            self.calls.set(self.calls.get() + 1);
            Size::new(text.chars().map(char_width).sum(), 20.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn baseline_offset(&self, _style: &TextStyle) -> f32 {
            15.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn font_revision(&self) -> u64 {
            self.font_revision.get()
        }
    }

    struct PrefixMetrics {
        widths: &'static [(&'static str, f32)],
    }

    impl PrefixMetrics {
        fn new(widths: &'static [(&'static str, f32)]) -> Self {
            Self { widths }
        }

        fn width(&self, text: &str) -> f32 {
            self.widths
                .iter()
                .find_map(|(prefix, width)| (*prefix == text).then_some(*width))
                .unwrap_or_else(|| text.chars().map(char_width).sum())
        }
    }

    impl TextMetrics for PrefixMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(self.width(text), 20.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn baseline_offset(&self, _style: &TextStyle) -> f32 {
            15.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn font_revision(&self) -> u64 {
            0
        }
    }

    fn style() -> TextStyle {
        TextStyle::fg(Color::WHITE).size(16.0)
    }

    #[test]
    fn proportional_width_changes_where_words_fit() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let narrow = engine.layout("iiii mmmm", &style(), 50.0);
        assert_eq!(narrow.lines.len(), 2);
        assert_eq!(
            &"iiii mmmm"[narrow.lines[0].start..narrow.lines[0].end],
            "iiii "
        );
        assert_eq!(
            &"iiii mmmm"[narrow.lines[1].start..narrow.lines[1].end],
            "mmmm"
        );
        assert_eq!(narrow.lines[0].width, 12.0);
        assert_eq!(narrow.lines[1].width, 48.0);

        let wide = engine.layout("iiii mmmm", &style(), 80.0);
        assert_eq!(wide.lines.len(), 1);
        assert_eq!(wide.lines[0].width, 64.0);
    }

    #[test]
    fn soft_hyphen_break_reserves_hyphen_width_and_rejects_overflowing_break() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "hy\u{00AD}phen";

        // FakeMetrics：ASCII 8px，`hy-` = 24px，`phen` = 32px。
        let fitted = engine.layout(text, &style(), 24.0);
        let ranges: Vec<_> = fitted
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        let widths: Vec<_> = fitted.lines.iter().map(|line| line.width).collect();
        assert_eq!(ranges, vec![(0, 4), (4, 7), (7, 8)]);
        assert_eq!(widths, vec![24.0, 24.0, 8.0]);
        assert_eq!(fitted.size.w, 24.0);

        // 宽度 20 时 `hy-` 放不下，不能在 soft hyphen 处断成超宽行；
        // 只能先按字素落到 `hy`，后续再继续拆词。
        let tight = engine.layout(text, &style(), 20.0);
        let tight_ranges: Vec<_> = tight
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        let tight_widths: Vec<_> = tight.lines.iter().map(|line| line.width).collect();
        assert_eq!(tight_ranges, vec![(0, 2), (2, 6), (6, 8)]);
        assert_eq!(tight_widths, vec![16.0, 16.0, 16.0]);
        assert!(tight.lines.iter().all(|line| line.width <= 20.0));
    }

    #[test]
    fn soft_hyphen_is_zero_width_when_not_broken_or_before_a_paragraph_separator() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);

        let whole = engine.layout("hy\u{00AD}phen", &style(), 200.0);
        assert_eq!(whole.lines.len(), 1);
        assert_eq!(whole.lines[0].width, 48.0, "未断行时 U+00AD 不得占宽");

        let paragraph = engine.layout("hy\u{00AD}\nnext", &style(), 200.0);
        assert_eq!(paragraph.lines.len(), 2);
        assert_eq!(paragraph.lines[0].start, 0);
        assert_eq!(paragraph.lines[0].end, 4);
        assert_eq!(
            paragraph.lines[0].width, 16.0,
            "段落分隔符前的 soft hyphen 不得计入可见连字符宽度"
        );
        assert_eq!(paragraph.lines[1].width, 32.0);
    }

    #[test]
    fn min_content_width_counts_a_soft_hyphen_only_for_a_real_paragraph_internal_break() {
        let metrics = FakeMetrics::default();
        let text = "abc\u{00AD}d";
        assert_eq!(
            min_content_width(&metrics, text, &style()),
            32.0,
            "`abc-` = 32px 是该文本最大不可断片段"
        );
        assert_eq!(
            min_content_width(&metrics, "abc\u{00AD}\nd", &style()),
            24.0,
            "段落末尾 soft hyphen 不得扩大 min-content"
        );
    }

    #[test]
    fn linear_probe_preserves_first_overflow_and_cache_keys_the_strategy() {
        const WIDTHS: &[(&str, f32)] = &[
            ("a", 10.0),
            ("a b", 30.0),
            ("a b c", 100.0),
            ("a b c d", 70.0),
            ("a b c d e", 200.0),
        ];
        let metrics = PrefixMetrics::new(WIDTHS);
        let engine = ProportionalEngine::new(&metrics);
        assert_eq!(engine.wrap_probe_strategy(), WrapProbeStrategy::Linear);

        let linear = engine.layout_shared("a b c d e", &style(), 75.0);
        assert_eq!(
            (linear.lines[0].start, linear.lines[0].end),
            (0, 4),
            "默认线性策略必须在首次溢出（a b c）前停下，保留旧语义"
        );

        let engine = engine.with_wrap_probe_strategy(WrapProbeStrategy::Exponential);
        let exponential = engine.layout_shared("a b c d e", &style(), 75.0);
        assert_eq!(
            (exponential.lines[0].start, exponential.lines[0].end),
            (0, 8),
            "显式指数策略按单调假设选择最后一个可放下前缀"
        );
        assert_eq!(
            engine.cached_layout_count(),
            2,
            "策略必须进入缓存键，否则指数结果会错误命中线性缓存"
        );
    }

    #[test]
    fn uax14_breaks_cjk_between_ideographs() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "中文字符测试";
        let layout = engine.layout(text, &style(), 32.0);
        assert_eq!(layout.lines.len(), 3);
        let lines: Vec<&str> = layout
            .lines
            .iter()
            .map(|line| &text[line.start..line.end])
            .collect();
        assert_eq!(lines, vec!["中文", "字符", "测试"]);
        assert!(layout.lines.iter().all(|line| line.width <= 32.0));
    }

    #[test]
    fn two_hundred_cjk_chars_at_300px_wrap_to_twelve_lines() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "中".repeat(200);
        let layout = engine.layout(&text, &style(), 300.0);

        // FakeMetrics 给每个 CJK 字符 16px：18 × 16 = 288 放得下，19 × 16 = 304
        // 放不下，因此 200 字符应为 11 行 × 18 字 + 1 行 × 2 字。
        assert_eq!(layout.lines.len(), 12);
        for line in &layout.lines[..11] {
            assert_eq!(line.end - line.start, 18 * "中".len());
            assert!(line.width <= 300.0);
            assert_eq!(line.width, 288.0);
        }
        let last = layout.lines.last().expect("12 lines");
        assert_eq!(last.end - last.start, 2 * "中".len());
        assert_eq!(last.width, 2.0 * 16.0);
        assert_eq!(layout.size.h, 12.0 * 20.0);
    }

    #[test]
    fn wrapping_probes_scale_logarithmically_with_break_opportunities() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics)
            .with_wrap_probe_strategy(WrapProbeStrategy::Exponential);
        let text = "中".repeat(200);
        let _ = engine.layout(&text, &style(), 300.0);
        let calls = metrics.calls.get();
        // 200 个字素簇的光标回退本身会量 200 次；指数策略的候选探测必须
        // 显著低于“每个候选断点都量一次”的线性预算。每次探测仍会 shape
        // 一个前缀，所以这里证明的是候选次数，不是总 shaping 成本。
        assert!(
            calls < text.chars().count() + 160,
            "折行探测应低于线性预算，实际 measure_text 调用={calls}"
        );
    }

    #[test]
    fn narrow_width_wraps_long_words_and_keeps_explicit_breaks() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("abc\ndef", &style(), 16.0);
        let ranges: Vec<_> = layout
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        assert_eq!(ranges, vec![(0, 2), (2, 3), (4, 6), (6, 7)]);
        assert!(layout.lines.iter().all(|line| line.width <= 16.0));
    }

    #[test]
    fn grapheme_fallback_stops_at_the_first_mandatory_break() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics)
            .with_wrap_probe_strategy(WrapProbeStrategy::Exponential);
        let boundaries = [0, 1, 2, 3, 4, 5, 6];
        let mut probe = |cut: usize| -> Result<LineCandidate, ShapingFailure> {
            Ok(LineCandidate {
                cut,
                width: match cut {
                    1 => 5.0,
                    2 => 8.0,
                    3 => 30.0,
                    4 => 4.0,
                    5 => 4.0,
                    _ => 50.0,
                },
                layout: None,
                visual_stops: Vec::new(),
                runs: Vec::new(),
                mandatory: false,
            })
        };
        let selected = engine
            .select_grapheme_candidate(&boundaries, 1, 3, 10.0, &mut probe)
            .expect("探测不应失败");
        assert_eq!(
            selected.cut, 2,
            "回退搜索不得跨过 U+000B/U+000C 等强制机会后的候选"
        );
    }

    #[test]
    fn vertical_tab_is_a_mandatory_break_inside_the_paragraph() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("ab\u{000B}cd", &style(), 1000.0);
        let ranges: Vec<_> = layout
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        assert_eq!(ranges, vec![(0, 3), (3, 5)]);
        assert_eq!(layout.lines[0].width, 16.0, "VT 本身不产生可见宽度");
    }

    #[test]
    fn explicit_newlines_and_trailing_empty_line_are_preserved() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("ab\ncd\n", &style(), 1000.0);
        assert_eq!(layout.lines.len(), 3);
        assert_eq!((layout.lines[0].start, layout.lines[0].end), (0, 2));
        assert_eq!((layout.lines[1].start, layout.lines[1].end), (3, 5));
        assert_eq!((layout.lines[2].start, layout.lines[2].end), (6, 6));
        assert_eq!(layout.size.h, 60.0);
        assert_eq!(layout.lines[1].baseline, 35.0);
    }

    #[test]
    fn unicode_paragraph_separators_split_logical_lines() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "ab\r\ncd\u{2028}ef\u{2029}gh";
        let layout = engine.layout(text, &style(), 1000.0);
        let ranges: Vec<_> = layout
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        assert_eq!(ranges, vec![(0, 2), (4, 6), (9, 11), (14, 16)]);
    }

    #[test]
    fn nel_and_information_separators_split_without_wrapping() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "a\u{0085}b\u{001C}c\u{001D}d\u{001E}e";
        let layout = engine.layout(text, &style(), 0.0);
        let ranges: Vec<_> = layout
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        assert_eq!(
            ranges,
            vec![(0, 1), (3, 4), (5, 6), (7, 8), (9, 10)],
            "NEL/FS/GS/RS 必须切段，尾随字符不能因 Bidi 段落边界丢失"
        );
        assert_eq!(
            layout.lines[1].carets.last().map(|caret| caret.offset),
            Some(1),
            "NEL 后的 b 必须拥有完整光标"
        );
    }

    #[test]
    fn trailing_unicode_spaces_do_not_extend_line_width() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("ab\u{3000}", &style(), 1000.0);
        assert_eq!(layout.lines[0].width, 16.0);
    }

    #[test]
    fn leading_spaces_never_create_an_empty_visual_line() {
        let metrics = FakeMetrics::default();
        let text = "  abc";
        for mode in [WrapMode::Word, WrapMode::Character] {
            let layout = ProportionalEngine::new(&metrics)
                .with_wrap_mode(mode)
                .layout(text, &style(), 20.0);
            assert!(
                layout
                    .lines
                    .iter()
                    .all(|line| !text[line.start..line.end].trim_end().is_empty()),
                "mode={mode:?} 不得生成空行：{:?}",
                layout
                    .lines
                    .iter()
                    .map(|line| &text[line.start..line.end])
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                (
                    layout.lines[0].start,
                    layout.lines.last().map(|line| line.end)
                ),
                (0, Some(text.len())),
                "mode={mode:?} 行范围必须覆盖完整段落"
            );
            assert!(
                !text[layout.lines[0].start..layout.lines[0].end]
                    .trim()
                    .is_empty(),
                "mode={mode:?} 首行必须包含首个可见字符"
            );
            assert!(layout.lines.iter().all(|line| line.width <= 20.0));
        }
    }

    #[test]
    fn whitespace_only_paragraph_keeps_one_line_and_zero_width() {
        let metrics = FakeMetrics::default();
        for mode in [WrapMode::Word, WrapMode::Character, WrapMode::NoWrap] {
            let layout = ProportionalEngine::new(&metrics)
                .with_wrap_mode(mode)
                .layout(" \t\u{3000}", &style(), 50.0);
            assert_eq!(layout.lines.len(), 1, "mode={mode:?}");
            assert_eq!(layout.lines[0].width, 0.0, "mode={mode:?}");
            assert_eq!(layout.size.h, 20.0, "mode={mode:?}");
        }
    }

    #[test]
    fn proportional_wrap_uses_the_same_kinsoku_boundaries_as_wrap_rs() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "中文，中文";
        let layout = engine.layout(text, &style(), 32.0);
        assert!(layout.lines.len() > 1);
        for line in &layout.lines {
            let slice = &text[line.start..line.end];
            assert!(
                !crate::wrap::line_starts_forbidden(slice),
                "行首不得是收尾标点：{slice:?}"
            );
        }
        let ranges: Vec<_> = layout
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        let wrapped: Vec<_> = crate::wrap::wrap(text, 32.0, |slice| {
            slice
                .chars()
                .map(char_width)
                .fold(0.0, |width, char_width| width + char_width)
        })
        .iter()
        .map(|line| (line.start, line.start + line.text.len()))
        .collect();
        assert_eq!(ranges, wrapped);
    }

    #[test]
    fn cache_hits_share_arc_and_do_not_remeasure() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let first = engine.layout_shared("alpha beta", &style(), 60.0);
        let calls = metrics.calls.get();
        assert!(calls > 0);
        let second = engine.layout_shared("alpha beta", &style(), 60.0);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(metrics.calls.get(), calls);
        assert_eq!(engine.cached_layout_count(), 1);
    }

    #[test]
    fn cache_evicts_least_recently_used() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics).with_cache_capacity(2);
        engine.layout_shared("one", &style(), 100.0);
        engine.layout_shared("two", &style(), 100.0);
        engine.layout_shared("one", &style(), 100.0);
        engine.layout_shared("three", &style(), 100.0);
        assert_eq!(engine.cached_layout_count(), 2);
        let calls = metrics.calls.get();
        engine.layout_shared("one", &style(), 100.0);
        assert_eq!(metrics.calls.get(), calls, "最近命中的 one 不应被淘汰");
        engine.layout_shared("two", &style(), 100.0);
        assert!(metrics.calls.get() > calls, "最久未用的 two 应被淘汰");
    }

    #[test]
    fn layout_cache_enforces_byte_budget_and_skips_oversized_entries() {
        let metrics = FakeMetrics::default();
        let uncached = ProportionalEngine::new(&metrics).with_cache_capacity(0);
        let one = uncached.layout_shared("one", &style(), 100.0);
        let two = uncached.layout_shared("two", &style(), 100.0);
        let three = uncached.layout_shared("three", &style(), 100.0);

        let (hash_one, key_one) = layout_cache_test_key("one");
        let (hash_two, key_two) = layout_cache_test_key("two");
        let (hash_three, key_three) = layout_cache_test_key("three");
        let one_bytes = layout_cache_test_entry_bytes(&key_one, &one);
        let two_bytes = layout_cache_test_entry_bytes(&key_two, &two);
        let three_bytes = layout_cache_test_entry_bytes(&key_three, &three);
        let max_entry = one_bytes.max(two_bytes).max(three_bytes);
        let total_budget = one_bytes + two_bytes + three_bytes - 1;

        let mut cache = LayoutCache::with_budgets(8, total_budget, max_entry);
        cache.insert(hash_one, key_one.clone(), Arc::clone(&one));
        cache.insert(hash_two, key_two, Arc::clone(&two));
        assert_eq!(cache.len, 2);
        assert_eq!(cache.bytes, one_bytes + two_bytes);

        cache.insert(hash_three, key_three, Arc::clone(&three));
        assert_eq!(cache.len, 2, "总字节预算超限时必须淘汰最旧条目");
        let keys: Vec<&str> = cache
            .entries
            .values()
            .flatten()
            .map(|entry| entry.key.text.as_ref())
            .collect();
        assert!(keys.contains(&"two"));
        assert!(keys.contains(&"three"));
        assert!(!keys.contains(&"one"), "最久未用条目应被淘汰");
        assert_eq!(cache.bytes, two_bytes + three_bytes);

        let mut tiny_entry_cache = LayoutCache::with_budgets(8, usize::MAX, one_bytes - 1);
        tiny_entry_cache.insert(hash_one, key_one, Arc::clone(&one));
        assert_eq!(tiny_entry_cache.len, 0);
        assert_eq!(tiny_entry_cache.bytes, 0, "单条超限时不得增长字节账本");

        cache.clear();
        assert_eq!(cache.len, 0);
        assert_eq!(cache.bytes, 0, "clear 必须同步清零字节账本");
    }

    fn layout_cache_test_key(text: &str) -> (u64, LayoutKey) {
        let query = LayoutQuery::new(
            text,
            &style(),
            100.0,
            LineHeight::Normal,
            LineBoxGeometry::Legacy,
            TextDirection::Auto,
            WrapProbeStrategy::Linear,
            WrapMode::Word,
            TextAlign::Left,
            0.0,
            0.0,
            1.0,
            FontGeneration::legacy(0),
        );
        (layout_hash(&query), LayoutKey::from_query(query))
    }

    fn layout_cache_test_entry_bytes(key: &LayoutKey, layout: &Arc<LaidOutText>) -> usize {
        std::mem::size_of::<CacheEntry>()
            .saturating_add(key.text.len())
            .saturating_add(laid_out_text_retained_bytes(layout))
    }

    #[test]
    fn layout_cache_replacement_rechecks_total_byte_budget() {
        let metrics = FakeMetrics::default();
        let uncached = ProportionalEngine::new(&metrics).with_cache_capacity(0);
        let first = uncached.layout_shared("aa", &style(), 100.0);
        let second = uncached.layout_shared("bb", &style(), 100.0);
        let large_text = "wrap ".repeat(200);
        let large = uncached.layout_shared(&large_text, &style(), 40.0);

        let (hash_first, key_first) = layout_cache_test_key("aa");
        let (hash_second, key_second) = layout_cache_test_key("bb");
        let first_bytes = layout_cache_test_entry_bytes(&key_first, &first);
        let second_bytes = layout_cache_test_entry_bytes(&key_second, &second);
        let large_bytes = layout_cache_test_entry_bytes(&key_first, &large);
        assert!(
            large_bytes > first_bytes + second_bytes,
            "测试前提：替换后的布局必须显著大于两条旧缓存项"
        );

        let mut cache = LayoutCache::with_budgets(8, large_bytes, large_bytes);
        cache.insert(hash_first, key_first.clone(), Arc::clone(&first));
        cache.insert(hash_second, key_second, Arc::clone(&second));
        assert_eq!(cache.len, 2);
        assert_eq!(cache.bytes, first_bytes + second_bytes);

        cache.insert(hash_first, key_first, Arc::clone(&large));
        assert_eq!(cache.len, 1, "替换后总字节超预算时必须淘汰其他最旧条目");
        assert!(
            cache
                .entries
                .values()
                .flatten()
                .any(|entry| entry.key.text.as_ref() == "aa"),
            "被替换的条目本身必须保留"
        );
        assert_eq!(cache.bytes, large_bytes, "替换后的字节账本必须重新收敛");
        assert!(cache.bytes <= cache.max_bytes);
    }

    #[test]
    fn cache_misses_when_the_font_revision_changes() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "same size, new face";
        let first = engine.layout_shared(text, &style(), 100.0);

        metrics.font_revision.set(1);
        let second = engine.layout_shared(text, &style(), 100.0);

        assert!(
            !Arc::ptr_eq(&first, &second),
            "换字体后同一字号/文本不得复用旧行盒"
        );
        assert_eq!(engine.cached_layout_count(), 2);
    }

    #[test]
    fn thousand_resizes_keep_the_layout_cache_bounded() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics).with_cache_capacity(16);
        let text = "连续 resize 不应让行盒缓存无界增长 mixed 中文 text";
        for width in 1..=1000 {
            let layout = engine.layout_shared(text, &style(), width as f32);
            assert!(!layout.lines.is_empty(), "width={width}");
            assert!(
                layout.size.w <= width as f32 + 20.0,
                "单行允许一个超宽簇，但不能整体失控：width={width} w={}",
                layout.size.w
            );
        }
        assert_eq!(
            engine.cached_layout_count(),
            16,
            "LRU 必须停在配置容量，而不是随 resize 次数增长"
        );
    }

    #[test]
    fn carets_and_selection_cover_each_visual_line() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "ab\ncd\nef";
        let layout = engine.layout(text, &style(), 1000.0);
        let rects = engine.selection_rects(&layout, 1..8);
        assert_eq!(rects.len(), 3);
        for (index, rect) in rects.iter().enumerate() {
            assert_eq!(rect.y, index as f32 * 20.0);
            assert_eq!(rect.h, 20.0);
            assert!(rect.w > 0.0);
        }
        for line in &layout.lines {
            for caret in &line.carets {
                let offset = line.start + caret.offset;
                assert_eq!(engine.caret_position(&layout, offset).offset, offset);
                assert_eq!(
                    engine.cluster_at(&layout, Pos::new(caret.x, line.top + 5.0)),
                    offset
                );
            }
        }
    }

    #[test]
    fn selection_rects_include_empty_visual_lines() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("a\n\nb", &style(), 1000.0);
        assert_eq!(layout.lines.len(), 3);

        let rects = engine.selection_rects(&layout, 0..4);
        assert_eq!(rects.len(), 3, "跨空行选区必须每行一个矩形");
        assert!(rects[0].w > 0.0);
        assert_eq!(rects[1].w, 0.0, "空行只能得到零宽占位");
        assert_eq!(rects[1].y, 20.0);
        assert!(rects[2].w > 0.0);
    }

    #[test]
    fn selection_rects_include_a_newline_only_selection() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("a\nb", &style(), 1000.0);
        let rects = engine.selection_rects(&layout, 1..2);
        assert_eq!(rects.len(), 1, "只选中换行符也必须返回可见占位");
        assert_eq!(rects[0].w, 0.0);
        assert_eq!(rects[0].h, 20.0);
    }

    #[test]
    fn line_height_policies_apply_to_every_line() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics).with_line_height(LineHeight::Fixed(30.0));
        let layout = engine.layout("a\nb", &style(), 100.0);
        assert_eq!(layout.size.h, 60.0);
        assert_eq!(layout.lines[1].top, 30.0);
        assert_eq!(layout.lines[1].baseline, 45.0);
    }

    #[test]
    fn deterministic_snapshot_survives_repeated_runs() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics).with_cache_capacity(0);
        let text = "Alpha beta 中文";
        let first = engine.layout(text, &style(), 50.0);
        let second = engine.layout(text, &style(), 50.0);
        assert_eq!(first, second);
        assert_eq!(
            first
                .lines
                .iter()
                .map(|line| (line.start, line.end, line.width, line.baseline))
                .collect::<Vec<_>>(),
            vec![
                (0, 6, 35.0, 15.0),
                (6, 11, 32.0, 35.0),
                (11, 17, 32.0, 55.0),
            ]
        );
    }

    struct RtlProbe;

    impl TextMetrics for RtlProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 20.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn baseline_offset(&self, _style: &TextStyle) -> f32 {
            15.0
        }

        fn shaped_line_full_directional(
            &self,
            text: &str,
            _style: &TextStyle,
            direction: TextDirection,
        ) -> Option<ShapedLineLayout> {
            let boundaries = crate::cluster::cluster_boundaries(text);
            let count = boundaries.len().saturating_sub(1) as f32;
            let width = count * 10.0;
            let carets = match direction {
                TextDirection::Auto | TextDirection::Ltr => boundaries
                    .iter()
                    .enumerate()
                    .map(|(index, offset)| TextCaret {
                        offset: *offset,
                        x: index as f32 * 10.0,
                    })
                    .collect(),
                TextDirection::Rtl => boundaries
                    .iter()
                    .enumerate()
                    .map(|(index, offset)| TextCaret {
                        offset: *offset,
                        x: (count - index as f32) * 10.0,
                    })
                    .collect(),
            };
            Some(ShapedLineLayout {
                width,
                carets,
                glyphs: Vec::new(),
            })
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct VisualRunsProbe;

    impl TextMetrics for VisualRunsProbe {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 20.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            20.0
        }

        fn baseline_offset(&self, _style: &TextStyle) -> f32 {
            15.0
        }

        fn shaped_line_full_with_runs(
            &self,
            text: &str,
            _style: &TextStyle,
            runs: &[TextRun],
        ) -> Option<(ShapedLineLayout, Vec<VisualCaretStop>)> {
            let mut pen = 0.0f32;
            let mut stops = Vec::new();
            let mut glyphs = Vec::new();
            for (run_index, run) in runs.iter().enumerate() {
                let slice = text.get(run.range.clone())?;
                let boundaries = cluster::cluster_boundaries(slice);
                let count = boundaries.len().checked_sub(1)?;
                let width = count as f32 * 10.0;
                let run_x = |index: usize| {
                    if run.direction == TextDirection::Rtl {
                        (count - index) as f32 * 10.0
                    } else {
                        index as f32 * 10.0
                    }
                };
                for (index, offset) in boundaries.iter().enumerate() {
                    stops.push(VisualCaretStop {
                        caret: TextCaret {
                            offset: run.range.start + offset,
                            x: pen + run_x(index),
                        },
                        run_index,
                    });
                }
                for (index, pair) in boundaries.windows(2).enumerate() {
                    glyphs.push(TextGlyph {
                        offset: run.range.start + pair[0],
                        face: 0,
                        glyph: 0,
                        x: pen + run_x(index),
                        y: 0.0,
                    });
                }
                pen += width;
            }
            let mut carets: Vec<_> = stops.iter().map(|stop| stop.caret).collect();
            carets.sort_by_key(|caret| caret.offset);
            carets.dedup_by_key(|caret| caret.offset);
            Some((
                ShapedLineLayout {
                    width: pen,
                    carets,
                    glyphs,
                },
                stops,
            ))
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    #[test]
    fn rtl_carets_and_selection_use_visual_x() {
        let metrics = RtlProbe;
        let engine = ProportionalEngine::new(&metrics).with_direction(TextDirection::Rtl);
        let layout = engine.layout("אבג", &style(), 100.0);
        assert_eq!(engine.caret_position(&layout, 0).rect.x, 30.0);
        assert_eq!(engine.cluster_at(&layout, Pos::new(0.0, 5.0)), 6);
        let rects = engine.selection_rects(&layout, 0..4);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].x, 10.0);
        assert_eq!(rects[0].w, 20.0);
    }

    #[test]
    fn ltr_run_inside_rtl_paragraph_keeps_ltr_caret_order() {
        let metrics = RtlProbe;
        let engine = ProportionalEngine::new(&metrics).with_direction(TextDirection::Rtl);
        let layout = engine.layout("abc", &style(), 100.0);

        assert_eq!(layout.lines[0].direction, TextDirection::Rtl);
        assert_eq!(
            layout.lines[0].runs,
            vec![TextRun {
                range: 0..3,
                direction: TextDirection::Ltr,
            }],
            "强 LTR run 不能因为段落基础方向是 RTL 就被镜像"
        );
        assert_eq!(engine.caret_position(&layout, 0).rect.x, 0.0);
        assert_eq!(engine.caret_position(&layout, 3).rect.x, 30.0);
        let rects = engine.selection_rects(&layout, 0..2);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].x, 0.0);
        assert_eq!(rects[0].w, 20.0);
    }

    #[test]
    fn fallback_carets_measure_each_cluster_once() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics);
        let text = "a".repeat(512);
        let layout = engine.layout(&text, &style(), 0.0);

        assert_eq!(layout.lines.len(), 1);
        assert_eq!(layout.lines[0].carets.len(), 513);
        assert!(
            metrics.calls.get() <= 513,
            "逐簇增量只允许 {} 次测量，实际 {}",
            513,
            metrics.calls.get()
        );
    }

    #[test]
    fn simple_shaped_line_is_used_when_directional_api_is_missing() {
        struct LegacyShaped;

        impl TextMetrics for LegacyShaped {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 99.0, 20.0)
            }

            fn shaped_line(&self, text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
                Some(ShapedLineMetrics {
                    width: text.chars().count() as f32 * 9.0,
                    carets: (0..=text.len())
                        .map(|offset| TextCaret {
                            offset,
                            x: offset as f32 * 9.0,
                        })
                        .collect(),
                })
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                20.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let engine = ProportionalEngine::new(&LegacyShaped);
        let layout = engine.layout("abc", &style(), 0.0);
        assert_eq!(layout.lines[0].width, 27.0, "必须使用旧 shaped_line 宽度");
        assert_eq!(
            layout.lines[0].carets.last().map(|caret| caret.x),
            Some(27.0)
        );
    }

    #[test]
    fn strict_shaping_failure_returns_empty_layout_without_legacy_fallback() {
        struct StrictFailureMetrics {
            measure_calls: Cell<usize>,
            legacy_shaped_calls: Cell<usize>,
        }

        impl TextMetrics for StrictFailureMetrics {
            fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
                self.measure_calls.set(self.measure_calls.get() + 1);
                Size::new(999.0, 20.0)
            }

            fn shaped_line(&self, _text: &str, _style: &TextStyle) -> Option<ShapedLineMetrics> {
                self.legacy_shaped_calls
                    .set(self.legacy_shaped_calls.get() + 1);
                Some(ShapedLineMetrics {
                    width: 999.0,
                    carets: vec![TextCaret { offset: 0, x: 0.0 }],
                })
            }

            fn shaped_line_full_directional(
                &self,
                _text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                None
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
                20.0
            }

            fn baseline_offset(&self, _style: &TextStyle) -> f32 {
                15.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        let metrics = StrictFailureMetrics {
            measure_calls: Cell::new(0),
            legacy_shaped_calls: Cell::new(0),
        };
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("ab\ncd", &style(), 40.0);

        assert!(layout.lines.is_empty());
        assert_eq!(layout.size, Size::new(0.0, 0.0));
        assert_eq!(layout.max_width, 40.0);
        assert_eq!(layout.text_len, 5);
        assert_eq!(
            layout.measurement(),
            TextMeasurement {
                width: 0.0,
                height: 0.0,
                line_count: 0,
                first_baseline: 0.0,
            }
        );
        assert_eq!(engine.caret_position(&layout, 2), CaretRect::default());
        assert_eq!(engine.cluster_at(&layout, Pos::new(10.0, 10.0)), 0);
        assert!(engine
            .selection_rects(&layout, 0..layout.text_len)
            .is_empty());
        assert_eq!(engine.cached_layout_count(), 0, "失败布局不得写入成功缓存");
        assert_eq!(
            min_content_width(&metrics, "abc", &style()),
            0.0,
            "严格 shaping 失败时 intrinsic width 只能 fail closed"
        );
        assert_eq!(metrics.measure_calls.get(), 0);
        assert_eq!(metrics.legacy_shaped_calls.get(), 0);
    }

    #[derive(Clone, Copy)]
    struct GeometryMetrics {
        ascent: f32,
        descent: f32,
        line_gap: f32,
        line_height: f32,
    }

    impl TextMetrics for GeometryMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, self.line_height)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            self.line_height
        }

        fn baseline_offset(&self, _style: &TextStyle) -> f32 {
            self.ascent
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn font_metrics(&self, _style: &TextStyle) -> crate::typography::FontMetrics {
            crate::typography::FontMetrics::new(
                self.ascent,
                self.descent,
                self.line_gap,
                self.line_height,
                1000,
            )
        }
    }

    #[test]
    fn typography_geometry_fixed_smaller_than_natural_keeps_baseline_and_allows_overlap() {
        let metrics = GeometryMetrics {
            ascent: 12.0,
            descent: 4.0,
            line_gap: 2.0,
            line_height: 20.0,
        };
        let engine = ProportionalEngine::new(&metrics)
            .with_typography_geometry()
            .with_line_height(LineHeight::Fixed(10.0));
        let layout = engine.layout("a\nb", &style(), 100.0);

        assert_eq!(layout.lines.len(), 2);
        assert_eq!(layout.lines[0].height, 18.0);
        assert_eq!(layout.lines[0].baseline, 12.0);
        assert_eq!(layout.lines[1].top, 10.0);
        assert_eq!(layout.lines[1].height, 18.0);
        assert_eq!(layout.lines[1].baseline, 22.0);
        assert_eq!(
            layout.size.h, 28.0,
            "layout height 是 last.top + last.height，不是行数乘推进"
        );
        assert_eq!(layout.line_advance(0), Some(10.0));
        assert_eq!(layout.line_advance(1), None);
        assert_eq!(layout.line_bottom(1), Some(28.0));
    }

    #[test]
    fn typography_geometry_fixed_larger_than_natural_creates_gap_but_same_height_rule() {
        let metrics = GeometryMetrics {
            ascent: 8.0,
            descent: 3.0,
            line_gap: 2.0,
            line_height: 13.0,
        };
        let engine = ProportionalEngine::new(&metrics)
            .with_typography_geometry()
            .with_line_height(LineHeight::Fixed(20.0));
        let layout = engine.layout("a\nb", &style(), 100.0);

        assert_eq!(layout.lines[0].height, 13.0);
        assert_eq!(layout.lines[0].baseline, 8.0);
        assert_eq!(layout.lines[1].top, 20.0);
        assert_eq!(layout.lines[1].height, 13.0);
        assert_eq!(layout.lines[1].baseline, 28.0);
        assert_eq!(layout.size.h, 33.0);
        assert_eq!(layout.line_advance(0), Some(20.0));
        assert_eq!(layout.line_advance(1), None);
        assert_eq!(layout.line_bottom(1), Some(33.0));
    }

    #[test]
    fn typography_geometry_normal_multiple_and_empty_lines() {
        let metrics = GeometryMetrics {
            ascent: 12.0,
            descent: 4.0,
            line_gap: 2.0,
            line_height: 20.0,
        };

        let normal = ProportionalEngine::new(&metrics)
            .with_typography_geometry()
            .layout("a\nb", &style(), 100.0);
        assert_eq!(normal.lines[1].top, 18.0);
        assert_eq!(normal.size.h, 36.0);
        assert_eq!(normal.lines[1].baseline, 30.0);

        let multiple = ProportionalEngine::new(&metrics)
            .with_typography_geometry()
            .with_line_height(LineHeight::Multiple(1.5))
            .layout("a\nb", &style(), 100.0);
        assert_eq!(multiple.lines[1].top, 27.0);
        assert_eq!(multiple.lines[1].height, 18.0);
        assert_eq!(multiple.size.h, 45.0);
        assert_eq!(multiple.lines[1].baseline, 39.0);

        let empty = ProportionalEngine::new(&metrics)
            .with_typography_geometry()
            .layout("\n\n", &style(), 100.0);
        assert_eq!(empty.lines.len(), 3);
        for (index, line) in empty.lines.iter().enumerate() {
            assert_eq!(line.height, 18.0, "空行使用 primary metrics");
            assert_eq!(line.top, index as f32 * 18.0);
            assert_eq!(line.baseline, line.top + 12.0);
        }
        assert_eq!(empty.size.h, 54.0);
    }

    #[test]
    fn typography_geometry_uses_max_run_ascent_and_descent_but_primary_line_gap() {
        struct MixedMetrics {
            primary: crate::typography::FontMetrics,
            fallback: crate::typography::FontMetrics,
        }

        impl TextMetrics for MixedMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 10.0, 18.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                18.0
            }

            fn baseline_offset(&self, _style: &TextStyle) -> f32 {
                12.0
            }

            fn scale(&self) -> f32 {
                1.0
            }

            fn font_metrics(&self, _style: &TextStyle) -> crate::typography::FontMetrics {
                self.primary
            }

            fn line_font_metrics(
                &self,
                text: &str,
                _style: &TextStyle,
            ) -> crate::typography::FontMetrics {
                if text.contains('漢') {
                    self.fallback
                } else {
                    self.primary
                }
            }
        }

        let primary = crate::typography::FontMetrics::new(12.0, 4.0, 2.0, 16.0, 1000);
        let fallback = crate::typography::FontMetrics::new(20.0, 6.0, 3.0, 16.0, 1000);
        let metrics = MixedMetrics { primary, fallback };
        let layout = ProportionalEngine::new(&metrics)
            .with_typography_geometry()
            .layout("a\n漢", &style(), 100.0);

        assert_eq!(layout.lines[0].height, 18.0);
        assert_eq!(
            layout.lines[1].height, 28.0,
            "max ascent 20 + max descent 6 + primary line gap 2"
        );
        assert_eq!(layout.lines[1].baseline, 18.0 + 20.0);
        assert_eq!(layout.size.h, 46.0);
        assert_eq!(layout.line_advance(0), Some(18.0));
    }

    #[test]
    fn legacy_geometry_keeps_height_equal_to_advance() {
        let metrics = GeometryMetrics {
            ascent: 12.0,
            descent: 4.0,
            line_gap: 2.0,
            line_height: 20.0,
        };
        let engine = ProportionalEngine::new(&metrics).with_line_height(LineHeight::Fixed(30.0));
        assert_eq!(engine.geometry(), LineBoxGeometry::Legacy);
        let layout = engine.layout("a\nb", &style(), 100.0);
        assert_eq!(layout.size.h, 60.0);
        assert_eq!(layout.lines[1].top, 30.0);
        assert_eq!(layout.lines[1].height, 30.0);
        assert_eq!(layout.line_advance(0), Some(30.0));
    }

    #[test]
    fn alignment_moves_carets_and_glyphs_within_available_width() {
        let metrics = FakeMetrics::default();
        let style = style();

        let left = ProportionalEngine::new(&metrics).layout("ab", &style, 40.0);
        assert_eq!(left.lines[0].content_left(), 0.0);
        assert_eq!(left.lines[0].width, 16.0);
        assert_eq!(left.size.w, 16.0);

        let center = ProportionalEngine::new(&metrics)
            .with_align(TextAlign::Center)
            .layout("ab", &style, 40.0);
        assert_eq!(center.lines[0].content_left(), 12.0);
        assert_eq!(center.lines[0].width, 16.0);
        assert_eq!(center.size.w, 40.0);
        assert_eq!(
            center.lines[0].carets.last().map(|caret| caret.x),
            Some(28.0)
        );
        assert_eq!(
            center.lines[0].glyphs.first().map(|glyph| glyph.x),
            Some(12.0)
        );

        let right = ProportionalEngine::new(&metrics)
            .with_align(TextAlign::Right)
            .layout("ab", &style, 40.0);
        assert_eq!(right.lines[0].content_left(), 24.0);
        assert_eq!(right.size.w, 40.0);
        assert_eq!(
            right.lines[0].carets.last().map(|caret| caret.x),
            Some(40.0)
        );
    }

    #[test]
    fn justify_expands_soft_wrapped_lines_but_not_paragraph_last_lines() {
        let metrics = FakeMetrics::default();
        let style = style();
        let text = "aa bb cc";
        let layout = ProportionalEngine::new(&metrics)
            .with_align(TextAlign::Justify)
            .layout(text, &style, 40.0);

        assert_eq!(layout.lines.len(), 2);
        let first = &layout.lines[0];
        let last = &layout.lines[1];
        assert_eq!(&text[first.start..first.end], "aa bb ");
        assert_eq!(&text[last.start..last.end], "cc");
        assert_eq!(first.width, 36.0);
        assert_eq!(last.width, 16.0);
        assert_eq!(layout.size.w, 40.0);

        // 词间空白后分配 4px；caret 与 glyph 必须得到同一平移。
        assert_eq!(
            first
                .carets
                .iter()
                .map(|caret| (caret.offset, caret.x))
                .collect::<Vec<_>>(),
            vec![
                (0, 0.0),
                (1, 8.0),
                (2, 16.0),
                (3, 24.0),
                (4, 32.0),
                (5, 40.0),
                (6, 44.0),
            ]
        );
        assert_eq!(
            first.glyphs.iter().map(|glyph| glyph.x).collect::<Vec<_>>(),
            vec![0.0, 8.0, 16.0, 24.0, 32.0, 40.0, 44.0]
        );

        // 段落末行不拉伸，历史左对齐原点保持不变。
        assert_eq!(last.glyphs.first().map(|glyph| glyph.x), Some(0.0));
        assert_eq!(last.carets.last().map(|caret| caret.x), Some(16.0));
    }

    #[test]
    fn justify_without_wrap_stays_at_the_left_origin() {
        let metrics = FakeMetrics::default();
        let style = style();
        let with_align = ProportionalEngine::new(&metrics)
            .with_align(TextAlign::Justify)
            .layout("aa bb", &style, 0.0);
        let left = ProportionalEngine::new(&metrics).layout("aa bb", &style, 0.0);
        assert_eq!(with_align, left);
    }

    #[test]
    fn justify_distributes_cjk_grapheme_gaps_and_keeps_glyphs_aligned() {
        let metrics = FakeMetrics::default();
        let text = "中文字符";
        let layout = ProportionalEngine::new(&metrics)
            .with_wrap_mode(WrapMode::Character)
            .with_align(TextAlign::Justify)
            .layout(text, &style(), 40.0);

        assert_eq!(layout.lines.len(), 2);
        let first = &layout.lines[0];
        assert_eq!(&text[first.start..first.end], "中文");
        assert_eq!(first.width, 32.0);
        assert_eq!(
            first.carets.iter().map(|caret| caret.x).collect::<Vec<_>>(),
            vec![0.0, 24.0, 40.0]
        );
        assert_eq!(
            first.glyphs.iter().map(|glyph| glyph.x).collect::<Vec<_>>(),
            vec![0.0, 24.0, 40.0],
            "字形位置必须和 caret 使用同一组扩展间距"
        );
    }

    #[test]
    fn justify_rtl_expands_gaps_in_visual_x_without_reversing_source_order() {
        let metrics = RtlProbe;
        let text = "א ב ג ד";
        let layout = ProportionalEngine::new(&metrics)
            .with_direction(TextDirection::Rtl)
            .with_wrap_mode(WrapMode::Character)
            .with_align(TextAlign::Justify)
            .layout(text, &style(), 40.0);

        assert_eq!(layout.lines.len(), 2);
        let first = &layout.lines[0];
        assert_eq!(&text[first.start..first.end], "א ב ");
        assert_eq!(first.width, 30.0);
        assert_eq!(
            first
                .carets
                .iter()
                .map(|caret| (caret.offset, caret.x))
                .collect::<Vec<_>>(),
            vec![(0, 40.0), (2, 30.0), (3, 10.0), (5, 0.0), (6, 0.0)],
            "RTL 的右边缘保持 40，空白间隙向左扩展；字节偏移不能反转"
        );
        assert_eq!(first.carets[0].x, 40.0);
        assert!(
            first.carets.windows(2).all(|pair| pair[0].x >= pair[1].x),
            "RTL 视觉停靠点必须从右向左单调"
        );
        assert_eq!(
            first.glyphs.iter().map(|glyph| glyph.x).collect::<Vec<_>>(),
            first.carets.iter().map(|caret| caret.x).collect::<Vec<_>>()
        );
    }

    #[test]
    fn justify_mixed_bidi_ltr_uses_visual_space_boundaries() {
        let metrics = VisualRunsProbe;
        let text = "abc אבג de fg";
        let layout = ProportionalEngine::new(&metrics)
            .with_align(TextAlign::Justify)
            .layout(text, &style(), 115.0);

        assert_eq!(layout.lines.len(), 2);
        let first = &layout.lines[0];
        assert_eq!(&text[first.start..first.end], "abc אבג de ");
        assert_eq!(first.width, 100.0);
        assert_eq!(
            first
                .glyphs
                .iter()
                .map(|glyph| (glyph.offset, glyph.x))
                .collect::<Vec<_>>(),
            vec![
                (0, 0.0),
                (1, 10.0),
                (2, 20.0),
                (3, 30.0),
                (4, 77.5),
                (6, 67.5),
                (8, 57.5),
                (10, 77.5),
                (11, 95.0),
                (12, 105.0),
                (13, 115.0),
            ],
            "两个词间空白各扩展 7.5px，RTL run 的字形与 LTR run 同步平移"
        );
        assert_eq!(
            first
                .carets
                .iter()
                .map(|caret| (caret.offset, caret.x))
                .collect::<Vec<_>>(),
            vec![
                (0, 0.0),
                (1, 10.0),
                (2, 20.0),
                (3, 30.0),
                (4, 47.5),
                (6, 67.5),
                (8, 57.5),
                (10, 47.5),
                (11, 95.0),
                (12, 105.0),
                (13, 115.0),
                (14, 125.0),
            ],
            "逻辑 caret 去重后仍保持正确视觉平移；行尾空白保持既有越界语义"
        );
        assert!(first.glyphs.iter().all(|glyph| glyph.x >= 0.0));
    }

    #[test]
    fn justify_mixed_bidi_rtl_expands_visual_gaps_without_clamping_words() {
        let metrics = VisualRunsProbe;
        let line_text = "אבג abc דהו";
        let bidi = BidiParagraph::new(line_text, TextDirection::Rtl);
        let direction = bidi.direction();
        let runs = bidi.runs_for_line(0..line_text.len());
        let engine = ProportionalEngine::new(&metrics)
            .with_direction(TextDirection::Rtl)
            .with_align(TextAlign::Justify);
        let (width, layout, visual_stops) = engine
            .probe_visible(line_text, 0..line_text.len(), &style(), direction, &runs)
            .expect("探测不应失败");
        let first = engine
            .layout_line(
                line_text,
                LinePlan {
                    range: 0..line_text.len(),
                    direction,
                    width,
                    layout,
                    visual_stops,
                    runs,
                    indent: 0.0,
                    paragraph_start: true,
                    paragraph_end: false,
                },
                &style(),
                0.0,
                20.0,
                15.0,
                120.0,
            )
            .expect("出图行不应失败");
        assert_eq!(first.width, 110.0);
        assert_eq!(
            first
                .glyphs
                .iter()
                .map(|glyph| (glyph.offset, glyph.x))
                .collect::<Vec<_>>(),
            vec![
                (10, 45.0),
                (11, 30.0),
                (13, 20.0),
                (15, 10.0),
                (7, 45.0),
                (8, 55.0),
                (9, 65.0),
                (0, 120.0),
                (2, 110.0),
                (4, 100.0),
                (6, 90.0),
            ],
            "RTL 段落向左扩两个空白；三个脚本 run 内部 10px 字形间距不得被 clamp 合并"
        );
        assert_eq!(
            first
                .carets
                .iter()
                .map(|caret| (caret.offset, caret.x))
                .collect::<Vec<_>>(),
            vec![
                (0, 120.0),
                (2, 110.0),
                (4, 100.0),
                (6, 90.0),
                (7, 45.0),
                (8, 55.0),
                (9, 65.0),
                (10, 45.0),
                (11, 30.0),
                (13, 20.0),
                (15, 10.0),
                (17, 0.0),
            ],
            "右边缘保持 120，逻辑偏移与视觉 X 的对应关系保持稳定"
        );
        assert_eq!(
            first.glyphs.iter().map(|glyph| glyph.x).fold(0.0, f32::max),
            120.0
        );
        assert_eq!(
            first.carets.iter().map(|caret| caret.x).fold(0.0, f32::max),
            120.0
        );
    }

    #[test]
    fn first_line_indent_shrinks_only_the_first_line_and_shifts_its_origin() {
        let metrics = FakeMetrics::default();
        let engine = ProportionalEngine::new(&metrics).with_first_line_indent(10.0);
        let layout = engine.layout("aa bb", &style(), 40.0);

        assert_eq!(layout.lines.len(), 2);
        assert_eq!(layout.lines[0].width, 16.0);
        assert_eq!(layout.lines[0].content_left(), 10.0);
        assert_eq!(layout.lines[1].width, 16.0);
        assert_eq!(layout.lines[1].content_left(), 0.0);
        assert_eq!(layout.lines[0].start, 0);
        assert_eq!(layout.lines[1].start, 3);
    }

    #[test]
    fn paragraph_spacing_adds_a_gap_between_paragraphs_only() {
        let metrics = FakeMetrics::default();
        let layout = ProportionalEngine::new(&metrics)
            .with_paragraph_spacing(10.0)
            .layout("a\nb\nc", &style(), 100.0);

        assert_eq!(layout.lines.len(), 3);
        assert_eq!(layout.lines[0].top, 0.0);
        assert_eq!(layout.lines[1].top, 30.0);
        assert_eq!(layout.lines[2].top, 60.0);
        assert_eq!(layout.size.h, 80.0, "末行后不追加多余段间距");
    }

    #[test]
    fn wrap_mode_no_wrap_and_character_are_honored() {
        let metrics = FakeMetrics::default();
        let no_wrap = ProportionalEngine::new(&metrics)
            .with_wrap_mode(WrapMode::NoWrap)
            .layout("ab cd", &style(), 16.0);
        assert_eq!(no_wrap.lines.len(), 1);
        assert_eq!(no_wrap.lines[0].width, 36.0);

        let word = ProportionalEngine::new(&metrics).layout("a b c", &style(), 16.0);
        let character = ProportionalEngine::new(&metrics)
            .with_wrap_mode(WrapMode::Character)
            .layout("a b c", &style(), 16.0);
        assert!(word.lines.len() >= 2);
        assert!(character.lines.len() >= 2);
        assert_eq!(
            character
                .lines
                .iter()
                .map(|line| (line.start, line.end))
                .collect::<Vec<_>>()
                .last()
                .copied(),
            Some((4, 5))
        );
    }

    fn char_measure(text: &str) -> f32 {
        text.chars().map(char_width).sum()
    }

    #[test]
    fn character_mode_wrap_matches_proportional_kinsoku() {
        let metrics = FakeMetrics::default();
        for text in ["中文，中文", "中《文", "「你好」"] {
            let engine = ProportionalEngine::new(&metrics).with_wrap_mode(WrapMode::Character);
            let layout = engine.layout(text, &style(), 32.0);
            let engine_lines: Vec<&str> = layout
                .lines
                .iter()
                .map(|line| &text[line.start..line.end])
                .collect();
            let wrapped = crate::wrap::wrap_with_options(
                text,
                32.0,
                char_measure,
                crate::wrap::WrapOptions {
                    mode: WrapMode::Character,
                    ..crate::wrap::WrapOptions::default()
                },
            );
            let wrap_lines: Vec<&str> = wrapped.iter().map(|line| line.text.as_str()).collect();
            assert_eq!(
                wrap_lines, engine_lines,
                "{text:?} 的 Character 模式必须在共享避头尾下与比例引擎一致"
            );
            assert!(
                engine_lines
                    .iter()
                    .all(
                        |line| !crate::wrap::line_starts_forbidden(line.trim_start())
                            && !crate::wrap::line_ends_forbidden(line.trim_end())
                    ),
                "{text:?} 的 Character 模式出现禁则边界：{engine_lines:?}"
            );
            assert_eq!(engine_lines.concat(), text, "{text:?} 折行必须无损");
        }
    }

    #[test]
    fn kinsoku_skips_intervening_spaces() {
        let metrics = FakeMetrics::default();
        let text = "中 ，中";
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout(text, &style(), 24.0);
        let lines: Vec<&str> = layout
            .lines
            .iter()
            .map(|line| &text[line.start..line.end])
            .collect();
        assert_eq!(
            lines,
            vec!["中 ，", "中"],
            "避头尾必须跳过中间空白判定下一行首，不能把逗号推到下一行"
        );
        let wrapped = crate::wrap::wrap(text, 24.0, char_measure);
        let wrap_lines: Vec<&str> = wrapped.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(
            wrap_lines, lines,
            "wrap.rs 与比例引擎必须对空白后的禁则给出一致结果"
        );
    }
}
