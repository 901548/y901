//! ComboBox：下拉选择（走框架 popup 浮层）。
//!
//! 闭合态：输入框样式 + 当前值 + 右侧 ▾。
//! 展开态：**由 `ctx.request_popup` 弹出的独立列表 widget（`ComboList`）**，
//! 因此**不受父容器裁剪**，且自带框架的 150ms 弹出动画。
//!
//! 已知代价（框架 popup 的固有限制，已接受）：popup 内容与父组件**不共享状态**，
//! 所以选中结果通过 `Rc<Cell<Option<usize>>>` 回传，ComboBox 在**下一次事件**
//! （焦点恢复 / `Tick` / `MouseUp`）里读取并落库、再触发回调。焦点恢复这条
//! 最关键：它不依赖心跳，关浮层时当场吸收；否则菜单已关、值却要再等一帧。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::widget::FlexItem;
use y901_ui::{
    Constraints, EventCtx, EventResult, PopupKind, Pos, Rect, RenderCtx, Role, Semantics, Size,
    State, TextMetrics, TextStyle, UiEvent, Widget,
};

/// 闭合框高度。
const BOX_H: f32 = 32.0;
/// 列表项高度。
const ITEM_H: f32 = 28.0;
/// 列表内边距。
const LIST_PAD: f32 = 4.0;
/// 列表最小宽度。
const LIST_MIN_W: f32 = 180.0;

/// 下拉选择。
pub struct ComboBox {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    items: Vec<String>,
    selected: Option<usize>,
    /// 选中项变化时发出的命令（args = {"index": i}）。
    command: Option<y901_ui::Command>,
    /// 选中项变化回调。
    on_change: Option<Box<dyn FnMut(usize)>>,
    /// 待发送的命令（`absorb_shared` 没有 `ctx`，由 `event` 代发）。
    pending_command: Option<y901_ui::Command>,
    /// popup 侧写入的选中项（由 `ComboList` 设置）。
    shared: Rc<Cell<Option<usize>>>,
    /// 弹层是否打开。`ComboList` 在关闭/析构时回写，供 `aria-expanded` 使用。
    open: Rc<Cell<bool>>,
    /// 禁用后不参与 Tab 遍历，也不能打开列表或接收动作。
    disabled: bool,
    rect: Rect,
    item: FlexItem,
    /// 可选样式覆盖（仅容器型表面）。
    style: Option<crate::style::WidgetStyle>,
    /// **DPI 缩放**（`measure` 里唯一写入点；未 measure 时 1.0 = 兜底）。
    scale: f32,
    focused: bool,
    hovered: bool,
    pressed: bool,
}

/// 下拉选择控件的语义别名。
///
/// 与 [`ComboBox`] 完全等价：保留同一套展开、键盘导航、无障碍语义与
/// popup 生命周期契约，便于按控件用途书写代码。
pub type Select = ComboBox;

impl ComboBox {
    /// 创建下拉框。
    pub fn new(id: impl Into<String>, items: Vec<impl Into<String>>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            items: items.into_iter().map(Into::into).collect(),
            selected: None,
            command: None,
            on_change: None,
            pending_command: None,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(false)),
            disabled: false,
            rect: Rect::ZERO,
            item: FlexItem::default(),
            style: None,
            scale: 1.0,
            focused: false,
            hovered: false,
            pressed: false,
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

    /// 预选中项。
    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.selected = index.filter(|i| *i < self.items.len());
        self
    }

    /// 选中项变化时发出的命令（参数 `{"index": usize}`）。
    ///
    /// 这是历史名称，等价于 [`ComboBox::change_command`]；两者写同一个槽位，
    /// 后调用者覆盖先调用者。
    pub fn command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 选中项变化命令（参数 `{"index": usize}`）。
    pub fn change_command(mut self, cmd: y901_ui::Command) -> Self {
        self.command = Some(cmd);
        self
    }

    /// 选中项变化回调：参数为新的下标。
    ///
    /// 初始 `.selected(...)`、程序化读取和同值重选不会触发；弹层选择、
    /// 闭合态键盘 `↑` / `↓` 以及无障碍 `select` 动作共享同一通知出口。
    pub fn on_change(mut self, f: impl FnMut(usize) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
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

    /// 禁用后不参与 Tab 遍历，也不响应用户输入。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 当前选中项。
    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    /// 浮层 id（`push_popup` 用它去重）。
    fn popup_id(&self) -> String {
        format!("{}-list", self.id)
    }

    /// 闭合框矩形。
    fn box_rect(&self) -> Rect {
        Rect::new(
            self.rect.x,
            self.rect.y,
            self.rect.w,
            (BOX_H * self.scale).min(self.rect.h),
        )
    }

    /// 当前显示的文字。
    fn display_text(&self) -> &str {
        self.selected
            .and_then(|i| self.items.get(i))
            .map(String::as_str)
            .unwrap_or("请选择")
    }

    /// 请求打开下拉列表。
    fn open_list(&mut self, ctx: &mut EventCtx) {
        if self.disabled || self.items.is_empty() || self.open.get() {
            return;
        }
        self.open.set(true);
        let list = ComboList {
            id: self.popup_id(),
            label: self.label.clone(),
            items: self.items.clone(),
            selected: self.selected,
            shared: self.shared.clone(),
            open: self.open.clone(),
            // 初始高亮 = 当前选中项（没有则 0）
            highlight: self.selected.unwrap_or(0),
            width: self.box_rect().w.max(LIST_MIN_W * self.scale),
            scale: self.scale,
            rect: Rect::ZERO,
            pressed: None,
        };
        ctx.request_popup(Box::new(move || Box::new(list)), self.box_rect());
    }

    /// 关闭下拉列表；返回是否确实有打开的浮层需要关闭。
    fn close_list(&mut self, ctx: &mut EventCtx) -> bool {
        if !self.open.get() {
            return false;
        }
        self.open.set(false);
        ctx.request_close_popup(self.popup_id());
        true
    }

    /// 选中项发生变化的唯一出口：先回调，再准备命令。
    fn notify_change(&mut self, index: usize) {
        if let Some(cb) = self.on_change.as_mut() {
            cb(index);
        }
        if let Some(cmd) = self.command.as_ref() {
            let args = y901_ui::json::Json::obj().set("index", index as i32);
            self.pending_command = Some(crate::command_with_args(cmd, args));
        }
    }

    /// 写入新的选中项；返回 true = 值真的变了。
    ///
    /// **同值不重复通知**：三态列表里"又选了当前项"很常见，若每次都发
    /// `select`，应用会收到一串重复事件（幂等但噪音大，而且上位机可能把它
    /// 当成"用户确实改了"）。
    fn select_index(&mut self, index: usize) -> bool {
        if index >= self.items.len() || self.selected == Some(index) {
            return false;
        }
        self.selected = Some(index);
        self.notify_change(index);
        true
    }

    /// 把 popup 回传的选中项落库；返回 true = 有变化（需要重绘）。
    fn absorb_shared(&mut self) -> bool {
        let Some(index) = self.shared.take() else {
            return false;
        };
        self.select_index(index)
    }

    /// 发出由 `absorb_shared` / 键盘选择准备好的命令。
    fn emit_pending_command(&mut self, ctx: &mut EventCtx) {
        if let Some(cmd) = self.pending_command.take() {
            ctx.emit_command(cmd);
        }
    }
}

impl Widget for ComboBox {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"下拉框"（配色仍走 text_input 槽，见 `Theme::slot`）。
        Role::COMBOBOX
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
        self.scale = m.scale();
        c.constrain(Size::new(c.max.w, BOX_H * self.scale))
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

    /// 需要每帧 `Tick`：用来**吸收 popup 回传的选中项**
    /// （popup 与父组件不共享状态，只能靠共享单元 + Tick 同步）。
    fn wants_tick(&self) -> bool {
        true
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
        let focus_changed = match event {
            UiEvent::Focus(focused) if self.focused != *focused => {
                self.focused = *focused;
                if !*focused && self.pressed {
                    self.pressed = false;
                    ctx.release_pointer_capture();
                }
                true
            }
            _ => false,
        };
        // 先吸收 popup 的选中结果。**焦点恢复必须包含在内**：浮层关闭时
        // `close_popup` 会把焦点还给 ComboBox，这是最常见、也最及时的时机；
        // 只靠 Tick 会让选中值多等一帧，键盘用户会先看到旧值。
        if matches!(event, UiEvent::Focus(true) | UiEvent::Tick) {
            let changed = self.absorb_shared();
            self.emit_pending_command(ctx);
            if changed {
                return EventResult::Redraw;
            }
        }
        match event {
            // **闭合态键盘**：↑↓ 直接改选中（不打开列表），Enter 打开列表。
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } => {
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                let n = self.items.len();
                if repeat && !key.is_repeatable() {
                    return EventResult::Handled;
                }
                let changed = match key {
                    y901_ui::Key::Enter if n > 0 => {
                        self.open_list(ctx);
                        return EventResult::Redraw;
                    }
                    y901_ui::Key::Down if n > 0 => {
                        let cur = self.selected.unwrap_or(0);
                        self.select_index((cur + 1).min(n - 1))
                    }
                    y901_ui::Key::Up if n > 0 => {
                        let cur = self.selected.unwrap_or(0);
                        self.select_index(cur.saturating_sub(1))
                    }
                    _ => false,
                };
                if changed {
                    self.emit_pending_command(ctx);
                    return EventResult::Redraw;
                }
                EventResult::Ignored
            }
            UiEvent::Focus(_) => {
                if focus_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } if self.box_rect().contains(*pos) => {
                ctx.request_focus(self.id.clone());
                self.hovered = true;
                self.pressed = true;
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                let hovered = self.box_rect().contains(*pos);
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
                let was_pressed = self.pressed;
                self.pressed = false;
                let inside = self.box_rect().contains(*pos);
                self.hovered = inside;
                if was_pressed {
                    ctx.release_pointer_capture();
                }
                let changed = self.absorb_shared();
                self.emit_pending_command(ctx);
                if was_pressed && *button == y901_ui::MouseButton::Left && inside {
                    ctx.request_focus(self.id.clone());
                    self.open_list(ctx);
                    EventResult::Redraw
                } else if changed || was_pressed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Action { name, .. }
                if name == "click" || name == "select" || name == "expand" =>
            {
                ctx.request_focus(self.id.clone());
                self.open_list(ctx);
                EventResult::Redraw
            }
            UiEvent::Action { name, .. } if name == "collapse" => {
                ctx.request_focus(self.id.clone());
                if self.close_list(ctx) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let (box_bg, box_border, text_fg, muted) = {
            let theme = ctx.theme();
            let input = theme.style(
                Role::TEXT_INPUT,
                if self.disabled {
                    State::Disabled
                } else if self.pressed {
                    State::Pressed
                } else if self.focused {
                    State::Focused
                } else if self.hovered {
                    State::Hovered
                } else {
                    State::Normal
                },
            );
            (
                input.bg,
                input.border,
                if self.disabled {
                    input.fg
                } else {
                    theme.style(Role::TEXT, State::Normal).fg
                },
                theme.muted_text_color(),
            )
        };
        let b = self.box_rect();
        // **样式覆盖**：底色 / 描边 / 圆角
        let box_bg = self.style.and_then(|s| s.bg).unwrap_or(box_bg);
        let box_border = self.style.and_then(|s| s.border).unwrap_or(box_border);
        let radius = match self.style.map(|s| s.radius) {
            Some(r) if r > 0.0 => r,
            _ => 4.0 * self.scale,
        };
        ctx.fill_round_rect(b, box_bg, radius);
        ctx.stroke_round_rect(b, box_border, 1.0, radius);

        // **占位符不能和选中值同色**：未选中时 `display_text()` 返回
        // 占位提示，那是"还没选"的语义，应用 muted；选中后才用 text fg。
        // 之前两者共用 `text_fg`，于是"请选择"和真正的值看上去一样。
        let is_placeholder = self.selected.is_none();
        let text_color = if self.disabled {
            text_fg
        } else if is_placeholder {
            muted
        } else {
            text_fg
        };
        let arrow_color = if self.disabled { text_fg } else { muted };
        let style = TextStyle::fg(text_color);
        let ty = b.y + (b.h - ctx.line_height(&style)) * 0.5;
        ctx.draw_text(
            Pos::new(b.x + 10.0 * self.scale, ty),
            self.display_text(),
            &style,
        );

        // **几何画箭头**，不用 `▾`：字体缺这个字形时 draw_text 会静默什么都不画
        // （示例应用真机跑时箭头消失过）。几何绘制不依赖字体、任何 DPI 都清晰。
        let tri = 8.0 * self.scale;
        crate::triangle::draw_triangle(
            ctx,
            b.right() - 10.0 * self.scale - tri * 0.5,
            b.y + (b.h - tri) * 0.5,
            tri,
            true,
            arrow_color,
        );
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .value(self.display_text().to_string())
            .expanded(self.open.get())
            .has_popup(PopupKind::Listbox)
            .prop("items", self.items.len().to_string())
            .action("select")
            .action("expand")
            .action("collapse")
            .disabled(self.disabled);
        if self.open.get() {
            semantics = semantics.controls(self.popup_id());
        }
        semantics
    }
}

/// **私有**：ComboBox 弹出的列表（由 popup 层承载，因此不受父容器裁剪）。
struct ComboList {
    id: String,
    label: String,
    items: Vec<String>,
    selected: Option<usize>,
    shared: Rc<Cell<Option<usize>>>,
    open: Rc<Cell<bool>>,
    /// 高亮项（键盘 ↑↓ 移动，**到边界停住**）。
    highlight: usize,
    width: f32,
    rect: Rect,
    pressed: Option<usize>,
    scale: f32,
}

impl ComboList {
    /// 第 i 项矩形（与闭合框的位置无关：popup 层会按 anchor 摆放整块）。
    fn item_rect(&self, i: usize) -> Rect {
        Rect::new(
            self.rect.x,
            self.rect.y + (LIST_PAD + i as f32 * ITEM_H) * self.scale,
            self.rect.w,
            ITEM_H * self.scale,
        )
    }
}

impl Widget for ComboList {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::LISTBOX
    }

    fn focusable(&self) -> bool {
        true
    }

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        _c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = m.scale();
        Size::new(
            self.width,
            (self.items.len() as f32 * ITEM_H + LIST_PAD * 2.0) * self.scale,
        )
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
        if let UiEvent::Action { name, args } = event {
            if name == "select" {
                let index = args.get("index").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                if index < 0.0 || index as usize >= self.items.len() {
                    return EventResult::Ignored;
                }
                self.shared.set(Some(index as usize));
                self.open.set(false);
                ctx.request_close_popup(self.id.clone());
                return EventResult::Redraw;
            }
        }
        // **键盘：** Esc 关闭（不改选中）、↑↓ 移动高亮（到边界**停住**）、Enter 确认。
        if let UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } = event {
            let repeat = matches!(event, UiEvent::KeyRepeat { .. });
            if repeat && !key.is_repeatable() {
                return EventResult::Handled;
            }
            match key {
                y901_ui::Key::Escape => {
                    self.open.set(false);
                    ctx.request_close_popup(self.id.clone());
                    return EventResult::Redraw;
                }
                y901_ui::Key::Up => {
                    let next = self.highlight.saturating_sub(1);
                    if next != self.highlight {
                        self.highlight = next;
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                y901_ui::Key::Down => {
                    let last = self.items.len().saturating_sub(1);
                    let next = (self.highlight + 1).min(last);
                    if next != self.highlight {
                        self.highlight = next;
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                y901_ui::Key::Enter => {
                    if self.highlight < self.items.len() {
                        self.shared.set(Some(self.highlight));
                    }
                    self.open.set(false);
                    ctx.request_close_popup(self.id.clone());
                    return EventResult::Redraw;
                }
                _ => return EventResult::Ignored,
            }
        }
        match event {
            UiEvent::MouseDown {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                if let Some(index) =
                    (0..self.items.len()).find(|i| self.item_rect(*i).contains(*pos))
                {
                    self.pressed = Some(index);
                    self.highlight = index;
                    ctx.set_pointer_capture(self.id.clone());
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
                if *button == y901_ui::MouseButton::Left && self.item_rect(index).contains(*pos) {
                    self.shared.set(Some(index));
                    self.open.set(false);
                    ctx.request_close_popup(self.id.clone());
                    EventResult::Redraw
                } else {
                    EventResult::Redraw
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let (bg, border, text_fg, hover_bg, sel_bg) = {
            let theme = ctx.theme();
            let input = theme.style(Role::TEXT_INPUT, State::Normal);
            (
                input.bg,
                input.border,
                theme.style(Role::TEXT, State::Normal).fg,
                theme.style(Role::LIST_ITEM, State::Hovered).bg,
                theme.style(Role::LIST_ITEM, State::Pressed).bg,
            )
        };
        let radius = 6.0 * self.scale;
        ctx.fill_round_rect(self.rect, bg, radius);
        ctx.stroke_round_rect(self.rect, border, 1.0, radius);
        for i in 0..self.items.len() {
            let r = self.item_rect(i);
            if self.selected == Some(i) {
                ctx.fill_rect(r, sel_bg);
            } else if i == self.highlight {
                // **键盘高亮必须画出来**：旧实现只改了 `highlight` 字段，屏幕上
                // 唯一的标记是"已选中项"（或奇数行的斑马纹），用户按 ↓ 两次也看不见
                // Enter 会选哪一项。这里把键盘游标画成 hover 底色。
                ctx.fill_rect(r, hover_bg);
            } else if i % 2 == 1 {
                ctx.fill_rect(r, hover_bg);
            }
            let s = TextStyle::fg(text_fg);
            let ly = r.y + (r.h - ctx.line_height(&s)) * 0.5;
            ctx.draw_text(Pos::new(r.x + 10.0 * self.scale, ly), &self.items[i], &s);
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .prop("items", self.items.len().to_string())
            .action_spec_named("select", y901_ui::InputKind::Number, "index")
            .active_descendant(format!("{}#opt{}", self.id, self.highlight))
    }

    /// 弹层里的**每个选项**都要作为列表项进无障碍树。
    ///
    /// 为什么：浮层里的选项此前只是"画出来的文字"，无障碍树里只有容器的
    /// `items=N` —— 读屏器用户打开下拉框后**念不出任何选项**，
    /// 而键盘 `↑↓` 高亮的变化更是完全无反馈。
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        use y901_ui::{Role, Semantics};
        let mut out = Vec::with_capacity(self.items.len());
        for (i, text) in self.items.iter().enumerate() {
            let mut sem = Semantics::default()
                .exposed(true)
                .label(text.clone())
                .action("select")
                .selected(self.selected == Some(i));
            // `highlight` 是键盘焦点在弹层里的位置；`selected` 是已经确认的选中项。
            if i == self.highlight {
                sem = sem.state("highlighted", true);
            }
            out.push(y901_ui::NodeInfo {
                id: format!("{}#opt{}", self.id, i),
                role: Role::OPTION,
                rect: self.item_rect(i),
                focused: false,
                semantics: sem,
                active_descendant: None,
                children: Vec::new(),
            });
        }
        out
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

impl Drop for ComboList {
    fn drop(&mut self) {
        self.open.set(false);
    }
}

impl ComboList {
    /// 解析合成选项 id（`<id>#opt<index>`）。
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
    use std::cell::RefCell;
    use y901_ui::layout::LayoutCache;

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

    #[test]
    fn click_box_requests_popup() {
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"]).selected(Some(1));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert!(ctx.popup_requests.is_empty());
        let down = cb.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(down, EventResult::Redraw);
        assert!(
            ctx.popup_requests.is_empty(),
            "按下闭合框只进入 pressed，不应立即弹出列表"
        );
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Capture("c".to_string())),
            "按下后应捕获指针，松开或拖出才提交/取消"
        );
        let r = cb.event(
            &mut ctx,
            &UiEvent::MouseUp {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        assert_eq!(r, EventResult::Redraw);
        assert_eq!(
            ctx.pointer_capture,
            Some(y901_ui::PointerCapture::Release),
            "松开后应释放指针捕获"
        );
        assert_eq!(ctx.popup_requests.len(), 1, "点击闭合框应请求弹出列表");
        assert!(ctx.popup_requests[0].anchor.w > 0.0);
    }

    #[test]
    fn popup_writes_selection_back_to_combo() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b"])
            .command(y901_ui::Command::app(
                "combo_box:select",
                y901_ui::json::Json::Null,
            ))
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        // 模拟 popup 侧写入 index 1
        cb.shared.set(Some(1));
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Redraw);
        assert_eq!(cb.selected_index(), Some(1));
        assert_eq!(ctx.commands.len(), 1, "选中后应发出命令");
        assert_eq!(*seen.borrow(), vec![1], "选中后应回调恰好一次");
        // 第二次 Tick：已吸收，无变化
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert_eq!(ctx.commands.len(), 1, "选中后应发出命令");
        assert_eq!(*seen.borrow(), vec![1], "同值重选不应重复回调");
    }

    #[test]
    fn initial_selection_and_same_value_reselect_do_not_notify() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"])
            .selected(Some(1))
            .change_command(y901_ui::Command::app(
                "combo_box:select",
                y901_ui::json::Json::Null,
            ))
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        assert!(seen.borrow().is_empty(), "构造器预选不是用户变化");

        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        cb.shared.set(Some(1));
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Ignored);
        assert!(seen.borrow().is_empty());
        assert!(ctx.commands.is_empty());

        cb.shared.set(Some(2));
        assert_eq!(cb.event(&mut ctx, &UiEvent::Tick), EventResult::Redraw);
        assert_eq!(*seen.borrow(), vec![2]);
        assert_eq!(ctx.commands.len(), 1);
    }

    #[test]
    fn keyboard_selection_notifies_once_and_stops_at_boundaries() {
        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut cb = ComboBox::new("c", vec!["a", "b", "c"])
            .selected(Some(0))
            .change_command(y901_ui::Command::app(
                "combo_box:select",
                y901_ui::json::Json::Null,
            ))
            .on_change(move |index| sink.borrow_mut().push(index));
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(cb.selected_index(), Some(1));
        assert_eq!(*seen.borrow(), vec![1]);
        assert_eq!(ctx.commands.len(), 1, "键盘切换也应发出命令");

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(cb.selected_index(), Some(2));
        assert_eq!(*seen.borrow(), vec![1, 2]);
        assert_eq!(ctx.commands.len(), 2);

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Ignored,
            "到末项后不再变化"
        );
        assert_eq!(*seen.borrow(), vec![1, 2]);
        assert_eq!(ctx.commands.len(), 2, "边界按键不能重复发命令");

        assert_eq!(
            cb.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(*seen.borrow(), vec![1, 2, 1]);
        assert_eq!(ctx.commands.len(), 3);
    }

    /// 构造一个已布局的 ComboBox，并把它的列表弹出物取出来。
    fn popup_list(selected: Option<usize>, n: usize) -> ComboList {
        let items: Vec<String> = (0..n).map(|i| format!("item{i}")).collect();
        let mut list = ComboList {
            id: "c-list".to_string(),
            label: "城市".to_string(),
            items,
            selected,
            shared: Rc::new(Cell::new(None)),
            open: Rc::new(Cell::new(true)),
            highlight: selected.unwrap_or(0),
            width: 200.0,
            rect: Rect::ZERO,
            pressed: None,
            scale: 1.0,
        };
        let mut cache = y901_ui::layout::LayoutCache::new();
        list.arrange(
            Rect::new(0.0, 0.0, 200.0, 3.0 * ITEM_H),
            &Metrics,
            &mut cache,
        );
        list
    }

    fn key(k: y901_ui::Key) -> UiEvent {
        UiEvent::Key {
            key: k,
            modifiers: y901_ui::Modifiers::default(),
        }
    }

    #[test]
    fn escape_closes_without_changing_selection() {
        let mut list = popup_list(Some(1), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Escape)),
            EventResult::Redraw
        );
        assert_eq!(ctx.close_popup_requests.len(), 1, "Esc 应请求关闭浮层");
        assert_eq!(list.shared.get(), None, "Esc 不应改变选中");
    }

    #[test]
    fn down_moves_highlight_and_stops_at_bottom() {
        let mut list = popup_list(Some(0), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(list.highlight, 1);
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Redraw
        );
        assert_eq!(list.highlight, 2);
        // 已到最后一项：再按不动（停住，不循环）
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Down)),
            EventResult::Handled
        );
        assert_eq!(list.highlight, 2);
    }

    #[test]
    fn up_moves_highlight_and_stops_at_top() {
        let mut list = popup_list(Some(1), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(list.highlight, 0);
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Up)),
            EventResult::Handled
        );
        assert_eq!(list.highlight, 0);
    }

    /// 键盘高亮**必须真的画在屏幕上**（旧实现只改字段，屏幕上看不出 Enter 会选谁）。
    ///
    /// 断言用"偶数行"：斑马纹只给奇数行上底色，因此一个**偶数行**被填色只可能
    /// 来自键盘高亮 —— 这样即使斑马纹策略改了，这条用例仍然只测高亮。
    #[test]
    fn keyboard_highlight_is_actually_painted_on_an_even_row() {
        struct Rec {
            fills: std::cell::RefCell<Vec<(Rect, y901_ui::Color)>>,
        }
        impl TextMetrics for Rec {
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
        impl RenderCtx for Rec {
            fn size(&self) -> Size {
                Size::new(400.0, 400.0)
            }
            fn fill_rect(&mut self, r: Rect, c: y901_ui::Color) {
                self.fills.borrow_mut().push((r, c));
            }
            fn stroke_rect(&mut self, _r: Rect, _c: y901_ui::Color, _w: f32) {}
            fn draw_text(&mut self, _o: Pos, _t: &str, _s: &TextStyle) -> f32 {
                0.0
            }
            fn push_clip(&mut self, _r: Rect) {}
            fn pop_clip(&mut self) {}
            // 圆角填充会绕开 `fill_rect`：这里退化成矩形填充，好让断言只看"哪块被上了色"。
            fn fill_round_rect(&mut self, r: Rect, c: y901_ui::Color, _radius: f32) {
                self.fills.borrow_mut().push((r, c));
            }
            fn stroke_round_rect(&mut self, _r: Rect, _c: y901_ui::Color, _w: f32, _radius: f32) {}
        }

        // 不选中任何项，让"已选中"底色不参与；从 highlight=0（偶数行）开始。
        let mut list = popup_list(None, 4);
        let mut arranged = EventCtx::new(None, Size::new(400.0, 400.0));
        let _ = list.event(&mut arranged, &key(y901_ui::Key::Down)); // highlight=1（奇数行，有斑马纹）
        let mut ctx = Rec {
            fills: std::cell::RefCell::new(Vec::new()),
        };
        list.render(&mut ctx);
        let paints = ctx.fills.borrow();
        // 收集"被上过色的行矩形"（按 y 聚合）。
        let filled_rows: Vec<f32> = paints
            .iter()
            .filter(|(r, _)| r.h > 1.0 && r.w > 1.0)
            .map(|(r, _)| r.y)
            .collect();
        assert!(
            !filled_rows.is_empty(),
            "渲染必须至少画了列表背景与某一行的高亮"
        );
        let row_h = ITEM_H;
        let highlighted_y = list.item_rect(1).y;
        assert!(
            filled_rows
                .iter()
                .any(|y| (y - highlighted_y).abs() < row_h * 0.5),
            "键盘高亮的第 2 行（y≈{highlighted_y}）必须被涂色，实际涂色行：{filled_rows:?}"
        );
        // 对照：第 3 行（偶数行、未被高亮）不应被涂色 —— 斑马纹不会给它上色。
        let even_y = list.item_rect(2).y;
        assert!(
            !filled_rows.iter().any(|y| (y - even_y).abs() < 1.0),
            "未高亮的偶数行不该有底色（有的话说明断言抓错了对象）：{filled_rows:?}"
        );
    }

    #[test]
    fn enter_commits_highlighted_item_and_closes() {
        let mut list = popup_list(Some(0), 3);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        let _ = list.event(&mut ctx, &key(y901_ui::Key::Down));
        let _ = list.event(&mut ctx, &key(y901_ui::Key::Down));
        assert_eq!(
            list.event(&mut ctx, &key(y901_ui::Key::Enter)),
            EventResult::Redraw
        );
        assert_eq!(list.shared.get(), Some(2), "应提交高亮项");
        assert_eq!(ctx.close_popup_requests.len(), 1);
    }

    #[test]
    fn exposes_select_action() {
        let cb = ComboBox::new("c", vec!["a", "b"]);
        let acts = cb.semantics().actions;
        assert!(
            acts.iter().any(|a| a.name == "select"),
            "combo_box 应暴露 select"
        );
    }

    #[test]
    fn expand_and_collapse_actions_drive_popup_lifecycle() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));
        let closed = cb.semantics();
        assert_eq!(closed.expanded, Some(false));
        assert_eq!(closed.has_popup, Some(PopupKind::Listbox));
        assert!(closed.controls.is_empty());

        let expand = UiEvent::Action {
            name: "expand".to_string(),
            args: y901_ui::json::Json::Null,
        };
        assert_eq!(cb.event(&mut ctx, &expand), EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        assert_eq!(ctx.popup_requests.len(), 1, "expand 应挂载下拉浮层");
        let open = cb.semantics();
        assert_eq!(open.expanded, Some(true));
        assert_eq!(open.has_popup, Some(PopupKind::Listbox));
        assert_eq!(open.controls, vec!["c-list".to_string()]);

        // 已展开时重复 expand 必须幂等，不能再挂一层。
        assert_eq!(cb.event(&mut ctx, &expand), EventResult::Redraw);
        assert_eq!(ctx.popup_requests.len(), 1);

        let collapse = UiEvent::Action {
            name: "collapse".to_string(),
            args: y901_ui::json::Json::Null,
        };
        assert_eq!(cb.event(&mut ctx, &collapse), EventResult::Redraw);
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        let closed = cb.semantics();
        assert_eq!(closed.expanded, Some(false));
        assert_eq!(closed.has_popup, Some(PopupKind::Listbox));
        assert!(closed.controls.is_empty());
        assert_eq!(
            ctx.close_popup_requests,
            vec!["c-list".to_string()],
            "collapse 应请求关闭自己的浮层"
        );

        // 已闭合时 collapse 是空操作，不能重复发关闭请求。
        assert_eq!(cb.event(&mut ctx, &collapse), EventResult::Handled);
        assert_eq!(ctx.focus_request.as_deref(), Some("c"));
        assert_eq!(ctx.close_popup_requests.len(), 1);
    }

    #[test]
    fn enter_opens_popup_and_keyboard_selection_works_through_ui_tree() {
        use y901_ui::{Command, Flex, UiTree};

        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(
                ComboBox::new("c", vec!["低", "中", "高"])
                    .label("优先级")
                    .command(Command::app("priority", y901_ui::json::Json::Null))
                    .on_change(move |index| sink.borrow_mut().push(index)),
            )),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert!(tree.set_focus(Some("c".to_string())).is_ok());

        assert_eq!(
            tree.dispatch(&key(y901_ui::Key::Enter)),
            EventResult::Redraw
        );
        assert!(tree.has_popup(), "Enter 应打开下拉列表");
        assert_eq!(tree.focus(), Some("c-list"), "弹层打开后焦点应进入 listbox");
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        assert_eq!(tree.dispatch(&key(y901_ui::Key::Down)), EventResult::Redraw);
        assert_eq!(tree.dispatch(&key(y901_ui::Key::Down)), EventResult::Redraw);
        assert_eq!(
            tree.dispatch(&key(y901_ui::Key::Enter)),
            EventResult::Redraw
        );
        assert!(!tree.has_popup(), "Enter 确认后列表应关闭");
        assert_eq!(tree.focus(), Some("c"), "关闭后焦点应还给 ComboBox");

        let combo = tree
            .node_as_mut::<ComboBox>("c")
            .expect("ComboBox 应仍在树里");
        assert_eq!(
            combo.selected_index(),
            Some(2),
            "焦点恢复时就应吸收弹层回传的第三项（不能等 Tick）"
        );
        assert_eq!(combo.semantics().value, "高");
        assert_eq!(combo.semantics().expanded, Some(false));

        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1, "选中变化应只发一条命令");
        assert_eq!(*seen.borrow(), vec![2], "选中变化应只回调一次");
        assert!(
            matches!(&commands[0], Command::App { name, args }
                if name == "priority" && args.to_string().contains("\"index\":2")),
            "命令应携带最终选中项：{commands:?}"
        );
    }

    #[test]
    fn mouse_selection_closes_popup_through_the_tree() {
        use y901_ui::{Command, Flex, MouseButton, UiTree};

        let seen = Rc::new(RefCell::new(Vec::<usize>::new()));
        let sink = seen.clone();
        let mut tree = UiTree::new(Box::new(
            Flex::column("root").push(Box::new(
                ComboBox::new("c", vec!["低", "中", "高"])
                    .change_command(Command::app("priority", y901_ui::json::Json::Null))
                    .on_change(move |index| sink.borrow_mut().push(index)),
            )),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let box_rect = tree.rect_of("c").expect("ComboBox 已布局");
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(box_rect.x + 4.0, box_rect.y + 4.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos: Pos::new(box_rect.x + 4.0, box_rect.y + 4.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let popup = tree.popup_rect("c-list").expect("列表应已布局");

        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(popup.x + 8.0, popup.y + LIST_PAD + ITEM_H + 2.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos: Pos::new(popup.x + 8.0, popup.y + LIST_PAD + ITEM_H + 2.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(!tree.has_popup(), "鼠标选中后浮层应关闭");
        assert_eq!(tree.focus(), Some("c"), "关闭后焦点应还给 ComboBox");

        assert_eq!(
            tree.node_as_mut::<ComboBox>("c").unwrap().selected_index(),
            Some(1),
            "鼠标选中也应在焦点恢复时立即吸收"
        );
        assert_eq!(*seen.borrow(), vec![1], "鼠标选择应回调恰好一次");
        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1, "鼠标选择应只发一条命令");
        assert!(
            matches!(&commands[0], Command::App { name, args }
                if name == "priority" && args.to_string().contains("\"index\":1")),
            "命令应携带鼠标选中项：{commands:?}"
        );
    }

    #[test]
    fn disabled_combo_box_ignores_pointer_keyboard_and_expand_actions() {
        let mut cb = ComboBox::new("c", vec!["a", "b"]).disabled(true);
        let mut cache = LayoutCache::new();
        cb.arrange(Rect::new(0.0, 0.0, 200.0, BOX_H), &Metrics, &mut cache);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 400.0));

        for event in [
            UiEvent::MouseDown {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::MouseUp {
                pos: Pos::new(20.0, 10.0),
                button: y901_ui::MouseButton::Left,
                modifiers: Default::default(),
            },
            UiEvent::MouseMove {
                pos: Pos::new(20.0, 10.0),
            },
            UiEvent::MouseLeave,
            key(y901_ui::Key::Enter),
            key(y901_ui::Key::Down),
            UiEvent::Action {
                name: "expand".to_string(),
                args: y901_ui::Json::Null,
            },
        ] {
            assert_eq!(cb.event(&mut ctx, &event), EventResult::Ignored);
        }
        assert_eq!(cb.selected_index(), None);
        assert!(ctx.popup_requests.is_empty());
        assert!(ctx.pointer_capture.is_none());
        assert!(ctx.focus_request.is_none());
        assert!(ctx.commands.is_empty());
        assert!(cb.is_disabled());
        assert!(cb.semantics().disabled);
    }
}
