//! 指针捕获、点外关闭守卫与隐藏浮层隔离的回归测试。
//!
//! 这些行为都横跨 `dispatch` 的路由顺序，单个控件测试抓不到：
//! - 点外 MouseDown 关闭浮层后，配对 MouseUp 不能穿透背景；
//! - 浮层内 MouseDown 自关后，配对 MouseUp 也不能穿透；
//! - capture 必须记住 owner（主树/浮层），跨出边界与跨控件仍送原目标；
//! - 关闭/卸载必须通知 `pointer_capture_lost()`，不能留下悬空手势；
//! - `is_open=false` 的浮层不能继续收 Key/Action 或使用原生表面。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventPhase, EventResult, Json, Key, Modifiers, MouseButton,
    PopupHosting, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiEvent, UiTree,
    Widget,
};

const VW: f32 = 320.0;
const VH: f32 = 240.0;

type Log = Rc<RefCell<Vec<String>>>;

fn new_log() -> Log {
    Rc::new(RefCell::new(Vec::new()))
}

fn event_name(event: &UiEvent) -> Option<&'static str> {
    match event {
        UiEvent::MouseDown { .. } => Some("down"),
        UiEvent::MouseUp { .. } => Some("up"),
        UiEvent::MouseMove { .. } => Some("move"),
        UiEvent::Wheel { .. } => Some("wheel"),
        UiEvent::FileDrop { .. } => Some("drop"),
        UiEvent::Key { .. } | UiEvent::KeyRepeat { .. } | UiEvent::KeyUp { .. } => Some("key"),
        UiEvent::Action { name, .. } => Some(match name.as_str() {
            "release" => "action:release",
            _ => "action",
        }),
        UiEvent::Focus(true) => Some("focus"),
        UiEvent::Focus(false) => Some("blur"),
        _ => None,
    }
}

fn log_event(log: &Log, id: &str, phase: EventPhase, event: &UiEvent) {
    if let Some(name) = event_name(event) {
        log.borrow_mut().push(format!("{id}:{phase:?}:{name}"));
    }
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

struct NullCtx;

impl TextMetrics for NullCtx {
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

impl RenderCtx for NullCtx {
    fn size(&self) -> Size {
        Size::new(VW, VH)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

struct Host {
    id: &'static str,
    rect: Rect,
    open: bool,
    fill: bool,
    children: Vec<Box<dyn Widget>>,
    log: Log,
}

impl Host {
    fn root(id: &'static str, children: Vec<Box<dyn Widget>>, log: Log) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            open: true,
            fill: true,
            children,
            log,
        }
    }

    fn popup(id: &'static str, children: Vec<Box<dyn Widget>>, log: Log) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            open: true,
            fill: false,
            children,
            log,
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

    fn is_open(&self) -> bool {
        self.open
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        log_event(&self.log, self.id, ctx.phase, event);
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct Probe {
    id: &'static str,
    rect: Rect,
    size: Size,
    fill: bool,
    focusable: bool,
    log: Log,
    capture_lost: Rc<Cell<usize>>,
    capture_on_down: Option<&'static str>,
    capture_on_blur: Option<&'static str>,
    close_on_down: Option<&'static str>,
    close_on_up: Option<&'static str>,
    release_on_action: bool,
}

impl Probe {
    fn new(id: &'static str, size: Size, log: Log) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            size,
            fill: false,
            focusable: false,
            log,
            capture_lost: Rc::new(Cell::new(0)),
            capture_on_down: None,
            capture_on_blur: None,
            close_on_down: None,
            close_on_up: None,
            release_on_action: false,
        }
    }

    fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    fn focusable(mut self) -> Self {
        self.focusable = true;
        self
    }

    fn capture_on_down(mut self, id: &'static str) -> Self {
        self.capture_on_down = Some(id);
        self
    }

    fn capture_on_blur(mut self, id: &'static str) -> Self {
        self.capture_on_blur = Some(id);
        self
    }

    fn close_on_down(mut self, popup: &'static str) -> Self {
        self.close_on_down = Some(popup);
        self
    }

    fn close_on_up(mut self, popup: &'static str) -> Self {
        self.close_on_up = Some(popup);
        self
    }

    fn release_on_action(mut self) -> Self {
        self.release_on_action = true;
        self
    }

    fn with_capture_lost(mut self, lost: Rc<Cell<usize>>) -> Self {
        self.capture_lost = lost;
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

    fn focusable(&self) -> bool {
        self.focusable
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        log_event(&self.log, self.id, ctx.phase, event);
        match event {
            UiEvent::MouseDown { .. } => {
                if let Some(popup) = self.close_on_down {
                    ctx.request_close_popup(popup);
                }
                if let Some(target) = self.capture_on_down {
                    ctx.set_pointer_capture(target);
                }
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => {
                if let Some(popup) = self.close_on_up {
                    ctx.request_close_popup(popup);
                }
                EventResult::Handled
            }
            UiEvent::MouseMove { .. } => EventResult::Handled,
            UiEvent::Focus(false) => {
                if let Some(target) = self.capture_on_blur {
                    ctx.set_pointer_capture(target);
                }
                EventResult::Ignored
            }
            UiEvent::Action { .. } => {
                if self.release_on_action {
                    ctx.release_pointer_capture();
                }
                EventResult::Handled
            }
            UiEvent::Key { .. } | UiEvent::KeyRepeat { .. } | UiEvent::KeyUp { .. } => {
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.capture_lost.set(self.capture_lost.get() + 1);
        self.log
            .borrow_mut()
            .push(format!("{}:capture_lost", self.id));
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn tree_with_root(children: Vec<Box<dyn Widget>>) -> UiTree {
    let mut tree = UiTree::new(Box::new(Host::root("root", children, new_log())));
    tree.layout(Size::new(VW, VH), &Metrics);
    tree
}

fn layout(tree: &mut UiTree) {
    tree.layout(Size::new(VW, VH), &Metrics);
}

fn contains(log: &Log, needle: &str) -> bool {
    log.borrow().iter().any(|entry| entry.contains(needle))
}

#[test]
fn outside_mousedown_swallows_the_pairing_mouseup() {
    let background_log = new_log();
    let popup_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(Probe::new(
                "menu.item",
                Size::new(80.0, 20.0),
                popup_log,
            ))],
            new_log(),
        )),
        Rect::new(100.0, 10.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let outside = Pos::new(VW - 4.0, VH - 4.0);
    assert!(tree.dispatch(&down(outside)).is_handled());
    assert!(!tree.has_popup(), "点外 MouseDown 必须关闭非模态浮层");
    assert!(
        !contains(&background_log, ":down"),
        "关闭浮层的 MouseDown 不能先穿透背景: {:?}",
        background_log.borrow()
    );

    assert!(tree.dispatch(&up(outside)).is_handled());
    assert!(
        !contains(&background_log, ":up"),
        "配对 MouseUp 必须被 dismiss guard 吞掉: {:?}",
        background_log.borrow()
    );
}

#[test]
fn a_new_mousedown_clears_the_stale_dismiss_guard() {
    let background_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(Probe::new(
                "menu.item",
                Size::new(80.0, 20.0),
                new_log(),
            ))],
            new_log(),
        )),
        Rect::new(100.0, 10.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let outside = Pos::new(VW - 4.0, VH - 4.0);
    assert!(tree.dispatch(&down(outside)).is_handled());
    assert!(!tree.has_popup());

    // 没有等待上一笔 MouseUp 就开始了新手势：新 MouseDown 必须清 guard，
    // 背景正常收到 Down/Up。
    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    assert!(tree.dispatch(&up(Pos::new(5.0, 5.0))).is_handled());
    assert!(contains(&background_log, "background:Target:down"));
    assert!(contains(&background_log, "background:Target:up"));
}

#[test]
fn popup_self_close_on_mousedown_swallows_the_pairing_mouseup() {
    let background_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(80.0, 20.0), new_log()).close_on_down("menu"),
            )],
            new_log(),
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let item = tree
        .node_as_mut::<Probe>("menu.item")
        .expect("popup item")
        .rect();
    let pos = Pos::new(item.x + 4.0, item.y + 4.0);
    assert!(tree.dispatch(&down(pos)).is_handled());
    assert!(!tree.has_popup(), "浮层应在 MouseDown 中自行关闭");

    assert!(tree.dispatch(&up(pos)).is_handled());
    assert!(
        !contains(&background_log, ":up"),
        "浮层 MouseDown 自关后，配对 MouseUp 不能穿透背景: {:?}",
        background_log.borrow()
    );
}

#[test]
fn popup_self_close_on_mouseup_does_not_arm_the_guard() {
    let background_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(80.0, 20.0), new_log()).close_on_up("menu"),
            )],
            new_log(),
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let item = tree
        .node_as_mut::<Probe>("menu.item")
        .expect("popup item")
        .rect();
    let pos = Pos::new(item.x + 4.0, item.y + 4.0);
    assert!(tree.dispatch(&down(pos)).is_handled());
    assert!(tree.dispatch(&up(pos)).is_handled());
    assert!(!tree.has_popup());

    // MouseUp 自关不能布防；下一次点击必须完整到达背景。
    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    assert!(tree.dispatch(&up(Pos::new(5.0, 5.0))).is_handled());
    assert!(contains(&background_log, "background:Target:down"));
    assert!(contains(&background_log, "background:Target:up"));
}

#[test]
fn popup_capture_keeps_receiving_moves_and_up_outside_the_popup() {
    let background_log = new_log();
    let popup_log = new_log();
    let slider_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.slider", Size::new(80.0, 20.0), slider_log.clone())
                    .capture_on_down("menu.slider"),
            )],
            popup_log.clone(),
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);

    let slider = tree
        .node_as_mut::<Probe>("menu.slider")
        .expect("popup slider")
        .rect();
    assert!(tree
        .dispatch(&down(Pos::new(slider.x + 4.0, slider.y + 4.0)))
        .is_handled());
    slider_log.borrow_mut().clear();
    popup_log.borrow_mut().clear();
    background_log.borrow_mut().clear();

    let far_outside = Pos::new(VW - 2.0, VH - 2.0);
    assert!(tree.dispatch(&move_to(far_outside)).is_handled());
    assert!(tree.dispatch(&up(far_outside)).is_handled());
    assert_eq!(
        slider_log.borrow().clone(),
        vec!["menu.slider:Target:move", "menu.slider:Target:up"],
        "捕获目标跨出浮层后仍必须收到 Move/Up"
    );
    assert!(
        contains(&popup_log, "menu:Capture:move") && contains(&popup_log, "menu:Capture:up"),
        "浮层 owner 必须参与捕获阶段: {:?}",
        popup_log.borrow()
    );
    assert!(
        !contains(&background_log, ":move"),
        "有效捕获期间背景不能收到 Move: {:?}",
        background_log.borrow()
    );
}

#[test]
fn capture_target_receives_move_and_up_even_over_another_widget() {
    let a_log = new_log();
    let b_log = new_log();
    let mut tree = tree_with_root(vec![
        Box::new(Probe::new("a", Size::new(100.0, 20.0), a_log.clone()).capture_on_down("a")),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone())),
    ]);

    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    a_log.borrow_mut().clear();
    b_log.borrow_mut().clear();

    assert!(tree.dispatch(&move_to(Pos::new(5.0, 25.0))).is_handled());
    assert!(tree.dispatch(&up(Pos::new(5.0, 25.0))).is_handled());
    assert_eq!(
        a_log.borrow().clone(),
        vec!["a:Target:move", "a:Target:up"],
        "捕获者 A 应跨控件收到 Move/Up"
    );
    assert!(b_log.borrow().is_empty(), "B 不能截走 A 的捕获手势");
}

#[test]
fn invalid_capture_request_is_rejected_and_does_not_hide_the_next_hit() {
    let a_log = new_log();
    let b_log = new_log();
    let mut tree = tree_with_root(vec![
        Box::new(Probe::new("a", Size::new(100.0, 20.0), a_log.clone()).capture_on_down("missing")),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone())),
    ]);

    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    a_log.borrow_mut().clear();
    assert!(tree.dispatch(&move_to(Pos::new(5.0, 25.0))).is_handled());
    assert!(
        contains(&b_log, "b:Target:move"),
        "非法捕获目标不能把后续 Move 拦成黑洞: {:?}",
        b_log.borrow()
    );
    assert!(!contains(&a_log, ":move"));
}

#[test]
fn release_from_a_non_owner_target_does_not_release_someone_elses_capture() {
    let a_log = new_log();
    let b_log = new_log();
    let mut tree = tree_with_root(vec![
        Box::new(Probe::new("a", Size::new(100.0, 20.0), a_log.clone()).capture_on_down("a")),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone()).release_on_action()),
    ]);

    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    assert!(tree
        .dispatch_to(
            "b",
            &UiEvent::Action {
                name: "release".to_string(),
                args: Json::obj(),
            },
        )
        .is_handled());
    a_log.borrow_mut().clear();

    assert!(tree.dispatch(&move_to(Pos::new(5.0, 25.0))).is_handled());
    assert_eq!(
        a_log.borrow().clone(),
        vec!["a:Target:move"],
        "非 owner 的 Release 不能误放 A 的捕获"
    );
}

#[test]
fn close_popup_notifies_and_clears_pointer_capture() {
    let slider_log = new_log();
    let lost = Rc::new(Cell::new(0));
    let background_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.slider", Size::new(80.0, 20.0), slider_log.clone())
                    .capture_on_down("menu.slider")
                    .with_capture_lost(lost.clone()),
            )],
            new_log(),
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);
    let slider = tree
        .node_as_mut::<Probe>("menu.slider")
        .expect("popup slider")
        .rect();
    assert!(tree
        .dispatch(&down(Pos::new(slider.x + 4.0, slider.y + 4.0)))
        .is_handled());

    assert!(tree.close_popup("menu"));
    assert_eq!(lost.get(), 1, "关闭浮层必须调用 pointer_capture_lost");
    slider_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(VW - 2.0, VH - 2.0)))
        .is_handled());
    assert!(
        slider_log.borrow().is_empty(),
        "已关闭浮层不能继续收到 Move: {:?}",
        slider_log.borrow()
    );
    assert!(contains(&background_log, "background:Target:move"));
}

#[test]
fn close_all_popups_notifies_and_clears_pointer_capture() {
    let lost = Rc::new(Cell::new(0));
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, new_log()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.slider", Size::new(80.0, 20.0), new_log())
                    .capture_on_down("menu.slider")
                    .with_capture_lost(lost.clone()),
            )],
            new_log(),
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);
    let slider = tree
        .node_as_mut::<Probe>("menu.slider")
        .expect("popup slider")
        .rect();
    assert!(tree
        .dispatch(&down(Pos::new(slider.x + 4.0, slider.y + 4.0)))
        .is_handled());

    assert_eq!(tree.close_all_popups(), 1);
    assert_eq!(lost.get(), 1);
}

#[test]
fn blur_during_close_cannot_reinstall_a_dangling_capture() {
    let lost = Rc::new(Cell::new(0));
    let item_log = new_log();
    let background_log = new_log();
    let mut tree = tree_with_root(vec![Box::new(
        Probe::new("background", Size::ZERO, background_log.clone()).fill(),
    )]);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(80.0, 20.0), item_log.clone())
                    .focusable()
                    .capture_on_blur("menu.item")
                    .with_capture_lost(lost.clone()),
            )],
            new_log(),
        )),
        Rect::new(20.0, 20.0, 40.0, 20.0),
    ));
    layout(&mut tree);
    assert_eq!(tree.focus(), Some("menu.item"));

    assert!(tree.close_popup("menu"));
    assert_eq!(
        lost.get(),
        1,
        "失焦回调里重新请求的捕获必须在关闭收尾时被收回"
    );
    assert!(tree
        .dispatch(&move_to(Pos::new(VW - 2.0, VH - 2.0)))
        .is_handled());
    assert!(
        !contains(&item_log, ":move"),
        "关闭后的旧控件不能继续通过悬空捕获收事件: {:?}",
        item_log.borrow()
    );
    assert!(contains(&background_log, "background:Target:move"));
}

#[test]
fn removing_a_capture_target_notifies_lost_and_releases_the_gesture() {
    let lost = Rc::new(Cell::new(0));
    let a_log = new_log();
    let b_log = new_log();
    let mut tree = tree_with_root(vec![
        Box::new(
            Probe::new("a", Size::new(100.0, 20.0), a_log.clone())
                .capture_on_down("a")
                .with_capture_lost(lost.clone()),
        ),
        Box::new(Probe::new("b", Size::new(100.0, 20.0), b_log.clone())),
    ]);

    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    assert!(tree.remove_node("a"));
    assert_eq!(lost.get(), 1);
    layout(&mut tree);
    let b = tree.node_as_mut::<Probe>("b").expect("b").rect();
    b_log.borrow_mut().clear();
    assert!(tree
        .dispatch(&move_to(Pos::new(b.x + 4.0, b.y + 4.0)))
        .is_handled());
    assert!(
        contains(&b_log, "b:Target:move"),
        "移除捕获目标后手势必须结束，后续 Move 正常命中 B: {:?}",
        b_log.borrow()
    );
}

#[test]
fn hidden_popup_receives_no_key_action_or_native_surface() {
    let child_log = new_log();
    let background_log = new_log();
    let mut tree = UiTree::new(Box::new(Host::root(
        "root",
        vec![Box::new(
            Probe::new("background", Size::ZERO, background_log.clone())
                .fill()
                .focusable(),
        )],
        new_log(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    assert!(tree.open_popup(
        Box::new(Host::popup(
            "menu",
            vec![Box::new(
                Probe::new("menu.item", Size::new(120.0, 80.0), child_log.clone()).focusable(),
            )],
            new_log(),
        )),
        Rect::new(VW - 20.0, VH - 20.0, 40.0, 20.0),
    ));
    tree.layout(Size::new(VW, VH), &Metrics);
    assert!(
        tree.native_popup_surface().is_some(),
        "前置：超出视口的顶层浮层应进入原生表面"
    );

    tree.node_as_mut::<Host>("menu").expect("menu").open = false;
    assert!(
        tree.native_popup_surface().is_none(),
        "is_open=false 的浮层不得继续要求原生表面"
    );
    assert!(!tree.render_native_popup("menu", &mut NullCtx));

    child_log.borrow_mut().clear();
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Char('x'),
        modifiers: Modifiers::default(),
    });
    let _ = tree.dispatch_to(
        "menu.item",
        &UiEvent::Action {
            name: "submit".to_string(),
            args: Json::obj(),
        },
    );
    assert!(!tree.has_popup(), "输入入口应把隐藏浮层按关闭路径拆除");
    assert!(
        !contains(&child_log, ":key") && !contains(&child_log, ":action"),
        "隐藏浮层不能继续收到 Key/Action: {:?}",
        child_log.borrow()
    );
}
