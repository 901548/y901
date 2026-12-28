//! MenuBar：窗口顶部的**菜单栏**（文件 / 编辑 / 视图 …）。
//!
//! ## 结构
//!
//! 每个菜单是一个标题按钮；点一下在该标题下方弹出 `Menu` 浮层（走框架的
//! `ctx.request_popup`，因此不受父容器裁剪、自带弹出动画）。菜单项的选择交给
//! `Menu` 自己的 `action` / `on_select`，`MenuBar` 不重复实现一遍。
//!
//! ## 键盘
//!
//! `MenuBar` 本身只处理**焦点与左右移动**：`←`/`→` 在菜单标题之间移动，
//! `Enter`/`↓` 打开当前菜单。打开后的上下选择、Esc 关闭由 `Menu` 负责
//! （它是浮层，拿到键盘焦点）。
//!
//! ## 不做
//!
//! Alt 助记键（`Alt+F`）需要后端把 `Alt` 组合键作为独立事件送来，当前
//! `UiEvent::Key` 只带修饰键、不区分"被 Alt 吞掉的系统按键"，因此**明确不做**。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::theme::ThemeTokens;
use y901_ui::widget::FlexItem;
use y901_ui::{
    Constraints, EventCtx, EventPhase, EventResult, InputKind, Key, PopupKind, Pos, Rect,
    RenderCtx, Role, Semantics, Size, State, TextMetrics, TextStyle, TypographyStyle, UiEvent,
    Widget,
};

use crate::overlay::Menu;

/// 一个菜单的定义：标题 + 菜单项 + 选中时发给应用层的命令名。
#[derive(Clone, Debug)]
pub struct MenuEntry {
    /// 标题（显示在菜单栏上）。
    pub title: String,
    /// 菜单项（顺序即显示顺序）。
    pub items: Vec<String>,
    /// 选中某项时发给应用层的命令名。
    pub action: String,
}

impl MenuEntry {
    /// 新建一个菜单定义。
    pub fn new(title: impl Into<String>, items: Vec<String>, action: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            items,
            action: action.into(),
        }
    }
}

/// 菜单栏高度（逻辑像素）。
const BAR_H: f32 = 28.0;

fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn token_metric(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// 水平菜单栏。
pub struct MenuBar {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    entries: Vec<MenuEntry>,
    rect: Rect,
    item: FlexItem,
    /// 悬停的标题下标。
    hovered: Option<usize>,
    /// 键盘选中的标题下标（`-1` 表示无）。
    active: Option<usize>,
    /// 当前是否有本组菜单的浮层打开（用于绘制"按下"态；由 `Menu` 的关闭命令回写）。
    opened: Option<usize>,
    /// `opened` 对应 `Menu` 的打开态共享单元；析构也会写成 `false`。
    opened_state: Option<Rc<Cell<bool>>>,
    /// 左键按在哪个标题上；松开时必须命中同一标题才开菜单。
    ///
    /// 没有这一项时，`MouseUp` 单独到达也会打开菜单，从别处拖进标题栏松手
    /// 也会被误当成点击。右键/中键则完全不应进入菜单打开路径。
    pressed_title: Option<usize>,
    scale: f32,
    title_pad: f32,
    /// 与 `entries` 等长的菜单标题禁用表。
    disabled_menus: Vec<bool>,
    /// 每个菜单各自的项目禁用表。
    disabled_items: Vec<Vec<bool>>,
    /// 框架焦点是否落在菜单栏上。
    focused: bool,
    /// 当前焦点是否来自键盘/程序化来源（`:focus-visible`）。
    focus_visible: bool,
    /// 可选的完整 Typography 样式；`None` 保持旧的 `TextStyle` 路径。
    typography: Option<TypographyStyle>,
}

impl MenuBar {
    /// 新建空菜单栏。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            entries: Vec::new(),
            rect: Rect::ZERO,
            item: FlexItem::default(),
            hovered: None,
            active: None,
            opened: None,
            opened_state: None,
            pressed_title: None,
            scale: 1.0,
            title_pad: ThemeTokens::DEFAULT.control.padding_x,
            disabled_menus: Vec::new(),
            disabled_items: Vec::new(),
            focused: false,
            focus_visible: false,
            typography: None,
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

    /// 追加一个菜单。
    pub fn menu(mut self, entry: MenuEntry) -> Self {
        self.disabled_items.push(vec![false; entry.items.len()]);
        self.disabled_menus.push(false);
        self.entries.push(entry);
        self
    }

    /// 在构建阶段禁用/启用某个菜单标题（越界忽略）。
    pub fn menu_disabled(mut self, index: usize, disabled: bool) -> Self {
        if let Some(flag) = self.disabled_menus.get_mut(index) {
            *flag = disabled;
            if disabled {
                if self.hovered == Some(index) {
                    self.hovered = None;
                }
                if self.pressed_title == Some(index) {
                    self.pressed_title = None;
                }
                if self.active == Some(index) {
                    self.active = None;
                }
            }
        }
        self
    }

    /// 在构建阶段禁用/启用某个菜单中的项目（越界忽略）。
    pub fn menu_item_disabled(
        mut self,
        menu_index: usize,
        item_index: usize,
        disabled: bool,
    ) -> Self {
        if let Some(flag) = self
            .disabled_items
            .get_mut(menu_index)
            .and_then(|items| items.get_mut(item_index))
        {
            *flag = disabled;
        }
        self
    }

    /// 设置 flex 约束。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 菜单标题文字走 styled 度量/绘制 hook；标题矩形的固定宽度估算与栏高保持
    /// 既有几何，文字颜色仍来自控件主题状态。与 `TextLabel::typography` 采用
    /// 同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 菜单数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 清掉“某个菜单处于打开态”的视觉标记。
    ///
    /// 通常不需要应用手动调用：浮层被框架关闭时，`UiTree` 会通过
    /// `Widget::on_popup_closed` 通知菜单栏并同步清理内部打开态。该方法保留给
    /// 需要显式取消菜单高亮/键盘选中状态的应用场景。
    ///
    /// 返回：`true` = 确实清掉了（需要重绘）。
    pub fn clear_open_state(&mut self) -> bool {
        if self.opened.is_none() && self.opened_state.is_none() && self.active.is_none() {
            return false;
        }
        self.opened = None;
        self.active = None;
        self.opened_state = None;
        true
    }

    /// 当前打开（或键盘选中）的菜单下标。
    pub fn active_index(&self) -> Option<usize> {
        self.opened.or(self.active)
    }

    /// 各标题的矩形（布局后有效）。
    pub fn title_rects(&self) -> Vec<Rect> {
        let mut out = Vec::with_capacity(self.entries.len());
        let mut x = self.rect.x;
        for e in &self.entries {
            let w = self.title_width(&e.title);
            out.push(Rect::new(x, self.rect.y, w, self.rect.h));
            x += w;
        }
        out
    }

    /// 标题宽度：按字符数估算（框架的 TextMetrics 只在 measure 阶段可用，
    /// 而命中/绘制需要稳定的几何，因此用**固定字符宽**换算，与 `Menu` 的做法一致）。
    fn title_width(&self, title: &str) -> f32 {
        let chars = title.chars().count() as f32;
        // 中日韩字符按双宽估算。
        let wide = title
            .chars()
            .filter(|c| {
                matches!(*c as u32,
                    0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3
                    | 0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
            })
            .count() as f32;
        (chars + wide) * 7.0 * self.scale + self.title_pad * 2.0 * self.scale
    }

    fn title_at(&self, pos: Pos) -> Option<usize> {
        if !self.rect.contains(pos) {
            return None;
        }
        self.title_rects()
            .iter()
            .position(|r| pos.x >= r.x && pos.x < r.right())
    }

    fn menu_enabled(&self, index: usize) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        if self.disabled_menus.get(index).copied().unwrap_or(false) || entry.items.is_empty() {
            return false;
        }
        self.disabled_items
            .get(index)
            .is_none_or(|items| items.iter().any(|disabled| !disabled))
    }

    fn visible_title_indices(&self) -> Vec<usize> {
        self.title_rects()
            .into_iter()
            .enumerate()
            .filter_map(|(index, rect)| (!rect.intersect(self.rect).is_empty()).then_some(index))
            .collect()
    }

    fn first_enabled_title(&self) -> Option<usize> {
        self.visible_title_indices()
            .into_iter()
            .find(|index| self.menu_enabled(*index))
    }

    fn step_enabled_title(&self, from: usize, forward: bool) -> Option<usize> {
        let visible = self.visible_title_indices();
        if forward {
            visible
                .into_iter()
                .find(|index| *index > from && self.menu_enabled(*index))
        } else {
            visible
                .into_iter()
                .rev()
                .find(|index| *index < from && self.menu_enabled(*index))
        }
    }

    fn visible_title_index(&self, index: usize) -> Option<usize> {
        let rect = self.title_rects().get(index).copied()?;
        (!rect.intersect(self.rect).is_empty()).then_some(index)
    }

    fn popup_id(&self, index: usize) -> String {
        format!("{}.menu{index}", self.id)
    }

    /// 打开态共享单元是否仍报告该浮层存活。
    fn opened_is_alive(&self) -> bool {
        self.opened_state.as_ref().is_some_and(|state| state.get())
    }

    /// 清理已经由外部关闭的浮层状态；返回是否改变了绘制/语义状态。
    fn reconcile_opened(&mut self) -> bool {
        if self.opened.is_some() && !self.opened_is_alive() {
            self.opened = None;
            self.opened_state = None;
            return true;
        }
        false
    }

    /// 关闭当前打开的浮层（如果有），并同步清掉菜单栏自己的状态。
    fn close_opened_popup(&mut self, ctx: &mut EventCtx) {
        if let Some(index) = self.opened {
            if self.opened_is_alive() {
                ctx.request_close_popup(self.popup_id(index));
            }
        }
        self.opened = None;
        self.opened_state = None;
    }

    /// 打开菜单；同一标题已打开时幂等，切换标题时先关闭旧浮层。
    ///
    /// 返回 `true` 表示菜单栏视觉状态需要重绘。
    fn open_menu(&mut self, ctx: &mut EventCtx, index: usize) -> bool {
        if !self.menu_enabled(index) {
            return false;
        }
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        if entry.items.is_empty() {
            return false;
        }
        if self.opened == Some(index) && self.opened_is_alive() {
            self.active = Some(index);
            return false;
        }
        let menu_id = self.popup_id(index);
        let items = entry.items.clone();
        let action = entry.action.clone();
        let title = entry.title.clone();
        let typography = self.typography.clone();
        let disabled_items = self
            .disabled_items
            .get(index)
            .map(|flags| {
                flags
                    .iter()
                    .enumerate()
                    .filter_map(|(item, disabled)| disabled.then_some(item))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let anchor = self.title_rects().get(index).copied().unwrap_or(self.rect);
        // `UiTree` 按 id 拒绝重复 popup。若不先关闭旧菜单，切换标题会留下
        // 旧浮层；重复打开同一标题则新 watcher 会被丢弃并在 drop 时写成
        // false，导致菜单栏再也无法跟踪真正存活的旧浮层。
        if self.opened.is_some() {
            self.close_opened_popup(ctx);
        }
        let opened_state = Rc::new(Cell::new(true));
        let watch = opened_state.clone();
        ctx.request_popup_following(
            Box::new(move || {
                // 作为浮层内容时必须先 open()，否则 render/event 都以它为门直接忽略。
                let mut menu = Menu::new(menu_id)
                    .items(items)
                    .disabled_items(disabled_items)
                    .action(action)
                    .label(title)
                    .watch_open(watch);
                if let Some(typography) = typography {
                    menu = menu.typography(typography);
                }
                menu.open();
                Box::new(menu)
            }),
            self.id.clone(),
            anchor,
        );
        self.opened = Some(index);
        self.opened_state = Some(opened_state);
        self.active = Some(index);
        true
    }
}

impl Widget for MenuBar {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    /// **键盘可达**：菜单栏在 `event` 里实现 ←/→/Enter 与 `Focus(true)` 初始化，
    /// 但 `set_focus` 只接受 `focusable` 节点 —— 不声明就整段逻辑不可达。
    fn focusable(&self) -> bool {
        (0..self.entries.len()).any(|index| self.menu_enabled(index))
    }

    fn is_disabled(&self) -> bool {
        // 菜单栏没有独立的 disabled 开关；当所有菜单都不可用时，它没有任何
        // 可观察动作。树级门控必须与 `semantics().disabled` 保持一致。
        !self.focusable()
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"菜单栏"（配色仍走 list 槽）。
        Role::MENU_BAR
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

    fn measure(
        &mut self,
        m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        self.scale = normalized_scale(m.scale());
        self.title_pad = token_metric(m.theme_tokens().control.padding_x);
        c.constrain(Size::new(c.max.w, BAR_H * self.scale))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        m: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.scale = normalized_scale(m.scale());
        self.title_pad = token_metric(m.theme_tokens().control.padding_x);
        self.rect = rect;
    }

    fn pointer_capture_lost(&mut self) {
        self.hovered = None;
        self.pressed_title = None;
    }

    fn on_popup_closed(&mut self, popup_id: &str) {
        if self
            .opened
            .is_some_and(|index| self.popup_id(index) == popup_id)
        {
            self.opened = None;
            self.opened_state = None;
        }
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if ctx.phase == EventPhase::Capture {
            return EventResult::Ignored;
        }
        if !self.focusable() && matches!(event, UiEvent::Focus(true)) {
            ctx.veto_focus();
            return EventResult::Handled;
        }
        let reconciled = self.reconcile_opened();
        let result = match event {
            UiEvent::MouseMove { pos } => {
                let was = self.hovered;
                self.hovered = self
                    .title_at(*pos)
                    .filter(|index| self.menu_enabled(*index));
                if was != self.hovered {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::MouseLeave => {
                let had_hover = self.hovered.take().is_some();
                let had_press = self.pressed_title.take().is_some();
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
                if *button != y901_ui::MouseButton::Left {
                    return EventResult::Ignored;
                }
                if let Some(index) = self
                    .title_at(*pos)
                    .filter(|index| self.menu_enabled(*index))
                {
                    ctx.request_focus(self.id.clone());
                    self.pressed_title = Some(index);
                    ctx.set_pointer_capture(self.id.clone());
                    EventResult::Handled
                } else {
                    if self.pressed_title.take().is_some() {
                        ctx.release_pointer_capture();
                    }
                    if self.clear_open_state() {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                }
            }
            UiEvent::MouseUp { pos, button, .. } => {
                if *button != y901_ui::MouseButton::Left {
                    return EventResult::Ignored;
                }
                let pressed = self.pressed_title.take();
                if pressed.is_some() {
                    ctx.release_pointer_capture();
                }
                if let Some(index) = pressed.filter(|index| {
                    self.menu_enabled(*index) && self.title_at(*pos) == Some(*index)
                }) {
                    ctx.request_focus(self.id.clone());
                    if self.open_menu(ctx, index) {
                        EventResult::Redraw
                    } else {
                        EventResult::Handled
                    }
                } else if self.clear_open_state() {
                    // 点在标题之外，或按下/抬起不在同一标题：清掉按下态。
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Focus(true) => {
                let visibility_changed =
                    !self.focused || self.focus_visible != ctx.is_focus_visible();
                self.focused = true;
                self.focus_visible = ctx.is_focus_visible();
                if self.opened.is_some() {
                    if self.opened_is_alive() {
                        // 浮层还活着时不要在这里发关闭请求：切换到另一个菜单
                        // 会在旧浮层归还焦点后、新浮层真正挂载前经过此处。
                        // 让 active 与 opened 对齐；若外部强行把焦点留在菜单栏
                        // 并继续按键，下面的键盘分支会先收起浮层再处理按键。
                        self.active = self.opened;
                        if visibility_changed {
                            EventResult::Redraw
                        } else {
                            EventResult::Ignored
                        }
                    } else {
                        // 浮层已关闭，焦点被框架还给菜单栏：清"按下"态，
                        // 但保留 active，让键盘用户继续从原标题左右移动。
                        self.opened = None;
                        self.opened_state = None;
                        EventResult::Redraw
                    }
                } else if self.active.is_some_and(|index| {
                    !self.menu_enabled(index) || self.visible_title_index(index).is_none()
                }) || self.active.is_none()
                {
                    let changed = self.active != self.first_enabled_title();
                    self.active = self.first_enabled_title();
                    if changed || visibility_changed {
                        EventResult::Redraw
                    } else {
                        EventResult::Ignored
                    }
                } else if visibility_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Focus(false) => {
                let visibility_changed = self.focused || self.focus_visible;
                self.focused = false;
                self.focus_visible = false;
                // 打开菜单时焦点会移入浮层。此时不能清 `active`/`opened`，
                // 否则菜单栏的按下态与当前标题会立即丢失。
                if self.pressed_title.take().is_some() {
                    ctx.release_pointer_capture();
                }
                if self.opened.is_none() {
                    self.active = None;
                    EventResult::Redraw
                } else if visibility_changed {
                    EventResult::Redraw
                } else {
                    EventResult::Ignored
                }
            }
            UiEvent::Key { key, .. } | UiEvent::KeyRepeat { key, .. } => {
                let repeat = matches!(event, UiEvent::KeyRepeat { .. });
                // 菜单栏自己拿到按键而浮层仍存活，说明焦点被外部强行移回。
                // 先关掉浮层，避免两个控件同时解释同一串左右/回车。
                if self.opened_is_alive() {
                    self.close_opened_popup(ctx);
                }
                let n = self.entries.len();
                if n == 0 {
                    return EventResult::Ignored;
                }
                let cur = self
                    .active
                    .filter(|index| self.menu_enabled(*index))
                    .or_else(|| self.first_enabled_title())
                    .unwrap_or(0);
                match key {
                    Key::Left => {
                        self.active = Some(self.step_enabled_title(cur, false).unwrap_or(cur));
                        EventResult::Redraw
                    }
                    Key::Right => {
                        self.active = Some(self.step_enabled_title(cur, true).unwrap_or(cur));
                        EventResult::Redraw
                    }
                    Key::Enter | Key::Down => {
                        // 长按回车/下键不能反复打开菜单。
                        if repeat {
                            return EventResult::Handled;
                        }
                        self.active = Some(cur);
                        if self.open_menu(ctx, cur) {
                            EventResult::Redraw
                        } else {
                            EventResult::Handled
                        }
                    }
                    Key::Escape => {
                        self.close_opened_popup(ctx);
                        self.active = None;
                        EventResult::Redraw
                    }
                    _ => EventResult::Ignored,
                }
            }
            UiEvent::Action { name, args } if name == "open" => {
                let Some(index) = crate::action_arg_index(args, self.entries.len()) else {
                    return EventResult::Ignored;
                };
                ctx.request_focus(self.id.clone());
                if self.open_menu(ctx, index) {
                    EventResult::Redraw
                } else {
                    EventResult::Handled
                }
            }
            _ => EventResult::Ignored,
        };
        if reconciled && !result.is_handled() {
            EventResult::Redraw
        } else {
            result
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let (bg, fg, muted, disabled_fg, hi_bg, hi_fg, pressed_bg, pressed_fg) = {
            let theme = ctx.theme();
            let hovered = theme.style(Role::LIST_ITEM, State::Hovered);
            let pressed = theme.style(Role::LIST_ITEM, State::Pressed);
            (
                theme.style(Role::PANEL, State::Normal).bg,
                theme.style(Role::TEXT, State::Normal).fg,
                theme.muted_text_color(),
                theme.style(Role::TEXT, State::Disabled).fg,
                hovered.bg,
                hovered.fg,
                pressed.bg,
                pressed.fg,
            )
        };
        ctx.fill_rect(self.rect, bg);
        let ring_radius = ctx.theme().tokens().radius.sm.max(0.0) * self.scale;
        ctx.push_clip(self.rect);
        for (i, r) in self.title_rects().into_iter().enumerate() {
            let Some(entry) = self.entries.get(i) else {
                continue;
            };
            let visible = r.intersect(self.rect);
            if visible.is_empty() {
                continue;
            }
            let enabled = self.menu_enabled(i);
            let is_open = self.opened == Some(i);
            let is_hover = self.hovered == Some(i);
            let is_pressed = self.pressed_title == Some(i);
            let is_active = self.active == Some(i);
            ctx.push_clip(visible);
            let highlight = if enabled && is_pressed {
                ctx.fill_rect(visible, pressed_bg);
                Some(pressed_fg)
            } else if enabled && (is_open || is_hover) {
                ctx.fill_rect(visible, hi_bg);
                Some(hi_fg)
            } else {
                None
            };
            let fg_override = if !enabled {
                disabled_fg
            } else {
                highlight.unwrap_or(if is_active { fg } else { muted })
            };
            let style = match &self.typography {
                Some(typography) => crate::style::typography_text_style(typography, fg_override),
                None => TextStyle::fg(fg_override),
            };
            let line_h = match &self.typography {
                Some(typography) => ctx.line_height_styled(typography),
                None => ctx.line_height(&style),
            };
            let ty = visible.y + (visible.h - line_h) * 0.5;
            let origin = Pos::new(visible.x + self.title_pad * self.scale, ty);
            match &self.typography {
                Some(typography) => {
                    ctx.draw_text_styled(origin, &entry.title, &style, typography);
                }
                None => {
                    ctx.draw_text(origin, &entry.title, &style);
                }
            }
            if enabled && is_active && self.focused && self.focus_visible {
                crate::style::paint_focus_ring(ctx, visible, ring_radius);
            }
            ctx.pop_clip();
        }
        ctx.pop_clip();
    }

    fn semantics(&self) -> Semantics {
        let mut s = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .disabled(!self.focusable())
            .prop("menus", self.entries.len().to_string())
            .state("active", self.active.map(|i| i as u32).unwrap_or(u32::MAX));
        if self.focusable() {
            s = s.action_spec_named("open", InputKind::Number, "index");
        }
        if let Some(i) = self
            .active_index()
            .filter(|index| self.visible_title_index(*index).is_some() && self.menu_enabled(*index))
        {
            s = s.active_descendant(format!("{}#item{i}", self.id));
        }
        for (i, e) in self.entries.iter().enumerate() {
            s = s.prop(format!("menu{i}"), &e.title);
        }
        s
    }

    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        let active = self.active_index();
        self.title_rects()
            .into_iter()
            .enumerate()
            .filter_map(|(i, rect)| {
                let visible = rect.intersect(self.rect);
                if visible.is_empty() {
                    return None;
                }
                let enabled = self.menu_enabled(i);
                let mut sem = y901_ui::Semantics::default()
                    .exposed(true)
                    .label(self.entries[i].title.clone())
                    .prop("index", i.to_string())
                    .disabled(!enabled);
                if enabled {
                    sem = sem.action("open").has_popup(PopupKind::Menu);
                }
                if active == Some(i) {
                    sem = sem.state("active", true);
                }
                if self.opened == Some(i) {
                    sem = sem.expanded(true).controls(self.popup_id(i));
                }
                Some(y901_ui::NodeInfo {
                    id: format!("{}#item{i}", self.id),
                    role: y901_ui::Role::MENU_ITEM,
                    rect: visible,
                    focused: false,
                    semantics: sem,
                    active_descendant: None,
                    children: Vec::new(),
                })
            })
            .collect()
    }

    fn a11y_virtual_parent(&self, target: &str) -> Option<String> {
        let index = self.virtual_title(target)?;
        self.visible_title_index(index).map(|_| self.id.clone())
    }

    fn a11y_virtual_event(&self, target: &str, event: &UiEvent) -> Option<UiEvent> {
        let index = self.virtual_title(target)?;
        if self.visible_title_index(index).is_none() || !self.menu_enabled(index) {
            return None;
        }
        match event {
            UiEvent::Action { name, .. } if name == "click" || name == "open" => {
                Some(UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::obj().set("index", index as i32),
                })
            }
            _ => None,
        }
    }
}

impl MenuBar {
    /// 解析合成标题 id（`<id>#item<index>`）。
    fn virtual_title(&self, target: &str) -> Option<usize> {
        let index = target
            .strip_prefix(self.id.as_str())?
            .strip_prefix("#item")?
            .parse()
            .ok()?;
        (index < self.entries.len()).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::layout::LayoutCache;
    use y901_ui::{Color, MouseButton, PointerCapture, Theme, UiTree};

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

    fn bar() -> MenuBar {
        MenuBar::new("bar")
            .menu(MenuEntry::new(
                "File",
                vec!["New".into(), "Open".into()],
                "file",
            ))
            .menu(MenuEntry::new("Edit", vec!["Undo".into()], "edit"))
            .menu(MenuEntry::new("View", vec!["Zoom".into()], "view"))
    }

    fn arrange(b: &mut MenuBar) {
        let mut cache = LayoutCache::new();
        b.measure(
            &Metrics,
            Constraints::loose(Size::new(400.0, 40.0)),
            &mut cache,
        );
        b.arrange(Rect::new(0.0, 0.0, 400.0, BAR_H), &Metrics, &mut cache);
    }

    struct ScaleMetrics(f32);
    impl TextMetrics for ScaleMetrics {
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

    struct PaintRec {
        theme: Theme,
        fills: Vec<(Rect, Color)>,
        strokes: Vec<(Rect, Color, f32)>,
        texts: Vec<(String, Color)>,
        text_origins: Vec<(Pos, String)>,
    }

    impl Default for PaintRec {
        fn default() -> Self {
            Self {
                theme: Theme::DARK,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                text_origins: Vec::new(),
            }
        }
    }

    impl TextMetrics for PaintRec {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 7.0, 14.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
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
            Size::new(400.0, 40.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            self.fills.push((rect, color));
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            self.strokes.push((rect, color, width));
        }

        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.text_origins.push((origin, text.to_string()));
            self.texts.push((text.to_string(), style.fg));
            text.chars().count() as f32 * 7.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}

        fn theme(&self) -> &Theme {
            &self.theme
        }
    }

    #[test]
    fn lays_out_titles_left_to_right_without_overlap() {
        let mut b = bar();
        arrange(&mut b);
        let rects = b.title_rects();
        assert_eq!(rects.len(), 3);
        for w in rects.windows(2) {
            assert!(w[0].right() <= w[1].x, "标题不应重叠");
        }
        assert_eq!(rects[0].h, BAR_H);
        assert_eq!(b.len(), 3);
        assert!(!b.is_empty());
    }

    #[test]
    fn hit_test_maps_points_to_the_right_title() {
        let mut b = bar();
        arrange(&mut b);
        let rects = b.title_rects();
        for (i, r) in rects.iter().enumerate() {
            assert_eq!(b.title_at(Pos::new(r.x + 1.0, r.y + 1.0)), Some(i));
        }
        assert_eq!(
            b.title_at(Pos::new(rects[2].right() + 50.0, 5.0)),
            None,
            "超出最后一个标题不应命中"
        );
        assert_eq!(
            b.title_at(Pos::new(5.0, BAR_H + 10.0)),
            None,
            "在栏外不命中"
        );
    }

    #[test]
    fn click_opens_a_popup_menu() {
        // 走真实 UiTree：request_popup 是"分发结束后挂载"，只有整棵树才能验证。
        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let r = tree.rect_of("bar").expect("bar 已布局");
        let pos = Pos::new(r.x + 10.0, r.y + 10.0);
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(tree.has_popup(), "点击菜单标题应挂载浮层");
        assert!(
            tree.popup_rect("bar.menu0").is_some(),
            "浮层 id 应是 bar.menu0"
        );
    }

    #[test]
    fn typography_menu_bar_forwards_style_to_popup_menu() {
        use crate::typography_test_support::{probe_typography, StyledProbe};

        let typography = probe_typography();
        let mut tree = UiTree::new(Box::new(bar().typography(typography.clone())));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let r = tree.rect_of("bar").expect("bar 已布局");
        let pos = Pos::new(r.x + 10.0, r.y + 10.0);
        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        let popup = tree
            .popup_as_mut::<Menu>("bar.menu0")
            .expect("菜单栏浮层应为 Menu");
        let mut probe = StyledProbe::default();
        popup.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.text.as_str())
                .collect::<Vec<_>>(),
            vec!["New", "Open"]
        );
        assert!(calls.iter().all(|call| call.typography == typography));
    }

    #[test]
    fn only_left_press_and_release_on_the_same_title_opens_a_menu() {
        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let r = tree.rect_of("bar").expect("bar 已布局");
        let first = Pos::new(r.x + 10.0, r.y + 10.0);
        let second = Pos::new(r.x + 80.0, r.y + 10.0);

        for button in [y901_ui::MouseButton::Right, y901_ui::MouseButton::Middle] {
            let _ = tree.dispatch(&UiEvent::MouseDown {
                pos: first,
                button,
                modifiers: Default::default(),
            });
            let _ = tree.dispatch(&UiEvent::MouseUp {
                pos: first,
                button,
                modifiers: Default::default(),
            });
            assert!(!tree.has_popup(), "{button:?} 不应打开菜单");
        }

        let _ = tree.dispatch(&UiEvent::MouseDown {
            pos: first,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        });
        let _ = tree.dispatch(&UiEvent::MouseUp {
            pos: second,
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(!tree.has_popup(), "按下/抬起不在同一标题时不应打开菜单");
    }

    #[test]
    fn menubar_press_captures_pointer_and_release_or_cancel_resolves() {
        let mut b = bar();
        arrange(&mut b);
        let r = b.title_rects()[0];
        let pos = Pos::new(r.x + r.w * 0.5, r.y + r.h * 0.5);

        let mut hover_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(&mut hover_ctx, &UiEvent::MouseMove { pos }),
            EventResult::Redraw
        );
        assert_eq!(
            b.event(&mut hover_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );

        let mut down_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Handled
        );
        assert_eq!(
            down_ctx.pointer_capture,
            Some(PointerCapture::Capture("bar".to_string()))
        );

        b.pointer_capture_lost();
        let mut cancelled_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(
                &mut cancelled_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Ignored,
            "捕获丢失后孤立 MouseUp 不得打开菜单"
        );
        assert!(cancelled_ctx.popup_requests.is_empty());

        let mut down_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        let _ = b.event(
            &mut down_ctx,
            &UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let mut up_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                }
            ),
            EventResult::Redraw
        );
        assert_eq!(up_ctx.pointer_capture, Some(PointerCapture::Release));
        assert_eq!(up_ctx.popup_requests.len(), 1, "同标题释放应请求菜单浮层");
    }

    #[test]
    fn non_left_buttons_do_not_cancel_active_left_press() {
        let mut b = bar();
        arrange(&mut b);
        let rect = b.title_rects()[0];
        let pos = Pos::new(rect.x + 4.0, rect.y + 4.0);

        let mut down_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(
                &mut down_ctx,
                &UiEvent::MouseDown {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Handled
        );
        assert_eq!(b.pressed_title, Some(0));
        assert_eq!(
            down_ctx.pointer_capture,
            Some(PointerCapture::Capture("bar".to_string()))
        );

        for button in [MouseButton::Right, MouseButton::Middle] {
            let mut ctx = EventCtx::new(None, Size::new(400.0, 40.0));
            assert_eq!(
                b.event(
                    &mut ctx,
                    &UiEvent::MouseDown {
                        pos,
                        button,
                        modifiers: Default::default(),
                    },
                ),
                EventResult::Ignored
            );
            assert!(ctx.pointer_capture.is_none());
            assert_eq!(b.pressed_title, Some(0));

            let mut ctx = EventCtx::new(None, Size::new(400.0, 40.0));
            assert_eq!(
                b.event(
                    &mut ctx,
                    &UiEvent::MouseUp {
                        pos,
                        button,
                        modifiers: Default::default(),
                    },
                ),
                EventResult::Ignored
            );
            assert!(ctx.pointer_capture.is_none());
            assert_eq!(b.pressed_title, Some(0));
        }

        let mut up_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Redraw
        );
        assert_eq!(up_ctx.popup_requests.len(), 1);
    }

    #[test]
    fn mouse_leave_and_capture_loss_cancel_hover_and_press() {
        let mut b = bar();
        arrange(&mut b);
        let rect = b.title_rects()[0];
        let pos = Pos::new(rect.x + 4.0, rect.y + 4.0);

        let mut hover_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(&mut hover_ctx, &UiEvent::MouseMove { pos }),
            EventResult::Redraw
        );
        assert_eq!(b.hovered, Some(0));
        let mut leave_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert!(b.hovered.is_none());
        assert!(leave_ctx.pointer_capture.is_none());

        let mut down_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        let _ = b.event(
            &mut down_ctx,
            &UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        b.pointer_capture_lost();
        assert!(b.hovered.is_none());
        assert!(b.pressed_title.is_none());
        let mut up_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(
                &mut up_ctx,
                &UiEvent::MouseUp {
                    pos,
                    button: MouseButton::Left,
                    modifiers: Default::default(),
                },
            ),
            EventResult::Ignored
        );
        assert!(up_ctx.popup_requests.is_empty());

        let mut down_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        let _ = b.event(
            &mut down_ctx,
            &UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let mut leave_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            b.event(&mut leave_ctx, &UiEvent::MouseLeave),
            EventResult::Redraw
        );
        assert_eq!(leave_ctx.pointer_capture, Some(PointerCapture::Release));
        assert!(b.pressed_title.is_none());
    }

    #[test]
    fn empty_menu_bar_is_not_focusable_and_rejects_empty_entries() {
        let mut empty = MenuBar::new("empty");
        arrange(&mut empty);
        assert!(!empty.focusable());
        let mut ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            empty.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(ctx.focus_vetoed);
        assert!(empty.active_index().is_none());

        let mut no_items = MenuBar::new("bar").menu(MenuEntry::new("Empty", Vec::new(), "empty"));
        arrange(&mut no_items);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            no_items.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::obj().set("index", 0),
                },
            ),
            EventResult::Handled
        );
        assert!(ctx.popup_requests.is_empty());
        let child = &no_items.a11y_virtual_children()[0];
        assert!(child.semantics.actions.is_empty());
        assert!(child.semantics.has_popup.is_none());
    }

    #[test]
    fn pressed_title_renders_pressed_background_and_foreground() {
        let mut b = bar();
        arrange(&mut b);
        let rect = b.title_rects()[0];
        let pos = Pos::new(rect.x + 4.0, rect.y + 4.0);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        let _ = b.event(
            &mut ctx,
            &UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Default::default(),
            },
        );
        let pressed = Theme::DARK.style(Role::LIST_ITEM, State::Pressed);
        let mut recorder = PaintRec::default();
        b.render(&mut recorder);
        assert!(
            recorder
                .fills
                .iter()
                .any(|(fill, color)| *fill == rect && *color == pressed.bg),
            "按下标题必须绘制 LIST_ITEM Pressed 背景"
        );
        assert_eq!(
            recorder
                .texts
                .iter()
                .find(|(text, _)| text == "File")
                .map(|(_, color)| *color),
            Some(pressed.fg)
        );
    }

    #[test]
    fn menu_bar_title_geometry_and_render_consume_padding_token() {
        let mut tokens = ThemeTokens::DEFAULT;
        tokens.control.padding_x = 20.0;
        let theme = Theme::DARK.with_tokens(tokens);
        let metrics = PaintRec {
            theme,
            ..PaintRec::default()
        };
        let mut b = bar();
        let mut cache = LayoutCache::new();
        b.measure(
            &metrics,
            Constraints::loose(Size::new(400.0, 40.0)),
            &mut cache,
        );
        b.arrange(Rect::new(0.0, 0.0, 400.0, BAR_H), &metrics, &mut cache);
        let rects = b.title_rects();
        assert_eq!(rects[0].w, 4.0 * 7.0 + tokens.control.padding_x * 2.0);
        assert_eq!(rects[1].x, rects[0].right());

        let mut recorder = PaintRec {
            theme,
            ..PaintRec::default()
        };
        b.render(&mut recorder);
        assert!(recorder.text_origins.iter().any(|(origin, text)| {
            text == "File" && (origin.x - (rects[0].x + tokens.control.padding_x)).abs() < 0.001
        }));
    }

    #[test]
    fn non_finite_scale_falls_back_to_unit_scale() {
        let mut b = bar();
        let mut cache = LayoutCache::new();
        let measured = b.measure(
            &ScaleMetrics(f32::NAN),
            Constraints::loose(Size::new(400.0, 40.0)),
            &mut cache,
        );
        assert_eq!(measured.h, BAR_H);
        assert_eq!(b.scale, 1.0);
        b.arrange(
            Rect::new(0.0, 0.0, 400.0, BAR_H),
            &ScaleMetrics(f32::INFINITY),
            &mut cache,
        );
        assert_eq!(b.scale, 1.0);
        assert!(b
            .title_rects()
            .iter()
            .all(|rect| rect.w.is_finite() && rect.w > 0.0));
    }

    #[test]
    fn opening_another_title_replaces_the_existing_popup() {
        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let open = |index: usize| UiEvent::Action {
            name: "open".to_string(),
            args: y901_ui::Json::obj().set("index", index),
        };

        assert_eq!(tree.dispatch_to("bar", &open(0)), EventResult::Redraw);
        assert_eq!(tree.popups().len(), 1);
        assert!(tree.popup_rect("bar.menu0").is_some());

        assert_eq!(tree.dispatch_to("bar", &open(1)), EventResult::Redraw);
        assert_eq!(tree.popups().len(), 1, "切换菜单不得叠加浮层");
        assert!(tree.popup_rect("bar.menu0").is_none());
        assert!(tree.popup_rect("bar.menu1").is_some());
    }

    #[test]
    fn escape_on_the_bar_closes_the_real_popup() {
        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let _ = tree.dispatch_to(
            "bar",
            &UiEvent::Action {
                name: "open".to_string(),
                args: y901_ui::Json::obj().set("index", 1),
            },
        );
        assert!(tree.popup_rect("bar.menu1").is_some());

        let _ = tree.dispatch_to(
            "bar",
            &UiEvent::Key {
                key: Key::Escape,
                modifiers: y901_ui::Modifiers::default(),
            },
        );
        assert!(!tree.has_popup(), "菜单栏收到 Esc 必须关闭真实浮层");
    }

    #[test]
    fn open_action_rejects_non_integer_indices() {
        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        for index in [f64::NAN, f64::INFINITY, 0.5, 1.9, -1.0, 3.0] {
            let event = UiEvent::Action {
                name: "open".to_string(),
                args: y901_ui::Json::obj().set("index", index),
            };
            let _ = tree.dispatch_to("bar", &event);
            assert!(!tree.has_popup(), "非法索引 {index} 不得打开菜单");
        }
    }

    #[test]
    fn keyboard_moves_between_titles_and_opens() {
        let mut b = bar();
        arrange(&mut b);
        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        b.event(&mut ctx, &UiEvent::Focus(true));
        assert_eq!(b.active_index(), Some(0));
        b.event(
            &mut ctx,
            &UiEvent::Key {
                key: Key::Right,
                modifiers: y901_ui::Modifiers::default(),
            },
        );
        assert_eq!(b.active_index(), Some(1));
        b.event(
            &mut ctx,
            &UiEvent::Key {
                key: Key::Left,
                modifiers: y901_ui::Modifiers::default(),
            },
        );
        assert_eq!(b.active_index(), Some(0));
        b.event(
            &mut ctx,
            &UiEvent::Key {
                key: Key::Escape,
                modifiers: y901_ui::Modifiers::default(),
            },
        );
        assert_eq!(b.active_index(), None);
    }

    #[test]
    fn semantics_lists_menus_and_active_index() {
        let mut b = bar();
        arrange(&mut b);
        let s = b.semantics();
        let props: Vec<_> = s
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert!(props.contains(&("menus", "3")));
        assert!(props.contains(&("menu0", "File")));
        assert!(props.contains(&("menu2", "View")));
        let open = s
            .actions
            .iter()
            .find(|action| action.name == "open")
            .expect("根菜单栏必须声明可被动作网关调用的 open");
        assert_eq!(open.input, InputKind::Number);
        assert_eq!(open.arg_name(), "index");
        assert_eq!(
            s.state.get("active").and_then(|v| v.as_f64()),
            Some(u32::MAX as f64)
        );
    }

    #[test]
    fn virtual_titles_expose_menu_popup_relationship() {
        let mut b = bar();
        arrange(&mut b);
        let children = b.a11y_virtual_children();
        assert_eq!(children.len(), 3);
        for child in &children {
            assert_eq!(child.semantics.has_popup, Some(PopupKind::Menu));
            assert!(child.semantics.controls.is_empty());
        }
        let canonical = b
            .a11y_virtual_event(
                "bar#item1",
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::obj(),
                },
            )
            .expect("virtual menu title must accept its declared open action");
        assert!(matches!(
            canonical,
            UiEvent::Action { ref name, ref args }
                if name == "open"
                    && args.get("index").and_then(|v| v.as_f64()) == Some(1.0)
        ));

        let mut ctx = EventCtx::new(None, Size::new(400.0, 200.0));
        assert_eq!(
            b.event(
                &mut ctx,
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::obj().set("index", 1),
                },
            ),
            EventResult::Redraw
        );
        let children = b.a11y_virtual_children();
        assert_eq!(
            children[1].semantics.controls,
            vec!["bar.menu1".to_string()]
        );
        assert_eq!(children[1].semantics.expanded, Some(true));
        assert!(children[0].semantics.controls.is_empty());
    }

    #[test]
    fn keyboard_opens_focuses_and_commits_a_menu_through_ui_tree() {
        use y901_ui::{Command, Modifiers};

        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert!(tree.set_focus(Some("bar".to_string())).is_ok());

        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            }),
            EventResult::Redraw
        );
        assert!(tree.has_popup(), "Enter 应打开菜单浮层");
        assert_eq!(tree.focus(), Some("bar.menu0"), "菜单打开后焦点应进入 Menu");
        tree.layout(Size::new(400.0, 300.0), &Metrics);

        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: Key::Down,
                modifiers: Modifiers::default(),
            }),
            EventResult::Redraw
        );
        assert_eq!(
            tree.popup_as_mut::<Menu>("bar.menu0")
                .expect("菜单应存在")
                .highlighted(),
            1
        );
        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            }),
            EventResult::Relayout
        );
        assert!(!tree.has_popup(), "选择菜单项后浮层应关闭");
        assert_eq!(tree.focus(), Some("bar"), "关闭后焦点应还给菜单栏");

        let commands = tree.drain_commands();
        assert_eq!(commands.len(), 1, "应产生一条菜单命令");
        match &commands[0] {
            Command::App { name, args } => {
                assert_eq!(name, "file");
                assert_eq!(
                    args.get("label").and_then(|v| v.as_str()),
                    Some("Open"),
                    "Enter 应提交当前高亮项"
                );
            }
            other => panic!("菜单动作应是 App 命令，实际 {other:?}"),
        }
        assert_eq!(
            tree.node_as_mut::<MenuBar>("bar")
                .expect("菜单栏应仍在树里")
                .active_index(),
            Some(0),
            "关闭后应保留 active，清掉 opened"
        );
    }

    #[test]
    fn external_popup_close_synchronizes_menu_bar_state() {
        let mut tree = UiTree::new(Box::new(bar()));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        assert_eq!(
            tree.dispatch_to(
                "bar",
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::obj().set("index", 0),
                },
            ),
            EventResult::Redraw
        );
        assert!(tree.popup_rect("bar.menu0").is_some());

        assert!(tree.close_popup("bar.menu0"));
        let menu_bar = tree.node_as_mut::<MenuBar>("bar").expect("menu bar");
        let children = menu_bar.a11y_virtual_children();
        assert_eq!(children[0].semantics.expanded, None);
        assert!(children[0].semantics.controls.is_empty());
        assert_eq!(
            menu_bar.active_index(),
            Some(0),
            "外部关闭后保留键盘 active，但不得保留 opened 视觉/无障碍状态"
        );
    }

    #[test]
    fn disabled_menus_and_items_cannot_open_or_expose_actions() {
        let mut tree = UiTree::new(Box::new(
            MenuBar::new("bar")
                .menu(MenuEntry::new(
                    "File",
                    vec!["New".into(), "Open".into()],
                    "file",
                ))
                .menu(MenuEntry::new("Edit", vec!["Undo".into()], "edit"))
                .menu(MenuEntry::new("View", vec!["Zoom".into()], "view"))
                .menu_disabled(1, true)
                .menu_item_disabled(0, 1, true),
        ));
        tree.layout(Size::new(400.0, 300.0), &Metrics);
        let children = tree
            .node_as_mut::<MenuBar>("bar")
            .expect("menu bar")
            .a11y_virtual_children();
        assert_eq!(children.len(), 3);
        assert!(children[0]
            .semantics
            .actions
            .iter()
            .any(|action| action.name == "open"));
        assert!(children[1].semantics.disabled);
        assert!(children[1].semantics.actions.is_empty());
        assert!(children[1].semantics.has_popup.is_none());
        let bar_semantics = tree
            .node_as_mut::<MenuBar>("bar")
            .expect("menu bar")
            .semantics();
        assert!(bar_semantics
            .actions
            .iter()
            .any(|action| action.name == "open"));

        assert_eq!(
            tree.dispatch_to(
                "bar",
                &UiEvent::Action {
                    name: "open".to_string(),
                    args: y901_ui::Json::obj().set("index", 1),
                }
            ),
            EventResult::Handled
        );
        assert!(!tree.has_popup(), "disabled menu must not open");

        let _ = tree.dispatch_to(
            "bar",
            &UiEvent::Action {
                name: "open".to_string(),
                args: y901_ui::Json::obj().set("index", 0),
            },
        );
        assert!(tree.has_popup());
        let menu = tree.popup_as_mut::<Menu>("bar.menu0").expect("menu");
        assert!(!menu.is_item_disabled(0));
        assert!(menu.is_item_disabled(1));

        let mut all_disabled = MenuBar::new("none")
            .menu(MenuEntry::new("Only", vec!["Item".into()], "only"))
            .menu_disabled(0, true);
        arrange(&mut all_disabled);
        assert!(!all_disabled.focusable());
        assert!(
            all_disabled.is_disabled(),
            "树级 disabled 必须与语义/焦点一致"
        );
        assert!(all_disabled.semantics().actions.is_empty());
        let mut ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        assert_eq!(
            all_disabled.event(&mut ctx, &UiEvent::Focus(true)),
            EventResult::Handled
        );
        assert!(ctx.focus_vetoed);
    }

    #[test]
    fn focus_ring_tracks_focus_visibility_source() {
        let mut bar = bar();
        arrange(&mut bar);
        let focus_color = Theme::DARK.tokens().focus_ring.color;

        let mut pointer_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        pointer_ctx.focus_visible = false;
        assert_eq!(
            bar.event(&mut pointer_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw
        );
        assert!(bar.focused && !bar.focus_visible);
        let mut recorder = PaintRec::default();
        bar.render(&mut recorder);
        assert!(
            recorder
                .fills
                .iter()
                .all(|(_, color)| *color != focus_color)
                && recorder
                    .strokes
                    .iter()
                    .all(|(_, color, _)| *color != focus_color)
        );

        let mut keyboard_ctx = EventCtx::new(None, Size::new(400.0, 40.0));
        keyboard_ctx.focus_visible = true;
        assert_eq!(
            bar.event(&mut keyboard_ctx, &UiEvent::Focus(true)),
            EventResult::Redraw,
            "同一焦点状态仅 focus-visible 变化也必须重绘"
        );
        assert!(bar.focused && bar.focus_visible);
        let mut recorder = PaintRec::default();
        bar.render(&mut recorder);
        assert!(
            recorder
                .fills
                .iter()
                .any(|(_, color)| *color == focus_color)
                || recorder
                    .strokes
                    .iter()
                    .any(|(_, color, _)| *color == focus_color)
        );
    }

    #[test]
    fn overflow_titles_are_not_painted_or_exposed_to_accessibility() {
        let mut bar = bar();
        let mut cache = LayoutCache::new();
        bar.measure(
            &Metrics,
            Constraints::loose(Size::new(50.0, 40.0)),
            &mut cache,
        );
        bar.arrange(Rect::new(0.0, 0.0, 50.0, BAR_H), &Metrics, &mut cache);

        let children = bar.a11y_virtual_children();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].semantics.label, "File");
        assert!(bar.title_rects()[1].x >= bar.rect.right());
        assert_eq!(bar.a11y_virtual_parent("bar#item1"), None);
        assert_eq!(
            bar.a11y_virtual_event(
                "bar#item1",
                &UiEvent::Action {
                    name: "click".to_string(),
                    args: y901_ui::Json::obj(),
                }
            ),
            None
        );
        assert_eq!(bar.a11y_virtual_parent("bar#item99"), None);

        let mut recorder = PaintRec::default();
        bar.render(&mut recorder);
        assert!(recorder.texts.iter().any(|(text, _)| text == "File"));
        assert!(recorder
            .texts
            .iter()
            .all(|(text, _)| text != "Edit" && text != "View"));
    }

    #[test]
    fn typography_menu_bar_uses_styled_measure_and_render_hooks() {
        use crate::typography_test_support::{probe_typography, StyledProbe, STYLED_HEIGHT};

        let typography = probe_typography();
        let mut bar = bar().typography(typography.clone());
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        let size = bar.measure(
            &probe,
            Constraints::loose(Size::new(400.0, 40.0)),
            &mut cache,
        );
        assert_eq!(size.h, BAR_H, "菜单栏高度保持既有 28px 几何");
        assert_eq!(bar.ink_overflow(&probe), Some(6.0));
        bar.arrange(Rect::new(0.0, 0.0, 400.0, BAR_H), &probe, &mut cache);

        let mut render_probe = StyledProbe::default();
        bar.render(&mut render_probe);
        assert_eq!(render_probe.legacy_draws.get(), 0);
        let calls = render_probe.styled_calls.borrow();
        let texts: Vec<&str> = calls.iter().map(|call| call.text.as_str()).collect();
        assert_eq!(texts, vec!["File", "Edit", "View"]);
        let pad = ThemeTokens::DEFAULT.control.padding_x;
        let expected_y = (BAR_H - STYLED_HEIGHT) * 0.5;
        for call in calls.iter() {
            assert_eq!(call.typography, typography);
            assert_eq!(call.style.size, Some(18.0));
            assert!(call.style.italic);
            assert!(!call.style.bold);
            assert!((call.origin.y - expected_y).abs() < 1e-4);
        }
        assert!((calls[0].origin.x - pad).abs() < 1e-4);
        let file_w = 4.0 * 7.0 + pad * 2.0;
        assert!((calls[1].origin.x - (file_w + pad)).abs() < 1e-4);
    }

    #[test]
    fn legacy_menu_bar_without_typography_never_uses_styled_hooks() {
        use crate::typography_test_support::StyledProbe;

        let mut bar = bar();
        let probe = StyledProbe::default();
        let mut cache = LayoutCache::new();
        bar.measure(
            &probe,
            Constraints::loose(Size::new(400.0, 40.0)),
            &mut cache,
        );
        assert_eq!(bar.ink_overflow(&probe), None);
        assert_eq!(probe.measure_styled_calls.get(), 0);
        assert_eq!(probe.line_height_styled_calls.get(), 0);
        bar.arrange(Rect::new(0.0, 0.0, 400.0, BAR_H), &probe, &mut cache);
        let mut render_probe = StyledProbe::default();
        bar.render(&mut render_probe);
        assert!(render_probe.styled_calls.borrow().is_empty());
        assert_eq!(render_probe.legacy_draws.get(), 3);
    }
}
