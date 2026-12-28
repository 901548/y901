//! 浮层组件：`Menu`（Overlay）与 `Dialog`（Modal）。
//!
//! 都设计成**全屏宿主**：应用把它们放进 `Stack`（所有子节点同尺寸），
//! 于是它们的 rect 就是整个视口 —— 这样"点外部关闭/吞掉"才有几何依据。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::theme::ThemeTokens;
use y901_ui::{
    Command, Constraints, Edges, EventCtx, EventResult, FlexItem, Json, Pos, Rect, RenderCtx, Role,
    Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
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

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn non_negative_metric(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

// ===================== Dialog 布局尺寸（ThemeTokens × DPI）=====================

fn body_gap(tokens: ThemeTokens, scale: f32) -> f32 {
    non_negative_metric(tokens.spacing.sm) * scale
}

fn btn_gap(tokens: ThemeTokens, scale: f32) -> f32 {
    non_negative_metric(tokens.control.gap) * scale
}

fn btn_w(tokens: ThemeTokens, scale: f32) -> f32 {
    (non_negative_metric(tokens.control.height) * 2.0 + non_negative_metric(tokens.spacing.xl))
        * scale
}

fn btn_h(tokens: ThemeTokens, scale: f32) -> f32 {
    non_negative_metric(tokens.control.height) * scale
}

fn header_h(tokens: ThemeTokens, scale: f32) -> f32 {
    non_negative_metric(tokens.control.height) * scale
}

fn dialog_margin(tokens: ThemeTokens, scale: f32) -> f32 {
    (non_negative_metric(tokens.spacing.xl) + non_negative_metric(tokens.spacing.lg)) * scale
}

fn dialog_padding(tokens: ThemeTokens, scale: f32) -> f32 {
    non_negative_metric(tokens.spacing.lg) * scale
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
    /// 当前焦点是否落在菜单上。
    focused: bool,
    /// 当前焦点是否来自键盘/程序化来源（`:focus-visible`）。
    focus_visible: bool,
    /// `arrange` 计算出的可见行数；`None` 表示测试/手工布局使用全部项目。
    visible_rows: Option<usize>,
    /// 当前滚动窗口的首个项目下标。
    scroll_top: usize,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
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
            focused: false,
            focus_visible: false,
            visible_rows: None,
            scroll_top: 0,
            typography: None,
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
        self.scroll_top = 0;
        self.highlighted = self.highlighted.min(self.items.len().saturating_sub(1));
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 菜单项文字走 styled 度量/绘制 hook；面板宽度与 `26px × DPI` 行高保持既有
    /// 命中几何，文字颜色仍来自主题状态（含禁用态）。与 `TextLabel::typography`
    /// 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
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
        self.ensure_highlight_visible();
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
        self.ensure_highlight_visible();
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

    fn last_enabled(&self) -> usize {
        (0..self.items.len())
            .rev()
            .find(|index| !self.is_item_disabled(*index))
            .unwrap_or(0)
    }

    fn has_enabled_item(&self) -> bool {
        self.items
            .iter()
            .enumerate()
            .any(|(index, _)| !self.is_item_disabled(index))
    }

    fn visible_rows_or_all(&self) -> usize {
        self.visible_rows
            .unwrap_or(self.items.len())
            .min(self.items.len())
    }

    fn visible_range(&self) -> std::ops::Range<usize> {
        let rows = self.visible_rows_or_all();
        if rows == 0 {
            return 0..0;
        }
        let max_top = self.items.len().saturating_sub(rows);
        let start = self.scroll_top.min(max_top);
        start..start + rows
    }

    fn is_item_visible(&self, index: usize) -> bool {
        self.visible_range().contains(&index)
    }

    fn ensure_highlight_visible(&mut self) {
        let Some(rows) = self.visible_rows else {
            return;
        };
        if rows == 0 || self.items.is_empty() {
            self.scroll_top = 0;
            return;
        }
        let rows = rows.min(self.items.len());
        let highlight = self.highlighted.min(self.items.len() - 1);
        if highlight < self.scroll_top {
            self.scroll_top = highlight;
        } else if highlight >= self.scroll_top.saturating_add(rows) {
            self.scroll_top = highlight + 1 - rows;
        }
        self.scroll_top = self.scroll_top.min(self.items.len().saturating_sub(rows));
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
        if i >= self.items.len() || (self.visible_rows.is_some() && !self.is_item_visible(i)) {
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
        self.scroll_top = 0;
        self.ensure_highlight_visible();
        self.hover = None;
        self.pressed = None;
        if let Some(state) = self.open_state.as_ref() {
            state.set(true);
        }
    }

    /// 当前高亮的项下标（键盘导航或悬停会改它）。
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
        let row = index.saturating_sub(self.scroll_top);
        Rect::new(
            self.panel.x,
            self.panel.y + pad(scale) + row as f32 * h,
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
        // 打开的菜单是仍可被 Escape/外部点击取消的浮层容器；即使所有菜单项都
        // 被禁用，也必须能接收焦点与关闭手势，不能把用户困在浮层里。具体项
        // 是否可选仍由 `has_enabled_item` / 每项 disabled 状态约束。
        self.open
    }

    fn is_disabled(&self) -> bool {
        // 只把关闭态视为禁用。开放中的菜单即使没有可用项，也仍需通过树级
        // 门控接收 Escape 与外部 MouseDown 来正常关闭（P6.5 门控不能吞掉它）。
        !self.open
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        crate::style::popup_ink_overflow(metrics, self.typography.as_ref())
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
        let scale = normalized_scale(m.scale());
        // **唯一写入点**：供 `item_rect_at`（公开 `&self` API）使用。
        self.cached_scale = scale;
        let w = (220.0 * scale).min((rect.w - 16.0 * scale).max(0.0));
        let row_h = item_h(scale).max(1.0);
        let available_rows = (((rect.h - pad(scale) * 2.0).max(0.0)) / row_h).floor() as usize;
        let rows = available_rows.min(self.items.len());
        self.visible_rows = Some(rows);
        self.ensure_highlight_visible();
        let h = pad(scale) * 2.0 + rows as f32 * row_h;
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
        self.hover = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if !self.open {
            return EventResult::Ignored;
        }
        match event {
            UiEvent::Focus(focused) => {
                if *focused && !self.focusable() {
                    ctx.veto_focus();
                    return EventResult::Handled;
                }
                let visible = *focused && ctx.is_focus_visible();
                let changed = self.focused != *focused || self.focus_visible != visible;
                self.focused = *focused;
                self.focus_visible = visible;
                if *focused {
                    self.ensure_highlight_visible();
                } else {
                    self.pressed = None;
                }
                if changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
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
                let hover = self.visible_range().find(|i| {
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
                let had_press = self.pressed.take().is_some();
                let had_hover = self.hover.take().is_some();
                if had_press {
                    ctx.release_pointer_capture();
                }
                if had_hover || had_press {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseDown { pos, button, .. } => {
                let scale = ctx.scale();
                if *button == y901_ui::MouseButton::Left {
                    if let Some(i) = self
                        .visible_range()
                        .find(|i| self.item_rect(*i, scale).contains(*pos))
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
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                let Some(i) = self.pressed.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                let scale = ctx.scale();
                if !self.is_item_disabled(i) && self.item_rect(i, scale).contains(*pos) {
                    self.commit_selection(ctx, i);
                    ctx.stop_propagation();
                    return EventResult::Relayout;
                }
                // 拖出目标后松手：取消选择，菜单保持打开。
                self.hover = self.visible_range().find(|index| {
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
                        self.ensure_highlight_visible();
                        EventResult::Redraw
                    }
                    y901_ui::Key::Up => {
                        self.highlighted = self
                            .step_enabled(self.highlighted, -1)
                            .unwrap_or(self.highlighted);
                        self.ensure_highlight_visible();
                        EventResult::Redraw
                    }
                    y901_ui::Key::Home => {
                        self.highlighted = self.first_enabled();
                        self.ensure_highlight_visible();
                        EventResult::Redraw
                    }
                    y901_ui::Key::End => {
                        self.highlighted = self.last_enabled();
                        self.ensure_highlight_visible();
                        EventResult::Redraw
                    }
                    y901_ui::Key::Enter | y901_ui::Key::Char(' ') => {
                        // 长按确认键不能重复提交菜单命令。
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
        let scale = normalized_scale(ctx.scale());
        let tokens = *ctx.theme().tokens();
        let radius = non_negative_metric(tokens.radius.md) * scale;
        let border_width = non_negative_metric(tokens.border.width) * scale;
        let ring_radius = radius;
        // 半透明遮罩：视觉上把注意力收到菜单上
        ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.0, 0.0, 0.0, 0.25));

        // 阴影在遮罩之上、面板背景之下绘制，避免压暗面板内容。
        crate::style::paint_popup_shadow(ctx, self.panel, radius);
        let panel_style = ctx.theme().style(Role("panel"), State::Normal);
        let border_color = ctx.theme().divider_color();
        ctx.fill_round_rect(self.panel, panel_style.bg, radius);
        if border_width > 0.0 {
            ctx.stroke_round_rect(self.panel, border_color, border_width, radius);
        }
        ctx.push_clip(self.panel);

        let muted = ctx.theme().muted_text_color();
        let disabled_style = ctx.theme().style(Role::LIST_ITEM, State::Disabled);
        for i in self.visible_range() {
            let Some(label) = self.items.get(i) else {
                continue;
            };
            let r = self.item_rect(i, scale);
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
            let style = match &self.typography {
                Some(typography) => crate::style::typography_text_style(typography, fg),
                None => TextStyle::fg(fg),
            };
            let line_h = match &self.typography {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&style),
            };
            let origin = Pos::new(r.x + 10.0 * scale, r.y + ((r.h - line_h) * 0.5).max(0.0));
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(origin, label, &style, typography);
                }
                None => {
                    ctx.draw_text(origin, label, &style);
                }
            }
            if !disabled && i == self.highlighted && self.focused && self.focus_visible {
                crate::style::paint_focus_ring(ctx, r, ring_radius);
            }
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.a11y_label.clone())
            .disabled(!self.open)
            .state("open", self.open)
            .state("items", self.items.len() as u32);
        if self.open && self.has_enabled_item() {
            sem = sem.action_spec_named("select", y901_ui::InputKind::Number, "index");
        }
        if let (true, Some(last)) = (self.open, self.items.len().checked_sub(1)) {
            let active = self.highlighted.min(last);
            if self.is_item_visible(active) && !self.is_item_disabled(active) {
                sem = sem.active_descendant(format!("{}#item{}", self.id, active));
            }
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        if !self.open {
            return Vec::new();
        }
        self.visible_range()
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
        let index = self.virtual_item(target)?;
        self.is_item_visible(index).then(|| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if !self.open {
            return None;
        }
        let index = self.virtual_item(target)?;
        if !self.is_item_visible(index) || self.is_item_disabled(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "select" => {
                Some(UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::obj().set("index", index as i32),
                })
            }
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
        let index = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#item")?
            .parse()
            .ok()?;
        (index < self.items.len()).then_some(index)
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
    /// 是否持有键盘焦点（由 `UiEvent::Focus` 镜像）。
    focused: bool,
    /// 焦点环是否可见（`:focus-visible`）。
    focus_visible: bool,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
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
            focused: false,
            focus_visible: false,
            typography: None,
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
        if !self.open {
            self.focused = false;
            self.focus_visible = false;
        }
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
        if self.pressed_button.take().is_some() {
            ctx.release_pointer_capture();
        }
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

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 标题与底部按钮文字走 styled 度量/绘制 hook；标题栏和按钮行在 styled 行高
    /// 超过主题控件高度时随之增高，不改变未设置时的既有几何。文字颜色仍来自
    /// 主题状态。与 `TextLabel::typography` 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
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
            self.focused = false;
            self.focus_visible = false;
            self.reset_active_button();
        }
        if !open {
            self.hover_button = None;
            self.pressed_button = None;
            self.focused = false;
            self.focus_visible = false;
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
        self.focused = false;
        self.focus_visible = false;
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

    /// opt-in Typography 下的墨迹溢出（脏区外扩用）；未设置时保持默认 `None`。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        crate::style::popup_ink_overflow(metrics, self.typography.as_ref())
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
        let scale = normalized_scale(m.scale());
        let tokens = m.theme_tokens();
        let margin = dialog_margin(tokens, scale);
        let available_w = if rect.w.is_finite() {
            (rect.w - margin).max(0.0)
        } else {
            0.0
        };
        let available_h = if rect.h.is_finite() {
            (rect.h - margin).max(0.0)
        } else {
            0.0
        };
        let w = self.panel_size.w.max(0.0).min(available_w);
        let h = self.panel_size.h.max(0.0).min(available_h);
        self.panel = Rect::new(
            rect.x + (rect.w - w) * 0.5,
            rect.y + (rect.h - h) * 0.5,
            w,
            h,
        );

        let inner = self.panel.inset(Edges::all(dialog_padding(tokens, scale)));
        let (button_rects, bar_h) = self.layout_button_rects(inner, tokens, scale, m);
        let header = match &self.typography {
            Some(typography) => {
                let line_h = m.line_height_styled(typography);
                let line_h = if line_h.is_finite() {
                    line_h.max(0.0)
                } else {
                    0.0
                };
                header_h(tokens, scale).max(line_h)
            }
            None => header_h(tokens, scale),
        };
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
            let gap = body_gap(tokens, scale);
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

        self.button_rects = button_rects;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn pointer_capture_lost(&mut self) {
        self.pressed_button = None;
        self.hover_button = None;
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Focus(false)) {
            let changed = self.focused || self.focus_visible || self.pressed_button.is_some();
            self.focused = false;
            self.focus_visible = false;
            if self.pressed_button.take().is_some() {
                ctx.release_pointer_capture();
            }
            return if changed {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }
        if !self.open {
            if matches!(event, UiEvent::Focus(true)) {
                self.focused = false;
                self.focus_visible = false;
                ctx.veto_focus();
                return EventResult::Handled;
            }
            return EventResult::Ignored;
        }
        match event {
            // 语义动作：外部工具直接关闭对话框
            UiEvent::Action { name, .. } if name == "close" => {
                if self.pressed_button.take().is_some() {
                    ctx.release_pointer_capture();
                }
                ctx.request_close_popup(self.id.clone());
                self.close();
                // is_open 变化必须触发重建：索引/脏区都基于"打开时"的快照，
                // 只 Redraw 会让关闭的节点继续留在 paint_order 里。
                EventResult::Relayout
            }
            // 语义动作：外部工具按索引激活按钮
            UiEvent::Action { name, args } if name == "select" => {
                let Some(index) = args.get("index").and_then(Json::as_f64) else {
                    return EventResult::Ignored;
                };
                if !index.is_finite()
                    || index.fract() != 0.0
                    || index < 0.0
                    || index >= self.buttons.len() as f64
                {
                    return EventResult::Ignored;
                }
                let index = index as usize;
                if self.is_button_disabled(index) {
                    return EventResult::Ignored;
                }
                self.activate_button(ctx, index);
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
                        ctx.request_focus(self.id.clone());
                        self.focus_visible = false;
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
            UiEvent::MouseUp {
                pos,
                button: y901_ui::MouseButton::Left,
                ..
            } => {
                if ctx.phase == y901_ui::EventPhase::Capture {
                    return EventResult::Ignored;
                }
                let Some(index) = self.pressed_button.take() else {
                    return EventResult::Ignored;
                };
                ctx.release_pointer_capture();
                if !self.is_button_disabled(index)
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
                let had_hover = self.hover_button.take().is_some();
                let had_press = self.pressed_button.take().is_some();
                if had_press {
                    ctx.release_pointer_capture();
                }
                if had_hover || had_press {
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
                    if self.pressed_button.take().is_some() {
                        ctx.release_pointer_capture();
                    }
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
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if !self.open {
            return;
        }
        let tokens = *ctx.theme().tokens();
        let scale = normalized_scale(ctx.scale());
        if self.scrim {
            ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.0, 0.0, 0.0, 0.55));
        }
        let panel_style = ctx.theme().style(Role("panel"), State::Normal);
        let panel_radius = non_negative_metric(tokens.radius.lg) * scale;
        let shadow_radius = match self.panel_style {
            Some(style) if style.radius.is_finite() => style.radius.max(0.0),
            Some(_) => 0.0,
            None => panel_radius,
        };
        crate::style::paint_popup_shadow(ctx, self.panel, shadow_radius);
        match self.panel_style {
            Some(style) => {
                if style.has_bg() {
                    style.paint_bg(ctx, self.panel);
                } else if style.radius.max(0.0) > 0.0 {
                    ctx.fill_round_rect(self.panel, panel_style.bg, style.radius.max(0.0));
                } else {
                    ctx.fill_rect(self.panel, panel_style.bg);
                }
                style.paint_border(ctx, self.panel);
            }
            None => {
                ctx.fill_round_rect(self.panel, panel_style.bg, panel_radius);
                let border = if panel_style.border.a > 0.0 {
                    panel_style.border
                } else {
                    ctx.theme().divider_color()
                };
                let border_width = non_negative_metric(tokens.border.width) * scale;
                if border_width > 0.0 {
                    ctx.stroke_round_rect(self.panel, border, border_width, panel_radius);
                }
            }
        }
        let padding = dialog_padding(tokens, scale);
        let title_style = match &self.typography {
            Some(typography) => crate::style::typography_text_style(typography, panel_style.fg),
            None => TextStyle::fg(panel_style.fg),
        };
        let line_h = match &self.typography {
            Some(typography) => ctx.line_height_styled(typography),
            None => ctx.line_height(&title_style),
        };
        let header = match &self.typography {
            Some(_) => header_h(tokens, scale).max(line_h),
            None => header_h(tokens, scale),
        };
        let title_clip = Rect::new(
            self.panel.x + padding,
            self.panel.y + padding,
            (self.panel.w - padding * 2.0).max(0.0),
            header.max(line_h),
        );
        ctx.push_clip(title_clip);
        let title_origin = Pos::new(
            title_clip.x,
            title_clip.y + ((header - line_h) * 0.5).max(0.0),
        );
        match &self.typography {
            Some(typography) => {
                ctx.draw_text_styled(title_origin, &self.title, &title_style, typography);
            }
            None => {
                ctx.draw_text(title_origin, &self.title, &title_style);
            }
        }
        ctx.pop_clip();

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
            let radius = self
                .button_style
                .map(|style| style.radius.max(0.0))
                .unwrap_or_else(|| non_negative_metric(tokens.radius.md) * scale);
            if disabled {
                ctx.push_opacity(tokens.disabled_alpha());
            }
            if let Some(button_style) = self.button_style {
                if button_style.has_bg() {
                    button_style.paint_bg(ctx, *r);
                } else if radius > 0.0 {
                    ctx.fill_round_rect(*r, style.bg, radius);
                } else {
                    ctx.fill_rect(*r, style.bg);
                }
                button_style.paint_border(ctx, *r);
            } else if radius > 0.0 {
                ctx.fill_round_rect(*r, style.bg, radius);
            } else {
                ctx.fill_rect(*r, style.bg);
            }
            if self.button_style.is_none()
                && style.border.a > 0.0
                && non_negative_metric(tokens.border.width) > 0.0
            {
                ctx.stroke_round_rect(
                    *r,
                    style.border,
                    non_negative_metric(tokens.border.width) * scale,
                    radius,
                );
            }
            if active && self.focused && self.focus_visible {
                crate::style::paint_focus_ring(ctx, *r, radius);
            }
            let (text_style, w, line_h) = match &self.typography {
                Some(typography) => {
                    let text_style = crate::style::typography_text_style(typography, style.fg);
                    let w = ctx.measure_text_styled(label, typography).w;
                    let line_h = ctx.line_height_styled(typography);
                    (text_style, w, line_h)
                }
                None => {
                    let text_style = TextStyle::fg(style.fg);
                    let w = ctx.measure_text(label, &text_style).w;
                    let line_h = ctx.line_height(&text_style);
                    (text_style, w, line_h)
                }
            };
            let origin = Pos::new(r.x + (r.w - w) * 0.5, r.y + ((r.h - line_h) * 0.5).max(0.0));
            ctx.push_clip(*r);
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(origin, label, &text_style, typography);
                }
                None => {
                    ctx.draw_text(origin, label, &text_style);
                }
            }
            ctx.pop_clip();
            if disabled {
                ctx.pop_opacity();
            }
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.title.clone())
            .state("open", self.open)
            .modal(self.open)
            .prop("buttons", self.buttons.len().to_string());
        if self.open {
            sem = sem.action("close");
            if let Some(index) = self
                .active_button
                .filter(|index| !self.is_button_disabled(*index))
            {
                sem = sem
                    .active_descendant(format!("{}#button{index}", self.id))
                    .action_spec_named("select", y901_ui::InputKind::Number, "index");
            }
        }
        sem
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        if !self.open {
            return Vec::new();
        }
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
        if !self.open {
            return None;
        }
        self.virtual_button(target)
            .filter(|index| *index < self.buttons.len())
            .map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        if !self.open {
            return None;
        }
        let index = self.virtual_button(target)?;
        if index >= self.buttons.len() || self.is_button_disabled(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "select" => {
                Some(UiEvent::Action {
                    name: "select".to_string(),
                    args: y901_ui::Json::obj().set("index", index as i32),
                })
            }
            _ => None,
        }
    }
}

impl Dialog {
    fn layout_button_rects(
        &self,
        inner: Rect,
        tokens: ThemeTokens,
        scale: f32,
        metrics: &dyn TextMetrics,
    ) -> (Vec<Rect>, f32) {
        if self.buttons.is_empty() {
            return (Vec::new(), 0.0);
        }
        let available = if inner.w.is_finite() {
            inner.w.max(0.0)
        } else {
            0.0
        };
        let styled_line_h = match &self.typography {
            Some(typography) => {
                let line_h = metrics.line_height_styled(typography);
                if line_h.is_finite() {
                    line_h.max(0.0)
                } else {
                    0.0
                }
            }
            None => 0.0,
        };
        let legacy_text_style = TextStyle::default();
        let max_label_width = self
            .buttons
            .iter()
            .map(|(label, _)| match &self.typography {
                Some(typography) => metrics.measure_text_styled(label, typography).w,
                None => metrics.measure_text(label, &legacy_text_style).w,
            })
            .filter(|width| width.is_finite())
            .fold(0.0f32, f32::max);
        let min_width =
            max_label_width + 2.0 * non_negative_metric(tokens.control.padding_x) * scale;
        let natural_width = btn_w(tokens, scale).max(min_width);
        let gap = btn_gap(tokens, scale);
        let count = self.buttons.len();
        let mut chosen = None;
        for row_count in 1..=count {
            let per_row = count.div_ceil(row_count);
            let candidate = (available - (per_row - 1) as f32 * gap) / per_row as f32;
            if candidate >= min_width && candidate >= 0.0 {
                chosen = Some(natural_width.min(candidate));
                break;
            }
        }
        let width = chosen.unwrap_or_else(|| natural_width.min(available));
        let mut rows: Vec<(Vec<usize>, f32)> = Vec::new();
        for index in 0..count {
            let fits_current = rows
                .last()
                .is_some_and(|(_, row_width)| *row_width + gap + width <= available + 0.001);
            if fits_current {
                let (indices, row_width) = rows.last_mut().expect("row exists");
                indices.push(index);
                *row_width += gap + width;
            } else {
                rows.push((vec![index], width));
            }
        }

        let row_count = rows.len();
        let header = header_h(tokens, scale).max(styled_line_h);
        let max_bar_height = (inner.h - header).max(0.0);
        let styled_min_height = if self.typography.is_some() {
            styled_line_h + 2.0 * non_negative_metric(tokens.control.padding_y) * scale
        } else {
            0.0
        };
        let mut row_height = btn_h(tokens, scale).max(styled_min_height);
        let mut row_gap = gap;
        let desired_height = row_count as f32 * (row_height + row_gap);
        if desired_height > max_bar_height && desired_height > 0.0 {
            let factor = max_bar_height / desired_height;
            row_height *= factor;
            row_gap *= factor;
        }
        let row_pitch = row_height + row_gap;
        let reserve = row_count as f32 * row_pitch;
        let mut rects = vec![Rect::ZERO; count];
        for (row_index, (indices, row_width)) in rows.iter().enumerate() {
            let mut x = inner.right() - *row_width;
            let y = inner.bottom() - row_height - (row_count - 1 - row_index) as f32 * row_pitch;
            for index in indices {
                rects[*index] = Rect::new(x, y, width, row_height);
                x += width + gap;
            }
        }
        (rects, reserve)
    }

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
    use crate::typography_test_support::GaussianShadowCall;
    use y901_ui::layout::LayoutCache;
    use y901_ui::theme::{BorderTokens, ControlMetrics, FocusRing, RadiusTokens, SpacingTokens};
    use y901_ui::{Color, Modifiers, PointerCapture, Theme};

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

    struct ThemedMetrics {
        scale: f32,
        tokens: ThemeTokens,
    }

    impl TextMetrics for ThemedMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            self.tokens
        }
    }

    struct Probe {
        id: &'static str,
        rect: Rc<Cell<Rect>>,
    }

    impl Probe {
        fn new(id: &'static str) -> (Self, Rc<Cell<Rect>>) {
            let rect = Rc::new(Cell::new(Rect::ZERO));
            (
                Self {
                    id,
                    rect: Rc::clone(&rect),
                },
                rect,
            )
        }
    }

    impl Widget for Probe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            Size::new(
                if constraints.max.w.is_finite() {
                    constraints.max.w.max(0.0)
                } else {
                    0.0
                },
                if constraints.max.h.is_finite() {
                    constraints.max.h.max(0.0)
                } else {
                    0.0
                },
            )
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect.set(rect);
        }

        fn rect(&self) -> Rect {
            self.rect.get()
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    type GradientRecord = (Rect, Color, Color, (f32, f32), f32);

    struct PaintRecorder {
        theme: Theme,
        fills: Vec<(Rect, Color)>,
        round_fills: Vec<(Rect, Color, f32)>,
        gaussian_shadows: Vec<GaussianShadowCall>,
        paint_log: Vec<(&'static str, Rect)>,
        gradients: Vec<GradientRecord>,
        strokes: Vec<(Rect, Color, f32, f32)>,
        texts: Vec<(String, Pos, Color)>,
        opacity_pushes: Vec<f32>,
    }

    impl PaintRecorder {
        fn new(theme: Theme) -> Self {
            Self {
                theme,
                fills: Vec::new(),
                round_fills: Vec::new(),
                gaussian_shadows: Vec::new(),
                paint_log: Vec::new(),
                gradients: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                opacity_pushes: Vec::new(),
            }
        }
    }

    impl TextMetrics for PaintRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            14.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for PaintRecorder {
        fn size(&self) -> Size {
            Size::new(800.0, 600.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            self.round_fills.push((rect, color, radius));
            self.paint_log.push(("round", rect));
        }

        fn fill_gaussian_shadow(
            &mut self,
            rect: Rect,
            color: Color,
            radius: f32,
            offset: (f32, f32),
            sigma: f32,
        ) {
            self.gaussian_shadows
                .push((rect, color, radius, offset, sigma));
            self.paint_log.push(("shadow", rect));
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
            self.texts.push((text.to_string(), origin, style.fg));
            text.chars().count() as f32 * 7.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_pushes.push(opacity);
        }

        fn pop_opacity(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    fn custom_tokens() -> ThemeTokens {
        ThemeTokens {
            spacing: SpacingTokens {
                xs: 5.0,
                sm: 10.0,
                md: 14.0,
                lg: 20.0,
                xl: 30.0,
            },
            radius: RadiusTokens {
                sm: 3.0,
                md: 7.0,
                lg: 12.0,
            },
            border: BorderTokens {
                width: 3.0,
                emphasis: 5.0,
            },
            control: ControlMetrics {
                height: 40.0,
                padding_x: 14.0,
                padding_y: 8.0,
                gap: 10.0,
                icon_size: 18.0,
            },
            focus_ring: FocusRing {
                width: 4.0,
                offset: 2.0,
                color: Color::rgba(1.0, 0.2, 0.8, 1.0),
            },
            disabled_opacity: 0.35,
            ..ThemeTokens::DEFAULT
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
    fn menu_non_left_release_does_not_cancel_left_press() {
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
        assert_eq!(menu.pressed, Some(1));

        let mut right_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut right_ctx, &mouse_up(pos, y901_ui::MouseButton::Right)),
            EventResult::Ignored
        );
        assert_eq!(menu.pressed, Some(1), "非左键抬起不得取消左键按压");
        assert!(menu.is_open(), "非左键抬起不得关闭已按下的菜单");
        assert_eq!(selected.get(), None, "非左键抬起不得提交菜单项");
        assert!(right_ctx.commands.is_empty());
        assert!(right_ctx.pointer_capture.is_none());

        let mut up_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut up_ctx, &mouse_up(pos, y901_ui::MouseButton::Left)),
            EventResult::Relayout
        );
        assert_eq!(menu.pressed, None);
        assert!(!menu.is_open());
        assert_eq!(selected.get(), Some(1));
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));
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
        let canonical = UiEvent::Action {
            name: "select".to_string(),
            args: Json::Null,
        };
        assert!(matches!(
            menu.a11y_virtual_event("menu#item1", &canonical),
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
        assert_eq!(
            dialog.a11y_virtual_event(
                "dialog#button1",
                &UiEvent::Action {
                    name: "select".to_string(),
                    args: Json::Null,
                }
            ),
            Some(UiEvent::Action {
                name: "select".to_string(),
                args: Json::obj().set("index", 1),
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
        assert!((dialog.button_rects[0].h - 48.0).abs() < 0.01);
        assert!(
            (dialog.button_rects[1].x - (dialog.button_rects[0].x + 132.0 + 12.0)).abs() < 0.01
        );
        let inner_right = dialog.panel.right() - 24.0;
        let last = dialog.button_rects[1];
        assert!((last.right() - inner_right).abs() < 0.01);
    }

    #[test]
    fn dialog_layout_consumes_theme_tokens() {
        let tokens = custom_tokens();
        let metrics = ThemedMetrics { scale: 1.0, tokens };
        let mut dialog =
            Dialog::new("dialog", "Confirm").buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
        let mut cache = LayoutCache::new();
        dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &metrics, &mut cache);
        dialog.open();

        let inner = dialog.panel.inset(Edges::all(tokens.spacing.lg));
        let rects = &dialog.button_rects;
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].w, 110.0, "按钮宽度必须来自控件与间距令牌");
        assert_eq!(rects[0].h, tokens.control.height);
        assert_eq!(rects[1].x, rects[0].right() + tokens.control.gap);
        assert_eq!(rects[1].right(), inner.right());
        assert_eq!(rects[0].bottom(), rects[1].bottom());
    }

    #[test]
    fn dialog_narrow_panel_wraps_buttons_and_preserves_body() {
        let (probe, probe_rect) = Probe::new("probe");
        let mut dialog = Dialog::new("dialog", "Confirm")
            .buttons(vec![
                ("One", "one"),
                ("Two", "two"),
                ("Three", "three"),
                ("Four", "four"),
            ])
            .push(Box::new(probe));
        dialog.set_size(200.0, 220.0);
        let mut cache = LayoutCache::new();
        dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &Metrics(1.0), &mut cache);
        dialog.open();

        let tokens = ThemeTokens::DEFAULT;
        let inner = dialog.panel.inset(Edges::all(tokens.spacing.lg));
        let rects = &dialog.button_rects;
        assert_eq!(dialog.panel.w, 200.0);
        assert_eq!(rects.len(), 4);
        assert_eq!(rects[0].w, 80.0, "窄面板应缩窄按钮避免溢出");
        assert_eq!(rects[0].h, 32.0);
        assert_eq!(rects[0].y, rects[1].y);
        assert_eq!(rects[2].y, rects[3].y);
        assert_eq!(rects[2].y, rects[1].bottom() + tokens.control.gap);
        for rect in rects {
            assert!(rect.x >= inner.x - 0.01);
            assert!(rect.right() <= inner.right() + 0.01);
            assert!(rect.y >= inner.y);
            assert!(rect.bottom() <= inner.bottom() + 0.01);
        }
        assert_eq!(rects.last().expect("last button").bottom(), inner.bottom());

        let body = probe_rect.get();
        assert!(body.h > 0.0, "按钮换行后正文仍应保留可用高度");
        assert_eq!(body.right(), inner.right());
        assert_eq!(
            body.bottom() + tokens.control.gap,
            rects[0].y,
            "正文与最上方按钮行之间必须保留一致间距"
        );
    }

    #[test]
    fn dialog_tiny_viewport_keeps_geometry_finite_and_non_negative() {
        let mut dialog =
            Dialog::new("dialog", "Confirm").buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
        let mut cache = LayoutCache::new();
        dialog.arrange(Rect::new(0.0, 0.0, 10.0, 10.0), &Metrics(1.0), &mut cache);
        dialog.open();
        assert!(dialog.panel.w >= 0.0 && dialog.panel.h >= 0.0);
        assert!(dialog.panel.x.is_finite() && dialog.panel.y.is_finite());
        for rect in &dialog.button_rects {
            assert!(rect.x.is_finite() && rect.y.is_finite());
            assert!(rect.w.is_finite() && rect.w >= 0.0);
            assert!(rect.h.is_finite() && rect.h >= 0.0);
        }
    }

    #[test]
    fn dialog_select_action_requires_finite_integer_indices() {
        for value in [
            Json::Num(f64::NAN),
            Json::Num(f64::INFINITY),
            Json::Num(-1.0),
            Json::Num(0.5),
            Json::Num(2.0),
            Json::Str("1".to_string()),
        ] {
            let mut dialog = arranged_dialog(1.0);
            let mut ctx = EventCtx::new(None, Size::new(800.0, 600.0));
            assert_eq!(
                dialog.event(
                    &mut ctx,
                    &UiEvent::Action {
                        name: "select".to_string(),
                        args: Json::obj().set("index", value),
                    }
                ),
                EventResult::Ignored
            );
            assert!(dialog.is_open());
            assert!(ctx.commands.is_empty());
            assert!(ctx.pointer_capture.is_none());
        }
    }

    #[test]
    fn dialog_render_consumes_tokens_and_only_shows_focus_visible_ring() {
        let tokens = custom_tokens();
        let theme = Theme::DARK.with_tokens(tokens);
        let mut dialog = arranged_dialog(1.0);
        let active = dialog.button_rects[dialog.active_button.expect("active button")];

        let mut rec = PaintRecorder::new(theme);
        dialog.render(&mut rec);
        let panel_bg = theme.style(Role("panel"), State::Normal).bg;
        assert!(rec
            .round_fills
            .iter()
            .any(|(rect, color, radius)| *rect == dialog.panel
                && *color == panel_bg
                && *radius == tokens.radius.lg));
        assert!(rec.strokes.iter().any(|(rect, color, width, radius)| {
            *rect == dialog.panel
                && *color == theme.divider_color()
                && *width == tokens.border.width
                && *radius == tokens.radius.lg
        }));
        let active_bg = theme.style(Role::BUTTON, State::Focused).bg;
        assert!(rec
            .round_fills
            .iter()
            .any(|(rect, color, radius)| *rect == active
                && *color == active_bg
                && *radius == tokens.radius.md));
        assert!(!rec
            .strokes
            .iter()
            .any(|(_, color, _, _)| *color == tokens.focus_ring.color));

        let mut pointer = EventCtx::new(None, Size::new(800.0, 600.0));
        pointer.focus_visible = false;
        assert_eq!(
            dialog.event(&mut pointer, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(dialog.focused && !dialog.focus_visible);
        let mut rec = PaintRecorder::new(theme);
        dialog.render(&mut rec);
        assert!(
            !rec.strokes
                .iter()
                .any(|(_, color, _, _)| *color == tokens.focus_ring.color),
            "指针聚焦不得画焦点环"
        );

        let mut blur = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut blur, &UiEvent::Focus(false)),
            EventResult::Redraw
        );
        let mut keyboard = EventCtx::new(None, Size::new(800.0, 600.0));
        keyboard.focus_visible = true;
        assert_eq!(
            dialog.event(&mut keyboard, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        let mut rec = PaintRecorder::new(theme);
        dialog.render(&mut rec);
        let ring = tokens.focus_ring;
        let expected_ring_rect = Rect::new(
            active.x + ring.offset,
            active.y + ring.offset,
            active.w - ring.offset * 2.0,
            active.h - ring.offset * 2.0,
        );
        assert!(rec.strokes.iter().any(|(rect, color, width, radius)| {
            *rect == expected_ring_rect
                && *color == ring.color
                && *width == ring.width
                && *radius == (tokens.radius.md - ring.offset).max(0.0)
        }));

        assert!(dialog.set_button_disabled(0, true));
        let mut rec = PaintRecorder::new(theme);
        dialog.render(&mut rec);
        assert!(rec.opacity_pushes.contains(&tokens.disabled_alpha()));
    }

    #[test]
    fn dialog_style_rounds_and_borders_panel_and_buttons() {
        let from = Color::rgba(0.1, 0.2, 0.3, 1.0);
        let to = Color::rgba(0.4, 0.5, 0.6, 1.0);
        let mut dialog = Dialog::new("dialog", "Confirm")
            .buttons(vec![("OK", "ok")])
            .button_style(
                crate::style::WidgetStyle::default()
                    .radius(6.0)
                    .border(Color::rgba(1.0, 0.8, 0.1, 1.0), 3.0),
            );
        dialog.set_panel_style(Some(
            crate::style::WidgetStyle::default()
                .gradient(from, to, (1.0, 0.0))
                .radius(9.0)
                .border(Color::WHITE, 2.0),
        ));
        let mut cache = LayoutCache::new();
        dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &Metrics(1.0), &mut cache);
        dialog.open();
        let button = dialog.button_rects[0];
        let theme = Theme::DARK;
        let mut rec = PaintRecorder::new(theme);
        dialog.render(&mut rec);

        assert!(rec
            .gradients
            .iter()
            .any(|(rect, actual_from, actual_to, dir, radius)| {
                *rect == dialog.panel
                    && *actual_from == from
                    && *actual_to == to
                    && *dir == (1.0, 0.0)
                    && *radius == 9.0
            }));
        assert!(rec
            .strokes
            .contains(&(dialog.panel, Color::WHITE, 2.0, 9.0)));
        let button_bg = theme.style(Role::BUTTON, State::Focused).bg;
        assert!(rec
            .round_fills
            .iter()
            .any(|(rect, color, radius)| *rect == button && *color == button_bg && *radius == 6.0));
        assert!(rec
            .strokes
            .contains(&(button, Color::rgba(1.0, 0.8, 0.1, 1.0), 3.0, 6.0)));
    }

    #[test]
    fn dialog_focus_and_pointer_capture_lifecycle_is_closed() {
        let mut closed = Dialog::new("dialog", "Confirm").buttons(vec![("OK", "ok")]);
        let mut closed_ctx = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            closed.event(&mut closed_ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(closed_ctx.focus_vetoed);
        assert!(closed.semantics().actions.is_empty());
        assert!(closed.a11y_virtual_children().is_empty());
        assert!(closed.a11y_virtual_parent("dialog#button0").is_none());
        assert!(closed
            .a11y_virtual_event(
                "dialog#button0",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: Json::Null,
                }
            )
            .is_none());

        let mut dialog = arranged_dialog(1.0);
        let pos = center(dialog.button_rects[0]);
        let mut down = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut down, &mouse_down(pos, y901_ui::MouseButton::Left)),
            EventResult::Redraw
        );
        assert_eq!(down.focus_request.as_deref(), Some("dialog"));
        assert_eq!(
            down.pointer_capture,
            Some(PointerCapture::Capture("dialog".to_string()))
        );
        assert_eq!(dialog.pressed_button, Some(0));

        let mut leave = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut leave, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(dialog.pressed_button, None);
        assert_eq!(dialog.hover_button, None);
        assert_eq!(leave.pointer_capture, Some(PointerCapture::Release));
        let mut orphan_up = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut orphan_up, &mouse_up(pos, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(orphan_up.commands.is_empty());
        assert!(dialog.is_open());

        let mut down = EventCtx::new(None, Size::new(800.0, 600.0));
        dialog.event(&mut down, &mouse_down(pos, y901_ui::MouseButton::Left));
        let mut right_up = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut right_up, &mouse_up(pos, y901_ui::MouseButton::Right)),
            EventResult::Ignored
        );
        assert_eq!(dialog.pressed_button, Some(0));
        let mut left_up = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            dialog.event(&mut left_up, &mouse_up(pos, y901_ui::MouseButton::Left)),
            EventResult::Relayout
        );
        assert!(!dialog.is_open());
        assert_eq!(left_up.pointer_capture, Some(PointerCapture::Release));

        let mut captured_lost = arranged_dialog(1.0);
        let pos = center(captured_lost.button_rects[0]);
        let mut down = EventCtx::new(None, Size::new(800.0, 600.0));
        captured_lost.event(&mut down, &mouse_down(pos, y901_ui::MouseButton::Left));
        captured_lost.pointer_capture_lost();
        assert_eq!(captured_lost.pressed_button, None);
        assert_eq!(captured_lost.hover_button, None);
        let mut up = EventCtx::new(None, Size::new(800.0, 600.0));
        assert_eq!(
            captured_lost.event(&mut up, &mouse_up(pos, y901_ui::MouseButton::Left)),
            EventResult::Ignored
        );
        assert!(captured_lost.is_open());
    }

    #[test]
    fn all_disabled_open_menu_stays_dismissible_without_select_actions() {
        assert!(
            Menu::new("closed")
                .items(vec!["A".to_string()])
                .is_disabled(),
            "关闭态菜单没有可观察动作，is_disabled 必须与语义一致"
        );
        let mut menu = Menu::new("menu")
            .items(vec!["A".to_string(), "B".to_string()])
            .disabled_items([0, 1]);
        menu.open();
        assert!(
            menu.focusable(),
            "打开的菜单必须能接收焦点，才能用 Escape/外部点击关闭"
        );
        assert!(
            !menu.is_disabled(),
            "打开中的容器不得被树级 disabled 门控吞掉关闭事件"
        );
        let semantics = menu.semantics();
        assert!(
            !semantics.disabled,
            "禁用状态属于各个菜单项，而不是可关闭的菜单容器"
        );
        assert!(semantics.active_descendant.is_none());
        assert!(!semantics
            .actions
            .iter()
            .any(|action| action.name == "select"));

        let mut ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(!ctx.focus_vetoed);
        assert!(menu.focused);

        assert!(menu
            .a11y_virtual_children()
            .iter()
            .all(|child| child.semantics.disabled && child.semantics.actions.is_empty()));
        let click = UiEvent::Action {
            name: "click".to_string(),
            args: Json::Null,
        };
        assert!(menu.a11y_virtual_event("menu#item0", &click).is_none());
        assert!(menu.a11y_virtual_parent("menu#item99").is_none());
        assert!(menu.a11y_virtual_event("menu#item99", &click).is_none());
    }

    #[test]
    fn all_disabled_open_menu_closes_through_a_real_ui_tree() {
        let (host, _) = Probe::new("host");
        let mut tree = y901_ui::UiTree::new(Box::new(host));
        let viewport = Size::new(480.0, 320.0);
        let metrics = Metrics(1.0);
        tree.layout(viewport, &metrics);

        let mut menu = Menu::new("menu")
            .items(vec!["A".to_string(), "B".to_string()])
            .disabled_items([0, 1]);
        menu.open();
        assert!(tree.open_popup(Box::new(menu), Rect::new(24.0, 24.0, 0.0, 0.0)));
        tree.layout(viewport, &metrics);
        assert_eq!(
            tree.focus(),
            Some("menu"),
            "打开菜单应获得焦点，才能把 Escape 送到浮层"
        );

        let escape = UiEvent::Key {
            key: y901_ui::Key::Escape,
            modifiers: Modifiers::default(),
        };
        assert!(tree.dispatch(&escape).is_handled());
        assert!(!tree.has_popup(), "全禁用菜单仍必须能用 Escape 关闭");

        let mut menu = Menu::new("menu")
            .items(vec!["A".to_string(), "B".to_string()])
            .disabled_items([0, 1]);
        menu.open();
        assert!(tree.open_popup(Box::new(menu), Rect::new(24.0, 24.0, 0.0, 0.0)));
        tree.layout(viewport, &metrics);
        let panel = tree
            .popup_as_mut::<Menu>("menu")
            .expect("menu popup")
            .panel_rect();
        let outside_panel = Pos::new(
            (panel.x + panel.w + 32.0).min(viewport.w - 2.0),
            viewport.h - 2.0,
        );
        assert!(
            !panel.contains(outside_panel),
            "测试点必须在菜单面板外、浮层视口内"
        );
        assert!(tree
            .dispatch(&UiEvent::MouseDown {
                pos: outside_panel,
                button: y901_ui::MouseButton::Left,
                modifiers: Modifiers::default(),
            })
            .is_handled());
        assert!(!tree.has_popup(), "点击面板外必须关闭全禁用菜单");
    }

    #[test]
    fn menu_home_end_and_space_follow_enabled_items_and_swallow_repeat() {
        let selected = Rc::new(Cell::new(None));
        let observed = Rc::clone(&selected);
        let mut menu = Menu::new("menu")
            .items(vec![
                "Disabled first".to_string(),
                "Alpha".to_string(),
                "Disabled middle".to_string(),
                "Beta".to_string(),
                "Disabled last".to_string(),
            ])
            .disabled_items([0, 2, 4])
            .on_select(move |index, _label| observed.set(Some(index)));
        menu.rect = Rect::new(0.0, 0.0, 220.0, 150.0);
        menu.panel = Rect::new(0.0, 0.0, 220.0, 142.0);
        menu.cached_scale = 1.0;
        menu.open();
        assert_eq!(menu.highlighted(), 1);

        let key = |key| UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        };
        let mut end_ctx = EventCtx::new(None, Size::new(220.0, 150.0));
        assert_eq!(
            menu.event(&mut end_ctx, &key(y901_ui::Key::End)),
            EventResult::Redraw
        );
        assert_eq!(menu.highlighted(), 3, "End 必须停在最后一个启用项");

        let mut home_ctx = EventCtx::new(None, Size::new(220.0, 150.0));
        assert_eq!(
            menu.event(&mut home_ctx, &key(y901_ui::Key::Home)),
            EventResult::Redraw
        );
        assert_eq!(menu.highlighted(), 1, "Home 必须停在第一个启用项");

        let mut repeat_ctx = EventCtx::new(None, Size::new(220.0, 150.0));
        assert_eq!(
            menu.event(
                &mut repeat_ctx,
                &UiEvent::KeyRepeat {
                    key: y901_ui::Key::Char(' '),
                    modifiers: Modifiers::default(),
                },
            ),
            EventResult::Handled
        );
        assert!(menu.is_open());
        assert_eq!(selected.get(), None);
        assert!(repeat_ctx.commands.is_empty());

        let mut end_ctx = EventCtx::new(None, Size::new(220.0, 150.0));
        menu.event(&mut end_ctx, &key(y901_ui::Key::End));
        let mut space_ctx = EventCtx::new(None, Size::new(220.0, 150.0));
        assert_eq!(
            menu.event(&mut space_ctx, &key(y901_ui::Key::Char(' '))),
            EventResult::Relayout
        );
        assert!(!menu.is_open());
        assert_eq!(selected.get(), Some(3));
        let commands = app_command_names(&space_ctx);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].1.get("index").and_then(Json::as_f64), Some(3.0));
    }

    #[test]
    fn menu_focus_ring_tracks_visibility_and_mouse_leave_releases_capture() {
        let mut menu = event_menu();
        let focus_color = Theme::DARK.tokens().focus_ring.color;

        let mut pointer_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            menu.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(menu.focused && !menu.focus_visible);
        let mut recorder = PaintRecorder::new(Theme::DARK);
        menu.render(&mut recorder);
        assert!(recorder
            .strokes
            .iter()
            .all(|(_, color, _, _)| *color != focus_color));

        let mut keyboard_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            menu.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(menu.focused && menu.focus_visible);
        let mut recorder = PaintRecorder::new(Theme::DARK);
        menu.render(&mut recorder);
        assert!(recorder
            .strokes
            .iter()
            .any(|(_, color, _, _)| *color == focus_color));

        let rect = menu.item_rect(0, 1.0);
        let mut down_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(
                &mut down_ctx,
                &mouse_down(center(rect), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        assert!(down_ctx.pointer_capture.is_some());
        let mut leave_ctx = EventCtx::new(None, Size::new(220.0, 100.0));
        assert_eq!(
            menu.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(menu.pressed, None);
        assert_eq!(menu.hover, None);
        assert_eq!(leave_ctx.pointer_capture, Some(PointerCapture::Release));
        assert!(menu.is_open());
    }

    #[test]
    fn short_menu_panel_scrolls_highlight_and_only_exposes_visible_rows() {
        let mut menu = Menu::new("menu").items((0..8).map(|index| index.to_string()).collect());
        menu.open();
        let mut cache = LayoutCache::new();
        menu.arrange(Rect::new(0.0, 0.0, 220.0, 70.0), &Metrics(1.0), &mut cache);
        assert_eq!(menu.visible_rows, Some(2));
        assert!(menu.panel.h <= 70.0);
        assert!(menu.item_rect_at(0).is_some());
        assert!(menu.item_rect_at(2).is_none());

        for _ in 0..3 {
            let mut ctx = EventCtx::new(None, Size::new(220.0, 70.0));
            assert_eq!(
                menu.event(
                    &mut ctx,
                    &UiEvent::Key {
                        key: y901_ui::Key::Down,
                        modifiers: Modifiers::default(),
                    }
                ),
                EventResult::Redraw
            );
        }
        assert_eq!(menu.highlighted(), 3);
        assert_eq!(menu.scroll_top, 2);
        let children = menu.a11y_virtual_children();
        assert_eq!(
            children
                .iter()
                .map(|child| child.id.as_str())
                .collect::<Vec<_>>(),
            vec!["menu#item2", "menu#item3"]
        );
        assert!(menu.item_rect_at(1).is_none());
        let visible = menu.item_rect_at(3).expect("highlighted row visible");

        let mut down_ctx = EventCtx::new(None, Size::new(220.0, 70.0));
        assert_eq!(
            menu.event(
                &mut down_ctx,
                &mouse_down(center(visible), y901_ui::MouseButton::Left)
            ),
            EventResult::Redraw
        );
        let mut up_ctx = EventCtx::new(None, Size::new(220.0, 70.0));
        assert_eq!(
            menu.event(
                &mut up_ctx,
                &mouse_up(center(visible), y901_ui::MouseButton::Left)
            ),
            EventResult::Relayout
        );
        assert!(!menu.is_open());
        let commands = app_command_names(&up_ctx);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].1.get("index").and_then(Json::as_f64), Some(3.0));
    }

    #[test]
    fn typography_menu_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{
            expected_popup_shadow_overflow, probe_typography, StyledProbe, STYLED_HEIGHT,
        };

        let typography = probe_typography();
        let mut menu = Menu::new("styled.menu")
            .items(vec!["Alpha".to_string(), "Beta".to_string()])
            .typography(typography.clone());
        let mut probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        menu.arrange(Rect::new(0.0, 0.0, 320.0, 200.0), &probe, &mut cache);
        menu.open();

        assert_eq!(
            menu.panel_rect(),
            Rect::new(16.0, 16.0, 220.0, 64.0),
            "opt-in Typography 不改变既有菜单面板与行高几何"
        );
        let row0 = menu.item_rect_at(0).expect("row 0 visible");
        let row1 = menu.item_rect_at(1).expect("row 1 visible");
        assert_eq!(row0, Rect::new(16.0, 22.0, 220.0, 26.0));
        assert_eq!(row1, Rect::new(16.0, 48.0, 220.0, 26.0));
        let shadow_overflow = expected_popup_shadow_overflow(&probe);
        assert!(
            shadow_overflow >= 6.0,
            "默认主题投影应覆盖 Typography 墨迹外扩"
        );
        assert_eq!(menu.ink_overflow(&probe), Some(shadow_overflow));

        menu.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Alpha", "Beta"]
        );
        for (call, row) in calls.iter().zip([row0, row1]) {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
            assert!((call.origin.x - 26.0).abs() < 1e-4);
            let expected_y = row.y + (row.h - STYLED_HEIGHT) * 0.5;
            assert!((call.origin.y - expected_y).abs() < 1e-4);
        }
    }

    #[test]
    fn legacy_menu_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::{expected_popup_shadow_overflow, StyledProbe};

        let mut menu =
            Menu::new("legacy.menu").items(vec!["Alpha".to_string(), "Beta".to_string()]);
        let mut probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        menu.arrange(Rect::new(0.0, 0.0, 320.0, 200.0), &probe, &mut cache);
        menu.open();
        assert_eq!(
            menu.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe))
        );

        menu.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 2);
        assert!(probe.styled_calls.borrow().is_empty());
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(probe.ink_bounds_styled_calls.get(), 0);
    }

    #[test]
    fn typography_dialog_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{
            expected_popup_shadow_overflow, probe_typography, StyledProbe,
        };

        let typography = probe_typography();
        let mut dialog = Dialog::new("styled.dialog", "Confirm")
            .buttons(vec![("Cancel", "cancel"), ("OK", "ok")])
            .typography(typography.clone());
        let mut probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let measured = dialog.measure(
            &probe,
            Constraints::loose(Size::new(800.0, 600.0)),
            &mut cache,
        );
        assert_eq!(measured, Size::new(800.0, 600.0));
        dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &probe, &mut cache);
        dialog.open();

        assert_eq!(dialog.panel_rect(), Rect::new(190.0, 190.0, 420.0, 220.0));
        assert_eq!(
            dialog.button_rects,
            vec![
                Rect::new(410.0, 362.0, 88.0, 32.0),
                Rect::new(506.0, 362.0, 88.0, 32.0),
            ]
        );
        assert!(probe.measure_styled_calls.get() >= 2);
        let shadow_overflow = expected_popup_shadow_overflow(&probe);
        assert!(
            shadow_overflow >= 6.0,
            "默认主题投影应覆盖 Typography 墨迹外扩"
        );
        assert_eq!(dialog.ink_overflow(&probe), Some(shadow_overflow));

        dialog.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Confirm", "Cancel", "OK"]
        );
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
        }
        assert!((calls[0].origin.x - 206.0).abs() < 1e-4);
        assert!((calls[0].origin.y - 212.0).abs() < 1e-4);
        assert!((calls[1].origin.x - 433.0).abs() < 1e-4);
        assert!((calls[1].origin.y - 368.0).abs() < 1e-4);
        assert!((calls[2].origin.x - 543.0).abs() < 1e-4);
        assert!((calls[2].origin.y - 368.0).abs() < 1e-4);
    }

    #[test]
    fn legacy_dialog_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::{expected_popup_shadow_overflow, StyledProbe};

        let mut dialog = Dialog::new("legacy.dialog", "Confirm")
            .buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
        let mut probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        dialog.arrange(Rect::new(0.0, 0.0, 800.0, 600.0), &probe, &mut cache);
        dialog.open();
        assert_eq!(
            dialog.ink_overflow(&probe),
            Some(expected_popup_shadow_overflow(&probe))
        );

        dialog.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 3);
        assert!(probe.styled_calls.borrow().is_empty());
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        assert_eq!(probe.ink_bounds_styled_calls.get(), 0);
    }

    #[test]
    fn typography_dialog_grows_header_and_button_rows_to_fit_styled_line_height() {
        use crate::typography_test_support::probe_typography;

        struct TallStyledMetrics;

        impl TextMetrics for TallStyledMetrics {
            fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
                Size::new(text.chars().count() as f32 * 7.0, 14.0)
            }

            fn line_height(&self, _style: &TextStyle) -> f32 {
                14.0
            }

            fn scale(&self) -> f32 {
                1.0
            }

            fn styled_metrics_supported(&self) -> bool {
                true
            }

            fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
                Size::new(text.chars().count() as f32 * 9.0, 48.0)
            }

            fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
                48.0
            }
        }

        let (child, child_rect) = Probe::new("child");
        let mut dialog = Dialog::new("styled.dialog", "Confirm")
            .buttons(vec![("Cancel", "cancel"), ("OK", "ok")])
            .typography(probe_typography())
            .push(Box::new(child));
        let mut cache = LayoutCache::new();
        dialog.arrange(
            Rect::new(0.0, 0.0, 800.0, 600.0),
            &TallStyledMetrics,
            &mut cache,
        );

        assert_eq!(
            child_rect.get(),
            Rect::new(206.0, 254.0, 388.0, 72.0),
            "标题栏增高到 styled 行高 48 后，正文从 inner.y + 48 开始"
        );
        assert_eq!(dialog.button_rects.len(), 2);
        assert_eq!(
            dialog.button_rects[0],
            Rect::new(410.0, 334.0, 88.0, 60.0),
            "按钮行高至少容纳 styled 行高 48 与上下内边距 12"
        );
        assert_eq!(dialog.button_rects[1], Rect::new(506.0, 334.0, 88.0, 60.0));
        assert!(
            child_rect.get().bottom() < dialog.button_rects[0].y,
            "正文与按钮条不得重叠"
        );
    }

    #[test]
    fn menu_border_follows_theme_divider_color() {
        for theme in [Theme::DARK, Theme::LIGHT, Theme::HIGH_CONTRAST] {
            let mut menu = event_menu();
            let mut rec = PaintRecorder::new(theme);
            menu.render(&mut rec);
            let expected = theme.divider_color();
            assert!(
                rec.strokes.iter().any(|(rect, color, width, _)| {
                    *rect == menu.panel
                        && *color == expected
                        && (*width - theme.tokens().border.width).abs() < 0.001
                }),
                "菜单面板边框必须使用主题 divider 色与边框宽度：{:?}",
                rec.strokes
            );
            assert!(
                rec.strokes.iter().all(|(_, color, _, _)| {
                    *color != Color::rgba(0.35, 0.38, 0.45, 1.0) || expected == *color
                }),
                "不得回退旧的硬编码菜单边框色"
            );
        }
    }

    #[test]
    fn menu_and_dialog_paint_theme_shadow_behind_panel_and_report_halo() {
        for theme in [Theme::DARK, Theme::LIGHT] {
            let tokens = *theme.tokens();
            let shadow = tokens.shadow;

            let mut menu = event_menu();
            let mut rec = PaintRecorder::new(theme);
            menu.render(&mut rec);
            assert_eq!(rec.gaussian_shadows.len(), 1, "菜单应绘制一层主题投影");
            let (rect, color, radius, offset, sigma) = rec.gaussian_shadows[0];
            assert_eq!(rect, menu.panel);
            assert_eq!(radius, tokens.radius.md);
            assert_eq!(color, Color::rgba(0.0, 0.0, 0.0, shadow.alpha));
            assert_eq!(offset, (0.0, shadow.offset_y));
            assert_eq!(sigma, shadow.blur * 0.5, "blur 半径按 CSS 语义换算为 σ");
            let shadow_at = rec
                .paint_log
                .iter()
                .position(|(kind, rect)| *kind == "shadow" && *rect == menu.panel)
                .expect("投影绘制记录");
            let panel_at = rec
                .paint_log
                .iter()
                .position(|(kind, rect)| *kind == "round" && *rect == menu.panel)
                .expect("面板背景记录");
            assert!(
                shadow_at < panel_at,
                "投影必须绘制在面板背景之前，不能压暗内容"
            );

            let mut dialog = arranged_dialog(1.0);
            let mut rec = PaintRecorder::new(theme);
            dialog.render(&mut rec);
            assert_eq!(rec.gaussian_shadows.len(), 1, "对话框应绘制一层主题投影");
            let (rect, color, radius, offset, sigma) = rec.gaussian_shadows[0];
            assert_eq!(rect, dialog.panel);
            assert_eq!(radius, tokens.radius.lg);
            assert_eq!(color, Color::rgba(0.0, 0.0, 0.0, shadow.alpha));
            assert_eq!(offset, (0.0, shadow.offset_y));
            assert_eq!(sigma, shadow.blur * 0.5);
            let shadow_at = rec
                .paint_log
                .iter()
                .position(|(kind, rect)| *kind == "shadow" && *rect == dialog.panel)
                .expect("投影绘制记录");
            let panel_at = rec
                .paint_log
                .iter()
                .position(|(kind, rect)| *kind == "round" && *rect == dialog.panel)
                .expect("面板背景记录");
            assert!(shadow_at < panel_at, "对话框投影必须在面板背景之前");

            let metrics = ThemedMetrics { scale: 1.0, tokens };
            let expected_halo = shadow.offset_y.abs() + (3.0 * shadow.blur * 0.5).ceil();
            assert_eq!(menu.ink_overflow(&metrics), Some(expected_halo));
            assert_eq!(dialog.ink_overflow(&metrics), Some(expected_halo));
        }
    }

    #[test]
    fn high_contrast_menu_and_dialog_skip_shadow_and_overflow() {
        let theme = Theme::HIGH_CONTRAST;
        let tokens = *theme.tokens();

        let mut menu = event_menu();
        let mut rec = PaintRecorder::new(theme);
        menu.render(&mut rec);
        assert!(rec.gaussian_shadows.is_empty(), "高对比菜单不得绘制投影");

        let mut dialog = arranged_dialog(1.0);
        let mut rec = PaintRecorder::new(theme);
        dialog.render(&mut rec);
        assert!(rec.gaussian_shadows.is_empty(), "高对比对话框不得绘制投影");

        let metrics = ThemedMetrics { scale: 1.0, tokens };
        assert!(
            menu.ink_overflow(&metrics).is_none(),
            "阴影关闭且未启用 Typography 时保持 None 兼容语义"
        );
        assert!(dialog.ink_overflow(&metrics).is_none());
    }
}
