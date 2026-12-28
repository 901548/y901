//! 内置控件的样式覆盖（Theme / Style Injection）。
//!
//! 设计目标：
//! 1. **零分配**：`WidgetStyle` 全是 `Copy` 的小字段，组件按值持有；
//!    设置样式不产生任何堆分配（`Option<WidgetStyle>` = 一个可空结构体）。
//! 2. **不破坏默认外观**：`None` 时行为与之前完全一致（走主题）。
//! 3. **不引入业务语义**：这里只有颜色/圆角/描边这些**绘制参数**，
//!    框架不认识"按钮长什么样才算对"，只负责把参数交给渲染。

use y901_ui::{
    Color, Rect, RenderCtx, Role, State, TextMetrics, TextStyle, Theme, TypographyStyle,
};

/// 按主题焦点环令牌绘制焦点描边。
///
/// 宽度、颜色与间距都来自 `ThemeTokens::focus_ring`（高对比主题更宽、颜色不同），
/// 并按 `ctx.scale()` 换算到物理像素；`radius` 与控件本身的圆角一致。
/// 只应在键盘/程序化聚焦（`:focus-visible`）时调用；指针点击聚焦不应出现焦点环。
///
/// 环画在控件**内侧**：`offset` 是环与控件边缘的间距，向内收缩可以保证父级的
/// 滚动视口/格子裁剪不会把焦点环切掉（向外扩会被裁）。
pub(crate) fn paint_focus_ring(ctx: &mut dyn RenderCtx, rect: Rect, radius: f32) {
    let ring = ctx.theme().tokens().focus_ring;
    let scale = ctx.scale();
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let width = ring.width * scale;
    if !width.is_finite() || width <= 0.0 || rect.is_empty() {
        return;
    }
    let offset = if ring.offset.is_finite() {
        (ring.offset * scale).max(0.0)
    } else {
        0.0
    };
    let inset = Rect::new(
        rect.x + offset,
        rect.y + offset,
        rect.w - offset * 2.0,
        rect.h - offset * 2.0,
    );
    if inset.is_empty() {
        // 控件比环间距还小：退回贴边画，至少让焦点可见。
        ctx.stroke_round_rect(rect, ring.color, width, radius);
        return;
    }
    ctx.stroke_round_rect(inset, ring.color, width, (radius - offset).max(0.0));
}

/// 把 opt-in [`TypographyStyle`] 投影为 legacy [`TextStyle`] 的字号/字重/斜体轴。
///
/// 颜色仍由控件当前主题状态决定；family / fallback / language 不进入 legacy
/// `TextStyle`，只由 styled 度量与绘制 hook 携带完整样式。
pub(crate) fn typography_text_style(typography: &TypographyStyle, fg: Color) -> TextStyle {
    let mut style = TextStyle::fg(fg);
    style.size = typography.size();
    style.bold = typography.weight().get() >= 600;
    style.italic = matches!(
        typography.style(),
        y901_ui::FontStyle::Italic | y901_ui::FontStyle::Oblique
    );
    style
}

/// opt-in Typography 下的墨迹溢出（脏区外扩用）。
///
/// 与 [`y901_ui::ink_margin_for`] 同一算法与 `max(2px, 上限一行)` 约束，
/// 只是读取 styled 度量；非有限值按 0 处理。
pub(crate) fn typography_ink_overflow(
    metrics: &dyn TextMetrics,
    typography: &TypographyStyle,
) -> f32 {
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
    (ink_depth - line_h).max(2.0).min(line_h)
}

/// 归一化 DPI 缩放：非有限或非正值按 1 处理。
fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// 主题阴影参数投影：`(offset_y, sigma, alpha)`。
///
/// `ShadowTokens::blur` 按 CSS box-shadow 语义换算为标准差 `sigma = blur / 2`；
/// 偏移与模糊随 DPI 缩放。主题关闭阴影（`alpha <= 0`）或几何上无可见外溢
/// （模糊与偏移均为 0）时返回 `None`。
fn popup_shadow_params(
    shadow: y901_ui::theme::ShadowTokens,
    scale: f32,
) -> Option<(f32, f32, f32)> {
    let alpha = if shadow.alpha.is_finite() {
        shadow.alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if alpha <= 0.0 {
        return None;
    }
    let scale = normalized_scale(scale);
    let offset_y = if shadow.offset_y.is_finite() {
        shadow.offset_y * scale
    } else {
        0.0
    };
    let blur = if shadow.blur.is_finite() {
        shadow.blur.max(0.0) * scale
    } else {
        0.0
    };
    let sigma = blur * 0.5;
    if sigma <= 0.0 && offset_y == 0.0 {
        return None;
    }
    Some((offset_y, sigma, alpha))
}

/// 在面板背景之前绘制主题投影。
///
/// 支持图层模糊的后端（Soft/GPU/D3D11 等）通过 `fill_gaussian_shadow` 走精确的
/// `LayerSpec::gaussian_blur` 路径；旧后端自动回退到嵌套壳层近似。高对比主题的
/// 阴影令牌为 0，因此不会产生任何绘制。
pub(crate) fn paint_popup_shadow(ctx: &mut dyn RenderCtx, rect: Rect, radius: f32) {
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.w.is_finite()
        || !rect.h.is_finite()
        || rect.w <= 0.0
        || rect.h <= 0.0
    {
        return;
    }
    let Some((offset_y, sigma, alpha)) =
        popup_shadow_params(ctx.theme().tokens().shadow, ctx.scale())
    else {
        return;
    };
    let radius = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    ctx.fill_gaussian_shadow(
        rect,
        Color::rgba(0.0, 0.0, 0.0, alpha),
        radius,
        (0.0, offset_y),
        sigma,
    );
}

/// [`paint_popup_shadow`] 的脏区外扩边距。
///
/// 高斯核按 `3σ` 截断（与图层模糊边界外扩一致，向上取整），再加上投影偏移量。
/// 没有可见阴影时返回 `None`，让调用方回退到树级默认墨迹边距。
pub(crate) fn popup_shadow_ink_overflow(metrics: &dyn TextMetrics) -> Option<f32> {
    let (offset_y, sigma, _) = popup_shadow_params(metrics.theme_tokens().shadow, metrics.scale())?;
    let blur_halo = if sigma > 0.0 {
        (3.0 * sigma).ceil()
    } else {
        0.0
    };
    let halo = offset_y.abs() + blur_halo;
    (halo.is_finite() && halo > 0.0).then_some(halo)
}

/// 弹出面板的统一墨迹边距：合并主题阴影外溢与可选 Typography 墨迹外扩。
pub(crate) fn popup_ink_overflow(
    metrics: &dyn TextMetrics,
    typography: Option<&TypographyStyle>,
) -> Option<f32> {
    let shadow = popup_shadow_ink_overflow(metrics);
    let text = typography.map(|typography| typography_ink_overflow(metrics, typography));
    match (shadow, text) {
        (Some(shadow), Some(text)) => Some(shadow.max(text)),
        (Some(shadow), None) => Some(shadow),
        (None, Some(text)) => Some(text),
        (None, None) => None,
    }
}

/// 单个控件的可选样式覆盖。
///
/// 设置 `WidgetStyle` 后：
/// - 背景优先使用 `bg` / 渐变，未设置时回退主题底色；
/// - 圆角由 `radius` 决定（`0` 为直角）；
/// - 描边仅在显式设置 `border` 时绘制；
/// - 焦点描边优先使用 `focus_border`，未设置时仍保留主题焦点环。
///
/// 用法：
/// ```
/// use y901_widgets::{Button, WidgetStyle};
/// use y901_ui::Color;
///
/// let style = WidgetStyle::default()
///     .gradient(
///         Color::rgba(0.1, 0.5, 0.9, 1.0),
///         Color::rgba(0.5, 0.2, 0.9, 1.0),
///         (0.0, 1.0),
///     )
///     .radius(10.0)
///     .focus_border(Color::WHITE, 2.0);
/// let btn = Button::new("ok", "OK").style(style);
/// # let _ = btn;
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WidgetStyle {
    /// 背景起点色。`None` = 用主题色。
    pub bg: Option<Color>,
    /// 背景终点色。`Some` 时背景按 [`WidgetStyle::gradient_dir`] 走线性渐变。
    pub bg_to: Option<Color>,
    /// 渐变方向（像素空间向量）。默认 `(0, 1)` = 上→下。
    pub gradient_dir: (f32, f32),
    /// 圆角半径（像素）。`0` = 直角。
    pub radius: f32,
    /// 常驻描边色。`None` 表示不绘制自定义描边。
    pub border: Option<Color>,
    /// 常驻描边宽度。
    pub border_width: f32,
    /// 焦点描边色（键盘焦点时额外画一圈）。
    pub focus_border: Option<Color>,
    /// 焦点描边宽度。
    pub focus_border_width: f32,
    /// 滚动条轨道色。
    pub bar_track: Option<Color>,
    /// 滚动条滑块色。
    pub bar_thumb: Option<Color>,
    /// 滚动条宽度（像素，`0` = 用默认）。
    pub bar_width: f32,
    /// 滚动条圆角。
    pub bar_radius: f32,
}

impl WidgetStyle {
    /// **弱化文字**的样式。
    ///
    /// 注：`WidgetStyle` **没有前景色字段**（它只表达背景/描边），
    /// 所以这里只表达无背景；文字颜色请取
    /// `theme.muted_text_color()` 并传给控件的 `color(...)`。
    pub fn muted() -> Self {
        Self::default()
    }

    /// **分割线**：1px 高的线条用这个样式 + `FlexItem::height(1.0)`。
    pub fn divider(theme: &Theme) -> Self {
        Self {
            bg: Some(theme.divider_color()),
            radius: 0.0,
            ..Self::default()
        }
    }

    /// **输入框**：取 `text_input` 槽位的底色与边框色，圆角 4。
    pub fn input_field(theme: &Theme) -> Self {
        let s = theme.style(Role::TEXT_INPUT, State::Normal);
        Self {
            bg: Some(s.bg),
            border: Some(s.border),
            border_width: 1.0,
            radius: 4.0,
            ..Self::default()
        }
    }

    /// **主按钮**：取 `button` 槽位的按下态底色，圆角 6。
    pub fn primary_button(theme: &Theme) -> Self {
        let s = theme.style(Role::BUTTON, State::Pressed);
        Self {
            bg: Some(s.bg),
            radius: 6.0,
            ..Self::default()
        }
    }

    /// **次按钮**：比 panel 亮一档的底色 + 1px 边框，圆角 6。
    pub fn secondary_button(theme: &Theme) -> Self {
        let panel = theme.style(Role::PANEL, State::Hovered);
        Self {
            bg: Some(panel.bg),
            border: Some(theme.divider_color()),
            border_width: 1.0,
            radius: 6.0,
            ..Self::default()
        }
    }
    /// 背景纯色。
    pub fn bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    /// 背景渐变（起点 + 终点 + 方向）。
    pub fn gradient(mut self, from: Color, to: Color, dir: (f32, f32)) -> Self {
        self.bg = Some(from);
        self.bg_to = Some(to);
        self.gradient_dir = dir;
        self
    }

    /// 圆角半径。
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    /// 常驻描边。
    pub fn border(mut self, color: Color, width: f32) -> Self {
        self.border = Some(color);
        self.border_width = width;
        self
    }

    /// 焦点描边（键盘焦点时额外一圈）。
    pub fn focus_border(mut self, color: Color, width: f32) -> Self {
        self.focus_border = Some(color);
        self.focus_border_width = width;
        self
    }

    /// 滚动条样式。
    pub fn scrollbar(mut self, track: Color, thumb: Color, width: f32, radius: f32) -> Self {
        self.bar_track = Some(track);
        self.bar_thumb = Some(thumb);
        self.bar_width = width;
        self.bar_radius = radius;
        self
    }

    /// 是否配置了背景（纯色或渐变）。
    pub fn has_bg(&self) -> bool {
        self.bg.is_some()
    }

    /// 画背景：有渐变色走渐变（且带圆角），否则纯色。
    ///
    /// 输入：`ctx`、目标矩形。副作用：提交 1 个绘制原语。
    pub fn paint_bg(&self, ctx: &mut dyn y901_ui::RenderCtx, rect: y901_ui::Rect) {
        if let Some(from) = self.bg {
            let radius = if self.radius.is_finite() {
                self.radius.max(0.0)
            } else {
                0.0
            };
            match self.bg_to {
                Some(to) => ctx.fill_gradient_round_rect(rect, from, to, self.gradient_dir, radius),
                None => ctx.fill_round_rect(rect, from, radius),
            }
        }
    }

    /// 画常驻描边（如果有）。
    pub fn paint_border(&self, ctx: &mut dyn y901_ui::RenderCtx, rect: y901_ui::Rect) {
        if let Some(color) = self.border {
            if self.border_width.is_finite() && self.border_width > 0.0 {
                let radius = if self.radius.is_finite() {
                    self.radius.max(0.0)
                } else {
                    0.0
                };
                ctx.stroke_round_rect(rect, color, self.border_width, radius);
            }
        }
    }

    /// 画焦点描边（如果有）。
    pub fn paint_focus(
        &self,
        ctx: &mut dyn y901_ui::RenderCtx,
        rect: y901_ui::Rect,
        focused: bool,
    ) {
        if !focused {
            return;
        }
        if let Some(color) = self.focus_border {
            let w = if self.focus_border_width.is_finite() {
                self.focus_border_width.max(1.0)
            } else {
                1.0
            };
            let radius = if self.radius.is_finite() {
                self.radius.max(0.0)
            } else {
                0.0
            };
            ctx.stroke_round_rect(rect, color, w, radius);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typography_test_support::GaussianShadowCall;
    use y901_ui::theme::ThemeTokens;
    use y901_ui::{Pos, Size, TextMetrics, TextStyle, Theme};

    #[derive(Clone, Copy)]
    struct Stroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
    }

    struct RingRecorder {
        theme: Theme,
        scale: f32,
        strokes: Vec<Stroke>,
        gaussian_shadows: Vec<GaussianShadowCall>,
    }

    impl RingRecorder {
        fn new(theme: Theme) -> Self {
            Self {
                theme,
                scale: 1.0,
                strokes: Vec::new(),
                gaussian_shadows: Vec::new(),
            }
        }
    }

    impl TextMetrics for RingRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 8.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for RingRecorder {
        fn size(&self) -> Size {
            Size::new(200.0, 80.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(Stroke {
                rect,
                color,
                width,
                radius: 0.0,
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(Stroke {
                rect,
                color,
                width,
                radius,
            });
        }

        fn fill_gaussian_shadow(
            &mut self,
            rect: Rect,
            color: Color,
            radius: f32,
            offset: (f32, f32),
            sigma: f32,
        ) {
            self.gaussian_shadows
                .push((rect, color, radius, offset, sigma));
        }

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            text.chars().count() as f32 * 8.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn focus_ring_uses_default_tokens_and_insets_by_offset() {
        let mut ctx = RingRecorder::new(Theme::DARK);
        let rect = Rect::new(10.0, 10.0, 100.0, 40.0);
        paint_focus_ring(&mut ctx, rect, 4.0);

        let ring = ThemeTokens::DEFAULT.focus_ring;
        assert_eq!(ctx.strokes.len(), 1);
        let stroke = ctx.strokes[0];
        assert_eq!(stroke.color, ring.color);
        assert_eq!(stroke.width, ring.width);
        assert_eq!(
            stroke.rect,
            Rect::new(
                rect.x + ring.offset,
                rect.y + ring.offset,
                rect.w - ring.offset * 2.0,
                rect.h - ring.offset * 2.0,
            ),
            "焦点环必须按 offset 向内收缩，避免被父级裁剪"
        );
        assert_eq!(
            stroke.radius,
            (4.0 - ring.offset).max(0.0),
            "内缩后圆角应扣掉 offset"
        );
    }

    #[test]
    fn focus_ring_follows_high_contrast_tokens() {
        let mut ctx = RingRecorder::new(Theme::HIGH_CONTRAST);
        let rect = Rect::new(0.0, 0.0, 80.0, 24.0);
        paint_focus_ring(&mut ctx, rect, 0.0);

        let ring = ThemeTokens::HIGH_CONTRAST.focus_ring;
        assert_eq!(ctx.strokes.len(), 1);
        assert_eq!(ctx.strokes[0].color, ring.color);
        assert_eq!(ctx.strokes[0].width, ring.width);
        assert!(
            ctx.strokes[0].width > ThemeTokens::DEFAULT.focus_ring.width,
            "高对比焦点环必须更宽"
        );
    }

    #[test]
    fn focus_ring_scales_with_dpi() {
        let mut ctx = RingRecorder::new(Theme::DARK);
        ctx.scale = 2.0;
        let rect = Rect::new(10.0, 10.0, 100.0, 40.0);
        paint_focus_ring(&mut ctx, rect, 6.0);

        let ring = ThemeTokens::DEFAULT.focus_ring;
        assert_eq!(ctx.strokes.len(), 1);
        assert_eq!(ctx.strokes[0].width, ring.width * 2.0);
        assert_eq!(
            ctx.strokes[0].rect,
            Rect::new(
                rect.x + ring.offset * 2.0,
                rect.y + ring.offset * 2.0,
                rect.w - ring.offset * 4.0,
                rect.h - ring.offset * 4.0,
            )
        );
        assert_eq!(ctx.strokes[0].radius, 6.0 - ring.offset * 2.0);
    }

    #[test]
    fn focus_ring_honours_custom_tokens() {
        let ring = y901_ui::theme::FocusRing {
            width: 5.0,
            offset: 1.0,
            color: Color::WHITE,
        };
        let theme = Theme::DARK.with_tokens(ThemeTokens {
            focus_ring: ring,
            ..ThemeTokens::DEFAULT
        });
        let mut ctx = RingRecorder::new(theme);
        paint_focus_ring(&mut ctx, Rect::new(0.0, 0.0, 50.0, 20.0), 2.0);

        assert_eq!(ctx.strokes.len(), 1);
        assert_eq!(ctx.strokes[0].color, Color::WHITE);
        assert_eq!(ctx.strokes[0].width, 5.0);
        assert_eq!(ctx.strokes[0].rect, Rect::new(1.0, 1.0, 48.0, 18.0));
    }

    #[test]
    fn focus_ring_skips_empty_rects_and_falls_back_when_too_small() {
        let mut ctx = RingRecorder::new(Theme::DARK);
        paint_focus_ring(&mut ctx, Rect::ZERO, 0.0);
        assert!(ctx.strokes.is_empty(), "空矩形不应画焦点环");

        let tiny = Rect::new(0.0, 0.0, 2.0, 2.0);
        paint_focus_ring(&mut ctx, tiny, 0.0);
        assert_eq!(ctx.strokes.len(), 1);
        assert_eq!(
            ctx.strokes[0].rect, tiny,
            "控件小于环间距时应退回贴边，保证焦点仍可见"
        );
    }

    #[test]
    fn popup_shadow_uses_theme_tokens_and_dpi_scale() {
        let rect = Rect::new(10.0, 20.0, 120.0, 80.0);
        let mut ctx = RingRecorder::new(Theme::DARK);
        paint_popup_shadow(&mut ctx, rect, 8.0);

        let shadow = ThemeTokens::DEFAULT.shadow;
        assert_eq!(ctx.gaussian_shadows.len(), 1);
        let (actual_rect, color, radius, offset, sigma) = ctx.gaussian_shadows[0];
        assert_eq!(actual_rect, rect);
        assert_eq!(radius, 8.0);
        assert_eq!(color, Color::rgba(0.0, 0.0, 0.0, shadow.alpha));
        assert_eq!(offset, (0.0, shadow.offset_y));
        assert_eq!(sigma, shadow.blur * 0.5, "blur 半径按 CSS 语义换算为 σ");

        ctx.gaussian_shadows.clear();
        ctx.scale = 2.0;
        paint_popup_shadow(&mut ctx, rect, 16.0);
        let (_, _, _, offset, sigma) = ctx.gaussian_shadows[0];
        assert_eq!(offset, (0.0, shadow.offset_y * 2.0));
        assert_eq!(sigma, shadow.blur, "σ 必须随 DPI 缩放");
    }

    #[test]
    fn popup_shadow_is_disabled_by_high_contrast_and_rejects_empty_rects() {
        let mut ctx = RingRecorder::new(Theme::HIGH_CONTRAST);
        paint_popup_shadow(&mut ctx, Rect::new(0.0, 0.0, 100.0, 60.0), 4.0);
        assert!(
            ctx.gaussian_shadows.is_empty(),
            "高对比主题的阴影令牌为 0，不得绘制投影"
        );
        assert!(
            popup_shadow_ink_overflow(&ctx).is_none(),
            "没有可见阴影时不得伪造外溢边距"
        );

        let mut dark = RingRecorder::new(Theme::DARK);
        paint_popup_shadow(&mut dark, Rect::ZERO, 4.0);
        paint_popup_shadow(&mut dark, Rect::new(f32::NAN, 0.0, 10.0, 10.0), 4.0);
        assert!(dark.gaussian_shadows.is_empty(), "空/非有限矩形必须忽略");
    }

    #[test]
    fn popup_ink_overflow_covers_shadow_halo_and_typography() {
        let mut ctx = RingRecorder::new(Theme::DARK);
        let shadow = ThemeTokens::DEFAULT.shadow;
        let expected_halo = shadow.offset_y.abs() + (3.0 * shadow.blur * 0.5).ceil();
        assert_eq!(popup_shadow_ink_overflow(&ctx), Some(expected_halo));
        assert_eq!(popup_ink_overflow(&ctx, None), Some(expected_halo));

        ctx.scale = 2.0;
        let scaled = shadow.offset_y.abs() * 2.0 + (3.0 * shadow.blur).ceil();
        assert_eq!(popup_shadow_ink_overflow(&ctx), Some(scaled));

        let typography = TypographyStyle::default();
        let combined = popup_ink_overflow(&ctx, Some(&typography)).expect("合并边距");
        assert!(
            combined >= scaled && combined >= typography_ink_overflow(&ctx, &typography),
            "合并边距必须覆盖阴影与文字墨迹中的较大者"
        );

        let mut high = RingRecorder::new(Theme::HIGH_CONTRAST);
        let text_only =
            popup_ink_overflow(&high, Some(&typography)).expect("高对比仍保留文字墨迹边距");
        assert_eq!(
            text_only,
            typography_ink_overflow(&high, &typography),
            "阴影关闭时只能由文字墨迹决定边距"
        );
        high.scale = 1.0;
        assert!(popup_shadow_ink_overflow(&high).is_none());
    }
}
