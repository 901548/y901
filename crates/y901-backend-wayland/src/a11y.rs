//! Wayland 主窗口与原生弹层的 AT-SPI 无障碍桥（feature `a11y`）。
//!
//! 与 X11 共用 [`y901_a11y::platform::unix_atspi::UnixAtspi`]，但 Wayland 没有
//! 全局窗口原点：`xdg_toplevel` 不暴露屏幕坐标。这里把根 bounds 固定为
//! **surface-local 物理像素** `(0, 0)..(width, height)`；控件矩形同样由 UI 树在
//! 物理像素空间布局，因此 `Window`/`Parent` 坐标关系保持一致。`Screen` 坐标
//! 只能表达为相对该 surface 的局部坐标，不能冒充真实桌面全局位置。
//!
//! 每个原生 `xdg_popup` 表面获得独立适配器，只发布该弹层的子树；主窗口适配器
//! 与弹层适配器各自维护 `NodeIdMap`，动作必须用产生它的适配器的映射回派。
//! 独立根只有在当前帧成功提交且 AT-SPI 客户端确实已连接时，才把弹层从主树
//! 过滤掉；否则 fail open，把弹层保留在主树中，避免无障碍树中丢失控件。
//!
//! 无障碍是 best-effort：适配器创建、树推送、动作回派都不能影响 Wayland 窗口
//! 生命周期。没有 AT-SPI 客户端时 `push` 只缓存最新树，动作队列为空。

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};

use y901_a11y::accesskit::{ActionRequest, NodeId, Rect as AccessKitRect};
use y901_a11y::platform::unix_atspi::UnixAtspi;
use y901_a11y::platform::NodeIdMap;
use y901_ui::{NodeInfo, Rect, Role, Semantics, UiTree};

/// 每个独立弹层根使用的稳定合成节点 id；不来自弹层 id 或用户文本。
pub(crate) const NATIVE_POPUP_ROOT_ID: &str = "__y901_native_popup_root__";

/// 独立弹层根的稳定无障碍名称；不回声任何用户文本。
pub(crate) const NATIVE_POPUP_ROOT_LABEL: &str = "Y901 native popup";

/// Wayland 顶层窗口的根 bounds（surface-local 物理像素）。
///
/// `width`/`height` 必须是当前物理 surface 尺寸，而不是逻辑尺寸；UI 树与
/// AccessKit 节点的 rect 都在同一物理像素空间。Wayland 无法获得 compositor
/// 分配的全局位置，因此原点固定为零。
pub(crate) fn main_window_accesskit_bounds(width: u32, height: u32) -> AccessKitRect {
    AccessKitRect {
        x0: 0.0,
        y0: 0.0,
        x1: width as f64,
        y1: height as f64,
    }
}

/// 从主树快照移除已经由独立 AT-SPI 根承载的原生弹层子树。
///
/// `native_ids` 只能包含本帧确认可独立承载的弹层 id；未确认的弹层必须保留在
/// 主树中（fail open），不能同时从两个根消失。
pub(crate) fn main_snapshot_without_native_popups(
    mut root: NodeInfo,
    native_ids: &HashSet<String>,
) -> NodeInfo {
    if native_ids.is_empty() {
        return root;
    }
    root.children
        .retain(|child| !native_ids.contains(child.id.as_str()));
    // 不留下指向已移除弹层的悬空 active descendant。
    if root
        .active_descendant
        .as_deref()
        .is_some_and(|target| root.find(target).is_none())
    {
        root.active_descendant = None;
        root.semantics.active_descendant = None;
    }
    root
}

/// 取出一个弹层子树并重基准、缩放到目标表面的物理像素合成根。
///
/// `UiTree::snapshot` 中的弹层子树使用主窗口坐标；Wayland 弹层表面拥有自己的
/// 局部坐标空间与 per-surface scale，因此整棵子树先减去弹层原点，再缩放到
/// `physical_width`/`physical_height` 对应的表面物理像素。非有限/空尺寸导致
/// 重基准失败时返回 `None`，调用方保持 fail open。
pub(crate) fn native_popup_snapshot(
    root: &NodeInfo,
    popup_id: &str,
    physical_width: u32,
    physical_height: u32,
) -> Option<NodeInfo> {
    let mut popup = root
        .children
        .iter()
        .find(|child| child.id == popup_id)?
        .clone();
    let origin = popup.rect;
    let surface_width = physical_width as f32;
    let surface_height = physical_height as f32;
    if !y901_a11y::rebase_subtree_to_surface_with_size(
        &mut popup,
        origin,
        surface_width,
        surface_height,
    ) {
        return None;
    }
    let mut semantics = Semantics::default()
        .exposed(true)
        .label(NATIVE_POPUP_ROOT_LABEL);
    semantics.role = Role::WINDOW;
    Some(NodeInfo {
        id: NATIVE_POPUP_ROOT_ID.to_string(),
        role: Role::WINDOW,
        rect: Rect::new(0.0, 0.0, surface_width, surface_height),
        focused: false,
        semantics,
        active_descendant: None,
        children: vec![popup],
    })
}

/// 一个 Wayland 顶层窗口拥有的 AT-SPI 适配器状态。
///
/// 独立持有 `UnixAtspi` 与最近一次推送的 `NodeIdMap`，避免窗口重建或异步动作
/// 使用过期映射。原生弹层另有各自的 [`NativePopupA11y`]。
pub(crate) struct WaylandA11y {
    bridge: UnixAtspi,
    node_ids: NodeIdMap,
    root_bounds: Option<AccessKitRect>,
    last_focused: Option<bool>,
    window_title: String,
}

impl WaylandA11y {
    /// 创建适配器；`UnixAtspi::new` 不会因缺少 D-Bus/AT-SPI 客户端而失败。
    pub(crate) fn new(window_title: String) -> Self {
        Self {
            bridge: UnixAtspi::new(),
            node_ids: NodeIdMap::default(),
            root_bounds: None,
            last_focused: None,
            window_title,
        }
    }

    /// 推当前语义树、surface bounds 与键盘焦点，并回派本轮动作。
    ///
    /// `width`/`height` 是物理像素尺寸，`focused` 来自 `wl_keyboard` 的
    /// enter/leave 事实，不根据指针焦点或应用状态猜测。
    #[cfg(test)]
    pub(crate) fn pump(&mut self, tree: &mut UiTree, width: u32, height: u32, focused: bool) {
        let root = tree.snapshot();
        self.pump_root(tree, root, width, height, focused);
    }

    /// 推已经准备好的主树快照（可已过滤独立弹层根），并回派本轮动作。
    pub(crate) fn pump_root(
        &mut self,
        tree: &mut UiTree,
        root: NodeInfo,
        width: u32,
        height: u32,
        focused: bool,
    ) {
        let bounds = main_window_accesskit_bounds(width, height);
        if self.root_bounds != Some(bounds) {
            self.bridge.set_root_window_bounds(bounds, bounds);
            self.root_bounds = Some(bounds);
        }
        if self.last_focused != Some(focused) {
            self.bridge.set_window_focused(focused);
            self.last_focused = Some(focused);
        }

        let (mut update, node_ids) = y901_a11y::to_tree_update_with_map(root);
        y901_a11y::ensure_update_root_label(&mut update, &self.window_title);
        self.bridge.push(update);
        self.node_ids = node_ids;

        let mut requests = Vec::new();
        while let Some(request) = self.bridge.poll_action() {
            requests.push(request);
        }
        dispatch_a11y_requests(tree, &self.node_ids, requests);
    }
}

/// 一个原生 `xdg_popup` 表面拥有的独立 AT-SPI 适配器。
pub(crate) struct NativePopupA11y {
    bridge: UnixAtspi,
    node_ids: NodeIdMap,
    tree_submitted: bool,
    last_published: bool,
    last_bounds: Option<AccessKitRect>,
    last_focused: Option<bool>,
    #[cfg(test)]
    last_root_id: Option<String>,
    #[cfg(test)]
    last_node_count: usize,
}

impl NativePopupA11y {
    /// 创建适配器；`UnixAtspi::new` 不会因缺少 D-Bus/AT-SPI 客户端失败。
    pub(crate) fn new() -> Self {
        Self {
            bridge: UnixAtspi::new(),
            node_ids: NodeIdMap::default(),
            tree_submitted: false,
            last_published: false,
            last_bounds: None,
            last_focused: None,
            #[cfg(test)]
            last_root_id: None,
            #[cfg(test)]
            last_node_count: 0,
        }
    }

    /// 同步这个弹层表面的子树、surface-local bounds 与键盘焦点。
    ///
    /// 返回 `true` 表示本帧可以把弹层从主树过滤掉：要求当前帧成功提交且适配器
    /// 已激活。`tree_root == None` 表示快照缺失或重基准失败，保留上一帧树而不是
    /// 发布空树，同时返回 `false`（fail open）。
    pub(crate) fn synchronize(
        &mut self,
        tree_root: Option<NodeInfo>,
        width: u32,
        height: u32,
        focused: bool,
    ) -> bool {
        let bounds = main_window_accesskit_bounds(width, height);
        if self.last_bounds != Some(bounds) {
            self.bridge.set_root_window_bounds(bounds, bounds);
            self.last_bounds = Some(bounds);
        }
        if self.last_focused != Some(focused) {
            self.bridge.set_window_focused(focused);
            self.last_focused = Some(focused);
        }
        self.last_published = false;
        if let Some(root) = tree_root {
            #[cfg(test)]
            {
                let mut node_count = 0usize;
                root.walk(&mut |_| node_count += 1);
                self.last_root_id = Some(root.id.clone());
                self.last_node_count = node_count;
            }
            let (update, node_ids) = y901_a11y::to_tree_update_with_map(root);
            self.node_ids = node_ids;
            self.bridge.push(update);
            self.tree_submitted = true;
            self.last_published = true;
        }
        standalone_popup_root_ready(
            self.tree_submitted,
            self.last_published,
            self.bridge.is_active(),
        )
    }

    /// 取出本适配器收到并已通过确证的动作。
    pub(crate) fn poll_actions(&mut self) -> Vec<ActionRequest> {
        let mut actions = Vec::new();
        while let Some(action) = self.bridge.poll_action() {
            actions.push(action);
        }
        actions
    }

    /// 用本适配器最近一次推送的映射解析 AccessKit 节点 id。
    pub(crate) fn y901_of(&self, node: NodeId) -> Option<String> {
        self.node_ids.y901_of(node).map(str::to_owned)
    }

    #[cfg(test)]
    pub(crate) fn last_root_id(&self) -> Option<&str> {
        self.last_root_id.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn last_node_count(&self) -> usize {
        self.last_node_count
    }

    #[cfg(test)]
    pub(crate) fn last_focused_state(&self) -> Option<bool> {
        self.last_focused
    }
}

/// 独立弹层根只有在已提交、本帧发布成功且客户端已连接时才可接管。
fn standalone_popup_root_ready(
    tree_submitted: bool,
    last_published: bool,
    adapter_active: bool,
) -> bool {
    tree_submitted && last_published && adapter_active
}

/// 把动作反查回当前 `UiTree`；目标已删除时丢弃并限频告警。
pub(crate) fn dispatch_a11y_requests(
    tree: &mut UiTree,
    node_ids: &NodeIdMap,
    requests: Vec<ActionRequest>,
) {
    for request in requests {
        if matches!(
            y901_a11y::dispatch_action_request(tree, node_ids, &request),
            y901_a11y::A11yActionOutcome::NodeGone
        ) {
            warn_dropped_action(request.target_node);
        }
    }
}

/// 用适配器局部映射解析后回派单条动作；合成根没有对应控件，静默忽略。
pub(crate) fn dispatch_one_a11y_request(
    tree: &mut UiTree,
    id: Option<String>,
    request: ActionRequest,
) {
    let Some(id) = id else {
        warn_dropped_action(request.target_node);
        return;
    };
    if id == NATIVE_POPUP_ROOT_ID {
        return;
    }
    let Some(target) = tree.a11y_focus_target(id.as_str()) else {
        warn_dropped_action(request.target_node);
        return;
    };
    match y901_a11y::route_action(request.action, request.data.as_ref()) {
        Some(y901_a11y::A11yDispatch::Focus) => {
            let _ = tree.set_focus(Some(target));
        }
        Some(y901_a11y::A11yDispatch::Blur) => {
            if tree.focus() == Some(target.as_str()) {
                let _ = tree.set_focus(None);
            }
        }
        Some(y901_a11y::A11yDispatch::Event(event)) => {
            tree.dispatch_to(id.as_str(), &event);
        }
        None => {}
    }
}

fn warn_dropped_action(node: NodeId) {
    static WARNINGS: AtomicU8 = AtomicU8::new(0);
    let prior = WARNINGS
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
            count.checked_add(1)
        })
        .unwrap_or(u8::MAX);
    if prior < 8 {
        eprintln!(
            "[y901] Wayland AT-SPI 动作指向已不存在的节点（AccessKit id {:?}），已丢弃",
            node
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    use y901_a11y::accesskit::{Action, ActionRequest, TreeId};
    use y901_ui::layout::LayoutCache;
    use y901_ui::{
        Constraints, Cursor, EventCtx, EventResult, Pos, Rect, RenderCtx, Role, Semantics, Size,
        TextMetrics, UiEvent, Widget,
    };

    struct ProbeButton {
        id: &'static str,
        rect: Rect,
        clicks: Rc<Cell<usize>>,
    }

    impl ProbeButton {
        fn new(id: &'static str, clicks: Rc<Cell<usize>>) -> Self {
            Self {
                id,
                rect: Rect::new(10.0, 20.0, 120.0, 32.0),
                clicks,
            }
        }
    }

    impl Widget for ProbeButton {
        fn id(&self) -> &str {
            self.id
        }

        fn role(&self) -> Role {
            Role::BUTTON
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            _constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            self.rect.size()
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn cursor_at(&self, _pos: Pos) -> Cursor {
            Cursor::Pointer
        }

        fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if matches!(event, UiEvent::Action { name, .. } if name == "click") {
                self.clicks.set(self.clicks.get() + 1);
                EventResult::Handled
            } else {
                EventResult::Ignored
            }
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

        fn semantics(&self) -> Semantics {
            Semantics::default()
                .exposed(true)
                .label("Probe Button")
                .action("click")
        }
    }

    #[test]
    fn bounds_are_surface_local_physical_extent() {
        assert_eq!(
            main_window_accesskit_bounds(1280, 720),
            AccessKitRect {
                x0: 0.0,
                y0: 0.0,
                x1: 1280.0,
                y1: 720.0,
            }
        );
        let tiny = main_window_accesskit_bounds(1, 1);
        assert_eq!((tiny.x0, tiny.y0, tiny.x1, tiny.y1), (0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn pump_tracks_bounds_focus_and_dispatch_uses_latest_node_map() {
        let clicks = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(ProbeButton::new("probe", Rc::clone(&clicks))));
        let mut a11y = WaylandA11y::new("Probe Window".to_string());
        assert!(!a11y.bridge.is_active(), "无 AT-SPI 客户端时不得伪报激活");

        a11y.pump(&mut tree, 800, 600, false);
        assert_eq!(
            a11y.root_bounds,
            Some(AccessKitRect {
                x0: 0.0,
                y0: 0.0,
                x1: 800.0,
                y1: 600.0,
            })
        );
        assert_eq!(a11y.last_focused, Some(false));
        assert!(
            !a11y.bridge.is_active(),
            "推送不能查询 D-Bus 客户端是否已连接"
        );
        let node = a11y
            .node_ids
            .accesskit_of("probe")
            .expect("按钮必须进入最近一次 NodeIdMap");
        assert_eq!(clicks.get(), 0);

        a11y.pump(&mut tree, 1024, 768, true);
        assert_eq!(
            a11y.root_bounds,
            Some(AccessKitRect {
                x0: 0.0,
                y0: 0.0,
                x1: 1024.0,
                y1: 768.0,
            })
        );
        assert_eq!(a11y.last_focused, Some(true));

        let request = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        };
        dispatch_a11y_requests(&mut tree, &a11y.node_ids, vec![request]);
        assert_eq!(clicks.get(), 1, "动作必须经最近一次映射回派到按钮");

        let stale = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: NodeId(u64::MAX),
            data: None,
        };
        dispatch_a11y_requests(&mut tree, &a11y.node_ids, vec![stale]);
        assert_eq!(clicks.get(), 1, "未知节点不得误派发到相邻控件");
    }

    fn node(id: &str, rect: Rect, children: Vec<NodeInfo>) -> NodeInfo {
        let semantics = Semantics::default().exposed(true).label(id);
        NodeInfo {
            id: id.to_string(),
            role: Role::PANEL,
            rect,
            focused: false,
            semantics,
            active_descendant: None,
            children,
        }
    }

    #[test]
    fn main_snapshot_filters_only_confirmed_native_popups_and_fails_open() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![
                node("main", Rect::new(0.0, 0.0, 640.0, 480.0), Vec::new()),
                node("menu", Rect::new(300.0, 100.0, 120.0, 40.0), Vec::new()),
                node("overlay", Rect::new(40.0, 40.0, 80.0, 24.0), Vec::new()),
            ],
        );
        let open = main_snapshot_without_native_popups(root.clone(), &HashSet::new());
        assert!(open.find("menu").is_some(), "未确认独立根时必须保留弹层");

        let filtered =
            main_snapshot_without_native_popups(root, &HashSet::from(["menu".to_string()]));
        let ids: Vec<&str> = filtered
            .children
            .iter()
            .map(|child| child.id.as_str())
            .collect();
        assert_eq!(ids, ["main", "overlay"]);
    }

    #[test]
    fn standalone_root_requires_publish_and_active_adapter() {
        assert!(standalone_popup_root_ready(true, true, true));
        assert!(!standalone_popup_root_ready(false, true, true));
        assert!(!standalone_popup_root_ready(true, false, true));
        assert!(!standalone_popup_root_ready(true, true, false));
    }

    #[test]
    fn native_popup_snapshot_rebases_rects_to_surface_local_origin() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![node(
                "menu",
                Rect::new(300.0, 200.0, 120.0, 40.0),
                vec![node(
                    "item",
                    Rect::new(310.0, 210.0, 100.0, 20.0),
                    Vec::new(),
                )],
            )],
        );
        let snapshot = native_popup_snapshot(&root, "menu", 120, 40).expect("弹层子树");
        assert_eq!(snapshot.id, NATIVE_POPUP_ROOT_ID);
        assert_eq!(snapshot.role, Role::WINDOW);
        assert_eq!(snapshot.semantics.label, NATIVE_POPUP_ROOT_LABEL);
        assert_eq!(snapshot.rect, Rect::new(0.0, 0.0, 120.0, 40.0));
        assert_eq!(
            snapshot.children[0].children[0].rect,
            Rect::new(10.0, 10.0, 100.0, 20.0)
        );
        assert!(!NATIVE_POPUP_ROOT_LABEL.contains("menu"));
    }

    #[test]
    fn native_popup_snapshot_scales_to_independent_surface_scale() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![node(
                "menu",
                Rect::new(300.0, 200.0, 120.0, 40.0),
                vec![node(
                    "item",
                    Rect::new(310.0, 210.0, 100.0, 20.0),
                    Vec::new(),
                )],
            )],
        );
        let snapshot = native_popup_snapshot(&root, "menu", 180, 60).expect("弹层子树");
        assert_eq!(snapshot.rect, Rect::new(0.0, 0.0, 180.0, 60.0));
        assert_eq!(
            snapshot.children[0].children[0].rect,
            Rect::new(15.0, 15.0, 150.0, 30.0),
            "1.5x 分数缩放必须同步作用于整棵无障碍子树"
        );
    }

    #[test]
    fn invalid_popup_snapshot_fails_closed_without_replacing_adapter_state() {
        let missing = node("root", Rect::ZERO, Vec::new());
        assert!(native_popup_snapshot(&missing, "menu", 120, 40).is_none());

        let invalid = node(
            "root",
            Rect::ZERO,
            vec![node(
                "menu",
                Rect::new(f32::NAN, 0.0, 120.0, 40.0),
                Vec::new(),
            )],
        );
        assert!(native_popup_snapshot(&invalid, "menu", 120, 40).is_none());

        let mut adapter = NativePopupA11y::new();
        let ready = adapter.synchronize(
            native_popup_snapshot(&invalid, "menu", 120, 40),
            120,
            40,
            true,
        );
        assert!(!ready, "快照缺失/非法时不得接管独立根");
        assert_eq!(
            adapter.last_bounds,
            Some(main_window_accesskit_bounds(120, 40))
        );
        assert_eq!(adapter.last_focused_state(), Some(true));
        assert!(adapter.last_root_id().is_none());
    }

    #[test]
    fn inactive_atspi_adapter_keeps_popup_in_main_tree() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![node(
                "menu",
                Rect::new(300.0, 100.0, 120.0, 40.0),
                Vec::new(),
            )],
        );
        let popup = native_popup_snapshot(&root, "menu", 120, 40).expect("弹层子树");
        let mut adapter = NativePopupA11y::new();
        let ready = adapter.synchronize(Some(popup), 120, 40, false);
        assert!(!ready, "没有 AT-SPI 客户端时不能接管独立根");
        assert_eq!(
            adapter.last_root_id(),
            Some(NATIVE_POPUP_ROOT_ID),
            "无客户端也应记录最近推送的合成根 id"
        );
        assert_eq!(
            adapter.last_node_count(),
            2,
            "合成根 + 原弹层根构成两节点最小子树"
        );
        let main = main_snapshot_without_native_popups(root, &HashSet::new());
        assert!(main.find("menu").is_some());
    }

    #[test]
    fn popup_action_dispatch_ignores_synthetic_root_and_stale_ids() {
        let clicks = Rc::new(Cell::new(0));
        let mut tree = UiTree::new(Box::new(ProbeButton::new("probe", Rc::clone(&clicks))));
        let request = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: NodeId(1),
            data: None,
        };
        dispatch_one_a11y_request(
            &mut tree,
            Some(NATIVE_POPUP_ROOT_ID.to_string()),
            request.clone(),
        );
        dispatch_one_a11y_request(&mut tree, None, request.clone());
        dispatch_one_a11y_request(&mut tree, Some("deleted-node".to_string()), request);
        assert_eq!(clicks.get(), 0);
    }
}
