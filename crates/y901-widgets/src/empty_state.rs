//! EmptyState：空列表 / 无结果的占位态。
//!
//! 展示：居中的圆形图标占位 + 标题 + 可选说明 + 可选操作按钮。
//! 为什么需要它：真实应用的第一个界面里，"列表为空"和"列表有内容"同样常见；
//! 没有它，外部用户只能自己拼一段文字（或干脆留白）。

use y901_ui::widget::FlexItem;
use y901_ui::{
    Align, Constraints, EventCtx, EventResult, Pos, Rect, RenderCtx, Role, Semantics, Size, State,
    TextMetrics, TypographyStyle, UiEvent, Widget,
};

/// 空状态占位。
pub struct EmptyState {
    id: String,
    title: String,
    description: Option<String>,
    action: Option<(String, y901_ui::Command)>,
    rect: Rect,
    item: FlexItem,
    /// DPI 缩放（`measure` 里唯一写入；未测过时 1.0）。
    scale: f32,
    action_rect: Rect,
    disabled: bool,
    hovered: bool,
    pressed: bool,
    focused: bool,
    focus_visible: bool,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl EmptyState {
    /// 用标题创建（标题必填）。
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            action: None,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            scale: 1.0,
            action_rect: Rect::ZERO,
            disabled: false,
            hovered: false,
            pressed: false,
            focused: false,
            focus_visible: false,
            typography: None,
        }
    }

    /// 追加说明文字。
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// 追加操作按钮。
    pub fn action(mut self, label: impl Into<String>, cmd: y901_ui::Command) -> Self {
        self.action = Some((label.into(), cmd));
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 `TextStyle` 路径与固定垂直步距。设置后，标题、说明与
    /// 操作按钮标签的度量与绘制绑定到该样式；文字颜色仍来自主题。
    /// 与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 禁用操作区域。
    ///
    /// 禁用后：不进入 Tab 顺序、不响应指针/键盘、不响应无障碍动作，
    /// 语义 `disabled=true`，渲染整体降低不透明度。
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

    /// 期望高度：图标 + 标题 +（说明）+（按钮）+ 间距。
    fn content_height(&self) -> f32 {
        super::state_layout::content_height(
            self.scale,
            self.description.is_some(),
            self.action.is_some(),
        )
    }
}

impl Widget for EmptyState {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::PANEL
    }

    fn focusable(&self) -> bool {
        self.action.is_some() && !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor_at(&self, pos: Pos) -> y901_ui::Cursor {
        if !self.disabled && self.action.is_some() && self.action_rect.contains(pos) {
            y901_ui::Cursor::Pointer
        } else {
            y901_ui::Cursor::Default
        }
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = crate::normalized_scale(m.scale());
        c.constrain(Size::new(c.max.w, self.content_height()))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = crate::normalized_scale(m.scale());
        self.action_rect = super::state_layout::action_rect(rect, self.scale);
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

    fn pointer_capture_lost(&mut self) {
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
        if self.disabled || self.action.is_none() {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseMove { pos } => {
                let was = self.hovered;
                self.hovered = self.action_rect.contains(*pos);
                if was != self.hovered {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseLeave => {
                let was_hovered = self.hovered;
                let was_pressed = self.pressed;
                self.hovered = false;
                self.pressed = false;
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                if was_hovered || was_pressed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.action_rect.contains(*pos) => {
                self.pressed = true;
                self.hovered = true;
                ctx.request_focus(self.id.clone());
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let was_pressed = self.pressed;
                self.pressed = false;
                if !was_pressed {
                    return EventResult::Ignored;
                }
                ctx.release_pointer_capture();
                let inside = self.action_rect.contains(*pos);
                self.hovered = inside;
                if inside {
                    self.activate(ctx)
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::Key {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } => self.activate(ctx),
            UiEvent::KeyRepeat {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } => EventResult::Handled,
            UiEvent::Action { name, .. } if name == "action" => self.activate(ctx),
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        // 先把颜色拷出来：`ctx.theme()` 持有 `&ctx` 的引用，
        // 后续 `ctx.fill_*` 需要 `&mut ctx`（否则 E0502）。
        let state = if self.disabled {
            State::Disabled
        } else if self.pressed {
            State::Pressed
        } else if self.hovered {
            State::Hovered
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let tokens = *ctx.theme().tokens();
        let (muted, text_fg, icon_bg, button) = {
            let theme = ctx.theme();
            let panel = theme.style(Role::PANEL, State::Hovered).bg;
            let text = theme.style(Role::TEXT, State::Normal).fg;
            // **图标盘提亮**：之前直接用 `PANEL Hovered`，与窗口底色差不多，
            // 实测对比度仅 85/255（而 ErrorState 的语义盘是 373）。这里向 `TEXT fg`
            // 混 40%，既保持中性不偏蓝，又能看得见。
            let icon_bg = y901_ui::Color::rgba(
                panel.r + (text.r - panel.r) * 0.40,
                panel.g + (text.g - panel.g) * 0.40,
                panel.b + (text.b - panel.b) * 0.40,
                1.0,
            );
            (
                theme.muted_text_color(),
                text,
                icon_bg,
                theme.style(Role::BUTTON, state),
            )
        };
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }

        let scale = crate::normalized_scale(self.scale);
        let mut y = self.rect.y + 8.0 * scale;
        // 图标占位：一个圆
        let cx = self.rect.x + self.rect.w * 0.5;
        ctx.fill_round_rect(
            Rect::new(
                cx - super::state_layout::ICON_D * scale * 0.5,
                y,
                super::state_layout::ICON_D * scale,
                super::state_layout::ICON_D * scale,
            ),
            icon_bg,
            (super::state_layout::ICON_D * scale) * 0.5,
        );
        y += (super::state_layout::ICON_D + 16.0) * scale;

        // 标题（居中）
        super::state_layout::paint_centered_line(
            ctx,
            cx,
            y,
            &self.title,
            text_fg,
            self.typography.as_ref(),
        );
        y += 24.0 * scale;

        // 说明（居中）
        if let Some(desc) = self.description.as_ref() {
            y += 8.0 * scale;
            super::state_layout::paint_centered_line(
                ctx,
                cx,
                y,
                desc,
                muted,
                self.typography.as_ref(),
            );
        }

        // 操作按钮（一个居中的圆角矩形 + 文字）
        if let Some((label, _)) = self.action.as_ref() {
            let radius = 6.0 * scale;
            ctx.fill_round_rect(self.action_rect, button.bg, radius);
            if button.border.a > 0.0 {
                ctx.stroke_round_rect(
                    self.action_rect,
                    button.border,
                    tokens.border.width.max(0.0) * scale,
                    radius,
                );
            }
            if self.focused && self.focus_visible && !self.disabled {
                crate::style::paint_focus_ring(ctx, self.action_rect, radius);
            }
            super::state_layout::paint_action_label(
                ctx,
                self.action_rect,
                scale,
                label,
                button.fg,
                self.typography.as_ref(),
            );
        }
        if self.disabled {
            ctx.pop_opacity();
        }
        let _ = Align::Center;
    }

    fn semantics(&self) -> Semantics {
        let mut s = Semantics::default()
            .exposed(true)
            // 标题人话就是名字（不再拼 id）。
            .label(self.title.clone())
            .disabled(self.disabled);
        if self.action.is_some() && !self.disabled {
            s = s.action("action");
        }
        if let Some(d) = self.description.as_ref() {
            s = s.prop("description", d.clone());
        }
        s
    }
}

impl EmptyState {
    fn activate(&mut self, ctx: &mut EventCtx) -> EventResult {
        let Some((_, cmd)) = self.action.as_ref() else {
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
    use y901_ui::TextStyle;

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

    #[test]
    fn arrange_only_recomputes_dpi_action_geometry() {
        let mut e = EmptyState::new("e", "title").action(
            "retry",
            y901_ui::Command::app("empty_state:activate", y901_ui::json::Json::Null),
        );
        let mut cache = LayoutCache::new();
        let rect = Rect::new(0.0, 0.0, 400.0, 300.0);
        e.arrange(rect, &Metrics, &mut cache);
        e.arrange(rect, &ScaledMetrics(2.0), &mut cache);
        let action = e.action_rect;
        assert_eq!(action.w, 240.0);
        assert_eq!(action.h, 64.0);
        assert_eq!(action.bottom(), 284.0);
        assert_eq!(action.x, 80.0);
    }

    #[test]
    fn non_left_release_does_not_cancel_active_action_press() {
        let mut e = EmptyState::new("e", "t").action(
            "确定",
            y901_ui::Command::app("empty_state:activate", y901_ui::json::Json::Null),
        );
        let mut cache = LayoutCache::new();
        e.arrange(Rect::new(0.0, 0.0, 400.0, 200.0), &Metrics, &mut cache);
        let c = e.action_rect;
        let pos = Pos::new(c.x + 4.0, c.y + 4.0);

        let mut down_ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        assert_eq!(e.event(&mut down_ctx, &left_down(pos)), EventResult::Redraw);
        assert!(e.pressed);

        let mut right_ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        assert_eq!(
            e.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(e.pressed, "非左键抬起不得取消左键按压");
        assert!(right_ctx.commands.is_empty(), "非左键抬起不得提交动作命令");
        assert!(right_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        assert_eq!(e.event(&mut up_ctx, &left_up(pos)), EventResult::Redraw);
        assert!(!e.pressed);
        assert_eq!(up_ctx.commands.len(), 1, "随后的左键抬起仍必须提交动作命令");
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn height_grows_with_optional_parts() {
        let mut a = EmptyState::new("e", "暂无数据");
        let mut b = EmptyState::new("e", "暂无数据")
            .description("点击上方按钮创建")
            .action(
                "确定",
                y901_ui::Command::app("empty_state:activate", y901_ui::json::Json::Null),
            );
        let mut cache = LayoutCache::new();
        let c = Constraints::loose(Size::new(400.0, 400.0));
        let ha = a.measure(&Metrics, c, &mut cache).h;
        let hb = b.measure(&Metrics, c, &mut cache).h;
        assert!(hb > ha, "说明与按钮应增加高度：{ha} vs {hb}");
    }

    #[test]
    fn action_only_fires_inside_its_rect() {
        let mut e = EmptyState::new("e", "t").action(
            "确定",
            y901_ui::Command::app("empty_state:activate", y901_ui::json::Json::Null),
        );
        let mut cache = LayoutCache::new();
        e.arrange(Rect::new(0.0, 0.0, 400.0, 200.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        // 在按钮外按下再抬起：不触发
        e.event(&mut ctx, &left_down(Pos::new(4.0, 4.0)));
        e.event(&mut ctx, &left_up(Pos::new(4.0, 4.0)));
        assert!(ctx.commands.is_empty());
        // 在按钮内按下并抬起：触发
        let c = e.action_rect;
        let pos = Pos::new(c.x + 4.0, c.y + 4.0);
        e.event(&mut ctx, &left_down(pos));
        e.event(&mut ctx, &left_up(pos));
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn action_event_uses_the_same_command_path_as_the_button() {
        let mut e = EmptyState::new("e", "t").action(
            "创建",
            y901_ui::Command::app("empty_state:activate", y901_ui::json::Json::Null),
        );
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        let result = e.event(
            &mut ctx,
            &UiEvent::Action {
                name: "action".to_string(),
                args: y901_ui::json::Json::Null,
            },
        );
        assert_eq!(result, EventResult::Redraw);
        assert_eq!(ctx.commands.len(), 1);
    }

    fn actionable() -> EmptyState {
        let mut e = EmptyState::new("e", "暂无数据").action(
            "创建",
            y901_ui::Command::app("empty_state:activate", y901_ui::json::Json::Null),
        );
        let mut cache = LayoutCache::new();
        e.arrange(Rect::new(0.0, 0.0, 400.0, 200.0), &Metrics, &mut cache);
        e
    }

    fn center(r: Rect) -> Pos {
        Pos::new(r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    fn left_down(pos: Pos) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        }
    }

    fn left_up(pos: Pos) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn pointer_press_and_release_inside_activate_exactly_once() {
        let mut e = actionable();
        let pos = center(e.action_rect);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));

        assert_eq!(e.event(&mut ctx, &left_down(pos)), EventResult::Redraw);
        assert!(ctx.pointer_capture.is_some(), "按下必须请求指针捕获");
        assert!(ctx.commands.is_empty(), "只按下不得提前触发");

        assert_eq!(e.event(&mut ctx, &left_up(pos)), EventResult::Redraw);
        assert_eq!(ctx.commands.len(), 1);
        assert!(
            matches!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release)),
            "抬起必须请求释放指针捕获"
        );

        assert_eq!(e.event(&mut ctx, &left_up(pos)), EventResult::Ignored);
        assert_eq!(ctx.commands.len(), 1, "没有按压态时抬起不得重复触发");
    }

    #[test]
    fn release_outside_mouse_leave_and_capture_loss_cancel_press() {
        let outside = Pos::new(4.0, 4.0);

        let mut e = actionable();
        let pos = center(e.action_rect);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        e.event(&mut ctx, &left_down(pos));
        e.event(&mut ctx, &left_up(outside));
        assert!(ctx.commands.is_empty(), "在按钮外抬起不得触发");

        let mut e = actionable();
        let pos = center(e.action_rect);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        e.event(&mut ctx, &left_down(pos));
        assert_eq!(e.event(&mut ctx, &UiEvent::MouseLeave), EventResult::Redraw);
        assert!(
            matches!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release)),
            "离开必须请求释放捕获"
        );
        e.event(&mut ctx, &left_up(pos));
        assert!(ctx.commands.is_empty(), "MouseLeave 后不得再提交");

        let mut e = actionable();
        let pos = center(e.action_rect);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        e.event(&mut ctx, &left_down(pos));
        e.pointer_capture_lost();
        e.event(&mut ctx, &left_up(pos));
        assert!(ctx.commands.is_empty(), "捕获丢失后不得再提交");
    }

    #[test]
    fn keyboard_enter_and_space_activate_and_repeat_is_swallowed() {
        let mut e = actionable();
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));

        assert_eq!(
            e.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.commands.len(), 1);

        assert_eq!(
            e.event(
                &mut ctx,
                &UiEvent::KeyRepeat {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Handled
        );
        assert_eq!(ctx.commands.len(), 1, "长按不得重复提交");

        assert_eq!(
            e.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Char(' '),
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.commands.len(), 2);
    }

    #[test]
    fn disabled_state_rejects_pointer_keyboard_action_and_semantics() {
        let mut e = actionable();
        assert!(e.set_disabled(true));
        assert!(e.is_disabled());
        assert!(!e.focusable(), "禁用状态不得进入 Tab 顺序");

        let semantics = e.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty(), "禁用时不得暴露 action 动作");

        let mut focus_ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            e.event(&mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored,
            "禁用空状态不得接受直接 Focus(true)"
        );
        assert!(!e.focused && !e.focus_visible);

        let pos = center(e.action_rect);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        assert_eq!(e.event(&mut ctx, &left_down(pos)), EventResult::Ignored);
        assert!(ctx.pointer_capture.is_none());
        assert_eq!(
            e.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            e.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "action".to_string(),
                    args: y901_ui::json::Json::Null,
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.commands.is_empty());

        assert!(e.set_disabled(false));
        assert!(e.focusable());
    }

    #[test]
    fn typography_empty_state_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut state = EmptyState::new("styled.empty", "Empty")
            .description("No items")
            .action(
                "Retry",
                y901_ui::Command::App {
                    name: "retry".into(),
                    args: y901_ui::json::Json::Null,
                },
            )
            .typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = state.measure(
            &probe,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(size.w, 300.0);
        assert_eq!(size.h, 178.0, "垂直步距保持共享 state 几何");
        assert_eq!(state.ink_overflow(&probe), Some(6.0));

        state.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        state.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].text, "Empty");
        assert_eq!(calls[1].text, "No items");
        assert_eq!(calls[2].text, "Retry");
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        assert_eq!(calls[0].origin, Pos::new(150.0 - 5.0 * 7.0 * 0.5, 72.0));
        assert_eq!(calls[1].origin, Pos::new(150.0 - 8.0 * 7.0 * 0.5, 104.0));
        assert_eq!(
            calls[2].origin,
            Pos::new(132.5, 138.0 + (32.0 - STYLED_HEIGHT) * 0.5)
        );
    }

    #[test]
    fn legacy_empty_state_without_typography_never_uses_styled_hooks() {
        let mut state = EmptyState::new("legacy.empty", "Empty")
            .description("No items")
            .action(
                "Retry",
                y901_ui::Command::App {
                    name: "retry".into(),
                    args: y901_ui::json::Json::Null,
                },
            );
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = state.measure(
            &probe,
            Constraints::loose(Size::new(300.0, 300.0)),
            &mut cache,
        );
        assert_eq!(size.h, 178.0);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(state.ink_overflow(&probe), None);

        state.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        state.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 3);
        assert!(probe.styled_calls.borrow().is_empty());
    }
}
