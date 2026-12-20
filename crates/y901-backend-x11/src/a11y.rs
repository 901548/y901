//! Native popup AT-SPI roots.
//!
//! The main window keeps its existing [`UnixAtspi`] adapter. Every native
//! popup surface gets a second adapter whose tree contains only that popup's
//! subtree. The two adapters share the same [`UiTree`] for actions, but never
//! share a `NodeIdMap`: an action must be resolved against the tree that was
//! last pushed by the adapter that produced it.
//!
//! A11y is deliberately best-effort. Creating, updating, or dropping an
//! adapter must never change native-popup hosting or trigger an Overlay
//! fallback; that is enforced by the call site in `window.rs`.
//!
//! The main-window snapshot may omit a popup only after that popup's
//! standalone AT-SPI root has been successfully submitted **and** the adapter
//! is actually active. Missing/rebase-failed snapshots and adapters without a
//! connected AT-SPI client therefore fail open: the popup stays in the main
//! tree instead of disappearing from both roots.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};

use y901_a11y::accesskit::{ActionRequest, NodeId, Rect as AccessKitRect};
use y901_a11y::platform::unix_atspi::UnixAtspi;
use y901_a11y::platform::NodeIdMap;
use y901_ui::{NodeInfo, PopupFocusOwner, Rect, Role, Semantics, UiTree};

/// Stable synthetic root id used by every native-popup AT-SPI adapter.
///
/// The id is intentionally not derived from a popup id or user text. Actions
/// targeting this synthetic root have no Y901 node and are ignored.
pub(crate) const NATIVE_POPUP_ROOT_ID: &str = "__y901_native_popup_root__";

/// Stable, non-user-authored accessible name for a native-popup root.
pub(crate) const NATIVE_POPUP_ROOT_LABEL: &str = "Y901 native popup";

/// Remove native popup subtrees from the main-window snapshot.
///
/// `UiTree::snapshot` appends open popups as direct children of the window
/// root. Native surfaces expose those children through their own adapters, so
/// keeping successfully published popups in the main tree would duplicate them
/// in AT-SPI. `native_ids` must therefore contain only ids confirmed by
/// [`NativePopupA11y::synchronize`] for the current frame.
pub(crate) fn main_snapshot_without_native_popups(
    mut root: NodeInfo,
    native_ids: &HashSet<String>,
) -> NodeInfo {
    if native_ids.is_empty() {
        return root;
    }
    root.children
        .retain(|child| !native_ids.contains(child.id.as_str()));
    // An active descendant that pointed into a removed popup must not survive
    // as a dangling AccessKit reference.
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

/// Find one popup subtree and turn it into a surface-local synthetic root.
///
/// The popup root in `UiTree::snapshot` already carries the placed popup
/// rect. Descendants are arranged in the same main-window coordinate space, so
/// subtract that origin from the whole subtree before exposing it through an
/// adapter whose window origin is the surface's screen origin.
pub(crate) fn native_popup_snapshot(root: &NodeInfo, popup_id: &str) -> Option<NodeInfo> {
    let mut popup = root
        .children
        .iter()
        .find(|child| child.id == popup_id)?
        .clone();
    let origin = popup.rect;
    if !y901_a11y::rebase_subtree_to_surface(&mut popup, origin) {
        return None;
    }

    let mut semantics = Semantics::default()
        .exposed(true)
        .label(NATIVE_POPUP_ROOT_LABEL);
    semantics.role = Role::WINDOW;

    Some(NodeInfo {
        id: NATIVE_POPUP_ROOT_ID.to_string(),
        role: Role::WINDOW,
        rect: Rect::new(0.0, 0.0, origin.w, origin.h),
        focused: false,
        semantics,
        active_descendant: None,
        children: vec![popup],
    })
}

/// Convert a UI rectangle to the floating-point rectangle used by AccessKit.
pub(crate) fn accesskit_bounds(rect: Rect) -> AccessKitRect {
    AccessKitRect {
        x0: rect.x as f64,
        y0: rect.y as f64,
        x1: (rect.x + rect.w.max(0.0)) as f64,
        y1: (rect.y + rect.h.max(0.0)) as f64,
    }
}

/// Main-window AT-SPI root bounds in root-window (physical) coordinates.
///
/// The client origin comes from `TranslateCoordinates`; the client size is the
/// physical X drawable size tracked by the window. Keeping this pure makes
/// negative/multi-monitor origins testable without an X server.
pub(crate) fn main_window_accesskit_bounds(
    origin: (i16, i16),
    width: u16,
    height: u16,
) -> AccessKitRect {
    AccessKitRect {
        x0: origin.0 as f64,
        y0: origin.1 as f64,
        x1: origin.0 as f64 + width as f64,
        y1: origin.1 as f64 + height as f64,
    }
}

/// Main adapter focus state.
///
/// The main window is focused only while it owns real input focus and the tree
/// keyboard owner is not a popup whose `SetInputFocus` actually succeeded.
pub(crate) fn main_window_focused(
    ime_focused: bool,
    focus_owner: Option<&PopupFocusOwner>,
    popup_focus_registered: bool,
) -> bool {
    ime_focused
        && !(matches!(focus_owner, Some(PopupFocusOwner::Popup(_))) && popup_focus_registered)
}

/// Popup adapter focus state.
///
/// Both conditions are required: the tree must name this surface as the
/// keyboard owner, and the surface must have a successful input-focus
/// registration. This prevents a failed `SetInputFocus` from being reported as
/// focused to AT-SPI.
pub(crate) fn popup_window_focused(
    focus_owner: Option<&PopupFocusOwner>,
    popup_id: &str,
    keyboard_registered: bool,
) -> bool {
    keyboard_registered
        && matches!(
            focus_owner,
            Some(PopupFocusOwner::Popup(owner)) if owner == popup_id
        )
}

/// One AT-SPI adapter owned by one native popup surface.
pub(crate) struct NativePopupA11y {
    bridge: UnixAtspi,
    node_ids: NodeIdMap,
    /// 至少成功提交过一次完整 popup 子树。
    tree_submitted: bool,
    /// 最近一次 `synchronize` 是否提交了当前帧的子树；快照缺失/重建失败为 false。
    last_published: bool,
    last_bounds: Option<AccessKitRect>,
    last_screen_rect: Option<Rect>,
    last_focused: Option<bool>,
    last_root_id: Option<String>,
    last_node_count: usize,
}

impl NativePopupA11y {
    /// Create the adapter. `UnixAtspi::new` is intentionally infallible:
    /// AT-SPI availability must not influence native-popup hosting.
    pub(crate) fn new() -> Self {
        Self {
            bridge: UnixAtspi::new(),
            node_ids: NodeIdMap::default(),
            tree_submitted: false,
            last_published: false,
            last_bounds: None,
            last_screen_rect: None,
            last_focused: None,
            last_root_id: None,
            last_node_count: 0,
        }
    }

    /// Push this surface's tree, bounds, and focus state.
    ///
    /// `tree_root == None` is a transient snapshot miss or a failed surface
    /// rebase. Keep the last pushed tree instead of advertising an empty frame;
    /// a later frame will replace it. Bounds/focus still update because they
    /// belong to the live surface.
    ///
    /// Returns whether this popup may be filtered out of the main-window tree
    /// for this frame. That requires a current successful submission and an
    /// AT-SPI-active adapter. False is the fail-open answer: keep the popup in
    /// the main tree.
    pub(crate) fn synchronize(
        &mut self,
        tree_root: Option<NodeInfo>,
        screen_rect: Rect,
        focused: bool,
    ) -> bool {
        let bounds = accesskit_bounds(screen_rect);
        if self.last_bounds != Some(bounds) {
            self.bridge.set_root_window_bounds(bounds, bounds);
            self.last_bounds = Some(bounds);
            self.last_screen_rect = Some(screen_rect);
        }
        if self.last_focused != Some(focused) {
            self.bridge.set_window_focused(focused);
            self.last_focused = Some(focused);
        }
        self.last_published = false;
        if let Some(root) = tree_root {
            let mut node_count = 0usize;
            root.walk(&mut |_| node_count += 1);
            self.last_root_id = Some(root.id.clone());
            self.last_node_count = node_count;
            let (update, node_ids) = y901_a11y::to_tree_update_with_map(root);
            self.node_ids = node_ids;
            self.bridge.push(update);
            self.tree_submitted = true;
            self.last_published = true;
        }
        self.can_serve_independent_root()
    }

    /// 当前帧是否可以把 popup 从主树过滤掉，交给独立 AT-SPI 根承载。
    fn can_serve_independent_root(&self) -> bool {
        standalone_popup_root_ready(
            self.tree_submitted,
            self.last_published,
            self.bridge.is_active(),
        )
    }

    /// Drain actions from this adapter.
    pub(crate) fn poll_actions(&mut self) -> Vec<ActionRequest> {
        let mut actions = Vec::new();
        while let Some(action) = self.bridge.poll_action() {
            actions.push(action);
        }
        actions
    }

    /// Resolve an AccessKit node id against the tree last pushed by this
    /// adapter. The caller must not use another adapter's map.
    pub(crate) fn y901_of(&self, node: NodeId) -> Option<String> {
        self.node_ids.y901_of(node).map(str::to_owned)
    }

    /// Last root id handed to this adapter (diagnostics only).
    #[cfg(feature = "a11y")]
    pub(crate) fn last_root_id(&self) -> Option<&str> {
        self.last_root_id.as_deref()
    }

    /// Number of nodes in the last pushed subtree, before exposure filtering.
    pub(crate) fn last_node_count(&self) -> usize {
        self.last_node_count
    }

    /// Last screen rectangle handed to the adapter root bounds.
    pub(crate) fn last_screen_rect(&self) -> Option<Rect> {
        self.last_screen_rect
    }

    /// Last focus state handed to the adapter.
    pub(crate) fn last_focused_state(&self) -> Option<bool> {
        self.last_focused
    }
}

/// Pure fail-open gate shared by production and tests.
fn standalone_popup_root_ready(
    tree_submitted: bool,
    last_published: bool,
    adapter_active: bool,
) -> bool {
    tree_submitted && last_published && adapter_active
}

/// Dispatch requests from one adapter's map into the shared tree.
pub(crate) fn dispatch_a11y_requests(
    tree: &mut UiTree,
    node_ids: &NodeIdMap,
    requests: Vec<ActionRequest>,
) {
    for request in requests {
        // The synthetic root exists only for AT-SPI shape and has no widget.
        if node_ids.y901_of(request.target_node) == Some(NATIVE_POPUP_ROOT_ID) {
            continue;
        }
        // Use the shared dispatcher so `SetTextSelection` can resolve its
        // synthesized TextRun node and convert character indices back to
        // UTF-8 byte offsets. The old id-only path dropped `ActionData`.
        if matches!(
            y901_a11y::dispatch_action_request(tree, node_ids, &request),
            y901_a11y::A11yActionOutcome::NodeGone
        ) {
            warn_dropped_action(request.target_node);
        }
    }
}

/// Dispatch one action after resolving its adapter-local `NodeIdMap`.
///
/// Keeping this entry point separate lets each popup adapter resolve its
/// action with its own map before entering the shared `UiTree`.
pub(crate) fn dispatch_one_a11y_request(
    tree: &mut UiTree,
    id: Option<String>,
    request: ActionRequest,
) {
    let Some(id) = id else {
        warn_dropped_action(request.target_node);
        return;
    };
    dispatch_a11y_request(tree, &id, request);
}

fn dispatch_a11y_request(tree: &mut UiTree, id: &str, request: ActionRequest) {
    // The synthetic root exists only for AT-SPI shape. It has no Y901 widget,
    // so root clicks/focus requests are intentionally ignored without noise.
    if id == NATIVE_POPUP_ROOT_ID {
        return;
    }
    let Some(target) = tree.a11y_focus_target(id) else {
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
            tree.dispatch_to(id, &event);
        }
        None => {}
    }
}

fn warn_dropped_action(node: NodeId) {
    static WARNINGS: AtomicU8 = AtomicU8::new(0);
    // Eight lines are enough to diagnose a broken map without letting a
    // disconnected bridge flood stderr forever.
    let prior = WARNINGS.fetch_add(1, Ordering::Relaxed);
    if prior < 8 {
        eprintln!(
            "[y901] AT-SPI 动作指向已不存在的节点（AccessKit id {:?}），已丢弃",
            node
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::NodeInfo;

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
    fn main_snapshot_filters_only_native_popup_subtrees() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![
                node("main", Rect::new(0.0, 0.0, 640.0, 480.0), Vec::new()),
                node("native", Rect::new(300.0, 100.0, 120.0, 40.0), Vec::new()),
                node("overlay", Rect::new(40.0, 40.0, 80.0, 24.0), Vec::new()),
            ],
        );
        let native_ids = HashSet::from(["native".to_string()]);
        let filtered = main_snapshot_without_native_popups(root, &native_ids);
        assert_eq!(
            filtered
                .children
                .iter()
                .map(|child| child.id.as_str())
                .collect::<Vec<_>>(),
            ["main", "overlay"]
        );
    }

    #[test]
    fn main_snapshot_without_native_surfaces_is_unchanged() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 100.0, 80.0),
            vec![node("overlay", Rect::new(0.0, 0.0, 50.0, 20.0), Vec::new())],
        );
        let filtered = main_snapshot_without_native_popups(root, &HashSet::new());
        assert_eq!(filtered.children.len(), 1);
        assert_eq!(filtered.children[0].id, "overlay");
    }

    #[test]
    fn main_snapshot_keeps_popup_until_standalone_root_is_ready() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![node(
                "menu",
                Rect::new(300.0, 100.0, 120.0, 40.0),
                Vec::new(),
            )],
        );

        let fail_open = main_snapshot_without_native_popups(root.clone(), &HashSet::new());
        assert!(fail_open.find("menu").is_some(), "未确认独立根时不能丢弹层");

        let filtered =
            main_snapshot_without_native_popups(root, &HashSet::from(["menu".to_string()]));
        assert!(filtered.find("menu").is_none(), "确认独立根后才允许过滤");
    }

    #[test]
    fn standalone_root_requires_current_publish_and_active_adapter() {
        assert!(standalone_popup_root_ready(true, true, true));
        assert!(
            !standalone_popup_root_ready(false, true, true),
            "首次未提交"
        );
        assert!(
            !standalone_popup_root_ready(true, false, true),
            "本帧提交失败"
        );
        assert!(
            !standalone_popup_root_ready(true, true, false),
            "adapter 未激活"
        );
    }

    #[test]
    fn missing_or_invalid_popup_snapshot_is_not_standalone_ready() {
        let missing = node("root", Rect::ZERO, Vec::new());
        assert!(native_popup_snapshot(&missing, "menu").is_none());
        assert!(!standalone_popup_root_ready(false, false, true));

        let invalid = node(
            "root",
            Rect::ZERO,
            vec![node(
                "menu",
                Rect::new(f32::NAN, 0.0, 120.0, 40.0),
                Vec::new(),
            )],
        );
        assert!(
            native_popup_snapshot(&invalid, "menu").is_none(),
            "rebase 失败必须返回 None，让调用方 fail open"
        );
    }

    #[test]
    fn inactive_atspi_adapter_keeps_popup_in_main_tree() {
        let mut adapter = NativePopupA11y::new();
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![node(
                "menu",
                Rect::new(300.0, 100.0, 120.0, 40.0),
                Vec::new(),
            )],
        );
        let popup = native_popup_snapshot(&root, "menu").expect("popup subtree");

        let standalone_ready =
            adapter.synchronize(Some(popup), Rect::new(300.0, 100.0, 120.0, 40.0), false);
        assert!(
            !standalone_ready,
            "没有 AT-SPI 客户端时 adapter 不能接管独立根"
        );

        let main = main_snapshot_without_native_popups(root, &HashSet::new());
        assert!(
            main.find("menu").is_some(),
            "独立根未激活时必须把可见弹层保留在主树"
        );
    }

    #[test]
    fn native_popup_snapshot_selects_one_subtree_and_rebases_rects() {
        let root = node(
            "root",
            Rect::new(0.0, 0.0, 640.0, 480.0),
            vec![
                node(
                    "menu",
                    Rect::new(300.0, 200.0, 120.0, 40.0),
                    vec![node(
                        "item",
                        Rect::new(310.0, 210.0, 100.0, 20.0),
                        Vec::new(),
                    )],
                ),
                node("other", Rect::new(0.0, 0.0, 10.0, 10.0), Vec::new()),
            ],
        );
        let snapshot = native_popup_snapshot(&root, "menu").expect("popup subtree");
        assert_eq!(snapshot.id, NATIVE_POPUP_ROOT_ID);
        assert_eq!(snapshot.role, Role::WINDOW);
        assert_eq!(snapshot.semantics.label, NATIVE_POPUP_ROOT_LABEL);
        assert_eq!(snapshot.rect, Rect::new(0.0, 0.0, 120.0, 40.0));
        assert_eq!(snapshot.children.len(), 1);
        assert_eq!(snapshot.children[0].rect, Rect::new(0.0, 0.0, 120.0, 40.0));
        assert_eq!(
            snapshot.children[0].children[0].rect,
            Rect::new(10.0, 10.0, 100.0, 20.0)
        );
    }

    #[test]
    fn native_popup_root_name_is_stable_and_does_not_echo_user_text() {
        let mut popup = node("menu", Rect::new(12.0, 24.0, 80.0, 30.0), Vec::new());
        popup.semantics.label = "Alice's private menu".to_string();
        let root = node("root", Rect::ZERO, vec![popup]);
        let snapshot = native_popup_snapshot(&root, "menu").expect("popup subtree");
        assert_eq!(snapshot.semantics.label, NATIVE_POPUP_ROOT_LABEL);
        assert!(!snapshot.semantics.label.contains("Alice"));
        assert!(!snapshot.semantics.label.contains("menu"));
    }

    #[test]
    fn accesskit_bounds_use_origin_and_extent() {
        let bounds = accesskit_bounds(Rect::new(10.0, 20.0, 30.0, 40.0));
        assert_eq!(bounds.x0, 10.0);
        assert_eq!(bounds.y0, 20.0);
        assert_eq!(bounds.x1, 40.0);
        assert_eq!(bounds.y1, 60.0);
    }

    #[test]
    fn main_window_bounds_keep_negative_and_positive_monitor_origins() {
        assert_eq!(
            main_window_accesskit_bounds((-1920, -1080), 1280, 720),
            AccessKitRect {
                x0: -1920.0,
                y0: -1080.0,
                x1: -640.0,
                y1: -360.0,
            }
        );
        assert_eq!(
            main_window_accesskit_bounds((320, 180), 800, 600),
            AccessKitRect {
                x0: 320.0,
                y0: 180.0,
                x1: 1120.0,
                y1: 780.0,
            }
        );
    }

    #[test]
    fn focus_helpers_require_owner_and_registered_focus() {
        let owner = PopupFocusOwner::Popup("menu".to_string());
        assert!(popup_window_focused(Some(&owner), "menu", true));
        assert!(!popup_window_focused(Some(&owner), "menu", false));
        assert!(!popup_window_focused(Some(&owner), "other", true));
        assert!(!main_window_focused(true, Some(&owner), true));
        assert!(main_window_focused(true, Some(&owner), false));
        assert!(main_window_focused(
            true,
            Some(&PopupFocusOwner::Main),
            false
        ));
        assert!(!main_window_focused(
            false,
            Some(&PopupFocusOwner::Main),
            false
        ));
    }

    #[test]
    fn adapter_node_maps_are_not_interchangeable() {
        let mut first = NodeIdMap::default();
        first.insert("popup.first.item", NodeId(7));
        let mut second = NodeIdMap::default();
        second.insert("popup.second.item", NodeId(7));
        assert_eq!(
            first.y901_of(NodeId(7)).map(str::to_owned),
            Some("popup.first.item".to_string())
        );
        assert_eq!(
            second.y901_of(NodeId(7)).map(str::to_owned),
            Some("popup.second.item".to_string())
        );
        assert_eq!(first.y901_of(NodeId(8)), None);
    }
}
