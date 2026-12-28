//! Alert：四种类型的瞬时提示条（**最小版**）。
//!
//! 刻意不做：队列、自动消失、堆叠、多条合并 —— 那是一个"通知系统"，
//! 不是单个组件（需要定时器、去重、最大同屏数、悬停暂停）。本组件只负责**画一条**，
//! 何时出现、何时消失由调用方决定。

use y901_ui::theme::ThemeTokens;
use y901_ui::widget::FlexItem;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Pos, Rect, RenderCtx, Role, Semantics, Size, State,
    TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// 提示类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    /// 普通信息（蓝）。
    Info,
    /// 成功（绿）。
    Success,
    /// 警告（黄）。
    Warning,
    /// 错误（红）。
    Error,
}

impl AlertKind {
    /// 该类型的强调色（从主题的语义色取，自动适配 DARK/LIGHT）。
    pub fn accent(self, theme: &y901_ui::Theme) -> Color {
        match self {
            AlertKind::Info => theme.info_color(),
            AlertKind::Success => theme.success_color(),
            AlertKind::Warning => theme.warning_color(),
            AlertKind::Error => theme.error_color(),
        }
    }

    /// 语义标签。
    pub fn as_str(self) -> &'static str {
        match self {
            AlertKind::Info => "info",
            AlertKind::Success => "success",
            AlertKind::Warning => "warning",
            AlertKind::Error => "error",
        }
    }
}

/// 左侧色条宽度。
const BAR_W: f32 = 3.0;

fn token_metric(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn one_line_height(tokens: ThemeTokens) -> f32 {
    token_metric(tokens.control.height) + token_metric(tokens.spacing.lg)
}

fn with_description_height(tokens: ThemeTokens) -> f32 {
    one_line_height(tokens) + token_metric(tokens.spacing.lg)
}

fn dismiss_size(tokens: ThemeTokens) -> f32 {
    token_metric(tokens.control.height)
}

/// 一条提示。
pub struct Alert {
    id: String,
    kind: AlertKind,
    title: String,
    description: Option<String>,
    /// 点×时发出的命令。
    command: Option<y901_ui::Command>,
    rect: Rect,
    item: FlexItem,
    /// 可选样式覆盖（仅容器型表面）。
    style: Option<crate::style::WidgetStyle>,
    /// **DPI 缩放**（`measure` 里唯一写入点；未 measure 时 1.0 = 兜底）。
    scale: f32,
    dismiss_rect: Rect,
    hovered: bool,
    pressed: bool,
    focused: bool,
    focus_visible: bool,
    /// 整个提示条是否禁用。
    disabled: bool,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl Alert {
    /// 创建一条提示。
    pub fn new(id: impl Into<String>, kind: AlertKind, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            title: title.into(),
            description: None,
            command: None,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            scale: 1.0,
            dismiss_rect: Rect::ZERO,
            hovered: false,
            pressed: false,
            focused: false,
            focus_visible: false,
            disabled: false,
            typography: None,
        }
    }

    /// 追加说明文字（会让高度从 48 变成 64）。
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// 追加"关闭"按钮与回调。
    pub fn on_dismiss(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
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

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径与 token 高度。设置后，标题与说明文字的
    /// 度量、行高与绘制都绑定到该样式；内容放不下时会扩展提示条高度。关闭按钮的
    /// `×` 仍走 legacy 字形路径，不缩放。文字颜色仍来自主题。与
    /// `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 禁用整条提示（含关闭按钮）。
    ///
    /// 禁用后：不进入 Tab 顺序、不响应指针/键盘/无障碍动作，
    /// 语义 `disabled=true`，渲染降低不透明度。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        if disabled {
            self.hovered = false;
            self.pressed = false;
            self.focused = false;
            self.focus_visible = false;
        }
        self
    }

    /// 运行时切换禁用状态；返回 `true` 表示状态发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.disabled == disabled {
            return false;
        }
        self.disabled = disabled;
        if disabled {
            self.hovered = false;
            self.pressed = false;
            self.focused = false;
            self.focus_visible = false;
        }
        true
    }

    /// 类型（测试/示例用）。
    pub fn kind(&self) -> AlertKind {
        self.kind
    }
}

impl Widget for Alert {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"告警"并主动播报（配色仍走 panel 槽）。
        Role::ALERT
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalized_scale(m.scale());
        let tokens = m.theme_tokens();
        let mut h = if self.description.is_some() {
            with_description_height(tokens) * self.scale
        } else {
            one_line_height(tokens) * self.scale
        };
        if let Some(typography) = &self.typography {
            let line_h = m.line_height_styled(typography);
            let lines = if self.description.is_some() { 2.0 } else { 1.0 };
            let pad = token_metric(tokens.spacing.md) * self.scale;
            let content_h = line_h.max(0.0) * lines + pad * 2.0;
            if content_h.is_finite() {
                h = h.max(content_h);
            }
        }
        c.constrain(Size::new(c.max.w, h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.scale = normalized_scale(m.scale());
        self.rect = rect;
        let dismiss = dismiss_size(m.theme_tokens()) * self.scale;
        self.dismiss_rect = Rect::new(
            rect.right() - dismiss,
            rect.y + (rect.h - dismiss) * 0.5,
            dismiss,
            dismiss,
        );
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

    fn focusable(&self) -> bool {
        self.command.is_some() && !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor_at(&self, pos: Pos) -> y901_ui::Cursor {
        if !self.disabled && self.command.is_some() && self.dismiss_rect.contains(pos) {
            y901_ui::Cursor::Pointer
        } else {
            y901_ui::Cursor::Default
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.hovered = false;
        self.pressed = false;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            if self.disabled && *focused {
                return EventResult::Ignored;
            }
            let visible = *focused && ctx.is_focus_visible();
            if self.focused == *focused && self.focus_visible == visible {
                return EventResult::Ignored;
            }
            self.focused = *focused;
            self.focus_visible = visible;
            return EventResult::Redraw;
        }
        if self.disabled {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::Action { name, .. } if name == "dismiss" => self.dismiss(ctx),
            UiEvent::Key {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } if self.command.is_some() => self.dismiss(ctx),
            UiEvent::KeyRepeat {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } if self.command.is_some() => EventResult::Handled,
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.command.is_some() && self.dismiss_rect.contains(*pos) => {
                self.hovered = true;
                self.pressed = true;
                ctx.request_focus(self.id.clone());
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let hovered = self.command.is_some() && self.dismiss_rect.contains(*pos);
                if self.hovered == hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let was_pressed = self.pressed;
                self.pressed = false;
                let inside = self.command.is_some() && self.dismiss_rect.contains(*pos);
                self.hovered = inside;
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                if was_pressed && inside {
                    self.dismiss(ctx)
                } else if was_pressed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseLeave => {
                let changed = self.hovered || self.pressed;
                self.hovered = false;
                if self.pressed {
                    self.pressed = false;
                    ctx.release_pointer_capture();
                }
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let scale = normalized_scale(self.scale);
        let disabled = self.disabled;
        let disabled_alpha = ctx.theme().tokens().disabled_alpha();
        let accent = {
            let theme = ctx.theme();
            self.kind.accent(theme)
        };
        // 背景：主题底色 + 一层非常淡的 kind 色偏
        let (bg, text_fg, muted, button_radius, text_gap, text_pad) = {
            let theme = ctx.theme();
            let tokens = theme.tokens();
            (
                theme.style(Role::PANEL, State::Hovered).bg,
                theme.style(Role::TEXT, State::Normal).fg,
                theme.muted_text_color(),
                tokens.radius.sm.max(0.0) * scale,
                token_metric(tokens.control.padding_y),
                token_metric(tokens.spacing.md),
            )
        };
        if disabled {
            ctx.push_opacity(disabled_alpha);
        }
        // **样式覆盖**：只接管底色/描边/圆角，强调色条仍走语义色。
        let radius = self.style.map(|style| style.radius.max(0.0)).unwrap_or(0.0);
        if let Some(style) = self.style {
            if style.has_bg() {
                style.paint_bg(ctx, self.rect);
            } else if radius > 0.0 {
                ctx.fill_round_rect(self.rect, bg, radius);
            } else {
                ctx.fill_rect(self.rect, bg);
            }
        } else {
            ctx.fill_rect(self.rect, bg);
        }
        let tint = Color::rgba(accent.r, accent.g, accent.b, 0.10);
        if radius > 0.0 {
            ctx.fill_round_rect(self.rect, tint, radius);
        } else {
            ctx.fill_rect(self.rect, tint);
        }
        // 左侧调整色条
        let bar_inset = radius.min(self.rect.h * 0.25);
        ctx.fill_rect(
            Rect::new(
                self.rect.x,
                self.rect.y + bar_inset,
                BAR_W * scale,
                (self.rect.h - bar_inset * 2.0).max(0.0),
            ),
            accent,
        );

        let text_x = self.rect.x + (BAR_W + text_pad) * scale;
        let one_line = self.description.is_none();
        let (title_style, desc_style, line_h, desc_offset) = match &self.typography {
            Some(typography) => {
                let line_h = ctx.line_height_styled(typography);
                (
                    crate::style::typography_text_style(typography, text_fg),
                    crate::style::typography_text_style(typography, muted),
                    line_h,
                    line_h,
                )
            }
            None => {
                let title_style = TextStyle::fg(text_fg);
                let line_h = ctx.line_height(&title_style);
                (title_style, TextStyle::fg(muted), line_h, 22.0 * scale)
            }
        };
        let text_right = if self.command.is_some() {
            self.dismiss_rect.x - text_gap * scale
        } else {
            self.rect.right() - text_pad * scale
        };
        let text_clip = Rect::new(
            text_x,
            self.rect.y,
            (text_right - text_x).max(0.0),
            self.rect.h,
        );
        let ty = if one_line {
            self.rect.y + (self.rect.h - line_h) * 0.5
        } else {
            self.rect.y + text_pad * scale
        };
        if !text_clip.is_empty() {
            ctx.push_clip(text_clip);
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(
                        Pos::new(text_x, ty),
                        &self.title,
                        &title_style,
                        typography,
                    );
                    if let Some(desc) = self.description.as_ref() {
                        ctx.draw_text_styled(
                            Pos::new(text_x, ty + desc_offset),
                            desc,
                            &desc_style,
                            typography,
                        );
                    }
                }
                None => {
                    ctx.draw_text(Pos::new(text_x, ty), &self.title, &title_style);
                    if let Some(desc) = self.description.as_ref() {
                        ctx.draw_text(Pos::new(text_x, ty + desc_offset), desc, &desc_style);
                    }
                }
            }
            ctx.pop_clip();
        }

        if self.command.is_some() {
            if self.hovered || self.pressed {
                let inset = 2.0 * scale;
                let highlight = Rect::new(
                    self.dismiss_rect.x + inset,
                    self.dismiss_rect.y + inset,
                    (self.dismiss_rect.w - inset * 2.0).max(0.0),
                    (self.dismiss_rect.h - inset * 2.0).max(0.0),
                );
                let button_state = if self.pressed {
                    State::Pressed
                } else {
                    State::Hovered
                };
                let fill = ctx.theme().style(Role::BUTTON, button_state).bg;
                ctx.fill_round_rect(highlight, fill, button_radius);
            }
            // 关闭：一个×（用文字画，不新增图元）
            let button_state = if self.pressed {
                State::Pressed
            } else if self.hovered {
                State::Hovered
            } else {
                State::Normal
            };
            let fg = if self.command.is_some() && (self.hovered || self.pressed) {
                ctx.theme().style(Role::BUTTON, button_state).fg
            } else {
                muted
            };
            let style = TextStyle::fg(fg);
            let w = ctx.measure_text("×", &style).w;
            ctx.draw_text(
                Pos::new(
                    self.dismiss_rect.x + (self.dismiss_rect.w - w) * 0.5,
                    self.dismiss_rect.y + (self.dismiss_rect.h - ctx.line_height(&style)) * 0.5,
                ),
                "×",
                &style,
            );
            if self.focused && self.focus_visible && !disabled {
                crate::style::paint_focus_ring(ctx, self.dismiss_rect, button_radius);
            }
        }
        if let Some(style) = self.style {
            style.paint_border(ctx, self.rect);
        }
        if disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut s = Semantics::default()
            .exposed(true)
            // 名字用**人话**的标题（旧实现把 id 拼进名字：`alert alert`）。
            .label(self.title.clone())
            .disabled(self.disabled)
            .prop("kind", self.kind.as_str())
            // 告警是"打断式"内容：屏幕阅读器应立即播报（ARIA assertive）。
            .live(y901_ui::LiveRegion::Assertive);
        if self.command.is_some() && !self.disabled {
            s = s.action("dismiss");
        }
        if let Some(d) = self.description.as_ref() {
            s = s.description(d.clone());
        }
        s
    }
}

impl Alert {
    fn dismiss(&mut self, ctx: &mut EventCtx) -> EventResult {
        let Some(cmd) = self.command.as_ref() else {
            return EventResult::Ignored;
        };
        let command = crate::command_with_args(cmd, y901_ui::json::Json::Null);
        ctx.emit_command(command);
        EventResult::Redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Color, Theme};

    use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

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

    struct ScaledMetrics(f32);
    impl TextMetrics for ScaledMetrics {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0 * self.0, 14.0 * self.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            14.0 * self.0
        }
        fn scale(&self) -> f32 {
            self.0
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    struct TextDraw {
        origin: Pos,
        text: String,
        fg: Color,
    }

    type GradientRecord = (Rect, Color, Color, (f32, f32), f32);

    struct PaintRec {
        theme: Theme,
        fills: Vec<(Rect, Color)>,
        round_fills: Vec<(Rect, Color, f32)>,
        gradients: Vec<GradientRecord>,
        strokes: Vec<(Rect, Color, f32, f32)>,
        texts: Vec<TextDraw>,
        clips: Vec<Rect>,
    }

    impl PaintRec {
        fn new(theme: Theme) -> Self {
            Self {
                theme,
                fills: Vec::new(),
                round_fills: Vec::new(),
                gradients: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                clips: Vec::new(),
            }
        }
    }

    impl TextMetrics for PaintRec {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0, 14.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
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
            Size::new(400.0, 48.0)
        }
        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }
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
            self.gradients.push((rect, from, to, dir, radius));
        }
        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push((rect, color, width, 0.0));
        }
        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push((rect, color, width, radius));
        }
        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.texts.push(TextDraw {
                origin,
                text: text.to_string(),
                fg: style.fg,
            });
            text.chars().count() as f32 * 7.0
        }
        fn push_clip(&mut self, rect: Rect) {
            self.clips.push(rect);
        }
        fn pop_clip(&mut self) {}
        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    fn dismiss_command() -> y901_ui::Command {
        y901_ui::Command::app("alert:dismiss", y901_ui::json::Json::Null)
    }

    fn arranged_alert() -> Alert {
        let mut alert = Alert::new("a", AlertKind::Error, "boom").on_dismiss(dismiss_command());
        let mut cache = LayoutCache::new();
        alert.arrange(Rect::new(0.0, 0.0, 400.0, 48.0), &Metrics, &mut cache);
        alert
    }

    fn mouse_down(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button,
            modifiers: Default::default(),
        }
    }

    fn mouse_up(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn height_depends_on_description() {
        let mut a = Alert::new("a", AlertKind::Info, "hi");
        let mut b = Alert::new("b", AlertKind::Warning, "hi").description("details");
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(400.0, 100.0));
        let tokens = ThemeTokens::DEFAULT;
        let one_line = tokens.control.height + tokens.spacing.lg;
        let with_description = one_line + tokens.spacing.lg;
        assert_eq!(a.measure(&Metrics, c, &mut cache).h, one_line);
        assert_eq!(b.measure(&Metrics, c, &mut cache).h, with_description);
    }

    #[test]
    fn alert_geometry_and_render_consume_theme_tokens() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.height = 40.0;
        tokens.control.padding_y = 5.0;
        tokens.spacing.lg = 20.0;
        tokens.spacing.md = 10.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = PaintRec::new(theme);
        let mut cache = LayoutCache::new();
        let constraints = Constraints::loose(Size::new(300.0, f32::INFINITY));

        let mut one = Alert::new("one", AlertKind::Info, "Title");
        assert_eq!(one.measure(&metrics, constraints, &mut cache).h, 60.0);
        one.arrange(Rect::new(0.0, 0.0, 300.0, 60.0), &metrics, &mut cache);
        assert_eq!(one.dismiss_rect, Rect::new(260.0, 10.0, 40.0, 40.0));

        let mut detailed = Alert::new("detailed", AlertKind::Error, "Title").description("Details");
        assert_eq!(detailed.measure(&metrics, constraints, &mut cache).h, 80.0);
        detailed.arrange(Rect::new(0.0, 0.0, 300.0, 80.0), &metrics, &mut cache);
        let mut recorder = PaintRec::new(theme);
        detailed.render(&mut recorder);
        let title = recorder
            .texts
            .iter()
            .find(|text| text.text == "Title")
            .expect("标题");
        assert_eq!(title.origin, Pos::new(13.0, 10.0));
        let description = recorder
            .texts
            .iter()
            .find(|text| text.text == "Details")
            .expect("描述");
        assert_eq!(description.origin, Pos::new(13.0, 32.0));
        assert_eq!(
            recorder.clips,
            vec![Rect::new(13.0, 0.0, 277.0, 80.0)],
            "文字裁剪必须使用 spacing.md 与 control.padding_y"
        );
    }

    #[test]
    fn non_finite_scale_falls_back_to_unit_geometry() {
        let mut cache = LayoutCache::new();
        let tokens = ThemeTokens::DEFAULT;
        let one_line = tokens.control.height + tokens.spacing.lg;
        let dismiss = tokens.control.height;
        for scale in [f32::NAN, f32::INFINITY, 0.0, -2.0] {
            let metrics = ScaledMetrics(scale);
            let mut alert = Alert::new("a", AlertKind::Info, "hi");
            let constraints = Constraints::loose(Size::new(400.0, 100.0));
            assert_eq!(alert.measure(&metrics, constraints, &mut cache).h, one_line);
            alert.arrange(Rect::new(0.0, 0.0, 400.0, 48.0), &metrics, &mut cache);
            assert_eq!(
                alert.dismiss_rect,
                Rect::new(400.0 - dismiss, (48.0 - dismiss) * 0.5, dismiss, dismiss)
            );
        }
    }

    #[test]
    fn dismiss_requires_matching_left_press_and_release() {
        let mut alert = arranged_alert();
        let inside = Pos::new(alert.dismiss_rect.x + 4.0, alert.dismiss_rect.y + 4.0);
        let outside = Pos::new(10.0, 10.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));

        assert_eq!(
            alert.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored,
            "孤立抬起不得触发关闭"
        );
        assert!(ctx.commands.is_empty());
        assert!(ctx.pointer_capture.is_none());

        assert_eq!(
            alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Right)),
            EventResult::Ignored,
            "右键按下不得进入按压态"
        );
        assert!(!alert.pressed);
        assert!(ctx.pointer_capture.is_none());

        assert_eq!(
            alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert!(alert.pressed);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("a".to_string()))
        );

        assert_eq!(
            alert.event(&mut ctx, &mouse_up(outside, y901_ui::MouseButton::Left)),
            EventResult::Redraw,
            "拖出后抬起应取消，而不是提交"
        );
        assert!(!alert.pressed);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert!(ctx.commands.is_empty());

        assert_eq!(
            alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(
            alert.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(ctx.commands.len(), 1, "完整左键手势应只发一次命令");
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));

        assert_eq!(
            alert.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored,
            "重复抬起不得重复关闭"
        );
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn mouse_leave_and_capture_loss_cancel_pressed_dismiss() {
        let inside = Pos::new(390.0, 16.0);

        let mut alert = arranged_alert();
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left));
        assert_eq!(
            alert.event(&mut ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!alert.pressed && !alert.hovered);
        assert_eq!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release));
        assert_eq!(
            alert.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(ctx.commands.is_empty());

        let mut alert = arranged_alert();
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left));
        alert.pointer_capture_lost();
        assert!(!alert.pressed && !alert.hovered);
        assert_eq!(
            alert.event(&mut ctx, &mouse_up(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(ctx.commands.is_empty());
    }

    #[test]
    fn render_uses_style_surface_and_hover_pressed_button_states() {
        let style = crate::style::WidgetStyle::default()
            .gradient(
                Color::rgba(0.1, 0.2, 0.3, 1.0),
                Color::rgba(0.4, 0.5, 0.6, 1.0),
                (0.0, 1.0),
            )
            .radius(5.0)
            .border(Color::WHITE, 2.0);
        let mut alert = arranged_alert().style(style);
        let rect = alert.rect;
        let inside = Pos::new(alert.dismiss_rect.x + 4.0, alert.dismiss_rect.y + 4.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        assert_eq!(
            alert.event(&mut ctx, &UiEvent::MouseMove { pos: inside }),
            EventResult::Redraw
        );
        assert!(alert.hovered && !alert.pressed);

        let theme = Theme::DARK;
        let tokens = *theme.tokens();
        let hovered = theme.style(Role::BUTTON, State::Hovered);
        let mut rec = PaintRec::new(theme);
        alert.render(&mut rec);
        assert_eq!(
            rec.gradients,
            vec![(
                rect,
                Color::rgba(0.1, 0.2, 0.3, 1.0),
                Color::rgba(0.4, 0.5, 0.6, 1.0),
                (0.0, 1.0),
                5.0
            )]
        );
        assert!(rec
            .round_fills
            .iter()
            .any(|(r, c, radius)| { *r == rect && *radius == 5.0 && c.a > 0.0 && c.a < 1.0 }));
        assert!(rec
            .round_fills
            .iter()
            .any(|(_, c, radius)| *c == hovered.bg && *radius == tokens.radius.sm.max(0.0)));
        assert_eq!(rec.strokes, vec![(rect, Color::WHITE, 2.0, 5.0)]);
        assert_eq!(
            rec.texts.last().map(|text| text.fg),
            Some(hovered.fg),
            "悬停关闭按钮应使用 Button/Hovered 前景"
        );

        assert_eq!(
            alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        let pressed = theme.style(Role::BUTTON, State::Pressed);
        let mut rec = PaintRec::new(theme);
        alert.render(&mut rec);
        assert!(rec.round_fills.iter().any(|(_, c, _)| *c == pressed.bg));
        assert_eq!(
            rec.texts
                .iter()
                .filter(|text| text.text == "×")
                .map(|text| text.fg)
                .collect::<Vec<_>>(),
            vec![pressed.fg],
            "按压关闭按钮应使用 Button/Pressed 前景"
        );
    }

    #[test]
    fn style_is_stored_for_container_surface() {
        let st = crate::style::WidgetStyle::default()
            .bg(Color::rgba(0.1, 0.2, 0.3, 1.0))
            .radius(3.0);
        let a = Alert::new("a", AlertKind::Info, "t").style(st);
        assert_eq!(a.style, Some(st), "style 应被保存（render 里用它覆盖底色）");
    }

    #[test]
    fn dismiss_action_uses_the_same_command_path_as_the_button() {
        let mut a = Alert::new("a", AlertKind::Error, "boom").on_dismiss(y901_ui::Command::app(
            "alert:dismiss",
            y901_ui::json::Json::Null,
        ));
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        let result = a.event(
            &mut ctx,
            &UiEvent::Action {
                name: "dismiss".to_string(),
                args: y901_ui::json::Json::Null,
            },
        );
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn dismiss_supports_keyboard_focus_and_focus_visible_ring() {
        let mut plain = Alert::new("plain", AlertKind::Info, "no action");
        assert!(!plain.focusable());
        let mut plain_ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        assert_eq!(
            plain.event(
                &mut plain_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(plain_ctx.commands.is_empty());

        let mut alert = arranged_alert();
        assert!(alert.focusable());
        let inside = Pos::new(alert.dismiss_rect.x + 4.0, alert.dismiss_rect.y + 4.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        assert_eq!(
            alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("a"));
        alert.pointer_capture_lost();

        let mut pointer_ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            alert.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(alert.focused && !alert.focus_visible);
        let theme = Theme::DARK;
        let mut rec = PaintRec::new(theme);
        alert.render(&mut rec);
        assert!(rec.strokes.is_empty(), "指针聚焦不得绘制焦点环");

        let mut keyboard_ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            alert.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(alert.focused && alert.focus_visible);
        let ring = theme.tokens().focus_ring;
        let dismiss = alert.dismiss_rect;
        let expected = Rect::new(
            dismiss.x + ring.offset,
            dismiss.y + ring.offset,
            dismiss.w - ring.offset * 2.0,
            dismiss.h - ring.offset * 2.0,
        );
        let mut rec = PaintRec::new(theme);
        alert.render(&mut rec);
        assert_eq!(
            rec.strokes,
            vec![(
                expected,
                ring.color,
                ring.width,
                (theme.tokens().radius.sm.max(0.0) - ring.offset).max(0.0),
            )],
            "键盘焦点环必须围绕关闭按钮并遵循主题令牌"
        );

        assert_eq!(
            alert.event(&mut keyboard_ctx, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        assert!(!alert.focused && !alert.focus_visible);

        let mut key_ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        assert_eq!(
            alert.event(
                &mut key_ctx,
                &UiEvent::KeyRepeat {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(key_ctx.commands.is_empty(), "长按不得重复关闭");
        assert_eq!(
            alert.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            alert.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Char(' '),
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(key_ctx.commands.len(), 2);
    }

    #[test]
    fn semantics_expose_live_alert_and_optional_dismiss_action() {
        let plain = Alert::new("a", AlertKind::Warning, "Careful").description("Details");
        let semantics = plain.semantics();
        assert!(semantics.exposed_to_ai);
        assert_eq!(semantics.label, "Careful");
        assert_eq!(semantics.description, "Details");
        assert_eq!(semantics.live, y901_ui::LiveRegion::Assertive);
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "kind" && value == "warning"));
        assert!(!semantics
            .actions
            .iter()
            .any(|action| action.name == "dismiss"));

        let dismissible = arranged_alert();
        assert!(dismissible
            .semantics()
            .actions
            .iter()
            .any(|action| action.name == "dismiss"));
    }

    #[test]
    fn description_scaling_and_text_clip_preserve_dismiss_button_space() {
        #[derive(Default)]
        struct TextRecorder {
            texts: Vec<(String, Pos)>,
            clips: Vec<Rect>,
        }

        impl TextMetrics for TextRecorder {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 14.0, 28.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                28.0
            }

            fn scale(&self) -> f32 {
                2.0
            }
        }

        impl RenderCtx for TextRecorder {
            fn size(&self) -> Size {
                Size::new(160.0, 128.0)
            }

            fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

            fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

            fn draw_text(&mut self, origin: Pos, text: &str, _style: &TextStyle) -> f32 {
                self.texts.push((text.to_string(), origin));
                text.chars().count() as f32 * 14.0
            }

            fn push_clip(&mut self, rect: Rect) {
                self.clips.push(rect);
            }

            fn pop_clip(&mut self) {}
        }

        let mut alert = Alert::new("a", AlertKind::Error, "Long title")
            .description("Long details")
            .on_dismiss(dismiss_command());
        let metrics = ScaledMetrics(2.0);
        let mut cache = LayoutCache::new();
        let measured = alert.measure(
            &metrics,
            Constraints::loose(Size::new(160.0, 200.0)),
            &mut cache,
        );
        let tokens = ThemeTokens::DEFAULT;
        let h_with_desc = tokens.control.height + tokens.spacing.lg * 2.0;
        assert_eq!(measured.h, h_with_desc * 2.0);
        alert.arrange(Rect::new(10.0, 20.0, 160.0, 128.0), &metrics, &mut cache);

        let mut recorder = TextRecorder::default();
        alert.render(&mut recorder);
        let text_x = 10.0 + (BAR_W + tokens.spacing.md) * 2.0;
        let title = recorder
            .texts
            .iter()
            .find(|(text, _)| text == "Long title")
            .expect("title");
        assert_eq!(title.1, Pos::new(text_x, 20.0 + 12.0 * 2.0));
        let details = recorder
            .texts
            .iter()
            .find(|(text, _)| text == "Long details")
            .expect("description");
        assert_eq!(details.1, Pos::new(text_x, 20.0 + (12.0 + 22.0) * 2.0));

        assert_eq!(recorder.clips.len(), 1);
        let expected = Rect::new(
            text_x,
            20.0,
            (alert.dismiss_rect.x - tokens.control.padding_y * 2.0 - text_x).max(0.0),
            128.0,
        );
        assert_eq!(recorder.clips[0], expected);
        assert!(recorder.clips[0].right() < alert.dismiss_rect.x);
    }

    #[test]
    fn disabled_alert_rejects_focus_pointer_keyboard_action_and_semantics() {
        let mut alert = arranged_alert();
        assert!(alert.set_disabled(true));
        assert!(alert.is_disabled());
        assert!(!alert.focusable(), "禁用提示不得进入 Tab 顺序");
        assert_eq!(
            alert.cursor_at(Pos::new(
                alert.dismiss_rect.x + 4.0,
                alert.dismiss_rect.y + 4.0
            )),
            y901_ui::Cursor::Default,
            "禁用关闭按钮不得显示手型光标"
        );

        let semantics = alert.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());
        assert_eq!(
            semantics.live,
            y901_ui::LiveRegion::Assertive,
            "禁用不得改变告警播报语义"
        );

        let mut focus_ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            alert.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored,
            "禁用告警不得接受直接 Focus(true)"
        );
        assert!(!alert.focused && !alert.focus_visible);

        let inside = Pos::new(alert.dismiss_rect.x + 4.0, alert.dismiss_rect.y + 4.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 48.0));
        assert_eq!(
            alert.event(&mut ctx, &mouse_down(inside, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert!(!alert.pressed);
        assert_eq!(
            alert.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            alert.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "dismiss".to_string(),
                    args: y901_ui::json::Json::Null,
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.commands.is_empty());

        assert!(alert.set_disabled(false));
        assert!(alert.focusable());
        assert!(!alert.semantics().actions.is_empty());
    }

    #[test]
    fn typography_alert_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut alert = Alert::new("styled.alert", AlertKind::Info, "Title")
            .description("Detail")
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = alert.measure(
            &probe,
            Constraints::loose(Size::new(300.0, 200.0)),
            &mut cache,
        );
        assert_eq!(
            size.h,
            64.0_f32.max(2.0 * STYLED_HEIGHT + 2.0 * 12.0),
            "高度取 token 高度与 styled 内容高度的较大值"
        );
        assert_eq!(size.w, 300.0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(alert.ink_overflow(&probe), Some(6.0));

        alert.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        alert.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].text, "Title");
        assert_eq!(calls[1].text, "Detail");
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        assert_eq!(calls[0].origin, Pos::new(15.0, 12.0));
        assert_eq!(calls[1].origin, Pos::new(15.0, 12.0 + STYLED_HEIGHT));
    }

    #[test]
    fn legacy_alert_without_typography_never_uses_styled_hooks() {
        let mut alert = Alert::new("legacy.alert", AlertKind::Info, "Title").description("Detail");
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = alert.measure(
            &probe,
            Constraints::loose(Size::new(300.0, 200.0)),
            &mut cache,
        );
        assert_eq!(size.h, 64.0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(alert.ink_overflow(&probe), None);

        alert.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        alert.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 2);
        assert!(probe.styled_calls.borrow().is_empty());
    }
}
