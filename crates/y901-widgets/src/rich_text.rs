//! 轻量富文本：行内样式（粗体/斜体/颜色）+ 块级代码块。
//!
//! 设计取舍：
//! - **不做通用排版引擎**：段落按 `TextMetrics` 的真实宽度折行（优先空格、
//!   按 Unicode 字形簇断点、保留显式 `\n`），够渲染 Markdown 段落与代码块。
//! - **只提供机制**：核心 API 是 `update(Vec<Block>)`。“流式追加”由调用方自己
//!   修改最后一个 `Block` 后再 `update`；配合 [`StyledText::last_block_rect`] 可将脏区
//!   限制在最后一块。

use unicode_bidi::BidiInfo;
use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, FontGeneration, Pos, Rect, RenderCtx, Role,
    Semantics, Size, TextCaret, TextDirection, TextMetrics, TextStyle, TypographyStyle, UiEvent,
    Widget,
};

fn normalized_scale(metrics: &dyn TextMetrics) -> f32 {
    let scale = metrics.scale();
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn token_padding(metrics: &dyn TextMetrics) -> f32 {
    let value = metrics.theme_tokens().control.padding_y;
    if value.is_finite() {
        value.max(0.0) * normalized_scale(metrics)
    } else {
        0.0
    }
}

/// 行内样式（缺省 = 继承主题正文色、常规字重）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InlineStyle {
    /// 粗体标志（`SGR 1` / `22`）。
    pub bold: bool,
    /// 斜体标志。
    pub italic: bool,
    /// 覆盖颜色；`None` = 用主题色。
    pub color: Option<Color>,
    /// **字号**；`None` = 用引擎默认字号。
    ///
    /// 给 `Some(px)` 时：绘制按该字号，且 `StyledText` 的**行高按该行 max(size) 算**（见
    /// `compute_line_heights`）。默认 `None` 时行高与加这个字段之前**逐像素一致**。
    pub size: Option<f32>,
}

impl InlineStyle {
    /// 粗体。
    pub fn bold() -> Self {
        Self {
            bold: true,
            ..Self::default()
        }
    }

    /// 斜体。
    pub fn italic() -> Self {
        Self {
            italic: true,
            ..Self::default()
        }
    }

    /// 指定字号（逻辑像素）。
    pub fn size(px: f32) -> Self {
        Self {
            size: Some(px),
            ..Self::default()
        }
    }

    /// 指定颜色。
    pub fn color(color: Color) -> Self {
        Self {
            color: Some(color),
            ..Self::default()
        }
    }

    fn to_text_style(self, fallback: Color) -> TextStyle {
        let mut s = TextStyle::fg(self.color.unwrap_or(fallback));
        s.bold = self.bold;
        s.italic = self.italic;
        // **字号要传下去**：否则行高算了大字号、绘制却用默认字号，字会溢出行高。
        s.size = self.size;
        s
    }

    /// 派生到 opt-in Typography 样式：行内加粗/斜体/字号覆盖基础轴，
    /// 未显式覆盖的部分继承基础样式（包括字族、fallback 与 language）。
    fn to_typography(self, base: &TypographyStyle) -> TypographyStyle {
        let mut style = base.clone();
        if self.bold && style.weight().get() < y901_ui::FontWeight::BOLD.get() {
            style = style.with_weight(y901_ui::FontWeight::BOLD);
        }
        if self.italic
            && !matches!(
                style.style(),
                y901_ui::FontStyle::Italic | y901_ui::FontStyle::Oblique
            )
        {
            style = style.with_style(y901_ui::FontStyle::Italic);
        }
        if let Some(px) = self.size {
            style = style.with_size(px);
        }
        style
    }
}

/// 一段带样式的文本。
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    /// 本段文本。
    pub text: String,
    /// 本段样式（与文本一起构成 `Span`）。
    pub style: InlineStyle,
}

impl Span {
    /// 普通文本。
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: InlineStyle::default(),
        }
    }

    /// 带样式的文本。
    pub fn styled(text: impl Into<String>, style: InlineStyle) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

/// 块级元素。
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// 段落：若干行内片段，按宽度自动折行。
    Paragraph(Vec<Span>),
    /// 代码块：等宽、带背景、保留原始换行。
    Code {
        /// 代码块的语言名（仅作标识，不做高亮）。
        lang: String,
        /// 预切好的行；避免每帧重新切分。
        lines: Vec<String>,
    },
}

/// 折行结果中的一段：引用整段文本的字节区间。
///
/// 不复制文本，渲染时直接从段落缓存切片；样式已按字形簇解析。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LineRun {
    /// 整段文本内起始字节。
    start: usize,
    /// 整段文本内结束字节（开区间）。
    end: usize,
    /// 本 run 的有效样式。
    style: InlineStyle,
    /// 本 run 继承的段落/行内 Bidi 基础方向。
    direction: TextDirection,
}

/// 一行折行结果。
#[derive(Clone, Debug, Default, PartialEq)]
struct WrappedLine {
    /// 本行的 span 运行段；空 = 空行。
    runs: Vec<LineRun>,
    /// 实际绘制顺序（按 Unicode Bidi 视觉顺序重排，仍以整簇为边界）。
    ///
    /// `runs` 保持逻辑顺序供测量/诊断使用；绘制必须消费这里，否则纯 RTL
    /// 多 span 会按逻辑顺序从左到右铺开，而段内 glyph 又是 RTL，视觉顺序错误。
    visual_runs: Vec<LineRun>,
}

/// 一个段落的完整折行缓存。
#[derive(Clone, Debug, Default)]
struct ParagraphLayout {
    /// 本段拼接后的完整文本；run 的字节区间都指向这里。
    text: String,
    /// 每行运行段。
    lines: Vec<WrappedLine>,
    /// 每行行高（与 `lines` 等长）。
    heights: Vec<f32>,
    /// opt-in Typography 下的逐行首基线；legacy 路径为空。
    baselines: Vec<f32>,
    /// 所有行高之和。
    height: f32,
}

/// 一个块的布局缓存。
#[derive(Clone, Debug)]
struct BlockLayout {
    y: f32,
    h: f32,
    /// 段落块才有；代码块为 `None`。
    paragraph: Option<ParagraphLayout>,
}

/// 富文本控件（通用名：`StyledText`）。
/// 通用富文本控件：接收 `Vec<Block>`，负责排版与绘制。
///
/// 它**不知道**什么叫 Markdown、什么叫"流式输出"——那些是调用方的事。
pub struct StyledText {
    /// 本帧的墨迹边距（`measure` 里按最大 span 字号算好，`render` 用来放宽裁剪）。
    ///
    /// 为什么需要缓存：`render` 的 `RenderCtx` 只暴露 `line_height`，拿不到 `ink_bounds`；
    /// 而裁剪框要按墨迹放宽，否则大字号段落的**下伸笔画会被自己的裁剪切掉**。
    ink_margin: f32,
    id: String,
    blocks: Vec<Block>,
    rect: Rect,
    item: y901_ui::FlexItem,
    /// 每块的布局缓存；measure 时算好（含段落折行结果），render 直接复用。
    layout: Vec<BlockLayout>,
    /// `layout` 对应的外层宽度；`None` = 缓存还没建立或已失效。
    layout_width: Option<f32>,
    /// `layout` 对应的内边距令牌值；令牌变化后必须重建折行缓存。
    layout_pad: Option<f32>,
    /// `layout` 对应的 DPI 缩放；窗口仅缩放而不重新 measure 时也必须重建。
    layout_scale: Option<f32>,
    /// `layout` 对应的字体 generation；换字体后旧折行宽度不可复用。
    layout_generation: Option<FontGeneration>,
    /// `layout` 对应的内容版本；内容变化后禁止继续消费旧折行结果。
    layout_content_version: u64,
    content_h: f32,
    version: u64,
    pad: f32,
    code_bg: Option<Color>,
    code_pad: f32,
    /// 可选的完整 Typography 样式；`None` 保持旧 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
    /// 最后一个代码块是否以尚未完成 CRLF 的孤立 `\r` 结尾。
    ///
    /// `paragraph_ranges` 已经把该 CR 变成一次换行（因此 `lines` 末尾有空行）；
    /// 若下一次 `append_code_text` 以 `\n` 开头，它属于同一个 CRLF，不能再产生
    /// 第二个空行。该状态只服务最后一个代码块，任何非追加式内容更新都会清除。
    code_pending_cr: bool,
}

impl StyledText {
    /// 新建空富文本。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            ink_margin: 0.0,
            id: id.into(),
            blocks: Vec::new(),
            rect: Rect::ZERO,
            item: y901_ui::FlexItem::default(),
            layout: Vec::new(),
            layout_width: None,
            layout_pad: None,
            layout_scale: None,
            layout_generation: None,
            layout_content_version: 0,
            content_h: 0.0,
            version: 0,
            pad: ThemeTokens::DEFAULT.control.padding_y,
            code_bg: None,
            code_pad: ThemeTokens::DEFAULT.control.padding_y,
            typography: None,
            code_pending_cr: false,
        }
    }

    /// 设置完整 Typography 样式。
    ///
    /// 字体族、字重、字形、字号、fallback、language 与行高策略以此为准；
    /// 段内 `InlineStyle` 的加粗/斜体/字号只在显式设置时覆盖对应轴，颜色仍由
    /// 行内/主题决定。未调用本方法时保持旧 `TextStyle` 路径不变。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self.layout.clear();
        self.layout_width = None;
        self.layout_pad = None;
        self.layout_scale = None;
        self.layout_generation = None;
        self.version += 1;
        self
    }

    /// 设置代码块背景色（`None` = 用主题 panel 色）。
    pub fn code_background(mut self, color: Color) -> Self {
        self.code_bg = Some(color);
        self
    }

    /// 设置 flex 参数。
    pub fn flex_item(mut self, item: y901_ui::FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 追加一个段落。
    pub fn push_paragraph(&mut self, spans: Vec<Span>) {
        if !spans.is_empty() {
            self.blocks.push(Block::Paragraph(spans));
            self.code_pending_cr = false;
            self.version += 1;
        }
    }

    /// 追加一段普通文本（自动包成段落）。
    pub fn push_text(&mut self, text: impl Into<String>) {
        self.push_paragraph(vec![Span::new(text)]);
    }

    /// 追加一个代码块（按 Unicode 段落分隔符切行）。
    ///
    /// 与 [`StyledText::append_code_text`] 使用同一套切分规则：CRLF 算一个
    /// 分隔符；尾随分隔符保留一个空尾行，这样流式追加到最后一个代码块时
    /// 不会把下一段拼进上一行。
    pub fn push_code(&mut self, lang: impl Into<String>, code: impl Into<String>) {
        let code = code.into();
        let lines = y901_ui::paragraph_ranges(&code)
            .into_iter()
            .map(|range| code[range].to_string())
            .collect();
        self.blocks.push(Block::Code {
            lang: lang.into(),
            lines,
        });
        self.code_pending_cr = code.ends_with('\r');
        self.version += 1;
    }

    /// 更新整个块列表（核心 API）。
    ///
    /// 输入：新的 `Vec<Block>`。副作用：作废布局缓存、bump 版本（下一次
    /// `measure` 会重新排版）。
    ///
    /// 为什么不提供“追加 token”这种业务 API：框架只负责“把数据排好版”。
    /// 流式追加在调用方那边就是“改最后一个 Block 的文本”，然后 `update` 一次即可；
    /// 配合 [`StyledText::last_block_rect`] 还能把脏区限制在最后一块。
    pub fn update(&mut self, blocks: Vec<Block>) {
        self.blocks = blocks;
        self.code_pending_cr = false;
        self.layout.clear();
        self.layout_width = None;
        self.layout_pad = None;
        self.layout_scale = None;
        self.layout_generation = None;
        self.version += 1;
    }

    /// 当前的块列表（只读）。
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// 清空全部内容。
    pub fn clear(&mut self) {
        self.blocks.clear();
        self.code_pending_cr = false;
        self.layout.clear();
        self.layout_width = None;
        self.layout_pad = None;
        self.layout_scale = None;
        self.layout_generation = None;
        self.content_h = 0.0;
        self.version += 1;
    }

    /// 块数量。
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// 内容总高度（最近一次 measure 的结果）。
    pub fn content_height(&self) -> f32 {
        self.content_h
    }

    /// 第 `index` 块在**屏幕坐标系**里的矩形（供 `invalidate_rect` 做局部重绘）。
    ///
    /// 返回：`None` = 索引越界或还没布局过。
    pub fn block_rect(&self, index: usize) -> Option<Rect> {
        let block = self.layout.get(index)?;
        Some(Rect::new(
            self.rect.x,
            self.rect.y + block.y,
            self.rect.w,
            block.h,
        ))
    }

    /// 最后一块的屏幕矩形（流式追加时用它标脏）。
    pub fn last_block_rect(&self) -> Option<Rect> {
        self.block_rect(self.blocks.len().checked_sub(1)?)
    }

    /// 流式追加到最后一个 Code Block；没有 Code 时新建一个。
    pub fn append_code_text(&mut self, text: &str) -> usize {
        self.version += 1;
        if let Some(Block::Code { lines, .. }) = self.blocks.last_mut() {
            let mut tail = text;
            let mut pending_cr = self.code_pending_cr;
            if pending_cr && !tail.is_empty() {
                // 上一个分片留下的孤立 CR 与本分片开头的 LF 组成一个 CRLF。
                if let Some(rest) = tail.strip_prefix('\n') {
                    tail = rest;
                }
                pending_cr = false;
            }
            if !tail.is_empty() {
                pending_cr = tail.ends_with('\r');
            }

            let mut parts = y901_ui::paragraph_ranges(tail).into_iter();
            if let Some(first) = parts.next() {
                if let Some(last) = lines.last_mut() {
                    last.push_str(&tail[first]);
                } else {
                    lines.push(tail[first].to_string());
                }
            }
            for range in parts {
                lines.push(tail[range].to_string());
            }
            self.code_pending_cr = pending_cr;
            self.blocks.len() - 1
        } else {
            self.push_code("text", text);
            self.blocks.len() - 1
        }
    }

    /// 只重测最后一块；layout 未建立时返回 false，调用方退回全量 measure。
    pub fn measure_last(&mut self, metrics: &dyn TextMetrics, c: Constraints) -> bool {
        let pad = token_padding(metrics);
        let scale = normalized_scale(metrics);
        let generation = metrics.font_generation();
        if self.layout.len() != self.blocks.len()
            || self.blocks.is_empty()
            || self.layout_width != Some(c.max.w)
            || self.layout_pad != Some(pad)
            || self.layout_scale != Some(scale)
            || self.layout_generation != Some(generation)
        {
            return false;
        }
        self.pad = pad;
        self.code_pad = pad;
        let line_h = Self::base_line_height(metrics, self.typography.as_ref());
        let wrap_width = self.wrap_width(c.max.w);
        let index = self.blocks.len() - 1;
        let y = self.layout[index].y;
        let block = match &self.blocks[index] {
            Block::Paragraph(spans) => {
                let paragraph = Self::layout_paragraph(
                    metrics,
                    spans,
                    wrap_width,
                    line_h,
                    self.typography.as_ref(),
                );
                BlockLayout {
                    y,
                    h: paragraph.height,
                    paragraph: Some(paragraph),
                }
            }
            Block::Code { lines, .. } => BlockLayout {
                y,
                h: lines.len().max(1) as f32 * line_h + self.code_pad * 2.0,
                paragraph: None,
            },
        };
        let h = block.h;
        self.layout[index] = block;
        self.content_h = y + h + self.pad;
        self.layout_pad = Some(pad);
        self.layout_scale = Some(scale);
        self.layout_generation = Some(generation);
        self.layout_content_version = self.version;
        true
    }

    fn base_line_height(metrics: &dyn TextMetrics, typography: Option<&TypographyStyle>) -> f32 {
        let height = match typography {
            Some(typography) => metrics.line_height_styled(typography),
            None => metrics.line_height(&TextStyle::default()),
        };
        if height.is_finite() {
            height.max(0.0)
        } else {
            0.0
        }
    }

    /// 可用折行宽度：控件宽度减去左右 pad；非有限宽度视为不折行。
    fn wrap_width(&self, width: f32) -> f32 {
        let w = width - self.pad * 2.0;
        if w.is_finite() {
            w.max(0.0)
        } else {
            f32::INFINITY
        }
    }

    /// 按外层宽度重建全部块的折行缓存。
    ///
    /// `measure`、`height_for_width` 与 `render` 的宽度兜底必须共用这里，
    /// 避免先生成一份布局、绘制时又按另一个宽度临时重排造成 caret/高度分叉。
    fn relayout(&mut self, metrics: &dyn TextMetrics, width: f32) -> f32 {
        let pad = token_padding(metrics);
        self.pad = pad;
        self.code_pad = pad;
        self.layout_pad = Some(pad);
        let line_h = Self::base_line_height(metrics, self.typography.as_ref());
        let wrap_width = self.wrap_width(width);
        self.ink_margin = Self::max_span_margin(metrics, &self.blocks, self.typography.as_ref());
        self.layout.clear();
        let mut y = self.pad;
        for block in &self.blocks {
            let block_layout = match block {
                Block::Paragraph(spans) => {
                    let paragraph = Self::layout_paragraph(
                        metrics,
                        spans,
                        wrap_width,
                        line_h,
                        self.typography.as_ref(),
                    );
                    BlockLayout {
                        y,
                        h: paragraph.height,
                        paragraph: Some(paragraph),
                    }
                }
                Block::Code { lines, .. } => BlockLayout {
                    y,
                    h: lines.len().max(1) as f32 * line_h + self.code_pad * 2.0,
                    paragraph: None,
                },
            };
            y += block_layout.h;
            self.layout.push(block_layout);
        }
        self.content_h = y + self.pad;
        self.layout_width = Some(width);
        self.layout_scale = Some(normalized_scale(metrics));
        self.layout_generation = Some(metrics.font_generation());
        self.layout_content_version = self.version;
        self.content_h
    }

    /// **逐行行高**（`measure` / `measure_last` 共用；`render` 直接消费缓存）。
    ///
    /// 规则：`row_h = max(base, 该行各 span 的 line_height(size))`。
    /// **全 `None` span 时每行都等于 `base`** —— 与加字号前的 `n * base` **逐像素等价**。
    fn compute_line_heights(
        metrics: &dyn TextMetrics,
        lines: &[WrappedLine],
        base: f32,
        typography: Option<&TypographyStyle>,
    ) -> Vec<f32> {
        lines
            .iter()
            .map(|line| {
                let mut h = base;
                if let Some(base_style) = typography {
                    for run in &line.runs {
                        let styled = run.style.to_typography(base_style);
                        let line_h = metrics.line_height_styled(&styled);
                        if line_h.is_finite() {
                            h = h.max(line_h.max(0.0));
                        }
                    }
                } else {
                    for run in &line.runs {
                        if let Some(px) = run.style.size {
                            let line_h = metrics.line_height(&TextStyle::default().size(px));
                            if line_h.is_finite() {
                                h = h.max(line_h.max(0.0));
                            }
                        }
                    }
                }
                h
            })
            .collect()
    }

    fn compute_line_baselines(
        metrics: &dyn TextMetrics,
        lines: &[WrappedLine],
        typography: Option<&TypographyStyle>,
    ) -> Vec<f32> {
        let Some(base) = typography else {
            return Vec::new();
        };
        lines
            .iter()
            .map(|line| {
                let mut baseline = 0.0_f32;
                if line.runs.is_empty() {
                    let value = metrics.baseline_offset_styled(base);
                    if value.is_finite() {
                        baseline = value.max(0.0);
                    }
                } else {
                    for run in &line.runs {
                        let styled = run.style.to_typography(base);
                        let value = metrics.baseline_offset_styled(&styled);
                        if value.is_finite() {
                            baseline = baseline.max(value.max(0.0));
                        }
                    }
                }
                baseline
            })
            .collect()
    }

    /// 段落排版：折行 + 行高。`measure` / `measure_last` / `render` 共用同一实现。
    fn layout_paragraph(
        metrics: &dyn TextMetrics,
        spans: &[Span],
        max_width: f32,
        base_line_h: f32,
        typography: Option<&TypographyStyle>,
    ) -> ParagraphLayout {
        let (text, lines) = wrap_paragraph(metrics, spans, max_width, typography);
        let heights = Self::compute_line_heights(metrics, &lines, base_line_h, typography);
        let baselines = Self::compute_line_baselines(metrics, &lines, typography);
        let height = if heights.is_empty() {
            base_line_h
        } else {
            heights.iter().sum()
        };
        ParagraphLayout {
            text,
            lines,
            heights,
            baselines,
            height,
        }
    }

    /// 所有段落 span 里最大的墨迹边距（代码块按默认 16px 口径，含在初值内）。
    fn max_span_margin(
        metrics: &dyn TextMetrics,
        blocks: &[Block],
        typography: Option<&TypographyStyle>,
    ) -> f32 {
        let mut worst = match typography {
            Some(base) => crate::style::typography_ink_overflow(metrics, base),
            None => y901_ui::ink_margin_for(metrics, &TextStyle::default()),
        };
        for block in blocks {
            let spans: &[Span] = match block {
                Block::Paragraph(spans) => spans,
                Block::Code { .. } => continue,
            };
            if let Some(base) = typography {
                for span in spans {
                    let styled = span.style.to_typography(base);
                    worst = worst.max(crate::style::typography_ink_overflow(metrics, &styled));
                }
            } else {
                for span in spans {
                    let Some(px) = span.style.size else { continue };
                    worst = worst.max(y901_ui::ink_margin_for(
                        metrics,
                        &TextStyle::default().size(px),
                    ));
                }
            }
        }
        worst
    }
}

/// 折行用的字形簇引用（不复制文本）。
///
/// `start/end` 是**整段拼接文本**的字节区间，不属于某一个 Span。一个 cluster
/// 可以跨多个 span；绘制时再按 span 边界拆成 run，这样组合记号与 ZWJ emoji
/// 不会因为样式边界被拆成独立字素。
#[derive(Clone, Copy, Debug)]
struct ClusterRef {
    start: usize,
    end: usize,
    style: InlineStyle,
    direction: TextDirection,
    is_newline: bool,
    is_space: bool,
}

fn direction_for_level(level: unicode_bidi::Level) -> TextDirection {
    if level.is_rtl() {
        TextDirection::Rtl
    } else {
        TextDirection::Auto
    }
}

/// 收集整段的字形簇；Unicode 段落分隔符单独成簇并标记为换行。
fn collect_clusters(spans: &[Span]) -> (String, Vec<ClusterRef>) {
    let mut text = String::new();
    let mut style_ranges: Vec<(usize, usize, InlineStyle)> = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        let end = text.len();
        if start == end {
            continue;
        }
        if let Some(last) = style_ranges.last_mut() {
            if last.2 == span.style && last.1 == start {
                last.1 = end;
                continue;
            }
        }
        style_ranges.push((start, end, span.style));
    }
    let bidi = BidiInfo::new(&text, None);
    let boundaries = y901_ui::cluster_boundaries(&text);
    let mut style_index = 0usize;
    let clusters = boundaries
        .windows(2)
        .map(|pair| {
            let (start, end) = (pair[0], pair[1]);
            let cluster = &text[start..end];
            while style_index + 1 < style_ranges.len() && start >= style_ranges[style_index].1 {
                style_index += 1;
            }
            let style = style_ranges
                .get(style_index)
                .map(|range| range.2)
                .unwrap_or_default();
            let is_newline = cluster
                .chars()
                .next()
                .is_some_and(y901_ui::is_paragraph_separator);
            let direction = bidi
                .levels
                .get(start)
                .copied()
                .filter(|_| !is_newline)
                .map(direction_for_level)
                .unwrap_or(TextDirection::Auto);
            ClusterRef {
                start,
                end,
                style,
                direction,
                is_newline,
                is_space: !is_newline && cluster.chars().all(char::is_whitespace),
            }
        })
        .collect();
    (text, clusters)
}

/// 单段文本的推进宽度：优先按方向 shaped 的宽度，退回 `measure_text`。
fn measure_run(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TextStyle,
    typography: Option<&TypographyStyle>,
    direction: TextDirection,
) -> f32 {
    if let Some(typography) = typography {
        if let Some(line) = metrics.shaped_line_directional_styled(text, typography, direction) {
            if line.width.is_finite() {
                return line.width.max(0.0);
            }
            if metrics.shaping_fail_closed() {
                return 0.0;
            }
        }
        if metrics.shaping_fail_closed() {
            if direction == TextDirection::Auto {
                if let Some(line) =
                    metrics.shaped_line_full_directional_styled(text, typography, direction)
                {
                    if line.width.is_finite() {
                        return line.width.max(0.0);
                    }
                }
            }
            return 0.0;
        }
        let width = metrics.measure_text_styled(text, typography).w;
        return if width.is_finite() {
            width.max(0.0)
        } else {
            0.0
        };
    }
    if let Some(line) = metrics.shaped_line_directional(text, style, direction) {
        if line.width.is_finite() {
            return line.width.max(0.0);
        }
        if metrics.shaping_fail_closed() {
            return 0.0;
        }
    }
    if metrics.shaping_fail_closed() {
        if direction == TextDirection::Auto {
            if let Some(line) = metrics.shaped_line_full_directional(text, style, direction) {
                if line.width.is_finite() {
                    return line.width.max(0.0);
                }
            }
        }
        return 0.0;
    }
    let width = metrics.measure_text(text, style).w;
    if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    }
}

/// 从一条完整 run 的 shaped 光标表推导任意 cluster 区间的推进宽度。
///
/// 光标表的 X 只有在 LTR 或 RTL 单方向 run 上才等于“从左端起的推进”。
/// 混合 bidi 的绝对 X 不具这个性质，返回 `None` 让调用方保留精确回退。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunDirection {
    Ltr,
    Rtl,
}

struct ShapedRunProbe {
    carets: Vec<TextCaret>,
    direction: Option<RunDirection>,
}

impl ShapedRunProbe {
    fn new(shape: y901_ui::ShapedLineMetrics) -> Self {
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
            Some(RunDirection::Ltr)
        } else if rtl {
            Some(RunDirection::Rtl)
        } else {
            None
        };
        Self {
            carets: shape.carets,
            direction,
        }
    }

    fn caret_x(&self, offset: usize) -> Option<f32> {
        self.carets
            .binary_search_by_key(&offset, |caret| caret.offset)
            .ok()
            .map(|index| self.carets[index].x)
    }

    fn width_between(&self, start: usize, end: usize) -> Option<f32> {
        if start > end {
            return None;
        }
        let start_x = self.caret_x(start)?;
        let end_x = self.caret_x(end)?;
        match self.direction? {
            RunDirection::Ltr => Some((end_x - start_x).max(0.0)),
            RunDirection::Rtl => Some((start_x - end_x).max(0.0)),
        }
    }
}

/// 一个同样式 run 的 shaped 探针。
struct ParagraphRun {
    end: usize,
    text_start: usize,
    shaped: Option<ShapedRunProbe>,
}

/// 一次段落折行期间的度量上下文。
///
/// 缓存只在本次 `wrap_paragraph` 内有效；调用方已经用块文本、样式、
/// 可用宽度与 `StyledText::version` 决定是否重新进入这次排版。这样既不会
/// 跨版本复用陈旧布局，也能把所有候选前缀的 shaping 从 O(prefixes) 降到
/// O(runs)。shape 探针按 run 文本和 style 建立，绝不跨样式合并。
struct ParagraphMeasure<'a> {
    metrics: &'a dyn TextMetrics,
    text: &'a str,
    clusters: &'a [ClusterRef],
    typography: Option<&'a TypographyStyle>,
    runs: Vec<ParagraphRun>,
    run_of_cluster: Vec<usize>,
}

impl<'a> ParagraphMeasure<'a> {
    fn new(
        metrics: &'a dyn TextMetrics,
        text: &'a str,
        clusters: &'a [ClusterRef],
        typography: Option<&'a TypographyStyle>,
    ) -> Self {
        let mut runs = Vec::new();
        let mut run_of_cluster = vec![0usize; clusters.len()];
        let mut start = 0usize;
        while start < clusters.len() {
            let style = clusters[start].style;
            let direction = clusters[start].direction;
            let mut end = start + 1;
            while end < clusters.len()
                && clusters[end].style == style
                && clusters[end].direction == direction
            {
                end += 1;
            }
            let text_start = clusters[start].start;
            let text_end = clusters[end - 1].end;
            let text_style = style.to_text_style(Color::WHITE);
            let shaped = match typography {
                Some(base) => {
                    let styled = style.to_typography(base);
                    metrics
                        .shaped_line_directional_styled(
                            &text[text_start..text_end],
                            &styled,
                            direction,
                        )
                        .map(ShapedRunProbe::new)
                }
                None => metrics
                    .shaped_line_directional(&text[text_start..text_end], &text_style, direction)
                    .map(ShapedRunProbe::new),
            };
            for slot in &mut run_of_cluster[start..end] {
                *slot = runs.len();
            }
            runs.push(ParagraphRun {
                end,
                text_start,
                shaped,
            });
            start = end;
        }
        Self {
            metrics,
            text,
            clusters,
            typography,
            runs,
            run_of_cluster,
        }
    }

    fn width(&self, start: usize, end: usize) -> f32 {
        if start >= end {
            return 0.0;
        }
        let mut cursor = start;
        let mut total = 0.0;
        while cursor < end {
            let run = &self.runs[self.run_of_cluster[cursor]];
            let segment_end = end.min(run.end);
            let byte_start = self.clusters[cursor].start;
            let byte_end = self.clusters[segment_end - 1].end;
            let measured = run.shaped.as_ref().and_then(|shape| {
                shape.width_between(byte_start - run.text_start, byte_end - run.text_start)
            });
            total += measured.unwrap_or_else(|| {
                measure_range(
                    self.metrics,
                    self.text,
                    self.clusters,
                    cursor,
                    segment_end,
                    self.typography,
                )
            });
            cursor = segment_end;
        }
        total
    }
}

/// 测量 `[start, end)` 的整行宽度：按有效样式切成 run，逐段测量。
///
/// 不按单字符累加——比例字体、kerning 与 shaping 下"字符宽度之和"不等于
/// 实际推进；这里量与画的都是同一个 run 子串。
fn measure_range(
    metrics: &dyn TextMetrics,
    text: &str,
    clusters: &[ClusterRef],
    start: usize,
    end: usize,
    typography: Option<&TypographyStyle>,
) -> f32 {
    if start >= end {
        return 0.0;
    }
    let mut total = 0.0;
    let mut index = start;
    while index < end {
        let style = clusters[index].style;
        let direction = clusters[index].direction;
        let run_start = clusters[index].start;
        let mut run_end_index = index + 1;
        while run_end_index < end
            && clusters[run_end_index].style == style
            && clusters[run_end_index].direction == direction
        {
            run_end_index += 1;
        }
        let run_end = clusters[run_end_index - 1].end;
        let legacy_style = style.to_text_style(Color::WHITE);
        let styled = typography.map(|base| style.to_typography(base));
        total += measure_run(
            metrics,
            &text[run_start..run_end],
            &legacy_style,
            styled.as_ref(),
            direction,
        );
        index = run_end_index;
    }
    total
}

/// 用指数探测 + 二分找本行能放下的最大前缀。
///
/// 复杂度按**行**而不是按整段：探测从 1 个簇开始倍增，超过宽度后只在
/// `[最后一个能放下的长度, 第一个放不下的长度]` 里二分，不会每行重扫剩余全文。
fn max_fitting_end(
    measure: &dyn Fn(usize, usize) -> f32,
    start: usize,
    limit: usize,
    max_width: f32,
) -> usize {
    debug_assert!(start < limit);
    let mut best = start;
    let mut step = 1usize;
    let bad;
    loop {
        let end = start.saturating_add(step).min(limit);
        if measure(start, end) <= max_width {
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
        if measure(start, mid) <= max_width {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo.max(start + 1).min(limit)
}

/// 把簇下标区间转成有效样式 run。
///
/// 跨 span 的簇已经在上游选了首字符样式，这里只按**整簇**边界合并同样式
/// 相邻簇；因此任何 run 都不会把一张簇切成两段。
fn line_runs(clusters: &[ClusterRef], start: usize, end: usize) -> Vec<LineRun> {
    if start >= end {
        return Vec::new();
    }
    let mut runs: Vec<LineRun> = Vec::new();
    let mut index = start;
    while index < end {
        let style = clusters[index].style;
        let direction = clusters[index].direction;
        let run_start = clusters[index].start;
        let mut run_end_index = index + 1;
        while run_end_index < end
            && clusters[run_end_index].style == style
            && clusters[run_end_index].direction == direction
        {
            run_end_index += 1;
        }
        runs.push(LineRun {
            start: run_start,
            end: clusters[run_end_index - 1].end,
            style,
            direction,
        });
        index = run_end_index;
    }
    runs
}

/// 把逻辑样式 run 排成实际绘制顺序。
///
/// 以整段逻辑文本的 Unicode Bidi 层级为准，再按**整簇**切分：
/// - LTR 方向：连续簇从左到右；
/// - RTL 方向：同一层级内的样式片段从逻辑末尾向逻辑开头绘制；
/// - 样式变化只在簇边界拆 run，不会把组合记号/ZWJ 序列拆开。
///
/// 返回的区间仍指向整段文本；`start > end` 不会出现，RTL 只改变 run 的
/// 数组顺序。宽度测量继续使用逻辑 `runs`，因此折行不受绘制重排影响。
fn visual_line_runs(
    text: &str,
    runs: &[LineRun],
    paragraph_bidi: &BidiInfo<'_>,
    paragraph_index: usize,
) -> Vec<LineRun> {
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        return Vec::new();
    };
    if first.start >= last.end {
        return Vec::new();
    }

    let line_start = first.start;
    let line_end = last.end;
    let line_text = &text[line_start..line_end];
    if !paragraph_bidi.has_rtl() {
        return runs.to_vec();
    }
    let Some(paragraph) = paragraph_bidi.paragraphs.get(paragraph_index) else {
        return runs.to_vec();
    };
    // 折行只切分已经解析好的段落层级，不能对行子串重新跑 UBA。否则中性字符、
    // 数字与括号会在续行上得到不同层级，排版宽度和绘制顺序随之分叉。
    let levels = paragraph_bidi.reordered_levels(paragraph, line_start..line_end);
    let boundaries = y901_ui::cluster_boundaries(line_text);
    if boundaries.len() < 2 {
        return runs.to_vec();
    }

    // cluster 的样式由它起点所属的逻辑样式 run 决定。collect_clusters 已经
    // 保证跨 span 的簇使用首字符样式，所以这里不会在簇内部换样式。
    let mut meta = Vec::with_capacity(boundaries.len() - 1);
    let mut run_index = 0usize;
    for pair in boundaries.windows(2) {
        let local_start = pair[0];
        while run_index + 1 < runs.len() && line_start + local_start >= runs[run_index].end {
            run_index += 1;
        }
        let style = runs[run_index].style;
        meta.push((
            local_start,
            pair[1],
            style,
            levels[line_start + local_start],
        ));
    }

    let cluster_levels: Vec<_> = meta.iter().map(|entry| entry.3).collect();
    let visual_order = BidiInfo::reorder_visual(&cluster_levels);
    let mut out = Vec::new();
    let mut group: Option<(InlineStyle, unicode_bidi::Level, usize, usize, usize)> = None;

    let flush =
        |out: &mut Vec<LineRun>,
         group: &mut Option<(InlineStyle, unicode_bidi::Level, usize, usize, usize)>| {
            if let Some((style, level, first_cluster, last_cluster, _)) = group.take() {
                out.push(LineRun {
                    start: line_start + meta[first_cluster].0,
                    end: line_start + meta[last_cluster].1,
                    style,
                    direction: direction_for_level(level),
                });
            }
        };

    for cluster_index in visual_order {
        let (_, _, style, level) = meta[cluster_index];
        let can_extend = group.is_some_and(
            |(group_style, group_level, min_index, max_index, last_index)| {
                style == group_style
                    && level == group_level
                    && if level.is_rtl() {
                        cluster_index + 1 == last_index
                    } else {
                        cluster_index == last_index + 1
                    }
                    && min_index <= max_index
            },
        );
        if can_extend {
            let (_, _, min_index, max_index, _) = group.expect("checked above");
            group = Some((
                style,
                level,
                min_index.min(cluster_index),
                max_index.max(cluster_index),
                cluster_index,
            ));
        } else {
            flush(&mut out, &mut group);
            group = Some((style, level, cluster_index, cluster_index, cluster_index));
        }
    }
    flush(&mut out, &mut group);

    if out.is_empty() {
        runs.to_vec()
    } else {
        out
    }
}

/// 取一个 cluster 对应的原文切片（跨 span 索引时也保持零拷贝）。
fn cluster_text<'a>(text: &'a str, clusters: &[ClusterRef], index: usize) -> &'a str {
    let cluster = clusters[index];
    &text[cluster.start..cluster.end]
}

/// 段落折行的唯一实现；`measure` / `measure_last` 缓存结果，`render` 消费缓存。
fn wrap_paragraph(
    metrics: &dyn TextMetrics,
    spans: &[Span],
    max_width: f32,
    typography: Option<&TypographyStyle>,
) -> (String, Vec<WrappedLine>) {
    let (paragraph_text, clusters) = collect_clusters(spans);
    if clusters.is_empty() {
        return (paragraph_text, vec![WrappedLine::default()]);
    }
    let measure = ParagraphMeasure::new(metrics, &paragraph_text, &clusters, typography);
    let measure_range = |start, end| measure.width(start, end);
    let paragraph_bidi = BidiInfo::new(&paragraph_text, None);
    let paragraph_has_rtl = paragraph_bidi.has_rtl();
    let mut lines = Vec::new();
    let newlines: Vec<usize> = clusters
        .iter()
        .enumerate()
        .filter_map(|(index, cluster)| cluster.is_newline.then_some(index))
        .collect();
    let mut newline_cursor = 0usize;
    let mut start = 0usize;
    while start < clusters.len() {
        let line_start = start;
        if clusters[line_start].is_newline {
            lines.push(WrappedLine::default());
            start += 1;
            continue;
        }
        while newline_cursor < newlines.len() && newlines[newline_cursor] < line_start {
            newline_cursor += 1;
        }
        let limit = newlines
            .get(newline_cursor)
            .copied()
            .unwrap_or(clusters.len());
        let max_end = max_fitting_end(&measure_range, line_start, limit, max_width);
        let mut end = max_end;
        if end < limit {
            // 优先在空格后断行；行首缩进不单独成行。
            let first_non_space = clusters[line_start..max_end]
                .iter()
                .position(|cluster| !cluster.is_space)
                .unwrap_or(max_end - line_start);
            let search_start = line_start + first_non_space;
            if search_start < max_end {
                if let Some(offset) = clusters[search_start..max_end]
                    .iter()
                    .rposition(|cluster| cluster.is_space)
                {
                    end = search_start + offset + 1;
                }
            }
        }
        // 避头尾：切点必须落在合法的 cluster 边界上，最多前后挪一格。
        // 这里用 cluster 下标而不是字节偏移，span 边界不会因为一张 span 被劈开。
        if end < limit {
            end = y901_ui::wrap::adjust_kinsoku_boundary(
                line_start,
                end,
                limit,
                |index| {
                    y901_ui::wrap::is_line_start_forbidden(cluster_text(
                        &paragraph_text,
                        &clusters,
                        index,
                    ))
                },
                |index| {
                    y901_ui::wrap::is_line_end_forbidden(cluster_text(
                        &paragraph_text,
                        &clusters,
                        index,
                    ))
                },
            );
        }
        let runs = line_runs(&clusters, line_start, end);
        let visual_runs = if paragraph_has_rtl {
            let paragraph_index = paragraph_bidi
                .paragraphs
                .iter()
                .position(|paragraph| {
                    paragraph.range.start <= line_start && line_start < paragraph.range.end
                })
                .unwrap_or(0);
            visual_line_runs(&paragraph_text, &runs, &paragraph_bidi, paragraph_index)
        } else {
            runs.clone()
        };
        lines.push(WrappedLine { runs, visual_runs });
        if end == limit && limit < clusters.len() {
            // 显式换行后的行首空白是缩进，必须保留。
            start = limit + 1;
            newline_cursor += 1;
        } else {
            // 自动折行把断点空白留在上一行或丢弃；下一行不以空白开头。
            start = end;
            if end < limit {
                while start < clusters.len() && clusters[start].is_space {
                    start += 1;
                }
            }
        }
        if start <= line_start {
            // 防御：`max_fitting_end` 至少前进一个簇，这里避免任何死循环。
            start = line_start + 1;
        }
    }
    // `y901_ui::wrap` / TextArea 的语义：末尾段落分隔符后还有一个空行。
    // 循环已经把前面的换行消费成空 WrappedLine，但最后一行的空行没有
    // “下一个内容”的机会，需要在这里补齐。
    if paragraph_text
        .chars()
        .next_back()
        .is_some_and(y901_ui::is_paragraph_separator)
    {
        lines.push(WrappedLine::default());
    }
    if lines.is_empty() {
        lines.push(WrappedLine::default());
    }
    (paragraph_text, lines)
}

/// 绘制一个已排好的段落。
fn draw_paragraph(
    ctx: &mut dyn RenderCtx,
    paragraph: &ParagraphLayout,
    x: f32,
    top: f32,
    fg: Color,
    fallback_line_h: f32,
    typography: Option<&TypographyStyle>,
) {
    let mut line_y = top;
    for (line_index, line) in paragraph.lines.iter().enumerate() {
        let baseline = paragraph.baselines.get(line_index).copied().unwrap_or(0.0);
        let mut pen_x = x;
        for run in &line.visual_runs {
            let text = &paragraph.text[run.start..run.end];
            if let Some(base) = typography {
                let styled = run.style.to_typography(base);
                let color = run.style.color.unwrap_or(fg);
                let style = crate::style::typography_text_style(&styled, color);
                pen_x += ctx.draw_text_line_styled(
                    Pos::new(pen_x, line_y),
                    baseline,
                    text,
                    &style,
                    &styled,
                    &[],
                    run.direction,
                );
            } else {
                let style = run.style.to_text_style(fg);
                pen_x +=
                    ctx.draw_text_directional(Pos::new(pen_x, line_y), text, &style, run.direction);
            }
        }
        line_y += paragraph
            .heights
            .get(line_index)
            .copied()
            .unwrap_or(fallback_line_h);
    }
}

impl Widget for StyledText {
    fn id(&self) -> &str {
        &self.id
    }
    fn flex(&self) -> y901_ui::FlexItem {
        self.item
    }

    /// 混合字号文本的墨迹余量：取**所有 span 字号里最大的那个**。
    ///
    /// 为什么不是默认 16px：`RichText` 的行高按每行最大 `size` 算，
    /// 所以溢出也由最大字号决定；用树级默认会低估 `InlineStyle::size(32)` 这类行。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        Some(Self::max_span_margin(
            metrics,
            &self.blocks,
            self.typography.as_ref(),
        ))
    }

    fn layout_version(&self) -> u64 {
        self.version
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let width = c.max.w;
        let height = self.relayout(metrics, width);
        c.constrain(Size::new(width, height))
    }

    fn measure_intrinsic(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let layout = std::mem::take(&mut self.layout);
        let layout_width = self.layout_width;
        let layout_pad = self.layout_pad;
        let layout_scale = self.layout_scale;
        let layout_generation = self.layout_generation;
        let layout_content_version = self.layout_content_version;
        let content_h = self.content_h;
        let ink_margin = self.ink_margin;
        let pad = self.pad;
        let code_pad = self.code_pad;

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.measure(metrics, constraints, cache)
        }));

        self.layout = layout;
        self.layout_width = layout_width;
        self.layout_pad = layout_pad;
        self.layout_scale = layout_scale;
        self.layout_generation = layout_generation;
        self.layout_content_version = layout_content_version;
        self.content_h = content_h;
        self.ink_margin = ink_margin;
        self.pad = pad;
        self.code_pad = code_pad;
        match result {
            Ok(size) => size,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn is_width_dependent_height(&self) -> bool {
        true
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Option<f32> {
        if self.layout.len() != self.blocks.len()
            || self.layout_width != Some(width)
            || self.layout_pad != Some(token_padding(metrics))
            || self.layout_scale != Some(normalized_scale(metrics))
            || self.layout_generation != Some(metrics.font_generation())
            || self.layout_content_version != self.version
        {
            self.relayout(metrics, width);
        }
        Some(self.content_h)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.is_empty() {
            return;
        }
        // 最终矩形宽度可能来自 flex/grid 的第二遍分配，与 measure 宽度不同。
        // 必须先按最终宽度重建，再消费 layout；否则会把旧折行直接画进新矩形。
        if self.layout.len() != self.blocks.len()
            || self.layout_width != Some(self.rect.w)
            || self.layout_pad != Some(token_padding(ctx))
            || self.layout_scale != Some(normalized_scale(ctx))
            || self.layout_generation != Some(ctx.font_generation())
            || self.layout_content_version != self.version
        {
            let width = self.rect.w;
            self.relayout(ctx, width);
        }
        // 横向仍裁到自身矩形：长行不能画到邻居身上（邻居只标自己脏区时，
        // 那些越界像素会被清掉却无人重画 → 残影/黑块）。
        //
        // **纵向必须按墨迹放宽**：行高是"行距"，大字号的下伸笔画（g/y/j）会落到
        // 最后一行行框之下；若只裁到 rect，它们会被自己的裁剪切掉 —— 这是渲染错误，
        // 不是"保护邻居"。放宽量与脏区外扩共用同一个 `ink_margin`。
        let m = self.ink_margin.max(0.0);
        ctx.push_clip(Rect::new(
            self.rect.x,
            self.rect.y - m,
            self.rect.w,
            self.rect.h + 2.0 * m,
        ));
        let theme = ctx.theme();
        // 文本颜色必须取 `TEXT` 槽位。
        // 早期写成 `PANEL`：一旦主题里 panel 的 fg 是深色（浅色面板），
        // 文字就与背景同色 → "代码画了但屏幕没字"。
        let fg = theme.style(y901_ui::Role::TEXT, y901_ui::State::Normal).fg;
        let line_h = Self::base_line_height(ctx, self.typography.as_ref());
        let wrap_width = self.wrap_width(self.rect.w);
        let code_bg = self.code_bg.unwrap_or_else(|| {
            theme
                .style(y901_ui::Role::PANEL, y901_ui::State::Hovered)
                .bg
        });

        for (bi, block) in self.blocks.iter().enumerate() {
            let Some(block_layout) = self.layout.get(bi) else {
                continue;
            };
            let top = self.rect.y + block_layout.y;
            let bh = block_layout.h;
            match block {
                Block::Paragraph(spans) => {
                    if let Some(paragraph) = &block_layout.paragraph {
                        draw_paragraph(
                            ctx,
                            paragraph,
                            self.rect.x + self.pad,
                            top,
                            fg,
                            line_h,
                            self.typography.as_ref(),
                        );
                    } else {
                        // 正常情况下 measure 一定缓存了折行结果；只有外部直接
                        // 构造/跳过 measure 时才走这里，仍用同一纯函数兜底。
                        let paragraph = Self::layout_paragraph(
                            ctx,
                            spans,
                            wrap_width,
                            line_h,
                            self.typography.as_ref(),
                        );
                        draw_paragraph(
                            ctx,
                            &paragraph,
                            self.rect.x + self.pad,
                            top,
                            fg,
                            line_h,
                            self.typography.as_ref(),
                        );
                    }
                }
                Block::Code { lines, .. } => {
                    ctx.fill_round_rect(
                        Rect::new(
                            self.rect.x + self.pad,
                            top,
                            self.rect.w - self.pad * 2.0,
                            bh,
                        ),
                        code_bg,
                        6.0,
                    );
                    match self.typography.as_ref() {
                        Some(typography) => {
                            let style = crate::style::typography_text_style(typography, fg);
                            let baseline = ctx.baseline_offset_styled(typography);
                            let baseline = if baseline.is_finite() {
                                baseline.max(0.0)
                            } else {
                                0.0
                            };
                            for (li, text) in lines.iter().enumerate() {
                                let y = top + self.code_pad + li as f32 * line_h;
                                ctx.draw_text_line_styled(
                                    Pos::new(self.rect.x + self.pad + self.code_pad, y),
                                    baseline,
                                    text,
                                    &style,
                                    typography,
                                    &[],
                                    TextDirection::Auto,
                                );
                            }
                        }
                        None => {
                            let style = TextStyle::fg(fg);
                            for (li, text) in lines.iter().enumerate() {
                                let y = top + self.code_pad + li as f32 * line_h;
                                ctx.draw_text(
                                    Pos::new(self.rect.x + self.pad + self.code_pad, y),
                                    text,
                                    &style,
                                );
                            }
                        }
                    }
                }
            }
        }
        ctx.pop_clip();
    }

    /// 语义角色：文本（旧实现默认 `panel` —— 读屏器把一段富文本念成"面板"）。
    fn role(&self) -> Role {
        Role::TEXT
    }

    fn semantics(&self) -> Semantics {
        let plain: String = self
            .blocks
            .iter()
            .map(|b| match b {
                Block::Paragraph(spans) => {
                    spans.iter().map(|s| s.text.as_str()).collect::<String>()
                }
                Block::Code { lines, .. } => lines.join("\n"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        // **名字与内容分开**（与 TextInput 同一规矩）：`value` 才是"里面写了什么"。
        // 旧实现把正文塞进 `label`，于是读屏器把整段文章念成控件名字，
        // 且 `value` 是空的 —— 外部工具读内容时什么都拿不到。
        Semantics::default().exposed(true).value(plain)
    }
}

/// 兼容别名：旧代码用 `RichText`，新代码请用 [`StyledText`]。
///
/// 为什么留着：它只是一个 `pub type`，不会带来任何行为差异；
/// 删掉它会让使用方的代码在升级时突然断裂，而改个名字并不值得那个代价。
pub type RichText = StyledText;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::ThemeTokens;
    use y901_ui::{
        FontLanguage, FontStyle, FontWeight, ShapedLineMetrics, Size, TextCaret, Theme,
        TypographyStyle,
    };

    struct CountingRuns {
        shaped_calls: Cell<usize>,
    }

    impl CountingRuns {
        fn new() -> Self {
            Self {
                shaped_calls: Cell::new(0),
            }
        }
    }

    #[derive(Default)]
    struct StrictFailureMetrics {
        measure_calls: Cell<usize>,
        full_shaped_calls: Cell<usize>,
    }

    impl TextMetrics for StrictFailureMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            self.measure_calls.set(self.measure_calls.get() + 1);
            Size::new(text.chars().count() as f32 * 777.0, 16.0)
        }

        fn shaped_line_full_directional(
            &self,
            _text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> Option<y901_ui::ShapedLineLayout> {
            self.full_shaped_calls.set(self.full_shaped_calls.get() + 1);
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

    impl TextMetrics for CountingRuns {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn shaped_line(
            &self,
            text: &str,
            _style: &TextStyle,
        ) -> Option<y901_ui::ShapedLineMetrics> {
            if text.is_empty() {
                return None;
            }
            self.shaped_calls.set(self.shaped_calls.get() + 1);
            let width = text.chars().count() as f32 * 8.0;
            let carets = y901_ui::cluster_boundaries(text)
                .into_iter()
                .map(|offset| TextCaret {
                    offset,
                    x: width - text[..offset].chars().count() as f32 * 8.0,
                })
                .collect();
            Some(y901_ui::ShapedLineMetrics { width, carets })
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct RenderRecorder {
        theme: Theme,
        scale: f32,
        generation: FontGeneration,
        char_width: f32,
        draws: Vec<String>,
        origins: Vec<(Pos, String)>,
        round_fills: Vec<(Rect, Color, f32)>,
    }

    impl Default for RenderRecorder {
        fn default() -> Self {
            Self {
                theme: Theme::DARK,
                scale: 1.0,
                generation: FontGeneration::legacy(0),
                char_width: 8.0,
                draws: Vec::new(),
                origins: Vec::new(),
                round_fills: Vec::new(),
            }
        }
    }

    impl TextMetrics for RenderRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * self.char_width * self.scale,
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

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for RenderRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.round_fills.push((rect, color, radius));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.origins.push((origin, text.to_string()));
            self.draws.push(text.to_string());
            self.measure_text(text, style).w
        }

        fn draw_text_directional(
            &mut self,
            origin: Pos,
            text: &str,
            style: &TextStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.origins.push((origin, text.to_string()));
            self.draws.push(text.to_string());
            self.measure_text(text, style).w
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    struct IntrinsicCacheLeaf {
        id: &'static str,
        measured: Rc<Cell<u32>>,
        rect: Rect,
    }

    impl IntrinsicCacheLeaf {
        fn new(id: &'static str, measured: Rc<Cell<u32>>) -> Self {
            Self {
                id,
                measured,
                rect: Rect::ZERO,
            }
        }
    }

    impl Widget for IntrinsicCacheLeaf {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.measured.set(self.measured.get() + 1);
            let width = if constraints.max.w.is_finite() {
                constraints.max.w.min(80.0)
            } else {
                200.0
            };
            constraints.constrain(Size::new(width, 10.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    struct IntrinsicCacheParent {
        child: Box<dyn Widget>,
    }

    impl Widget for IntrinsicCacheParent {
        fn id(&self) -> &str {
            "public-intrinsic-parent"
        }

        fn measure(
            &mut self,
            metrics: &dyn TextMetrics,
            constraints: Constraints,
            cache: &mut LayoutCache,
        ) -> Size {
            cache.measure(self.child.as_mut(), metrics, constraints)
        }

        fn max_content_size(&mut self, metrics: &dyn TextMetrics, cache: &mut LayoutCache) -> Size {
            cache.with_intrinsic(|cache| {
                let _ = cache.measure(
                    self.child.as_mut(),
                    metrics,
                    Constraints::loose(Size::new(f32::INFINITY, f32::INFINITY)),
                );
                Size::new(200.0, 10.0)
            })
        }

        fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
            self.child.arrange(rect, metrics, cache);
        }

        fn rect(&self) -> Rect {
            Rect::ZERO
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
        }
    }

    #[test]
    fn strict_shaping_failure_does_not_fall_back_to_run_measure() {
        let metrics = StrictFailureMetrics::default();
        let style = TextStyle::default();

        assert_eq!(
            measure_run(&metrics, "abc", &style, None, TextDirection::Ltr),
            0.0,
            "显式方向 shaped 失败不得回退 measure_text"
        );
        assert_eq!(metrics.measure_calls.get(), 0);
        assert_eq!(metrics.full_shaped_calls.get(), 0);

        let auto = StrictFailureMetrics::default();
        assert_eq!(
            measure_run(&auto, "abc", &style, None, TextDirection::Auto),
            0.0,
            "Auto 下完整 shaped 尝试失败也不得回退 measure_text"
        );
        assert_eq!(auto.measure_calls.get(), 0);
        assert_eq!(auto.full_shaped_calls.get(), 1);

        let wrapped = StrictFailureMetrics::default();
        let text = "مرحبا بالعالم";
        let (_, lines) = wrap_paragraph(&wrapped, &[Span::new(text)], 80.0, None);
        assert!(!lines.is_empty());
        assert_eq!(
            wrapped.measure_calls.get(),
            0,
            "RichText 折行全链都不得在严格失败后调用 legacy measure_text"
        );
    }

    #[test]
    fn rtl_wrap_reuses_one_run_probe_for_all_candidates() {
        let metrics = CountingRuns::new();
        let text = "مرحبا".repeat(128);
        let (_paragraph, lines) = wrap_paragraph(&metrics, &[Span::new(&text)], 80.0, None);

        assert!(lines.len() > 1);
        let rejoined: String = lines
            .iter()
            .flat_map(|line| line.runs.iter())
            .map(|run| &text[run.start..run.end])
            .collect();
        assert_eq!(rejoined, text, "折行不能丢失或重复文本");
        assert!(
            metrics.shaped_calls.get() <= 2,
            "单 run 段落应只做一次 full-run probe，实际 {} 次",
            metrics.shaped_calls.get()
        );
    }

    #[test]
    fn wrap_paragraph_splits_all_unicode_paragraph_separators() {
        let metrics = CountingRuns::new();
        let text = "ab\r\ncd\u{2028}ef\u{2029}gh";
        let (paragraph, lines) = wrap_paragraph(&metrics, &[Span::new(text)], 200.0, None);

        let visual: Vec<String> = lines
            .iter()
            .map(|line| {
                line.runs
                    .iter()
                    .map(|run| &text[run.start..run.end])
                    .collect()
            })
            .collect();
        assert_eq!(paragraph, text);
        assert_eq!(visual, vec!["ab", "cd", "ef", "gh"]);
    }

    #[test]
    fn code_block_push_and_append_use_the_same_unicode_line_splitting() {
        fn code_lines(widget: &StyledText) -> Vec<String> {
            match &widget.blocks()[0] {
                Block::Code { lines, .. } => lines.clone(),
                Block::Paragraph(_) => panic!("expected code block"),
            }
        }

        let mut direct = StyledText::new("direct");
        direct.push_code("text", "a\u{0085}b\r\n");

        let mut streamed = StyledText::new("streamed");
        streamed.push_code("text", "");
        streamed.append_code_text("a\u{0085}b\r\n");

        let expected = vec!["a".to_string(), "b".to_string(), String::new()];
        assert_eq!(code_lines(&direct), expected);
        assert_eq!(
            code_lines(&streamed),
            code_lines(&direct),
            "push_code 与 append_code_text 的切行/尾行语义必须一致"
        );

        direct.append_code_text("tail");
        streamed.append_code_text("tail");
        assert_eq!(
            code_lines(&direct),
            vec!["a".to_string(), "b".to_string(), "tail".to_string()],
            "尾随换行后的下一段必须落到新行，不能拼到上一行"
        );
        assert_eq!(code_lines(&streamed), code_lines(&direct));

        let mut split_crlf = StyledText::new("split-crlf");
        split_crlf.push_code("text", "a\r");
        split_crlf.append_code_text("");
        split_crlf.append_code_text("\nb");
        assert_eq!(
            code_lines(&split_crlf),
            vec!["a".to_string(), "b".to_string()],
            "CRLF 跨两次流式追加也必须只产生一个换行"
        );

        let mut split_two = StyledText::new("split-two-newlines");
        split_two.push_code("text", "a\r");
        split_two.append_code_text("\r\nb");
        assert_eq!(
            code_lines(&split_two),
            vec!["a".to_string(), String::new(), "b".to_string()],
            "孤立 CR 后跟新的 CRLF 必须产生两条换行"
        );

        let mut empty = StyledText::new("empty");
        empty.push_code("text", "");
        assert_eq!(code_lines(&empty), vec![String::new()]);
    }

    #[test]
    fn height_for_width_rebuilds_wrap_cache_at_final_width() {
        let mut text = StyledText::new("rich");
        text.push_text("aaaa bbbb cccc dddd eeee");
        let metrics = CountingRuns::new();
        let mut cache = LayoutCache::new();

        let wide = text.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert!(text.is_width_dependent_height());
        assert_eq!(text.layout_width, Some(400.0));
        assert_eq!(text.layout[0].paragraph.as_ref().unwrap().lines.len(), 1);

        let narrow = text
            .height_for_width(&metrics, 60.0, &mut cache)
            .expect("富文本高度依赖最终宽度");
        assert!(narrow > wide.h, "窄宽度必须产生更多折行");
        assert_eq!(text.content_height(), narrow);
        assert_eq!(text.layout_width, Some(60.0));
        assert!(
            text.layout[0].paragraph.as_ref().unwrap().lines.len() > 1,
            "height_for_width 必须重建段落折行，而不是复用旧宽度"
        );
    }

    #[test]
    fn rich_text_padding_and_layout_cache_consume_theme_tokens() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.padding_y = 10.0;
        let custom_theme = Theme::DARK.with_tokens(tokens);
        let custom_metrics = RenderRecorder {
            theme: custom_theme,
            ..RenderRecorder::default()
        };
        let mut text = StyledText::new("rich-tokens");
        text.push_text("hello");
        text.push_code("text", "a\nb");
        let mut cache = LayoutCache::new();
        let measured = text.measure(
            &custom_metrics,
            Constraints::loose(Size::new(200.0, 400.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(200.0, 88.0));
        assert_eq!(text.pad, 10.0);
        assert_eq!(text.code_pad, 10.0);
        assert_eq!(text.layout[0].y, 10.0);
        assert_eq!(text.layout[1].y, 26.0);

        text.arrange(
            Rect::new(0.0, 20.0, 200.0, 88.0),
            &custom_metrics,
            &mut cache,
        );
        let mut recorder = RenderRecorder {
            theme: custom_theme,
            ..RenderRecorder::default()
        };
        text.render(&mut recorder);
        assert!(recorder
            .origins
            .iter()
            .any(|(origin, drawn)| *origin == Pos::new(10.0, 30.0) && drawn == "hello"));
        assert!(recorder.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(10.0, 46.0, 180.0, 52.0) && *radius == 6.0
        }));
        assert!(recorder
            .origins
            .iter()
            .any(|(origin, drawn)| *origin == Pos::new(20.0, 56.0) && drawn == "a"));
        assert!(recorder
            .origins
            .iter()
            .any(|(origin, drawn)| *origin == Pos::new(20.0, 72.0) && drawn == "b"));

        let default_metrics = RenderRecorder::default();
        let mut recorder = RenderRecorder::default();
        text.render(&mut recorder);
        assert!(
            recorder
                .origins
                .iter()
                .any(|(origin, drawn)| *origin == Pos::new(6.0, 26.0) && drawn == "hello"),
            "render 必须在令牌变化后重建布局，不能沿用旧 padding 折行"
        );
        assert!(recorder
            .round_fills
            .iter()
            .any(|(rect, _, _)| { *rect == Rect::new(6.0, 42.0, 188.0, 44.0) }));

        assert_eq!(
            text.height_for_width(&custom_metrics, 200.0, &mut cache),
            Some(88.0)
        );
        assert_eq!(text.pad, 10.0);
        assert_eq!(
            text.height_for_width(&default_metrics, 200.0, &mut cache),
            Some(72.0)
        );
        assert_eq!(text.pad, 6.0);
    }

    #[test]
    fn render_rebuilds_layout_when_arranged_width_changes() {
        let mut text = StyledText::new("rich");
        text.push_text("aaaa bbbb cccc dddd eeee");
        let metrics = CountingRuns::new();
        let mut cache = LayoutCache::new();
        let wide = text.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        text.arrange(Rect::new(0.0, 0.0, 60.0, wide.h), &metrics, &mut cache);

        let mut ctx = RenderRecorder::default();
        text.render(&mut ctx);

        assert_eq!(text.layout_width, Some(60.0));
        assert_eq!(text.layout_content_version, text.version);
        assert!(
            text.layout[0].paragraph.as_ref().unwrap().lines.len() > 1,
            "render 必须先按最终 rect 宽度重建，不能消费 measure 宽度布局"
        );
        assert!(
            ctx.draws.len() > 1,
            "最终宽度下应绘制多行，而不是旧宽度的一整行"
        );
    }

    #[test]
    fn render_only_scale_and_generation_changes_rebuild_rich_layout() {
        let mut text = StyledText::new("rich-scale");
        text.push_text("aaaa bbbb cccc dddd");
        text.push_code("text", "a\nb");
        let mut cache = LayoutCache::new();
        let base = RenderRecorder::default();
        let measured = text.measure(
            &base,
            Constraints::loose(Size::new(160.0, 400.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(160.0, 88.0));
        text.arrange(Rect::new(0.0, 0.0, 160.0, measured.h), &base, &mut cache);

        let generation = FontGeneration::legacy(7);
        let mut scaled = RenderRecorder {
            scale: 2.0,
            generation,
            ..RenderRecorder::default()
        };
        text.render(&mut scaled);

        assert_eq!(text.layout_scale, Some(2.0));
        assert_eq!(text.layout_generation, Some(generation));
        assert_eq!(text.pad, 12.0);
        assert_eq!(text.code_pad, 12.0);
        assert_eq!(text.content_height(), 240.0);
        assert_eq!(text.layout[0].h, 128.0, "缩放后段落必须按 4 行重建");
        assert_eq!(text.layout[1].y, 140.0);
        assert_eq!(text.layout[1].h, 88.0);

        for (origin, drawn) in [
            (Pos::new(12.0, 12.0), "aaaa "),
            (Pos::new(12.0, 44.0), "bbbb "),
            (Pos::new(12.0, 76.0), "cccc "),
            (Pos::new(12.0, 108.0), "dddd"),
        ] {
            assert!(
                scaled
                    .origins
                    .iter()
                    .any(|(existing, text)| *existing == origin && text == drawn),
                "2x 段落行原点/文本不匹配：{origin:?} {drawn:?} in {:?}",
                scaled.origins
            );
        }
        assert!(scaled.round_fills.iter().any(|(rect, _, radius)| {
            *rect == Rect::new(12.0, 140.0, 136.0, 88.0) && *radius == 6.0
        }));
        assert!(scaled
            .origins
            .iter()
            .any(|(origin, drawn)| *origin == Pos::new(24.0, 152.0) && drawn == "a"));
        assert!(scaled
            .origins
            .iter()
            .any(|(origin, drawn)| *origin == Pos::new(24.0, 184.0) && drawn == "b"));
    }

    #[test]
    fn render_rebuilds_wrap_cache_when_font_generation_changes() {
        let mut text = StyledText::new("rich-generation");
        text.push_text("aaaa bbbb cccc");
        let mut cache = LayoutCache::new();
        let base = RenderRecorder::default();
        let measured = text.measure(
            &base,
            Constraints::loose(Size::new(140.0, 400.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(140.0, 28.0));
        text.arrange(Rect::new(0.0, 0.0, 140.0, measured.h), &base, &mut cache);
        assert_eq!(
            text.layout[0].paragraph.as_ref().unwrap().lines.len(),
            1,
            "1x 宽度下整段一行"
        );

        let generation = FontGeneration::legacy(9);
        let mut wider = RenderRecorder {
            generation,
            char_width: 20.0,
            ..RenderRecorder::default()
        };
        text.render(&mut wider);

        assert_eq!(text.layout_scale, Some(1.0));
        assert_eq!(text.layout_generation, Some(generation));
        assert_eq!(text.pad, 6.0);
        assert_eq!(text.content_height(), 60.0);
        assert_eq!(
            text.layout[0].paragraph.as_ref().unwrap().lines.len(),
            3,
            "同 DPI 换字体 generation 后必须按新宽度重新折行"
        );
        for (origin, drawn) in [
            (Pos::new(6.0, 6.0), "aaaa "),
            (Pos::new(6.0, 22.0), "bbbb "),
            (Pos::new(6.0, 38.0), "cccc"),
        ] {
            assert!(
                wider
                    .origins
                    .iter()
                    .any(|(existing, text)| *existing == origin && text == drawn),
                "新 generation 行原点/文本不匹配：{origin:?} {drawn:?} in {:?}",
                wider.origins
            );
        }
    }

    #[test]
    fn intrinsic_query_preserves_rich_text_layout_and_render_state() {
        let mut text = StyledText::new("rich-intrinsic");
        text.push_text("aaaa bbbb cccc dddd eeee");
        let metrics = CountingRuns::new();
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(400.0, 400.0));

        let measured = text.measure(&metrics, formal, &mut cache);
        let formal_h = text.content_height();
        let formal_layout_width = text.layout_width;
        assert_eq!(formal_layout_width, Some(400.0));

        let _ = text.max_content_size(&metrics, &mut cache);
        assert_eq!(
            text.layout_width, formal_layout_width,
            "intrinsic 查询不得提交 layout_width"
        );
        assert_eq!(
            text.content_height(),
            formal_h,
            "intrinsic 查询不得提交 content_h"
        );
        assert_eq!(text.layout_content_version, text.version);

        let narrow = text
            .height_for_width(&metrics, 60.0, &mut cache)
            .expect("富文本高度依赖最终宽度");
        assert!(narrow > measured.h, "窄宽度必须产生更多折行");
        assert_eq!(text.content_height(), narrow);
        assert_eq!(text.layout_width, Some(60.0));

        text.arrange(Rect::new(0.0, 0.0, 60.0, narrow), &metrics, &mut cache);
        assert_eq!(text.rect(), Rect::new(0.0, 0.0, 60.0, narrow));

        let mut ctx = RenderRecorder::default();
        text.render(&mut ctx);
        assert!(ctx.draws.len() > 1, "查询后仍应按最终宽度绘制多行");
        assert_eq!(text.layout_width, Some(60.0));
        assert_eq!(text.layout_content_version, text.version);
    }

    #[test]
    fn public_with_intrinsic_keeps_formal_child_cache_hit() {
        let measured = Rc::new(Cell::new(0));
        let mut parent = IntrinsicCacheParent {
            child: Box::new(IntrinsicCacheLeaf::new(
                "public-intrinsic-leaf",
                measured.clone(),
            )),
        };
        let metrics = CountingRuns::new();
        let mut cache = LayoutCache::new();
        let formal = Constraints::loose(Size::new(100.0, 100.0));

        assert_eq!(
            cache.measure(parent.child.as_mut(), &metrics, formal),
            Size::new(80.0, 10.0)
        );
        assert_eq!(measured.get(), 1);

        assert_eq!(
            parent.max_content_size(&metrics, &mut cache),
            Size::new(200.0, 10.0)
        );
        assert_eq!(measured.get(), 2, "外部父控件应实际发起一次 query measure");

        assert_eq!(
            cache.measure(parent.child.as_mut(), &metrics, formal),
            Size::new(80.0, 10.0)
        );
        assert_eq!(
            measured.get(),
            2,
            "public with_intrinsic 不得用 query 结果覆盖正式 Entry"
        );
    }

    #[derive(Clone, Debug, PartialEq)]
    struct StyledRichDraw {
        origin: Pos,
        baseline_offset: f32,
        text: String,
        fg: Color,
        typography: TypographyStyle,
        direction: TextDirection,
    }

    struct StyledRichRecorder {
        theme: Theme,
        styled_shape_calls: Cell<usize>,
        styled_measure_calls: Cell<usize>,
        legacy_measure_calls: Cell<usize>,
        legacy_draw_calls: Cell<usize>,
        styled_draws: Vec<StyledRichDraw>,
    }

    impl Default for StyledRichRecorder {
        fn default() -> Self {
            Self {
                theme: Theme::DARK,
                styled_shape_calls: Cell::new(0),
                styled_measure_calls: Cell::new(0),
                legacy_measure_calls: Cell::new(0),
                legacy_draw_calls: Cell::new(0),
                styled_draws: Vec::new(),
            }
        }
    }

    impl TextMetrics for StyledRichRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            self.legacy_measure_calls
                .set(self.legacy_measure_calls.get() + 1);
            Size::new(text.chars().count() as f32 * 777.0, 16.0)
        }

        fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
            self.styled_measure_calls
                .set(self.styled_measure_calls.get() + 1);
            Size::new(text.chars().count() as f32 * 10.0, 24.0)
        }

        fn shaped_line_directional_styled(
            &self,
            text: &str,
            _style: &TypographyStyle,
            _direction: TextDirection,
        ) -> Option<ShapedLineMetrics> {
            self.styled_shape_calls
                .set(self.styled_shape_calls.get() + 1);
            let width = text.len() as f32 * 10.0;
            let carets = (0..=text.len())
                .map(|offset| TextCaret {
                    offset,
                    x: offset as f32 * 10.0,
                })
                .collect();
            Some(ShapedLineMetrics { width, carets })
        }

        fn styled_metrics_supported(&self) -> bool {
            true
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
            let size = style.size().unwrap_or(16.0);
            if style.weight().get() >= FontWeight::BOLD.get() {
                size + 4.0
            } else {
                size
            }
        }

        fn baseline_offset_styled(&self, style: &TypographyStyle) -> f32 {
            style.size().unwrap_or(16.0)
        }

        fn ink_bounds_styled(&self, style: &TypographyStyle) -> (f32, f32) {
            (0.0, style.size().unwrap_or(16.0) + 10.0)
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for StyledRichRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.legacy_draw_calls.set(self.legacy_draw_calls.get() + 1);
            text.chars().count() as f32 * 10.0
        }

        fn draw_text_directional(
            &mut self,
            _origin: Pos,
            text: &str,
            _style: &TextStyle,
            _direction: TextDirection,
        ) -> f32 {
            self.legacy_draw_calls.set(self.legacy_draw_calls.get() + 1);
            text.chars().count() as f32 * 10.0
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_text_line_styled(
            &mut self,
            origin: Pos,
            baseline_offset: f32,
            text: &str,
            style: &TextStyle,
            typography: &TypographyStyle,
            _runs: &[y901_ui::TextRun],
            direction: TextDirection,
        ) -> f32 {
            self.styled_draws.push(StyledRichDraw {
                origin,
                baseline_offset,
                text: text.to_string(),
                fg: style.fg,
                typography: typography.clone(),
                direction,
            });
            text.chars().count() as f32 * 10.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn typography_rich_text_uses_styled_measure_per_span_axes_and_styled_draw() {
        let language = FontLanguage::parse("tr").expect("Turkish language tag");
        let base = TypographyStyle::new("Y901 Audit Sans")
            .with_size(18.0)
            .with_language(language.clone());
        let custom_color = Color::rgba(0.9, 0.2, 0.1, 1.0);
        let mut text = StyledText::new("rich-typography").typography(base.clone());
        text.push_paragraph(vec![
            Span::new("ab"),
            Span::styled(
                "cd",
                InlineStyle {
                    bold: true,
                    italic: true,
                    color: Some(custom_color),
                    size: Some(24.0),
                },
            ),
        ]);

        let metrics = StyledRichRecorder::default();
        let mut cache = LayoutCache::new();
        let measured = text.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 40.0);
        assert!(metrics.styled_shape_calls.get() >= 2);
        assert_eq!(metrics.legacy_measure_calls.get(), 0);
        let overflow = text.ink_overflow(&metrics).expect("styled ink overflow");
        assert!(overflow.is_finite() && overflow > 0.0);

        text.arrange(Rect::new(0.0, 0.0, 200.0, measured.h), &metrics, &mut cache);
        let mut ctx = StyledRichRecorder::default();
        text.render(&mut ctx);

        assert_eq!(ctx.legacy_draw_calls.get(), 0);
        assert_eq!(ctx.styled_draws.len(), 2);
        let plain = &ctx.styled_draws[0];
        assert_eq!(plain.text, "ab");
        assert_eq!(plain.origin, Pos::new(6.0, 6.0));
        assert_eq!(plain.baseline_offset, 24.0);
        assert_eq!(plain.typography, base);
        assert_eq!(plain.typography.language(), Some(&language));
        assert_eq!(
            plain.fg,
            Theme::DARK.style(Role::TEXT, y901_ui::State::Normal).fg
        );
        let styled = &ctx.styled_draws[1];
        assert_eq!(styled.text, "cd");
        assert_eq!(styled.origin, Pos::new(26.0, 6.0));
        assert_eq!(styled.baseline_offset, 24.0);
        assert_eq!(styled.typography.weight(), FontWeight::BOLD);
        assert_eq!(styled.typography.style(), FontStyle::Italic);
        assert_eq!(styled.typography.size(), Some(24.0));
        assert_eq!(styled.typography.language(), Some(&language));
        assert_eq!(styled.fg, custom_color);
    }

    #[test]
    fn typography_rich_text_wraps_with_styled_metrics_and_draws_each_line() {
        let base = TypographyStyle::new("Y901 Audit Sans").with_size(18.0);
        let mut text = StyledText::new("rich-typography-wrap").typography(base.clone());
        text.push_text("aa bb");

        let metrics = StyledRichRecorder::default();
        let mut cache = LayoutCache::new();
        let measured = text.measure(
            &metrics,
            Constraints::loose(Size::new(32.0, 200.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 48.0);
        assert!(metrics.styled_shape_calls.get() > 0);
        assert_eq!(metrics.legacy_measure_calls.get(), 0);
        assert_eq!(
            text.layout[0]
                .paragraph
                .as_ref()
                .expect("paragraph layout")
                .lines
                .len(),
            2
        );

        text.arrange(Rect::new(0.0, 0.0, 32.0, measured.h), &metrics, &mut cache);
        let mut ctx = StyledRichRecorder::default();
        text.render(&mut ctx);

        assert_eq!(ctx.legacy_draw_calls.get(), 0);
        assert_eq!(ctx.styled_draws.len(), 2);
        assert_eq!(ctx.styled_draws[0].text, "aa");
        assert_eq!(ctx.styled_draws[0].origin, Pos::new(6.0, 6.0));
        assert_eq!(ctx.styled_draws[1].text, "bb");
        assert_eq!(ctx.styled_draws[1].origin, Pos::new(6.0, 24.0));
        assert!(ctx
            .styled_draws
            .iter()
            .all(|call| call.typography == base && call.baseline_offset == 18.0));
    }

    #[test]
    fn typography_rich_text_code_block_uses_styled_hook_and_line_height() {
        let base = TypographyStyle::new("Y901 Audit Sans").with_size(18.0);
        let mut text = StyledText::new("rich-typography-code").typography(base.clone());
        text.push_code("rust", "let\nx");

        let metrics = StyledRichRecorder::default();
        let mut cache = LayoutCache::new();
        let measured = text.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 200.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 60.0);
        assert_eq!(metrics.styled_shape_calls.get(), 0);
        assert_eq!(metrics.legacy_measure_calls.get(), 0);

        text.arrange(Rect::new(0.0, 0.0, 200.0, measured.h), &metrics, &mut cache);
        let mut ctx = StyledRichRecorder::default();
        text.render(&mut ctx);

        assert_eq!(ctx.legacy_draw_calls.get(), 0);
        assert_eq!(ctx.styled_draws.len(), 2);
        assert_eq!(ctx.styled_draws[0].text, "let");
        assert_eq!(ctx.styled_draws[0].origin, Pos::new(12.0, 12.0));
        assert_eq!(ctx.styled_draws[0].baseline_offset, 18.0);
        assert_eq!(ctx.styled_draws[0].direction, TextDirection::Auto);
        assert_eq!(ctx.styled_draws[1].text, "x");
        assert_eq!(ctx.styled_draws[1].origin, Pos::new(12.0, 30.0));
        assert!(ctx
            .styled_draws
            .iter()
            .all(|call| call.typography == base && call.baseline_offset == 18.0));
    }

    #[test]
    fn legacy_rich_text_without_typography_never_uses_styled_hooks() {
        let mut text = StyledText::new("rich-legacy");
        text.push_text("legacy");
        let metrics = StyledRichRecorder::default();
        let mut cache = LayoutCache::new();
        let measured = text.measure(
            &metrics,
            Constraints::loose(Size::new(6000.0, 200.0)),
            &mut cache,
        );
        assert_eq!(measured.h, 28.0);
        assert!(metrics.legacy_measure_calls.get() > 0);
        assert_eq!(metrics.styled_shape_calls.get(), 0);
        assert_eq!(metrics.styled_measure_calls.get(), 0);

        text.arrange(
            Rect::new(0.0, 0.0, 6000.0, measured.h),
            &metrics,
            &mut cache,
        );
        let mut ctx = StyledRichRecorder::default();
        text.render(&mut ctx);

        assert!(ctx.legacy_draw_calls.get() > 0);
        assert!(ctx.styled_draws.is_empty());
    }
}
