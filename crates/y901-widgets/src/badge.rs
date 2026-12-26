//! Badge：小徽标（胶囊标签 / 纯圆点）。
//!
//! 为什么需要它：列表项旁边"未读 3"、"beta"、"失败"这类短标记非常常见，
//! 没有它就只能拼 TextLabel + 背景，颜色语义（成功/警告/错误）还得自己定。

use y901_ui::widget::FlexItem;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Pos, Rect, RenderCtx, Role, Semantics, Size, State,
    TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

/// 徽标语义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeKind {
    /// 中性灰。
    Default,
    /// 强调（蓝）。
    Accent,
    /// 成功（绿）。
    Success,
    /// 警告（黄）。
    Warning,
    /// 错误（红）。
    Error,
}

impl BadgeKind {
    /// 底色：Accent 取主题按钮按下态，其余从语义色压暗 0.62。
    fn bg(self, theme: &y901_ui::Theme) -> Option<Color> {
        let dim = |c: y901_ui::Color| y901_ui::Color::rgba(c.r * 0.62, c.g * 0.62, c.b * 0.62, 1.0);
        match self {
            BadgeKind::Default => None,
            BadgeKind::Accent => Some(
                theme
                    .style(y901_ui::Role::BUTTON, y901_ui::State::Pressed)
                    .bg,
            ),
            BadgeKind::Success => Some(dim(theme.success_color())),
            BadgeKind::Warning => Some(dim(theme.warning_color())),
            BadgeKind::Error => Some(dim(theme.error_color())),
        }
    }

    /// 文字色：彩色底用白字；`Default` 用主题正文色
    ///（否则 LIGHT 主题下浅底上白字看不清）。
    fn fg(self, theme: &y901_ui::Theme) -> Color {
        match self {
            BadgeKind::Default => theme.style(y901_ui::Role::TEXT, y901_ui::State::Normal).fg,
            _ => Color::WHITE,
        }
    }

    /// 语义名。
    pub fn as_str(self) -> &'static str {
        match self {
            BadgeKind::Default => "default",
            BadgeKind::Accent => "accent",
            BadgeKind::Success => "success",
            BadgeKind::Warning => "warning",
            BadgeKind::Error => "error",
        }
    }
}

/// 文字高度（12px 字 + 上下 2px 内边距）。
const BADGE_H: f32 = 18.0;

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn token_metric(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// 小徽标。
pub struct Badge {
    id: String,
    text: String,
    label: Option<String>,
    kind: BadgeKind,
    dot_only: bool,
    rect: Rect,
    item: FlexItem,
    /// 可选样式覆盖（仅容器型表面）。
    style: Option<crate::style::WidgetStyle>,
    /// DPI 缩放（`measure` 里唯一写入；未测过时 1.0）。
    scale: f32,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl Badge {
    /// 带文字的徽标。
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            label: None,
            kind: BadgeKind::Default,
            dot_only: false,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            scale: 1.0,
            typography: None,
        }
    }

    /// 只有圆点、没有文字。
    pub fn dot(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: String::new(),
            label: None,
            kind: BadgeKind::Default,
            dot_only: true,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            scale: 1.0,
            typography: None,
        }
    }

    /// 设置语义类型。
    pub fn kind(mut self, kind: BadgeKind) -> Self {
        self.kind = kind;
        self
    }

    /// 无障碍名称；纯圆点徽标没有可见文字时必须用它在语义树中命名。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = Some(text.into());
        self
    }

    /// **覆盖容器型表面**（背景 / 描边 / 圆角）。
    ///
    /// 注意：语义色（如 switch 轨道、error 红、empty 灰）**不**由它覆盖 ——
    /// 那些走 `Theme`，否则会破坏 DARK/LIGHT 自适应。
    pub fn style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径与固定徽标高度；设置后文字度量、行高
    /// 与绘制都绑定到该样式，徽标至少和行高一样高。文字颜色仍来自
    /// [`BadgeKind`]。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }
}

impl Widget for Badge {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::TEXT
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalized_scale(m.scale());
        let tokens = m.theme_tokens();
        let dot_d = token_metric(tokens.spacing.sm) * self.scale;
        if self.dot_only {
            return c.constrain(Size::new(dot_d, dot_d));
        }
        let (tw, line_h) = match &self.typography {
            Some(typography) => (
                m.measure_text_styled(&self.text, typography).w,
                m.line_height_styled(typography),
            ),
            None => {
                let style = TextStyle::fg(Color::WHITE);
                (m.measure_text(&self.text, &style).w, BADGE_H * self.scale)
            }
        };
        c.constrain(Size::new(
            tw + dot_d * 2.0,
            line_h.max(BADGE_H * self.scale),
        ))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.scale = normalized_scale(m.scale());
        self.rect = rect;
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0
            || self.rect.h <= 0.0
            || !self.rect.x.is_finite()
            || !self.rect.y.is_finite()
            || !self.rect.w.is_finite()
            || !self.rect.h.is_finite()
        {
            return;
        }
        let default_radius = if self.dot_only {
            self.rect.w.min(self.rect.h) * 0.5
        } else {
            self.rect.h * 0.5
        };
        let radius = match self.style.map(|style| style.radius) {
            Some(radius) if radius.is_finite() && radius > 0.0 => radius,
            _ => default_radius,
        };
        let fallback = ctx.theme().style(Role::PANEL, State::Hovered).bg;
        let bg = self
            .style
            .and_then(|style| style.bg)
            .or_else(|| self.kind.bg(ctx.theme()))
            .unwrap_or(fallback);
        let gradient = self.style.and_then(|style| {
            style
                .bg
                .zip(style.bg_to)
                .map(|(_, to)| (to, style.gradient_dir))
        });
        if let Some((to, dir)) = gradient {
            ctx.fill_gradient_round_rect(self.rect, bg, to, dir, radius);
        } else {
            ctx.fill_round_rect(self.rect, bg, radius);
        }
        if let Some(style) = self.style {
            if let Some(border) = style.border {
                if style.border_width.is_finite() && style.border_width > 0.0 {
                    ctx.stroke_round_rect(self.rect, border, style.border_width, radius);
                }
            }
        }
        if self.dot_only {
            return;
        }
        ctx.push_clip(self.rect);
        let fg = self.kind.fg(ctx.theme());
        if let Some(typography) = &self.typography {
            let style = crate::style::typography_text_style(typography, fg);
            let tw = ctx.measure_text_styled(&self.text, typography).w;
            let tx = self.rect.x + (self.rect.w - tw) * 0.5;
            let ty = self.rect.y + (self.rect.h - ctx.line_height_styled(typography)) * 0.5;
            ctx.draw_text_styled(Pos::new(tx, ty), &self.text, &style, typography);
        } else {
            let style = TextStyle::fg(fg);
            let tw = ctx.measure_text(&self.text, &style).w;
            let tx = self.rect.x + (self.rect.w - tw) * 0.5;
            let ty = self.rect.y + (self.rect.h - ctx.line_height(&style)) * 0.5;
            ctx.draw_text(Pos::new(tx, ty), &self.text, &style);
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        let label = self.label.clone().unwrap_or_else(|| self.text.clone());
        Semantics::default()
            .exposed(!label.is_empty())
            // 徽标的文字**就是它的名字**（不再拼 id、也不再重复塞进 value）。
            .label(label)
            .prop("kind", self.kind.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::ThemeTokens;
    use y901_ui::Theme;

    use crate::typography_test_support::{
        probe_typography, StyledProbe, STYLED_ADVANCE, STYLED_HEIGHT,
    };

    struct Metrics;
    impl TextMetrics for Metrics {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0, 14.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct ScaleMetrics(f32);
    impl TextMetrics for ScaleMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * normalized_scale(self.0),
                14.0 * normalized_scale(self.0),
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0 * normalized_scale(self.0)
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    #[derive(Clone, Copy)]
    struct Stroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
    }

    #[derive(Clone, Copy)]
    struct Gradient {
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
        radius: f32,
    }

    struct PaintRec {
        theme: Theme,
        round_fills: Vec<(Rect, Color, f32)>,
        gradients: Vec<Gradient>,
        strokes: Vec<Stroke>,
        texts: Vec<(String, Color)>,
        clips: Vec<Rect>,
        clip_pushes: usize,
    }

    impl Default for PaintRec {
        fn default() -> Self {
            Self {
                theme: Theme::DARK,
                round_fills: Vec::new(),
                gradients: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                clips: Vec::new(),
                clip_pushes: 0,
            }
        }
    }

    impl TextMetrics for PaintRec {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    impl RenderCtx for PaintRec {
        fn size(&self) -> Size {
            Size::new(200.0, 100.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.round_fills.push((rect, color, radius));
        }

        fn fill_gradient_round_rect(
            &mut self,
            rect: Rect,
            from: Color,
            to: Color,
            dir: (f32, f32),
            radius: f32,
        ) {
            self.gradients.push(Gradient {
                rect,
                from,
                to,
                dir,
                radius,
            });
        }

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

        fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.texts.push((text.to_string(), style.fg));
            text.chars().count() as f32 * 7.0
        }

        fn push_clip(&mut self, rect: Rect) {
            self.clip_pushes += 1;
            self.clips.push(rect);
        }

        fn pop_clip(&mut self) {
            self.clips.pop();
        }

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    fn arrange(badge: &mut Badge, rect: Rect, metrics: &dyn TextMetrics) {
        let mut cache = LayoutCache::new();
        badge.arrange(rect, metrics, &mut cache);
    }

    #[test]
    fn text_badge_is_wider_than_dot() {
        let mut a = Badge::new("a", "beta");
        let mut b = Badge::dot("b");
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(200.0, 100.0));
        let sa = a.measure(&Metrics, c, &mut cache);
        let sb = b.measure(&Metrics, c, &mut cache);
        assert!(
            sa.w > sb.w && sb.w == ThemeTokens::DEFAULT.spacing.sm,
            "{} vs {}",
            sa.w,
            sb.w
        );
        assert_eq!(sa.h, BADGE_H);
    }

    #[test]
    fn default_text_and_dot_badges_keep_pill_and_circle_radii() {
        let mut badge = Badge::new("text", "beta").kind(BadgeKind::Accent);
        arrange(&mut badge, Rect::new(0.0, 0.0, 60.0, BADGE_H), &Metrics);
        let mut recorder = PaintRec::default();
        badge.render(&mut recorder);
        let rect = Rect::new(0.0, 0.0, 60.0, BADGE_H);
        let expected_bg = BadgeKind::Accent
            .bg(&Theme::DARK)
            .expect("accent badge has a background");
        assert_eq!(
            recorder.round_fills,
            vec![(rect, expected_bg, BADGE_H * 0.5)]
        );
        assert!(recorder.clips.is_empty());
        assert_eq!(recorder.clip_pushes, 1);
        assert_eq!(
            recorder.texts,
            vec![("beta".to_string(), BadgeKind::Accent.fg(&Theme::DARK))]
        );

        let mut dot = Badge::dot("dot");
        let dot_d = ThemeTokens::DEFAULT.spacing.sm;
        arrange(&mut dot, Rect::new(0.0, 0.0, dot_d, dot_d), &Metrics);
        let mut recorder = PaintRec::default();
        dot.render(&mut recorder);
        assert_eq!(recorder.round_fills.len(), 1);
        assert_eq!(recorder.round_fills[0].2, dot_d * 0.5);
        assert!(recorder.texts.is_empty());
    }

    #[test]
    fn badge_measure_consumes_spacing_token_for_padding_and_dot() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.sm = 14.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = PaintRec {
            theme,
            ..PaintRec::default()
        };
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(200.0, 100.0));

        let mut text = Badge::new("text", "beta");
        let size = text.measure(&metrics, constraints, &mut cache);
        assert_eq!(size, Size::new(56.0, BADGE_H));

        let mut dot = Badge::dot("dot");
        let size = dot.measure(&metrics, constraints, &mut cache);
        assert_eq!(size, Size::new(14.0, 14.0));
    }

    #[test]
    fn style_gradient_border_and_radius_are_applied() {
        let from = Color::rgba(0.1, 0.4, 0.9, 1.0);
        let to = Color::rgba(0.7, 0.2, 0.5, 1.0);
        let border = Color::WHITE;
        let style = crate::style::WidgetStyle::default()
            .gradient(from, to, (1.0, 0.0))
            .radius(3.0)
            .border(border, 2.0);
        let mut badge = Badge::new("badge", "beta").style(style);
        let rect = Rect::new(4.0, 5.0, 70.0, 20.0);
        arrange(&mut badge, rect, &Metrics);
        let mut recorder = PaintRec::default();
        badge.render(&mut recorder);

        assert!(recorder.round_fills.is_empty());
        assert_eq!(recorder.gradients.len(), 1);
        let gradient = recorder.gradients[0];
        assert_eq!(gradient.rect, rect);
        assert_eq!(gradient.from, from);
        assert_eq!(gradient.to, to);
        assert_eq!(gradient.dir, (1.0, 0.0));
        assert_eq!(gradient.radius, 3.0);
        assert_eq!(recorder.strokes.len(), 1);
        let stroke = recorder.strokes[0];
        assert_eq!(stroke.rect, rect);
        assert_eq!(stroke.color, border);
        assert_eq!(stroke.width, 2.0);
        assert_eq!(stroke.radius, 3.0);
    }

    #[test]
    fn dot_style_can_override_shape_and_border() {
        let from = Color::rgba(0.2, 0.6, 0.3, 1.0);
        let to = Color::rgba(0.1, 0.3, 0.2, 1.0);
        let border = Color::WHITE;
        let style = crate::style::WidgetStyle::default()
            .gradient(from, to, (0.0, 1.0))
            .radius(2.5)
            .border(border, 1.5);
        let mut dot = Badge::dot("dot").style(style);
        let rect = Rect::new(0.0, 0.0, 10.0, 10.0);
        arrange(&mut dot, rect, &Metrics);
        let mut recorder = PaintRec::default();
        dot.render(&mut recorder);

        assert_eq!(recorder.gradients.len(), 1);
        assert_eq!(recorder.gradients[0].from, from);
        assert_eq!(recorder.gradients[0].radius, 2.5);
        assert_eq!(recorder.strokes.len(), 1);
        assert_eq!(recorder.strokes[0].color, border);
        assert_eq!(recorder.strokes[0].radius, 2.5);
        assert!(recorder.texts.is_empty());
    }

    #[test]
    fn non_finite_metrics_scale_falls_back_to_unit_scale() {
        let mut badge = Badge::new("badge", "beta");
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(200.0, 100.0));
        let expected = badge.measure(&Metrics, constraints, &mut cache);
        let invalid = badge.measure(&ScaleMetrics(f32::NAN), constraints, &mut cache);
        assert_eq!(invalid, expected);
        assert_eq!(badge.scale, 1.0);

        arrange(
            &mut badge,
            Rect::new(0.0, 0.0, expected.w, expected.h),
            &ScaleMetrics(f32::INFINITY),
        );
        assert_eq!(badge.scale, 1.0);
        let mut recorder = PaintRec::default();
        badge.render(&mut recorder);
        assert!(recorder
            .round_fills
            .iter()
            .all(|(rect, _, radius)| rect.w.is_finite()
                && rect.h.is_finite()
                && radius.is_finite()
                && *radius > 0.0));
    }

    #[test]
    fn dot_semantics_require_an_explicit_label() {
        let unnamed = Badge::dot("unknown").kind(BadgeKind::Error).semantics();
        assert!(!unnamed.exposed_to_ai);
        assert!(unnamed.label.is_empty());
        assert!(unnamed
            .props
            .iter()
            .any(|(key, value)| key == "kind" && value == "error"));

        let named = Badge::dot("online")
            .kind(BadgeKind::Success)
            .label("Service online")
            .semantics();
        assert!(named.exposed_to_ai);
        assert_eq!(named.label, "Service online");
        assert!(named
            .props
            .iter()
            .any(|(key, value)| key == "kind" && value == "success"));

        let text = Badge::new("beta", "beta").semantics();
        assert!(text.exposed_to_ai);
        assert_eq!(text.label, "beta");
    }

    #[test]
    fn typography_badge_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut badge = Badge::new("styled.badge", "beta").typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = badge.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        let dot_d = ThemeTokens::DEFAULT.spacing.sm.max(0.0);
        assert_eq!(
            size.h,
            STYLED_HEIGHT.max(BADGE_H),
            "styled 徽标高度必须容纳 styled 行高"
        );
        assert_eq!(size.w, 4.0 * STYLED_ADVANCE + dot_d * 2.0);
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(badge.ink_overflow(&probe), Some(6.0));

        arrange(&mut badge, Rect::new(0.0, 0.0, size.w, size.h), &probe);
        let mut probe = probe;
        badge.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].text, "beta");
        assert_eq!(calls[0].typography, typography);
        assert_eq!(calls[0].style.size, Some(18.0));
        assert!(calls[0].style.italic);
        assert!(!calls[0].style.bold);
    }

    #[test]
    fn legacy_badge_without_typography_never_uses_styled_hooks() {
        let mut badge = Badge::new("legacy.badge", "beta");
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = badge.measure(
            &probe,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        let dot_d = ThemeTokens::DEFAULT.spacing.sm.max(0.0);
        assert_eq!(size.h, BADGE_H);
        assert_eq!(size.w, 4.0 * 10.0 + dot_d * 2.0);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(badge.ink_overflow(&probe), None);

        arrange(&mut badge, Rect::new(0.0, 0.0, size.w, size.h), &probe);
        let mut probe = probe;
        badge.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 1);
        assert!(probe.styled_calls.borrow().is_empty());
    }
}
