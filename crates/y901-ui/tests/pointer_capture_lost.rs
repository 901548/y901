//! 平台驱动指针捕获丢失入口的回归测试。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Modifiers, MouseButton, Pos, Rect, RenderCtx, Size,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

const VW: f32 = 320.0;
const VH: f32 = 240.0;

type Log = Rc<RefCell<Vec<String>>>;
type LostCounter = Rc<Cell<usize>>;

fn new_log() -> Log {
    Rc::new(RefCell::new(Vec::new()))
}

fn contains(log: &Log, needle: &str) -> bool {
    log.borrow().iter().any(|entry| entry.contains(needle))
}

fn down(pos: Pos) -> UiEvent {
    UiEvent::MouseDown {
        pos,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
    }
}

fn up(pos: Pos) -> UiEvent {
    UiEvent::MouseUp {
        pos,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
    }
}

fn move_to(pos: Pos) -> UiEvent {
    UiEvent::MouseMove { pos }
}

struct Metrics;

impl TextMetrics for Metrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Probe {
    id: &'static str,
    rect: Rect,
    size: Size,
    fill: bool,
    log: Log,
    lost: LostCounter,
    capture_on_down: bool,
    close_on_move: Option<&'static str>,
}

impl Probe {
    fn new(id: &'static str, size: Size, log: Log) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            size,
            fill: false,
            log,
            lost: Rc::new(Cell::new(0)),
            capture_on_down: false,
            close_on_move: None,
        }
    }

    fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    fn capture_on_down(mut self) -> Self {
        self.capture_on_down = true;
        self
    }

    fn close_on_move(mut self, popup: &'static str) -> Self {
        self.close_on_move = Some(popup);
        self
    }

    fn with_lost(mut self, lost: LostCounter) -> Self {
        self.lost = lost;
        self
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
        if self.fill {
            constraints.constrain(constraints.max)
        } else {
            constraints.constrain(self.size)
        }
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { .. } if self.capture_on_down => {
                ctx.set_pointer_capture(self.id);
                EventResult::Handled
            }
            UiEvent::MouseMove { .. } => {
                self.log.borrow_mut().push(format!("{}:move", self.id));
                if let Some(popup) = self.close_on_move {
                    ctx.request_close_popup(popup);
                }
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => {
                self.log.borrow_mut().push(format!("{}:up", self.id));
                EventResult::Handled
            }
            UiEvent::MouseEnter => {
                self.log.borrow_mut().push(format!("{}:enter", self.id));
                EventResult::Ignored
            }
            UiEvent::MouseLeave => {
                self.log.borrow_mut().push(format!("{}:leave", self.id));
                EventResult::Ignored
            }
            _ => EventResult::Ignored,
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.lost.set(self.lost.get() + 1);
        self.log.borrow_mut().push(format!("{}:lost", self.id));
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

struct Host {
    id: &'static str,
    rect: Rect,
    fill: bool,
    children: Vec<Box<dyn Widget>>,
}

impl Host {
    fn root(id: &'static str, children: Vec<Box<dyn Widget>>) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            fill: true,
            children,
        }
    }

    fn popup(id: &'static str, children: Vec<Box<dyn Widget>>) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            fill: false,
            children,
        }
    }
}

impl Widget for Host {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        if self.fill {
            return constraints.constrain(constraints.max);
        }
        let mut width = 0.0f32;
        let mut height = 0.0f32;
        for child in &mut self.children {
            let size = child.measure(
                metrics,
                Constraints::loose(Size::new(constraints.max.w, constraints.max.h)),
                cache,
            );
            width = width.max(size.w);
            height += size.h;
        }
        constraints.constrain(Size::new(width, height))
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        let mut y = rect.y;
        for child in &mut self.children {
            let size = child.measure(metrics, Constraints::loose(rect.size()), cache);
            let child_rect = Rect::new(rect.x, y, rect.w.min(size.w), size.h.min(rect.h));
            child.arrange(child_rect, metrics, cache);
            y += size.h;
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

fn tree_with_root(children: Vec<Box<dyn Widget>>) -> UiTree {
    let mut tree = UiTree::new(Box::new(Host::root("root", children)));
    tree.layout(Size::new(VW, VH), &Metrics);
    tree
}

fn layout(tree: &mut UiTree) {
    tree.layout(Size::new(VW, VH), &Metrics);
}

#[test]
fn platform_loss_notifies_live_main_capture_once_and_releases_gesture() {
    let a_log = new_log();
    let b_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![
        Box::new(
            Probe::new("a", Size::new(100.0, 20.0), a_log.clone())
                .capture_on_down()
                .with_lost(lost.clone()),
        ),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone())),
    ]);

    let a = tree.node_as_mut::<Probe>("a").expect("a").rect();
    assert!(tree
        .dispatch(&down(Pos::new(a.x + 4.0, a.y + 4.0)))
        .is_handled());
    assert_eq!(lost.get(), 0);

    assert!(tree.notify_pointer_capture_lost());
    assert_eq!(lost.get(), 1, "存活目标必须且只能收到一次丢失回调");
    assert!(contains(&a_log, "a:lost"));
    assert!(
        !tree.notify_pointer_capture_lost(),
        "第二次平台丢失通知不得重复回调"
    );
    assert_eq!(lost.get(), 1);

    let b = tree.node_as_mut::<Probe>("b").expect("b").rect();
    a_log.borrow_mut().clear();
    b_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&up(Pos::new(b.x + 4.0, b.y + 4.0)))
        .is_handled());
    assert!(contains(&b_log, "b:up"));
    assert!(
        !contains(&a_log, "a:up"),
        "捕获清理后下一次 MouseUp 不能继续投递给旧目标"
    );

    a_log.borrow_mut().clear();
    b_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(b.x + 4.0, b.y + 4.0)))
        .is_handled());
    assert!(contains(&b_log, "b:move"));
    assert!(
        !contains(&a_log, "a:move"),
        "捕获清理后 Move 不能继续路由到旧目标"
    );
}

#[test]
fn platform_loss_clears_hover_and_next_move_rehits() {
    let a_log = new_log();
    let b_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![
        Box::new(
            Probe::new("a", Size::new(100.0, 20.0), a_log.clone())
                .capture_on_down()
                .with_lost(lost.clone()),
        ),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone())),
    ]);

    let a = tree.node_as_mut::<Probe>("a").expect("a").rect();
    assert!(tree
        .dispatch(&move_to(Pos::new(a.x + 4.0, a.y + 4.0)))
        .is_handled());
    assert_eq!(tree.hovered(), Some("a"));
    assert!(contains(&a_log, "a:enter"));

    assert!(tree
        .dispatch(&down(Pos::new(a.x + 4.0, a.y + 4.0)))
        .is_handled());
    let b = tree.node_as_mut::<Probe>("b").expect("b").rect();
    assert!(tree
        .dispatch(&move_to(Pos::new(b.x + 4.0, b.y + 4.0)))
        .is_handled());
    assert_eq!(tree.hovered(), Some("a"), "捕获期间 hover 不应切换");

    assert!(tree.notify_pointer_capture_lost());
    assert_eq!(lost.get(), 1);
    assert_eq!(tree.hovered(), None);
    assert!(
        contains(&a_log, "a:leave"),
        "hover 清理必须复用 MouseLeave 机制"
    );

    a_log.borrow_mut().clear();
    b_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(b.x + 4.0, b.y + 4.0)))
        .is_handled());
    assert_eq!(tree.hovered(), Some("b"));
    assert!(contains(&b_log, "b:enter"));
    assert!(contains(&b_log, "b:move"));
    assert!(!contains(&a_log, "a:move"));
}

#[test]
fn platform_loss_notifies_live_popup_capture_once_and_releases_gesture() {
    let background_log = new_log();
    let item_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(80.0, 20.0), item_log.clone())
                    .capture_on_down()
                    .with_lost(lost.clone()),
            )],
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let item = tree
        .node_as_mut::<Probe>("menu.item")
        .expect("popup item")
        .rect();
    assert!(tree
        .dispatch(&down(Pos::new(item.x + 4.0, item.y + 4.0)))
        .is_handled());
    assert_eq!(lost.get(), 0);

    assert!(tree.notify_pointer_capture_lost());
    assert_eq!(lost.get(), 1, "浮层内存活目标必须且只能收到一次丢失回调");
    assert!(contains(&item_log, "menu.item:lost"));
    assert!(!tree.notify_pointer_capture_lost());
    assert_eq!(lost.get(), 1);

    item_log.borrow_mut().clear();
    background_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(VW - 2.0, VH - 2.0)))
        .is_handled());
    assert!(contains(&background_log, "background:move"));
    assert!(
        !contains(&item_log, "menu.item:move"),
        "popup 捕获清理后 Move 不能继续路由到旧目标"
    );
}

#[test]
fn platform_loss_without_capture_or_gesture_is_idempotent_and_changes_nothing() {
    let log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("a", Size::new(50.0, 20.0), log.clone()).with_lost(lost.clone()),
    )]);
    assert!(!tree.take_layout_request());
    assert!(!tree.notify_pointer_capture_lost());
    assert!(!tree.notify_pointer_capture_lost());
    assert!(
        !tree.take_layout_request(),
        "没有捕获时平台通知不应请求布局"
    );
    assert_eq!(lost.get(), 0);

    let a = tree.node_as_mut::<Probe>("a").expect("a").rect();
    assert!(tree
        .dispatch(&move_to(Pos::new(a.x + 4.0, a.y + 4.0)))
        .is_handled());
    assert!(contains(&log, "a:move"));
}

#[test]
fn platform_loss_clears_dismiss_guard_without_capture_so_next_mouse_up_is_delivered() {
    let background_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    let outside = Pos::new(VW - 2.0, VH - 2.0);

    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(Probe::new(
                "menu.item",
                Size::new(80.0, 20.0),
                new_log(),
            ))],
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);
    assert!(tree.dispatch(&down(outside)).is_handled());
    assert!(!tree.has_popup());
    background_log.borrow_mut().clear();
    assert!(tree.dispatch(&up(outside)).is_handled());
    assert!(
        !contains(&background_log, "background:up"),
        "前置：点外关闭后的配对 MouseUp 应被 dismiss guard 吞掉"
    );

    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(Probe::new(
                "menu.item",
                Size::new(80.0, 20.0),
                new_log(),
            ))],
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);
    assert!(tree.dispatch(&down(outside)).is_handled());
    assert!(!tree.has_popup());
    assert!(
        !tree.notify_pointer_capture_lost(),
        "前置：已有 capture 已清，但仍有 pointer_button/dismiss_guard 残留"
    );
    assert!(!tree.notify_pointer_capture_lost());

    background_log.borrow_mut().clear();
    assert!(tree.dispatch(&up(outside)).is_handled());
    assert!(
        contains(&background_log, "background:up"),
        "平台丢失后旧 dismiss guard 不得吞掉下一次 MouseUp"
    );
}

#[test]
fn platform_loss_clears_stale_pointer_button_before_popup_close() {
    let background_log = new_log();
    let popup_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(80.0, 20.0), popup_log.clone())
                    .capture_on_down()
                    .close_on_move("menu")
                    .with_lost(lost.clone()),
            )],
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let item = tree
        .node_as_mut::<Probe>("menu.item")
        .expect("popup item")
        .rect();
    assert!(tree
        .dispatch(&down(Pos::new(item.x + 4.0, item.y + 4.0)))
        .is_handled());
    assert_eq!(lost.get(), 0);

    assert!(tree.notify_pointer_capture_lost());
    assert_eq!(lost.get(), 1);

    assert!(tree
        .dispatch(&move_to(Pos::new(item.x + 4.0, item.y + 4.0)))
        .is_handled());
    assert!(contains(&popup_log, "menu.item:move"));
    assert!(!tree.has_popup(), "浮层应在 MouseMove 中关闭");

    background_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&up(Pos::new(VW - 2.0, VH - 2.0)))
        .is_handled());
    assert!(
        contains(&background_log, "background:up"),
        "旧 pointer_button 不得在浮层关闭后武装 dismiss guard"
    );
}

#[test]
fn platform_loss_clears_main_capture_when_target_disappeared() {
    let a_log = new_log();
    let b_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![
        Box::new(
            Probe::new("a", Size::new(100.0, 20.0), a_log)
                .capture_on_down()
                .with_lost(lost.clone()),
        ),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone())),
    ]);

    let a = tree.node_as_mut::<Probe>("a").expect("a").rect();
    assert!(tree
        .dispatch(&down(Pos::new(a.x + 4.0, a.y + 4.0)))
        .is_handled());
    assert_eq!(lost.get(), 0);

    let removed = tree
        .root_mut()
        .children_mut()
        .expect("root children")
        .remove(0);
    drop(removed);
    assert!(tree.find("a").is_none());

    assert!(
        tree.notify_pointer_capture_lost(),
        "目标消失时仍必须清理树内捕获状态"
    );
    assert_eq!(lost.get(), 0, "已消失实例不得收到 pointer_capture_lost");
    assert!(!tree.notify_pointer_capture_lost());

    tree.mark_layout_dirty("root");
    tree.request_layout();
    layout(&mut tree);
    let b = tree.node_as_mut::<Probe>("b").expect("b").rect();
    b_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(b.x + 4.0, b.y + 4.0)))
        .is_handled());
    assert!(contains(&b_log, "b:move"));
}

#[test]
fn platform_loss_clears_popup_capture_when_target_disappeared() {
    let background_log = new_log();
    let item_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(80.0, 20.0), item_log)
                    .capture_on_down()
                    .with_lost(lost.clone()),
            )],
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let item = tree
        .node_as_mut::<Probe>("menu.item")
        .expect("popup item")
        .rect();
    assert!(tree
        .dispatch(&down(Pos::new(item.x + 4.0, item.y + 4.0)))
        .is_handled());
    assert_eq!(lost.get(), 0);

    assert!(tree.with_popup_mut("menu", &mut |widget| {
        let removed = widget.children_mut().expect("popup children").remove(0);
        drop(removed);
    }));
    assert!(tree.node_as_mut::<Probe>("menu.item").is_none());

    assert!(
        tree.notify_pointer_capture_lost(),
        "浮层目标消失时仍必须清理树内捕获状态"
    );
    assert_eq!(lost.get(), 0, "已消失实例不得收到 pointer_capture_lost");
    assert!(!tree.notify_pointer_capture_lost());

    tree.mark_layout_dirty("menu");
    tree.request_layout();
    layout(&mut tree);
    background_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(VW - 2.0, VH - 2.0)))
        .is_handled());
    assert!(contains(&background_log, "background:move"));
}
