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
use crate::typography::{FontGeneration, TypographyMetrics, TypographyStyle, TypographyStyleKey};
use crate::widget::{TextCaret, TextDirection, TextGlyph, TextMetrics, TextRun};
use crate::wrap::WrapMode;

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

/// 行盒几何模式。
///
/// [`Legacy`](Self::Legacy) 保持既有行为：所有行使用同一解析行高，
/// `LineBox::height == LineAdvance`，`LaidOutText::size.h` 是行数乘行高。
/// [`Typography`](Self::Typography) 是 T1 新增的显式 opt-in 路径：
/// 行盒高度由字体度量决定，`Fixed` 只控制行推进，允许相邻行盒重叠。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LineBoxGeometry {
    /// 旧单元格兼容语义（默认）。
    #[default]
    Legacy,
    /// T1 Typography 几何契约：自然行盒 + 独立行推进。
    Typography,
}

/// 控件级文本排版选项（对齐、首行缩进、段间距）。
///
/// 这些选项直接映射到 [`ProportionalEngine`] 的同名能力；默认值保持历史行为
/// （左对齐、无缩进、无段间距）。缓存键包含全部字段，切换选项会正确 miss。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextLayoutOptions {
    /// 行内水平对齐。
    pub align: TextAlign,
    /// 每个段落首行的左缩进（逻辑像素，负数/非有限按 0）。
    pub first_line_indent: f32,
    /// 段与段之间的额外垂直间距（逻辑像素，负数/非有限按 0）。
    pub paragraph_spacing: f32,
    /// 段落基础方向；`Auto` 按 Unicode Bidi P2/P3 逐段判定（默认）。
    pub direction: TextDirection,
    /// 自动折行策略；默认 [`WrapMode::Word`]。
    pub wrap_mode: WrapMode,
}

impl TextLayoutOptions {
    /// 默认选项：左对齐、无缩进、无段间距。
    pub const fn new() -> Self {
        Self {
            align: TextAlign::Left,
            first_line_indent: 0.0,
            paragraph_spacing: 0.0,
            direction: TextDirection::Auto,
            wrap_mode: WrapMode::Word,
        }
    }

    /// 是否全部为默认值（用于跳过缓存键扩展）。
    pub fn is_default(&self) -> bool {
        *self == Self::new()
    }

    fn cache_key(&self) -> TextLayoutOptionsKey {
        TextLayoutOptionsKey {
            align: match self.align {
                TextAlign::Left => 0,
                TextAlign::Center => 1,
                TextAlign::Right => 2,
                TextAlign::Justify => 3,
            },
            first_line_indent: self.first_line_indent.to_bits(),
            paragraph_spacing: self.paragraph_spacing.to_bits(),
            direction: match self.direction {
                TextDirection::Auto => 0,
                TextDirection::Ltr => 1,
                TextDirection::Rtl => 2,
            },
            wrap_mode: match self.wrap_mode {
                WrapMode::Word => 0,
                WrapMode::Character => 1,
                WrapMode::NoWrap => 2,
            },
        }
    }
}

/// [`TextLayoutOptions`] 的整数缓存键（避免 `f32` 不能 `Eq` 的问题）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TextLayoutOptionsKey {
    align: u8,
    first_line_indent: u32,
    paragraph_spacing: u32,
    direction: u8,
    wrap_mode: u8,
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

/// 文本行在可用宽度内的水平对齐方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextAlign {
    /// 靠左（保持历史原点语义）。
    #[default]
    Left,
    /// 居中；需要有限的正可用宽度。
    Center,
    /// 靠右；需要有限的正可用宽度。
    Right,
    /// 两端对齐；软换行行分配剩余空间，段落末行按左对齐处理。
    Justify,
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

pub(crate) fn laid_out_text_retained_bytes(layout: &LaidOutText) -> usize {
    let mut bytes = std::mem::size_of::<LaidOutText>().saturating_add(
        layout
            .lines
            .capacity()
            .saturating_mul(std::mem::size_of::<LineBox>()),
    );
    for line in &layout.lines {
        bytes = bytes.saturating_add(
            line.carets
                .capacity()
                .saturating_mul(std::mem::size_of::<TextCaret>()),
        );
        bytes = bytes.saturating_add(
            line.glyphs
                .capacity()
                .saturating_mul(std::mem::size_of::<TextGlyph>()),
        );
        bytes = bytes.saturating_add(
            line.runs
                .capacity()
                .saturating_mul(std::mem::size_of::<TextRun>()),
        );
    }
    bytes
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

    /// 相邻行之间的推进距离：`next.top - current.top`。
    ///
    /// 最后一行没有下一行，越界与末行都返回 `None`。不得用
    /// `size.h - line.top` 代替：在 Typography 模式下最后一行可能因
    /// `Fixed` 小于自然行高而与上一行重叠，剩余布局高度不是 LineAdvance。
    pub fn line_advance(&self, index: usize) -> Option<f32> {
        let current = self.lines.get(index)?;
        let next = self.lines.get(index + 1)?;
        let advance = next.top - current.top;
        advance.is_finite().then_some(advance)
    }

    /// 行盒底边：`line.top + line.height`。
    ///
    /// 最后一行的 layout extent 通过本方法与 [`LaidOutText::size`] 表达。
    pub fn line_bottom(&self, index: usize) -> Option<f32> {
        let line = self.lines.get(index)?;
        let bottom = line.top + line.height;
        bottom.is_finite().then_some(bottom)
    }

    /// 单行的 layout bounds：`x ∈ [content_left, content_left + width]`，
    /// `y ∈ [top, top + height]`。
    ///
    /// 这是行盒范围，不是 glyph ink bounds。
    pub fn line_layout_bounds(&self, index: usize) -> Option<Rect> {
        let line = self.lines.get(index)?;
        Some(Rect::new(
            line.content_left(),
            line.top,
            finite_non_negative(line.width),
            finite_non_negative(line.height),
        ))
    }

    /// 所有行 layout bounds 的包围盒。
    pub fn layout_bounds(&self) -> Option<Rect> {
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(index, _)| self.line_layout_bounds(index))
            .reduce(|left, right| left.union(right))
    }

    /// 单行墨迹外框。
    ///
    /// `glyph_bounds` 接收每个已定位字形，返回其墨迹矩形：**x 相对行左边缘、
    /// y 相对基线向下**（与 [`TextGlyph`] 的坐标约定一致），由真实 rasterizer
    /// 的 bearing / width / height 计算。只要任一可见字形没有可用 bbox
    /// （包括旧单元格路径没有真实字形），结果会并入保守的整行 layout bounds，
    /// 避免把下伸字、重音或 emoji 墨迹裁掉。
    ///
    /// [`FontMetrics`](crate::FontMetrics) 只是名义度量，不等同于本方法计算的
    /// glyph ink bounds。
    pub fn line_ink_bounds(
        &self,
        index: usize,
        mut glyph_bounds: impl FnMut(&TextGlyph) -> Option<Rect>,
    ) -> Option<Rect> {
        let line = self.lines.get(index)?;
        let fallback = self.line_layout_bounds(index)?;
        let mut all_glyphs_have_bounds = !line.glyphs.is_empty();
        let mut union: Option<Rect> = None;
        for glyph in &line.glyphs {
            let Some(local) = glyph_bounds(glyph) else {
                all_glyphs_have_bounds = false;
                continue;
            };
            if !local.x.is_finite()
                || !local.y.is_finite()
                || !local.w.is_finite()
                || !local.h.is_finite()
            {
                all_glyphs_have_bounds = false;
                continue;
            }
            let absolute = Rect::new(local.x, line.baseline + local.y, local.w, local.h);
            union = Some(match union {
                Some(current) => current.union(absolute),
                None => absolute,
            });
        }
        if !all_glyphs_have_bounds {
            union = Some(match union {
                Some(current) => current.union(fallback),
                None => fallback,
            });
        }
        union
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
    /// 行内容在自身坐标系里的最左 X。
    ///
    /// 默认对齐返回 `0`；居中/右对齐时比例排版引擎会把 caret 与 glyph 的 X
    /// 一起平移，因此无需添加字段即可恢复实际绘制起点。
    pub fn content_left(&self) -> f32 {
        let mut left = f32::INFINITY;
        for caret in &self.carets {
            if caret.x.is_finite() {
                left = left.min(caret.x);
            }
        }
        for glyph in &self.glyphs {
            if glyph.x.is_finite() {
                left = left.min(glyph.x);
            }
        }
        if left.is_finite() {
            left
        } else {
            0.0
        }
    }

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
    /// `max_width` 非有限或非正数时按 [`crate::wrap()`] 的语义不自动折行，只保留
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

    /// 返回实际绘制 selection 时使用的互不重叠矩形并集。
    ///
    /// [`TextLayoutEngine::selection_rects`] 保持每行一个完整 LineBox 的兼容语义；
    /// 在 Typography 模式下相邻 LineBox 允许重叠，逐矩形直接绘制会让半透明
    /// selection 在重叠区重复 alpha blend。本方法的默认实现把 selection 矩形
    /// 分解为非重叠矩形（几何并集不变），保证每个区域只合成一次。
    ///
    /// 不得用 LineAdvance、baseline 中点或相邻行 top 裁剪选区；这会把 baseline
    /// 以下或重叠区的合法 selection 区域裁掉。
    fn selection_paint_rects(
        &self,
        layout: &LaidOutText,
        cluster_range: Range<usize>,
    ) -> Vec<Rect> {
        union_paint_rects(self.selection_rects(layout, cluster_range))
    }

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
/// 命中条件包含文本、影响几何的样式字段、最终宽度、DPI 缩放与字体 generation。
/// 前景色/背景色/下划线不影响字形推进，因此不进键，避免主题色变化导致重排。
#[derive(Default)]
pub struct TextLayoutCache {
    entry: Option<TextLayoutCacheEntry>,
}

/// 单个控件缓存项允许保留的估算字节数上限。
///
/// 超限布局仍会正常返回并可用于本次布局/绘制，但不会替换既有缓存项，
/// 后续调用需重新计算。该预算覆盖输入文本、样式键与 `LaidOutText` 的
/// 容器容量，不包含分配器元数据。
const TEXT_LAYOUT_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;

struct TextLayoutCacheEntry {
    text: String,
    style: LayoutStyleKey,
    typography: Option<TypographyStyleKey>,
    options: Option<TextLayoutOptionsKey>,
    width_bits: u32,
    scale_bits: u32,
    font_generation: FontGeneration,
    layout: Arc<LaidOutText>,
}

impl TextLayoutCacheEntry {
    fn retained_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(self.text.capacity())
            .saturating_add(laid_out_text_retained_bytes(&self.layout));
        if let Some(typography) = &self.typography {
            bytes = bytes.saturating_add(typography.retained_bytes());
        }
        bytes
    }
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

    fn store_entry_with_budget(&mut self, entry: TextLayoutCacheEntry, max_bytes: usize) {
        if entry.retained_bytes() <= max_bytes {
            self.entry = Some(entry);
        }
    }

    /// 返回给定文本/样式/宽度下的共享排版结果。
    ///
    /// `max_width` 非有限或非正数表示不自动折行，只保留显式换行；这与
    /// [`TextLayoutEngine::layout`] 及 [`crate::wrap()`] 的语义一致。
    pub fn layout_shared<M: TextMetrics + ?Sized>(
        &mut self,
        metrics: &M,
        text: &str,
        style: &TextStyle,
        max_width: f32,
    ) -> Arc<LaidOutText> {
        self.layout_shared_inner(
            metrics,
            text,
            style,
            None,
            TextLayoutOptions::new(),
            max_width,
        )
    }

    /// 返回带控件级排版选项的共享结果。
    ///
    /// 与 [`TextLayoutCache::layout_shared`] 的差别只有对齐/缩进/段间距：
    /// 选项全为默认值时的输出与旧接口逐像素一致。
    pub fn layout_shared_with_options<M: TextMetrics + ?Sized>(
        &mut self,
        metrics: &M,
        text: &str,
        style: &TextStyle,
        options: TextLayoutOptions,
        max_width: f32,
    ) -> Arc<LaidOutText> {
        self.layout_shared_inner(metrics, text, style, None, options, max_width)
    }

    /// 返回 Typography 样式下的共享排版结果。
    ///
    /// 与 [`TextLayoutCache::layout_shared`] 的区别：
    /// - 缓存键包含 [`TypographyStyle`] 的 family / weight / style / fallback /
    ///   line-height 身份，因此 widget 只改 weight/style 也会正确 miss；
    /// - 使用 T1 的 Typography 行盒几何（自然行盒 + 独立 LineAdvance）。
    ///
    /// 旧控件继续使用 `layout_shared(&TextStyle)`；本方法不改变任何既有像素基线。
    pub fn layout_shared_typography<M: TextMetrics + ?Sized>(
        &mut self,
        metrics: &M,
        text: &str,
        style: &TypographyStyle,
        max_width: f32,
    ) -> Arc<LaidOutText> {
        self.layout_shared_typography_with_options(
            metrics,
            text,
            style,
            TextLayoutOptions::new(),
            max_width,
        )
    }

    /// 返回带控件级排版选项的 Typography 样式共享排版结果。
    ///
    /// 度量、shaping、光标与行度量都通过 [`TypographyMetrics`] 绑定到同一个
    /// [`TypographyStyle`]；支持 styled 路径的后端会按 family / weight / style /
    /// fallback / language 解析实际候选与 shaping 语言。未覆盖 styled hooks 的
    /// 后端按旧 `legacy_text_style()` 路径工作，输出与
    /// [`TextLayoutCache::layout_shared_with_options`] 一致。
    pub fn layout_shared_typography_with_options<M: TextMetrics + ?Sized>(
        &mut self,
        metrics: &M,
        text: &str,
        style: &TypographyStyle,
        options: TextLayoutOptions,
        max_width: f32,
    ) -> Arc<LaidOutText> {
        let legacy_style = style.legacy_text_style();
        let styled = TypographyMetrics::new(metrics, style);
        self.layout_shared_inner(
            &styled,
            text,
            &legacy_style,
            Some(style),
            options,
            max_width,
        )
    }

    fn layout_shared_inner<M: TextMetrics + ?Sized>(
        &mut self,
        metrics: &M,
        text: &str,
        style: &TextStyle,
        typography_style: Option<&TypographyStyle>,
        options: TextLayoutOptions,
        max_width: f32,
    ) -> Arc<LaidOutText> {
        let width = normalized_width(max_width);
        let style_key = LayoutStyleKey::from_style(style);
        let typography_key = typography_style.map(TypographyStyle::cache_key);
        let options_key = (!options.is_default()).then(|| options.cache_key());
        let scale_bits = metrics.scale().to_bits();
        let font_generation = metrics.font_generation();
        if let Some(entry) = &self.entry {
            if entry.text == text
                && entry.style == style_key
                && entry.typography.as_ref() == typography_key.as_ref()
                && entry.options == options_key
                && entry.width_bits == width.to_bits()
                && entry.scale_bits == scale_bits
                && entry.font_generation == font_generation
            {
                return Arc::clone(&entry.layout);
            }
        }

        let mut engine = ProportionalEngine::new(metrics);
        if let Some(typography) = typography_style {
            engine = engine
                .with_line_height(typography.line_height())
                .with_typography_geometry();
        }
        if !options.is_default() {
            engine = engine
                .with_align(options.align)
                .with_first_line_indent(options.first_line_indent)
                .with_paragraph_spacing(options.paragraph_spacing)
                .with_direction(options.direction)
                .with_wrap_mode(options.wrap_mode);
        }
        let layout = engine.layout_shared(text, style, width);
        let entry = TextLayoutCacheEntry {
            text: text.to_string(),
            style: style_key,
            typography: typography_key,
            options: options_key,
            width_bits: width.to_bits(),
            scale_bits,
            font_generation,
            layout: Arc::clone(&layout),
        };
        self.store_entry_with_budget(entry, TEXT_LAYOUT_CACHE_MAX_BYTES);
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
/// 它包装任意现有 [`TextMetrics`] 实现，继续使用现有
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
            offset: line.start + nearest_cluster_offset(line, offset.saturating_sub(line.start)).0,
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

/// 选择 y 坐标对应的视觉行。
///
/// 规则（T1 Typography 几何契约）：
/// 1. 找出包含 y 的所有 LineBox（`top <= y < top + height`，零高行仅在
///    `y == top` 时算包含）；
/// 2. 只有一个时选择该行；
/// 3. 多个重叠时选择 baseline 距离最小的行；
/// 4. 平局选择较小行号；
/// 5. 不在任何行盒内时选择垂直距离最近的行盒；
/// 6. 再按 baseline 距离、行号打破平局。
///
/// 该方法与 selection 绘制使用同一份 LineBox 几何，但不要求与 selection
/// 的并集分区规则相同。
pub(crate) fn line_index_at_y(lines: &[LineBox], y: f32) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let y = if y.is_finite() { y } else { 0.0 };
    let mut contained: Option<usize> = None;
    let mut contained_key: Option<(f32, usize)> = None;
    let mut nearest: Option<usize> = None;
    let mut nearest_key: Option<(f32, f32, usize)> = None;

    for (index, line) in lines.iter().enumerate() {
        let top = if line.top.is_finite() { line.top } else { 0.0 };
        let height = if line.height.is_finite() {
            line.height.max(0.0)
        } else {
            0.0
        };
        let bottom = top + height;
        let baseline = if line.baseline.is_finite() {
            line.baseline
        } else {
            top
        };
        let baseline_distance = (y - baseline).abs();
        let contains = if height > 0.0 {
            y >= top && y < bottom
        } else {
            y == top
        };
        if contains {
            let key = (baseline_distance, index);
            if contained_key.is_none_or(|current| key < current) {
                contained = Some(index);
                contained_key = Some(key);
            }
        }
        let vertical_distance = if y < top {
            top - y
        } else if y > bottom {
            y - bottom
        } else {
            0.0
        };
        let key = (vertical_distance, baseline_distance, index);
        if nearest_key.is_none_or(|current| key < current) {
            nearest = Some(index);
            nearest_key = Some(key);
        }
    }

    contained.or(nearest)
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

/// 以布局坐标定义的矩形选区（两角）。
///
/// 这是矩形选区的**纯几何基础模型**：不绑定具体控件，也不直接持有文本。
/// `anchor` 是开始拖拽的角，`focus` 是当前指针所在的角，顺序任意；所有查询
/// 都会先规范化成轴对齐矩形。实际编辑调用方用 [`rectangular_selection_ranges`]
/// 取得各行对应的字节区间，再交给 `TextBuffer` 或自己的多选区编辑器。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectangularSelection {
    /// 起点角（布局坐标）。
    pub anchor: Pos,
    /// 终点角（布局坐标）。
    pub focus: Pos,
}

impl RectangularSelection {
    /// 用两个布局坐标角构造矩形选区。
    pub const fn new(anchor: Pos, focus: Pos) -> Self {
        Self { anchor, focus }
    }

    /// 规范化后的轴对齐矩形（非有限坐标按 `0` 处理）。
    pub fn bounds(self) -> Rect {
        let ax = if self.anchor.x.is_finite() {
            self.anchor.x
        } else {
            0.0
        };
        let ay = if self.anchor.y.is_finite() {
            self.anchor.y
        } else {
            0.0
        };
        let fx = if self.focus.x.is_finite() {
            self.focus.x
        } else {
            0.0
        };
        let fy = if self.focus.y.is_finite() {
            self.focus.y
        } else {
            0.0
        };
        let x = ax.min(fx);
        let y = ay.min(fy);
        Rect::new(x, y, (ax - fx).abs(), (ay - fy).abs())
    }
}

/// 矩形选区与各行盒相交的可见矩形。
///
/// 每个与选区纵向带相交的行盒至多产生一个矩形；矩形被裁剪到该行盒的
/// `x ∈ [content_left, content_left + width]` 范围（居中/右对齐行会平移，
/// 不能假设从 `0` 开始），因此不会凭空覆盖行外区域。空选区返回空列表。
pub fn rectangular_selection_rects(
    layout: &LaidOutText,
    selection: RectangularSelection,
) -> Vec<Rect> {
    let bounds = selection.bounds();
    if bounds.h <= 0.0 || bounds.w <= 0.0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in &layout.lines {
        let top = line.top;
        let bottom = line.top + line.height;
        let y0 = bounds.y.max(top);
        let y1 = bounds.bottom().min(bottom);
        if y1 <= y0 {
            continue;
        }
        let left = line.content_left();
        let x0 = bounds.x.max(left);
        let x1 = bounds.right().min(left + finite_non_negative(line.width));
        if x1 <= x0 {
            continue;
        }
        out.push(Rect::new(x0, y0, x1 - x0, y1 - y0));
    }
    out
}

/// 矩形选区覆盖到的原文 UTF-8 字节区间（按逻辑顺序、彼此不重叠）。
///
/// 以行盒的 caret 停靠点为准：一个簇的视觉跨度与矩形横向带正相交即视为
/// 选中，跨度等于整簇，绝不切开字素簇。caret 列表不假定已经按逻辑偏移排序
/// （混合 bidi 行可能由调用方按视觉顺序提供）；先按逻辑偏移稳定排序再去重，
/// 每对相邻逻辑边界给出该簇的视觉跨度（`min..max`，兼容 RTL 递减 X）。
/// 混合 bidi 行可能产生多个不连续区间；这些区间按逻辑字节升序返回，调用方
/// 可逐个替换或高亮。
pub fn rectangular_selection_ranges(
    layout: &LaidOutText,
    selection: RectangularSelection,
) -> Vec<Range<usize>> {
    let bounds = selection.bounds();
    if bounds.h <= 0.0 || bounds.w <= 0.0 {
        return Vec::new();
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for line in &layout.lines {
        let top = line.top;
        let bottom = line.top + line.height;
        if bounds.bottom() <= top || bounds.y >= bottom {
            continue;
        }
        let x0 = bounds.x;
        let x1 = bounds.right();
        let mut carets: Vec<TextCaret> = line
            .carets
            .iter()
            .copied()
            .filter(|caret| caret.x.is_finite())
            .collect();
        carets.sort_by_key(|caret| caret.offset);
        carets.dedup_by_key(|caret| caret.offset);
        let mut run_start: Option<usize> = None;
        let mut run_end = 0usize;
        for pair in carets.windows(2) {
            let (left, right) = (pair[0], pair[1]);
            let span_x0 = left.x.min(right.x);
            let span_x1 = left.x.max(right.x);
            let selected = span_x1 > x0 && span_x0 < x1;
            let global_start = line.start.saturating_add(left.offset);
            let global_end = line.start.saturating_add(right.offset);
            if selected {
                match run_start {
                    Some(_) if run_end == global_start => run_end = global_end,
                    Some(start) => {
                        ranges.push(start..run_end);
                        run_start = Some(global_start);
                        run_end = global_end;
                    }
                    None => {
                        run_start = Some(global_start);
                        run_end = global_end;
                    }
                }
            } else if let Some(start) = run_start.take() {
                ranges.push(start..run_end);
            }
        }
        if let Some(start) = run_start {
            ranges.push(start..run_end);
        }
    }
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if range.start >= range.end {
            continue;
        }
        match merged.last_mut() {
            Some(last) if last.end == range.start => last.end = range.end,
            _ => merged.push(range),
        }
    }
    merged
}

/// 选区变化（旧选区 → 新选区）需要重绘的脏矩形。
///
/// 旧选区与新选区都会进入绘制集合；先做几何并集，再向外扩到设备像素并
/// 裁剪到 `clip`。这样半透明选区不会因重叠而重复混合，也不会漏掉被取消的
/// 旧选区区域。
pub fn selection_change_dirty_rects(
    engine: &dyn TextLayoutEngine,
    layout: &LaidOutText,
    previous: Option<Range<usize>>,
    current: Option<Range<usize>>,
    clip: Rect,
    scale: f32,
) -> Vec<Rect> {
    let mut rects = Vec::new();
    if let Some(range) = previous {
        rects.extend(engine.selection_rects(layout, range));
    }
    if let Some(range) = current {
        rects.extend(engine.selection_rects(layout, range));
    }
    let paint = union_paint_rects(rects);
    text_dirty_rects(layout, 0..0, None, &paint, &[], clip, scale)
}

/// 把任意矩形集合分解为几何并集上的互不重叠矩形。
///
/// 采用垂直条带（x slab）分解：在每个 slab 内合并 y 区间，因此任何一点
/// 最多落在一个正面积矩形里。零宽/零高占位矩形不贡献混合面积，原样保留。
/// 该函数供 [`TextLayoutEngine::selection_paint_rects`] 的默认实现使用，
/// 保证半透明 selection 不产生重叠加深或边界接缝。
pub fn union_paint_rects(rects: Vec<Rect>) -> Vec<Rect> {
    let mut positive = Vec::new();
    let mut placeholders = Vec::new();
    for rect in rects {
        if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite()
        {
            continue;
        }
        if rect.w > 0.0 && rect.h > 0.0 {
            positive.push(rect);
        } else if rect.w > 0.0 || rect.h > 0.0 {
            placeholders.push(rect);
        }
    }
    if positive.is_empty() {
        return placeholders;
    }

    let mut xs: Vec<f32> = Vec::with_capacity(positive.len() * 2);
    for rect in &positive {
        xs.push(rect.x);
        xs.push(rect.right());
    }
    xs.sort_by(|left, right| left.total_cmp(right));
    xs.dedup_by(|left, right| *left == *right);

    let mut out = Vec::new();
    for pair in xs.windows(2) {
        let x0 = pair[0];
        let x1 = pair[1];
        if x1 <= x0 {
            continue;
        }
        let mut intervals: Vec<(f32, f32)> = positive
            .iter()
            .filter(|rect| rect.x < x1 && rect.right() > x0)
            .map(|rect| (rect.y, rect.bottom()))
            .collect();
        if intervals.is_empty() {
            continue;
        }
        intervals.sort_by(|left, right| {
            left.0
                .total_cmp(&right.0)
                .then_with(|| left.1.total_cmp(&right.1))
        });
        let mut merged: Vec<(f32, f32)> = Vec::with_capacity(intervals.len());
        for (y0, y1) in intervals {
            match merged.last_mut() {
                Some(last) if y0 <= last.1 => last.1 = last.1.max(y1),
                _ => merged.push((y0, y1)),
            }
        }
        for (y0, y1) in merged {
            if y1 > y0 {
                out.push(Rect::new(x0, y0, x1 - x0, y1 - y0));
            }
        }
    }
    out.extend(placeholders);
    out.sort_by(|left, right| {
        left.y
            .total_cmp(&right.y)
            .then_with(|| left.x.total_cmp(&right.x))
            .then_with(|| left.w.total_cmp(&right.w))
            .then_with(|| left.h.total_cmp(&right.h))
    });
    out
}

/// 把逻辑坐标矩形按 `scale` 向外扩张到完整设备像素网格。
///
/// 只向外扩张（floor 左上、ceil 右下），保证不会因为取整漏掉墨迹或抗锯齿
/// 边缘。非正/非有限 scale 按 `1.0` 处理；空矩形返回 [`Rect::ZERO`]。
pub fn expand_to_device_pixels(rect: Rect, scale: f32) -> Rect {
    if rect.w <= 0.0
        || rect.h <= 0.0
        || !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.w.is_finite()
        || !rect.h.is_finite()
    {
        return Rect::ZERO;
    }
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let x0 = (rect.x * scale).floor() / scale;
    let y0 = (rect.y * scale).floor() / scale;
    let x1 = (rect.right() * scale).ceil() / scale;
    let y1 = (rect.bottom() * scale).ceil() / scale;
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// 组合一次文本更新需要的脏矩形。
///
/// 覆盖：
/// - `lines` 范围内每一行的 layout bounds；
/// - 实际 glyph ink bounds（`ink_bounds`）；
/// - selection 的绘制并集；
/// - caret 变化前后的矩形。
///
/// 所有矩形先向外扩张到设备像素，再裁剪到 `clip`（widget clip）。本函数
/// 从不使用 [`LaidOutText::line_advance`] 裁剪 ink overflow。
pub fn text_dirty_rects(
    layout: &LaidOutText,
    lines: Range<usize>,
    ink_bounds: Option<Rect>,
    selection_paint: &[Rect],
    caret_rects: &[Rect],
    clip: Rect,
    scale: f32,
) -> Vec<Rect> {
    let end = lines.end.min(layout.lines.len());
    let start = lines.start.min(end);
    let mut candidates = Vec::new();
    for index in start..end {
        if let Some(rect) = layout.line_layout_bounds(index) {
            candidates.push(rect);
        }
    }
    if let Some(rect) = ink_bounds {
        candidates.push(rect);
    }
    candidates.extend(selection_paint.iter().copied());
    candidates.extend(caret_rects.iter().copied());

    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let one_device_pixel = 1.0 / scale;
    let mut out: Vec<Rect> = Vec::new();
    for rect in candidates {
        // caret 的 API rect 常常是零宽；脏区必须至少扩张到一个设备像素，
        // 否则光标擦除/重绘会漏掉一列。
        let rect = if rect.w <= 0.0 || rect.h <= 0.0 {
            Rect::new(
                rect.x,
                rect.y,
                rect.w.max(one_device_pixel),
                rect.h.max(one_device_pixel),
            )
        } else {
            rect
        };
        let clipped = expand_to_device_pixels(rect, scale).intersect(clip);
        if !clipped.is_empty() && !out.contains(&clipped) {
            out.push(clipped);
        }
    }
    out.sort_by(|left, right| {
        left.y
            .total_cmp(&right.y)
            .then_with(|| left.x.total_cmp(&right.x))
            .then_with(|| left.w.total_cmp(&right.w))
            .then_with(|| left.h.total_cmp(&right.h))
    });
    out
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
    fn caret_inside_excluded_paragraph_separator_snaps_without_underflow() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let style = TextStyle::default();

        for (text, probe, expected) in [("a\r\nb", 2, 3), ("a\u{2028}b", 2, 4)] {
            let layout = engine.layout(text, &style, 100.0);
            let caret = engine.caret_position(&layout, probe);

            assert_eq!(caret.offset, expected, "text={text:?}, probe={probe}");
            assert!(text.is_char_boundary(caret.offset));
            assert!(crate::cluster_boundaries(text).contains(&caret.offset));
        }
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
    fn shared_cache_invalidates_when_font_generation_changes() {
        use std::cell::Cell;

        use crate::widget::ShapedLineLayout;

        struct Shaped {
            calls: Cell<usize>,
            generation: Cell<FontGeneration>,
        }

        impl TextMetrics for Shaped {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 9.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                self.calls.set(self.calls.get() + 1);
                let width = text.chars().count() as f32 * 9.0;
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

            fn font_generation(&self) -> FontGeneration {
                self.generation.get()
            }
        }

        let metrics = Shaped {
            calls: Cell::new(0),
            generation: Cell::new(FontGeneration::from_parts(7, 1).expect("generation")),
        };
        let mut cache = TextLayoutCache::new();
        let style = TextStyle::default();

        let first = cache.layout_shared(&metrics, "hello", &style, 0.0);
        let calls = metrics.calls.get();
        let same = cache.layout_shared(&metrics, "hello", &style, 0.0);
        assert!(Arc::ptr_eq(&first, &same), "generation 不变必须命中");
        assert_eq!(metrics.calls.get(), calls);

        metrics
            .generation
            .set(FontGeneration::from_parts(7, 2).expect("generation"));
        let changed = cache.layout_shared(&metrics, "hello", &style, 0.0);
        assert!(
            !Arc::ptr_eq(&first, &changed),
            "FontGeneration 变化必须使文本布局缓存 miss"
        );
        assert!(metrics.calls.get() > calls);
    }

    #[test]
    fn oversized_entry_does_not_replace_existing_layout_cache_entry() {
        let metrics = mono();
        let style = TextStyle::default();
        let mut cache = TextLayoutCache::new();
        let small = cache.layout_shared(&metrics, "small", &style, 0.0);
        assert_eq!(cache.len(), 1);

        let mut source = TextLayoutCache::new();
        let large_text = "a considerably larger label";
        let large = source.layout_shared(&metrics, large_text, &style, 0.0);
        let large_entry = TextLayoutCacheEntry {
            text: large_text.to_owned(),
            style: LayoutStyleKey::from_style(&style),
            typography: None,
            options: None,
            width_bits: 0.0f32.to_bits(),
            scale_bits: 1.0f32.to_bits(),
            font_generation: FontGeneration::legacy(0),
            layout: Arc::clone(&large),
        };
        assert!(
            large_entry.retained_bytes() > std::mem::size_of::<TextLayoutCacheEntry>(),
            "估算字节必须覆盖布局载荷"
        );

        cache.store_entry_with_budget(large_entry, 1);
        assert_eq!(cache.len(), 1, "超预算条目不得替换既有缓存项");
        let again = cache.layout_shared(&metrics, "small", &style, 0.0);
        assert!(Arc::ptr_eq(&small, &again), "既有缓存项必须继续命中");

        let existing = cache.entry.take().expect("既有缓存项");
        assert!(existing.retained_bytes() > 1);
        let mut empty = TextLayoutCache::new();
        empty.store_entry_with_budget(existing, 1);
        assert!(empty.is_empty(), "空缓存同样不得保留超过单条预算的布局");
    }

    #[test]
    fn layout_options_are_part_of_the_cache_key() {
        let metrics = mono();
        let mut cache = TextLayoutCache::new();
        let style = TextStyle::default();
        let centered = TextLayoutOptions {
            align: TextAlign::Center,
            ..TextLayoutOptions::new()
        };

        let left = cache.layout_shared(&metrics, "abc", &style, 60.0);
        let center = cache.layout_shared_with_options(&metrics, "abc", &style, centered, 60.0);
        assert!(
            !Arc::ptr_eq(&left, &center),
            "对齐变化必须使缓存 miss，不能复用左对齐行盒"
        );
        assert_eq!(left.lines[0].content_left(), 0.0);
        assert_eq!(
            center.lines[0].content_left(),
            15.0,
            "30px 宽文本在 60px 容器里居中"
        );

        let again = cache.layout_shared_with_options(&metrics, "abc", &style, centered, 60.0);
        assert!(Arc::ptr_eq(&center, &again), "相同选项必须命中");
    }

    #[test]
    fn layout_options_indent_and_paragraph_spacing_reach_line_boxes() {
        let metrics = mono();
        let mut cache = TextLayoutCache::new();
        let style = TextStyle::default();
        let options = TextLayoutOptions {
            align: TextAlign::Left,
            first_line_indent: 12.0,
            paragraph_spacing: 6.0,
            ..TextLayoutOptions::new()
        };
        let layout = cache.layout_shared_with_options(&metrics, "abc\ndef", &style, options, 80.0);
        assert_eq!(layout.lines.len(), 2);
        assert_eq!(layout.lines[0].content_left(), 12.0, "首段首行缩进");
        assert_eq!(layout.lines[1].content_left(), 12.0, "第二段首行也缩进");
        assert_eq!(
            layout.lines[1].top - layout.lines[0].top,
            16.0 + 6.0,
            "段间距必须进入行推进"
        );
    }

    #[test]
    fn layout_options_direction_and_wrap_mode_are_honored() {
        let metrics = mono();
        let mut cache = TextLayoutCache::new();
        let style = TextStyle::default();

        let rtl = TextLayoutOptions {
            direction: TextDirection::Rtl,
            ..TextLayoutOptions::new()
        };
        let rtl_layout = cache.layout_shared_with_options(&metrics, "abc", &style, rtl, 80.0);
        assert_eq!(
            rtl_layout.lines[0].direction,
            TextDirection::Rtl,
            "显式 RTL 段落方向必须进入行盒"
        );

        let word = TextLayoutOptions::new();
        let word_layout = cache.layout_shared_with_options(&metrics, "ab cd", &style, word, 16.0);
        assert!(
            word_layout.lines.len() >= 2,
            "默认 Word 模式必须按词折行：{word_layout:?}"
        );

        let no_wrap = TextLayoutOptions {
            wrap_mode: WrapMode::NoWrap,
            ..TextLayoutOptions::new()
        };
        let no_wrap_layout =
            cache.layout_shared_with_options(&metrics, "ab cd", &style, no_wrap, 16.0);
        assert_eq!(no_wrap_layout.lines.len(), 1, "NoWrap 不得自动折行");
        assert_eq!(no_wrap_layout.lines[0].width, 50.0);
    }

    #[test]
    fn typography_layout_counts_visible_soft_hyphen_width_at_break() {
        let metrics = mono();
        let mut cache = TextLayoutCache::new();
        let style = TypographyStyle::new("Mono").with_size(16.0);
        let text = "hy\u{00AD}phen";

        let fitted = cache.layout_shared_typography_with_options(
            &metrics,
            text,
            &style,
            TextLayoutOptions::new(),
            30.0,
        );
        let fitted_ranges: Vec<_> = fitted
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        let fitted_widths: Vec<_> = fitted.lines.iter().map(|line| line.width).collect();
        assert_eq!(fitted_ranges, vec![(0, 4), (4, 7), (7, 8)]);
        assert_eq!(fitted_widths, vec![30.0, 30.0, 10.0]);

        let tight = cache.layout_shared_typography_with_options(
            &metrics,
            text,
            &style,
            TextLayoutOptions::new(),
            20.0,
        );
        let tight_ranges: Vec<_> = tight
            .lines
            .iter()
            .map(|line| (line.start, line.end))
            .collect();
        let tight_widths: Vec<_> = tight.lines.iter().map(|line| line.width).collect();
        assert_eq!(tight_ranges, vec![(0, 2), (2, 6), (6, 8)]);
        assert_eq!(tight_widths, vec![20.0, 20.0, 20.0]);
    }

    #[test]
    fn layout_options_direction_and_wrap_mode_are_part_of_the_cache_key() {
        let metrics = mono();
        let mut cache = TextLayoutCache::new();
        let style = TextStyle::default();
        let word = TextLayoutOptions::new();
        let character = TextLayoutOptions {
            wrap_mode: WrapMode::Character,
            ..TextLayoutOptions::new()
        };
        let word_layout = cache.layout_shared_with_options(&metrics, "ab cd", &style, word, 16.0);
        let character_layout =
            cache.layout_shared_with_options(&metrics, "ab cd", &style, character, 16.0);
        assert!(
            !Arc::ptr_eq(&word_layout, &character_layout),
            "仅 wrap_mode 不同也必须 miss"
        );

        let ltr = TextLayoutOptions {
            direction: TextDirection::Ltr,
            ..TextLayoutOptions::new()
        };
        let rtl = TextLayoutOptions {
            direction: TextDirection::Rtl,
            ..TextLayoutOptions::new()
        };
        let ltr_layout = cache.layout_shared_with_options(&metrics, "abc", &style, ltr, 80.0);
        let rtl_layout = cache.layout_shared_with_options(&metrics, "abc", &style, rtl, 80.0);
        assert!(
            !Arc::ptr_eq(&ltr_layout, &rtl_layout),
            "仅 direction 不同也必须 miss"
        );
    }

    #[test]
    fn typography_cache_invalidates_on_weight_and_style_but_not_repeated_style() {
        use std::cell::Cell;

        use crate::typography::{FontWeight, TypographyStyle};
        use crate::widget::ShapedLineLayout;

        struct Shaped {
            calls: Cell<usize>,
        }

        impl TextMetrics for Shaped {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 9.0, 16.0)
            }

            fn shaped_line_full_directional(
                &self,
                text: &str,
                _style: &TextStyle,
                _direction: TextDirection,
            ) -> Option<ShapedLineLayout> {
                self.calls.set(self.calls.get() + 1);
                let width = text.chars().count() as f32 * 9.0;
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
        let base = TypographyStyle::new("DejaVu Sans").with_size(16.0);
        let bold = base.clone().with_weight(FontWeight::BOLD);
        let italic = base
            .clone()
            .with_style(crate::typography::FontStyle::Italic);

        let first = cache.layout_shared_typography(&metrics, "hello", &base, 0.0);
        let calls = metrics.calls.get();
        let same = cache.layout_shared_typography(&metrics, "hello", &base, 0.0);
        assert!(Arc::ptr_eq(&first, &same), "相同 TypographyStyle 必须命中");
        assert_eq!(metrics.calls.get(), calls);

        let bold_layout = cache.layout_shared_typography(&metrics, "hello", &bold, 0.0);
        assert!(
            !Arc::ptr_eq(&first, &bold_layout),
            "weight 变化必须使 Typography 缓存 miss"
        );
        let italic_layout = cache.layout_shared_typography(&metrics, "hello", &italic, 0.0);
        assert!(
            !Arc::ptr_eq(&bold_layout, &italic_layout),
            "style 变化必须使 Typography 缓存 miss"
        );
        assert!(metrics.calls.get() > calls);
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

    fn geometry_line(top: f32, height: f32, baseline: f32, start: usize, end: usize) -> LineBox {
        LineBox {
            start,
            end,
            top,
            width: 50.0,
            height,
            baseline,
            carets: vec![
                TextCaret { offset: 0, x: 0.0 },
                TextCaret {
                    offset: end.saturating_sub(start),
                    x: 50.0,
                },
            ],
            glyphs: Vec::new(),
            direction: TextDirection::Auto,
            runs: Vec::new(),
        }
    }

    fn geometry_layout(lines: Vec<LineBox>, height: f32, text_len: usize) -> LaidOutText {
        LaidOutText {
            lines,
            size: Size::new(50.0, height),
            max_width: 0.0,
            text_len,
        }
    }

    #[test]
    fn line_advance_is_none_for_last_line_and_extent_uses_line_bottom() {
        let layout = geometry_layout(
            vec![
                geometry_line(0.0, 18.0, 12.0, 0, 1),
                geometry_line(10.0, 18.0, 22.0, 1, 2),
            ],
            28.0,
            2,
        );
        assert_eq!(layout.line_advance(0), Some(10.0));
        assert_eq!(layout.line_advance(1), None, "最后一行没有 LineAdvance");
        assert_eq!(layout.line_advance(2), None, "越界必须返回 None");
        assert_eq!(layout.line_bottom(0), Some(18.0));
        assert_eq!(layout.line_bottom(1), Some(28.0));
        assert_eq!(layout.line_bottom(2), None);
        assert_ne!(
            layout.line_advance(1),
            Some(layout.size.h - layout.lines[1].top),
            "最后一行的剩余 layout 高度不是 LineAdvance"
        );
    }

    #[test]
    fn hit_testing_uses_nearest_baseline_for_overlapping_lines_and_nearest_box_for_gaps() {
        let overlapping = vec![
            geometry_line(0.0, 18.0, 12.0, 0, 1),
            geometry_line(10.0, 18.0, 22.0, 1, 2),
        ];
        assert_eq!(line_index_at_y(&overlapping, 11.0), Some(0));
        assert_eq!(line_index_at_y(&overlapping, 20.0), Some(1));
        assert_eq!(
            line_index_at_y(&overlapping, 17.0),
            Some(0),
            "baseline 距离相同必须取较小行号"
        );
        assert_eq!(line_index_at_y(&overlapping, -5.0), Some(0));
        assert_eq!(line_index_at_y(&overlapping, 100.0), Some(1));

        let gap = vec![
            geometry_line(0.0, 13.0, 8.0, 0, 1),
            geometry_line(20.0, 13.0, 28.0, 1, 2),
        ];
        assert_eq!(
            line_index_at_y(&gap, 16.0),
            Some(0),
            "行间空隙按最近行盒选择"
        );
        assert_eq!(line_index_at_y(&gap, 18.0), Some(1));
        assert_eq!(line_index_at_y(&[], 0.0), None);
    }

    #[test]
    fn caret_uses_the_full_line_box_even_when_lines_overlap() {
        let metrics = mono();
        let engine = CellGridEngine::new(&metrics);
        let layout = geometry_layout(
            vec![
                geometry_line(0.0, 18.0, 12.0, 0, 1),
                geometry_line(10.0, 18.0, 22.0, 1, 2),
            ],
            28.0,
            2,
        );
        let caret = engine.caret_position(&layout, 1);
        assert_eq!(caret.line, 1);
        assert_eq!(caret.rect.y, 10.0);
        assert_eq!(caret.rect.h, 18.0);
        assert_eq!(
            caret.rect.bottom(),
            28.0,
            "IME anchor 使用 caret rect 的实际底部"
        );
    }

    #[test]
    fn union_paint_rects_has_no_positive_area_overlap_and_covers_the_same_union() {
        let source = vec![
            Rect::new(0.0, 0.0, 50.0, 18.0),
            Rect::new(10.0, 10.0, 40.0, 18.0),
            Rect::new(4.0, 20.0, 0.0, 8.0),
        ];
        let paint = union_paint_rects(source.clone());

        for left in 0..paint.len() {
            for right in left + 1..paint.len() {
                let a = paint[left];
                let b = paint[right];
                if a.w > 0.0 && a.h > 0.0 && b.w > 0.0 && b.h > 0.0 {
                    assert!(
                        a.intersect(b).is_empty(),
                        "正面积绘制矩形不得重叠：{a:?} vs {b:?}"
                    );
                }
            }
        }

        for yi in 0..56 {
            for xi in 0..100 {
                let point = Pos::new(xi as f32 + 0.5, yi as f32 + 0.5);
                let expected = source.iter().any(|rect| rect.contains(point));
                let blended = paint
                    .iter()
                    .filter(|rect| rect.w > 0.0 && rect.h > 0.0 && rect.contains(point))
                    .count();
                assert_eq!(
                    blended,
                    usize::from(expected),
                    "半透明 selection 必须单次合成：point={point:?}"
                );
            }
        }
        assert!(
            paint.iter().any(|rect| rect.w == 0.0 && rect.h == 8.0),
            "零宽占位必须保留"
        );
    }

    #[test]
    fn selection_paint_rects_default_returns_the_non_overlapping_union() {
        struct FixedSelection(Vec<Rect>);
        impl TextLayoutEngine for FixedSelection {
            fn layout(&self, _: &str, _: &TextStyle, _: f32) -> LaidOutText {
                LaidOutText::default()
            }
            fn caret_position(&self, _: &LaidOutText, _: usize) -> CaretRect {
                CaretRect::default()
            }
            fn cluster_at(&self, _: &LaidOutText, _: Pos) -> usize {
                0
            }
            fn selection_rects(&self, _: &LaidOutText, _: Range<usize>) -> Vec<Rect> {
                self.0.clone()
            }
            fn baseline_offset(&self, _: &TextStyle) -> f32 {
                0.0
            }
        }

        let engine = FixedSelection(vec![
            Rect::new(0.0, 0.0, 50.0, 18.0),
            Rect::new(0.0, 10.0, 50.0, 18.0),
        ]);
        let paint = engine.selection_paint_rects(&LaidOutText::default(), 0..1);
        assert_eq!(
            paint,
            vec![Rect::new(0.0, 0.0, 50.0, 28.0)],
            "同 x 范围的重复 LineBox 必须合并为单次合成区域"
        );
    }

    #[test]
    fn ink_bounds_include_glyph_overflow_and_fall_back_to_the_line_box() {
        let mut line = geometry_line(10.0, 18.0, 22.0, 0, 1);
        line.glyphs.push(TextGlyph {
            offset: 0,
            face: 0,
            glyph: 1,
            x: 2.0,
            y: 0.0,
        });
        let layout = geometry_layout(vec![line], 28.0, 1);

        let ink = layout
            .line_ink_bounds(0, |_| Some(Rect::new(0.0, -30.0, 20.0, 55.0)))
            .expect("line exists");
        assert_eq!(ink.y, -8.0, "墨迹可以高于 LineBox");
        assert_eq!(ink.bottom(), 47.0, "墨迹可以低于 LineBox");

        let fallback = layout.line_ink_bounds(0, |_| None).expect("line exists");
        assert_eq!(fallback, Rect::new(0.0, 10.0, 50.0, 18.0));
    }

    #[test]
    fn text_dirty_rects_cover_layout_ink_selection_carets_and_clip() {
        let layout = geometry_layout(
            vec![
                geometry_line(0.0, 18.0, 12.0, 0, 1),
                geometry_line(10.0, 18.0, 22.0, 1, 2),
            ],
            28.0,
            2,
        );
        let clip = Rect::new(0.0, 0.0, 45.0, 30.0);
        let ink = Rect::new(-2.0, -5.0, 60.0, 50.0);
        let selection = vec![Rect::new(0.0, 0.0, 50.0, 28.0)];
        let carets = vec![
            Rect::new(5.0, 0.0, 0.0, 18.0),
            Rect::new(5.0, 10.0, 0.0, 18.0),
        ];
        let dirty = text_dirty_rects(&layout, 0..2, Some(ink), &selection, &carets, clip, 2.0);
        let covered = |target: Rect| dirty.iter().any(|rect| rect.contains_rect(target));
        assert!(covered(Rect::new(0.0, 0.0, 45.0, 18.0)));
        assert!(covered(Rect::new(0.0, 10.0, 45.0, 18.0)));
        assert!(
            covered(clip),
            "ink/selection 并集必须让脏区覆盖整个 widget clip：{dirty:?}"
        );

        assert_eq!(
            expand_to_device_pixels(Rect::new(1.2, 2.3, 0.3, 0.4), 2.0),
            Rect::new(1.0, 2.0, 0.5, 1.0),
            "取整必须只向外扩张"
        );
        assert_eq!(
            text_dirty_rects(&layout, 0..1, None, &[], &[], clip, 1.0).len(),
            1
        );
    }

    #[test]
    fn rectangular_selection_rects_and_ranges_cross_lines() {
        let carets = (0..=4)
            .map(|index| TextCaret {
                offset: index,
                x: index as f32 * 10.0,
            })
            .collect::<Vec<_>>();
        let line = |top: f32, start: usize| LineBox {
            start,
            end: start + 4,
            top,
            width: 40.0,
            height: 10.0,
            baseline: top + 8.0,
            carets: carets.clone(),
            glyphs: Vec::new(),
            direction: TextDirection::Ltr,
            runs: Vec::new(),
        };
        let layout = LaidOutText {
            lines: vec![line(0.0, 0), line(10.0, 5), line(20.0, 10)],
            size: Size::new(40.0, 30.0),
            max_width: 40.0,
            text_len: 14,
        };
        let selection = RectangularSelection::new(Pos::new(30.0, 25.0), Pos::new(10.0, 5.0));
        assert_eq!(
            selection.bounds(),
            Rect::new(10.0, 5.0, 20.0, 20.0),
            "两角顺序任意，bounds 必须先规范化"
        );
        assert_eq!(
            rectangular_selection_rects(&layout, selection),
            vec![
                Rect::new(10.0, 5.0, 20.0, 5.0),
                Rect::new(10.0, 10.0, 20.0, 10.0),
                Rect::new(10.0, 20.0, 20.0, 5.0),
            ]
        );
        assert_eq!(
            rectangular_selection_ranges(&layout, selection),
            vec![1..3, 6..8, 11..13],
            "矩形列带必须精确映射为每行对应的整簇字节区间"
        );

        // 零宽/零高选区不产生任何高亮或文本范围。
        let empty = RectangularSelection::new(Pos::new(10.0, 5.0), Pos::new(10.0, 20.0));
        assert!(rectangular_selection_rects(&layout, empty).is_empty());
        assert!(rectangular_selection_ranges(&layout, empty).is_empty());
    }

    #[test]
    fn rectangular_selection_rects_clip_to_shifted_content_left() {
        let line = LineBox {
            start: 0,
            end: 4,
            top: 0.0,
            width: 40.0,
            height: 10.0,
            baseline: 8.0,
            carets: vec![
                TextCaret { offset: 0, x: 60.0 },
                TextCaret {
                    offset: 4,
                    x: 100.0,
                },
            ],
            glyphs: Vec::new(),
            direction: TextDirection::Ltr,
            runs: Vec::new(),
        };
        let layout = geometry_layout(vec![line], 10.0, 4);

        let inside = RectangularSelection::new(Pos::new(50.0, 0.0), Pos::new(80.0, 10.0));
        assert_eq!(
            rectangular_selection_rects(&layout, inside),
            vec![Rect::new(60.0, 0.0, 20.0, 10.0)],
            "居中/右对齐行必须从 content_left 起裁剪，不能当作 x=0 起"
        );

        let outside = RectangularSelection::new(Pos::new(110.0, 0.0), Pos::new(130.0, 10.0));
        assert!(
            rectangular_selection_rects(&layout, outside).is_empty(),
            "行右边缘之外不得凭空出现选区矩形"
        );
    }

    #[test]
    fn rectangular_selection_ranges_accept_visual_order_carets_and_rtl_spans() {
        // 纯 RTL 行的视觉停靠点按逻辑偏移降序到达；必须以逻辑偏移排序后再配对。
        let line = LineBox {
            start: 0,
            end: 4,
            top: 0.0,
            width: 40.0,
            height: 10.0,
            baseline: 8.0,
            carets: vec![
                TextCaret { offset: 4, x: 10.0 },
                TextCaret { offset: 2, x: 30.0 },
                TextCaret { offset: 0, x: 50.0 },
            ],
            glyphs: Vec::new(),
            direction: TextDirection::Rtl,
            runs: Vec::new(),
        };
        let layout = geometry_layout(vec![line], 10.0, 4);

        let choose_first = RectangularSelection::new(Pos::new(35.0, 0.0), Pos::new(45.0, 10.0));
        assert_eq!(
            rectangular_selection_ranges(&layout, choose_first),
            vec![0..2],
            "RTL 递减 X 的簇必须按逻辑偏移给出精确字节区间"
        );

        let choose_second = RectangularSelection::new(Pos::new(5.0, 0.0), Pos::new(20.0, 10.0));
        assert_eq!(
            rectangular_selection_ranges(&layout, choose_second),
            vec![2..4]
        );

        let boundary_only = RectangularSelection::new(Pos::new(30.0, 0.0), Pos::new(40.0, 10.0));
        assert_eq!(
            rectangular_selection_ranges(&layout, boundary_only),
            vec![0..2],
            "半开区间 [30,40) 不得同时命中在 x=30 结束的前一个簇"
        );

        let both = RectangularSelection::new(Pos::new(25.0, 0.0), Pos::new(35.0, 10.0));
        assert_eq!(
            rectangular_selection_ranges(&layout, both),
            vec![0..4],
            "相邻逻辑簇同时命中时合并为一个连续区间"
        );
    }

    #[test]
    fn selection_change_dirty_rects_cover_old_and_new_selection() {
        let metrics = mono();
        let engine = ProportionalEngine::new(&metrics);
        let layout = engine.layout("abcd\nefgh", &TextStyle::default(), 100.0);
        let clip = Rect::new(0.0, 0.0, 50.0, 40.0);
        let dirty =
            selection_change_dirty_rects(&engine, &layout, Some(0..2), Some(5..7), clip, 1.0);

        let covers = |target: Rect| dirty.iter().any(|rect| rect.contains_rect(target));
        assert!(covers(Rect::new(0.0, 0.0, 20.0, 16.0)), "旧选区必须重绘");
        assert!(
            covers(Rect::new(0.0, 16.0, 20.0, 16.0)),
            "新选区必须重绘：{dirty:?}"
        );
        assert_eq!(
            dirty,
            vec![Rect::new(0.0, 0.0, 20.0, 32.0)],
            "同列的旧/新选区几何并集应合并为单一非重叠矩形"
        );

        // 取消选区（新为 None）仍必须擦掉旧选区。
        let cleared = selection_change_dirty_rects(&engine, &layout, Some(0..2), None, clip, 1.0);
        assert!(cleared
            .iter()
            .any(|rect| rect.contains_rect(Rect::new(0.0, 0.0, 20.0, 16.0))));
    }
}
