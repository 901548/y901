//! ProgressBar：只读进度条。
//!
//! 视觉：圆角轨道 + 进度条（宽度 = value × 轨道宽度）；轨道高度与圆角由
//! `ThemeTokens::control.height` 和当前 DPI 共同决定。
//! 无交互。`value` 越界时 **clamp** 到 `0..=1`，不 panic、不外溢。

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Constraints, EventCtx, EventResult, Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics,
    TypographyStyle, UiEvent, Widget,
};

/// 默认控件高度下轨道占比。
///
/// `ThemeTokens::control.height` 的 1/4 在默认 32px 下得到 8px，与历史视觉一致；
/// 自定义控件高度会同步改变轨道高度，避免展示型控件停留在旧的固定像素。
const TRACK_HEIGHT_RATIO: f32 = 0.25;

fn normalized_value(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn track_height(tokens: ThemeTokens, scale: f32) -> f32 {
    let scale = crate::normalized_scale(scale);
    (tokens.control.height.max(0.0) * TRACK_HEIGHT_RATIO * scale).max(1.0)
}

/// 只读进度条。
pub struct ProgressBar {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    /// 进度（0..=1，越界自动 clamp）
    value: f32,
    /// 是否在轨道中间显示百分比文字
    show_text: bool,
    rect: Rect,
    /// 在 Flex 中的尺寸约束
    item: y901_ui::FlexItem,
    /// 最近一次布局的 DPI 缩放。
    scale: f32,
    /// 最近一次布局使用的主题令牌。
    tokens: ThemeTokens,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl ProgressBar {
    /// 创建进度条。`value` 会被 clamp 到 `0..=1`。
    pub fn new(id: impl Into<String>, value: f32) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            value: normalized_value(value),
            show_text: false,
            rect: Rect::ZERO,
            item: y901_ui::FlexItem::default(),
            scale: 1.0,
            tokens: ThemeTokens::DEFAULT,
            typography: None,
        }
    }

    /// 无障碍名称（读屏器念的名字；空 = 不提供）。
    ///
    /// 为什么不给默认值：语义里曾经写 `format!("… {}", self.id)`，于是读屏器把
    /// **内部 id** 念给用户听（真机 UIA 验收抓到的缺陷之一）。组件编不出人话，
    /// 就该留空让使用方补 —— 空名字比"念实现细节"好。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 设置在 Flex 中的尺寸约束（链式）。
    pub fn flex_item(mut self, item: y901_ui::FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 是否显示百分比文字。
    pub fn show_text(mut self, show: bool) -> Self {
        self.show_text = show;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 只影响 `show_text(true)` 时的百分比文字度量与绘制；未设置时保持旧的
    /// [`y901_ui::TextStyle`] 路径。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置进度（自动 clamp）。
    pub fn set_value(&mut self, value: f32) {
        self.value = normalized_value(value);
    }

    /// 当前进度（已 clamp）。
    pub fn value(&self) -> f32 {
        self.value
    }

    /// 轨道矩形（垂直居中于自身矩形）。
    fn track(&self) -> Rect {
        let h = track_height(self.tokens, self.scale).min(self.rect.h);
        Rect::new(
            self.rect.x,
            self.rect.y + (self.rect.h - h) * 0.5,
            self.rect.w.max(0.0),
            h,
        )
    }
}

impl Widget for ProgressBar {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"进度条"（配色仍走 panel 槽）。
        Role::PROGRESS
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = crate::normalized_scale(m.scale());
        self.tokens = m.theme_tokens();
        c.constrain(Size::new(c.max.w, track_height(self.tokens, self.scale)))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = crate::normalized_scale(m.scale());
        self.tokens = m.theme_tokens();
    }

    fn flex(&self) -> y901_ui::FlexItem {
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
        let track = self.track();
        if track.w <= 0.0 || track.h <= 0.0 {
            return;
        }
        let bg = ctx.theme().style(Role::PANEL, State::Normal);
        let fg = ctx.theme().style(Role::BUTTON, State::Selected);
        let radius = track.h * 0.5;

        // 轨道
        ctx.fill_round_rect(track, bg.bg, radius);

        // 进度：宽度 = value × 轨道宽。
        // value=0 时宽度为 0 → 直接跳过（画 0 宽矩形没有意义，还会在部分后端产生 1px 伪影）
        let w = track.w * self.value;
        if w > 0.0 {
            ctx.fill_round_rect(Rect::new(track.x, track.y, w, track.h), fg.bg, radius);
        }

        if self.show_text {
            let text = format!("{:.0}%", self.value * 100.0);
            if let Some(typography) = &self.typography {
                let style = crate::style::typography_text_style(typography, fg.fg);
                let tw = ctx.measure_text_styled(&text, typography).w;
                let tx = track.x + (track.w - tw) * 0.5;
                let ty = track.y + (track.h - ctx.line_height_styled(typography)) * 0.5;
                ctx.draw_text_styled(y901_ui::Pos::new(tx, ty), &text, &style, typography);
            } else {
                let style = y901_ui::TextStyle::fg(fg.fg);
                let tw = ctx.measure_text(&text, &style).w;
                let tx = track.x + (track.w - tw) * 0.5;
                let ty = track.y + (track.h - ctx.line_height(&style)) * 0.5;
                ctx.draw_text(y901_ui::Pos::new(tx, ty), &text, &style);
            }
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(format!("{:.2}", self.value))
            .prop("value", format!("{:.2}", self.value))
            // 进度是后台信息：空闲时播报即可。
            .live(y901_ui::LiveRegion::Polite)
            .value_range(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Color, Pos, TextStyle, Theme};

    use crate::typography_test_support::{probe_typography, StyledProbe};

    const W: u32 = 200;
    const H: u32 = 40;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    /// 渲染一个进度条并回读像素。
    fn render(value: f32) -> (SoftBackend, Rect) {
        use y901_ui::layout::LayoutCache;
        let mut s = soft();
        s.clear();
        let mut bar = ProgressBar::new("p", value);
        let rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        let mut cache = LayoutCache::new();
        bar.arrange(rect, &s, &mut cache);
        bar.render(&mut s);
        (s, rect)
    }

    /// 在**轨道范围内**统计进度色像素数。
    ///
    /// 为什么必须限定范围：画布背景也"不等于轨道色"，
    /// 不限定就会把整幅画布算成进度（实测踩过：150px vs 预期 50px）。
    fn progress_pixels(s: &SoftBackend, y: u32, track_w: u32, color: (u8, u8, u8)) -> u32 {
        (0..track_w).filter(|&x| px(s, x, y) == color).count() as u32
    }

    fn px(s: &SoftBackend, x: u32, y: u32) -> (u8, u8, u8) {
        let p = s.pixel(x, y).expect("像素");
        (
            ((p >> 16) & 0xFF) as u8,
            ((p >> 8) & 0xFF) as u8,
            (p & 0xFF) as u8,
        )
    }

    #[test]
    fn value_is_clamped_on_construction() {
        assert_eq!(ProgressBar::new("a", 1.5).value(), 1.0);
        assert_eq!(ProgressBar::new("b", -0.5).value(), 0.0);
        assert_eq!(ProgressBar::new("c", 0.25).value(), 0.25);
    }

    #[test]
    fn non_finite_values_cannot_poison_state_or_percentage_text() {
        let mut bar = ProgressBar::new("nan", f32::NAN).show_text(true);
        assert_eq!(bar.value(), 0.0);
        assert_eq!(bar.semantics().value, "0.00");
        assert_eq!(bar.semantics().props[0].1, "0.00");

        bar.set_value(f32::INFINITY);
        assert_eq!(bar.value(), 1.0);
        bar.set_value(f32::NEG_INFINITY);
        assert_eq!(bar.value(), 0.0);
        bar.set_value(f32::NAN);
        assert_eq!(bar.value(), 0.0);

        let theme = Theme::DARK;
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut cache = LayoutCache::new();
        let measured = bar.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        bar.arrange(Rect::from_size(measured), &metrics, &mut cache);
        let mut recorder = TokenRecorder::new(theme, 1.0);
        bar.render(&mut recorder);
        assert_eq!(recorder.texts[0].1, "0%");
        assert_eq!(bar.semantics().value, "0.00");
    }

    #[test]
    fn zero_value_draws_no_progress() {
        let (s, rect) = render(0.0);
        let y = (rect.y + rect.h * 0.5) as u32;
        // 轨道左端应是轨道色（没有被进度覆盖）
        let track_color = px(&s, 1, y);
        let mid = px(&s, 50, y);
        assert_eq!(mid, track_color, "value=0 时中点应仍是轨道色");
    }

    #[test]
    fn half_value_covers_half_the_track() {
        // 先用 value=1.0 学习"进度色"（不硬编码主题色）
        let (full, frect) = render(1.0);
        let fy = (frect.y + frect.h * 0.5) as u32;
        let progress_color = px(&full, 1, fy);

        let (s, rect) = render(0.5);
        let y = (rect.y + rect.h * 0.5) as u32;
        let w = progress_pixels(&s, y, 100, progress_color);
        eprintln!("[progress] value=0.5 的进度像素 = {w}px（轨道宽 100）");
        assert!((w as i32 - 50).abs() <= 2, "value=0.5 应覆盖半宽，实际 {w}");
    }

    #[test]
    fn full_value_covers_the_whole_track() {
        let (s, rect) = render(1.0);
        let y = (rect.y + rect.h * 0.5) as u32;
        let left = px(&s, 1, y);
        let right = px(&s, 98, y);
        assert_eq!(left, right, "value=1 时两端应是同一进度色");
        // 与 value=0 的轨道色不同
        let (s0, r0) = render(0.0);
        let y0 = (r0.y + r0.h * 0.5) as u32;
        assert_ne!(left, px(&s0, 1, y0), "进度色应与轨道色不同");
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let (hi, rect) = render(1.5);
        let y = (rect.y + rect.h * 0.5) as u32;
        let (lo, r0) = render(-0.5);
        let y0 = (r0.y + r0.h * 0.5) as u32;
        assert_eq!(px(&hi, 50, y), px(&hi, 2, y), "value=1.5 应 clamp 成满格");
        assert_ne!(
            px(&lo, 50, y0),
            px(&hi, 50, y),
            "value=-0.5 应 clamp 成空格"
        );
    }

    #[test]
    fn track_height_scales_with_dpi() {
        struct Metrics(f32);
        impl TextMetrics for Metrics {
            fn measure_text(&self, _: &str, _: &y901_ui::TextStyle) -> Size {
                Size::ZERO
            }
            fn line_height(&self, _: &y901_ui::TextStyle) -> f32 {
                14.0 * self.0
            }
            fn scale(&self) -> f32 {
                self.0
            }
        }

        let mut bar = ProgressBar::new("p", 0.5);
        let mut cache = y901_ui::layout::LayoutCache::new();
        let mut metrics = Metrics(1.5);
        let measured = bar.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        assert!((measured.h - 12.0).abs() < 0.01);
        bar.arrange(Rect::new(0.0, 0.0, 200.0, 40.0), &metrics, &mut cache);
        assert!((bar.track().h - 12.0).abs() < 0.01);
        metrics.0 = 2.0;
        bar.arrange(Rect::new(0.0, 0.0, 200.0, 40.0), &metrics, &mut cache);
        assert!((bar.track().h - 16.0).abs() < 0.01);
    }

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<(Rect, Color, f32)>,
        texts: Vec<(Pos, String)>,
    }

    impl TokenRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                texts: Vec::new(),
            }
        }
    }

    impl TextMetrics for TokenRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                14.0 * self.scale,
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0 * self.scale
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
            Size::new(200.0, 100.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color, 0.0));
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push((rect, color, radius));
        }

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.texts.push((origin, text.to_string()));
            text.chars().count() as f32 * 7.0 * self.scale
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn control_height_token_drives_track_and_progress_geometry() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.height = 48.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder::new(theme, 1.5);
        let mut bar = ProgressBar::new("p", 0.5).show_text(true);
        let mut cache = y901_ui::layout::LayoutCache::new();

        let measured = bar.measure(
            &metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        assert_eq!(
            measured,
            Size::new(200.0, 18.0),
            "轨道高度必须是 control.height × 1/4 × DPI"
        );

        let rect = Rect::new(5.0, 7.0, 120.0, 40.0);
        bar.arrange(rect, &metrics, &mut cache);
        let mut recorder = TokenRecorder::new(theme, 1.5);
        bar.render(&mut recorder);

        let track = Rect::new(5.0, 18.0, 120.0, 18.0);
        let radius = 9.0;
        assert_eq!(
            recorder.fills[0],
            (track, theme.style(Role::PANEL, State::Normal).bg, radius),
            "轨道几何与胶囊圆角必须同源"
        );
        assert_eq!(
            recorder.fills[1],
            (
                Rect::new(5.0, 18.0, 60.0, 18.0),
                theme.style(Role::BUTTON, State::Selected).bg,
                radius
            ),
            "进度宽度和圆角必须沿用同一轨道几何"
        );
        let text = &recorder.texts[0];
        assert_eq!(text.1, "50%");
        let text_width = 3.0 * 7.0 * 1.5;
        assert_eq!(text.0.x, track.x + (track.w - text_width) * 0.5);
        assert_eq!(text.0.y, track.y + (track.h - 14.0 * 1.5) * 0.5);
    }

    #[test]
    fn typography_progress_text_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut bar = ProgressBar::new("styled.progress", 0.5)
            .show_text(true)
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = bar.measure(
            &probe,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        assert_eq!(size.w, 120.0);
        assert_eq!(size.h, 8.0, "进度条轨道高度不因 typography 改变");
        assert_eq!(bar.ink_overflow(&probe), Some(6.0));

        bar.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        bar.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].text, "50%");
        assert_eq!(calls[0].typography, typography);
        assert_eq!(calls[0].style.size, Some(18.0));
        assert!(calls[0].style.italic);
    }

    #[test]
    fn legacy_progress_text_never_uses_styled_hooks() {
        let mut bar = ProgressBar::new("legacy.progress", 0.5).show_text(true);
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = bar.measure(
            &probe,
            Constraints::loose(Size::new(120.0, 40.0)),
            &mut cache,
        );
        assert_eq!(bar.ink_overflow(&probe), None);
        bar.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        bar.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 1);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert!(probe.styled_calls.borrow().is_empty());
    }
}
