//! Switch：44x24 的开关，用于设置面板。
//!
//! 视觉：圆角轨道 + 圆形滑块。未选中 = panel Hovered 轨道、滑块靠左；
//! 选中 = accent 轨道（`BUTTON Pressed` 底）、滑块靠右。
//!
//! **动画**：滑块位置与轨道颜色都由框架动画驱动 —— `EventCtx::start_animation` 发起，
//! `UiTree::animate` 推进，每帧快照经 `render` 里的 `RenderCtx::animation(key)` 读回进度，
//! 再插值成 `t`（0 = 左 / 1 = 右）。切换时记录 `anim_from`，因此从当前位置平滑过渡而不是跳变。

use y901_ui::widget::FlexItem;
use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, Rect, RenderCtx, Role, Semantics, Size,
    State, TextMetrics, UiEvent, Widget,
};

/// 轨道尺寸（逻辑像素）。
const TRACK_W: f32 = 44.0;
const TRACK_H: f32 = 24.0;
/// 滑块与轨道内边距。
const PAD: f32 = 2.0;
/// 滑块过渡时长（毫秒）。
const SLIDE_MS: u64 = 120;

/// 开关控件。
pub struct Switch {
    id: String,
    checked: bool,
    disabled: bool,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（不再拿 id 顶替）。
    label: String,
    /// 状态变化时发出的命令（args = bool）。见 crate::command_with_args。
    change_command: Option<Command>,
    /// 状态变化回调（参数 = 新的 bool 状态）。
    on_change: Option<Box<dyn Fn(bool)>>,
    /// 本次过渡的起始值（0.0 = 左，1.0 = 右）。
    anim_from: f32,
    rect: Rect,
    item: FlexItem,
    hovered: bool,
    pressed: bool,
    scale: f32,
}

impl Switch {
    /// 创建开关。
    pub fn new(id: impl Into<String>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            label: String::new(),
            change_command: None,
            on_change: None,
            anim_from: 0.0,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            hovered: false,
            pressed: false,
            scale: 1.0,
        }
    }

    /// 这是历史名称，等价于 [`Switch::change_command`]；两者写同一个槽位，
    /// 后调用者覆盖先调用者。
    pub fn command(self, cmd: Command) -> Self {
        self.change_command(cmd)
    }

    /// 状态变化时发出的**命令**（参数 = 新的 bool 状态）。
    ///
    /// 与 `Button` 一致：组件只表达意图，不持有应用逻辑。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 状态变化回调。鼠标、键盘与无障碍动作共享同一触发出口。
    pub fn on_change(mut self, f: impl Fn(bool) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 无障碍名称（读屏器念的名字）。
    ///
    /// 为什么必须显式给：`role()` 是"开关"，但开关本身没有文字 —— 没有名字时
    /// 读屏器只会念"开关，开"，用户不知道这个开关是干什么的。旧实现拿内部 id 拼名字
    /// （`switch switch-ctl`），那等于把实现细节念给用户听。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 当前状态。
    pub fn checked(&self) -> bool {
        self.checked
    }

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 切换状态并触发回调。
    fn toggle(&mut self) {
        self.checked = !self.checked;
        if let Some(cb) = self.on_change.as_ref() {
            cb(self.checked);
        }
    }

    /// 鼠标、键盘与读屏器共用的切换路径：切状态 + 启动滑块动画 + 发命令。
    ///
    /// 三条输入路径必须走同一段逻辑，否则读屏器操作会出现"状态变了但没动画 /
    /// 没通知应用"的不一致。
    fn toggle_with_animation(&mut self, ctx: &mut EventCtx) {
        self.toggle();
        let to = if self.checked { 1.0 } else { 0.0 };
        self.anim_from = 1.0 - to; // 从对立端开始
        let anim = y901_ui::animation::Animate::new(
            self.anim_from,
            to,
            std::time::Duration::from_millis(SLIDE_MS),
            y901_ui::animation::Easing::EaseOutCubic,
        );
        ctx.start_animation(
            y901_ui::animation::key_of(&format!("{}-slide", self.id)),
            anim,
        );
        self.emit(ctx);
    }
}

impl Switch {
    /// 发出状态变化命令（参数就是当前状态）。
    fn emit(&self, ctx: &mut EventCtx) {
        if let Some(cmd) = self.change_command.as_ref() {
            let c = crate::command_with_args(cmd, y901_ui::json::Json::from(self.checked));
            ctx.emit_command(c);
        }
    }
}

impl Widget for Switch {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**（读屏器念"开关"）。配色仍走 button 槽 ——
        // 由 `Theme::slot()` 的别名负责，见那里的说明。
        Role::SWITCH
    }

    fn focusable(&self) -> bool {
        true
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let s = m.scale();
        self.scale = s;
        c.constrain(Size::new(TRACK_W * s, TRACK_H * s))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        self.scale = m.scale();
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

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if self.disabled {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.rect.contains(*pos) => {
                ctx.request_focus(self.id.clone());
                self.hovered = true;
                self.pressed = true;
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let hovered = self.rect.contains(*pos);
                if hovered == self.hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                let was_active = self.hovered || self.pressed;
                self.hovered = false;
                if self.pressed {
                    self.pressed = false;
                    ctx.release_pointer_capture();
                }
                if was_active {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp { pos, button, .. } => {
                if !self.pressed {
                    return EventResult::Ignored;
                }
                self.pressed = false;
                ctx.release_pointer_capture();
                let inside = self.rect.contains(*pos);
                self.hovered = inside;
                if *button == y901_ui::MouseButton::Left && inside {
                    // 滑块过渡：走框架动画系统（EventCtx::start_animation →
                    // UiTree::animate → 每帧快照 → render 里 ctx.animation(key)）。
                    self.toggle_with_animation(ctx);
                }
                EventResult::Redraw
            }
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. }
                if matches!(key, y901_ui::Key::Enter) || matches!(key, y901_ui::Key::Char(' ')) =>
            {
                // 长按开关不能反复切换。
                if matches!(event, UiEvent::KeyRepeat { .. }) {
                    return EventResult::Handled;
                }
                // **键盘切换也要发动画**：否则 Enter/Space 是硬跳，鼠标却是平滑过渡，
                // 同一控件两种行为不一致（component_audit 的测试就是抓这个）。
                self.toggle_with_animation(ctx);
                EventResult::Redraw
            }
            // 读屏器把"切换"映射成 Click（AccessKit 没有 Toggle 动作）。
            UiEvent::Action { name, .. } if name == "click" || name == "toggle" => {
                // 与鼠标路径一致：读屏器激活后焦点归控件，焦点代理才能
                // 播报切换后的开关状态。
                ctx.request_focus(self.id.clone());
                self.toggle_with_animation(ctx);
                EventResult::Redraw
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        // 先取色再绘制（避开 `&ctx` / `&mut ctx` 冲突）
        let (on_bg, off_bg, knob, disabled_track, disabled_knob) = {
            let theme = ctx.theme();
            let panel = theme.style(Role::PANEL, State::Normal).bg;
            // 滑块 = panel 底色的**反色**：DARK → 近白，LIGHT → 近黑，两种主题都有对比。
            let knob = Color::rgba(1.0 - panel.r, 1.0 - panel.g, 1.0 - panel.b, 1.0);
            let disabled = theme.style(Role::BUTTON, State::Disabled);
            (
                theme.style(Role::BUTTON, State::Pressed).bg,
                theme.style(Role::PANEL, State::Hovered).bg,
                knob,
                disabled.bg,
                disabled.fg,
            )
        };
        let track = Rect::new(self.rect.x, self.rect.y, self.rect.w, self.rect.h);
        let radius = self.rect.h * 0.5;
        // **插值**：进度来自框架动画（事件里 start_animation 发起），不是硬切。
        let key = y901_ui::animation::key_of(&format!("{}-slide", self.id));
        let p = ctx.animation(key).clamp(0.0, 1.0);
        let target = if self.checked { 1.0 } else { 0.0 };
        let t = (self.anim_from + (target - self.anim_from) * p).clamp(0.0, 1.0);
        let blend = |a: Color, b: Color| {
            Color::rgba(
                a.r + (b.r - a.r) * t,
                a.g + (b.g - a.g) * t,
                a.b + (b.b - a.b) * t,
                1.0,
            )
        };
        let track_color = if self.disabled {
            disabled_track
        } else {
            blend(off_bg, on_bg)
        };
        ctx.fill_round_rect(track, track_color, radius);

        // 滑块：直径 = 高 - 2*pad（按 rect 实际尺寸算，自动适应 DPI）
        let pad = PAD * self.scale;
        let d = (self.rect.h - 2.0 * pad).max(2.0);
        let travel = (self.rect.w - 2.0 * pad - d).max(0.0);
        let kx = self.rect.x + pad + d * 0.5 + travel * t;
        let knob_color = if self.disabled { disabled_knob } else { knob };
        ctx.fill_round_rect(
            Rect::new(
                kx - d * 0.5,
                self.rect.y + self.rect.h * 0.5 - d * 0.5,
                d,
                d,
            ),
            knob_color,
            d * 0.5,
        );
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            // **不再把内部 id 拼进名字**：`switch switch-ctl` 会被读屏器原样念出来，
            // 属于"念实现细节"。没设 label 时不编名字，由使用方补 `.label(..)`。
            .label(self.label.clone())
            .value(if self.checked { "on" } else { "off" })
            .prop("checked", self.checked.to_string())
            .checked(self.checked)
            .action("toggle")
            .disabled(self.disabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;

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

    #[test]
    fn measure_is_track_size() {
        let mut sw = Switch::new("s", false);
        let mut cache = LayoutCache::new();
        let size = sw.measure(
            &Metrics,
            Constraints::loose(Size::new(200.0, 100.0)),
            &mut cache,
        );
        assert_eq!((size.w, size.h), (TRACK_W, TRACK_H));
    }

    #[test]
    fn click_inside_toggles_and_emits_command() {
        let mut sw = Switch::new("s", false).command(y901_ui::Command::app(
            "switch:toggle",
            y901_ui::json::Json::Null,
        ));
        let mut cache = LayoutCache::new();
        sw.arrange(Rect::new(0.0, 0.0, 44.0, 24.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        // 外部点击：不变
        sw.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: y901_ui::Pos::new(200.0, 200.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        sw.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: y901_ui::Pos::new(200.0, 200.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(!sw.checked());
        // 内部点击：切换 + 回调
        sw.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(!sw.checked(), "按下不得提前切换");
        assert!(ctx.commands.is_empty());
        sw.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(sw.checked());
        assert_eq!(ctx.commands.len(), 1, "应发出一条命令");
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(name, "switch:toggle");
        assert_eq!(args.as_bool(), Some(true), "命令参数应为切换后的状态");
    }

    #[test]
    fn exposes_toggle_action() {
        let sw = Switch::new("s", false);
        let acts = sw.semantics().actions;
        assert!(
            acts.iter().any(|a| a.name == "toggle"),
            "switch 应暴露 toggle，实测 {:?}",
            acts.iter().map(|a| a.name.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn accessibility_click_toggles_starts_animation_and_emits_command() {
        let mut sw = Switch::new("s", false).command(y901_ui::Command::app(
            "switch:toggle",
            y901_ui::json::Json::Null,
        ));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let event = UiEvent::Action {
            name: "click".to_string(),
            args: y901_ui::json::Json::obj(),
        };

        assert_eq!(sw.event(&mut ctx, &event), EventResult::Redraw);
        assert_eq!(
            ctx.focus_request.as_deref(),
            Some("s"),
            "读屏器 Click 后焦点应归开关"
        );
        assert!(sw.checked(), "读屏器 Click 应打开开关");
        assert_eq!(ctx.anim_requests.len(), 1, "读屏器切换也应启动滑块动画");
        assert_eq!(ctx.commands.len(), 1, "读屏器切换应通知应用");

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(sw.event(&mut ctx, &event), EventResult::Redraw);
        assert!(!sw.checked(), "再次 Click 应关闭开关");
    }

    #[test]
    fn on_change_and_change_command_cover_all_input_paths_once() {
        use std::cell::Cell;
        use std::rc::Rc;

        let changes = Rc::new(Cell::new(0));
        let sink = changes.clone();
        let mut sw = Switch::new("s", false)
            .on_change(move |_| sink.set(sink.get() + 1))
            .change_command(y901_ui::Command::app(
                "switch:changed",
                y901_ui::json::Json::Null,
            ));
        let mut cache = LayoutCache::new();
        sw.arrange(Rect::new(0.0, 0.0, 44.0, 24.0), &Metrics, &mut cache);
        assert_eq!(changes.get(), 0, "构造器初始状态必须静默");

        let mut mouse_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        sw.event(
            &mut mouse_ctx,
            &UiEvent::MouseDown {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        sw.event(
            &mut mouse_ctx,
            &UiEvent::MouseUp {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert!(sw.checked());
        assert_eq!(changes.get(), 1);
        assert_eq!(mouse_ctx.commands.len(), 1);
        let Some(y901_ui::Command::App { name, args }) = mouse_ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(name, "switch:changed");
        assert_eq!(args.as_bool(), Some(true));

        let mut repeat_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        sw.event(
            &mut repeat_ctx,
            &UiEvent::KeyRepeat {
                key: y901_ui::Key::Enter,
                modifiers: Default::default(),
            },
        );
        assert!(sw.checked(), "长按 Enter 不能反复切换");
        assert_eq!(changes.get(), 1, "长按 Enter 不能重复通知");
        assert!(repeat_ctx.commands.is_empty());
        assert!(repeat_ctx.anim_requests.is_empty());

        let mut key_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        sw.event(
            &mut key_ctx,
            &UiEvent::Key {
                key: y901_ui::Key::Char(' '),
                modifiers: Default::default(),
            },
        );
        assert!(!sw.checked());
        assert_eq!(changes.get(), 2);
        assert_eq!(key_ctx.commands.len(), 1);
        let Some(y901_ui::Command::App { args, .. }) = key_ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(args.as_bool(), Some(false));

        let mut a11y_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        sw.event(
            &mut a11y_ctx,
            &UiEvent::Action {
                name: "toggle".to_string(),
                args: y901_ui::json::Json::obj(),
            },
        );
        assert!(sw.checked());
        assert_eq!(changes.get(), 3);
        assert_eq!(a11y_ctx.commands.len(), 1);
    }

    #[test]
    fn switch_release_outside_and_capture_loss_cancel_toggle() {
        let mut sw = Switch::new("s", false);
        let mut cache = LayoutCache::new();
        sw.arrange(Rect::new(0.0, 0.0, 44.0, 24.0), &Metrics, &mut cache);

        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            sw.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: y901_ui::Pos::new(20.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(sw.pressed);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("s".to_string()))
        );
        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            sw.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: y901_ui::Pos::new(120.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!sw.checked(), "拖出后松手不得切换");
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let mut down_again = EventCtx::new(None, Size::new(200.0, 100.0));
        sw.event(
            &mut down_again,
            &UiEvent::MouseDown {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        sw.pointer_capture_lost();
        assert!(!sw.pressed);
        let mut orphan_up = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            sw.event(
                &mut orphan_up,
                &UiEvent::MouseUp {
                    pos: y901_ui::Pos::new(20.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(!sw.checked());
        assert!(orphan_up.commands.is_empty());
    }

    #[test]
    fn disabled_switch_ignores_pointer_keyboard_and_toggle_action() {
        let mut sw = Switch::new("s", false).disabled(true);
        let mut cache = LayoutCache::new();
        sw.arrange(Rect::new(0.0, 0.0, 44.0, 24.0), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        for event in [
            UiEvent::MouseDown {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::MouseUp {
                pos: y901_ui::Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::MouseMove {
                pos: y901_ui::Pos::new(20.0, 12.0),
            },
            UiEvent::MouseLeave,
            UiEvent::Key {
                key: y901_ui::Key::Char(' '),
                modifiers: Default::default(),
            },
            UiEvent::Action {
                name: "toggle".to_string(),
                args: y901_ui::Json::obj(),
            },
        ] {
            assert_eq!(sw.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert!(!sw.checked());
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(sw.is_disabled());
        assert!(sw.semantics().disabled);
    }
}
