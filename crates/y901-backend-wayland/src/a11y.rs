//! Wayland 主窗口的 AT-SPI 无障碍桥（feature `a11y`）。
//!
//! 与 X11 共用 [`y901_a11y::platform::unix_atspi::UnixAtspi`]，但 Wayland 没有
//! 全局窗口原点：`xdg_toplevel` 不暴露屏幕坐标。这里把根 bounds 固定为
//! **surface-local 物理像素** `(0, 0)..(width, height)`；控件矩形同样由 UI 树在
//! 物理像素空间布局，因此 `Window`/`Parent` 坐标关系保持一致。`Screen` 坐标
//! 只能表达为相对该 surface 的局部坐标，不能冒充真实桌面全局位置。
//!
//! 无障碍是 best-effort：适配器创建、树推送、动作回派都不能影响 Wayland 窗口
//! 生命周期。没有 AT-SPI 客户端时 `push` 只缓存最新树，动作队列为空。

use std::sync::atomic::{AtomicU8, Ordering};

use y901_a11y::accesskit::{ActionRequest, NodeId, Rect as AccessKitRect};
use y901_a11y::platform::unix_atspi::UnixAtspi;
use y901_a11y::platform::NodeIdMap;
use y901_ui::UiTree;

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

/// 一个 Wayland 顶层窗口拥有的 AT-SPI 适配器状态。
///
/// 独立持有 `UnixAtspi` 与最近一次推送的 `NodeIdMap`，避免窗口重建或异步动作
/// 使用过期映射。当前 Wayland 后端没有原生 `xdg_popup`，因此只有一个主根。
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
    pub(crate) fn pump(&mut self, tree: &mut UiTree, width: u32, height: u32, focused: bool) {
        let bounds = main_window_accesskit_bounds(width, height);
        if self.root_bounds != Some(bounds) {
            self.bridge.set_root_window_bounds(bounds, bounds);
            self.root_bounds = Some(bounds);
        }
        if self.last_focused != Some(focused) {
            self.bridge.set_window_focused(focused);
            self.last_focused = Some(focused);
        }

        let (mut update, node_ids) = y901_a11y::to_tree_update_with_map(tree.snapshot());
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
}
