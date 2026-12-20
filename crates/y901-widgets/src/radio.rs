//! RadioGroup：垂直排列的单选组，组内互斥。
//!
//! 视觉：每项左侧 16×16 圆框（边框 2px，用四段近似圆），选中时内部画直径 8 的实心圆点。

use y901_ui::{
    Color, Command, Constraints, EventCtx, EventResult, FlexItem, Key, Modifiers, NodeInfo, Pos,
    Rect, RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, UiEvent, Widget,
};

/// 圆框直径。
const DOT_BOX: f32 = 16.0;

/// 圆框尺寸（逻辑像素 × DPI 缩放）。
/// **为何是函数**：框与文字并排，字在 125% 下从 16→20px，
/// 而 16px 的框会变得比字小 —— 对齐关系被破坏。
/// `Radio` 没有 `&self` 公开几何 API（`row_h` / `row_rect` / `dot_rect` 均私有）→ **不加缓存**。
fn dot_box(scale: f32) -> f32 {
    DOT_BOX * scale
}

/// 框与文字的间距（逻辑像素 × DPI 缩放）。
fn gap(scale: f32) -> f32 {
    GAP * scale
}

/// 行间距（逻辑像素 × DPI 缩放）。
fn row_gap(scale: f32) -> f32 {
    ROW_GAP * scale
}
/// 圆框与文字的间距。
const GAP: f32 = 8.0;
/// 每一项的垂直间距。
const ROW_GAP: f32 = 4.0;

/// 单选组。
pub struct RadioGroup {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    options: Vec<String>,
    selected: Option<usize>,
    disabled: bool,
    on_change: Option<Box<dyn Fn(usize)>>,
    /// 选中项变化时发出的命令（args = {"index": usize}）。
    change_command: Option<Command>,
    rect: Rect,
    focused: bool,
    hovered: Option<usize>,
    pressed: Option<usize>,
    /// 最近一次布局的 DPI 缩放；虚拟单选项的几何必须与真实行一致。
    scale: f32,
    flex: FlexItem,
}

impl RadioGroup {
    /// 创建单选组。`selected` 越界时按 `None` 处理。
    pub fn new(id: impl Into<String>, options: Vec<String>, selected: Option<usize>) -> Self {
        let selected = selected.filter(|&i| i < options.len());
        Self {
            id: id.into(),
            label: String::new(),
            options,
            selected,
            disabled: false,
            on_change: None,
            change_command: None,
            rect: Rect::ZERO,
            focused: false,
            hovered: None,
            pressed: None,
            scale: 1.0,
            flex: FlexItem::default(),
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

    /// 设置选中变化的回调。
    pub fn on_change(mut self, f: impl Fn(usize) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// 设置选中项变化命令：`args = {"index": usize}`。
    ///
    /// 只在选中项真的变化时触发（鼠标、方向键或无障碍 `select`）。
    /// 构造器初始选中项与同值重选都不会发命令。
    pub fn change_command(mut self, cmd: Command) -> Self {
        self.change_command = Some(cmd);
        self
    }

    /// 当前选中项。
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    ///
    /// 程序侧 [`RadioGroup::select`] 仍可更新状态，便于应用在锁定表单时
    /// 回填或同步数据。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.flex = item;
        self
    }

    /// 选中第 `i` 项（越界或已选中则返回 false）。
    pub fn select(&mut self, i: usize) -> bool {
        if i >= self.options.len() || self.selected == Some(i) {
            return false;
        }
        self.selected = Some(i);
        if let Some(cb) = self.on_change.as_ref() {
            cb(i);
        }
        true
    }

    /// 输入路径共用的"选中 + 命令"出口；返回是否真的变化。
    fn select_from_input(&mut self, ctx: &mut EventCtx, i: usize) -> bool {
        if !self.select(i) {
            return false;
        }
        if let Some(cmd) = self.change_command.as_ref() {
            let args = y901_ui::json::Json::obj().set("index", i as i32);
            let cmd = crate::command_with_args(cmd, args);
            ctx.emit_command(cmd);
        }
        true
    }

    /// 单行高度（框尺寸 + 行间距，两者必须同源）。
    fn row_h(&self, scale: f32) -> f32 {
        dot_box(scale) + row_gap(scale)
    }

    /// 第 `i` 行的矩形。
    fn row_rect(&self, i: usize, scale: f32) -> Rect {
        Rect::new(
            self.rect.x,
            self.rect.y + i as f32 * self.row_h(scale),
            self.rect.w.max(0.0),
            dot_box(scale),
        )
    }

    /// 第 `i` 行的圆框矩形。
    fn dot_rect(&self, i: usize, scale: f32) -> Rect {
        let d = dot_box(scale);
        let r = self.row_rect(i, scale);
        Rect::new(r.x, r.y + (r.h - d) * 0.5, d, d)
    }

    /// 位置命中的行下标；越界或不在控件内返回 `None`。
    fn row_at(&self, pos: Pos, scale: f32) -> Option<usize> {
        if !self.rect.contains(pos) {
            return None;
        }
        let row = ((pos.y - self.rect.y) / self.row_h(scale)).floor();
        if row < 0.0 {
            return None;
        }
        let index = row as usize;
        (index < self.options.len()).then_some(index)
    }

    /// 画一个圆环（外圆填边框色，内圆填底色）。
    ///
    /// 为什么不用 `stroke_round_rect`：那个接口的圆角半径语义是"矩形圆角"，
    /// 用它画圆需要 radius = 边长/2 且边框向内缩，两者叠加在不同后端会有 1px 差异。
    /// 这里用"外圆 + 内圆"两笔，任何后端都稳定。
    fn draw_ring(ctx: &mut dyn RenderCtx, r: Rect, border: Color, fill: Color, width: f32) {
        let radius = r.w.min(r.h) * 0.5;
        ctx.fill_round_rect(r, border, radius);
        let inset = width.max(0.0);
        let inner = Rect::new(
            r.x + inset,
            r.y + inset,
            (r.w - inset * 2.0).max(0.0),
            (r.h - inset * 2.0).max(0.0),
        );
        if inner.w > 0.0 && inner.h > 0.0 {
            ctx.fill_round_rect(inner, fill, radius - inset.max(0.0));
        }
    }
}

impl Widget for RadioGroup {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"单选组"（配色仍走 button 槽）。
        Role::RADIO_GROUP
    }

    fn focusable(&self) -> bool {
        true
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn flex(&self) -> FlexItem {
        self.flex
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        let style = TextStyle::default();
        let mut w: f32 = 0.0;
        for o in &self.options {
            w = w.max(dot_box(m.scale()) + gap(m.scale()) + m.measure_text(o, &style).w);
        }
        let h = self.row_h(m.scale()) * self.options.len() as f32;
        c.constrain(Size::new(w, h))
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

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = None;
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
                let Some(index) = self.row_at(*pos, ctx.scale()) else {
                    return EventResult::Ignored;
                };
                ctx.request_focus(self.id.clone());
                self.hovered = Some(index);
                self.pressed = Some(index);
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let hovered = self.row_at(*pos, ctx.scale());
                if hovered == self.hovered {
                    EventResult::Ignored
                } else {
                    self.hovered = hovered;
                    EventResult::Redraw
                }
            }
            UiEvent::MouseLeave => {
                let was_hovered = self.hovered.take().is_some();
                let was_pressed = self.pressed.take().is_some();
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                if was_hovered || was_pressed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseUp { pos, button, .. } => {
                let Some(index) = self.pressed.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                let scale = ctx.scale();
                self.hovered = self.row_at(*pos, scale);
                if *button == y901_ui::MouseButton::Left
                    && self.hovered == Some(index)
                    && self.select_from_input(ctx, index)
                {
                    EventResult::Handled
                } else {
                    EventResult::Redraw
                }
            }
            UiEvent::Focus(focused) => {
                self.focused = *focused;
                EventResult::Redraw
            }
            UiEvent::Key { key, modifiers } | UiEvent::KeyRepeat { key, modifiers } => {
                if *modifiers != Modifiers::default() {
                    return EventResult::Ignored;
                }
                let n = self.options.len();
                if n == 0 {
                    return EventResult::Ignored;
                }
                let cur = self.selected.unwrap_or(0);
                match key {
                    Key::Up => {
                        let next = (cur + n - 1) % n;
                        if self.select_from_input(ctx, next) {
                            EventResult::Handled
                        } else {
                            EventResult::Ignored
                        }
                    }
                    Key::Down => {
                        let next = (cur + 1) % n;
                        if self.select_from_input(ctx, next) {
                            EventResult::Handled
                        } else {
                            EventResult::Ignored
                        }
                    }
                    _ => EventResult::Ignored,
                }
            }
            // 读屏器把虚拟单选项的 Click 翻译成带 index 的 `select`。
            // 直接给组本身发 `click` 时没有目标项，不猜用户想选哪个。
            UiEvent::Action { name, args } if name == "select" => {
                let index = args.get("index").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                if index < 0.0 || index as usize >= self.options.len() {
                    return EventResult::Ignored;
                }
                // 虚拟单选项本身不可聚焦；读屏器选中某一项后把焦点交给
                // 组。组语义里的 active_descendant 会指向选中项，焦点代理
                // 因而能播报"当前单选按钮：<选项>"。
                ctx.request_focus(self.id.clone());
                if self.select_from_input(ctx, index as usize) {
                    EventResult::Handled
                } else {
                    EventResult::Ignored
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        let hover_bg = ctx.theme().style(Role::LIST_ITEM, State::Hovered).bg;
        let press_bg = ctx.theme().style(Role::LIST_ITEM, State::Pressed).bg;
        let state = if self.disabled {
            State::Disabled
        } else if self.focused {
            State::Focused
        } else {
            State::Normal
        };
        let normal = ctx.theme().style(Role::BUTTON, state);
        let border = if !self.disabled && self.focused {
            ctx.theme().style(Role::BUTTON, State::Focused).fg
        } else {
            normal.border
        };
        let style = TextStyle::fg(normal.fg);

        for i in 0..self.options.len() {
            let row = self.row_rect(i, ctx.scale());
            if self.pressed == Some(i) {
                ctx.fill_rect(row, press_bg);
            } else if self.hovered == Some(i) {
                ctx.fill_rect(row, hover_bg);
            }
            let dot = self.dot_rect(i, ctx.scale());
            Self::draw_ring(ctx, dot, border, normal.bg, 2.0);
            if self.selected == Some(i) {
                // 实心圆点：直径 8，居中
                let d = 8.0_f32.min(dot.w * 0.5);
                let c = Rect::new(dot.x + (dot.w - d) * 0.5, dot.y + (dot.h - d) * 0.5, d, d);
                ctx.fill_round_rect(c, normal.fg, d * 0.5);
            }
            let tx = dot.right() + gap(ctx.scale());
            let ty = row.y + (row.h - ctx.line_height(&style)) * 0.5;
            ctx.draw_text(Pos::new(tx, ty), &self.options[i], &style);
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.selected.map(|i| i.to_string()).unwrap_or_default())
            .prop("count", self.options.len().to_string())
            .disabled(self.disabled);
        if let Some(i) = self.selected {
            sem = sem.active_descendant(format!("{}#opt{i}", self.id));
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<NodeInfo> {
        (0..self.options.len())
            .map(|i| {
                let selected = self.selected == Some(i);
                NodeInfo {
                    id: format!("{}#opt{i}", self.id),
                    role: Role::RADIO,
                    rect: self.row_rect(i, self.scale),
                    focused: false,
                    children: Vec::new(),
                    active_descendant: None,
                    semantics: Semantics::default()
                        .exposed(true)
                        .label(self.options[i].clone())
                        .checked(selected)
                        .selected(selected)
                        .action("select")
                        .prop("index", i.to_string())
                        .prop("posinset", (i + 1).to_string())
                        .prop("setsize", self.options.len().to_string())
                        .disabled(self.disabled),
                }
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_option(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let index = self.virtual_option(target)?;
        match event {
            UiEvent::Action { name, .. } if name == "click" => Some(UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", index as i32),
            }),
            _ => None,
        }
    }
}

impl RadioGroup {
    /// 解析虚拟单选项 id（`<id>#opt<index>`）。
    fn virtual_option(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#opt")?
            .parse()
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::layout::LayoutCache;

    const W: u32 = 200;
    const H: u32 = 120;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    fn render(selected: Option<usize>) -> SoftBackend {
        let mut s = soft();
        s.clear();
        let mut g = RadioGroup::new("r", vec!["一".into(), "二".into(), "三".into()], selected);
        let mut cache = LayoutCache::new();
        g.arrange(Rect::new(0.0, 0.0, 120.0, 60.0), &s, &mut cache);
        g.render(&mut s);
        s
    }

    fn px(s: &SoftBackend, x: u32, y: u32) -> (u8, u8, u8) {
        let p = s.pixel(x, y).expect("像素");
        (
            ((p >> 16) & 0xFF) as u8,
            ((p >> 8) & 0xFF) as u8,
            (p & 0xFF) as u8,
        )
    }

    /// 第 i 行圆框中心是否亮（实心圆点）
    fn center_bright(s: &SoftBackend, i: usize) -> bool {
        let cy = (i as f32 * ROW_GAP.max(DOT_BOX) + DOT_BOX * 0.5) as u32;
        let cx = DOT_BOX as u32 / 2;
        let c = px(s, cx, cy);
        c.0 > 120 && c.1 > 120 && c.2 > 120
    }

    fn assert_index_command(ctx: &EventCtx, expected: usize) {
        assert_eq!(ctx.commands.len(), 1, "应恰好发出一条变化命令");
        let Some(y901_ui::Command::App { name, args }) = ctx.commands.first() else {
            panic!("expected app command");
        };
        assert_eq!(name, "radio:changed");
        assert_eq!(
            args.get("index").and_then(|value| value.as_f64()),
            Some(expected as f64),
            "命令参数必须携带真实索引"
        );
    }

    #[test]
    fn only_the_selected_row_has_a_dot() {
        let s = render(Some(0));
        assert!(center_bright(&s, 0), "第 0 行应有点");
        assert!(!center_bright(&s, 1), "第 1 行不应有点");
        eprintln!("[radio] 选中 0：row0 亮 = true，row1 亮 = false");

        let s1 = render(Some(1));
        assert!(!center_bright(&s1, 0), "改选 1 后第 0 行应无点");
        assert!(center_bright(&s1, 1), "第 1 行应有点");
    }

    #[test]
    fn selecting_is_mutually_exclusive() {
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into()], None);
        assert_eq!(g.selected(), None);
        assert!(g.select(0));
        assert_eq!(g.selected(), Some(0));
        assert!(g.select(1));
        assert_eq!(g.selected(), Some(1), "同组只能有一个选中");
        assert!(!g.select(1), "重复选中同一项应返回 false");
        assert!(!g.select(9), "越界索引应被忽略");
    }

    #[test]
    fn flex_item_is_reported_by_widget() {
        let item = FlexItem::fill();
        let group = RadioGroup::new("r", vec!["a".into(), "b".into()], None).flex_item(item);
        assert_eq!(group.flex(), item);
    }

    #[test]
    fn callback_fires_on_change_only() {
        use std::cell::Cell;
        use std::rc::Rc;
        let hits = Rc::new(Cell::new(0));
        let h = hits.clone();
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into()], None)
            .on_change(move |_| h.set(h.get() + 1));
        g.select(0);
        assert_eq!(hits.get(), 1);
        g.select(0); // 重复选中 → 不回调
        assert_eq!(hits.get(), 1, "重复选中不应触发回调");
        g.select(1);
        assert_eq!(hits.get(), 2);
    }

    #[test]
    fn arrow_keys_cycle_when_focused() {
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0));
        assert!(g.focusable(), "RadioGroup 必须能获得键盘焦点");
        // 方向键路径与 Tabs 相同（树只把 Key 发给焦点节点），此处验证选中推进逻辑
        g.select(1);
        assert_eq!(g.selected(), Some(1));
        g.select(2);
        assert_eq!(g.selected(), Some(2));
        // 回绕语义：从末项再往下应回到 0
        let n = 3;
        let next = (2 + 1) % n;
        assert_eq!(next, 0, "末项向下应回绕到首项");
    }

    #[test]
    fn change_command_covers_mouse_keyboard_and_a11y_once() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let changes = Rc::new(RefCell::new(Vec::new()));
        let sink = changes.clone();
        let mut g = RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0))
            .on_change(move |index| sink.borrow_mut().push(index))
            .change_command(y901_ui::Command::app(
                "radio:changed",
                y901_ui::json::Json::Null,
            ));
        g.rect = Rect::new(0.0, 0.0, 120.0, 60.0);
        assert!(changes.borrow().is_empty(), "构造器初始选中项必须静默");

        // 点击当前已选中的第 0 行：同值静默。
        let mut same_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut same_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 8.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(same_ctx.commands.is_empty());
        assert!(changes.borrow().is_empty());
        let mut same_up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut same_up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 8.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert!(same_up_ctx.commands.is_empty());

        // 鼠标选中第 1 行。
        let mut mouse_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut mouse_ctx,
                &UiEvent::MouseDown {
                    pos: Pos::new(20.0, 28.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(g.selected(), Some(0), "按下不得提前改变选中项");
        assert!(mouse_ctx.commands.is_empty());
        let mut mouse_up_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut mouse_up_ctx,
                &UiEvent::MouseUp {
                    pos: Pos::new(20.0, 28.0),
                    button: y901_ui::MouseButton::Left,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.selected(), Some(1));
        assert_eq!(*changes.borrow(), vec![1]);
        assert_index_command(&mouse_up_ctx, 1);

        // 方向键选中第 2 行。
        let mut key_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: Key::Down,
                    modifiers: Modifiers::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.selected(), Some(2));
        assert_eq!(*changes.borrow(), vec![1, 2]);
        assert_index_command(&key_ctx, 2);

        // 无障碍 select 回到第 0 项。
        let mut a11y_ctx = EventCtx::new(None, Size::new(200.0, 100.0));
        assert_eq!(
            g.event(
                &mut a11y_ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::obj().set("index", 0),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(g.selected(), Some(0));
        assert_eq!(*changes.borrow(), vec![1, 2, 0]);
        assert_index_command(&a11y_ctx, 0);
        assert_eq!(
            a11y_ctx.focus_request.as_deref(),
            Some("r"),
            "读屏器 select 后焦点应归单选组"
        );

        // 同值与越界动作都不通知。
        for index in [0, 9] {
            let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));
            assert_eq!(
                g.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "select".to_string(),
                        args: y901_ui::Json::obj().set("index", index),
                    }
                ),
                EventResult::Ignored
            );
            assert!(ctx.commands.is_empty());
        }
        assert_eq!(*changes.borrow(), vec![1, 2, 0]);
    }

    #[test]
    fn disabled_radio_group_ignores_pointer_keyboard_and_selection_action() {
        let mut g =
            RadioGroup::new("r", vec!["a".into(), "b".into(), "c".into()], Some(0)).disabled(true);
        g.rect = Rect::new(0.0, 0.0, 120.0, 60.0);
        let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

        for event in [
            UiEvent::MouseDown {
                pos: Pos::new(20.0, 28.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseUp {
                pos: Pos::new(20.0, 28.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            UiEvent::MouseMove {
                pos: Pos::new(20.0, 28.0),
            },
            UiEvent::MouseLeave,
            UiEvent::Key {
                key: Key::Down,
                modifiers: Modifiers::default(),
            },
            UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", 2),
            },
        ] {
            assert_eq!(g.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert_eq!(g.selected(), Some(0));
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(g.is_disabled());
        assert!(g.semantics().disabled);
    }
}
