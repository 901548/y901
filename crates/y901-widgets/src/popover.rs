//! Popover：锚定的浮层容器（内容走框架 popup 层，**不受父容器裁剪**）。
//!
//! 内容由 `factory` 构造并交给 `EventCtx::request_popup`，由 `UiTree` 的 popup 层承载：
//! 可以超出父容器、自带 150ms 弹出动画、点外部/`Esc` 由框架关闭。
//! 内容可以是容器（`Flex` 等）—— 框架的 popup 渲染已改为递归 `render_pass`。
//!
//! 锚点坐标系：构造期的 `anchor` 只作为**布局尺寸/命中兜底**；
//! 真正弹出用的是**布局后的 `self.rect`**（避免父容器拉伸导致的偏移）。
//!
//! 为什么 `measure` 返回**锚点尺寸**而不是 0×0：命中测试按 `rect()` 走，
//! 零尺寸节点永远收不到点击。代价：本组件在布局里占一块与锚点同样大的空白
//! （`render` 不画任何东西）。

use y901_ui::widget::FlexItem;
use y901_ui::{
    Constraints, EventCtx, EventResult, Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics,
    UiEvent, Widget,
};

/// 锚定浮层。
pub struct Popover {
    id: String,
    anchor: Rect,
    factory: Box<dyn Fn() -> Box<dyn Widget>>,
    rect: Rect,
    item: FlexItem,
    /// DPI 缩放（`measure` 里唯一写入；未测过时 1.0）。
    scale: f32,
    disabled: bool,
    hovered: bool,
    pressed: bool,
    focused: bool,
    focus_visible: bool,
    /// 当前由本锚点打开的浮层 id；外部关闭时由 `on_popup_closed` 清除。
    open_popup_id: Option<String>,
    /// 运行时禁用时登记，下一次 `Tick` 向框架请求关闭已打开的浮层。
    pending_close: bool,
}

impl Popover {
    /// 创建浮层。
    pub fn new(
        id: impl Into<String>,
        anchor: Rect,
        factory: impl Fn() -> Box<dyn Widget> + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            anchor,
            factory: Box::new(factory),
            rect: Rect::ZERO,
            item: FlexItem::default(),
            scale: 1.0,
            disabled: false,
            hovered: false,
            pressed: false,
            focused: false,
            focus_visible: false,
            open_popup_id: None,
            pending_close: false,
        }
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 禁用触发器：不可聚焦，也不响应指针/键盘。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        if disabled {
            self.clear_interaction_state();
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
            self.clear_interaction_state();
            if self.open_popup_id.is_some() {
                self.pending_close = true;
            }
        }
        true
    }

    /// 锚点矩形。
    pub fn anchor(&self) -> Rect {
        self.anchor
    }

    /// 实际命中矩形：优先布局后的 `rect`，未布局时退回构造期 `anchor`。
    fn hit_rect(&self) -> Rect {
        if self.rect.w > 0.0 && self.rect.h > 0.0 {
            self.rect
        } else {
            self.anchor
        }
    }

    fn open(&mut self, ctx: &mut EventCtx) -> EventResult {
        let content = (self.factory)();
        let popup_id = content.id().to_string();
        let anchor = self.hit_rect();
        self.open_popup_id = Some(popup_id);
        self.pending_close = false;
        ctx.request_popup_following(Box::new(move || content), self.id.clone(), anchor);
        EventResult::Redraw
    }

    fn clear_interaction_state(&mut self) {
        self.hovered = false;
        self.pressed = false;
        self.focused = false;
        self.focus_visible = false;
    }

    fn flush_pending_close(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.pending_close {
            return false;
        }
        self.pending_close = false;
        let Some(popup_id) = self.open_popup_id.take() else {
            return false;
        };
        ctx.request_close_popup(popup_id);
        true
    }
}

impl Widget for Popover {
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
        !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn cursor(&self) -> y901_ui::Cursor {
        if self.disabled {
            y901_ui::Cursor::Default
        } else {
            y901_ui::Cursor::Pointer
        }
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = m.scale();
        c.constrain(Size::new(self.anchor.w, self.anchor.h))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = false;
    }

    fn wants_tick(&self) -> bool {
        self.pending_close
    }

    fn on_popup_closed(&mut self, popup_id: &str) {
        if self.open_popup_id.as_deref() == Some(popup_id) {
            self.open_popup_id = None;
            self.pending_close = false;
            self.pressed = false;
        }
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        let flushed_close = matches!(event, UiEvent::Tick) && self.flush_pending_close(ctx);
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
            return if flushed_close {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }
        if flushed_close {
            return EventResult::Redraw;
        }
        // **用布局后的 `self.rect`**（而不是构造期传入的 `anchor`）：
        // 父容器（如 `Flex`）会把子节点拉伸/定位，构造期坐标与实际位置不一致。
        let hit = self.hit_rect();
        match event {
            UiEvent::MouseMove { pos } => {
                let was = self.hovered;
                self.hovered = hit.contains(*pos);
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
            } if hit.contains(*pos) => {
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
                let inside = hit.contains(*pos);
                self.hovered = inside;
                if inside {
                    self.open(ctx)
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::Key {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } => self.open(ctx),
            UiEvent::KeyRepeat {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' '),
                ..
            } => EventResult::Handled,
            UiEvent::Action { name, .. } if name == "open" => {
                ctx.request_focus(self.id.clone());
                self.open(ctx)
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        // **关闭态要有可见锚点**：之前这里是空函数，
        // 于是没点开时整个触发区完全不可见，用户不知道点哪里。
        // 给一个**低强度描边**（分隔线色），不影响内容布局，
        // 也不会在弹出时遮挡浮层。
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
        let divider = ctx.theme().divider_color();
        let button = ctx.theme().style(Role::BUTTON, state);
        let border = if button.border.a > 0.0 {
            button.border
        } else {
            divider
        };
        let scale = ctx.scale().max(0.0);
        let radius = tokens.radius.md.max(0.0) * scale;
        let border_width = tokens.border.width.max(0.0) * scale;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        ctx.stroke_round_rect(self.rect, border, border_width, radius);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, self.rect, radius);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            // 锚点本身没有语义内容：**不编名字**，也不念 id。
            // 需要给浮层起名请用使用的子组件（菜单/对话框）自己的语义。
            .label(String::new())
            .disabled(self.disabled);
        if !self.disabled {
            sem = sem.action("open");
        }
        sem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextLabel;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Color, Pos, TextStyle, Theme};

    struct Metrics;
    impl TextMetrics for Metrics {
        fn measure_text(&self, t: &str, _s: &y901_ui::TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 7.0, 14.0)
        }
        fn line_height(&self, _s: &y901_ui::TextStyle) -> f32 {
            14.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    struct RenderProbe {
        theme: Theme,
        scale: f32,
        strokes: Vec<(Rect, Color, f32, f32)>,
    }

    impl TextMetrics for RenderProbe {
        fn measure_text(&self, _text: &str, _style: &TextStyle) -> Size {
            Size::ZERO
        }
        fn line_height(&self, _style: &TextStyle) -> f32 {
            0.0
        }
        fn scale(&self) -> f32 {
            self.scale
        }
    }

    impl RenderCtx for RenderProbe {
        fn size(&self) -> Size {
            Size::new(400.0, 400.0)
        }
        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}
        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push((rect, color, width, 0.0));
        }
        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push((rect, color, width, radius));
        }
        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
            0.0
        }
        fn push_clip(&mut self, _rect: Rect) {}
        fn pop_clip(&mut self) {}
        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn non_left_release_does_not_cancel_active_left_press() {
        let mut p = trigger();
        let inside = Pos::new(20.0, 20.0);
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(p.pressed);

        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: inside,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(p.pressed, "非左键抬起不得取消锚点按压");
        assert!(
            right_ctx.popup_requests.is_empty(),
            "非左键抬起不得打开浮层"
        );
        assert!(right_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!p.pressed);
        assert_eq!(
            up_ctx.popup_requests.len(),
            1,
            "随后的左键抬起仍必须打开浮层"
        );
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn measure_returns_anchor_size_so_it_can_be_hit() {
        let mut p = Popover::new("p", Rect::new(10.0, 10.0, 80.0, 24.0), || {
            Box::new(TextLabel::new("t", "hello")) as Box<dyn Widget>
        });
        let mut cache = LayoutCache::new();
        let s = p.measure(
            &Metrics,
            Constraints::loose(Size::new(400.0, 400.0)),
            &mut cache,
        );
        assert_eq!((s.w, s.h), (80.0, 24.0), "锚点尺寸必须非零，否则收不到事件");
    }

    #[test]
    fn click_on_anchor_requests_popup() {
        let mut p = Popover::new("p", Rect::new(10.0, 10.0, 80.0, 24.0), || {
            Box::new(TextLabel::new("t", "hello")) as Box<dyn Widget>
        });
        let mut cache = LayoutCache::new();
        p.arrange(Rect::new(10.0, 10.0, 80.0, 24.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        let down = |pos| UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        };
        let up = |pos| UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        };
        p.event(&mut ctx, &down(Pos::new(150.0, 150.0)));
        p.event(&mut ctx, &up(Pos::new(150.0, 150.0)));
        assert!(ctx.popup_requests.is_empty(), "锚点外不应请求");
        p.event(&mut ctx, &down(Pos::new(20.0, 20.0)));
        assert!(ctx.popup_requests.is_empty(), "只按下不得提前打开");
        assert!(ctx.pointer_capture.is_some(), "按下必须请求指针捕获");
        p.event(&mut ctx, &up(Pos::new(20.0, 20.0)));
        assert_eq!(ctx.popup_requests.len(), 1);
        assert_eq!(ctx.popup_requests[0].anchor.w, 80.0);
        assert!(
            matches!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release)),
            "抬起必须请求释放指针捕获"
        );
        p.event(&mut ctx, &up(Pos::new(20.0, 20.0)));
        assert_eq!(ctx.popup_requests.len(), 1, "没有按压态时抬起不得重复打开");
    }

    fn trigger() -> Popover {
        Popover::new("p", Rect::new(10.0, 10.0, 80.0, 24.0), || {
            Box::new(TextLabel::new("t", "hello")) as Box<dyn Widget>
        })
    }

    #[test]
    fn release_outside_mouse_leave_and_capture_loss_do_not_open() {
        let down = |pos| UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        };
        let up = |pos| UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        };
        let inside = Pos::new(20.0, 20.0);
        let outside = Pos::new(4.0, 4.0);

        let mut p = trigger();
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        p.event(&mut ctx, &down(inside));
        p.event(&mut ctx, &up(outside));
        assert!(ctx.popup_requests.is_empty(), "在触发区外抬起不得打开");

        let mut p = trigger();
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        p.event(&mut ctx, &down(inside));
        assert_eq!(p.event(&mut ctx, &UiEvent::MouseLeave), EventResult::Redraw);
        assert!(
            matches!(ctx.pointer_capture, Some(y901_ui::PointerCapture::Release)),
            "离开必须请求释放捕获"
        );
        p.event(&mut ctx, &up(inside));
        assert!(ctx.popup_requests.is_empty(), "MouseLeave 后不得再打开");

        let mut p = trigger();
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        p.event(&mut ctx, &down(inside));
        p.pointer_capture_lost();
        p.event(&mut ctx, &up(inside));
        assert!(ctx.popup_requests.is_empty(), "捕获丢失后不得再打开");
    }

    #[test]
    fn keyboard_enter_and_space_open_and_repeat_is_swallowed() {
        let mut p = trigger();
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.popup_requests.len(), 1);
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::KeyRepeat {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Handled
        );
        assert_eq!(ctx.popup_requests.len(), 1, "长按不得重复请求浮层");
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Char(' '),
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.popup_requests.len(), 2);
    }

    #[test]
    fn semantics_expose_open_action_only_when_enabled() {
        let enabled = trigger().semantics();
        assert!(!enabled.disabled);
        assert!(enabled.actions.iter().any(|action| action.name == "open"));
        assert_eq!(enabled.has_popup, None);

        let mut p = trigger();
        assert!(p.set_disabled(true));
        let disabled = p.semantics();
        assert!(disabled.disabled);
        assert!(disabled.actions.is_empty());
    }

    #[test]
    fn open_action_requests_focus_and_popup() {
        let mut p = trigger();
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::Null,
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("p"));
        assert_eq!(ctx.popup_requests.len(), 1);
    }

    #[test]
    fn render_scales_theme_radius_and_border_width() {
        let mut tokens = *Theme::DARK.tokens();
        tokens.radius.md = 5.0;
        tokens.border.width = 3.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let mut p = trigger();
        let mut probe = RenderProbe {
            theme,
            scale: 2.0,
            strokes: Vec::new(),
        };
        let mut cache = LayoutCache::new();
        p.arrange(Rect::new(10.0, 10.0, 80.0, 24.0), &probe, &mut cache);
        p.render(&mut probe);
        assert_eq!(probe.strokes.len(), 1);
        let (rect, _color, width, radius) = probe.strokes[0];
        assert_eq!(rect, Rect::new(10.0, 10.0, 80.0, 24.0));
        assert_eq!(width, 6.0);
        assert_eq!(radius, 10.0);
    }

    #[test]
    fn disabled_trigger_rejects_pointer_keyboard_and_semantics() {
        let mut p = trigger();
        assert!(p.set_disabled(true));
        assert!(!p.focusable());
        assert!(p.is_disabled());
        assert!(p.semantics().disabled);

        let inside = Pos::new(20.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Enter,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(
            p.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::Null,
                },
            ),
            EventResult::Ignored
        );
        assert!(ctx.popup_requests.is_empty());

        assert!(p.set_disabled(false));
        assert!(p.focusable());
    }

    #[test]
    fn disabling_open_host_closes_popup_on_next_tick_through_tree() {
        use y901_ui::{EventResult, MouseButton, UiEvent, UiTree};

        let popover = Popover::new("p", Rect::new(10.0, 10.0, 80.0, 24.0), || {
            Box::new(TextLabel::new("popup.content", "hello")) as Box<dyn Widget>
        });
        let mut tree = UiTree::new(Box::new(popover));
        tree.layout(Size::new(200.0, 200.0), &Metrics);
        let inside = Pos::new(20.0, 20.0);
        tree.dispatch(&UiEvent::MouseDown {
            pos: inside,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        tree.dispatch(&UiEvent::MouseUp {
            pos: inside,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(tree.has_popup(), "前置：点击锚点应打开浮层");

        assert!(tree.with_node_mut("p", &mut |widget| {
            let popover = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<Popover>())
                .expect("Popover");
            assert!(popover.set_disabled(true));
        }));
        assert!(tree.node_semantics("p").expect("宿主语义").disabled);
        let result = tree.dispatch(&UiEvent::Tick);
        assert!(
            result.needs_redraw(),
            "禁用已打开宿主后的下一次 Tick 必须请求关闭浮层"
        );
        assert!(
            !tree.has_popup(),
            "运行时禁用后已打开的 Popover 浮层不得继续停留"
        );
        assert_eq!(tree.tick_subscribers(), 0, "关闭请求完成后应退订 Tick");
        assert_eq!(
            tree.dispatch_to("p", &UiEvent::Tick),
            EventResult::Ignored,
            "禁用宿主不应响应后续 Tick"
        );
    }

    #[test]
    fn disabled_host_rejects_direct_focus_event() {
        let mut p = trigger();
        assert!(p.set_disabled(true));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        assert_eq!(
            p.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Ignored
        );
        assert!(!p.focused, "禁用控件不得接受直接 Focus(true)");
        assert!(!p.focus_visible);
    }

    #[test]
    fn external_popup_close_clears_tracking_without_a_tick() {
        let mut p = trigger();
        let inside = Pos::new(20.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 200.0));
        p.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: inside,
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        p.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: inside,
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(p.open_popup_id.as_deref(), Some("t"));

        p.on_popup_closed("unrelated");
        assert_eq!(
            p.open_popup_id.as_deref(),
            Some("t"),
            "无关 popup 关闭不得清掉本锚点跟踪"
        );
        p.on_popup_closed("t");
        assert!(p.open_popup_id.is_none());
        assert!(!p.wants_tick());

        assert!(p.set_disabled(true));
        assert!(
            !p.wants_tick(),
            "浮层已外部关闭时，禁用不得再制造待关闭 Tick"
        );
    }
}
