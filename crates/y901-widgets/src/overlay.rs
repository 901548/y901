//! 浮层组件：`Menu`（Overlay）与 `Dialog`（Modal）。
//!
//! 都设计成**全屏宿主**：应用把它们放进 `Stack`（所有子节点同尺寸），
//! 于是它们的 rect 就是整个视口 —— 这样"点外部关闭/吞掉"才有几何依据。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::{
    Command, Constraints, Edges, EventCtx, EventResult, FlexItem, Json, Pos, Rect, RenderCtx, Role,
    Semantics, Size, State, TextMetrics, TextStyle, UiEvent, Widget,
};

/// 菜单项高度（逻辑像素 × DPI 缩放）。
///
/// **为何是函数而非常量**：125% DPI 下正文字从 16→20px，
/// 而 `26.0` 的行高只剩 6px 余量 —— **字会顶边**。
fn item_h(scale: f32) -> f32 {
    26.0 * scale
}
/// 菜单面板内边距（逻辑像素 × DPI 缩放）。
fn pad(scale: f32) -> f32 {
    6.0 * scale
}

// ===================== Dialog 布局尺寸（随 DPI 缩放）=====================
//
// 下面四个对应 `Dialog::arrange` 里原本的两个 `GAP` 与按钮尺寸。
// **两个 `GAP` 是不同名意义**（一个纵向一个横向），故分开命名。
// `Dialog` 的几何 API（`panel_rect` 等）都是 `pub`，但**它们返回的是已安排好的 `Rect`**，
// 不需要 scale 参数 —— 所以**不加缓存**，布局里直接用 `m.scale()`。

/// Dialog 正文区子节点的**纵向**间距。
fn body_gap(scale: f32) -> f32 {
    8.0 * scale
}

/// Dialog 按钮条的**横向**间距。
fn btn_gap(scale: f32) -> f32 {
    8.0 * scale
}

/// Dialog 按钮宽度。
fn btn_w(scale: f32) -> f32 {
    88.0 * scale
}

/// Dialog 按钮高度（与 `btn_w` 同比例，避免"变宽不变高"）。
fn btn_h(scale: f32) -> f32 {
    28.0 * scale
}

/// Dialog **正文区顶部偏移**（= 标题区占的高度）。
///
/// 命名依据：`arrange` 里它被用于 `inner.y + 28.0` 与 `inner.h - 28.0 - bar_h`，
/// 即"从内边距顶部让出标题区"——**不是按钮高度**（按钮高是 `btn_h`）。
fn header_h(scale: f32) -> f32 {
    28.0 * scale
}

/// Dialog 按钮条**距面板底部**的边距。
fn footer_gap(scale: f32) -> f32 {
    16.0 * scale
}

/// Dialog 面板**相对父区域的最小留白**（屏幕边不贴边）。
///
/// 原式是 `panel_size.w.min(rect.w - 40.0)` —— **是尺寸上限的扣除量**，
/// 不是 `inset`（不会把面板往内挤，只是不让它超过 `rect.w - 40`）。
/// 125% DPI 下若不随 scale，面板会相对变大、贴近屏幕边。
fn dialog_margin(scale: f32) -> f32 {
    40.0 * scale
}

/// Dialog 面板**内边距**（`panel.inset(Edges::all(..))`）。
fn dialog_padding(scale: f32) -> f32 {
    16.0 * scale
}

/// Dialog **底部为按钮条预留的高度**（>0 表示有按钮）。
///
/// **与 `btn_h` 的关系（不合并）**：`btn_h` = 按钮自身高度（28）；
/// 本值 = 预留区（36）= 按钮高 + 上下留白，是**“给正文区让多少空间”的布局量**。
/// 两者相差 8px 且**语义不同**，若合并会失去“预留区可比按钮高”这一选项，所以**保持独立**。
fn bar_reserve(scale: f32) -> f32 {
    36.0 * scale
}

/// 选中回调类型。
type SelectCallback = Box<dyn Fn(usize, &str)>;

/// 下拉/右键菜单。作为浮层内容时需先调 `open()`——`render`/`event` 都以它为门。
pub struct Menu {
    /// 无障碍名称（读屏器念它）。空 = 不提供名称。
    a11y_label: String,
    id: String,
    items: Vec<String>,
    /// 触发时发给应用层的命令名。
    action: String,
    open: bool,
    /// 全屏 rect（宿主给的）。
    rect: Rect,
    /// 面板 rect（内容区）。
    panel: Rect,
    hover: Option<usize>,
    highlighted: usize,
    /// 每项是否禁用；与 `items` 等长。
    disabled: Vec<bool>,
    /// 指针按下中的项（配合指针捕获实现 press → release 选择）。
    pressed: Option<usize>,
    /// **DPI 缩放缓存**，唯一写入点是 `arrange`（`m.scale()`）。
    ///
    /// **唯一消费者是 [`Menu::item_rect_at`]** —— 它是 `&self` 公开方法，
    /// 拿不到 `ctx` / `metrics`，而返回的矩形必须与命中/绘制一致。
    ///
    /// **`event` / `render` 不读也不写它** —— 它们直接用 `ctx.scale()`，
    /// 不经过任何缓存（避免"何时写、何时过期"的隐式状态）。
    cached_scale: f32,
    item: FlexItem,
    /// 选中回调（与 `action` 并存：前者给应用层，后者给构造者）。
    on_select: Option<SelectCallback>,
    /// 打开态共享单元：宿主（如 MenuBar）据此在浮层关闭后清理视觉状态。
    open_state: Option<Rc<Cell<bool>>>,
}

impl Menu {
    /// 新建下拉菜单（初始关闭，命令名默认 `menu.select`）。
    ///
    /// 输入：`id`（树内唯一）。返回：空菜单（无选项）。
    /// 副作用：无。
    /// 无障碍名称（读屏器念的名字；空 = 不提供）。旧实现硬编码英文 `"menu"`。
    ///
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.a11y_label = text.into();
        self
    }

    /// 新建菜单。
    ///
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            a11y_label: String::new(),
            items: Vec::new(),
            action: "menu.select".to_string(),
            open: false,
            rect: Rect::ZERO,
            panel: Rect::ZERO,
            hover: None,
            highlighted: 0,
            disabled: Vec::new(),
            pressed: None,
            cached_scale: 1.0,
            item: FlexItem::default(),
            on_select: None,
            open_state: None,
        }
    }

    /// 观察打开/关闭状态。`open()` / `close()` / 析构都会同步这个单元。
    pub fn watch_open(mut self, state: Rc<Cell<bool>>) -> Self {
        self.open_state = Some(state);
        self
    }

    /// 设置菜单项（顺序即显示顺序）。
    ///
    /// 返回：自身。副作用：清空 `hover`，并把 `highlighted` 收敛到仍然存在的
    /// 最后一项；不会重置 `open`。
    pub fn items(mut self, items: Vec<String>) -> Self {
        self.items = items;
        self.disabled.resize(self.items.len(), false);
        self.hover = None;
        self.pressed = None;
        self.highlighted = self.highlighted.min(self.items.len().saturating_sub(1));
        self
    }

    /// 将若干菜单项标记为禁用（0 起始下标；越界忽略）。
    ///
    /// 禁用项不响应悬停、按下、键盘确认与 `select` 动作，并带
    /// `semantics().disabled = true`；不暴露 `select` 动作。
    pub fn disabled_items(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        self.disabled = vec![false; self.items.len()];
        for index in indices {
            if let Some(flag) = self.disabled.get_mut(index) {
                *flag = true;
            }
        }
        self.hover = None;
        self.pressed = None;
        if self.is_item_disabled(self.highlighted) {
            self.highlighted = self.first_enabled();
        }
        self
    }

    /// 运行时设置某一项是否禁用；返回是否真的发生变化。
    pub fn set_item_disabled(&mut self, index: usize, disabled: bool) -> bool {
        let Some(flag) = self.disabled.get_mut(index) else {
            return false;
        };
        if *flag == disabled {
            return false;
        }
        *flag = disabled;
        if disabled {
            if self.hover == Some(index) {
                self.hover = None;
            }
            if self.pressed == Some(index) {
                self.pressed = None;
            }
            if self.highlighted == index {
                self.highlighted = self.first_enabled();
            }
        }
        true
    }

    /// 第 `index` 项是否禁用；越界返回 `false`。
    pub fn is_item_disabled(&self, index: usize) -> bool {
        self.disabled.get(index).copied().unwrap_or(false)
    }

    fn first_enabled(&self) -> usize {
        (0..self.items.len())
            .find(|index| !self.is_item_disabled(*index))
            .unwrap_or(0)
    }

    /// 从 `from` 起按 `delta` 环形寻找下一个可用项；全禁用返回 `None`。
    fn step_enabled(&self, from: usize, delta: isize) -> Option<usize> {
        let len = self.items.len();
        if len == 0 {
            return None;
        }
        let mut index = from as isize;
        for _ in 0..len {
            index = (index + delta).rem_euclid(len as isize);
            let candidate = index as usize;
            if !self.is_item_disabled(candidate) {
                return Some(candidate);
            }
        }
        None
    }

    /// 选中菜单项时发给应用层的命令名（默认 `"menu.select"`）。
    ///
    /// 输入：命令名。返回：自身。
    /// 副作用：无。命令参数固定为 `{index, label}`；框架不认识这个名字，
    /// 由 `Host::command` 处理。
    pub fn action(mut self, name: impl Into<String>) -> Self {
        self.action = name.into();
        self
    }

    /// 选中某项时回调（参数：索引、标题）。
    ///
    /// 为什么需要它：`action` 把命令发给**应用层**，
    /// 而“右键菜单”往往只想在构造处接一个回调，不得不去应用层转一圈。
    pub fn on_select(mut self, f: impl Fn(usize, &str) + 'static) -> Self {
        self.on_select = Some(Box::new(f));
        self
    }

    /// 第 `i` 项的屏幕矩形（布局后有效）。
    ///
    /// 对外可见的理由：鼠标点选是菜单的主要交互，
    /// 使用方与测试需要知道"点哪里能命中第 i 项"，不应去猜。
    pub fn item_rect_at(&self, i: usize) -> Option<Rect> {
        if i >= self.items.len() {
            return None;
        }
        // **这里只能读缓存**：`&self` 公开方法拿不到 `ctx`，也拿不到 `metrics`。
        // 缓存的唯一作用就是让这个 API 与命中/绘制保持同一个 scale。
        Some(self.item_rect(i, self.cached_scale))
    }

    /// 确认选中第 `i` 项：先回调、再发命令、最后关闭自己与它所在的浮层。
    ///
    /// 为什么要 `request_close_popup`：菜单作为**浮层内容**时，`self.close()`
    /// 只改自己的 `open` 标志，浮层本身仍在树上——看起来就是"菜单没关掉"。
    fn commit_selection(&mut self, ctx: &mut EventCtx, i: usize) {
        if i >= self.items.len() || self.is_item_disabled(i) {
            return;
        }
        let label = self.items.get(i).cloned().unwrap_or_default();
        if let Some(cb) = self.on_select.as_ref() {
            cb(i, &label);
        }
        ctx.emit_app(
            self.action.clone(),
            Json::obj().set("index", i as u32).set("label", label),
        );
        ctx.request_close_popup(self.id.clone());
        self.close();
    }

    /// 打开菜单，并把高亮重置到第一项。
    ///
    /// 返回：无。副作用：无（不会自动聚焦；需要键盘导航时由应用层 `set_focus`）。
    pub fn open(&mut self) {
        self.open = true;
        self.highlighted = self.first_enabled();
        self.hover = None;
        self.pressed = None;
        if let Some(state) = self.open_state.as_ref() {
            state.set(true);
        }
    }

    /// 当前高亮的项下标（键盘 Up/Down 或悬停会改它）。
    ///
    /// 返回：`0..items.len()`；菜单为空时恒为 0。副作用：无。
    /// 注意：它是"键盘光标"不是"选中项"——选中要通过命令发给应用层。
    pub fn highlighted(&self) -> usize {
        self.highlighted.min(self.items.len().saturating_sub(1))
    }

    /// 关闭菜单，并清掉悬停态。
    ///
    /// 返回：无。副作用：无（不重置 `highlighted`，下次 `open` 会重置）。
    pub fn close(&mut self) {
        self.open = false;
        self.hover = None;
        self.pressed = None;
        if let Some(state) = self.open_state.as_ref() {
            state.set(false);
        }
    }

    /// 菜单是否已打开（关闭时不绘制、不命中、不进索引）。
    ///
    /// 返回：`true` = 可见可交互。副作用：无。
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 菜单面板的屏幕矩形（点击命中就看它）。
    pub fn panel_rect(&self) -> Rect {
        self.panel
    }

    /// 第 `index` 项的屏幕矩形。
    ///
    /// `scale` 由调用方传入：`arrange` 传 `metrics.scale()`、
    /// `event` / `render` 传 `ctx.scale()`、公开 API 由调用方自己给。
    /// **不存缓存字段** —— 它会引入"何时写、何时读、何时过期"的隐式状态。
    fn item_rect(&self, index: usize, scale: f32) -> Rect {
        let h = item_h(scale);
        Rect::new(
            self.panel.x,
            self.panel.y + pad(scale) + index as f32 * h,
            self.panel.w,
            h,
        )
    }
}

impl Widget for Menu {
    /// 向下转型：Host 运行时调 `open` / `close` 的唯一路径。
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role("menu")
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn focusable(&self) -> bool {
        true
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn measure(
        &mut self,
        _m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        c.constrain(c.max)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        // 面板尺寸随 DPI 缩放：arrange 自己有 `metrics`，直接用 `m.scale()`。
        let scale = m.scale();
        // **唯一写入点**：供 `item_rect_at`（公开 `&self` API）使用。
        self.cached_scale = scale;
        let w = (220.0 * scale).min((rect.w - 16.0 * scale).max(0.0));
        let h = pad(scale) * 2.0 + self.items.len() as f32 * item_h(scale);
        // 用统一的弹层摆放：下方放不下向上翻转，右侧放不下向左平移，
        // 且不会超出父区域（命中矩形与绘制矩形都派生自 `panel`，天然同步）。
        let anchor = Rect::new(rect.x + 16.0, rect.y + 16.0, 0.0, 0.0);
        self.panel = y901_ui::place_popup(anchor, y901_ui::Size::new(w, h), rect);
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn clip(&self) -> Option<Rect> {
        Some(self.rect)
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if !self.open {
            return EventResult::Ignored;
        }
        match event {
            // 语义动作：外部工具不需要坐标，直接选第 index 项
            UiEvent::Action { name, args } if name == "select" => {
                let Some(index) = args.get("index").and_then(|v| v.as_f64()) else {
                    return EventResult::Ignored;
                };
                if !index.is_finite()
                    || index.fract() != 0.0
                    || index < 0.0
                    || index >= self.items.len() as f64
                {
                    return EventResult::Ignored;
                }
                let i = index as usize;
                if self.is_item_disabled(i) {
                    return EventResult::Ignored;
                }
                self.commit_selection(ctx, i);
                // 关闭会改变 is_open：必须重建索引，否则该项仍留在 paint_order 里
                EventResult::Relayout
            }
            UiEvent::MouseMove { pos } => {
                // 命中与绘制都用 `ctx.scale()`（同一 trait 方法，同一后端实例）。
                let scale = ctx.scale();
                let hover = (0..self.items.len()).find(|i| {
                    !self.is_item_disabled(*i) && self.item_rect(*i, scale).contains(*pos)
                });
                if hover != self.hover {
                    self.hover = hover;
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseLeave => {
                self.pressed = None;
                if self.hover.take().is_some() {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseDown { pos, button, .. } => {
                let scale = ctx.scale();
                if *button == y901_ui::MouseButton::Left {
                    if let Some(i) =
                        (0..self.items.len()).find(|i| self.item_rect(*i, scale).contains(*pos))
                    {
                        if self.is_item_disabled(i) {
                            // 禁用项吞掉按下，但菜单保持打开（桌面菜单惯例）。
                            self.pressed = None;
                            return EventResult::Handled;
                        }
                        self.pressed = Some(i);
                        self.hover = Some(i);
                        ctx.set_pointer_capture(self.id.clone());
                        return EventResult::Redraw;
                    }
                }
                // 非左键、面板内空白或面板外：关闭菜单并吞掉点击，避免穿透到底层
                self.pressed = None;
                self.close();
                ctx.stop_propagation();
                EventResult::Relayout
            }
            UiEvent::MouseUp { pos, button, .. } => {
                let Some(i) = self.pressed.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                let scale = ctx.scale();
                if *button == y901_ui::MouseButton::Left
                    && !self.is_item_disabled(i)
                    && self.item_rect(i, scale).contains(*pos)
                {
                    self.commit_selection(ctx, i);
                    ctx.stop_propagation();
                    return EventResult::Relayout;
                }
                // 拖出目标后松手：取消选择，菜单保持打开。
                self.hover = (0..self.items.len()).find(|index| {
                    !self.is_item_disabled(*index) && self.item_rect(*index, scale).contains(*pos)
                });
                EventResult::Redraw
            }
            UiEvent::Key {
                key: y901_ui::Key::Escape,
                ..
            }
            | UiEvent::KeyRepeat {
                key: y901_ui::Key::Escape,
                ..
            } => {
                ctx.request_close_popup(self.id.clone());
                self.close();
                EventResult::Relayout
            }
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } if !self.items.is_empty() => {
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                match key {
                    y901_ui::Key::Down => {
                        self.highlighted = self
                            .step_enabled(self.highlighted, 1)
                            .unwrap_or(self.highlighted);
                        EventResult::Redraw
                    }
                    y901_ui::Key::Up => {
                        self.highlighted = self
                            .step_enabled(self.highlighted, -1)
                            .unwrap_or(self.highlighted);
                        EventResult::Redraw
                    }
                    y901_ui::Key::Enter => {
                        // 长按回车不能重复提交菜单命令。
                        if repeat {
                            return EventResult::Handled;
                        }
                        let i = self.highlighted.min(self.items.len() - 1);
                        if self.is_item_disabled(i) {
                            return EventResult::Handled;
                        }
                        self.commit_selection(ctx, i);
                        EventResult::Relayout
                    }
                    _ => EventResult::Ignored,
                }
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if !self.open {
            return;
        }
        // 半透明遮罩：视觉上把注意力收到菜单上
        ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.0, 0.0, 0.0, 0.25));

        let panel_style = ctx.theme().style(Role("panel"), State::Normal);
        ctx.fill_rect(self.panel, panel_style.bg);
        ctx.stroke_rect(self.panel, y901_ui::Color::rgba(0.35, 0.38, 0.45, 1.0), 1.0);

        let muted = ctx.theme().muted_text_color();
        let disabled_style = ctx.theme().style(Role::LIST_ITEM, State::Disabled);
        for (i, label) in self.items.iter().enumerate() {
            let r = self.item_rect(i, ctx.scale());
            let disabled = self.is_item_disabled(i);
            if !disabled
                && (self.hover == Some(i) || self.pressed == Some(i) || self.highlighted == i)
            {
                let hover = ctx.theme().style(Role::LIST_ITEM, State::Hovered);
                ctx.fill_rect(r, hover.bg);
            }
            let fg = if disabled {
                if disabled_style.fg.a > 0.0 {
                    disabled_style.fg
                } else {
                    muted
                }
            } else {
                ctx.theme().style(Role::LIST_ITEM, State::Normal).fg
            };
            let style = TextStyle::fg(fg);
            let line_h = ctx.line_height(&style);
            ctx.draw_text(
                Pos::new(
                    r.x + 10.0 * ctx.scale(),
                    r.y + ((r.h - line_h) * 0.5).max(0.0),
                ),
                label,
                &style,
            );
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.a11y_label.clone())
            .action_spec_named("select", y901_ui::InputKind::Number, "index")
            .state("open", self.open)
            .state("items", self.items.len() as u32);
        if let (true, Some(last)) = (self.open, self.items.len().checked_sub(1)) {
            let active = self.highlighted.min(last);
            sem = sem.active_descendant(format!("{}#item{}", self.id, active));
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        if !self.open {
            return Vec::new();
        }
        (0..self.items.len())
            .map(|i| {
                let mut sem = y901_ui::Semantics::default()
                    .exposed(true)
                    .label(self.items[i].clone())
                    .prop("index", i.to_string());
                if self.is_item_disabled(i) {
                    sem = sem.disabled(true);
                } else {
                    sem = sem.action("select");
                }
                if i == self.highlighted {
                    sem = sem.state("highlighted", true);
                }
                y901_ui::NodeInfo {
                    id: format!("{}#item{i}", self.id),
                    role: y901_ui::Role::MENU_ITEM,
                    rect: self.item_rect(i, self.cached_scale),
                    focused: false,
                    semantics: sem,
                    active_descendant: None,
                    children: Vec::new(),
                }
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        if !self.open {
            return None;
        }
        self.virtual_item(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if !self.open {
            return None;
        }
        let index = self.virtual_item(target)?;
        if self.is_item_disabled(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" => Some(UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", index as i32),
            }),
            _ => None,
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if let Some(state) = self.open_state.as_ref() {
            state.set(false);
        }
    }
}

impl Menu {
    /// 解析合成菜单项 id（`<id>#item<index>`）。
    fn virtual_item(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#item")?
            .parse()
            .ok()
    }
}

/// 模态对话框：吃掉所有外部点击，焦点由框架自动移入。
pub struct Dialog {
    id: String,
    title: String,
    children: Vec<Box<dyn Widget>>,
    rect: Rect,
    panel: Rect,
    open: bool,
    /// 底部按钮条：(文案, 动作名)。
    buttons: Vec<(String, String)>,
    /// 当前由键盘选中的按钮；`None` = 没有按钮。
    ///
    /// Dialog 自身是可聚焦的复合控件：焦点停在 Dialog 上时，方向键移动这个
    /// 下标、Enter/Space 激活。按钮的虚拟无障碍子节点由 `active_button` 通过
    /// `aria-activedescendant` 报出。
    active_button: Option<usize>,
    /// arrange 时算出的按钮矩形，与 buttons 一一对应。
    button_rects: Vec<Rect>,
    /// 每按钮是否禁用；与 `buttons` 等长。
    disabled_buttons: Vec<bool>,
    /// 当前悬停的按钮下标。
    hover_button: Option<usize>,
    /// 当前按下中的按钮下标（指针捕获期间）。
    pressed_button: Option<usize>,
    item: FlexItem,
    /// 面板尺寸（运行时可由 `set_size` 改；默认 420×220）。
    panel_size: Size,
    /// 外部注入的面板样式（`None` = 走主题）。
    panel_style: Option<crate::style::WidgetStyle>,
    /// 底部按钮样式（`None` = 走主题）。
    button_style: Option<crate::style::WidgetStyle>,
    /// 是否画全屏遮罩（`false` 时可作为普通弹窗挂在 popup 层）。
    scrim: bool,
}

impl Dialog {
    /// 新建模态对话框（初始关闭，无内容、无按钮）。
    ///
    /// 输入：`id`（树内唯一）、`title`（标题栏文字）。
    /// 返回：未挂载的对话框。副作用：无。
    /// 注意：打开后焦点被限制在子树内（Modal 作用域）。
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            children: Vec::new(),
            rect: Rect::ZERO,
            panel: Rect::ZERO,
            open: false,
            buttons: Vec::new(),
            active_button: None,
            button_rects: Vec::new(),
            disabled_buttons: Vec::new(),
            hover_button: None,
            pressed_button: None,
            item: FlexItem::default(),
            panel_size: Size::new(420.0, 220.0),
            panel_style: None,
            button_style: None,
            scrim: true,
        }
    }

    /// 追加一个内容子节点（按调用顺序纵向排列）。
    ///
    /// 返回：自身。副作用：无（每个子节点都会在 Dialog 的 `children_mut` 里被排布）。
    pub fn push(mut self, child: Box<dyn Widget>) -> Self {
        self.children.push(child);
        self
    }

    /// 打开对话框（Modal 层：吞外部点击、焦点限制在子树内）。
    ///
    /// 返回：无。副作用：无（框架在下一次布局时执行 `enforce_modal_focus`，
    /// 自动把焦点移到第一个可聚焦子节点）。
    pub fn open(&mut self) {
        self.open = true;
        self.hover_button = None;
        self.pressed_button = None;
        self.reset_active_button();
    }

    /// 运行时修改标题。
    ///
    /// 输入：新标题。返回：无。
    /// 副作用：只改字段——**不自动标脏**（组件碰不到 `UiTree`，这是分层原则）。
    /// 调用方随后必须 `tree.invalidate(id)`（标题不影响布局，不需要 mark_layout_dirty）。
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    /// 运行时替换按钮条。
    ///
    /// 输入：`(文案, 动作名)` 列表；动作名由应用层解释。
    /// 副作用：**清空 `button_rects`**（旧矩形与按钮数不匹配会导致命中错位），
    /// 等下一次 `arrange` 重建。**不自动标脏**：调用方随后必须
    /// `tree.mark_layout_dirty(id)` + `tree.invalidate(id)`（按钮数变化影响布局）。
    pub fn set_buttons(&mut self, buttons: Vec<(String, String)>) {
        self.buttons = buttons;
        self.button_rects.clear();
        self.disabled_buttons.resize(self.buttons.len(), false);
        self.hover_button = None;
        self.pressed_button = None;
        self.reset_active_button();
    }

    /// 当前键盘选中的按钮下标（诊断/测试用）。
    pub fn active_button(&self) -> Option<usize> {
        self.active_button
    }

    /// 没有可用按钮时清空选中项；否则选中最后一个未禁用按钮（常见的默认/主操作）。
    fn reset_active_button(&mut self) {
        self.active_button = (0..self.buttons.len())
            .rev()
            .find(|index| !self.is_button_disabled(*index));
    }

    fn move_active_button(&mut self, delta: i32) -> bool {
        let len = self.buttons.len();
        if len == 0 {
            return false;
        }
        let start = self
            .active_button
            .unwrap_or(if delta >= 0 { len - 1 } else { 0 }) as i32;
        let mut current = start;
        for _ in 0..len {
            current = (current + delta).rem_euclid(len as i32);
            let next = current as usize;
            if !self.is_button_disabled(next) {
                if self.active_button == Some(next) {
                    return false;
                }
                self.active_button = Some(next);
                return true;
            }
        }
        false
    }

    /// 激活按钮：发命令、请求关闭浮层、关闭自身。三条副作用在一个地方发生，
    /// 避免鼠标与键盘路径再次分叉。
    fn activate_button(&mut self, ctx: &mut EventCtx, index: usize) {
        if self.is_button_disabled(index) {
            return;
        }
        let Some((_, action)) = self.buttons.get(index) else {
            return;
        };
        let action = action.clone();
        ctx.emit_app(action, Json::obj());
        ctx.request_close_popup(self.id.clone());
        self.close();
    }

    /// 将若干按钮标记为禁用（0 起始下标；越界忽略）。
    pub fn disabled_buttons(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        self.disabled_buttons = vec![false; self.buttons.len()];
        for index in indices {
            if let Some(flag) = self.disabled_buttons.get_mut(index) {
                *flag = true;
            }
        }
        self.hover_button = None;
        self.pressed_button = None;
        self.reset_active_button();
        self
    }

    /// 运行时设置某一按钮是否禁用；返回是否真的发生变化。
    pub fn set_button_disabled(&mut self, index: usize, disabled: bool) -> bool {
        let Some(flag) = self.disabled_buttons.get_mut(index) else {
            return false;
        };
        if *flag == disabled {
            return false;
        }
        *flag = disabled;
        if disabled {
            if self.hover_button == Some(index) {
                self.hover_button = None;
            }
            if self.pressed_button == Some(index) {
                self.pressed_button = None;
            }
            if self.active_button == Some(index) {
                self.reset_active_button();
            }
        }
        true
    }

    /// 第 `index` 个按钮是否禁用；越界返回 `false`。
    pub fn is_button_disabled(&self, index: usize) -> bool {
        self.disabled_buttons.get(index).copied().unwrap_or(false)
    }

    /// 运行时清空全部子节点（并 `on_unmount` 它们）。
    ///
    /// 副作用：子节点被 drop；**不自动标脏**——调用方随后必须
    /// `tree.mark_layout_dirty(id)` + `tree.invalidate(id)`。
    pub fn clear_children(&mut self) {
        for mut child in self.children.drain(..) {
            child.on_unmount();
        }
    }

    /// 运行时追加子节点（纵向排列，见 `arrange`）。
    ///
    /// 副作用：新子节点**不会被自动 `on_mount`**（它还没进树）。
    /// 如果这个 Dialog 已在树里，请改用 `tree.add_node(dialog_id, child)`，
    /// 那条路径会挂载、判重、标脏并请求重排。本方法只用于"组装还没挂载的 Dialog"。
    pub fn push_child(&mut self, child: Box<dyn Widget>) {
        self.children.push(child);
    }

    /// 当前面板矩形（`arrange` 之后有效；未布局时是 `Rect::ZERO`）。
    ///
    /// 用途：测试与诊断（例如断言 `set_size` 真的生效）——不是渲染或命中路径。
    /// 注意它已经过窗口约束（`min(panel_size, 父矩形 - 40)`），因此可能小于
    /// `set_size` 传入的值。
    pub fn panel_rect(&self) -> Rect {
        self.panel
    }

    /// 运行时设置面板尺寸（clamp 到 200..=800 × 150..=600）。
    ///
    /// 输入：期望宽高（逻辑像素）。负值/NaN 会被 clamp 到下限。
    /// 副作用：只改字段——**不自动标脏**。调用方随后必须
    /// `tree.mark_layout_dirty(id)` + `tree.invalidate(id)`，否则新尺寸不会生效。
    /// 实际绘制尺寸还会被窗口约束：`min(panel_size, 父矩形 - 40)`。
    pub fn set_size(&mut self, width: f32, height: f32) {
        let clamp = |v: f32, lo: f32, hi: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                lo
            }
        };
        self.panel_size = Size::new(clamp(width, 200.0, 800.0), clamp(height, 150.0, 600.0));
    }

    /// 运行时设置打开状态（`open()` / `close()` 的二合一）。
    ///
    /// 副作用：只改字段。
    ///
    /// **调用方必须 `tree.invalidate_all()`**（不是 `invalidate(id)`）——
    /// `is_open` 变化影响全局 `paint_order` / `modal_root` / `focus_order`，
    /// 不只是该节点矩形。只标该节点会导致索引/焦点仍按旧状态（bug：焦点会跑进
    /// 已关闭的对话框）。同时需要 `tree.mark_layout_dirty(id)` 让索引重建。
    /// 注入面板样式（背景渐变/圆角/描边）。
    ///
    /// 输入：`Some(style)` = 覆盖；`None` = 回到主题。
    /// 注意：不会自动标脏（调用方需 `tree.invalidate(id)`）。
    pub fn set_panel_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        if self.panel_style == style {
            return false;
        }
        self.panel_style = style;
        true
    }

    /// 注入 Dialog 内部确认/取消按钮的样式。
    ///
    /// 与 [`Dialog::set_panel_style`] 一样不自动标脏；调用方随后必须
    /// `tree.invalidate(id)`。返回 `false` 表示样式未变化。
    pub fn set_button_style(&mut self, style: Option<crate::style::WidgetStyle>) -> bool {
        if self.button_style == style {
            return false;
        }
        self.button_style = style;
        true
    }

    /// 构建期直接设置按钮样式，等价于 `set_button_style(Some(style))`。
    pub fn button_style(mut self, style: crate::style::WidgetStyle) -> Self {
        self.button_style = Some(style);
        self
    }

    /// 关闭全屏遮罩（当它作为 `open_modal_popup` 的内容时，
    /// 遮罩已由浯层层统一绘制，再画一层会叠加变黑）。
    pub fn set_scrim(&mut self, on: bool) -> bool {
        if self.scrim == on {
            return false;
        }
        self.scrim = on;
        true
    }

    /// 直接设置开启状态（不重置高亮）；用于由宿主控制弹层生命周期。
    pub fn set_open(&mut self, open: bool) {
        if open && !self.open {
            self.reset_active_button();
        }
        if !open {
            self.hover_button = None;
            self.pressed_button = None;
        }
        self.open = open;
    }

    /// 子节点（inherent 版本，调用方不必 `use y901_ui::Widget`）。
    pub fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    /// 配置底部按钮条：`[("Cancel", "cancel"), ("OK", "ok")]`。
    pub fn buttons(mut self, buttons: Vec<(impl Into<String>, impl Into<String>)>) -> Self {
        self.buttons = buttons
            .into_iter()
            .map(|(label, action)| (label.into(), action.into()))
            .collect();
        self.disabled_buttons = vec![false; self.buttons.len()];
        self.reset_active_button();
        self
    }

    /// 关闭对话框（不触发 `on_close` 回调——`Dialog` 没有回调，
    /// 关闭动作通过命令发给应用层）。
    ///
    /// 返回：无。副作用：无。框架会把焦点还给之前的节点（若有）。
    pub fn close(&mut self) {
        self.open = false;
        self.hover_button = None;
        self.pressed_button = None;
    }

    /// 是否已打开（关闭时不绘制、不命中、不进索引）。
    ///
    /// 返回：`true` = 模态生效中。副作用：无。
    pub fn is_open(&self) -> bool {
        self.open
    }
}

impl Widget for Dialog {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role("dialog")
    }

    /// Dialog 自己是焦点停靠点：只含文本/按钮的对话框也必须能进入键盘路径。
    /// 焦点在 Dialog 上时用方向键选择按钮、Enter/Space 激活。
    fn focusable(&self) -> bool {
        self.open
    }

    /// 模态语义由 `is_modal` 表达（开着就阻塞底层）。
    ///
    /// `layer()` 保留 `Modal` 仅为可见性（画在最上层），不再驱动焦点限制。
    fn is_modal(&self) -> bool {
        self.open
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    /// 向下转型：`Host` 要在运行时调 `set_title` / `set_buttons` / `set_open`，
    /// 唯一的公开路径是 `tree.find_mut(id)?.as_any_mut()`（`UiTree` 不暴露具体类型）。
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn measure(
        &mut self,
        _m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        c.constrain(c.max)
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
        let margin = dialog_margin(m.scale());
        let w = self.panel_size.w.min(rect.w - margin);
        let h = self.panel_size.h.min(rect.h - margin);
        self.panel = Rect::new(
            rect.x + (rect.w - w) * 0.5,
            rect.y + (rect.h - h) * 0.5,
            w,
            h,
        );

        let inner = self.panel.inset(Edges::all(dialog_padding(m.scale())));
        // 底部预留按钮条（36px），body 相应缩短
        let bar_h = if self.buttons.is_empty() {
            0.0
        } else {
            bar_reserve(m.scale())
        };
        let header = header_h(m.scale());
        let body = Rect::new(
            inner.x,
            inner.y + header,
            inner.w,
            (inner.h - header - bar_h).max(0.0),
        );
        // 子节点纵向排列（**全部**，不是只有第一个）。
        //
        // 历史 bug：这里原本只 `children.first_mut()`，导致 `push_child` 追加的
        // 第二个子节点永远拿不到矩形（既不排布也不会被画在正确位置）。
        // 现在按顺序排：每个子节点先测高，再给剩余高度，累加间距；
        // 剩余高度不足时给 0（不 panic、不越过 body 底部）。
        {
            let gap = body_gap(m.scale());
            let mut y = body.y;
            for child in self.children.iter_mut() {
                let remaining = (body.bottom() - y).max(0.0);
                let size =
                    child.measure(m, Constraints::loose(Size::new(body.w, remaining)), cache);
                let h = size.h.min(remaining);
                child.arrange(Rect::new(body.x, y, body.w, h), m, cache);
                y += h + gap;
            }
        }

        // 按钮条：右对齐排布，等宽 88px，间距 8px
        self.button_rects.clear();
        if !self.buttons.is_empty() {
            let scale = m.scale();
            let bw = btn_w(scale);
            let bh = btn_h(scale);
            let gap = btn_gap(scale);
            let n = self.buttons.len() as f32;
            let total = n * bw + (n - 1.0) * gap;
            let mut x = inner.x + (inner.w - total).max(0.0);
            let y = self.panel.bottom() - footer_gap(scale) - bh;
            for _ in 0..self.buttons.len() {
                self.button_rects.push(Rect::new(x, y, bw, bh));
                x += bw + gap;
            }
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed_button = None;
        self.hover_button = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if !self.open {
            return EventResult::Ignored;
        }
        match event {
            // 语义动作：外部工具直接关闭对话框
            UiEvent::Action { name, .. } if name == "close" => {
                ctx.request_close_popup(self.id.clone());
                self.close();
                // is_open 变化必须触发重建：索引/脏区都基于"打开时"的快照，
                // 只 Redraw 会让关闭的节点继续留在 paint_order 里。
                EventResult::Relayout
            }
            // 语义动作：外部工具按索引激活按钮
            UiEvent::Action { name, args } if name == "select" => {
                let index = args.get("index").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                if index < 0.0 || index as usize >= self.buttons.len() {
                    return EventResult::Ignored;
                }
                if self.is_button_disabled(index as usize) {
                    return EventResult::Ignored;
                }
                self.activate_button(ctx, index as usize);
                EventResult::Relayout
            }
            // 按钮命中优先于"吞掉外部点击"
            UiEvent::MouseDown { pos, button, .. } => {
                // Capture 阶段不拦截，让子节点先看到事件
                if ctx.phase == y901_ui::EventPhase::Capture {
                    return EventResult::Ignored;
                }
                if let Some(index) = self.button_rects.iter().position(|r| r.contains(*pos)) {
                    if self.is_button_disabled(index) {
                        self.pressed_button = None;
                        return EventResult::Handled;
                    }
                    if *button == y901_ui::MouseButton::Left {
                        self.active_button = Some(index);
                        self.pressed_button = Some(index);
                        self.hover_button = Some(index);
                        ctx.set_pointer_capture(self.id.clone());
                        return EventResult::Redraw;
                    }
                    return EventResult::Handled;
                }
                // 面板内的点击放行给子节点；只吞面板外的
                if self.panel.contains(*pos) {
                    return EventResult::Ignored;
                }
                ctx.stop_propagation();
                EventResult::Handled
            }
            UiEvent::MouseUp { pos, button, .. } => {
                if ctx.phase == y901_ui::EventPhase::Capture {
                    return EventResult::Ignored;
                }
                let Some(index) = self.pressed_button.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                if *button == y901_ui::MouseButton::Left
                    && !self.is_button_disabled(index)
                    && self
                        .button_rects
                        .get(index)
                        .is_some_and(|r| r.contains(*pos))
                {
                    self.activate_button(ctx, index);
                    return EventResult::Relayout;
                }
                self.hover_button = self
                    .button_rects
                    .iter()
                    .enumerate()
                    .find(|(i, r)| !self.is_button_disabled(*i) && r.contains(*pos))
                    .map(|(i, _)| i);
                EventResult::Redraw
            }
            UiEvent::MouseMove { pos } => {
                if self.panel.contains(*pos) {
                    let hover = self
                        .button_rects
                        .iter()
                        .enumerate()
                        .find(|(i, r)| !self.is_button_disabled(*i) && r.contains(*pos))
                        .map(|(i, _)| i);
                    if hover != self.hover_button {
                        self.hover_button = hover;
                        return EventResult::Redraw;
                    }
                    return EventResult::Ignored;
                }
                self.hover_button = None;
                ctx.stop_propagation();
                EventResult::Handled
            }
            UiEvent::MouseLeave => {
                if self.hover_button.take().is_some() {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Wheel { pos, .. } => {
                // 面板内的事件交给子节点；只有面板外才吞掉
                if self.panel.contains(*pos) {
                    return EventResult::Ignored;
                }
                ctx.stop_propagation();
                EventResult::Handled
            }
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } => match key {
                y901_ui::Key::Escape => {
                    ctx.request_close_popup(self.id.clone());
                    self.close();
                    EventResult::Relayout
                }
                y901_ui::Key::Left | y901_ui::Key::Up => {
                    if self.move_active_button(-1) {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
                y901_ui::Key::Right | y901_ui::Key::Down => {
                    if self.move_active_button(1) {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
                y901_ui::Key::Enter | y901_ui::Key::Char(' ') => {
                    // 长按确认键不能反复激活按钮（会重复发命令）。
                    if matches!(event, UiEvent::KeyRepeat { .. }) {
                        return EventResult::Handled;
                    }
                    let Some(index) = self.active_button else {
                        return EventResult::Ignored;
                    };
                    if self.is_button_disabled(index) {
                        return EventResult::Handled;
                    }
                    self.activate_button(ctx, index);
                    EventResult::Relayout
                }
                _ => EventResult::Ignored,
            },
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if !self.open {
            return;
        }
        if self.scrim {
            ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.0, 0.0, 0.0, 0.55));
        }
        let panel_style = ctx.theme().style(Role("panel"), State::Normal);
        match self.panel_style {
            Some(style) if style.has_bg() => {
                style.paint_bg(ctx, self.panel);
                style.paint_border(ctx, self.panel);
            }
            _ => {
                ctx.fill_rect(self.panel, panel_style.bg);
                ctx.stroke_rect(self.panel, y901_ui::Color::rgba(0.40, 0.44, 0.52, 1.0), 1.0);
            }
        }
        let scale = ctx.scale();
        let title_style = TextStyle::fg(panel_style.fg);
        ctx.draw_text(
            Pos::new(self.panel.x + 16.0 * scale, self.panel.y + 10.0 * scale),
            &self.title,
            &title_style,
        );

        // 底部按钮条：颜色全部来自主题
        for (i, (label, _)) in self.buttons.iter().enumerate() {
            let Some(r) = self.button_rects.get(i) else {
                break;
            };
            let disabled = self.is_button_disabled(i);
            let active = self.active_button == Some(i) && !disabled;
            let pressed = self.pressed_button == Some(i) && !disabled;
            let hovered = self.hover_button == Some(i) && !disabled;
            let state = if disabled {
                State::Disabled
            } else if pressed {
                State::Pressed
            } else if active {
                State::Focused
            } else if hovered {
                State::Hovered
            } else {
                State::Normal
            };
            let style = ctx.theme().style(Role::BUTTON, state);
            if let Some(button_style) = self.button_style {
                if button_style.has_bg() {
                    button_style.paint_bg(ctx, *r);
                    button_style.paint_border(ctx, *r);
                } else {
                    ctx.fill_rect(*r, style.bg);
                }
            } else {
                ctx.fill_rect(*r, style.bg);
            }
            if active {
                ctx.stroke_rect(*r, style.fg, 2.0);
            }
            let text_style = TextStyle::fg(style.fg);
            let w = ctx.measure_text(label, &text_style).w;
            let line_h = ctx.line_height(&text_style);
            ctx.draw_text(
                Pos::new(r.x + (r.w - w) * 0.5, r.y + ((r.h - line_h) * 0.5).max(0.0)),
                label,
                &text_style,
            );
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.title.clone())
            .action("close")
            .state("open", self.open)
            .modal(self.open)
            .prop("buttons", self.buttons.len().to_string());
        if let Some(index) = self.active_button {
            sem = sem
                .active_descendant(format!("{}#button{index}", self.id))
                .action_spec_named("select", y901_ui::InputKind::Number, "index");
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        self.buttons
            .iter()
            .enumerate()
            .map(|(index, (label, action))| {
                let mut sem = y901_ui::Semantics::default()
                    .exposed(true)
                    .label(label.clone())
                    .prop("action", action.clone());
                if self.is_button_disabled(index) {
                    sem = sem.disabled(true);
                } else {
                    sem = sem.action("select");
                }
                if self.active_button == Some(index) {
                    sem = sem.state("active", true);
                }
                y901_ui::NodeInfo {
                    id: format!("{}#button{index}", self.id),
                    role: y901_ui::Role::BUTTON,
                    rect: self.button_rects.get(index).copied().unwrap_or(Rect::ZERO),
                    focused: false,
                    semantics: sem,
                    active_descendant: None,
                    children: Vec::new(),
                }
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        self.virtual_button(target).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let index = self.virtual_button(target)?;
        if self.is_button_disabled(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" => Some(UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", index as i32),
            }),
            _ => None,
        }
    }
}

impl Dialog {
    /// 解析合成按钮 id（`<id>#button<index>`）。
    fn virtual_button(&self, target: &str) -> Option<usize> {
        target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#button")?
            .parse()
            .ok()
    }
}

/// 便捷构造：菜单项命令。
pub fn menu_command(menu: &str, open: bool) -> Command {
    Command::node(menu, if open { "open" } else { "close" }, Json::obj())
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::Modifiers;
    use y901_ui::PointerCapture;

    struct Metrics(f32);

    impl TextMetrics for Metrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            self.0
        }
    }

    fn event_menu() -> Menu {
        let mut menu = Menu::new("menu").items(vec!["A".to_string(), "B".to_string()]);
        menu.rect = Rect::new(0.0, 0.0, 220.0, 100.0);
        menu.panel = Rect::new(0.0, 0.0, 220.0, 90.0);
        menu.cached_scale = 1.0;
        menu.open();
        menu
    }

    fn arranged_dialog(scale: f32) -> Dialog {
        let mut dialog =
            Dialog::new("dialog", "Confirm").buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
        let mut cache = LayoutCache::new();
        dialog.arrange(
            Rect::new(0.0, 0.0, 800.0, 600.0),
            &Metrics(scale),
            &mut cache,
        );
        dialog.open();
        dialog
    }

    fn center(rect: Rect) -> Pos {
        Pos::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
    }

    fn mouse_down(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button,
            modifiers: Modifiers::default(),
        }
    }

    fn mouse_up(pos: Pos, button: y901_ui::MouseButton) -> UiEvent {
        UiEvent::MouseUp {
            pos,
            button,
            modifiers: Modifiers::default(),
        }
    }

    fn app_command_names(ctx: &EventCtx) -> Vec<(&str, &Json)> {
        ctx.commands
            .iter()
            .map(|command| match command {
                Command::App { name, args } => (name.as_str(), args),
                other => panic!("expected app command, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn right_click_closes_without_committing_a_menu_item() {
        let mut menu = event_menu();
        let rect = menu.item_rect(0, 1.0);
        let pos = Pos::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        let mut ctx = EventCtx::new(None, Size::new(220.0, 100.0));

        assert_eq!(
            menu.event(
                &mut ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: y901_ui::MouseButton::Right,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Relayout
        );
        assert!(!menu.is_open());
        assert!(
            ctx.commands.is_empty(),
            "非左键只能关闭菜单，不得执行菜单项命令"
        );
    }

    #[test]
    fn select_action_rejects_non_finite_and_fractional_indices() {
        for value in [f64::NAN, f64::INFINITY, 0.5] {
            let mut menu = event_menu();
            let mut ctx = EventCtx::new(None, Size::new(220.0, 100.0));
            let result = menu.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: Json::obj().set("index", value),
                },
            );
            assert_eq!(result, EventResult::Ignored, "非法索引 {value:?} 必须拒绝");
            assert!(menu.is_open(), "非法索引不得关闭菜单");
            assert!(ctx.commands.is_empty(), "非法索引不得发命令");
        }
    }

    #[test]
    fn open_clears_stale_hover() {
        let mut menu = event_menu();
        menu.hover = Some(1);
        menu.highlighted = 1;

        menu.open();

        assert_eq!(menu.hover, None);
        assert_eq!(menu.highlighted(), 0);
    }

    #[test]
    fn closed_menu_has_no_virtual_items_or_active_descendant() {
        let mut menu = Menu::new("menu").items(vec!["A".to_string(), "B".to_string()]);
        assert!(menu.a11y_virtual_children().is_empty());
        assert!(menu.semantics().active_descendant.is_none());

        menu.open();
        assert_eq!(menu.a11y_virtual_children().len(), 2);
        assert_eq!(
            menu.semantics().active_descendant.as_deref(),
            Some("menu#item0")
        );
    }

    #[test]
    fn menu_selects_only_on_release_over_the_pressed_item() {
        let selected = Rc::new(Cell::new(None));
        let observed = Rc::clone(&selected);
        let mut menu = event_menu().on_select(move |index, _label| observed.set(Some(index)));
        let item = menu.item_rect(1, 1.0);
        let pos = center(item);

        let mut down_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut down_ctx, &mouse_down(pos, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert!(menu.is_open(), "按下不能提前提交并关闭菜单");
        assert_eq!(menu.pressed, Some(1));
        assert!(down_ctx.commands.is_empty());
        assert_eq!(
            down_ctx.pointer_capture,
            Some(PointerCapture::Capture("menu".to_string()))
        );
        assert_eq!(selected.get(), None);

        let mut up_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut up_ctx, &mouse_up(pos, y901_ui::MouseButton::Left)),
            EventResult::Relayout
        );
        assert!(!menu.is_open(), "松手提交后菜单必须关闭");
        assert_eq!(menu.pressed, None);
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));
        assert_eq!(up_ctx.close_popup_requests, vec!["menu".to_string()]);
        assert_eq!(selected.get(), Some(1));
        let commands = app_command_names(&up_ctx);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].0, "menu.select");
        assert_eq!(commands[0].1.get("index").and_then(Json::as_f64), Some(1.0));
        assert_eq!(commands[0].1.get("label").and_then(Json::as_str), Some("B"));
    }

    #[test]
    fn menu_release_outside_pressed_item_cancels_without_command() {
        let selected = Rc::new(Cell::new(None));
        let observed = Rc::clone(&selected);
        let mut menu = event_menu().on_select(move |index, _| observed.set(Some(index)));
        let item = menu.item_rect(0, 1.0);
        let pos = center(item);

        let mut ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut ctx, &mouse_down(pos, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        let mut up_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(
                &mut up_ctx,
                &mouse_up(Pos::new(400.0, 400.0), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        assert!(menu.is_open(), "拖出后松手只能取消按下，不能关闭菜单");
        assert_eq!(menu.pressed, None);
        assert_eq!(menu.hover, None);
        assert_eq!(selected.get(), None);
        assert!(up_ctx.commands.is_empty());
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));
    }

    #[test]
    fn menu_disabled_items_ignore_pointer_and_keyboard_and_report_disabled() {
        let mut menu = Menu::new("menu")
            .items(vec!["A".to_string(), "B".to_string(), "C".to_string()])
            .disabled_items([0, 2]);
        menu.rect = Rect::new(0.0, 0.0, 220.0, 120.0);
        menu.panel = Rect::new(0.0, 0.0, 220.0, 92.0);
        menu.cached_scale = 1.0;
        menu.open();
        assert_eq!(menu.highlighted(), 1, "打开时必须跳过禁用项");

        let disabled_rect = menu.item_rect(0, 1.0);
        let mut move_ctx = EventCtx::new(None, Size::new(220.0, 120.0));
        assert_eq!(
            menu.event(
                &mut move_ctx,
                &UiEvent::MouseMove {
                    pos: center(disabled_rect),
                },
            ),
            EventResult::Ignored
        );
        assert_eq!(menu.hover, None, "禁用项不得进入 hover");

        let mut down_ctx = EventCtx::new(None, Size::new(220.0, 120.0));
        assert_eq!(
            menu.event(
                &mut down_ctx,
                &mouse_down(center(disabled_rect), y901_ui::MouseButton::Left)
            ),
            EventResult::Handled
        );
        assert_eq!(menu.pressed, None, "禁用项不得进入 pressed");
        assert!(menu.is_open(), "点击禁用项应吞掉事件但保持菜单打开");
        assert_eq!(down_ctx.pointer_capture, None);
        assert!(down_ctx.commands.is_empty());

        let mut select_ctx = EventCtx::new(None, Size::new(220.0, 120.0));
        assert_eq!(
            menu.event(
                &mut select_ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: Json::obj().set("index", 0),
                },
            ),
            EventResult::Ignored
        );
        assert!(menu.is_open());
        assert!(select_ctx.commands.is_empty());

        let mut key_ctx = EventCtx::new(None, Size::new(220.0, 120.0));
        assert_eq!(
            menu.event(
                &mut key_ctx,
                &UiEvent::Key {
                    key: y901_ui::Key::Down,
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(
            menu.highlighted(),
            1,
            "下方向键应跳过末尾禁用项并回到唯一启用项"
        );

        let children = menu.a11y_virtual_children();
        assert_eq!(children.len(), 3);
        assert!(children[0].semantics.disabled);
        assert!(children[0].semantics.actions.is_empty());
        assert!(children[2].semantics.disabled);
        assert!(!children[1].semantics.disabled);
        assert!(children[1]
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "select"));
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::Null,
        };
        assert!(menu.a11y_virtual_event("menu#item0", &click).is_none());
        assert!(matches!(
            menu.a11y_virtual_event("menu#item1", &click),
            Some(UiEvent::Action { name, args })
                if name == "select"
                    && args.get("index").and_then(Json::as_f64) == Some(1.0)
        ));
    }

    #[test]
    fn dialog_activates_button_only_on_release_and_emits_action() {
        let mut dialog = arranged_dialog(1.0);
        assert_eq!(dialog.active_button(), Some(1));
        assert_eq!(
            dialog.a11y_virtual_event(
                "dialog#button0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                }
            ),
            Some(UiEvent::Action {
                name: "select".to_string(),
                args: Json::obj().set("index", 0),
            })
        );

        let cancel = dialog.button_rects[0];
        let ok = dialog.button_rects[1];
        let mut down_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(
                &mut down_ctx,
                &mouse_down(center(cancel), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        assert_eq!(dialog.active_button(), Some(0));
        assert_eq!(dialog.pressed_button, Some(0));
        assert!(dialog.is_open());
        assert!(down_ctx.commands.is_empty());
        assert_eq!(
            down_ctx.pointer_capture,
            Some(PointerCapture::Capture("dialog".to_string()))
        );

        let mut drag_up_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(
                &mut drag_up_ctx,
                &mouse_up(center(ok), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        assert!(dialog.is_open(), "拖到别的按钮松手不得激活任何按钮");
        assert_eq!(dialog.pressed_button, None);
        assert!(drag_up_ctx.commands.is_empty());
        assert_eq!(drag_up_ctx.pointer_capture, Some(PointerCapture::Release));

        let mut down_again = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(
                &mut down_again,
                &mouse_down(center(cancel), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        let mut up_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(
                &mut up_ctx,
                &mouse_up(center(cancel), y901_ui::MouseButton::Left)
            ),
            EventResult::Relayout
        );
        assert!(!dialog.is_open(), "在按下按钮上松手后必须关闭对话框");
        assert_eq!(up_ctx.close_popup_requests, vec!["dialog".to_string()]);
        let commands = app_command_names(&up_ctx);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].0, "cancel");
        assert_eq!(commands[0].1, &Json::obj());
    }

    #[test]
    fn dialog_disabled_buttons_skip_keyboard_pointer_and_semantics() {
        let mut dialog = Dialog::new("dialog", "Confirm")
            .buttons(vec![("A", "a"), ("B", "b"), ("C", "c"), ("D", "d")])
            .disabled_buttons([1]);
        let mut cache = LayoutCache::new();
        dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &Metrics(1.0), &mut cache);
        dialog.open();
        assert_eq!(dialog.active_button(), Some(3));

        let tab = |key| UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        };
        let mut left_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut left_ctx, &tab(y901_ui::Key::Left)),
            EventResult::Redraw
        );
        assert_eq!(dialog.active_button(), Some(2));
        let mut next_left = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut next_left, &tab(y901_ui::Key::Up)),
            EventResult::Redraw
        );
        assert_eq!(
            dialog.active_button(),
            Some(0),
            "左侧必须跳过索引 1 的禁用按钮"
        );
        let mut enter_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut enter_ctx, &tab(y901_ui::Key::Enter)),
            EventResult::Relayout
        );
        assert!(!dialog.is_open(), "Enter/Space 在启用项上必须激活");
        assert_eq!(
            app_command_names(&enter_ctx)
                .into_iter()
                .map(|(name, _)| name.to_string())
                .collect::<Vec<_>>(),
            vec!["a".to_string()]
        );

        let mut disabled_dialog = Dialog::new("dialog", "Confirm")
            .buttons(vec![("A", "a"), ("B", "b")])
            .disabled_buttons([0]);
        let mut cache = LayoutCache::new();
        disabled_dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &Metrics(1.0), &mut cache);
        disabled_dialog.open();
        let disabled_rect = disabled_dialog.button_rects[0];
        let mut down_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            disabled_dialog.event(
                &mut down_ctx,
                &mouse_down(center(disabled_rect), y901_ui::MouseButton::Left)
            ),
            EventResult::Handled
        );
        assert_eq!(disabled_dialog.pressed_button, None);
        assert_eq!(down_ctx.pointer_capture, None);
        assert!(down_ctx.commands.is_empty());
        assert!(disabled_dialog.is_open());

        let mut select_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            disabled_dialog.event(
                &mut select_ctx,
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: Json::obj().set("index", 0),
                }
            ),
            EventResult::Ignored
        );
        assert!(select_ctx.commands.is_empty());

        let children = disabled_dialog.a11y_virtual_children();
        assert!(children[0].semantics.disabled);
        assert!(children[0].semantics.actions.is_empty());
        assert!(!children[1].semantics.disabled);
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::Null,
        };
        assert!(disabled_dialog
            .a11y_virtual_event("dialog#button0", &click)
            .is_none());
    }

    #[test]
    fn dialog_swallows_outside_pointer_and_wheel_without_blocking_children() {
        let mut dialog = arranged_dialog(1.0);
        let inside = Pos::new(dialog.panel.x + 20.0, dialog.panel.y + 20.0);
        let outside = Pos::new(790.0, 590.0);

        let mut inside_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(
                &mut inside_ctx,
                &mouse_down(inside, y901_ui::MouseButton::Left)
            ),
            EventResult::Ignored
        );
        assert!(!inside_ctx.stop_propagation);

        let mut outside_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(
                &mut outside_ctx,
                &mouse_down(outside, y901_ui::MouseButton::Left)
            ),
            EventResult::Handled
        );
        assert!(outside_ctx.stop_propagation);

        let wheel = UiEvent::Wheel {
            pos: outside,
            delta: -1.0,
            mods: Modifiers::default(),
        };
        let mut wheel_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(dialog.event(&mut wheel_ctx, &wheel), EventResult::Handled);
        assert!(wheel_ctx.stop_propagation);
    }

    #[test]
    fn dialog_layout_scales_buttons_with_dpi() {
        let dialog = arranged_dialog(1.5);
        assert_eq!(dialog.button_rects.len(), 2);
        assert!((dialog.button_rects[0].w - 132.0).abs() < 0.01);
        assert!((dialog.button_rects[0].h - 42.0).abs() < 0.01);
        assert!(
            (dialog.button_rects[1].x - (dialog.button_rects[0].x + 132.0 + 12.0)).abs() < 0.01
        );
        let inner_right = dialog.panel.right() - 24.0;
        let last = dialog.button_rects[1];
        assert!((last.right() - inner_right).abs() < 0.01);
    }
}
