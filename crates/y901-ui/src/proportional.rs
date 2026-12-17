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
use crate::text_bidi::{clip_line_runs, shape_line_runs, BidiParagraph};
use crate::text_layout::{
    line_index_at_y, CaretRect, LaidOutText, LineBox, LineBoxGeometry, LineHeight,
    TextLayoutEngine, TextMeasurement,
};
use crate::typography::FontGeneration;
use crate::widget::{ShapedLineLayout, TextCaret, TextDirection, TextGlyph, TextMetrics, TextRun};

const DEFAULT_CACHE_CAPACITY: usize = 64;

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
    runs: Vec<TextRun>,
}

struct LineCandidate {
    cut: usize,
    width: f32,
    layout: Option<ShapedLineLayout>,
    runs: Vec<TextRun>,
    mandatory: bool,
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

    /// 当前缓存项数（开发者诊断）。
    pub fn cached_layout_count(&self) -> usize {
        self.cache().len
    }

    /// 清空布局缓存。
    pub fn clear_layout_cache(&self) {
        let mut cache = self.cache();
        cache.entries.clear();
        cache.len = 0;
    }

    /// 返回缓存中的共享排版结果。
    ///
    /// 控件若只需要读行盒，应使用本方法避免每个 frame 克隆整个 `LaidOutText`。
    /// [`TextLayoutEngine::layout`] 保留 owned 返回以维持契约兼容。
    pub fn layout_shared(&self, text: &str, style: &TextStyle, max_width: f32) -> Arc<LaidOutText> {
        let max_width = normalize_width(max_width);
        if self.cache().capacity == 0 {
            return Arc::new(self.layout_uncached(text, style, max_width));
        }
        let query = LayoutQuery::new(
            text,
            style,
            max_width,
            self.line_height,
            self.geometry,
            self.direction,
            self.wrap_probe_strategy,
            self.metrics.scale(),
            self.metrics.font_generation(),
        );
        let hash = layout_hash(&query);
        if let Some(hit) = self.cache().get(hash, &query) {
            return hit;
        }
        let layout = Arc::new(self.layout_uncached(text, style, max_width));
        self.cache()
            .insert(hash, LayoutKey::from_query(query), Arc::clone(&layout));
        layout
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, LayoutCache> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn layout_uncached(&self, text: &str, style: &TextStyle, max_width: f32) -> LaidOutText {
        let legacy_line_height =
            finite_non_negative(self.line_height.resolve(self.metrics.line_height(style)));
        let legacy_baseline_offset = finite_non_negative(self.metrics.baseline_offset(style));
        let wrap_enabled = max_width.is_finite() && max_width > 0.0;

        let mut line_plans: Vec<LinePlan> = Vec::new();
        for content in crate::wrap::paragraph_ranges(text) {
            self.wrap_paragraph(
                text,
                content,
                style,
                self.direction,
                max_width,
                wrap_enabled,
                &mut line_plans,
            );
        }
        if line_plans.is_empty() {
            line_plans.push(LinePlan {
                range: 0..0,
                direction: TextDirection::Ltr,
                width: 0.0,
                layout: None,
                runs: Vec::new(),
            });
        }

        let mut lines = Vec::with_capacity(line_plans.len());
        let mut width = 0.0f32;
        match self.geometry {
            LineBoxGeometry::Legacy => {
                for (index, plan) in line_plans.into_iter().enumerate() {
                    let top = index as f32 * legacy_line_height;
                    let line = self.layout_line(
                        text,
                        plan,
                        style,
                        top,
                        legacy_line_height,
                        top + legacy_baseline_offset,
                    );
                    width = width.max(line.width);
                    lines.push(line);
                }
                let height = legacy_line_height * lines.len() as f32;
                LaidOutText {
                    size: Size::new(width, height),
                    lines,
                    max_width,
                    text_len: text.len(),
                }
            }
            LineBoxGeometry::Typography => {
                let primary = self.metrics.font_metrics(style);
                let primary_line_gap = finite_non_negative(primary.line_gap());
                let mut top = 0.0f32;
                for plan in line_plans {
                    let line_metrics = if plan.range.is_empty() {
                        primary
                    } else {
                        self.metrics
                            .line_font_metrics(&text[plan.range.clone()], style)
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
                    let line = self.layout_line(text, plan, style, top, height, top + ascent);
                    width = width.max(line.width);
                    lines.push(line);
                    top += advance;
                }
                let height = lines.last().map_or(0.0, |line| line.top + line.height);
                LaidOutText {
                    size: Size::new(width, height),
                    lines,
                    max_width,
                    text_len: text.len(),
                }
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
        out: &mut Vec<LinePlan>,
    ) {
        let paragraph = &text[range.clone()];
        let bidi = BidiParagraph::new(paragraph, base_direction);
        let direction = bidi.direction();
        if range.is_empty() || !wrap_enabled {
            let runs = bidi.runs_for_line(0..paragraph.len());
            let (width, layout) = if range.is_empty() {
                (0.0, None)
            } else {
                self.probe_visible(text, range.clone(), style, direction, &runs)
            };
            out.push(LinePlan {
                range,
                direction,
                width,
                layout,
                runs,
            });
            return;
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
            let first = opportunities.partition_point(|(end, _)| *end <= line_start);
            // 第一个强制机会（显式换行或段尾）。段尾可能离当前行很远，
            // 不能在探测前就 shape 整段剩余文本。
            let mandatory_index = opportunities[first..]
                .iter()
                .position(|(_, mandatory)| *mandatory)
                .map(|offset| first + offset)
                .unwrap_or(opportunities.len() - 1);
            let mut probe = |candidate_end: usize| {
                let runs =
                    bidi.runs_for_line((line_start - range.start)..(candidate_end - range.start));
                let (width, layout) =
                    self.probe_visible(text, line_start..candidate_end, style, direction, &runs);
                LineCandidate {
                    cut: candidate_end,
                    width,
                    layout,
                    runs,
                    mandatory: false,
                }
            };
            let decision = self.select_soft_candidate(
                &opportunities,
                first,
                mandatory_index,
                max_width,
                &mut probe,
            );

            let selected = decision.unwrap_or_else(|| {
                // 所有 UAX #14 机会都放不下时（典型：单个超长英文单词），
                // 仍要按字素簇**贪心填满**当前行，而不是每次只前进一个簇。
                // 否则一个 9 字母单词在 40px 宽里会变成 9 行。
                let first = boundaries.partition_point(|end| *end <= line_start);
                self.select_grapheme_candidate(
                    &boundaries,
                    first,
                    opportunities[mandatory_index].0,
                    max_width,
                    &mut probe,
                )
            });
            let LineCandidate {
                mut cut,
                mut width,
                mut layout,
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
                let probed = self.probe_visible(text, line_start..cut, style, direction, &runs);
                width = probed.0;
                layout = probed.1;
            }
            if needs_reprobe {
                runs = bidi.runs_for_line((line_start - range.start)..(cut - range.start));
                let probed = self.probe_visible(text, line_start..cut, style, direction, &runs);
                width = probed.0;
                layout = probed.1;
            }
            out.push(LinePlan {
                range: line_start..cut,
                direction,
                width,
                layout,
                runs,
            });
            line_start = cut;
            if mandatory && line_start >= range.end {
                break;
            }
        }
    }

    fn select_soft_candidate(
        &self,
        opportunities: &[(usize, bool)],
        first: usize,
        mandatory_index: usize,
        max_width: f32,
        probe: &mut impl FnMut(usize) -> LineCandidate,
    ) -> Option<LineCandidate> {
        match self.wrap_probe_strategy {
            WrapProbeStrategy::Linear => {
                let mut last_fit = None;
                for opportunity in opportunities
                    .iter()
                    .skip(first)
                    .take(mandatory_index - first)
                {
                    let candidate = probe(opportunity.0);
                    if candidate.width <= max_width {
                        last_fit = Some(candidate);
                    } else {
                        // 保留旧语义：首次溢出就停止，不能因为后续候选又变窄
                        // 而跨过它。
                        return last_fit;
                    }
                }
                let mut mandatory = probe(opportunities[mandatory_index].0);
                mandatory.mandatory = true;
                if mandatory.width <= max_width {
                    Some(mandatory)
                } else {
                    last_fit
                }
            }
            WrapProbeStrategy::Exponential => {
                let candidate_count = mandatory_index.saturating_sub(first);
                let mut last_fit: Option<LineCandidate> = None;
                let mut last_fit_offset: Option<usize> = None;
                let mut overflow_offset: Option<usize> = None;
                // 该分支假设前缀宽度单调。候选探测是 O(log k)；每次探测仍需
                // shape 一个前缀，因此这里的 k 指候选次数，不是总 shaping 成本。
                let mut step = 1usize;
                while step <= candidate_count {
                    let offset = step - 1;
                    let candidate = probe(opportunities[first + offset].0);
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
                            let candidate = probe(opportunities[first + mid].0);
                            if candidate.width <= max_width {
                                last_fit = Some(candidate);
                                lo = mid + 1;
                            } else {
                                hi = mid;
                            }
                        }
                    }
                    last_fit
                } else {
                    // 所有非强制机会都放得下，再检查第一个强制机会。若它放不下，
                    // 仍回退到最后一个可放下的软断点。
                    let mut mandatory = probe(opportunities[mandatory_index].0);
                    mandatory.mandatory = true;
                    if mandatory.width <= max_width {
                        Some(mandatory)
                    } else {
                        last_fit
                    }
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
        probe: &mut impl FnMut(usize) -> LineCandidate,
    ) -> LineCandidate {
        let limit = boundaries.partition_point(|end| *end <= mandatory_end);
        if limit <= first || first >= boundaries.len() {
            return probe(mandatory_end);
        }
        let candidates = &boundaries[first..limit];
        let mut selected = match self.wrap_probe_strategy {
            WrapProbeStrategy::Linear => {
                let mut last_fit = None;
                for end in candidates {
                    let candidate = probe(*end);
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
                    let candidate = probe(candidates[offset]);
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
                        let candidate = probe(candidates[mid]);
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
        }
        .unwrap_or_else(|| probe(candidates[0]));
        selected.mandatory = selected.cut == mandatory_end;
        selected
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
    ) -> LineBox {
        let LinePlan {
            range,
            direction,
            width,
            layout,
            runs,
        } = plan;
        let line_text = &text[range.clone()];
        let full = layout
            .or_else(|| shape_line_runs(self.metrics, line_text, style, &runs))
            .or_else(|| {
                self.metrics
                    .shaped_line_full_directional(line_text, style, direction)
            });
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
        let draw_runs = if !runs.is_empty() {
            runs
        } else {
            vec![TextRun {
                range: 0..line_text.len(),
                direction,
            }]
        };
        LineBox {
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
        }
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
                let width = finite_non_negative(
                    self.metrics.measure_text(&slice[pair[0]..pair[1]], style).w,
                );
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
    ) -> (f32, Option<ShapedLineLayout>) {
        let end = trim_trailing_spaces(text, range.start, range.end);
        if end <= range.start {
            return (0.0, None);
        }
        let slice = &text[range.start..end];
        let visible_runs = if end == range.end {
            runs.to_vec()
        } else {
            clip_line_runs(runs, end - range.start)
        };
        if let Some(layout) = shape_line_runs(self.metrics, slice, style, &visible_runs) {
            let width = finite_non_negative(layout.width);
            return (width, (end == range.end).then_some(layout));
        }
        if let Some(layout) = self
            .metrics
            .shaped_line_full_directional(slice, style, direction)
        {
            return (
                finite_non_negative(layout.width),
                (end == range.end).then_some(layout),
            );
        }
        if let Some(layout) = self.metrics.shaped_line(slice, style) {
            return (finite_non_negative(layout.width), None);
        }
        (
            finite_non_negative(self.metrics.measure_text(slice, style).w),
            None,
        )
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
                let piece = shape_line_runs(metrics, slice, style, &runs)
                    .map(|layout| finite_non_negative(layout.width))
                    .or_else(|| {
                        metrics
                            .shaped_line_full_directional(slice, style, direction)
                            .map(|layout| finite_non_negative(layout.width))
                    })
                    .unwrap_or_else(|| finite_non_negative(metrics.measure_text(slice, style).w));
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
}

struct LayoutCache {
    capacity: usize,
    clock: u64,
    len: usize,
    entries: HashMap<u64, Vec<CacheEntry>>,
}

impl LayoutCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            clock: 0,
            len: 0,
            entries: HashMap::new(),
        }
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
        if self.capacity == 0 {
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        if let Some(entry) = self
            .entries
            .get_mut(&hash)
            .and_then(|bucket| bucket.iter_mut().find(|entry| entry.key == key))
        {
            entry.layout = layout;
            entry.last_used = clock;
            return;
        }
        if self.len >= self.capacity {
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
            if let Some((bucket_hash, index, _)) = oldest {
                let bucket = self
                    .entries
                    .get_mut(&bucket_hash)
                    .expect("bucket is present while evicting");
                bucket.swap_remove(index);
                self.len -= 1;
                if bucket.is_empty() {
                    self.entries.remove(&bucket_hash);
                }
            }
        }
        self.entries.entry(hash).or_default().push(CacheEntry {
            key,
            layout,
            last_used: clock,
        });
        self.len += 1;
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
        let mut probe = |cut: usize| LineCandidate {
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
            runs: Vec::new(),
            mandatory: false,
        };
        let selected = engine.select_grapheme_candidate(&boundaries, 1, 3, 10.0, &mut probe);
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
}
