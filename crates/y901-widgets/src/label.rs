//! 官方组件：文本标签。
//!
//! 只做一件事：把一段文字画出来。它是"如何写一个 Widget"的最小样本。

use std::sync::Arc;

use y901_ui::{
    Color, Constraints, EventCtx, EventResult, FlexItem, LaidOutText, LiveRegion, MountCtx, Pos,
    Rect, RenderCtx, Role, Semantics, Size, State, TextAlign, TextLayoutCache, TextLayoutOptions,
    TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

/// 静态文本；挂上 `Signal` 后由数据源驱动更新。
pub struct TextLabel {
    id: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    text: String,
    /// 可选的响应式来源：挂载后由 Signal 驱动文本。
    signal: Option<y901_ui::Signal<String>>,
    color: Color,
    /// `true` = 应用显式调用过 `.color(..)` 或 `set_color` 动作；
    /// 未显式设置时正文前景色跟随主题 `TEXT` 槽。
    color_explicit: bool,
    /// 是否加粗（UI 字重层级）。
    ///
    /// **为何只加粗不加字号**：`TextStyle` 目前没有 `size` 字段
    /// （字号来自全局 `FontConfig.size`），加字号需动框架度量链路与像素基准。
    /// 加粗只影响刷字字形选择，**不改度量口径**；但字形变粗会使
    /// `measure_text` 的宽度**变大**（见 `measure()`）。
    bold: bool,
    /// **字号**（逻辑像素）；`None` = 引擎默认字号。
    ///
    /// 与 `bold` 一样，它同时影响**度量**与**绘制** —— 两处必须同源
    /// （见 `to_text_style()`），否则宽度按默认算、绘制按实际字号画，布局错位。
    size: Option<f32>,
    /// 可选的完整 Typography 样式。
    ///
    /// 未设置时继续走旧 `TextStyle` 路径；设置后字体轴（family / weight / style /
    /// fallback / language / line-height）以此为准，颜色、背景与装饰仍来自
    /// `TextLabel` 的既有字段。
    typography: Option<TypographyStyle>,
    item: FlexItem,
    rect: Rect,
    /// **是否按可用宽度折行**。
    ///
    /// 默认关闭：原有行为是「一行画到底，溢出由父容器裁」。开启后 `measure` 的高度
    /// 变为「行数 × 行高」，`render` 用与 `measure` 相同的公式逐行绘制。
    wrap: bool,
    /// 无障碍实时区域级别。`Off` = 普通静态文本（默认）。
    ///
    /// 状态行这类"内容会变、但不该抢焦点"的文本应设为 `Polite`：
    /// 文本变化后由平台发 live region 事件，读屏器才会主动播报。
    live: LiveRegion,
    /// 最多显示的视觉行数；`None` 或 `Some(0)` 表示不限制。
    ///
    /// 只在 `wrap(true)` 时有意义：不折行的标签永远只有一行。
    max_lines: Option<usize>,
    /// 超出 `max_lines` 时在最后一行末尾追加 `…` 并裁到可用宽度以内。
    ellipsis: bool,
    /// 下划线（默认关）。
    underline: bool,
    /// 删除线（默认关）。
    strike_through: bool,
    /// 是否把绘制裁到控件矩形内（默认开）。
    clip: bool,
    /// 控件级排版选项（对齐 / 首行缩进 / 段间距）。
    layout_options: TextLayoutOptions,
    layout_cache: TextLayoutCache,
    /// 上一次截断显示文本的缓存（源文本 / 宽度 / 样式 / 行数上限都不变时复用）。
    display_cache: Option<DisplayCache>,
    /// 最近一次排版得到的自然高度与首基线（供父 Flex 的 baseline 对齐换算）。
    natural_layout_height: f32,
    first_baseline: Option<f32>,
}

/// 截断显示文本的缓存键与结果。
struct DisplayCache {
    source: String,
    width_bits: u32,
    size_bits: Option<u32>,
    bold: bool,
    max_lines: Option<usize>,
    ellipsis: bool,
    wrap_mode: y901_ui::WrapMode,
    typography: Option<TypographyStyle>,
    output: String,
}

impl TextLabel {
    /// 新建静态文本标签。
    ///
    /// 输入：`id`（树内唯一）、`text`（初始文本）。
    /// 返回：未挂载的组件；不带 Signal（文本不会自动更新）。
    /// 副作用：无。
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            id,
            key,
            text: text.into(),
            signal: None,
            color: Color::WHITE,
            color_explicit: false,
            bold: false,
            size: None,
            typography: None,
            item: FlexItem::default(),
            rect: Rect::ZERO,
            wrap: false,
            live: LiveRegion::Off,
            max_lines: None,
            ellipsis: false,
            underline: false,
            strike_through: false,
            clip: true,
            layout_options: TextLayoutOptions::new(),
            layout_cache: TextLayoutCache::new(),
            display_cache: None,
            natural_layout_height: 0.0,
            first_baseline: None,
        }
    }

    /// 绑定一个 `Signal<String>`：值变化 → 框架自动标脏重绘。
    pub fn bind(mut self, signal: y901_ui::Signal<String>) -> Self {
        self.text = signal.get();
        self.signal = Some(signal);
        self
    }

    /// 当前应显示的文本（优先取 Signal）。
    fn current_text(&self) -> String {
        match &self.signal {
            Some(sig) => sig.get(),
            None => self.text.clone(),
        }
    }

    /// 覆盖文字颜色。
    ///
    /// 返回：自身。副作用：无（下次绘制生效；颜色不进脏区计算，
    /// 因此单独改颜色需要调用方自行 `invalidate`）。
    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self.color_explicit = true;
        self
    }

    /// 加粗文本（字重层级）。
    ///
    /// 返回：自身。副作用：无（下次绘制/布局生效）。
    /// **注意**：加粗后字形变宽，`measure()` 返回的宽度会变大，
    /// 若容器宽度刚好卡着，可能引入截断（由使用方评估）。
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// 设置字号（逻辑像素）。
    ///
    /// 返回：自身。副作用：无（下次布局/绘制生效）。
    /// 字号变大会使 `measure()` 返回的宽高都变大。
    pub fn size(mut self, px: f32) -> Self {
        self.size = Some(px);
        self
    }

    /// 设置完整 Typography 样式。
    ///
    /// 返回：自身。副作用：无（下次布局/绘制生效）。
    /// 字体轴以 `style` 为准；颜色、背景、下划线与删除线继续由本控件的既有设置
    /// 提供。未调用本方法时保持默认旧 `TextStyle` 路径逐像素不变。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self.layout_cache.clear();
        self.display_cache = None;
        self
    }

    /// **按可用宽度折行**（默认关）。
    ///
    /// 开启后 `measure` 的高度 = 行数 × 行高，`render` 逐行绘制；
    /// 关闭时保持「一行画到底，溢出由父容器裁」的老行为。
    pub fn wrap(mut self, on: bool) -> Self {
        self.wrap = on;
        self
    }

    /// 限制最多显示的视觉行数（默认不限制）。
    ///
    /// 只在 [`TextLabel::wrap`] 开启时有意义；超出部分直接丢弃。
    /// `0` 视为不限制，避免调用方用 0 表示“隐藏”时得到意外空标签。
    pub fn max_lines(mut self, lines: usize) -> Self {
        self.max_lines = (lines > 0).then_some(lines);
        self.layout_cache.clear();
        self.display_cache = None;
        self
    }

    /// 超出 `max_lines` 时在最后一行末尾追加 `…`（默认关闭）。
    ///
    /// 省略号会按可用宽度裁剪到最后一个能放下的字素簇；单个 `…`
    /// 本身比可用宽度还宽时保留它，避免出现空行。
    pub fn ellipsis(mut self, on: bool) -> Self {
        self.ellipsis = on;
        self.layout_cache.clear();
        self.display_cache = None;
        self
    }

    /// 给文本加下划线（默认关闭）。
    ///
    /// 下划线由后端按行绘制，行尾空白不画线；与 `TextStyle::underline`
    /// 的既有像素语义一致。
    pub fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    /// 给文本加删除线（默认关闭）。
    pub fn strike_through(mut self) -> Self {
        self.strike_through = true;
        self
    }

    /// 是否把文本绘制裁剪到控件矩形内（默认开启）。
    ///
    /// 关闭后由父级裁剪兜底，适合需要故意溢出绘制（例如局部描边）的场景；
    /// 常规标签保持开启，避免不折行的长文本画到相邻控件上。
    pub fn clip(mut self, on: bool) -> Self {
        self.clip = on;
        self
    }

    /// 设置自动折行策略（默认 [`y901_ui::WrapMode::Word`]）。
    ///
    /// `Character` 只在字素簇边界断行，适合代码/URL；`NoWrap` 等价于
    /// 关闭自动折行（仍保留显式换行）。本设置只在 [`TextLabel::wrap`]
    /// 开启时影响排版宽度。
    pub fn wrap_mode(mut self, mode: y901_ui::WrapMode) -> Self {
        self.layout_options.wrap_mode = mode;
        self.layout_cache.clear();
        self.display_cache = None;
        self
    }

    /// 设置段落基础方向（默认 [`y901_ui::TextDirection::Auto`]）。
    ///
    /// `Auto` 逐段执行 Unicode Bidi P2/P3；显式 `Ltr`/`Rtl` 用于把中性
    /// 标点放进指定方向的上下文。
    pub fn direction(mut self, direction: y901_ui::TextDirection) -> Self {
        self.layout_options.direction = direction;
        self.layout_cache.clear();
        self
    }

    /// 设置行内水平对齐（默认左对齐）。
    ///
    /// 居中/右对齐以有限可用宽度为容器；不折行的标签宽度就是内容宽度，
    /// 因此需要父级给出明确宽度才会看到位移。
    pub fn align(mut self, align: TextAlign) -> Self {
        self.layout_options.align = align;
        self.layout_cache.clear();
        self
    }

    /// 设置每个段落首行的左缩进（逻辑像素，负数/非有限按 0）。
    pub fn first_line_indent(mut self, indent: f32) -> Self {
        self.layout_options.first_line_indent = if indent.is_finite() {
            indent.max(0.0)
        } else {
            0.0
        };
        self.layout_cache.clear();
        self
    }

    /// 设置段与段之间的额外垂直间距（逻辑像素，负数/非有限按 0）。
    pub fn paragraph_spacing(mut self, spacing: f32) -> Self {
        self.layout_options.paragraph_spacing = if spacing.is_finite() {
            spacing.max(0.0)
        } else {
            0.0
        };
        self.layout_cache.clear();
        self
    }

    /// 标记为无障碍实时区域（默认 `Off`）。
    ///
    /// 只影响无障碍树；视觉不变。`Polite` 让读屏器在空闲时播报变化，
    /// `Assertive` 会打断当前朗读 —— 状态行通常用 `Polite`。
    pub fn live(mut self, live: LiveRegion) -> Self {
        self.live = live;
        self
    }

    /// 设置 flex 伸缩参数。
    ///
    /// 返回：自身。副作用：无（父容器测量时读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// **本控件的文本样式**。
    ///
    /// 为何提取成方法：`measure()` 与 `render()` **必须用同一份样式**。
    /// 两处各写一份的后果是——漏传 `bold` 就宽度少算，
    /// 漏传 `size` 就行高不足，都是"布局与绘制分家"。
    fn to_text_style(&self) -> TextStyle {
        let mut ts = TextStyle::fg(self.color);
        if self.bold {
            ts = ts.bold();
        }
        if let Some(px) = self.size {
            ts = ts.size(px);
        }
        if self.underline {
            ts = ts.underline();
        }
        if self.strike_through {
            ts = ts.strike_through();
        }
        ts
    }

    fn styled_text_style(&self, typography: &TypographyStyle) -> TextStyle {
        let mut style = self.to_text_style();
        style.size = typography.size();
        style.bold = typography.weight().get() >= 600;
        style.italic = matches!(
            typography.style(),
            y901_ui::FontStyle::Italic | y901_ui::FontStyle::Oblique
        );
        style
    }

    /// 取（或更新）当前宽度下的比例排版结果。
    ///
    /// 宽度按 `wrap` 语义规范化：非有限或非正数等价于"不自动折行"，
    /// 与 `y901_ui::wrap` 及 `ProportionalEngine` 保持一致。
    fn layout_for_width(&mut self, metrics: &dyn TextMetrics, width: f32) -> Arc<LaidOutText> {
        let text = self.display_text(metrics, width);
        let typography = self.typography.clone();
        let layout = match &typography {
            Some(typography) => self.layout_cache.layout_shared_typography_with_options(
                metrics,
                &text,
                typography,
                self.layout_options,
                width,
            ),
            None => {
                let style = self.to_text_style();
                self.layout_cache.layout_shared_with_options(
                    metrics,
                    &text,
                    &style,
                    self.layout_options,
                    width,
                )
            }
        };
        let measurement = layout.measurement();
        self.natural_layout_height = measurement.height;
        self.first_baseline = layout
            .lines
            .first()
            .map(|line| line.baseline)
            .filter(|baseline| baseline.is_finite());
        layout
    }

    /// 当前应参与排版的显示文本（应用 `max_lines` / `ellipsis`）。
    ///
    /// 截断必须发生在排版**之前**：`LaidOutText` 的行范围与源文本一一对应，
    /// 若排版后再丢行，渲染时仍会按原文本的行范围取字，出现“高度是 2 行、
    /// 画的却是前 2 行原文”。截断后的字符串是自洽的新源文本，行范围、软连
    /// 字符与选区都按它解释。
    fn display_text(&mut self, metrics: &dyn TextMetrics, width: f32) -> String {
        let source = self.current_text();
        let Some(limit) = self.max_lines.filter(|limit| *limit > 0) else {
            return source;
        };
        let width_bits = width.to_bits();
        let size_bits = self.size.map(f32::to_bits);
        let typography = self.typography.clone();
        if let Some(cache) = &self.display_cache {
            if cache.source == source
                && cache.width_bits == width_bits
                && cache.size_bits == size_bits
                && cache.bold == self.bold
                && cache.max_lines == self.max_lines
                && cache.ellipsis == self.ellipsis
                && cache.wrap_mode == self.layout_options.wrap_mode
                && cache.typography == typography
            {
                return cache.output.clone();
            }
        }
        let output = match &typography {
            Some(typography) => truncate_display_text_with(
                &source,
                |candidate| {
                    metrics
                        .measure_text_styled(candidate, typography)
                        .w
                        .max(0.0)
                },
                width,
                limit,
                self.ellipsis,
                self.layout_options.wrap_mode,
            ),
            None => truncate_display_text(
                metrics,
                &source,
                &self.to_text_style(),
                width,
                limit,
                self.ellipsis,
                self.layout_options.wrap_mode,
            ),
        };
        self.display_cache = Some(DisplayCache {
            source,
            width_bits,
            size_bits,
            bold: self.bold,
            max_lines: self.max_lines,
            ellipsis: self.ellipsis,
            wrap_mode: self.layout_options.wrap_mode,
            typography,
            output: output.clone(),
        });
        output
    }

    /// 当前应显示的文本（**分配一个新 `String`**）。
    ///
    /// 返回：绑定了 Signal 时取 Signal 的当前值，否则取内部文本。
    /// 副作用：无（但每次调用都会克隆，不要在渲染循环里反复调）。
    pub fn text(&self) -> String {
        self.current_text()
    }

    /// 直接替换内部文本（**不影响已绑定的 Signal**）。
    ///
    /// 输入：任意文本。返回：无。
    /// 副作用：改内部字段，**不**标记布局失效、**不**触发重绘——
    /// 挂载后调用需要调用方自己 `tree.mark_layout_dirty(id)` + `invalidate(id)`。
    /// 若绑定了 Signal，`text()` 仍会返回 Signal 的值（内部字段被忽略）。
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.layout_cache.clear();
        self.display_cache = None;
    }

    /// 绘制正文（不含裁剪；裁剪由 `Widget::render` 统一压栈）。
    fn render_unclipped(&mut self, ctx: &mut dyn RenderCtx) {
        let typography = self.typography.clone();
        let style = match &typography {
            Some(typography) => self.styled_text_style(typography),
            None => self.to_text_style(),
        };
        let style = if self.color_explicit {
            style
        } else {
            TextStyle {
                fg: ctx.theme().style(Role::TEXT, State::Normal).fg,
                ..style
            }
        };
        let width = if self.wrap { self.rect.w } else { 0.0 };
        // 与 `layout_for_width` 用**同一份**显示文本：`max_lines`/`ellipsis`
        // 截断后行范围属于截断串，若这里再取原文，切出来的会是错位的字符。
        let text = self.display_text(ctx, width);
        let layout = self.layout_for_width(ctx, width);
        // **垂直居中**：按整个行盒块的高度居中；容器比行盒矮时保持贴顶（不上溢）。
        let top = self.rect.y + ((self.rect.h - layout.size.h) * 0.5).max(0.0);
        for line in &layout.lines {
            if line.start >= line.end {
                continue;
            }
            let visible_end = trim_trailing_whitespace(&text, line.start, line.end);
            if visible_end <= line.start {
                continue;
            }
            let mut line_text = text.get(line.start..visible_end).unwrap_or("");
            if line_text.is_empty() {
                continue;
            }
            // **Soft hyphen 只在断行点可见**：U+00AD 是零宽格式字符，
            // 行中间的必须完全不可见；只有行尾且后面还有同段文本时，才替换
            // 成可见 `-`。段落分隔符前的 U+00AD 是段落末尾格式字符，不得
            // 在换行前多画一条连字符。
            let broken = soft_hyphen_break_at(&text, line.start, line.end);
            let soft_hyphen_line = line_text.contains('\u{00AD}').then(|| {
                let mut visible = String::with_capacity(line_text.len());
                for (index, ch) in line_text.char_indices() {
                    if ch != '\u{00AD}' {
                        visible.push(ch);
                    } else if broken && index + ch.len_utf8() == line_text.len() {
                        visible.push('-');
                    }
                }
                visible
            });
            if let Some(visible) = &soft_hyphen_line {
                line_text = visible;
            }
            // 对齐/首行缩进已体现在行盒的 caret/glyph X 上；
            // `content_left` 就是这一行真实绘制起点（左对齐缩进行不为 0）。
            let pos = Pos::new(self.rect.x + line.content_left(), top + line.top);
            let baseline_offset = {
                let offset = line.baseline - line.top;
                if offset.is_finite() {
                    offset.max(0.0)
                } else {
                    0.0
                }
            };
            // 行尾软连字符已被替换成 `-`，原 run 范围不再匹配绘制文本；
            // 这条短行只有一个方向，直接按行方向绘制，避免把 run 裁到半个码点。
            if visible_end == line.end && !broken {
                if let Some(typography) = &typography {
                    ctx.draw_text_line_styled(
                        pos,
                        baseline_offset,
                        line_text,
                        &style,
                        typography,
                        &line.runs,
                        line.direction,
                    );
                } else {
                    ctx.draw_text_line(pos, line_text, &style, &line.runs, line.direction);
                }
            } else if broken && line_text.ends_with('-') {
                if let Some(typography) = &typography {
                    ctx.draw_text_directional_styled(
                        pos,
                        line_text,
                        &style,
                        typography,
                        line.direction,
                    );
                } else {
                    ctx.draw_text_directional(pos, line_text, &style, line.direction);
                }
            } else {
                let runs = y901_ui::clip_line_runs(&line.runs, visible_end - line.start);
                if let Some(typography) = &typography {
                    ctx.draw_text_line_styled(
                        pos,
                        baseline_offset,
                        line_text,
                        &style,
                        typography,
                        &runs,
                        line.direction,
                    );
                } else {
                    ctx.draw_text_line(pos, line_text, &style, &runs, line.direction);
                }
            }
        }
    }
}

impl Widget for TextLabel {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::TEXT
    }

    /// 本标签自己字号的墨迹溢出（脏区外扩用）。
    ///
    /// 必须按**自身** `style` 算：`.size(48)` 的溢出是 13.9px，而框架树级默认
    /// （16px）只有 4.63px —— 用默认值标脏时大字号文本的局部重绘会留残影。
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
        Some(y901_ui::ink_margin_for(metrics, &self.to_text_style()))
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn baseline_offset(&self, metrics: &dyn TextMetrics, height: f32) -> Option<f32> {
        if !height.is_finite() {
            return None;
        }
        let style = self.to_text_style();
        let fallback_baseline = match &self.typography {
            Some(typography) => metrics.baseline_offset_styled(typography),
            None => metrics.baseline_offset(&style),
        };
        let baseline = self.first_baseline.unwrap_or(fallback_baseline).max(0.0);
        let natural_height = self.natural_layout_height.max(0.0);
        Some(((height - natural_height) * 0.5).max(0.0) + baseline)
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        // 高度仍用行高：`line_height` 是 1em 行框，而 hhea 的 ascent+descent
        // 在本机 CJK 字体上是 1.33em（实测 16px 行：行高 16 而 ink_bounds 深度 21.28）。
        // 直接拿墨迹深度定高会让所有标签高 33%，属于"修一个脏区、赔掉整站密度"。
        //
        // 墨迹外溢的正确落点是脏区扩张（`TextMetrics::ink_bounds` 已提供该数据，
        // 见 STATUS.md 的 P1-5 记录）；`UiTree` 的全部局部标脏路径已按墨迹外扩。
        //
        // 折行开启时使用可用宽度；关闭时宽度传 0（只保留显式 `\n`，不自动折）。
        // 两条路径都消费比例引擎的行盒，保证 measure 与 render 同源。
        let width = if self.wrap { c.max.w } else { 0.0 };
        let layout = self.layout_for_width(metrics, width);
        c.constrain(layout.size)
    }

    fn is_width_dependent_height(&self) -> bool {
        self.wrap
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Option<f32> {
        if !self.wrap || !width.is_finite() {
            return None;
        }
        Some(self.layout_for_width(metrics, width).size.h)
    }

    fn min_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        if !self.wrap {
            return self.max_content_size(metrics, cache);
        }
        let text = self.current_text();
        let width = match &self.typography {
            Some(typography) => y901_ui::min_content_width_typography(metrics, &text, typography),
            None => {
                let style = self.to_text_style();
                y901_ui::min_content_width(metrics, &text, &style)
            }
        };
        let layout = self.layout_for_width(metrics, width);
        Size::new(width, layout.size.h)
    }

    /// 向下转型：Host 运行时调 `set_text` 的唯一路径（UiTree 不暴露具体类型）。
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        if self.wrap && rect.w > 0.0 {
            let _ = self.layout_for_width(metrics, rect.w);
        }
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        // 对外暴露动作，谁调都行，组件不关心调用者
        if let UiEvent::Action { name, args } = event {
            if name == "set_text" {
                if let Some(text) = args.get("text").and_then(|v| v.as_str()) {
                    self.text = text.to_string();
                    self.layout_cache.clear();
                    return EventResult::Relayout;
                }
            }
            if name == "set_color" {
                let Some(raw) = args.get("color").and_then(|v| v.as_str()) else {
                    // 参数缺失：不处理（网关会因 !handled 返回 400）
                    return EventResult::Ignored;
                };
                let Ok(color) = parse_color(raw) else {
                    // 格式非法：同样交给网关报 400（不静默改成默认色）
                    return EventResult::Ignored;
                };
                self.color = color;
                self.color_explicit = true;
                return EventResult::Redraw;
            }
        }
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        if self.clip {
            ctx.push_clip(self.rect);
        }
        self.render_unclipped(ctx);
        if self.clip {
            ctx.pop_clip();
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.current_text())
            .value(self.current_text())
            .live(self.live)
            // 历史 bug：这里原本是 `.action("set_text")`（InputKind::None），
            // 但 event 里读的是 `args.text` —— 声明与实现不符，
            // 网关会以 "expects None argument" 拒绝任何带参数的 set_text。
            .action_spec("set_text", y901_ui::InputKind::Text)
            // 颜色是"视觉属性"，但外部工具改它属于**有副作用的状态变更**，
            // 因此声明为动作（走 invoke + if_rev），格式见 `parse_color`。
            .action_spec_named("set_color", y901_ui::InputKind::Text, "color")
    }

    fn on_mount(&mut self, ctx: &mut MountCtx) {
        // bind() 之后无需手动订阅：挂载时自动接上失效队列
        if let Some(sig) = &self.signal {
            sig.subscribe(ctx.id.clone(), ctx.invalidation.clone());
        }
    }

    fn on_unmount(&mut self) {
        if let Some(sig) = &self.signal {
            sig.unsubscribe(&self.id);
        }
    }
}

fn trim_trailing_whitespace(text: &str, start: usize, end: usize) -> usize {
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
    if y901_ui::is_paragraph_separator(next) {
        return false;
    }
    let before = &line[..line.len() - '\u{00AD}'.len_utf8()];
    before
        .chars()
        .any(|ch| ch != '\u{00AD}' && !ch.is_whitespace())
}

/// 按 `max_lines` / `ellipsis` 截断显示文本。
///
/// 用与控件排版同源的 `y901_ui::wrap_with_options` 计算行数：先按完整宽度
/// 折行，超过上限时取前 `limit` 行，再在最后一行末尾追加 `…` 并按宽度
/// 逐字素簇回退。返回的是**新的源文本**（行之间用 `\n` 连接），因此后续
/// 排版得到的行范围与它自洽。
fn truncate_display_text(
    metrics: &dyn TextMetrics,
    text: &str,
    style: &TextStyle,
    width: f32,
    limit: usize,
    ellipsis: bool,
    mode: y901_ui::WrapMode,
) -> String {
    truncate_display_text_with(
        text,
        |candidate| metrics.measure_text(candidate, style).w.max(0.0),
        width,
        limit,
        ellipsis,
        mode,
    )
}

fn truncate_display_text_with(
    text: &str,
    measure: impl Fn(&str) -> f32,
    width: f32,
    limit: usize,
    ellipsis: bool,
    mode: y901_ui::WrapMode,
) -> String {
    if limit == 0 || width <= 0.0 || !width.is_finite() {
        return text.to_string();
    }
    let lines = y901_ui::wrap_with_options(
        text,
        width,
        &measure,
        y901_ui::WrapOptions {
            mode,
            max_lines: None,
            ellipsis: false,
        },
    );
    if lines.len() <= limit {
        return text.to_string();
    }
    let kept = &lines[..limit];
    let mut output = String::new();
    for (index, line) in kept.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&line.text);
    }
    if !ellipsis {
        return output;
    }
    let last = kept.last().map(|line| line.text.as_str()).unwrap_or("");
    let boundaries = y901_ui::cluster_boundaries(last);
    let mut best = 0usize;
    for &cluster in &boundaries {
        let candidate = format!("{}…", &last[..cluster]);
        if measure(&candidate) > width {
            break;
        }
        best = cluster;
    }
    // 最后一行在输出里从某个 `\n` 之后开始；按字节回退到 `best`。
    let last_start = output.rfind('\n').map_or(0, |index| index + 1);
    output.truncate(last_start + best);
    output.push('…');
    output
}

impl TextLabel {
    /// 用 Signal 的当前值刷新快照文本。
    pub fn refresh(&mut self) {
        if let Some(sig) = &self.signal {
            self.text = sig.get();
        }
    }
}

/// 解析颜色字符串：**只支持 `#rrggbb` 与 `#rrggbbaa`**。
///
/// 输入：`"#ff0000"`（RGB）或 `"#ff000080"`（RGBA，最后两位是 alpha）。
/// 返回：`Color`（分量 0..=1）。
/// 失败：长度不是 7/9、缺 `#`、含非 hex 字符 → `Err(说明支持格式的字符串)`。
///
/// 设计取舍：不支持命名颜色（`"red"`）与 `rgba(...)` 函数式写法——
/// 多一种格式就多一条解析分支与一类边界，而外部工具生成 hex 很容易。
#[doc(hidden)]
pub fn parse_color(raw: &str) -> Result<Color, String> {
    let err = || "颜色格式必须是 #rrggbb 或 #rrggbbaa（例如 #ff0000 / #ff000080）".to_string();
    let hex = raw.strip_prefix('#').ok_or_else(err)?;
    let byte = |i: usize| -> Result<u8, String> {
        u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| err())
    };
    match hex.len() {
        6 => Ok(Color::rgba(
            byte(0)? as f32 / 255.0,
            byte(2)? as f32 / 255.0,
            byte(4)? as f32 / 255.0,
            1.0,
        )),
        8 => Ok(Color::rgba(
            byte(0)? as f32 / 255.0,
            byte(2)? as f32 / 255.0,
            byte(4)? as f32 / 255.0,
            byte(6)? as f32 / 255.0,
        )),
        _ => Err(err()),
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{FontLanguage, FontMetrics, FontStyle, FontWeight, TextDirection, TextRun};

    struct Mono;
    impl TextMetrics for Mono {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 10.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn measure(label: &mut TextLabel, max_w: f32) -> Size {
        let mut cache = LayoutCache::new();
        label.measure(
            &Mono,
            Constraints::loose(Size::new(max_w, 400.0)),
            &mut cache,
        )
    }

    #[derive(Default)]
    struct LineRecorder {
        lines: Vec<String>,
        origins: Vec<Pos>,
    }

    impl TextMetrics for LineRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for LineRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _pos: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.lines.push(text.to_string());
            self.origins.push(_pos);
            text.chars().count() as f32 * 10.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    const STYLED_ADVANCE: f32 = 7.0;
    const STYLED_HEIGHT: f32 = 20.0;

    #[derive(Clone, Debug, PartialEq)]
    struct StyledLineCall {
        origin: Pos,
        baseline_offset: f32,
        text: String,
        style: TextStyle,
        typography: TypographyStyle,
        runs: Vec<TextRun>,
        direction: TextDirection,
    }

    #[derive(Default)]
    struct StyledRecorder {
        styled_lines: Vec<StyledLineCall>,
        legacy_draws: usize,
    }

    impl StyledRecorder {
        fn styled_metrics() -> FontMetrics {
            FontMetrics::new(12.0, 4.0, 4.0, 18.0, 1000)
        }
    }

    impl TextMetrics for StyledRecorder {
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
            Size::new(text.chars().count() as f32 * STYLED_ADVANCE, STYLED_HEIGHT)
        }

        fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
            STYLED_HEIGHT
        }

        fn baseline_offset_styled(&self, _style: &TypographyStyle) -> f32 {
            12.0
        }

        fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
            (0.0, 26.0)
        }

        fn font_metrics_styled(&self, _style: &TypographyStyle) -> FontMetrics {
            Self::styled_metrics()
        }

        fn line_font_metrics_directional_styled(
            &self,
            _text: &str,
            _style: &TypographyStyle,
            _direction: TextDirection,
        ) -> FontMetrics {
            Self::styled_metrics()
        }

        fn line_font_metrics_with_runs_styled(
            &self,
            _text: &str,
            _style: &TypographyStyle,
            _runs: &[TextRun],
        ) -> FontMetrics {
            Self::styled_metrics()
        }
    }

    impl RenderCtx for StyledRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.legacy_draws += 1;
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
            runs: &[TextRun],
            direction: TextDirection,
        ) -> f32 {
            self.styled_lines.push(StyledLineCall {
                origin,
                baseline_offset,
                text: text.to_owned(),
                style: *style,
                typography: typography.clone(),
                runs: runs.to_vec(),
                direction,
            });
            text.chars().count() as f32 * STYLED_ADVANCE
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    fn typography_test_style() -> TypographyStyle {
        TypographyStyle::new("DejaVu Sans")
            .with_weight(FontWeight::NORMAL)
            .with_style(FontStyle::Italic)
            .with_size(18.0)
            .with_language(FontLanguage::parse("tr").expect("Turkish language tag"))
    }

    #[test]
    fn wrapping_is_off_by_default() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc");
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 16.0, "默认不折行：高度仍是单行");
    }

    #[test]
    fn wrap_grows_height_by_line_count() {
        // 每词 5 字符 = 50px；宽度 60 → 3 行。
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc").wrap(true);
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 48.0, "3 行 × 16px");
        assert!(s.w <= 60.0, "宽度不应超过可用宽度，实得 {}", s.w);
    }

    #[test]
    fn max_lines_truncates_height_and_drawn_lines() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc")
            .wrap(true)
            .max_lines(2);
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 32.0, "2 行 × 16px");

        let mut rec = LineRecorder::default();
        l.arrange(
            Rect::new(0.0, 0.0, 60.0, 32.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        l.render(&mut rec);
        assert_eq!(
            rec.lines,
            vec!["aaaaa".to_string(), "bbbbb".to_string()],
            "只画前两行，且不画被截断的第三行"
        );
    }

    #[test]
    fn ellipsis_replaces_the_cut_tail_within_available_width() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc")
            .wrap(true)
            .max_lines(2)
            .ellipsis(true);
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 32.0);

        let mut rec = LineRecorder::default();
        l.arrange(
            Rect::new(0.0, 0.0, 60.0, 32.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        l.render(&mut rec);
        assert_eq!(rec.lines.len(), 2, "{:?}", rec.lines);
        assert_eq!(rec.lines[0], "aaaaa");
        let last = &rec.lines[1];
        assert!(last.ends_with('…'), "最后一行必须以省略号结尾：{last}");
        assert!(
            Mono.measure_text(last, &TextStyle::default()).w <= 60.0,
            "省略号后不得超宽：{last}"
        );
    }

    #[test]
    fn max_lines_zero_keeps_the_full_text() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc")
            .wrap(true)
            .max_lines(0);
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 48.0, "0 视为不限制，而不是隐藏全部内容");
    }

    #[test]
    fn center_and_right_alignment_shift_the_draw_origin() {
        // "abc" 宽 30px，容器 60px：居中 → 15，右对齐 → 30。
        let mut center = TextLabel::new("c", "abc")
            .wrap(true)
            .align(TextAlign::Center);
        center.arrange(
            Rect::new(0.0, 0.0, 60.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = LineRecorder::default();
        center.render(&mut rec);
        assert_eq!(rec.lines, vec!["abc".to_string()]);
        assert!(
            (rec.origins[0].x - 15.0).abs() <= 0.01,
            "居中行起点应为 15：{}",
            rec.origins[0].x
        );

        let mut right = TextLabel::new("r", "abc")
            .wrap(true)
            .align(TextAlign::Right);
        right.arrange(
            Rect::new(0.0, 0.0, 60.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = LineRecorder::default();
        right.render(&mut rec);
        assert!(
            (rec.origins[0].x - 30.0).abs() <= 0.01,
            "右对齐行起点应为 30：{}",
            rec.origins[0].x
        );
    }

    #[test]
    fn first_line_indent_shifts_only_the_first_paragraph_line() {
        let mut l = TextLabel::new("i", "abcdefghij")
            .wrap(true)
            .first_line_indent(20.0);
        // 宽度 50：首行可用 30（3 字符），后续行 5 字符。
        l.arrange(
            Rect::new(0.0, 0.0, 50.0, 64.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = LineRecorder::default();
        l.render(&mut rec);
        assert!(rec.lines.len() >= 2, "{:?}", rec.lines);
        assert!(
            (rec.origins[0].x - 20.0).abs() <= 0.01,
            "首行必须右移 20px：{}",
            rec.origins[0].x
        );
        assert!(
            (rec.origins[1].x - 0.0).abs() <= 0.01,
            "续行不得继承首行缩进：{}",
            rec.origins[1].x
        );
    }

    #[test]
    fn paragraph_spacing_adds_vertical_gap_between_paragraphs() {
        let mut plain = TextLabel::new("p", "a\nb").wrap(true);
        let plain_h = measure(&mut plain, 60.0).h;
        let mut spaced = TextLabel::new("s", "a\nb")
            .wrap(true)
            .paragraph_spacing(8.0);
        let spaced_h = measure(&mut spaced, 60.0).h;
        assert_eq!(plain_h, 32.0);
        assert_eq!(
            spaced_h,
            plain_h + 8.0,
            "段间距只加在段落之间，不改变单行行高"
        );
    }

    #[test]
    fn short_text_is_unaffected_by_wrap_flag() {
        let mut l = TextLabel::new("a", "hi").wrap(true);
        let s = measure(&mut l, 200.0);
        assert_eq!((s.w, s.h), (20.0, 16.0), "放得下就不折");
    }

    #[test]
    fn character_wrap_mode_breaks_inside_words() {
        let mut l = TextLabel::new("c", "abcdefgh")
            .wrap(true)
            .wrap_mode(y901_ui::WrapMode::Character);
        l.arrange(
            Rect::new(0.0, 0.0, 30.0, 64.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = LineRecorder::default();
        l.render(&mut rec);
        assert_eq!(
            rec.lines,
            vec!["abc".to_string(), "def".to_string(), "gh".to_string()],
            "Character 模式必须在字素簇边界硬切长词"
        );
    }

    #[test]
    fn no_wrap_mode_keeps_one_visual_line() {
        let mut l = TextLabel::new("n", "aaaaa bbbbb ccccc")
            .wrap(true)
            .wrap_mode(y901_ui::WrapMode::NoWrap);
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 16.0, "NoWrap 不自动折行");
        l.arrange(
            Rect::new(0.0, 0.0, 60.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = LineRecorder::default();
        l.render(&mut rec);
        assert_eq!(rec.lines, vec!["aaaaa bbbbb ccccc".to_string()]);
    }

    #[test]
    fn explicit_rtl_direction_reaches_drawn_lines() {
        struct DirectionRecorder {
            directions: Vec<y901_ui::TextDirection>,
        }
        impl TextMetrics for DirectionRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 10.0, 16.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }
        impl RenderCtx for DirectionRecorder {
            fn size(&self) -> Size {
                Size::new(200.0, 40.0)
            }
            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}
            fn draw_text(&mut self, _pos: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * 10.0
            }
            fn draw_text_line(
                &mut self,
                _pos: Pos,
                _text: &str,
                _style: &TextStyle,
                _runs: &[y901_ui::TextRun],
                direction: y901_ui::TextDirection,
            ) -> f32 {
                self.directions.push(direction);
                0.0
            }
            fn push_clip(&mut self, _rect: Rect) {}
            fn pop_clip(&mut self) {}
        }

        let mut l = TextLabel::new("d", "abc")
            .wrap(true)
            .direction(y901_ui::TextDirection::Rtl);
        l.arrange(
            Rect::new(0.0, 0.0, 200.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = DirectionRecorder {
            directions: Vec::new(),
        };
        l.render(&mut rec);
        assert_eq!(
            rec.directions,
            vec![y901_ui::TextDirection::Rtl],
            "显式方向必须传到绘制行"
        );
    }

    #[test]
    fn underline_and_strike_through_reach_the_draw_style() {
        struct StyleRecorder {
            underline: Vec<bool>,
            strike: Vec<bool>,
        }
        impl TextMetrics for StyleRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 10.0, 16.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }
        impl RenderCtx for StyleRecorder {
            fn size(&self) -> Size {
                Size::new(200.0, 40.0)
            }
            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}
            fn draw_text(&mut self, _pos: Pos, text: &str, style: &TextStyle) -> f32 {
                self.underline.push(style.underline);
                self.strike.push(style.strike_through);
                text.chars().count() as f32 * 10.0
            }
            fn push_clip(&mut self, _rect: Rect) {}
            fn pop_clip(&mut self) {}
        }

        let mut l = TextLabel::new("u", "abc").underline().strike_through();
        l.arrange(
            Rect::new(0.0, 0.0, 200.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = StyleRecorder {
            underline: Vec::new(),
            strike: Vec::new(),
        };
        l.render(&mut rec);
        assert_eq!(rec.underline, vec![true], "下划线必须进入绘制样式");
        assert_eq!(rec.strike, vec![true], "删除线必须进入绘制样式");
    }

    #[test]
    fn clip_is_enabled_by_default_and_can_be_disabled() {
        #[derive(Default)]
        struct ClipRecorder {
            pushes: usize,
            pops: usize,
        }
        impl TextMetrics for ClipRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 10.0, 16.0)
            }
            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }
            fn scale(&self) -> f32 {
                1.0
            }
        }
        impl RenderCtx for ClipRecorder {
            fn size(&self) -> Size {
                Size::new(200.0, 40.0)
            }
            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}
            fn draw_text(&mut self, _pos: Pos, text: &str, _style: &TextStyle) -> f32 {
                text.chars().count() as f32 * 10.0
            }
            fn push_clip(&mut self, _rect: Rect) {
                self.pushes += 1;
            }
            fn pop_clip(&mut self) {
                self.pops += 1;
            }
        }

        let mut clipped = TextLabel::new("a", "abc");
        clipped.arrange(
            Rect::new(0.0, 0.0, 60.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = ClipRecorder::default();
        clipped.render(&mut rec);
        assert_eq!((rec.pushes, rec.pops), (1, 1), "默认必须成对 push/pop 裁剪");

        let mut open = TextLabel::new("b", "abc").clip(false);
        open.arrange(
            Rect::new(0.0, 0.0, 60.0, 16.0),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = ClipRecorder::default();
        open.render(&mut rec);
        assert_eq!((rec.pushes, rec.pops), (0, 0), "clip(false) 不得压栈");
    }

    #[test]
    fn width_dependent_height_contract_is_enabled_by_wrap() {
        let plain = TextLabel::new("a", "aaaaa bbbbb").wrap(false);
        assert!(!plain.is_width_dependent_height());

        let mut wrapped = TextLabel::new("a", "aaaaa bbbbb ccccc").wrap(true);
        assert!(wrapped.is_width_dependent_height());
        let mut cache = LayoutCache::new();
        let measured = wrapped.measure(
            &Mono,
            Constraints::loose(Size::new(60.0, 400.0)),
            &mut cache,
        );
        assert_eq!(
            wrapped.height_for_width(&Mono, 60.0, &mut cache),
            Some(measured.h),
            "height_for_width 必须与同宽度的首次测量一致"
        );
    }

    #[test]
    fn min_and_max_content_use_real_break_opportunities() {
        let mut label = TextLabel::new("a", "aa superlongword").wrap(true);
        let mut cache = LayoutCache::new();
        let min = label.min_content_size(&Mono, &mut cache);
        let max = label.max_content_size(&Mono, &mut cache);

        assert_eq!(min.w, 130.0, "min-content 应取最长不可断词宽度");
        assert_eq!(min.h, 32.0, "按 min-content 排入时应折成两行");
        assert_eq!(max.w, 160.0, "max-content 是整段单行自然宽度");
        assert_eq!(max.h, 16.0);
        assert!(min.w < max.w);
    }

    #[test]
    fn typography_label_measure_and_metrics_use_styled_hooks() {
        let style = typography_test_style();
        let metrics = StyledRecorder::default();
        let mut label = TextLabel::new("m", "abc").typography(style.clone());
        let mut cache = LayoutCache::new();
        let measured = label.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(21.0, 20.0));
        assert_eq!(label.ink_overflow(&metrics), Some(6.0));
        assert_eq!(label.baseline_offset(&metrics, 60.0), Some(32.0));

        let mut wrapped = TextLabel::new("mc", "aa superlongword")
            .wrap(true)
            .typography(style);
        let mut cache = LayoutCache::new();
        let min = wrapped.min_content_size(&metrics, &mut cache);
        let max = wrapped.max_content_size(&metrics, &mut cache);
        assert_eq!(min, Size::new(91.0, 40.0));
        assert_eq!(max, Size::new(112.0, 20.0));
        assert!(min.w < max.w);
    }

    #[test]
    fn typography_label_render_forwards_exact_styled_line_call() {
        let style = typography_test_style();
        let fg = Color::rgba(0.25, 0.5, 0.75, 1.0);
        let mut label = TextLabel::new("r", "ab")
            .color(fg)
            .bold()
            .size(11.0)
            .underline()
            .strike_through()
            .typography(style.clone());
        let metrics = StyledRecorder::default();
        let mut cache = LayoutCache::new();
        label.arrange(Rect::new(10.0, 5.0, 100.0, 20.0), &metrics, &mut cache);

        let mut recorder = StyledRecorder::default();
        label.render(&mut recorder);
        assert_eq!(
            recorder.legacy_draws, 0,
            "styled label must not use draw_text"
        );
        assert_eq!(recorder.styled_lines.len(), 1);
        let call = &recorder.styled_lines[0];
        assert_eq!(call.origin, Pos::new(10.0, 5.0));
        assert_eq!(call.baseline_offset, 12.0);
        assert_eq!(call.text, "ab");

        let mut expected_style = TextStyle::fg(fg);
        expected_style.underline = true;
        expected_style.strike_through = true;
        expected_style.size = Some(18.0);
        expected_style.bold = false;
        expected_style.italic = true;
        assert_eq!(call.style, expected_style);
        assert_eq!(call.typography, style);
        assert_eq!(
            call.runs,
            vec![TextRun {
                range: 0..2,
                direction: TextDirection::Ltr,
            }]
        );
        assert_eq!(call.direction, TextDirection::Ltr);
    }

    #[test]
    fn typography_label_ellipsis_uses_styled_measurement() {
        let style = typography_test_style();
        let metrics = StyledRecorder::default();
        let mut label = TextLabel::new("e", "aaaaa bbbbb")
            .wrap(true)
            .max_lines(1)
            .ellipsis(true)
            .typography(style.clone());
        let mut cache = LayoutCache::new();
        let measured = label.measure(
            &metrics,
            Constraints::loose(Size::new(40.0, 100.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(35.0, 20.0));

        label.arrange(Rect::new(0.0, 0.0, 40.0, 20.0), &metrics, &mut cache);
        let mut recorder = StyledRecorder::default();
        label.render(&mut recorder);
        assert_eq!(recorder.legacy_draws, 0);
        assert_eq!(recorder.styled_lines.len(), 1);
        let call = &recorder.styled_lines[0];
        assert_eq!(call.text, "aaaa…");
        assert_eq!(
            metrics.measure_text_styled(&call.text, &style),
            Size::new(35.0, 20.0)
        );
        assert!(
            metrics.measure_text_styled(&call.text, &style).w <= 40.0,
            "ellipsis line must fit inside the available styled width"
        );
        assert_eq!(call.typography, style);
    }

    #[test]
    fn infinite_width_never_wraps_even_when_enabled() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc").wrap(true);
        let mut cache = LayoutCache::new();
        let s = l.measure(
            &Mono,
            Constraints::loose(Size::new(f32::INFINITY, 400.0)),
            &mut cache,
        );
        assert_eq!(s.h, 16.0, "无限宽 = 不折（滚动内容常用）");
    }

    #[test]
    fn explicit_newlines_count_as_lines_when_wrapping() {
        let mut l = TextLabel::new("a", "ab\ncd\nef").wrap(true);
        let s = measure(&mut l, 200.0);
        assert_eq!(s.h, 48.0, "3 个显式行");
    }

    #[test]
    fn label_wrap_uses_shared_cjk_kinsoku_rules() {
        let mut label = TextLabel::new("a", "中文，中文").wrap(true);
        let size = measure(&mut label, 20.0);
        let mut cache = LayoutCache::new();
        label.arrange(Rect::new(0.0, 0.0, 20.0, size.h), &Mono, &mut cache);

        let mut recorder = LineRecorder::default();
        label.render(&mut recorder);
        assert!(
            recorder
                .lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line)),
            "Label 行首不得是收尾标点：{:?}",
            recorder.lines
        );
        assert_eq!(recorder.lines.concat(), "中文，中文");
        assert_eq!(
            recorder.lines.len() as f32 * 16.0,
            size.h,
            "Label 的测量行数与绘制行数必须同源"
        );
    }

    #[test]
    fn label_paints_visible_hyphen_at_soft_hyphen_break() {
        let mut label = TextLabel::new("a", "hy\u{00ad}phen").wrap(true);
        let size = measure(&mut label, 40.0);
        assert_eq!(size.h, 32.0, "soft hyphen 断成两行");
        let mut cache = LayoutCache::new();
        label.arrange(Rect::new(0.0, 0.0, 40.0, size.h), &Mono, &mut cache);

        let mut recorder = LineRecorder::default();
        label.render(&mut recorder);
        assert_eq!(recorder.lines, vec!["hy-", "phen"]);
    }

    #[test]
    fn label_keeps_soft_hyphen_invisible_when_it_fits() {
        let mut label = TextLabel::new("a", "hy\u{00ad}phen").wrap(true);
        let size = measure(&mut label, 200.0);
        let mut cache = LayoutCache::new();
        label.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &Mono, &mut cache);

        let mut recorder = LineRecorder::default();
        label.render(&mut recorder);
        assert_eq!(recorder.lines, vec!["hyphen"]);
    }

    #[test]
    fn label_does_not_break_at_soft_hyphen_when_visible_hyphen_would_overflow() {
        let mut label = TextLabel::new("a", "hy\u{00ad}phen").wrap(true);
        let size = measure(&mut label, 20.0);
        assert_eq!(size.h, 48.0, "宽度 20 时需拆成三行");
        assert!(size.w <= 20.0, "绘制宽度不得超出可用宽度：{}", size.w);
        let mut cache = LayoutCache::new();
        label.arrange(Rect::new(0.0, 0.0, 20.0, size.h), &Mono, &mut cache);

        let mut recorder = LineRecorder::default();
        label.render(&mut recorder);
        assert_eq!(
            recorder.lines,
            vec!["hy", "ph", "en"],
            "`hy-` 需要 30px，不能在 20px 容器里断出超宽连字符行"
        );
    }

    #[test]
    fn label_keeps_soft_hyphen_invisible_before_all_paragraph_separators() {
        for separator in [
            "\n", "\r\n", "\r", "\u{001C}", "\u{001D}", "\u{001E}", "\u{0085}", "\u{2028}",
            "\u{2029}",
        ] {
            let text = format!("hy\u{00AD}{separator}next");
            let mut label = TextLabel::new("p", text).wrap(true);
            let size = measure(&mut label, 200.0);
            let mut cache = LayoutCache::new();
            label.arrange(Rect::new(0.0, 0.0, 200.0, size.h), &Mono, &mut cache);

            let mut recorder = LineRecorder::default();
            label.render(&mut recorder);
            assert_eq!(
                recorder.lines,
                vec!["hy", "next"],
                "分隔符 {separator:?} 前的 U+00AD 不得显示为连字符"
            );
        }
    }

    #[test]
    fn live_region_is_off_by_default_and_can_be_enabled() {
        let plain = TextLabel::new("plain", "状态");
        assert_eq!(
            plain.semantics().live,
            LiveRegion::Off,
            "普通文本不应主动播报"
        );

        let status = TextLabel::new("status", "已保存").live(LiveRegion::Polite);
        assert_eq!(
            status.semantics().live,
            LiveRegion::Polite,
            "状态行应能显式标记为 polite live region"
        );
    }

    #[test]
    fn baseline_offset_tracks_vertical_centering_of_first_line() {
        let mut label = TextLabel::new("baseline", "Ag");
        let size = measure(&mut label, 200.0);
        assert_eq!(size.h, 16.0);
        assert_eq!(
            label.baseline_offset(&Mono, size.h),
            Some(16.0),
            "自然高度下首基线应等于首行排版基线"
        );
        assert_eq!(
            label.baseline_offset(&Mono, 60.0),
            Some(38.0),
            "拉高后内部行盒垂直居中，基线应同步下移 22px"
        );
    }

    #[test]
    fn default_color_follows_theme_unless_explicit() {
        struct ThemeRecorder {
            theme: y901_ui::Theme,
            fgs: Vec<Color>,
        }

        impl TextMetrics for ThemeRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 10.0, 16.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                16.0
            }

            fn scale(&self) -> f32 {
                1.0
            }
        }

        impl RenderCtx for ThemeRecorder {
            fn size(&self) -> Size {
                Size::new(200.0, 40.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, _pos: Pos, text: &str, style: &TextStyle) -> f32 {
                self.fgs.push(style.fg);
                text.chars().count() as f32 * 10.0
            }

            fn push_clip(&mut self, _rect: Rect) {}

            fn pop_clip(&mut self) {}

            fn theme(&self) -> &y901_ui::Theme {
                &self.theme
            }
        }

        for theme in [
            y901_ui::Theme::DARK,
            y901_ui::Theme::LIGHT,
            y901_ui::Theme::HIGH_CONTRAST,
        ] {
            let mut label = TextLabel::new("theme.label", "abc");
            let size = measure(&mut label, 100.0);
            label.arrange(
                Rect::new(0.0, 0.0, 100.0, size.h),
                &Mono,
                &mut LayoutCache::new(),
            );
            let mut rec = ThemeRecorder {
                theme,
                fgs: Vec::new(),
            };
            label.render(&mut rec);
            let expected = theme.style(Role::TEXT, State::Normal).fg;
            assert!(!rec.fgs.is_empty());
            assert!(
                rec.fgs.iter().all(|fg| *fg == expected),
                "默认标签前景色必须跟随主题：{:?} vs {expected:?}",
                rec.fgs
            );
        }

        let explicit = Color::rgba(0.9, 0.2, 0.1, 1.0);
        let mut label = TextLabel::new("explicit.label", "abc").color(explicit);
        let size = measure(&mut label, 100.0);
        label.arrange(
            Rect::new(0.0, 0.0, 100.0, size.h),
            &Mono,
            &mut LayoutCache::new(),
        );
        let mut rec = ThemeRecorder {
            theme: y901_ui::Theme::LIGHT,
            fgs: Vec::new(),
        };
        label.render(&mut rec);
        assert!(!rec.fgs.is_empty());
        assert!(
            rec.fgs.iter().all(|fg| *fg == explicit),
            "显式 .color(...) 必须保持优先"
        );
    }
}
