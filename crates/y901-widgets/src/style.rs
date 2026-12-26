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
    }

    impl RingRecorder {
        fn new(theme: Theme) -> Self {
            Self {
                theme,
                scale: 1.0,
                strokes: Vec::new(),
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
}
