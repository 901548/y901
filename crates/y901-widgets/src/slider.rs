//! Slider：水平轨道 + 圆形滑块。
//!
//! 交互：点击轨道跳转、按住滑块拖动、方向键微调（默认步进 0.01，`Shift` ×10）、
//! `Home` / `End` 跳到两端、`PageUp` / `PageDown` 按 10% 移动、滚轮按步进调整。
//! 滑块中心允许超出轨道两端半个滑块宽度 —— 这是滑块的常规观感（0 与 1 位置更易命中）。

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Axis, Constraints, EventCtx, EventResult, Key, Rect, RenderCtx, Role, Semantics, Size, State,
    TextMetrics, UiEvent, Widget,
};

/// 把任意输入收敛到 `0..=1`，**非法值（NaN / ±∞）归 0**。
///
/// 为什么不能只用 `clamp`：`f32::clamp` 对 NaN 返回 NaN（IEEE 语义），
/// 于是 NaN 会一路流进布局与提交，最后变成整帧不可见的黑屏。
fn sane(v: f32) -> f32 {
    if v.is_nan() {
        // NaN 没有"大小"可言，只能退回 0
        0.0
    } else {
        // ±∞ 本身有方向，clamp 会正确归到 0 或 1
        v.clamp(0.0, 1.0)
    }
}

/// 默认步进（与无障碍 `value_step` 同源）。
const DEFAULT_STEP: f32 = 0.01;
/// 翻页键每次移动的比例。
const PAGE_STEP: f32 = 0.1;
/// 轨道厚度（来自 `spacing.xs`，按 DPI 缩放）。
fn track_h(tokens: ThemeTokens, scale: f32) -> f32 {
    tokens.spacing.xs.max(0.0) * scale.max(0.0)
}

/// 滑块边长（来自 `control.icon_size`，按 DPI 缩放）。
fn thumb_size(tokens: ThemeTokens, scale: f32) -> f32 {
    tokens.control.icon_size.max(0.0) * scale.max(0.0)
}

/// 滑块命中半径：**随滑块变大，但固定容差 2px 不变**。
fn hit_r(tokens: ThemeTokens, scale: f32) -> f32 {
    thumb_size(tokens, scale) * 0.5 + 2.0
}

/// 水平滑块。
pub struct Slider {
    /// 无障碍名称（读屏器念它）。空 = 不提供名称。
    label: String,
    id: String,
    value: f32,
    disabled: bool,
    /// 方向键 / 滚轮的单步比例。
    step: f32,
    on_change: Option<Box<dyn Fn(f32)>>,
    /// 用户输入改变值时发出的命令（args = {"value": f32 as f64}）。
    change_command: Option<y901_ui::Command>,
    rect: Rect,
    focused: bool,
    focus_visible: bool,
    hovered: bool,
    dragging: bool,
    item: y901_ui::FlexItem,
}

impl Slider {
    /// 创建滑块。`value` 会被 clamp 到 `0..=1`。
    pub fn new(id: impl Into<String>, value: f32) -> Self {
        Self {
            label: String::new(),
            id: id.into(),
            // clamp 对 NaN 返回 NaN（IEEE 语义），必须先排查非法值
            value: sane(value),
            disabled: false,
            step: DEFAULT_STEP,
            on_change: None,
            change_command: None,
            rect: Rect::ZERO,
            focused: false,
            focus_visible: false,
            hovered: false,
            dragging: false,
            item: y901_ui::FlexItem::default(),
        }
    }

    /// 无障碍名称（读屏器念的名字）。见 `Switch::label` 的说明。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = text.into();
        self
    }

    /// 方向键与滚轮的单步比例（默认 `0.01`，会被收敛到 `0..=1`）。
    ///
    /// `Shift` 组合键按 `step × 10` 计算；`PageUp` / `PageDown` 始终按 10% 移动。
    pub fn step(mut self, step: f32) -> Self {
        if step.is_finite() && step > 0.0 {
            self.step = step.min(1.0);
        }
        self
    }

    /// 值变化回调。
    pub fn on_change(mut self, f: impl Fn(f32) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 设置用户交互改变值后的命令：`args = {"value": <f32 as f64>}`。
    ///
    /// 鼠标按下/拖动、滚轮、键盘与无障碍动作都会触发；同值或被 clamp 到
    /// 当前值时不发。程序侧 [`Slider::set_value`] 不会发命令。
    pub fn change_command(mut self, cmd: y901_ui::Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 设置在 Flex 中的尺寸约束。
    pub fn flex_item(mut self, item: y901_ui::FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 当前值（0..=1）。
    pub fn value(&self) -> f32 {
        self.value
    }

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    ///
    /// 程序侧 [`Slider::set_value`] 仍可更新值，便于应用同步外部状态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置值（clamp + 触发回调，仅当真的变化）。
    pub fn set_value(&mut self, v: f32) {
        let v = sane(v);
        if (v - self.value).abs() > f32::EPSILON {
            self.value = v;
            if let Some(cb) = self.on_change.as_ref() {
                cb(v);
            }
        }
    }

    /// 按比例移动；返回 true = 值真的变了。
    fn nudge(&mut self, ctx: &mut EventCtx, dir: f32, fast: bool) -> bool {
        let delta = self.step * if fast { 10.0 } else { 1.0 } * dir;
        self.set_value_from_input(ctx, self.value + delta)
    }

    /// 跳到指定比例；返回 true = 值真的变了。
    fn jump_to(&mut self, ctx: &mut EventCtx, value: f32) -> bool {
        self.set_value_from_input(ctx, value)
    }

    /// 用户输入共用的改值出口；只在值真的变化时发命令。
    fn set_value_from_input(&mut self, ctx: &mut EventCtx, value: f32) -> bool {
        let before = self.value;
        self.set_value(value);
        let changed = (self.value - before).abs() > f32::EPSILON;
        if changed {
            self.emit_change_command(ctx);
        }
        changed
    }

    /// 发送当前值；没有配置命令时是空操作。
    fn emit_change_command(&self, ctx: &mut EventCtx) {
        let Some(cmd) = self.change_command.as_ref() else {
            return;
        };
        let args = y901_ui::json::Json::obj().set("value", self.value as f64);
        ctx.emit_command(crate::command_with_args(cmd, args));
    }

    /// 轨道矩形（水平铺满、垂直居中）。
    fn track(&self, tokens: ThemeTokens, scale: f32) -> Rect {
        let h = track_h(tokens, scale).min(self.rect.h).max(0.0);
        Rect::new(
            self.rect.x,
            self.rect.y + (self.rect.h - h) * 0.5,
            self.rect.w.max(0.0),
            h,
        )
    }

    /// 滑块中心 x。
    fn thumb_center_x(&self, _scale: f32) -> f32 {
        // 滑块中心只取决于 rect 与 value（均为物理像素）——
        // 保留参数为了让三个方法链同一形状，避免调用方记得何处要传何处不用。
        self.rect.x + self.rect.w * self.value
    }

    /// 滑块矩形（正方形，垂直居中）。
    fn thumb(&self, tokens: ThemeTokens, scale: f32) -> Rect {
        let cx = self.thumb_center_x(scale);
        let t = thumb_size(tokens, scale);
        Rect::new(cx - t * 0.5, self.rect.y + (self.rect.h - t) * 0.5, t, t)
    }

    /// 把屏幕 x 换算成值（clamp 到 0..=1）。
    fn value_at(&self, x: f32, _scale: f32) -> f32 {
        if self.rect.w <= 0.0 {
            return self.value;
        }
        ((x - self.rect.x) / self.rect.w).clamp(0.0, 1.0)
    }

    /// 指针是否命中滑块。
    ///
    /// 目前只在测试里用：鼠标按下时整个矩形都算命中（点轨道也要跳转），
    /// 但"点滑块只跟随拖拽、点轨道直接跳"这种更细的手感分支需要它。
    // 测试 API：仅 slider 单元测试调用，作为“命中判定语义”的可执行文档。
    // 归类：内部实现 —— `hits_thumb` 已被等价逻辑取代，保留作对照
    #[allow(dead_code)] // 预留 API：当前未接线，留作未来拆分/扩展使用
    fn hits_thumb(&self, x: f32, y: f32, tokens: ThemeTokens, scale: f32) -> bool {
        let t = self.thumb(tokens, scale);
        // **固定容差 2.0 由 `hit_r` 承担**（输入精度补偿），
        // 半径随滑块 token 与 scale 变化。
        // 水平方向的 `±t.h*0.5`已由 `hit_r` 的 `thumb_size*0.5` 覆盖，所以水平也用它。
        let r = hit_r(tokens, scale);
        x >= t.x - 2.0 && x <= t.right() + 2.0 && (y - (t.y + t.h * 0.5)).abs() <= r
    }
}

/// Slider 跨整树重建时保留的活动拖拽状态。
///
/// 指针捕获由 `UiTree` 按稳定 id 迁移；只有拖拽位同时保留，重建后的滑杆
/// 才能继续把移动换算成数值并在松手时释放捕获。
struct SliderState {
    dragging: bool,
}

impl Widget for Slider {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"滑杆" + 当前值 + 范围。配色仍走 button 槽（见 `Theme::slot`）。
        Role::SLIDER
    }

    fn focusable(&self) -> bool {
        !self.disabled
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
        let tokens = m.theme_tokens();
        let scale = m.scale();
        let h = thumb_size(tokens, scale).max(tokens.control.height.max(0.0) * scale.max(0.0));
        c.constrain(Size::new(c.max.w, h))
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

    fn flex(&self) -> y901_ui::FlexItem {
        self.item
    }

    fn pointer_capture_lost(&mut self) {
        self.dragging = false;
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(SliderState {
            dragging: self.dragging,
        }))
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        let Ok(state) = state.downcast::<SliderState>() else {
            return;
        };
        self.dragging = state.dragging;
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
            } => {
                if !self.rect.contains(*pos) {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                self.hovered = true;
                // 点在滑块上 → 拖动模式；点在轨道上 → 直接跳转并进入拖动
                // （跳转后再拖是滑块的常见手感，用户不必再按一次）
                self.dragging = true;
                ctx.set_pointer_capture(self.id.clone());
                self.set_value_from_input(ctx, self.value_at(pos.x, ctx.scale()));
                // **值变了就要重绘**：`EventResult::Handled < Redraw`，
                // 只回 `Handled` 时框架不会标脏 —— 点击后滑块停在旧位置，
                // 要等下一次无关事件才跳过去。
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                if self.dragging {
                    self.set_value_from_input(ctx, self.value_at(pos.x, ctx.scale()));
                    return EventResult::Redraw;
                }
                let hovered = self.rect.contains(*pos);
                if hovered == self.hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                if self.hovered {
                    self.hovered = false;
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
                if self.dragging {
                    self.dragging = false;
                    ctx.release_pointer_capture();
                    self.hovered = self.rect.contains(*pos);
                    return EventResult::Redraw;
                }
                let hovered = self.rect.contains(*pos);
                if hovered == self.hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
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
            UiEvent::Wheel { delta, pos, mods } => {
                if !self.rect.contains(*pos) || *delta == 0.0 || mods.ctrl || mods.alt {
                    return EventResult::Ignored;
                }
                let dir = if *delta > 0.0 { 1.0 } else { -1.0 };
                if self.nudge(ctx, dir, mods.shift) {
                    EventResult::Redraw
                } else {
                    // 已到 0 / 1 仍消费滚轮，避免滑杆上的滚动突然传给页面。
                    EventResult::Handled
                }
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if modifiers.ctrl || modifiers.alt {
                    return EventResult::Ignored;
                }
                let changed = match key {
                    Key::Left | Key::Down => self.nudge(ctx, -1.0, modifiers.shift),
                    Key::Right | Key::Up => self.nudge(ctx, 1.0, modifiers.shift),
                    Key::Home => self.jump_to(ctx, 0.0),
                    Key::End => self.jump_to(ctx, 1.0),
                    Key::PageDown => self.jump_to(ctx, self.value - PAGE_STEP),
                    Key::PageUp => self.jump_to(ctx, self.value + PAGE_STEP),
                    _ => return EventResult::Ignored,
                };
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "set_value" => {
                let Some(value) = args.get("value").and_then(|v| v.as_f64()) else {
                    return EventResult::Ignored;
                };
                if !value.is_finite() {
                    return EventResult::Ignored;
                }
                ctx.request_focus(self.id.clone());
                if self.set_value_from_input(ctx, value as f32) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            UiEvent::Action { name, args } if name == "click" => {
                // 读屏器默认激活只负责把焦点移到滑杆；值由方向键/标准增减动作调整。
                ctx.request_focus(self.id.clone());
                EventResult::Handled
            }
            UiEvent::Action { name, args } if name == "step" => {
                let dir = match args.get("delta") {
                    Some(value) => {
                        let Some(delta) = value.as_f64().filter(|delta| delta.is_finite()) else {
                            return EventResult::Ignored;
                        };
                        delta as f32
                    }
                    None => 1.0,
                };
                ctx.request_focus(self.id.clone());
                if self.nudge(ctx, dir, false) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let tokens = *ctx.theme().tokens();
        let scale = ctx.scale().max(0.0);
        let visual_state = if self.disabled {
            State::Disabled
        } else if self.dragging {
            State::Pressed
        } else if self.focused {
            State::Focused
        } else if self.hovered {
            State::Hovered
        } else {
            State::Normal
        };
        let normal = ctx.theme().style(Role::BUTTON, visual_state);
        let accent = ctx.theme().style(Role::BUTTON, State::Selected);
        let track = self.track(tokens, scale);
        if track.w <= 0.0 || track.h <= 0.0 {
            return;
        }
        if self.disabled {
            ctx.push_opacity(tokens.disabled_alpha());
        }
        let track_radius = (tokens.radius.sm.max(0.0) * scale).min(track.h * 0.5);

        // 轨道
        ctx.fill_round_rect(track, normal.bg, track_radius);
        // 已填充部分（从左侧到滑块中心）
        let filled = (self.thumb_center_x(scale) - track.x).clamp(0.0, track.w);
        if filled > 0.0 {
            ctx.fill_round_rect(
                Rect::new(track.x, track.y, filled, track.h),
                if self.disabled { normal.fg } else { accent.bg },
                track_radius,
            );
        }

        // 滑块：外圈边框 + 内圆，焦点时边框用焦点色。
        let thumb = self.thumb(tokens, scale);
        let border = if self.disabled || matches!(visual_state, State::Focused | State::Pressed) {
            normal.fg
        } else {
            accent.bg
        };
        let thumb_radius = (tokens.radius.lg.max(0.0) * scale).min(thumb.w.min(thumb.h) * 0.5);
        ctx.fill_round_rect(thumb, border, thumb_radius);
        let inset = tokens.border.emphasis.max(0.0) * scale;
        let inner_w = (thumb.w - inset * 2.0).max(0.0);
        let inner_h = (thumb.h - inset * 2.0).max(0.0);
        if inner_w > 0.0 && inner_h > 0.0 {
            let inner = Rect::new(thumb.x + inset, thumb.y + inset, inner_w, inner_h);
            ctx.fill_round_rect(inner, normal.bg, (thumb_radius - inset).max(0.0));
        }
        if self.focused && self.focus_visible && !self.disabled {
            crate::style::paint_focus_ring(ctx, self.rect, tokens.radius.md.max(0.0) * scale);
        }
        if self.disabled {
            ctx.pop_opacity();
        }
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            // 不再把内部 id 拼进名字（见 `Switch::label` 的说明）。
            .label(self.label.clone())
            .value(format!("{:.2}", self.value))
            .orientation(Axis::Horizontal)
            .prop("value", format!("{:.2}", self.value))
            // 滑杆的 value 是 0..=1 的比例，范围固定；步进必须与键盘/滚轮同源。
            .value_range(0.0, 1.0)
            .value_step(self.step as f64)
            .disabled(self.disabled);
        if !self.disabled {
            // AccessKit 的 Increment/Decrement 回派成 `step(delta=±1)`；
            // `value_step` 告诉读屏器"一步"实际是多少。
            semantics = semantics
                .action("click")
                .action_spec("set_value", y901_ui::InputKind::Number)
                .action_spec_named("step", y901_ui::InputKind::Number, "delta");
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
    use y901_ui::{Color, Modifiers, Pos, TextStyle, Theme};

    const W: u32 = 200;
    const H: u32 = 40;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    fn render(value: f32) -> (SoftBackend, Slider) {
        let mut s = soft();
        s.clear();
        let mut sl = Slider::new("s", value);
        let mut cache = LayoutCache::new();
        sl.arrange(Rect::new(10.0, 10.0, 100.0, 20.0), &s, &mut cache);
        sl.render(&mut s);
        (s, sl)
    }

    /// 找到"最亮的一列"，返回其中心 x（滑块是画面中最亮的块）。
    fn brightest_column(s: &SoftBackend) -> (u32, u8) {
        let mut best = (0u32, 0u8);
        for x in 0..W {
            let mut sum = 0u32;
            for y in 0..H {
                let p = s.pixel(x, y).expect("像素");
                let r = (p >> 16) & 0xFF;
                let g = (p >> 8) & 0xFF;
                let b = p & 0xFF;
                sum += (r + g + b) / 3;
            }
            let avg = (sum / H) as u8;
            if avg > best.1 {
                best = (x, avg);
            }
        }
        best
    }

    #[test]
    fn thumb_center_tracks_the_value() {
        for (value, want_x) in [(0.0_f32, 10.0_f32), (0.5, 60.0), (1.0, 110.0)] {
            let (s, sl) = render(value);
            let (bx, _) = brightest_column(&s);
            eprintln!(
                "[slider] value={value} 最亮列 = {bx}，滑块中心应为 {want_x}（实测中心 {:.1}）",
                sl.thumb_center_x(1.0)
            );
            assert!(
                (sl.thumb_center_x(1.0) - want_x).abs() < 0.5,
                "value={value} 时滑块中心应为 {want_x}"
            );
            assert!(
                (bx as f32 - want_x).abs() <= 3.0,
                "value={value} 时画面最亮列应接近 {want_x}，实际 {bx}"
            );
        }
    }

    #[test]
    fn click_maps_position_to_value() {
        let mut sl = Slider::new("s", 0.0);
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        // 75% 处
        let v = sl.value_at(75.0, 1.0);
        assert!((v - 0.75).abs() < 1e-4, "75% 位置应映射到 0.75，实际 {v}");
        assert_eq!(sl.value_at(-10.0, 1.0), 0.0, "左侧越界应 clamp 到 0");
        assert_eq!(sl.value_at(200.0, 1.0), 1.0, "右侧越界应 clamp 到 1");
    }

    #[test]
    fn flex_item_defaults_to_auto_and_round_trips() {
        use y901_ui::{Dimension, FlexItem};

        let default = Slider::new("s", 0.5);
        assert_eq!(Widget::flex(&default), FlexItem::default());
        assert_eq!(Widget::flex(&default).width, Dimension::Auto);
        assert_eq!(Widget::flex(&default).height, Dimension::Auto);

        let item = FlexItem::fixed(120.0, 24.0);
        let slider = Slider::new("s", 0.5).flex_item(item);
        assert_eq!(Widget::flex(&slider), item);
    }

    fn assert_slider_command(ctx: &EventCtx, expected: f64) {
        assert_eq!(ctx.commands.len(), 1, "一次用户事件最多发一条命令");
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.first() else {
            panic!("应发出应用级命令");
        };
        assert_eq!(name, "slider:changed");
        let value = args
            .get("value")
            .and_then(|value| value.as_f64())
            .expect("命令参数应带 value");
        assert!(
            (value - expected).abs() < 1e-6,
            "命令值应为 {expected}，实际 {value}"
        );
    }

    #[test]
    fn pointer_input_emits_change_command_once_per_event() {
        use y901_ui::MouseButton;

        let mut sl = Slider::new("s", 0.0).change_command(y901_ui::Command::app(
            "slider:changed",
            y901_ui::json::Json::Null,
        ));
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);

        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(75.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.75).abs() < 1e-6);
        assert_slider_command(&down_ctx, sl.value() as f64);

        let mut drag_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut drag_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(25.0, 10.0),
                }
            ),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.25).abs() < 1e-6);
        assert_slider_command(&drag_ctx, sl.value() as f64);
    }

    #[test]
    fn state_roundtrip_continues_active_drag_and_releases_capture() {
        use y901_ui::{MouseButton, PointerCapture};

        let mut source = Slider::new("s", 0.25);
        source.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            source.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(25.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(source.dragging);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(PointerCapture::Capture("s".to_string()))
        );
        let state = source.save_state().expect("slider state");

        let mut restored = Slider::new("s", 0.9);
        restored.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        restored.restore_state(state);
        assert!(restored.dragging, "活动拖拽必须随快照迁移");

        let mut move_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            restored.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(75.0, 10.0),
                }
            ),
            EventResult::Redraw
        );
        assert!((restored.value() - 0.75).abs() < 1e-6);

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            restored.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(75.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(!restored.dragging);
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));
    }

    #[test]
    fn pointer_press_drag_release_manage_capture_and_hover() {
        use y901_ui::{MouseButton, PointerCapture};

        let mut sl = Slider::new("s", 0.25);
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);

        let mut hover_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut hover_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(50.0, 10.0),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(
            sl.event(
                &mut hover_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(50.0, 10.0),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            sl.event(&mut hover_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(
            sl.event(&mut hover_ctx, &UiEvent::MouseLeave),
            EventResult::Ignored
        );

        let mut right_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut right_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(25.0, 10.0),
                    button: MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored,
            "右键不得拖动滑杆"
        );
        assert!(
            right_ctx.pointer_capture.is_none(),
            "未激活按压不得捕获指针"
        );
        assert!((sl.value() - 0.25).abs() < 1e-6);

        let mut down_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(25.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.25).abs() < 1e-6);
        assert_eq!(
            down_ctx.pointer_capture,
            Some(PointerCapture::Capture("s".to_string()))
        );
        assert_eq!(down_ctx.focus_request.as_deref(), Some("s"));

        let mut drag_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut drag_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(150.0, 50.0),
                }
            ),
            EventResult::Redraw
        );
        assert!(
            (sl.value() - 1.0).abs() < 1e-6,
            "捕获期间越界拖动仍应夹紧更新"
        );

        let mut leave_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        let _ = sl.event(&mut leave_ctx, &UiEvent::MouseLeave);
        let mut back_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut back_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(50.0, 10.0),
                }
            ),
            EventResult::Redraw,
            "MouseLeave 不得取消已捕获的拖动"
        );
        assert!((sl.value() - 0.5).abs() < 1e-6);

        let mut wrong_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut wrong_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(50.0, 10.0),
                    button: MouseButton::Right,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert!(sl.dragging, "非左键抬起不得结束左键滑块拖拽");
        assert!(
            wrong_ctx.pointer_capture.is_none(),
            "被忽略的抬起不得释放捕获"
        );
        assert!((sl.value() - 0.5).abs() < 1e-6);

        let mut up_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(50.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));

        let mut after_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut after_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(150.0, 10.0),
                }
            ),
            EventResult::Redraw,
            "松开后移动只更新 hover，不得继续改值"
        );
        assert!((sl.value() - 0.5).abs() < 1e-6);

        assert_eq!(
            sl.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        sl.pointer_capture_lost();
        let mut cancelled_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut cancelled_ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(150.0, 10.0),
                }
            ),
            EventResult::Redraw,
            "指针捕获丢失后移动应回到 hover 分支"
        );
        assert!(
            (sl.value() - 0.2).abs() < 1e-6,
            "捕获丢失后不得继续拖动改值"
        );
    }

    #[test]
    fn disabled_slider_ignores_pointer_keyboard_wheel_and_actions() {
        let mut sl = Slider::new("s", 0.4).disabled(true);
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        assert_eq!(
            sl.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(80.0, 10.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            sl.event(
                &mut ctx,
                &UiEvent::MouseMove {
                    pos: Pos::new(90.0, 10.0),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            sl.event(&mut ctx, &key(Key::Right, false, false)),
            EventResult::Ignored
        );
        assert_eq!(
            sl.event(
                &mut ctx,
                &UiEvent::Wheel {
                    delta: 120.0,
                    pos: Pos::new(20.0, 10.0),
                    mods: Modifiers::default(),
                }
            ),
            EventResult::Ignored
        );
        assert_eq!(
            sl.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "step".to_string(),
                    args: y901_ui::json::Json::obj().set("delta", 1.0),
                }
            ),
            EventResult::Ignored
        );
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!((sl.value() - 0.4).abs() < 1e-6);
        let semantics = sl.semantics();
        assert!(semantics.disabled);
        assert!(semantics.actions.is_empty());
    }

    #[test]
    fn keyboard_change_emits_change_command_once() {
        let mut sl = Slider::new("s", 0.5).change_command(y901_ui::Command::app(
            "slider:changed",
            y901_ui::json::Json::Null,
        ));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        assert_eq!(
            sl.event(&mut ctx, &key(Key::Right, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.51).abs() < 1e-6);
        assert_slider_command(&ctx, sl.value() as f64);
    }

    #[test]
    fn same_value_and_programmatic_set_do_not_emit_change_command() {
        let mut sl = Slider::new("s", 1.0).change_command(y901_ui::Command::app(
            "slider:changed",
            y901_ui::json::Json::Null,
        ));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(&mut ctx, &key(Key::End, false, false)),
            EventResult::Handled
        );
        assert_eq!(sl.value(), 1.0);
        assert!(ctx.commands.is_empty(), "同值输入不能发命令");

        let mut a11y_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut a11y_ctx,
                &UiEvent::Action {
                    name: "set_value".to_string(),
                    args: y901_ui::json::Json::obj().set("value", 1.0),
                }
            ),
            EventResult::Handled
        );
        assert!(a11y_ctx.commands.is_empty(), "同值无障碍动作不能发命令");

        let mut programmatic = Slider::new("s", 0.2).change_command(y901_ui::Command::app(
            "slider:changed",
            y901_ui::json::Json::Null,
        ));
        let programmatic_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        programmatic.set_value(0.75);
        assert!((programmatic.value() - 0.75).abs() < 1e-6);
        assert!(
            programmatic_ctx.commands.is_empty(),
            "程序侧 set_value 不能发命令"
        );
    }

    #[test]
    fn a11y_set_value_emits_change_command() {
        let mut sl = Slider::new("s", 0.2).change_command(y901_ui::Command::app(
            "slider:changed",
            y901_ui::json::Json::Null,
        ));
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        assert_eq!(
            sl.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "set_value".to_string(),
                    args: y901_ui::json::Json::obj().set("value", 0.75),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("s"));
        assert!((sl.value() - 0.75).abs() < 1e-6);
        assert_slider_command(&ctx, sl.value() as f64);
    }

    #[test]
    fn slider_without_change_command_keeps_event_behavior() {
        use y901_ui::MouseButton;

        let mut sl = Slider::new("s", 0.5);
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(&mut ctx, &key(Key::Right, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.51).abs() < 1e-6);
        assert!(ctx.commands.is_empty());

        let mut pointer_ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        assert_eq!(
            sl.event(
                &mut pointer_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(25.0, 10.0),
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.25).abs() < 1e-6);
        assert!(pointer_ctx.commands.is_empty());
    }

    #[test]
    fn value_setter_clamps_and_notifies_once_per_change() {
        use std::cell::Cell;
        use std::rc::Rc;
        let hits = Rc::new(Cell::new(0));
        let h = hits.clone();
        let mut sl = Slider::new("s", 0.2).on_change(move |_| h.set(h.get() + 1));

        sl.set_value(0.5);
        assert!((sl.value() - 0.5).abs() < 1e-6);
        assert_eq!(hits.get(), 1);

        sl.set_value(0.5); // 同值 → 不回调
        assert_eq!(hits.get(), 1, "值未变化时不应触发回调");

        sl.set_value(2.0); // clamp 到 1.0 → 算一次变化
        assert_eq!(sl.value(), 1.0);
        assert_eq!(hits.get(), 2);

        sl.set_value(-1.0);
        assert_eq!(sl.value(), 0.0);
        assert_eq!(hits.get(), 3);
    }

    #[test]
    fn a11y_set_value_updates_the_slider() {
        let mut sl = Slider::new("s", 0.2);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        let event = UiEvent::Action {
            name: "set_value".to_string(),
            args: y901_ui::json::Json::obj().set("value", 0.75),
        };

        assert_eq!(sl.event(&mut ctx, &event), EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("s"));
        assert!((sl.value() - 0.75).abs() < 1e-6);
    }

    #[test]
    fn a11y_set_value_clamps_out_of_range_input() {
        let mut sl = Slider::new("s", 0.2);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        for (value, expected) in [(1.75, 1.0), (-0.5, 0.0)] {
            let event = UiEvent::Action {
                name: "set_value".to_string(),
                args: y901_ui::json::Json::obj().set("value", value),
            };
            assert_eq!(sl.event(&mut ctx, &event), EventResult::Redraw);
            assert!((sl.value() - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn a11y_set_value_without_number_is_ignored() {
        let mut sl = Slider::new("s", 0.4);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        let missing = UiEvent::Action {
            name: "set_value".to_string(),
            args: y901_ui::json::Json::obj(),
        };
        let wrong_type = UiEvent::Action {
            name: "set_value".to_string(),
            args: y901_ui::json::Json::obj().set("value", "0.9"),
        };

        assert_eq!(sl.event(&mut ctx, &missing), EventResult::Ignored);
        assert_eq!(sl.event(&mut ctx, &wrong_type), EventResult::Ignored);
        assert!(ctx.focus_request.is_none());
        assert!((sl.value() - 0.4).abs() < 1e-6);
    }

    #[test]
    fn a11y_set_value_rejects_non_finite_numbers() {
        let mut sl = Slider::new("s", 0.4);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let event = UiEvent::Action {
                name: "set_value".to_string(),
                args: y901_ui::json::Json::obj().set("value", value),
            };
            assert_eq!(
                sl.event(&mut ctx, &event),
                EventResult::Ignored,
                "非有限值不能改变滑杆"
            );
            assert!((sl.value() - 0.4).abs() < 1e-6);
        }
        assert!(ctx.focus_request.is_none());
    }

    #[test]
    fn a11y_step_moves_by_declared_step_and_clamps() {
        let mut sl = Slider::new("s", 0.5).step(0.1);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        let increment = UiEvent::Action {
            name: "step".to_string(),
            args: y901_ui::json::Json::obj().set("delta", 1.0),
        };
        let decrement = UiEvent::Action {
            name: "step".to_string(),
            args: y901_ui::json::Json::obj().set("delta", -1.0),
        };

        assert_eq!(sl.event(&mut ctx, &increment), EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("s"));
        assert!((sl.value() - 0.6).abs() < 1e-6);
        assert_eq!(sl.event(&mut ctx, &decrement), EventResult::Redraw);
        assert!((sl.value() - 0.5).abs() < 1e-6);

        sl.set_value(1.0);
        assert_eq!(
            sl.event(&mut ctx, &increment),
            EventResult::Handled,
            "到顶后仍消费动作，但不再变化"
        );
        assert_eq!(sl.value(), 1.0);
    }

    #[test]
    fn a11y_step_rejects_invalid_deltas() {
        let mut sl = Slider::new("s", 0.4).step(0.1);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        for args in [
            y901_ui::json::Json::obj().set("delta", f64::NAN),
            y901_ui::json::Json::obj().set("delta", f64::INFINITY),
            y901_ui::json::Json::obj().set("delta", "one"),
        ] {
            assert_eq!(
                sl.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "step".to_string(),
                        args,
                    }
                ),
                EventResult::Ignored,
                "非法 delta 必须被拒绝"
            );
            assert!((sl.value() - 0.4).abs() < 1e-6);
        }
        assert!(ctx.focus_request.is_none());
    }

    #[test]
    fn click_action_focuses_the_slider() {
        use y901_ui::{Json, UiTree};

        let mut tree = UiTree::new(Box::new(Slider::new("volume", 0.4)));
        let metrics = soft();
        tree.layout(Size::new(200.0, 40.0), &metrics);

        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::Null,
        };
        assert_eq!(tree.dispatch_to("volume", &click), EventResult::Handled);
        assert_eq!(tree.focus(), Some("volume"));
    }

    #[test]
    fn thumb_hit_test_covers_the_knob() {
        let mut sl = Slider::new("s", 0.5);
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        let cx = sl.thumb_center_x(1.0);
        assert!(
            sl.hits_thumb(cx, 10.0, ThemeTokens::DEFAULT, 1.0),
            "滑块中心应命中"
        );
        assert!(
            sl.hits_thumb(cx + 6.0, 10.0, ThemeTokens::DEFAULT, 1.0),
            "滑块右缘附近应命中"
        );
        assert!(
            !sl.hits_thumb(cx + 40.0, 10.0, ThemeTokens::DEFAULT, 1.0),
            "远离滑块不应命中"
        );
    }

    fn key(k: Key, shift: bool, ctrl: bool) -> UiEvent {
        UiEvent::Key {
            key: k,
            modifiers: Modifiers {
                shift,
                ctrl,
                ..Default::default()
            },
        }
    }

    fn wheel(delta: f32, pos: Pos, shift: bool, ctrl: bool) -> UiEvent {
        UiEvent::Wheel {
            delta,
            pos,
            mods: Modifiers {
                shift,
                ctrl,
                ..Default::default()
            },
        }
    }

    #[test]
    fn keyboard_steps_home_end_page_and_shift() {
        let mut sl = Slider::new("s", 0.5);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));

        assert_eq!(
            sl.event(&mut ctx, &key(Key::Right, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.51).abs() < 1e-6);
        assert_eq!(
            sl.event(&mut ctx, &key(Key::Right, true, false)),
            EventResult::Redraw
        );
        assert!(
            (sl.value() - 0.61).abs() < 1e-6,
            "Shift+→ 应按 step × 10 移动"
        );
        assert_eq!(
            sl.event(&mut ctx, &key(Key::Down, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.60).abs() < 1e-6, "↓ 与 ← 等价");
        assert_eq!(
            sl.event(
                &mut ctx,
                &UiEvent::KeyRepeat {
                    key: Key::Up,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw,
            "长按方向键应继续步进"
        );
        assert!((sl.value() - 0.61).abs() < 1e-6);

        // Ctrl/Alt 是应用级快捷键，滑杆不能截胡。
        assert_eq!(
            sl.event(&mut ctx, &key(Key::Left, false, true)),
            EventResult::Ignored
        );
        assert!((sl.value() - 0.61).abs() < 1e-6);

        assert_eq!(
            sl.event(&mut ctx, &key(Key::Home, false, false)),
            EventResult::Redraw
        );
        assert_eq!(sl.value(), 0.0);
        assert_eq!(
            sl.event(&mut ctx, &key(Key::Left, false, false)),
            EventResult::Handled,
            "已在 0 时仍消费方向键，避免焦点漂移"
        );

        assert_eq!(
            sl.event(&mut ctx, &key(Key::End, false, false)),
            EventResult::Redraw
        );
        assert_eq!(sl.value(), 1.0);
        assert_eq!(
            sl.event(&mut ctx, &key(Key::PageDown, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.9).abs() < 1e-6, "PageDown 应移动 10%");
        assert_eq!(
            sl.event(&mut ctx, &key(Key::PageUp, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 1.0).abs() < 1e-6);
        assert_eq!(
            sl.event(&mut ctx, &key(Key::PageUp, false, false)),
            EventResult::Handled
        );
    }

    #[test]
    fn wheel_steps_with_shift_and_consumes_boundary() {
        use std::cell::Cell;
        use std::rc::Rc;

        let calls = Rc::new(Cell::new(0usize));
        let counter = calls.clone();
        let mut sl = Slider::new("s", 0.5).on_change(move |_| counter.set(counter.get() + 1));
        sl.rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 40.0));
        let inside = Pos::new(50.0, 10.0);

        assert_eq!(
            sl.event(&mut ctx, &wheel(120.0, inside, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.51).abs() < 1e-6);
        assert_eq!(calls.get(), 1);

        assert_eq!(
            sl.event(&mut ctx, &wheel(120.0, inside, true, false)),
            EventResult::Redraw
        );
        assert!(
            (sl.value() - 0.61).abs() < 1e-6,
            "Shift+滚轮应与 Shift+方向键一致"
        );
        assert_eq!(calls.get(), 2);

        assert_eq!(
            sl.event(&mut ctx, &wheel(-120.0, inside, false, false)),
            EventResult::Redraw
        );
        assert!((sl.value() - 0.60).abs() < 1e-6);
        assert_eq!(calls.get(), 3);

        sl.set_value(1.0);
        assert_eq!(calls.get(), 4);
        assert_eq!(
            sl.event(&mut ctx, &wheel(120.0, inside, false, false)),
            EventResult::Handled,
            "已到 1 仍消费滚轮，不能穿透给页面"
        );
        assert_eq!(calls.get(), 4, "边界滚动不算值变化");

        assert_eq!(
            sl.event(&mut ctx, &wheel(120.0, Pos::new(150.0, 10.0), false, false)),
            EventResult::Ignored,
            "控件外的滚轮必须放行"
        );
        assert_eq!(
            sl.event(&mut ctx, &wheel(0.0, inside, false, false)),
            EventResult::Ignored,
            "零增量不是用户滚动"
        );
        assert_eq!(
            sl.event(&mut ctx, &wheel(120.0, inside, false, true)),
            EventResult::Ignored,
            "Ctrl+滚轮属于应用级缩放，滑杆不能截胡"
        );
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn default_step_and_semantics_stay_in_sync() {
        let sl = Slider::new("s", 0.5);
        assert_eq!(
            sl.semantics().orientation,
            Some(Axis::Horizontal),
            "水平滑杆必须导出方向"
        );
        assert!(
            sl.semantics().actions.iter().any(|a| a.name == "click"),
            "默认激活需要一个聚焦动作"
        );
        let step = sl.semantics().value_step.expect("value_step");
        assert!((step - 0.01).abs() < 1e-6);

        let sl = Slider::new("s", 0.5).step(0.25);
        assert_eq!(sl.semantics().value_step, Some(0.25));

        let sl = Slider::new("s", 0.5).step(f32::NAN);
        let step = sl.semantics().value_step.expect("value_step");
        assert!((step - 0.01).abs() < 1e-6, "非法步进应被忽略");
        let sl = Slider::new("s", 0.5).step(-1.0);
        let step = sl.semantics().value_step.expect("value_step");
        assert!((step - 0.01).abs() < 1e-6, "负步进应被忽略");
        let sl = Slider::new("s", 0.5).step(2.0);
        assert_eq!(sl.semantics().value_step, Some(1.0), "步进上限为 1");
    }

    #[derive(Clone, Copy)]
    struct RecordedFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    #[derive(Clone, Copy)]
    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct TokenRecorder {
        theme: Theme,
        scale: f32,
        fills: Vec<RecordedFill>,
        strokes: Vec<RecordedStroke>,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
    }

    impl TokenRecorder {
        fn new(theme: Theme, scale: f32) -> Self {
            Self {
                theme,
                scale,
                fills: Vec::new(),
                strokes: Vec::new(),
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.last().copied().unwrap_or(1.0)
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
            self.fills.push(RecordedFill {
                rect,
                color,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.fills.push(RecordedFill {
                rect,
                color,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity: self.current_opacity(),
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius,
                opacity: self.current_opacity(),
            });
        }

        fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
            text.chars().count() as f32 * 7.0 * self.scale
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_stack.push(opacity);
            self.opacity_pushes.push(opacity);
        }

        fn pop_opacity(&mut self) {
            if self.opacity_stack.pop().is_none() {
                self.opacity_mismatch = true;
            }
        }

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    fn custom_tokens() -> ThemeTokens {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.spacing.xs = 5.0;
        tokens.control.height = 30.0;
        tokens.control.icon_size = 20.0;
        tokens.radius.sm = 3.0;
        tokens.radius.md = 6.0;
        tokens.radius.lg = 10.0;
        tokens.border.emphasis = 4.0;
        tokens.focus_ring.width = 4.0;
        tokens.focus_ring.offset = 3.0;
        tokens.focus_ring.color = Color::rgba(1.0, 0.9, 0.2, 1.0);
        tokens.disabled_opacity = 0.7;
        tokens
    }

    #[test]
    fn theme_tokens_drive_geometry_and_focus_ring_visibility() {
        let tokens = custom_tokens();
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut cache = LayoutCache::new();
        let mut slider = Slider::new("s", 0.5);

        let measured = Widget::measure(
            &mut slider,
            &metrics,
            Constraints::loose(Size::new(120.0, 80.0)),
            &mut cache,
        );
        assert_eq!(
            measured,
            Size::new(120.0, tokens.control.height),
            "measure 高度必须来自 control.height 且能容纳滑块"
        );

        let rect = Rect::new(5.0, 5.0, measured.w, measured.h);
        Widget::arrange(&mut slider, rect, &metrics, &mut cache);
        let mut recorder = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut slider, &mut recorder);

        let normal = theme.style(Role::BUTTON, State::Normal);
        let accent = theme.style(Role::BUTTON, State::Selected);
        let track_h = tokens.spacing.xs;
        let track = Rect::new(rect.x, rect.y + (rect.h - track_h) * 0.5, rect.w, track_h);
        let track_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == track && fill.color == normal.bg)
            .expect("轨道");
        assert_eq!(
            track_fill.radius,
            tokens.radius.sm.min(track_h * 0.5),
            "轨道圆角必须来自 radius.sm 并保持胶囊上限"
        );

        let thumb_size = tokens.control.icon_size;
        let center_x = rect.x + rect.w * 0.5;
        let thumb = Rect::new(
            center_x - thumb_size * 0.5,
            rect.y + (rect.h - thumb_size) * 0.5,
            thumb_size,
            thumb_size,
        );
        let thumb_fill = recorder
            .fills
            .iter()
            .find(|fill| fill.rect == thumb && fill.color == accent.bg)
            .expect("滑块外圈");
        assert_eq!(
            thumb_fill.radius,
            tokens.radius.lg.min(thumb_size * 0.5),
            "滑块圆角必须来自 radius.lg"
        );
        let inset = tokens.border.emphasis;
        let inner = recorder
            .fills
            .iter()
            .find(|fill| {
                fill.rect
                    == Rect::new(
                        thumb.x + inset,
                        thumb.y + inset,
                        thumb.w - inset * 2.0,
                        thumb.h - inset * 2.0,
                    )
            })
            .expect("滑块内圈尺寸必须来自 border.emphasis");
        assert_eq!(inner.radius, thumb_fill.radius - inset);

        let mut focus_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        focus_ctx.focus_visible = true;
        assert_eq!(
            Widget::event(&mut slider, &mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert_eq!(
            Widget::event(&mut slider, &mut focus_ctx, &UiEvent::Focus(true)),
            EventResult::Ignored
        );
        let mut keyboard = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut slider, &mut keyboard);
        let rings: Vec<_> = keyboard
            .strokes
            .iter()
            .filter(|stroke| stroke.color == tokens.focus_ring.color)
            .collect();
        assert_eq!(rings.len(), 1, "键盘焦点必须绘制唯一焦点环");
        let ring = rings[0];
        assert_eq!(ring.width, tokens.focus_ring.width);
        assert_eq!(
            ring.rect,
            Rect::new(
                rect.x + tokens.focus_ring.offset,
                rect.y + tokens.focus_ring.offset,
                rect.w - tokens.focus_ring.offset * 2.0,
                rect.h - tokens.focus_ring.offset * 2.0,
            )
        );
        assert_eq!(
            ring.radius,
            (tokens.radius.md - tokens.focus_ring.offset).max(0.0)
        );

        let mut pointer_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            Widget::event(&mut slider, &mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "仅 focus-visible 变化也必须重绘"
        );
        let mut pointer = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut slider, &mut pointer);
        assert!(
            pointer
                .strokes
                .iter()
                .all(|stroke| stroke.color != tokens.focus_ring.color),
            "指针来源聚焦不得绘制焦点环"
        );
    }

    #[test]
    fn disabled_slider_applies_disabled_opacity_token() {
        let tokens = custom_tokens();
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = TokenRecorder::new(theme, 1.0);
        let mut cache = LayoutCache::new();
        let mut slider = Slider::new("s", 0.5).disabled(true);
        let measured = Widget::measure(
            &mut slider,
            &metrics,
            Constraints::loose(Size::new(120.0, 80.0)),
            &mut cache,
        );
        Widget::arrange(
            &mut slider,
            Rect::new(0.0, 0.0, measured.w, measured.h),
            &metrics,
            &mut cache,
        );

        let mut recorder = TokenRecorder::new(theme, 1.0);
        Widget::render(&mut slider, &mut recorder);
        assert_eq!(recorder.opacity_pushes, vec![tokens.disabled_opacity]);
        assert!(recorder.opacity_stack.is_empty());
        assert!(!recorder.opacity_mismatch);
        assert!(!recorder.fills.is_empty());
        assert!(recorder
            .fills
            .iter()
            .all(|fill| fill.opacity == tokens.disabled_opacity));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.opacity == tokens.disabled_opacity));
        assert!(recorder
            .strokes
            .iter()
            .all(|stroke| stroke.color != tokens.focus_ring.color));
    }
}
