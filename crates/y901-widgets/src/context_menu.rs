//! ContextMenu：右键点击处弹出菜单。
//!
//! 复用现有 `Menu` 作为浮层内容（不另造菜单控件）；本控件只负责：
//! 把右键位置变成 `anchor`、把菜单挂上浮层、并把选中结果转成回调。

use std::cell::Cell;
use std::rc::Rc;

/// 选中回调类型（抽名避免 clippy 的复杂类型警告）。
type SelectCallback = Rc<dyn Fn(usize, &str)>;

use crate::overlay::Menu;
use y901_ui::{
    Constraints, EventCtx, EventResult, MouseButton, PopupKind, Rect, RenderCtx, Role, Semantics,
    Size, TextMetrics, TypographyStyle, UiEvent, Widget,
};

/// 右键菜单宿主。
pub struct ContextMenu {
    id: String,
    /// 无障碍名称（读屏器念它）。空 = 不提供名称（**不再拿 id 顶替**）。
    label: String,
    items: Vec<String>,
    /// 每项是否禁用；与 `items` 等长。
    disabled_items: Vec<bool>,
    /// 选中回调（索引、标题）
    on_select: Option<SelectCallback>,
    /// 触发区域（通常铺满父容器）
    rect: Rect,
    /// 菜单浮层的打开态，由 `Menu::watch_open` 回写。
    open: Rc<Cell<bool>>,
    /// 整个宿主是否禁用。禁用时鼠标、键盘和无障碍动作都不得打开菜单。
    disabled: bool,
    /// 菜单已打开时被运行时禁用：下一次 Tick 请求关闭浮层。
    pending_close: bool,
    focused: bool,
    focus_visible: bool,
    /// 可选的完整 Typography 样式；弹出时转发给内部 `Menu`。
    typography: Option<TypographyStyle>,
}

impl ContextMenu {
    /// 创建右键菜单宿主。
    pub fn new(id: impl Into<String>, items: Vec<String>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            disabled_items: vec![false; items.len()],
            items,
            on_select: None,
            rect: Rect::ZERO,
            open: Rc::new(Cell::new(false)),
            disabled: false,
            pending_close: false,
            focused: false,
            focus_visible: false,
            typography: None,
        }
    }

    /// 禁用若干菜单项（0 起始下标；越界忽略）。
    pub fn disabled_items(mut self, indices: impl IntoIterator<Item = usize>) -> Self {
        self.disabled_items = vec![false; self.items.len()];
        for index in indices {
            if let Some(flag) = self.disabled_items.get_mut(index) {
                *flag = true;
            }
        }
        self
    }

    /// 禁用整个右键菜单宿主。
    ///
    /// 与 [`Self::disabled_items`] 不同：这里禁用的是打开菜单的入口本身。
    /// 禁用后宿主不进入 Tab 顺序、不响应右键/键盘，也不向无障碍工具声明
    /// popup 或动作。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        if disabled {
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
            self.focused = false;
            self.focus_visible = false;
            if self.open.replace(false) {
                self.pending_close = true;
            }
        }
        true
    }

    /// 第 `index` 项是否禁用；越界返回 `false`。
    pub fn is_item_disabled(&self, index: usize) -> bool {
        self.disabled_items.get(index).copied().unwrap_or(false)
    }

    fn has_enabled_item(&self) -> bool {
        self.items
            .iter()
            .enumerate()
            .any(|(index, _)| !self.is_item_disabled(index))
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

    /// 设置完整 Typography 样式（family / weight / style / fallback / language / 行高）。
    ///
    /// 样式在弹出时转发给内部 `Menu`，菜单项文字走 styled 度量/绘制 hook；
    /// 未设置时保持旧 `TextStyle` 路径与既有几何。与 `TextLabel::typography`
    /// 采用同一 opt-in 契约。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.typography = Some(style);
        self
    }

    /// 选中回调。
    pub fn on_select(mut self, f: impl Fn(usize, &str) + 'static) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }

    /// 浮层里菜单的 id（关闭时要用）。
    pub fn menu_id(&self) -> String {
        format!("{}__menu", self.id)
    }

    fn open_at(&self, ctx: &mut EventCtx, anchor: Rect) {
        let id = self.menu_id();
        let items = self.items.clone();
        let disabled_items = self
            .disabled_items
            .iter()
            .enumerate()
            .filter_map(|(index, disabled)| disabled.then_some(index))
            .collect::<Vec<_>>();
        let label = self.label.clone();
        let cb = self.on_select.clone();
        let open = self.open.clone();
        let typography = self.typography.clone();
        ctx.request_popup(
            Box::new(move || {
                let mut menu = Menu::new(id)
                    .items(items)
                    .disabled_items(disabled_items)
                    .label(label)
                    .watch_open(open);
                if let Some(typography) = typography {
                    menu = menu.typography(typography);
                }
                if let Some(cb) = cb {
                    menu = menu.on_select(move |i, label| cb(i, label));
                }
                // **必须显式 open**：Menu 的 render/event 都以 `open` 为门。
                menu.open();
                Box::new(menu)
            }),
            anchor,
        );
    }

    fn keyboard_anchor(&self) -> Rect {
        // 零尺寸锚点让 `open_popup` 按视口边界翻转；键盘触发没有鼠标坐标，
        // 以宿主中心作为触发器位置是最稳定且可预测的选择。
        Rect::new(
            self.rect.x + self.rect.w * 0.5,
            self.rect.y + self.rect.h * 0.5,
            0.0,
            0.0,
        )
    }

    fn flush_pending_close(&mut self, ctx: &mut EventCtx) -> bool {
        if !std::mem::take(&mut self.pending_close) {
            return false;
        }
        ctx.request_close_popup(self.menu_id());
        true
    }
}

impl Widget for ContextMenu {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        // **语义角色**：读屏器念"菜单"（配色仍走 panel 槽）。
        Role::MENU
    }

    fn focusable(&self) -> bool {
        !self.is_disabled()
    }

    fn is_disabled(&self) -> bool {
        // 空菜单或全部菜单项禁用时，宿主没有任何可观察动作。把它视为禁用
        // 可让焦点遍历、事件门控与无障碍状态保持一致。
        self.disabled || !self.has_enabled_item()
    }

    fn wants_tick(&self) -> bool {
        self.pending_close
    }

    fn measure(
        &mut self,
        _m: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        c.constrain(Size::new(c.max.w, c.max.h))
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

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        let flushed_close = matches!(event, UiEvent::Tick) && self.flush_pending_close(ctx);
        if let UiEvent::Focus(focused) = event {
            if self.is_disabled() && *focused {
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
        if self.is_disabled() {
            return if flushed_close {
                EventResult::Redraw
            } else {
                EventResult::Ignored
            };
        }
        if flushed_close {
            return EventResult::Redraw;
        }
        // 外部工具/读屏器不需要坐标：按索引直接执行菜单项回调。
        // 声明了 `select` 就必须有真实处理器，不能只让调试网关看到一条空契约。
        if let UiEvent::Action { name, args } = event {
            if name == "select" {
                let Some(cb) = self.on_select.as_ref() else {
                    return EventResult::Ignored;
                };
                let Some(index) = crate::action_arg_index(args, self.items.len()) else {
                    return EventResult::Ignored;
                };
                if self.is_item_disabled(index) {
                    return EventResult::Ignored;
                }
                cb(index, &self.items[index]);
                // 菜单项的真实点击会关闭浮层；无障碍/RPC 的 select 必须与点击
                // 保持同一可观察结果，否则回调执行后菜单仍留在屏幕上。
                ctx.request_close_popup(self.menu_id());
                return EventResult::Handled;
            }
        }
        // 键盘触发：焦点在宿主上时 Enter/Space/F10(Shift+F10 的平台归一化)
        // 都必须打开与右键同样的菜单。事件循环只把键发给焦点节点，因此这里
        // 不再重复检查焦点。
        match event {
            UiEvent::Key {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' ') | y901_ui::Key::Function(10),
                ..
            } => {
                self.open_at(ctx, self.keyboard_anchor());
                return EventResult::Handled;
            }
            UiEvent::KeyRepeat {
                key: y901_ui::Key::Enter | y901_ui::Key::Char(' ') | y901_ui::Key::Function(10),
                ..
            } => return EventResult::Handled,
            _ => {}
        }

        // 只处理右键：左键交给下层（选择、拖拽等）。anchor 用鼠标位置，
        // open_popup 会做边界翻转。
        match event {
            UiEvent::MouseDown {
                pos,
                button: MouseButton::Right,
                ..
            } if self.rect.contains(*pos) => {
                self.open_at(ctx, Rect::new(pos.x, pos.y, 0.0, 0.0));
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        // 宿主通常只是右键接收区；键盘聚焦时必须提供可见焦点，否则用户无法
        // 知道 Enter/Space 将作用于哪个区域。
        if self.focused && self.focus_visible && !self.is_disabled() && !self.rect.is_empty() {
            let radius = ctx.theme().tokens().radius.sm.max(0.0) * ctx.scale();
            crate::style::paint_focus_ring(ctx, self.rect, radius);
        }
    }

    fn semantics(&self) -> Semantics {
        let mut sem = Semantics::default()
            .exposed(true)
            .label(self.label.clone())
            .disabled(self.is_disabled())
            .prop("items", self.items.len().to_string());
        // 非空菜单宿主会响应右键并打开菜单浮层。`Menu::watch_open` 同步
        // 浮层打开态，因此只在菜单真实存在时声明 controls；关闭后立即清除，
        // 不会留下悬空的 aria-controls。
        if !self.is_disabled() {
            sem = sem.has_popup(PopupKind::Menu);
            if self.open.get() {
                sem = sem.controls(self.menu_id());
            }
        }
        // 只有配置了回调，`select` 才有可观察效果；否则不要把空契约暴露给外部工具。
        // 右键菜单弹出后的选项仍由 `Menu` 自己提供 select 动作。
        if self.on_select.is_some() && !self.is_disabled() {
            sem = sem.action_spec_named("select", y901_ui::InputKind::Number, "index");
        }
        sem
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc as StdRc;
    use y901_render::soft::SoftBackend;
    use y901_render::MyFontEngine;
    use y901_ui::{Pos, UiTree};

    const W: u32 = 240;
    const H: u32 = 200;

    fn soft() -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cw, ch);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("engine");
        SoftBackend::new_headless(W, H, Box::new(engine), cell).expect("soft")
    }

    fn tree_with(hits: StdRc<Cell<usize>>) -> UiTree {
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into(), "删除".into()])
            .on_select(move |_i, _l| hits.set(hits.get() + 1));
        let mut t = UiTree::new(Box::new(menu));
        t.layout(Size::new(W as f32, H as f32), &soft());
        t
    }

    fn right_click(pos: Pos) -> UiEvent {
        UiEvent::MouseDown {
            pos,
            button: MouseButton::Right,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn right_click_opens_a_menu_popup() {
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits);
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        assert_eq!(tree.popups().len(), 1, "右键后应出现一个浮层");
        eprintln!("[ctx] 右键后浮层数 = {}", tree.popups().len());
    }

    #[test]
    fn left_click_does_not_open_the_menu() {
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits);
        tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(40.0, 40.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert!(tree.popups().is_empty(), "左键不应弹出右键菜单");
    }

    #[test]
    fn menu_is_painted_with_real_pixels() {
        let mut soft = soft();
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits);

        // 基线：未弹出
        tree.invalidate_all();
        soft.clear();
        tree.render(&mut soft);
        let before = soft.pixels().to_vec();

        // 右键弹出后再渲染
        tree.dispatch(&right_click(Pos::new(60.0, 60.0)));
        tree.layout(Size::new(W as f32, H as f32), &soft);
        // 弹层开启动画从 progress=0 开始，此时隔离层整组透明；
        // 像素测试验证的是稳定态，先把动画推进到完成。
        tree.tick_animations(std::time::Duration::from_millis(
            y901_ui::animation::POPUP_OPEN_MS,
        ));
        tree.invalidate_all();
        soft.clear();
        tree.render(&mut soft);
        let after = soft.pixels().to_vec();

        let changed = before
            .chunks_exact(4)
            .zip(after.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("[ctx] 弹出前后差异像素 = {changed}");

        // 为什么用"差异像素"而不是"非背景像素"：Menu 会在整个可见区盖一层 25% 黑色遮罩，
        // 任何一个像素都"不等于遮罩前的背景"，因此在弹出帧里找不到可用的背景基准。
        assert!(changed > 100, "菜单应有可见内容，实测变化像素 {changed}");
    }

    #[test]
    fn clicking_a_menu_item_fires_the_callback_and_closes_the_popup() {
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits.clone());
        let soft = soft();
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        tree.layout(Size::new(W as f32, H as f32), &soft);

        // 用新增的 `popup_as_mut` 拿到浮层里的具体类型，从而知道"点哪里命中第 0 项"
        let item = tree
            .popup_as_mut::<Menu>("ctx__menu")
            .and_then(|m| m.item_rect_at(0))
            .expect("应能拿到菜单的第 0 项矩形");

        let pos = Pos::new(item.x + item.w * 0.5, item.y + item.h * 0.5);
        tree.dispatch(&UiEvent::MouseDown {
            pos,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert_eq!(hits.get(), 0, "按下只建立按压态，不得提前提交");

        tree.dispatch(&UiEvent::MouseUp {
            pos,
            button: MouseButton::Left,
            modifiers: Default::default(),
        });

        assert_eq!(hits.get(), 1, "点菜单项应触发一次回调");
        assert_eq!(tree.popups().len(), 0, "点菜单项后浮层应关闭");
    }

    #[test]
    fn popup_as_mut_returns_none_for_the_wrong_type() {
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits);
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        // 类型不对 → None（不 panic）
        assert!(tree
            .popup_as_mut::<crate::button::Button>("ctx__menu")
            .is_none());
        // id 不对 → None
        assert!(tree.popup_as_mut::<Menu>("nope").is_none());
        // 正确类型 → Some
        assert!(tree.popup_as_mut::<Menu>("ctx__menu").is_some());
    }

    #[test]
    fn clicking_outside_closes_the_popup() {
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits.clone());
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        let soft = soft();
        tree.layout(Size::new(W as f32, H as f32), &soft);
        assert_eq!(tree.popups().len(), 1);

        // 点一个远离菜单的位置（右下角）
        tree.dispatch(&UiEvent::MouseDown {
            pos: Pos::new(W as f32 - 2.0, H as f32 - 2.0),
            button: MouseButton::Left,
            modifiers: Default::default(),
        });
        assert_eq!(tree.popups().len(), 0, "点击外部应关闭菜单");
        assert_eq!(hits.get(), 0, "点击外部不应触发选中回调");
    }

    #[test]
    fn empty_menu_does_not_open() {
        let mut t = UiTree::new(Box::new(ContextMenu::new("ctx", Vec::new())));
        t.layout(Size::new(W as f32, H as f32), &soft());
        t.dispatch(&right_click(Pos::new(20.0, 20.0)));
        assert!(t.popups().is_empty(), "没有菜单项时不应弹出空菜单");
    }

    #[test]
    fn semantics_expose_menu_popup_when_closed() {
        let non_empty = ContextMenu::new("ctx", vec!["复制".into()]);
        let semantics = non_empty.semantics();
        assert_eq!(semantics.has_popup, Some(PopupKind::Menu));
        assert!(
            semantics.controls.is_empty(),
            "菜单未打开时不能声明 controls"
        );

        let empty = ContextMenu::new("empty", Vec::new());
        assert_eq!(empty.semantics().has_popup, None);
    }

    #[test]
    fn open_menu_is_exposed_as_controlled_then_clears_on_close() {
        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits);
        assert!(
            tree.node_semantics("ctx")
                .expect("宿主节点存在")
                .controls
                .is_empty(),
            "初始语义不应引用尚未挂载的菜单"
        );

        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        let open = tree.node_semantics("ctx").expect("宿主节点存在");
        assert_eq!(open.has_popup, Some(PopupKind::Menu));
        assert_eq!(
            open.controls,
            vec!["ctx__menu".to_string()],
            "菜单挂载后宿主应控制真实浮层"
        );

        assert!(tree.close_popup("ctx__menu"), "关闭应命中真实浮层");
        let closed = tree.node_semantics("ctx").expect("宿主节点存在");
        assert_eq!(closed.has_popup, Some(PopupKind::Menu));
        assert!(
            closed.controls.is_empty(),
            "浮层关闭后 controls 必须立即清空"
        );
    }

    #[test]
    fn select_action_invokes_the_same_callback_as_a_menu_item() {
        let bare = ContextMenu::new("bare", vec!["复制".into()]);
        assert!(
            bare.semantics().actions.is_empty(),
            "没有回调时不应暴露一个必然空转的 select"
        );
        let empty = ContextMenu::new("empty", Vec::new()).on_select(|_, _| {});
        assert!(
            empty.semantics().actions.is_empty(),
            "空菜单不应暴露永远无法命中的 select"
        );

        let picked = StdRc::new(Cell::new(None::<usize>));
        let seen = picked.clone();
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()])
            .on_select(move |index, _label| seen.set(Some(index)));
        let mut tree = UiTree::new(Box::new(menu));
        tree.layout(Size::new(W as f32, H as f32), &soft());

        let action = UiEvent::Action {
            name: "select".to_string(),
            args: y901_ui::Json::obj().set("index", 1),
        };
        let result = tree.dispatch_to("ctx", &action);
        assert!(result.is_handled(), "声明的 select 动作必须被执行");
        assert_eq!(picked.get(), Some(1), "回调应收到被选中的索引");

        let invalid = UiEvent::Action {
            name: "select".to_string(),
            args: y901_ui::Json::obj().set("index", 9),
        };
        assert_eq!(
            tree.dispatch_to("ctx", &invalid),
            EventResult::Ignored,
            "越界索引不能被静默接受"
        );
        assert_eq!(picked.get(), Some(1), "越界索引不应再次触发回调");
    }

    #[test]
    fn select_action_rejects_non_integer_indices() {
        let hits = StdRc::new(Cell::new(0));
        let seen = hits.clone();
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()])
            .on_select(move |_index, _label| seen.set(seen.get() + 1));
        let mut tree = UiTree::new(Box::new(menu));
        tree.layout(Size::new(W as f32, H as f32), &soft());

        for index in [f64::NAN, f64::INFINITY, 0.5, 1.9, -1.0, 2.0] {
            let action = UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", index),
            };
            assert_eq!(
                tree.dispatch_to("ctx", &action),
                EventResult::Ignored,
                "非法索引 {index} 不得触发回调"
            );
        }
        assert_eq!(hits.get(), 0);
    }

    #[test]
    fn select_action_closes_an_open_context_menu() {
        let hits = StdRc::new(Cell::new(0));
        let seen = hits.clone();
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()])
            .on_select(move |_index, _label| seen.set(seen.get() + 1));
        let mut tree = UiTree::new(Box::new(menu));
        let soft = soft();
        tree.layout(Size::new(W as f32, H as f32), &soft);
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        assert_eq!(tree.popups().len(), 1);

        let action = UiEvent::Action {
            name: "select".to_string(),
            args: y901_ui::Json::obj().set("index", 1),
        };
        assert!(
            tree.dispatch_to("ctx", &action).is_handled(),
            "select 动作必须被处理"
        );
        assert_eq!(hits.get(), 1);
        assert!(
            tree.popups().is_empty(),
            "无障碍 select 与真实点击应关闭菜单"
        );
    }

    #[test]
    fn disabled_items_reject_actions_and_all_disabled_suppresses_popup() {
        let hits = StdRc::new(Cell::new(0));
        let observed = hits.clone();
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()])
            .disabled_items([0])
            .on_select(move |_index, _label| observed.set(observed.get() + 1));
        let mut tree = UiTree::new(Box::new(menu));
        let soft = soft();
        tree.layout(Size::new(W as f32, H as f32), &soft);

        for index in [0.0, 9.0] {
            let action = UiEvent::Action {
                name: "select".to_string(),
                args: y901_ui::Json::obj().set("index", index),
            };
            assert_eq!(
                tree.dispatch_to("ctx", &action),
                EventResult::Ignored,
                "禁用或越界索引不得触发回调"
            );
        }
        assert_eq!(hits.get(), 0);
        let action = UiEvent::Action {
            name: "select".to_string(),
            args: y901_ui::Json::obj().set("index", 1),
        };
        assert!(tree.dispatch_to("ctx", &action).is_handled());
        assert_eq!(hits.get(), 1);

        let hits = StdRc::new(Cell::new(0));
        let all_disabled = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()])
            .disabled_items([0, 1])
            .on_select(move |_, _| hits.set(hits.get() + 1));
        let semantics = all_disabled.semantics();
        assert_eq!(semantics.has_popup, None);
        assert!(semantics.actions.is_empty());
        let mut tree = UiTree::new(Box::new(all_disabled));
        tree.layout(Size::new(W as f32, H as f32), &soft);
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        assert!(
            tree.popups().is_empty(),
            "全部禁用时不能弹出没有任何可操作项的菜单"
        );

        let partial =
            ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()]).disabled_items([0]);
        let mut tree = UiTree::new(Box::new(partial));
        tree.layout(Size::new(W as f32, H as f32), &soft);
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        let menu = tree.popup_as_mut::<Menu>("ctx__menu").expect("menu popup");
        assert!(menu.is_item_disabled(0));
        assert!(!menu.is_item_disabled(1));
    }

    #[test]
    fn keyboard_activation_opens_menu_and_moves_focus_into_it() {
        use y901_ui::{Key, Modifiers};

        for key in [Key::Enter, Key::Char(' '), Key::Function(10)] {
            let hits = StdRc::new(Cell::new(0));
            let mut tree = tree_with(hits);
            assert!(
                tree.set_focus(Some("ctx".to_string())).is_ok(),
                "非空且未禁用的宿主必须可聚焦"
            );

            let result = tree.dispatch(&UiEvent::Key {
                key,
                modifiers: Modifiers::default(),
            });
            assert!(
                result.is_handled(),
                "{key:?} 应打开右键菜单，实际 {result:?}"
            );
            assert_eq!(tree.popups().len(), 1, "{key:?} 应只打开一个浮层");
            assert_eq!(
                tree.focus(),
                Some("ctx__menu"),
                "{key:?} 打开菜单后焦点必须进入浮层，键盘才能继续操作"
            );
            assert_eq!(
                tree.node_semantics("ctx").expect("宿主节点存在").controls,
                vec!["ctx__menu".to_string()],
                "键盘打开后宿主语义应同步 controls"
            );
        }
    }

    #[test]
    fn key_repeat_does_not_reopen_or_stack_the_menu() {
        use y901_ui::{Key, Modifiers};

        let hits = StdRc::new(Cell::new(0));
        let mut tree = tree_with(hits);
        assert!(tree.set_focus(Some("ctx".to_string())).is_ok());
        let repeat = UiEvent::KeyRepeat {
            key: Key::Enter,
            modifiers: Modifiers::default(),
        };
        assert!(
            tree.dispatch(&repeat).is_handled(),
            "长按产生的重复键应被吞掉，不能穿透到底层"
        );
        assert!(tree.popups().is_empty(), "KeyRepeat 不能打开菜单");
    }

    #[test]
    fn disabled_host_rejects_focus_pointer_keyboard_action_and_semantics() {
        use y901_ui::{Key, Modifiers};

        let hits = StdRc::new(Cell::new(0));
        let observed = hits.clone();
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()])
            .disabled(true)
            .on_select(move |_, _| observed.set(observed.get() + 1));
        assert!(menu.is_disabled());
        assert!(!menu.focusable(), "禁用宿主不得进入 Tab 顺序");

        let semantics = menu.semantics();
        assert!(semantics.disabled, "语义必须声明 disabled");
        assert_eq!(semantics.has_popup, None, "禁用时不得声明 popup");
        assert!(
            semantics.actions.is_empty(),
            "禁用时不得暴露必然空转的 select"
        );

        let mut tree = UiTree::new(Box::new(menu));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        assert!(
            tree.set_focus(Some("ctx".to_string())).is_err(),
            "禁用宿主必须拒绝程序化聚焦"
        );

        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        assert!(tree.popups().is_empty(), "禁用宿主不得响应右键");

        assert_eq!(
            tree.dispatch(&UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            }),
            EventResult::Ignored,
            "禁用宿主不得响应键盘"
        );

        let action = UiEvent::Action {
            name: "select".to_string(),
            args: y901_ui::Json::obj().set("index", 0),
        };
        assert_eq!(
            tree.dispatch_to("ctx", &action),
            EventResult::Ignored,
            "禁用宿主不得响应无障碍动作"
        );
        assert_eq!(hits.get(), 0, "禁用期间不得触发任何选择回调");
    }

    #[test]
    fn set_disabled_clears_focus_state_and_reports_transitions() {
        let mut menu = ContextMenu::new("ctx", vec!["复制".into()]);
        assert!(!menu.set_disabled(false), "状态未变化时返回 false");
        assert!(menu.set_disabled(true));
        assert!(!menu.set_disabled(true));
        assert!(menu.is_disabled());
        assert!(!menu.focusable());
        assert!(menu.set_disabled(false));
        assert!(!menu.is_disabled());
        assert!(menu.focusable());
    }

    #[test]
    fn disabling_open_host_closes_popup_on_next_tick() {
        let menu = ContextMenu::new("ctx", vec!["复制".into(), "粘贴".into()]);
        let mut tree = UiTree::new(Box::new(menu));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        assert_eq!(tree.popups().len(), 1, "前置：右键应打开菜单浮层");

        assert!(tree.with_node_mut("ctx", &mut |widget| {
            let menu = widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<ContextMenu>())
                .expect("ContextMenu");
            assert!(menu.set_disabled(true));
        }));
        let host = tree.node_semantics("ctx").expect("宿主节点存在");
        assert!(host.disabled, "禁用后宿主语义必须同步");
        assert!(host.controls.is_empty(), "禁用后不得继续声明 controls");
        assert_eq!(
            tree.tick_subscribers(),
            0,
            "订阅计数在 Tick 分发后才更新，前置为 0"
        );

        let result = tree.dispatch(&UiEvent::Tick);
        assert!(
            result.needs_redraw(),
            "禁用已打开宿主后的下一次 Tick 必须请求关闭浮层"
        );
        assert!(
            tree.popups().is_empty(),
            "运行时禁用后已打开的菜单浮层不得继续停留"
        );
        assert_eq!(tree.tick_subscribers(), 0, "关闭请求完成后应退订 Tick");

        assert_eq!(
            tree.dispatch_to("ctx", &UiEvent::Tick),
            EventResult::Ignored,
            "禁用宿主不应响应后续 Tick"
        );
    }

    #[test]
    fn typography_context_menu_forwards_style_to_popup_menu() {
        use crate::typography_test_support::{probe_typography, StyledProbe};

        let typography = probe_typography();
        let menu = ContextMenu::new("ctx", vec!["Copy".into(), "Paste".into()])
            .typography(typography.clone());
        let popup_id = menu.menu_id();
        let mut tree = UiTree::new(Box::new(menu));
        tree.layout(Size::new(W as f32, H as f32), &soft());
        tree.dispatch(&right_click(Pos::new(40.0, 40.0)));
        tree.layout(Size::new(W as f32, H as f32), &soft());

        let popup = tree
            .popup_as_mut::<Menu>(&popup_id)
            .expect("context menu popup");
        let mut probe = StyledProbe::default();
        popup.render(&mut probe);
        assert_eq!(probe.legacy_draws.get(), 0);
        let calls = probe.styled_calls.borrow();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Copy", "Paste"]
        );
        assert!(calls.iter().all(|call| call.typography == typography));
    }
}
