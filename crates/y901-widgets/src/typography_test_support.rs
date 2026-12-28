//! 共享的 opt-in Typography 测试探针（仅 `cfg(test)`）。
//!
//! 记录 styled 度量/绘制调用，同时故意让 legacy 与 styled 度量给出不同数值，
//! 便于控件测试断言"设置了 typography 就必须走 styled hook，未设置不得走"。

use std::cell::{Cell, RefCell};

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Color, FontGeneration, FontLanguage, FontStyle, FontWeight, Pos, Rect, RenderCtx, Size,
    TextDirection, TextMetrics, TextStyle, Theme, TypographyStyle,
};

pub(crate) const STYLED_ADVANCE: f32 = 7.0;
pub(crate) const STYLED_HEIGHT: f32 = 20.0;
pub(crate) const LEGACY_ADVANCE: f32 = 10.0;
pub(crate) const LEGACY_HEIGHT: f32 = 16.0;
pub(crate) const STYLED_INK_DEPTH: f32 = 26.0;

/// 测试替身记录到的 `fill_gaussian_shadow` 调用参数：
/// `(rect, color, radius, offset, sigma)`。
pub(crate) type GaussianShadowCall = (Rect, Color, f32, (f32, f32), f32);

/// 默认主题投影在给定探针缩放下的脏区外溢边距。
///
/// 与生产 `style::popup_shadow_ink_overflow` 的公式独立核算：`sigma = blur / 2`，
/// `offset_y` 与 `sigma` 随 DPI 缩放，高斯核按 `3 sigma` 向上取整截断。
pub(crate) fn expected_popup_shadow_overflow(metrics: &dyn TextMetrics) -> f32 {
    let shadow = metrics.theme_tokens().shadow;
    let scale = metrics.scale();
    let sigma = shadow.blur.max(0.0) * scale * 0.5;
    let blur_halo = if sigma > 0.0 {
        (3.0 * sigma).ceil()
    } else {
        0.0
    };
    shadow.offset_y.abs() * scale + blur_halo
}

#[derive(Clone, Debug)]
pub(crate) struct StyledDrawCall {
    pub origin: Pos,
    pub text: String,
    pub style: TextStyle,
    pub typography: TypographyStyle,
}

#[derive(Default)]
pub(crate) struct StyledProbe {
    pub measure_styled_calls: Cell<usize>,
    pub line_height_styled_calls: Cell<usize>,
    pub ink_bounds_styled_calls: Cell<usize>,
    pub legacy_draws: Cell<usize>,
    pub styled_calls: RefCell<Vec<StyledDrawCall>>,
}

impl TextMetrics for StyledProbe {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * LEGACY_ADVANCE, LEGACY_HEIGHT)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        LEGACY_HEIGHT
    }

    fn scale(&self) -> f32 {
        1.0
    }

    fn styled_metrics_supported(&self) -> bool {
        true
    }

    fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
        self.measure_styled_calls
            .set(self.measure_styled_calls.get() + 1);
        Size::new(text.chars().count() as f32 * STYLED_ADVANCE, STYLED_HEIGHT)
    }

    fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
        self.line_height_styled_calls
            .set(self.line_height_styled_calls.get() + 1);
        STYLED_HEIGHT
    }

    fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
        self.ink_bounds_styled_calls
            .set(self.ink_bounds_styled_calls.get() + 1);
        (0.0, STYLED_INK_DEPTH)
    }
}

impl RenderCtx for StyledProbe {
    fn size(&self) -> Size {
        Size::new(320.0, 200.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
        self.legacy_draws.set(self.legacy_draws.get() + 1);
        text.chars().count() as f32 * LEGACY_ADVANCE
    }

    fn draw_text_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
    ) -> f32 {
        self.styled_calls.borrow_mut().push(StyledDrawCall {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: typography.clone(),
        });
        text.chars().count() as f32 * STYLED_ADVANCE
    }

    fn draw_text_directional_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        _direction: TextDirection,
    ) -> f32 {
        self.styled_calls.borrow_mut().push(StyledDrawCall {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: typography.clone(),
        });
        text.chars().count() as f32 * STYLED_ADVANCE
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

pub(crate) fn probe_typography() -> TypographyStyle {
    TypographyStyle::new("DejaVu Sans")
        .with_weight(FontWeight::NORMAL)
        .with_style(FontStyle::Italic)
        .with_size(18.0)
        .with_language(FontLanguage::parse("tr").expect("Turkish language tag"))
}

#[derive(Clone, Debug)]
pub(crate) struct ReflowDrawCall {
    pub origin: Pos,
    pub text: String,
    pub style: TextStyle,
    pub typography: Option<TypographyStyle>,
}

pub(crate) struct ReflowProbe {
    theme: Theme,
    pub scale: f32,
    pub generation: FontGeneration,
    pub styled_line_h: f32,
    pub styled_char_w: f32,
    pub legacy_line_h: f32,
    pub legacy_char_w: f32,
    pub fills: Vec<Rect>,
    pub round_fills: Vec<(Rect, Color, f32)>,
    pub draws: Vec<ReflowDrawCall>,
    clip_depth: i32,
    clip_mismatch: bool,
}

impl ReflowProbe {
    pub(crate) fn new(scale: f32, generation: FontGeneration, styled_line_h: f32) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        Self {
            theme: Theme::DARK,
            scale,
            generation,
            styled_line_h,
            styled_char_w: 8.0 * scale,
            legacy_line_h: 16.0 * scale,
            legacy_char_w: 8.0 * scale,
            fills: Vec::new(),
            round_fills: Vec::new(),
            draws: Vec::new(),
            clip_depth: 0,
            clip_mismatch: false,
        }
    }

    pub(crate) fn with_tokens(mut self, tokens: ThemeTokens) -> Self {
        self.theme = self.theme.with_tokens(tokens);
        self
    }

    pub(crate) fn with_styled_char_width(mut self, width: f32) -> Self {
        self.styled_char_w = width;
        self
    }

    pub(crate) fn clips_balanced(&self) -> bool {
        self.clip_depth == 0 && !self.clip_mismatch
    }
}

impl TextMetrics for ReflowProbe {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(
            text.chars().count() as f32 * self.legacy_char_w,
            self.legacy_line_h,
        )
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        self.legacy_line_h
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

    fn styled_metrics_supported(&self) -> bool {
        true
    }

    fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
        Size::new(
            text.chars().count() as f32 * self.styled_char_w,
            self.styled_line_h,
        )
    }

    fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
        self.styled_line_h
    }
}

impl RenderCtx for ReflowProbe {
    fn size(&self) -> Size {
        Size::new(800.0, 600.0)
    }

    fn fill_rect(&mut self, rect: Rect, _color: Color) {
        self.fills.push(rect);
    }

    fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        self.round_fills.push((rect, color, radius));
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.draws.push(ReflowDrawCall {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: None,
        });
        text.chars().count() as f32 * self.legacy_char_w
    }

    fn draw_text_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
    ) -> f32 {
        self.draws.push(ReflowDrawCall {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: Some(typography.clone()),
        });
        text.chars().count() as f32 * self.styled_char_w
    }

    fn draw_text_directional_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        _direction: TextDirection,
    ) -> f32 {
        self.draws.push(ReflowDrawCall {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: Some(typography.clone()),
        });
        text.chars().count() as f32 * self.styled_char_w
    }

    fn push_clip(&mut self, _rect: Rect) {
        self.clip_depth += 1;
    }

    fn pop_clip(&mut self) {
        self.clip_depth -= 1;
        if self.clip_depth < 0 {
            self.clip_mismatch = true;
        }
    }

    fn theme(&self) -> &Theme {
        &self.theme
    }
}
