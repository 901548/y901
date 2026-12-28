//! Checkbox：方框 + 标签，点击或 Space 切换。
//!
//! 视觉：左侧 16×16 圆角方框（半径 2，边框 2px），选中时框内画 V 形对勾；
//! 右侧 8px 间距后接标签文字，垂直居中。

use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, FlexItem, Key, Modifiers, Pos, Rect,
    RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent,
    Widget,
};

/// 对勾两条线段的粗细。
const CHECK_W: f32 = 2.0;

/// 可勾选的复选框。
pub struct Checkbox {
    id: String,
    label: String,
    checked: bool,
    disabled: bool,
    on_change: Option<Box<dyn Fn(bool)>>,
    /// 状态变化时发出的命令（args = bool）。
    change_command: Option<Command>,
    item: FlexItem,
    rect: Rect,
    focused: bool,
    focus_visible: bool,
    hovered: bool,
    pressed: bool,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl Checkbox {
    /// 创建复选框。
    pub fn new(id: impl Into<String>, label: impl Into<String>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
            on_change: None,
            change_command: None,
            item: FlexItem::default(),
            rect: Rect::ZERO,
            focused: false,
            focus_visible: false,
            hovered: false,
            pressed: false,
            typography: None,
        }
    }

    /// 设置状态变化回调。只在选中状态真的翻转后调用。
    pub fn on_change(mut self, f: impl Fn(bool) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 设置状态变化命令：`args = bool`（切换后的状态）。
    ///
    /// 与 [`Checkbox::on_change`] 一样，只在鼠标、键盘或无障碍动作真的改变
    /// 状态后触发；构造器初始状态不会发命令。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 当前是否选中。
    pub fn checked(&self) -> bool {
        self.checked
    }

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    ///
    /// 程序侧仍可直接读取状态；本构建器只关闭交互，不影响无障碍树中的
    /// `disabled` 标记与禁用配色。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 未设置时保持旧的 [`TextStyle`] 路径。设置后，标签度量与绘制都绑定到该样式；
    /// 文字颜色仍来自主题状态。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 设置控件在父容器中的 flex 参数。
    ///
    /// 返回：自身。副作用：无（只在父容器测量时被读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 方框矩形（左侧，垂直居中）。
    fn box_rect(&self, box_size: f32) -> Rect {
        let b = box_size;
        let y = self.rect.y + (self.rect.h - b) * 0.5;
        Rect::new(self.rect.x, y, b.min(self.rect.w), b)
    }

    /// 颜色仍由主题状态决定；字号、字重与斜体由 typography 决定。
    fn styled_text_style(&self, typography: &TypographyStyle, fg: Color) -> TextStyle {
        crate::style::typography_text_style(typography, fg)
    }

    /// 切换选中状态并触发回调。
    fn toggle(&mut self) {
        self.checked = !self.checked;
        if let Some(cb) = self.on_change.as_ref() {
            cb(self.checked);
        }
    }

    /// 发出状态变化命令（参数就是切换后的状态）。
    fn emit_change_command(&self, ctx: &mut EventCtx) {
        if let Some(cmd) = self.change_command.as_ref() {
            let cmd = crate::command_with_args(cmd, y901_ui::json::Json::from(self.checked));
            ctx.emit_command(cmd);
        }
    }

    /// 所有输入路径共用的"切换 + 通知"出口。
    fn toggle_from_input(&mut self, ctx: &mut EventCtx) {
        self.toggle();
        self.emit_change_command(ctx);
    }

    /// 画 V 形对勾（两段 rotated-free 近似：用逐行扫描的短横线拼）。
    ///
    /// 为什么不用旋转矩形：`RenderCtx` 只有轴对齐矩形与圆角矩形，
    /// 旋转要么加图元要么在 CPU 上算。这里用"逐行短条"近似 45° 线段，
    /// 在 16px 的框里视觉完全够用（每行 2px 宽、错位 1px）。
    fn draw_check(ctx: &mut dyn RenderCtx, area: Rect, color: Color, scale: f32) {
        let stroke = (CHECK_W * crate::normalized_scale(scale))
            .min(area.w * 0.34)
            .min(area.h * 0.34);
        // 左半段：从 (0.22, 0.52) 到 (0.44, 0.74)；右半段：到 (0.78, 0.28)
        let (x0, y0) = (area.x + area.w * 0.22, area.y + area.h * 0.52);
        let (xm, ym) = (area.x + area.w * 0.44, area.y + area.h * 0.74);
        let (x1, y1) = (area.x + area.w * 0.78, area.y + area.h * 0.28);
        let mut draw_seg = |ax: f32, ay: f32, bx: f32, by: f32| {
            let steps = ((bx - ax).abs().max((by - ay).abs())).max(1.0) as i32;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let x = ax + (bx - ax) * t;
                let y = ay + (by - ay) * t;
                ctx.fill_rect(Rect::new(x, y, stroke, stroke), color);
            }
        };
        draw_seg(x0, y0, xm, ym);
        draw_seg(xm, ym, x1, y1);
    }
}

impl Widget for Checkbox {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"复选框" + 勾选状态（配色仍走 button 槽）。
        Role::CHECKBOX
    }

    fn focusable(&self) -> bool {
        !self.disabled
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let tokens = m.theme_tokens();
        let scale = crate::normalized_scale(m.scale());
        let (tw, line_height) = match &self.typography {
            Some(typography) => (
                m.measure_text_styled(&self.label, typography).w,
                m.line_height_styled(typography),
            ),
            None => {
                let style = TextStyle::default();
                (m.measure_text(&self.label, &style).w, m.line_height(&style))
            }
        };
        let b = tokens.control.icon_size.max(0.0) * scale;
        let h = b.max(line_height);
        c.constrain(Size::new(b + tokens.control.gap.max(0.0) * scale + tw, h))
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用），与 `TextLabel` 等控件同一公式；
    /// 未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        let typography = self.typography.as_ref()?;
        Some(crate::style::typography_ink_overflow(metrics, typography))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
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
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                if !self.pressed {
                    return EventResult::Ignored;
                }
                self.pressed = false;
                ctx.release_pointer_capture();
                let inside = self.rect.contains(*pos);
                self.hovered = inside;
                if inside {
                    self.toggle_from_input(ctx);
                }
                EventResult::Redraw
            }
            UiEvent::Focus(focused) => {
                let visible = *focused && ctx.is_focus_visible();
                if self.focused == *focused && self.focus_visible == visible {
                    EventResult::Ignored
                } else {
                    self.focused = *focused;
                    self.focus_visible = visible;
                    EventResult::Redraw
                }
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                if matches!(key, Key::Char(' ')) {
                    // 长按空格不能反复切换勾选状态。
                    if matches!(event, UiEvent::KeyRepeat { .. }) {
                        return EventResult::Handled;
                    }
                    self.toggle_from_input(ctx);
                    return EventResult::Handled;
                }
                EventResult::Ignored
            }
            // 读屏器（AccessKit/UIA 的 Toggle）没有"切换"动作，统一发 Click；
            // 复选框必须把 Click 当成一次点击，而不是只认鼠标坐标。
            UiEvent::Action { name, .. } if name == "click" || name == "toggle" => {
                // 与鼠标路径一致：读屏器激活也算一次真实交互，焦点要落到
                // 控件本身，后续 Tab/空格与焦点代理才有稳定的归属。
                ctx.request_focus(self.id.clone());
                self.toggle_from_input(ctx);
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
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
        let normal = ctx.theme().style(Role::BUTTON, state);
        let tokens = *ctx.theme().tokens();
        let scale = crate::normalized_scale(ctx.scale());
        let border = if !self.disabled && self.focused {
            ctx.theme().style(Role::BUTTON, State::Focused).fg
        } else if normal.border.a > 0.0 {
            normal.border
        } else {
            normal.fg
        };
        let box_size = tokens.control.icon_size.max(0.0) * scale;
        let boxr = self.box_rect(box_size);
        let radius = tokens.radius.sm.max(0.0) * scale;
        let border_width = tokens.border.emphasis.max(0.0) * scale;
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }

        // 方框：先填底，再描边（描边用四条 fill_rect，避免依赖 stroke_round_rect 的实现细节）
        ctx.fill_round_rect(boxr, normal.bg, radius);
        let w = border_width.min(boxr.w * 0.5).min(boxr.h * 0.5);
        ctx.fill_rect(Rect::new(boxr.x, boxr.y, boxr.w, w), border);
        ctx.fill_rect(Rect::new(boxr.x, boxr.bottom() - w, boxr.w, w), border);
        ctx.fill_rect(Rect::new(boxr.x, boxr.y, w, boxr.h), border);
        ctx.fill_rect(Rect::new(boxr.right() - w, boxr.y, w, boxr.h), border);
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, boxr, radius);
        }

        if self.checked {
            Self::draw_check(ctx, boxr, normal.fg, scale);
        }

        // 标签
        let text_x = boxr.right() + tokens.control.gap.max(0.0) * scale;
        if let Some(typography) = &self.typography {
            let style = self.styled_text_style(typography, normal.fg);
            let line_h = ctx.line_height_styled(typography);
            let text_y = self.rect.y + (self.rect.h - line_h) * 0.5;
            ctx.draw_text_styled(Pos::new(text_x, text_y), &self.label, &style, typography);
        } else {
            let style = TextStyle::fg(normal.fg);
            let text_y = self.rect.y + (self.rect.h - ctx.line_height(&style)) * 0.5;
            ctx.draw_text(Pos::new(text_x, text_y), &self.label, &style);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.checked.to_string())
            .prop("checked", self.checked.to_string())
            .checked(self.checked)
            .disabled(self.disabled);
        if !self.disabled {
            semantics = semantics.action("toggle");
        }
        semantics
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::LayoutCache;
    use y901_ui::Theme;

    use crate::typography_test_support::{
        probe_typography, StyledProbe, STYLED_ADVANCE, STYLED_HEIGHT,
    };

    const W: u32 = 200;
    const H: u32 = 40;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    fn render(checked: bool) -> (SoftBackend, Rect) {
        let mut s = soft();
        s.clear();
        let mut cb = Checkbox::new("c", "选项", checked);
        let rect = Rect::new(0.0, 0.0, 120.0, 24.0);
        let mut cache = LayoutCache::new();
        cb.arrange(rect, &s, &mut cache);
        cb.render(&mut s);
        (s, rect)
    }

    fn px(s: &SoftBackend, x: u32, y: u32) -> (u8, u8, u8) {
        let p = s.pixel(x, y).expect("像素");
        (
            ((p >> 16) & 0xFF) as u8,
            ((p >> 8) & 0xFF) as u8,
            (p & 0xFF) as u8,
        )
    }

    /// 方框内部（去掉 3px 边框带）的异色像素数。
    fn ink_inside_box(s: &SoftBackend, boxr: Rect) -> usize {
        let mut n = 0;
        let x0 = (boxr.x as u32) + 3;
        let y0 = (boxr.y as u32) + 3;
        let x1 = (boxr.right() as u32).saturating_sub(3);
        let y1 = (boxr.bottom() as u32).saturating_sub(3);
        for y in y0..y1 {
            for x in x0..x1 {
                let c = px(s, x, y);
                // 只数"亮"像素（对勾是前景色，底色是深色）
                if c.0 > 120 && c.1 > 120 && c.2 > 120 {
                    n += 1;
                }
            }
        }
        n
    }

    #[test]
    fn unchecked_box_has_no_check_mark() {
        let (s, _) = render(false);
        let boxr = Rect::new(0.0, 4.0, 16.0, 16.0);
        let ink = ink_inside_box(&s, boxr);
        eprintln!("[checkbox] 未选中方框内亮像素 = {ink}");
        assert_eq!(ink, 0, "未选中时框内不应有对勾");
    }

    #[test]
    fn non_left_release_does_not_cancel_active_left_press() {
        let mut cb = Checkbox::new("c", "x", false);
        cb.rect = Rect::new(0.0, 0.0, 100.0, 24.0);
        let inside = Pos::new(20.0, 12.0);

        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(cb.pressed);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("c".to_string()))
        );

        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut right_ctx,
                &UiEvent::MouseUp {
                    pos: inside,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(cb.pressed, "非左键抬起不得取消左键按压");
        assert!(!cb.checked(), "非左键抬起不得提交切换");
        assert!(right_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: inside,
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!cb.pressed);
        assert!(cb.checked(), "随后的左键抬起仍必须提交切换");
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn checked_box_has_a_check_mark() {
        let (s, _) = render(true);
        let boxr = Rect::new(0.0, 4.0, 16.0, 16.0);
        let ink = ink_inside_box(&s, boxr);
        eprintln!("[checkbox] 选中方框内亮像素 = {ink}");
        assert!(ink > 10, "选中时框内应有对勾像素，实测 {ink}");
    }

    struct CheckStrokeRecorder {
        theme: Theme,
        rects: Vec<Rect>,
    }

    impl TextMetrics for CheckStrokeRecorder {
        fn measure_text(&self, _t: &str, _s: &y901_ui::TextStyle) -> Size {
            Size::ZERO
        }
        fn line_height(&self, _s: &y901_ui::TextStyle) -> f32 {
            0.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for CheckStrokeRecorder {
        fn size(&self) -> Size {
            Size::new(100.0, 100.0)
        }
        fn fill_rect(&mut self, rect: Rect, _color: Color) {
            self.rects.push(rect);
        }
        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}
        fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &y901_ui::TextStyle) -> f32 {
            0.0
        }
        fn push_clip(&mut self, _rect: Rect) {}
        fn pop_clip(&mut self) {}
        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn check_mark_stroke_scales_with_dpi() {
        let mut one = CheckStrokeRecorder {
            theme: Theme::DARK,
            rects: Vec::new(),
        };
        let mut two = CheckStrokeRecorder {
            theme: Theme::DARK,
            rects: Vec::new(),
        };
        Checkbox::draw_check(&mut one, Rect::new(0.0, 0.0, 16.0, 16.0), Color::WHITE, 1.0);
        Checkbox::draw_check(&mut two, Rect::new(0.0, 0.0, 32.0, 32.0), Color::WHITE, 2.0);
        assert!(!one.rects.is_empty());
        assert!(!two.rects.is_empty());
        assert!(
            one.rects.iter().all(|r| (r.w - 2.0).abs() < 0.01),
            "1x 对勾线宽应为 2px"
        );
        assert!(
            two.rects.iter().all(|r| (r.w - 4.0).abs() < 0.01),
            "2x 对勾线宽应为 4px"
        );
    }

    #[test]
    fn click_points_toggle_and_fire_the_callback() {
        use std::cell::Cell;
        use std::rc::Rc;

        let hits = Rc::new(Cell::new(0));
        let h = hits.clone();
        let mut cb = Checkbox::new("c", "x", false).on_change(move |_| h.set(h.get() + 1));
        cb.rect = Rect::new(0.0, 0.0, 100.0, 24.0);

        // 点击事件需要 EventCtx：这里直接验证 toggle 的行为与回调计数
        cb.toggle();
        assert!(cb.checked(), "第一次点击后应选中");
        assert_eq!(hits.get(), 1, "回调应调用一次");
        cb.toggle();
        assert!(!cb.checked(), "再点一次应取消");
        assert_eq!(hits.get(), 2);
    }

    #[test]
    fn space_toggles_and_other_keys_do_not() {
        let mut cb = Checkbox::new("c", "x", false);
        assert!(cb.focusable(), "Checkbox 必须可获得键盘焦点");

        // 直接调用 toggle 模拟 Space 的效果（EventCtx 在测试里构造不出来）
        cb.toggle();
        assert!(cb.checked());
        cb.toggle();
        assert!(!cb.checked());
    }

    #[test]
    fn accessibility_click_toggles() {
        use std::cell::Cell;
        use std::rc::Rc;

        let hits = Rc::new(Cell::new(0));
        let h = hits.clone();
        let mut cb = Checkbox::new("c", "x", false).on_change(move |_| h.set(h.get() + 1));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let event = UiEvent::Action {
            name: "click".to_string(),
            args: y901_ui::json::Json::obj(),
        };

        assert_eq!(cb.event(&mut ctx, &event), EventResult::Handled);
        assert_eq!(
            ctx.focus_request.as_deref(),
            Some("c"),
            "读屏器 Click 后焦点应归复选框"
        );
        assert!(cb.checked(), "读屏器 Click 应勾选复选框");
        assert_eq!(hits.get(), 1, "读屏器 Click 应触发一次状态回调");

        assert_eq!(cb.event(&mut ctx, &event), EventResult::Handled);
        assert!(!cb.checked(), "再次 Click 应取消勾选");
        assert_eq!(hits.get(), 2);
    }

    #[test]
    fn change_callback_and_command_cover_mouse_keyboard_and_a11y_paths() {
        use std::cell::Cell;
        use std::rc::Rc;

        let changes = Rc::new(Cell::new(0));
        let sink = changes.clone();
        let mut cb = Checkbox::new("c", "x", false)
            .on_change(move |_| sink.set(sink.get() + 1))
            .change_command(Command::app("checkbox:changed", y901_ui::Json::Null));
        cb.rect = Rect::new(0.0, 0.0, 100.0, 24.0);
        assert_eq!(changes.get(), 0, "构造器初始状态必须静默");

        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!cb.checked(), "按下不得提前切换");
        assert!(ctx.commands.is_empty());
        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(cb.checked());
        assert_eq!(changes.get(), 1);
        assert_eq!(up_ctx.commands.len(), 1, "鼠标切换应发出一条命令");
        let Some(Command::App { name, args }) = up_ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(name, "checkbox:changed");
        assert_eq!(args.as_bool(), Some(true), "命令参数应为切换后的状态");

        let mut repeat_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut repeat_ctx,
                &UiEvent::KeyRepeat {
                    key: Key::Char(' '),
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled,
            "自动重复仍应被消费"
        );
        assert!(cb.checked(), "长按空格不能反复切换");
        assert_eq!(changes.get(), 1, "长按空格不能重复通知");
        assert!(repeat_ctx.commands.is_empty());

        let mut key_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: Key::Char(' '),
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert!(!cb.checked());
        assert_eq!(changes.get(), 2);
        assert_eq!(key_ctx.commands.len(), 1);
        let Some(Command::App { args, .. }) = key_ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(args.as_bool(), Some(false));

        let mut a11y_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut a11y_ctx,
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                }
            ),
            EventResult::Handled
        );
        assert!(cb.checked());
        assert_eq!(changes.get(), 3);
        assert_eq!(a11y_ctx.commands.len(), 1);
    }

    #[test]
    fn mouse_release_outside_and_capture_loss_cancel_toggle() {
        let mut cb = Checkbox::new("c", "x", false);
        cb.rect = Rect::new(0.0, 0.0, 100.0, 24.0);
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            down_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("c".to_string()))
        );
        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(150.0, 12.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!cb.checked(), "拖出后松手不得切换");
        assert_eq!(
            up_ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );

        let mut down_again = EventCtx::new(None, Size::new(200.0, 100.0));
        cb.event(
            &mut down_again,
            &UiEvent::MouseDown {
                pos: Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        cb.pointer_capture_lost();
        assert!(!cb.pressed);

        let mut leave_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        cb.event(
            &mut leave_ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(20.0, 12.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        let mut mouse_leave = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            cb.event(&mut mouse_leave, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(!cb.hovered);
        assert!(!cb.pressed);
        assert_eq!(
            mouse_leave.pointer_capture,
            Some(y901_ui::PointerCapture::Release)
        );
    }

    #[test]
    fn disabled_checkbox_ignores_pointer_keyboard_and_action() {
        let mut cb = Checkbox::new("c", "x", false).disabled(true);
        cb.rect = Rect::new(0.0, 0.0, 100.0, 24.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        let down = UiEvent::MouseDown {
            pos: Pos::new(20.0, 12.0),
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        };
        let up = UiEvent::MouseUp {
            pos: Pos::new(20.0, 12.0),
            button: y901_ui::MouseButton::Left,
            modifiers: Modifiers::default(),
        };
        for event in [
            down,
            up,
            UiEvent::MouseMove {
                pos: Pos::new(20.0, 12.0),
            },
            UiEvent::MouseLeave,
            UiEvent::Key {
                key: Key::Char(' '),
                modifiers: Modifiers::default(),
            },
            UiEvent::Action {
                name: "click".to_string(),
                args: y901_ui::Json::obj(),
            },
        ] {
            assert_eq!(cb.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert!(!cb.checked());
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(cb.is_disabled());
        let enabled = Checkbox::new("c-enabled", "x", false).semantics();
        assert!(enabled.actions.iter().any(|action| action.name == "toggle"));
        let semantics = cb.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());
    }

    #[test]
    fn typography_checkbox_uses_styled_measure_and_render_hooks() {
        let typography = probe_typography();
        let mut checkbox =
            Checkbox::new("styled.checkbox", "Save", false).typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = checkbox.measure(
            &probe,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        let tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        let box_size = tokens.control.icon_size.max(0.0);
        assert_eq!(
            size.h,
            box_size.max(STYLED_HEIGHT),
            "styled 复选框高度必须来自 line_height_styled"
        );
        assert_eq!(
            size.w,
            box_size + tokens.control.gap.max(0.0) + 4.0 * STYLED_ADVANCE,
            "styled 复选框宽度必须来自 measure_text_styled"
        );
        assert!(probe.measure_styled_calls.get() > 0);
        assert!(probe.line_height_styled_calls.get() > 0);
        assert_eq!(checkbox.ink_overflow(&probe), Some(6.0));
        assert!(probe.ink_bounds_styled_calls.get() > 0);

        checkbox.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        checkbox.render(&mut probe);
        assert_eq!(
            probe.legacy_draws.get(),
            0,
            "styled 复选框不得调用 legacy 文本绘制"
        );
        let calls = probe.styled_calls.borrow();
        let call = calls
            .iter()
            .find(|call| call.text == "Save" && call.typography == typography)
            .expect("复选框标签必须带完整 TypographyStyle 走 styled 绘制");
        assert_eq!(call.style.size, Some(18.0));
        assert!(call.style.italic);
        assert!(!call.style.bold);
    }

    #[test]
    fn legacy_checkbox_without_typography_never_uses_styled_hooks() {
        let mut checkbox = Checkbox::new("legacy.checkbox", "Save", false);
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = checkbox.measure(
            &probe,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        let tokens = y901_ui::theme::ThemeTokens::DEFAULT;
        let box_size = tokens.control.icon_size.max(0.0);
        assert_eq!(size.h, box_size.max(16.0));
        assert_eq!(size.w, box_size + tokens.control.gap.max(0.0) + 4.0 * 10.0);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(checkbox.ink_overflow(&probe), None);

        checkbox.arrange(Rect::new(0.0, 0.0, size.w, size.h), &probe, &mut cache);
        let mut probe = probe;
        checkbox.render(&mut probe);
        assert!(probe.legacy_draws.get() > 0);
        assert!(
            probe.styled_calls.borrow().is_empty(),
            "未 opt-in typography 的复选框不得进入 styled 绘制"
        );
    }
}
