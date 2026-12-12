//! 控件面向的文本布局契约与单元格兼容实现。
//!
//! [`TextMetrics`](crate::TextMetrics) 只回答"一段文字单个行有多宽、光标在哪"；
//! 控件真正需要的是**多行行盒**：每行的字节范围、顶部、基线、行高、光标停靠点，
//! 以及跨行选区矩形。本模块把这些能力收敛为 [`TextLayoutEngine`]。
//!
//! 第 1 阶段只新增契约与 [`CellGridEngine`] 兼容策略，不改任何控件。这样现有
//! 单元格行为可以逐像素保持，后续 `ProportionalEngine` 也能实现同一契约，而不必
//! 在控件里维护两套排版逻辑。

use std::ops::Range;
use std::sync::Arc;

use crate::color::TextStyle;
use crate::geometry::{Pos, Rect, Size};
use crate::json::Json;
use crate::proportional::ProportionalEngine;
use crate::widget::{TextCaret, TextDirection, TextGlyph, TextMetrics, TextRun};

/// 行高策略。
///
/// [`LineHeight::Normal`] 直接使用字体度量给出的行高；[`LineHeight::Fixed`] 和
/// [`LineHeight::Multiple`] 用于调用方显式覆盖行距。非法值退回 `Normal`，不制造
/// 零高或负高行盒。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineHeight {
    /// 使用字体度量给出的正常行高。
    #[default]
    Normal,
    /// 固定行高（物理像素）。
    Fixed(f32),
    /// 字体行高的倍数。
    Multiple(f32),
}

impl LineHeight {
    /// 把行高策略应用到字体给出的基准行高。
    ///
    /// `font_line_height` 应为后端已经按 DPI 缩放后的物理像素值。
    pub fn resolve(self, font_line_height: f32) -> f32 {
        let base = finite_non_negative(font_line_height);
        match self {
            LineHeight::Normal => base,
            LineHeight::Fixed(px) if px.is_finite() && px > 0.0 => px,
            LineHeight::Multiple(multiple) if multiple.is_finite() && multiple > 0.0 => {
                let resolved = base * multiple;
                if resolved.is_finite() && resolved > 0.0 {
                    resolved
                } else {
                    base
                }
            }
            LineHeight::Fixed(_) | LineHeight::Multiple(_) => base,
        }
    }
}

/// 一段文本折行后的整体测量结果。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMeasurement {
    /// 所有行中最宽的可见内容宽度。
    pub width: f32,
    /// 所有行盒的总高度。
    pub height: f32,
    /// 视觉行数（空文本也算一行）。
    pub line_count: usize,
    /// 第一行基线相对文本原点的 Y 偏移。
    pub first_baseline: f32,
}

/// 一个视觉行盒。
///
/// `start`/`end` 是相对整个输入文本的 UTF-8 字节范围，并且始终落在字素簇边界；
/// 行尾显式换行符不属于行盒内容，但行尾空格可以属于前一行。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineBox {
    /// 行内容的字节起点（含）。
    pub start: usize,
    /// 行内容的字节终点（不含）。
    pub end: usize,
    /// 行盒顶部相对文本原点的 Y 偏移。
    pub top: f32,
    /// 可见内容宽度（不含行尾空白带来的推进）。
    pub width: f32,
    /// 行盒高度。
    pub height: f32,
    /// 基线相对文本原点的 Y 偏移。
    pub baseline: f32,
    /// 行内逻辑字节偏移 → 视觉 X；偏移相对本行起点，按逻辑字节升序排列。
    pub carets: Vec<TextCaret>,
    /// 已定位字形；坐标相对本行原点，`y` 相对基线。旧单元格策略没有真实
    /// 字形 id，因此这里只给出簇起点；比例策略会填入真实 shape 结果。
    pub glyphs: Vec<TextGlyph>,
    /// 本行的基础方向，供绘制阶段与排版阶段保持同一 shaping 上下文。
    pub direction: TextDirection,
    /// 按段落级 Bidi 解析后、相对本行起点的视觉 run 顺序。
    ///
    /// 旧单元格策略或无 shaped 能力的后端返回单个整行 run；比例策略会把同一
    /// 段落内的 run 切成多条，并让绘制阶段不再对整行重新执行 Bidi。
    pub runs: Vec<TextRun>,
}

/// 一段已经排好版的多行文本。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaidOutText {
    /// 按视觉顺序排列的行盒。
    pub lines: Vec<LineBox>,
    /// 整体尺寸。
    pub size: Size,
    /// 布局时使用的最大宽度；非有限或非正数表示未折行。
    pub max_width: f32,
    /// 原始输入文本的字节长度。
    pub text_len: usize,
}

impl LaidOutText {
    /// 汇总为控件布局阶段使用的紧凑测量结果。
    pub fn measurement(&self) -> TextMeasurement {
        TextMeasurement {
            width: finite_non_negative(self.size.w),
            height: finite_non_negative(self.size.h),
            line_count: self.lines.len(),
            first_baseline: self.lines.first().map_or(0.0, |line| line.baseline),
        }
    }

    /// 把整段排版导出为稳定 JSON。
    ///
    /// 该接口用于开发者诊断与跨端一致性比较：同样文本、样式、宽度、缩放与字体
    /// 文件应得到相同的行范围、行盒几何与 caret 表。字段顺序固定，`dump()`
    /// 可逐字节比较；`glyphs` 也一并导出，但跨端比较至少应锁定
    /// `lines[].start/end/top/width/height/baseline/direction/carets`。
    pub fn to_json(&self) -> Json {
        Json::obj()
            .set("schema", "y901.text-layout/1")
            .set("textLen", self.text_len)
            .set("maxWidth", self.max_width)
            .set(
                "size",
                Json::obj().set("w", self.size.w).set("h", self.size.h),
            )
            .set(
                "lines",
                Json::Arr(self.lines.iter().map(LineBox::to_json).collect()),
            )
    }
}

impl LineBox {
    /// 把单个视觉行盒导出为稳定 JSON。
    ///
    /// `carets[].offset` 相对本行起点，`glyphs[].x/y` 相对行原点与基线；
    /// 与 [`LaidOutText::to_json`] 使用同一坐标约定。
    pub fn to_json(&self) -> Json {
        Json::obj()
            .set("start", self.start)
            .set("end", self.end)
            .set("top", self.top)
            .set("width", self.width)
            .set("height", self.height)
            .set("baseline", self.baseline)
            .set("direction", direction_name(self.direction))
            .set(
                "carets",
                Json::Arr(
                    self.carets
                        .iter()
                        .map(|caret| Json::obj().set("offset", caret.offset).set("x", caret.x))
                        .collect(),
                ),
            )
            .set(
                "glyphs",
                Json::Arr(
                    self.glyphs
                        .iter()
                        .map(|glyph| {
                            Json::obj()
                                .set("offset", glyph.offset)
                                .set("face", glyph.face)
                                .set("glyph", glyph.glyph)
                                .set("x", glyph.x)
                                .set("y", glyph.y)
                        })
                        .collect(),
                ),
            )
            .set(
                "runs",
                Json::Arr(
                    self.runs
                        .iter()
                        .map(|run| {
                            Json::obj()
                                .set("start", run.range.start)
                                .set("end", run.range.end)
                                .set("direction", direction_name(run.direction))
                        })
                        .collect(),
                ),
            )
    }
}

fn direction_name(direction: TextDirection) -> &'static str {
    match direction {
        TextDirection::Auto => "auto",
        TextDirection::Ltr => "ltr",
        TextDirection::Rtl => "rtl",
    }
}

/// 一个光标位置的矩形与所在行信息。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CaretRect {
    /// 光标所在视觉行的下标。
    pub line: usize,
    /// 光标对应的全文字节偏移（已吸附到字素簇边界）。
    pub offset: usize,
    /// 光标矩形；宽度为 0，高度为所在行盒高度。
    pub rect: Rect,
    /// 光标所在行的基线 Y。
    pub baseline: f32,
}

/// 控件与文本排版之间唯一需要依赖的接口。
///
/// **偏移约定**：本 trait 中的 `cluster_index`、选区范围和行盒 `start`/`end` 都是
/// UTF-8 字节偏移，并且必须落在字素簇边界。使用字节偏移而不是簇序号，是为了与
/// [`crate::TextBuffer`] 及现有事件/编辑路径保持同一坐标系；调用方仍不得把光标
/// 放进一个簇内部。
pub trait TextLayoutEngine {
    /// 按最大宽度完成一次完整排版。
    ///
    /// `max_width` 非有限或非正数时按 [`crate::wrap`] 的语义不自动折行，只保留
    /// 显式 `\n`。
    fn layout(&self, text: &str, style: &TextStyle, max_width: f32) -> LaidOutText;

    /// 只取布局阶段需要的整体测量值。
    ///
    /// 默认实现复用 [`TextLayoutEngine::layout`]，保证"量"与"排"永远来自同一份
    /// 行盒；需要极致性能的实现可以覆盖它，但必须返回与 `layout` 完全一致的尺寸。
    fn measure(&self, text: &str, style: &TextStyle, max_width: f32) -> TextMeasurement {
        self.layout(text, style, max_width).measurement()
    }

    /// 返回逻辑字节偏移 `cluster_index` 对应的光标位置。
    ///
    /// 偏移超出文本范围时夹到最近端点；不落在字素簇边界时由实现吸附。
    fn caret_position(&self, layout: &LaidOutText, cluster_index: usize) -> CaretRect;

    /// 把布局坐标中的点映射为最近的逻辑字节偏移。
    ///
    /// `point` 以文本布局原点为 `(0, 0)`。y 超出所有行盒时夹到首行或末行，x 超出
    /// 行宽时夹到行首或行尾；bidi 行允许同一 X 对应多个逻辑偏移，实现必须选择
    /// 视觉距离最近的簇边界。
    fn cluster_at(&self, layout: &LaidOutText, point: Pos) -> usize;

    /// 返回跨行选区的高亮矩形。
    ///
    /// 每个与选区相交的视觉行至少返回一个矩形，矩形不跨行；空选区返回空列表。
    fn selection_rects(&self, layout: &LaidOutText, cluster_range: Range<usize>) -> Vec<Rect>;

    /// 返回当前样式下首行基线相对文本原点的 Y 偏移。
    fn baseline_offset(&self, style: &TextStyle) -> f32;
}

/// 控件侧的**单条文本排版缓存**。
///
/// 一次布局通常会经历 `measure → height_for_width → arrange → render`，
/// 每个阶段都需要同一份行盒。`ProportionalEngine` 自己有 LRU，但控件每次
/// 构造引擎都会得到一个新的 LRU，无法跨阶段命中；把最后一次结果保存在控件里，
/// 就能让四个阶段共享同一个 [`Arc<LaidOutText>`]。
///
/// 命中条件包含文本、影响几何的样式字段、最终宽度、DPI 缩放与字体版本。
/// 前景色/背景色/下划线不影响字形推进，因此不进键，避免主题色变化导致重排。
#[derive(Default)]
pub struct TextLayoutCache {
    entry: Option<TextLayoutCacheEntry>,
}

struct TextLayoutCacheEntry {
    text: String,
    style: LayoutStyleKey,
    width_bits: u32,
    scale_bits: u32,
    font_revision: u64,
    layout: Arc<LaidOutText>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutStyleKey {
    size_bits: Option<u32>,
    bold: bool,
    italic: bool,
}

impl LayoutStyleKey {
    fn from_style(style: &TextStyle) -> Self {
        Self {
            size_bits: style.size.map(f32::to_bits),
            bold: style.bold,
            italic: style.italic,
        }
    }
}

impl TextLayoutCache {
    /// 新建空缓存。
    pub const fn new() -> Self {
        Self { entry: None }
    }

    /// 清空缓存；文本、样式或字体变化后调用。
    pub fn clear(&mut self) {
        self.entry = None;
    }

    /// 当前缓存项数（0 或 1，供开发者诊断）。
    pub fn len(&self) -> usize {
        usize::from(self.entry.is_some())
    }

    /// 缓存是否为空。
    pub fn is_empty(&self) -> bool {
        self.entry.is_none()
    }

    /// 返回给定文本/样式/宽度下的共享排版结果。
    ///
    /// `max_width` 非有限或非正数表示不自动折行，只保留显式换行；这与
    /// [`TextLayoutEngine::layout`] 及 [`crate::wrap`] 的语义一致。
    pub fn layout_shared<M: TextMetrics + ?Sized>(
        &mut self,
        metrics: &M,
        text: &str,
        style: &TextStyle,
        max_width: f32,
    ) -> Arc<LaidOutText> {
        let width = normalized_width(max_width);
        let style_key = LayoutStyleKey::from_style(style);
        let scale_bits = metrics.scale().to_bits();
        let font_revision = metrics.font_revision();
        if let Some(entry) = &self.entry {
            if entry.text == text
                && entry.style == style_key
                && entry.width_bits == width.to_bits()
                && entry.scale_bits == scale_bits
                && entry.font_revision == font_revision
            {
                return Arc::clone(&entry.layout);
            }
        }

        let engine = ProportionalEngine::new(metrics);
        let layout = engine.layout_shared(text, style, width);
        self.entry = Some(TextLayoutCacheEntry {
            text: text.to_string(),
            style: style_key,
            width_bits: width.to_bits(),
            scale_bits,
            font_revision,
            layout: Arc::clone(&layout),
        });
        layout
    }
}

fn normalized_width(width: f32) -> f32 {
    if width.is_finite() && width > 0.0 {
        width
    } else {
        0.0
    }
}

/// 单元格网格兼容策略。
///
/// 它包装任意现有 [`TextMetrics`](crate::TextMetrics) 实现，继续使用现有
/// `wrap`、逐行 `measure_text`、`caret_x` 与 `line_height` 语义，但把这些信息
/// 暴露成完整行盒。默认行高策略为 [`LineHeight::Normal`]，因此与原
/// `TextMetrics::measure_with` 的尺寸逐像素一致。
pub struct CellGridEngine<'a, M: TextMetrics + ?Sized> {
    metrics: &'a M,
    line_height: LineHeight,
}

impl<'a, M: TextMetrics + ?Sized> CellGridEngine<'a, M> {
    /// 用现有度量实现构造单元格布局策略。
    pub fn new(metrics: &'a M) -> Self {
        Self {
            metrics,
            line_height: LineHeight::Normal,
        }
    }

    /// 设置行高策略（构建器风格）。
    pub fn with_line_height(mut self, line_height: LineHeight) -> Self {
        self.line_height = line_height;
        self
    }

    /// 当前行高策略。
    pub fn line_height(&self) -> LineHeight {
        self.line_height
    }

    /// 被包装的原始度量实现。
    pub fn metrics(&self) -> &M {
        self.metrics
    }

    fn resolved_line_height(&self, style: &TextStyle) -> f32 {
        self.line_height.resolve(self.metrics.line_height(style))
    }

    fn resolved_baseline(&self, style: &TextStyle) -> f32 {
        finite_non_negative(self.metrics.baseline_offset(style))
    }
}

impl<M: TextMetrics + ?Sized> TextLayoutEngine for CellGridEngine<'_, M> {
    fn layout(&self, text: &str, style: &TextStyle, max_width: f32) -> LaidOutText {
        let wrapped = crate::wrap(text, max_width, |candidate| {
            finite_non_negative(self.metrics.measure_text(candidate, style).w)
        });
        let ranges = line_ranges(text, &wrapped);
        let line_height = self.resolved_line_height(style);
        let baseline_offset = self.resolved_baseline(style);
        let mut lines = Vec::with_capacity(ranges.len());
        let mut width = 0.0f32;

        for (index, (wrapped_line, range)) in wrapped.iter().zip(ranges).enumerate() {
            let line_width =
                finite_non_negative(self.metrics.measure_text(&wrapped_line.text, style).w);
            width = width.max(line_width);
            let top = index as f32 * line_height;
            let carets = line_carets(self.metrics, text, range.clone(), style);
            let glyphs = carets
                .iter()
                .map(|caret| TextGlyph {
                    offset: caret.offset,
                    face: 0,
                    glyph: 0,
                    x: caret.x,
                    y: 0.0,
                })
                .collect();
            lines.push(LineBox {
                start: range.start,
                end: range.end,
                top,
                width: line_width,
                height: line_height,
                baseline: top + baseline_offset,
                carets,
                glyphs,
                direction: TextDirection::Auto,
                runs: vec![TextRun {
                    range: 0..range.end.saturating_sub(range.start),
                    direction: TextDirection::Auto,
                }],
            });
        }

        LaidOutText {
            size: Size::new(width, line_height * lines.len() as f32),
            lines,
            max_width,
            text_len: text.len(),
        }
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
        let x = caret_x_in_line(line, offset);
        CaretRect {
            line: line_index,
            offset: line.start + nearest_cluster_offset(line, offset - line.start).0,
            rect: Rect::new(x, line.top, 0.0, line.height),
            baseline: line.baseline,
        }
    }

    fn cluster_at(&self, layout: &LaidOutText, point: Pos) -> usize {
        if layout.lines.is_empty() {
            return 0;
        }
        let y = finite_non_negative(point.y);
        let line_index = layout
            .lines
            .partition_point(|line| y >= line.top + line.height)
            .min(layout.lines.len() - 1);
        let line = &layout.lines[line_index];
        let x = finite_non_negative(point.x);
        let local = nearest_caret_by_x(line, x);
        (line.start + local).min(layout.text_len)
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
            if selected_start < selected_end {
                let x0 = caret_x_in_line(line, selected_start);
                let x1 = caret_x_in_line(line, selected_end);
                rects.push(Rect::new(
                    x0.min(x1),
                    line.top,
                    (x1 - x0).abs(),
                    line.height,
                ));
            } else if start <= line.end && end > line.start {
                let x = caret_x_in_line(line, selected_start);
                rects.push(Rect::new(x, line.top, 0.0, line.height));
            }
        }
        rects
    }

    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        self.resolved_baseline(style)
    }
}

fn line_ranges(text: &str, wrapped: &[crate::wrap::WrappedLine]) -> Vec<Range<usize>> {
    let mut ranges = Vec::with_capacity(wrapped.len());
    for (index, line) in wrapped.iter().enumerate() {
        let start = line.start.min(text.len());
        let next_start = wrapped
            .get(index + 1)
            .map_or(text.len(), |next| next.start.min(text.len()));
        let end = trim_line_ending(text, start, next_start);
        ranges.push(start..end);
    }
    if ranges.is_empty() {
        ranges.push(0..text.len());
    }
    ranges
}

fn trim_line_ending(text: &str, start: usize, end: usize) -> usize {
    let end = end.clamp(start, text.len());
    let Some((offset, ch)) = text[start..end].char_indices().next_back() else {
        return end;
    };
    if !crate::wrap::is_paragraph_separator(ch) {
        return end;
    }
    let mut content_end = start + offset;
    if ch == '\n' && text[start..content_end].ends_with('\r') {
        content_end -= 1;
    }
    content_end
}

fn line_carets<M: TextMetrics + ?Sized>(
    metrics: &M,
    text: &str,
    range: Range<usize>,
    style: &TextStyle,
) -> Vec<TextCaret> {
    let line = &text[range.clone()];
    if line.is_empty() {
        return vec![TextCaret { offset: 0, x: 0.0 }];
    }

    if let Some(shape) = metrics.shaped_line(line, style) {
        let mut carets = shape.carets;
        carets.sort_by_key(|caret| caret.offset);
        if carets.first().is_none_or(|caret| caret.offset != 0) {
            carets.insert(0, TextCaret { offset: 0, x: 0.0 });
        }
        if carets.last().is_none_or(|caret| caret.offset != line.len()) {
            let x = metrics.caret_x(line, line.len(), style);
            carets.push(TextCaret {
                offset: line.len(),
                x: finite_non_negative(x),
            });
        }
        for caret in &mut carets {
            caret.x = finite_non_negative(caret.x);
        }
        return carets;
    }

    crate::cluster::cluster_boundaries(line)
        .into_iter()
        .map(|offset| TextCaret {
            offset,
            x: finite_non_negative(metrics.caret_x(line, offset, style)),
        })
        .collect()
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

fn caret_x_in_line(line: &LineBox, global_offset: usize) -> f32 {
    let local = global_offset
        .saturating_sub(line.start)
        .min(line.end.saturating_sub(line.start));
    nearest_cluster_offset(line, local).1
}

fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::TextMetrics;

    struct Mono {
        cell_w: f32,
        line_h: f32,
        baseline: f32,
    }

    impl TextMetrics for Mono {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * self.cell_w, self.line_h)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            self.line_h
        }

        fn baseline_offset(&self, _style: &TextStyle) -> f32 {
            self.baseline
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn mono() -> Mono {
        Mono {
            cell_w: 10.0,
            line_h: 16.0,
            baseline: 12.0,
        }
    }

    #[test]
    fn normal_layout_matches_existing_measure_with_exactly() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        for text in ["", "hello", "aaaaa bbbbb ccccc", "ab\ncd", "中文折行测试"] {
            for width in [0.0, 35.0, 60.0, 200.0] {
                let old = metrics.measure_with(text, &style, width);
                let measured = engine.measure(text, &style, width);
                assert_eq!(
                    measured.width, old.w,
                    "text={text:?} width={width} width mismatch"
                );
                assert_eq!(
                    measured.height, old.h,
                    "text={text:?} width={width} height mismatch"
                );
                assert_eq!(engine.layout(text, &style, width).size, old);
            }
        }
    }

    #[test]
    fn line_ranges_are_cluster_boundaries_and_keep_spaces_on_the_previous_line() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let text = "aaaaa bbbbb\n中文";
        let layout = engine.layout(text, &style, 60.0);

        for line in &layout.lines {
            assert!(text.is_char_boundary(line.start));
            assert!(text.is_char_boundary(line.end));
            assert!(line.start <= line.end);
        }
        assert_eq!(&text[layout.lines[0].start..layout.lines[0].end], "aaaaa ");
        assert_eq!(
            &text[layout.lines.last().unwrap().start..layout.lines.last().unwrap().end],
            "中文"
        );
    }

    #[test]
    fn caret_and_hit_test_round_trip_on_every_line() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let text = "ab\ncd e";
        let layout = engine.layout(text, &style, 35.0);

        for line in &layout.lines {
            for caret in &line.carets {
                let offset = line.start + caret.offset;
                let caret_rect = engine.caret_position(&layout, offset);
                assert_eq!(caret_rect.offset, offset);
                let hit =
                    engine.cluster_at(&layout, Pos::new(caret.x, line.top + line.height * 0.5));
                assert_eq!(hit, offset, "line={line:?} caret={caret:?}");
            }
        }
    }

    #[test]
    fn caret_at_a_soft_wrap_boundary_uses_the_next_line() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let layout = engine.layout("aaaaa bbbbb", &style, 60.0);
        assert_eq!(layout.lines.len(), 2);

        let boundary = layout.lines[1].start;
        let caret = engine.caret_position(&layout, boundary);
        assert_eq!(caret.line, 1);
        assert_eq!(caret.offset, boundary);
        assert_eq!(caret.rect.x, 0.0);
    }

    #[test]
    fn selection_spans_three_lines_with_one_rect_each() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let text = "one\ntwo\nthree";
        let layout = engine.layout(text, &style, 200.0);

        let rects = engine.selection_rects(&layout, 1..9);
        assert_eq!(rects.len(), 3);
        for (index, rect) in rects.iter().enumerate() {
            assert_eq!(rect.y, index as f32 * 16.0);
            assert_eq!(rect.h, 16.0);
            assert!(rect.w > 0.0);
        }
    }

    #[test]
    fn selecting_only_a_newline_keeps_a_zero_width_line_rect() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let text = "a\nb";
        let layout = engine.layout(text, &style, 200.0);

        let rects = engine.selection_rects(&layout, 1..2);
        assert_eq!(rects.len(), 1, "只选中换行符也必须可见");
        assert_eq!(rects[0].w, 0.0);
        assert_eq!(rects[0].h, 16.0);
        assert_eq!(rects[0].y, 0.0);
    }

    #[test]
    fn line_height_policies_and_baseline_are_exposed() {
        let metrics = mono();
        let style = TextStyle::default();
        let text = "a\nb";

        let fixed = CellGridEngine::new(&metrics).with_line_height(LineHeight::Fixed(24.0));
        assert_eq!(fixed.layout(text, &style, 200.0).size.h, 48.0);
        assert_eq!(fixed.measure(text, &style, 200.0).first_baseline, 12.0);

        let multiple = CellGridEngine::new(&metrics).with_line_height(LineHeight::Multiple(2.0));
        assert_eq!(multiple.layout(text, &style, 200.0).size.h, 64.0);
        assert_eq!(multiple.baseline_offset(&style), 12.0);
    }

    #[test]
    fn empty_text_still_has_one_caret_stop() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let layout = engine.layout("", &style, 100.0);

        assert_eq!(layout.lines.len(), 1);
        assert_eq!(
            layout.lines[0].carets,
            vec![TextCaret { offset: 0, x: 0.0 }]
        );
        assert_eq!(engine.caret_position(&layout, 0).offset, 0);
        assert_eq!(engine.cluster_at(&layout, Pos::new(50.0, 50.0)), 0);
    }

    #[test]
    fn shared_cache_hits_across_color_changes_and_invalidates_on_width() {
        use std::cell::Cell;

        use crate::color::Color;
        use crate::widget::ShapedLineLayout;

        struct Shaped {
            calls: Cell<usize>,
        }

        impl TextMetrics for Shaped {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 90.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                self.calls.set(self.calls.get() + 1);
                let width = text.chars().count() as f32 * 7.0;
                Some(ShapedLineLayout {
                    width,
                    carets: vec![
                        TextCaret { offset: 0, x: 0.0 },
                        TextCaret {
                            offset: text.len(),
                            x: width,
                        },
                    ],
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

        let metrics = Shaped {
            calls: Cell::new(0),
        };
        let mut cache = TextLayoutCache::new();
        let white = TextStyle::fg(Color::WHITE);
        let red = TextStyle::fg(Color::rgba(1.0, 0.0, 0.0, 1.0));

        let first = cache.layout_shared(&metrics, "hello", &white, 0.0);
        let calls = metrics.calls.get();
        assert!(calls > 0);

        let second = cache.layout_shared(&metrics, "hello", &red, 0.0);
        assert!(Arc::ptr_eq(&first, &second), "颜色不影响几何，必须命中");
        assert_eq!(metrics.calls.get(), calls, "命中不得重新 shape");

        let wrapped = cache.layout_shared(&metrics, "hello", &red, 30.0);
        assert!(!Arc::ptr_eq(&second, &wrapped), "宽度变化必须失效");
        assert!(metrics.calls.get() > calls);
        assert_eq!(cache.len(), 1, "单条缓存只保留最后一次结果");
    }

    #[test]
    fn layout_json_is_stable_and_exports_line_geometry_and_carets() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();
        let layout = engine.layout("ab\ncd", &style, 100.0);

        let first = layout.to_json().dump();
        let second = layout.to_json().dump();
        assert_eq!(first, second, "同样的行盒必须导出同样的字节");

        let parsed = crate::json::Json::parse(&first).expect("layout JSON must parse");
        assert_eq!(
            parsed.get("schema").and_then(crate::json::Json::as_str),
            Some("y901.text-layout/1")
        );
        assert_eq!(
            parsed.get("textLen").and_then(crate::json::Json::as_f64),
            Some(5.0)
        );
        let Some(crate::json::Json::Arr(lines)) = parsed.get("lines") else {
            panic!("lines 必须是数组");
        };
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0].get("start").and_then(crate::json::Json::as_f64),
            Some(0.0)
        );
        assert_eq!(
            lines[0].get("end").and_then(crate::json::Json::as_f64),
            Some(2.0)
        );
        assert_eq!(
            lines[0].get("baseline").and_then(crate::json::Json::as_f64),
            Some(12.0)
        );
        assert_eq!(
            lines[0]
                .get("direction")
                .and_then(crate::json::Json::as_str),
            Some("auto")
        );
        let Some(crate::json::Json::Arr(carets)) = lines[0].get("carets") else {
            panic!("carets 必须是数组");
        };
        assert_eq!(carets.len(), 3, "两个字符加行尾共三个 caret");
        assert_eq!(
            carets[2].get("offset").and_then(crate::json::Json::as_f64),
            Some(2.0)
        );
        assert_eq!(
            carets[2].get("x").and_then(crate::json::Json::as_f64),
            Some(20.0)
        );
    }
}
