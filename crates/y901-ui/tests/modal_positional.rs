//! 浮层位置事件与模态隔离的回归测试。
//!
//! 这些用例只依赖 `y901-ui` 自身：`ButtonProbe` 模拟真实按钮的
//! MouseDown/MouseUp 行为，但事件必须经过 `UiTree::dispatch` 的完整路径。

use std::cell::RefCell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Command, Constraints, EventCtx, EventPhase, EventResult, Flex, MouseButton, Pos, Rect,
    RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

// `y901-ui` 的测试 crate 不能依赖 `y901-widgets`（会形成
// ui → widgets → ui 的循环）。与 `popup_focus.rs` 嵌入 NumberInput 的做法
// 一致，这里直接嵌入真实 Button 及它需要的样式类型。
#[allow(dead_code)]
#[path = "../../y901-widgets/src/button.rs"]
mod button;
#[allow(dead_code)]
#[path = "../../y901-widgets/src/style.rs"]
mod style;

type Log = Rc<RefCell<Vec<String>>>;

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

fn event_name(event: &UiEvent) -> Option<&'static str> {
    match event {
        UiEvent::MouseDown { .. } => Some("down"),
        UiEvent::MouseUp { .. } => Some("up"),
        UiEvent::MouseMove { .. } => Some("move"),
        UiEvent::Wheel { .. } => Some("wheel"),
        UiEvent::FileDrop { .. } => Some("drop"),
        _ => None,
    }
}

fn log_event(log: &Log, id: &str, phase: EventPhase, event: &UiEvent) {
    if let Some(name) = event_name(event) {
        log.borrow_mut().push(format!("{id}:{phase:?}:{name}"));
    }
}

/// 记录 Capture/Target/Bubble 的容器。
struct PhaseHost {
    id: &'static str,
    rect: Rect,
    children: Vec<Box<dyn Widget>>,
    log: Log,
}

impl Widget for PhaseHost {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        cache: &mut LayoutCache,
    ) -> Size {
        let size = self
            .children
            .iter_mut()
            .map(|child| child.measure(metrics, constraints, cache))
            .fold(Size::ZERO, |acc, size| {
                Size::new(acc.w.max(size.w), acc.h.max(size.h))
            });
        constraints.constrain(size)
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        for child in &mut self.children {
            child.arrange(rect, metrics, cache);
        }
    }

    fn rect(&self) -> Rect {
        self.rect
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
        if matches!(event, UiEvent::MouseDown { .. } | UiEvent::MouseUp { .. }) {
            ctx.allow_propagation();
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

/// 模拟按钮：真实 MouseDown/MouseUp 都返回 Handled，并允许冒泡。
struct ButtonProbe {
    id: &'static str,
    rect: Rect,
    log: Log,
}

impl Widget for ButtonProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(100.0, 20.0))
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
        log_event(&self.log, self.id, ctx.phase, event);
        if matches!(event, UiEvent::MouseDown { .. } | UiEvent::MouseUp { .. }) {
            ctx.allow_propagation();
            EventResult::Handled
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

/// 记录位置事件并可在按下时捕获指针的叶子。
struct CaptureProbe {
    id: &'static str,
    rect: Rect,
    log: Log,
}

impl Widget for CaptureProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(80.0, 20.0))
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
        log_event(&self.log, self.id, ctx.phase, event);
        if matches!(event, UiEvent::MouseDown { .. }) {
            ctx.set_pointer_capture(self.id);
            EventResult::Handled
        } else if event_name(event).is_some() {
            EventResult::Handled
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

/// 只记录位置事件，用于浮层目标。
struct LogProbe {
    id: &'static str,
    rect: Rect,
    open: bool,
    log: Log,
}

impl Widget for LogProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(100.0, 40.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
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

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        log_event(&self.log, self.id, ctx.phase, event);
        if event_name(event).is_some() {
            EventResult::Handled
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn new_log() -> Log {
    Rc::new(RefCell::new(Vec::new()))
}

fn down(pos: Pos) -> UiEvent {
    UiEvent::MouseDown {
        pos,
        button: MouseButton::Left,
        modifiers: Default::default(),
    }
}

fn up(pos: Pos) -> UiEvent {
    UiEvent::MouseUp {
        pos,
        button: MouseButton::Left,
        modifiers: Default::default(),
    }
}

fn move_to(pos: Pos) -> UiEvent {
    UiEvent::MouseMove { pos }
}

fn wheel(pos: Pos) -> UiEvent {
    UiEvent::Wheel {
        delta: 1.0,
        pos,
        mods: Default::default(),
    }
}

fn drop_at(pos: Pos) -> UiEvent {
    UiEvent::FileDrop {
        paths: Vec::new(),
        files: Vec::new(),
        pos,
    }
}

#[test]
fn popup_position_events_hit_deepest_button_through_flex() {
    let log = new_log();
    let button = ButtonProbe {
        id: "menu.button",
        rect: Rect::ZERO,
        log: log.clone(),
    };
    let flex = Flex::column("menu.flex").push(Box::new(button));
    let popup = PhaseHost {
        id: "menu",
        rect: Rect::ZERO,
        children: vec![Box::new(flex)],
        log: log.clone(),
    };
    let mut tree = UiTree::new(Box::new(Flex::column("root")));
    assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 40.0, 20.0)));
    tree.layout(Size::new(320.0, 240.0), &Metrics);

    let button_rect = tree
        .node_as_mut::<ButtonProbe>("menu.button")
        .expect("浮层按钮必须存在")
        .rect();
    let pos = Pos::new(button_rect.x + 5.0, button_rect.y + 5.0);

    assert!(tree.dispatch(&down(pos)).is_handled());
    let after_down = log.borrow().clone();
    assert_eq!(
        after_down,
        vec![
            "menu:Capture:down",
            "menu.button:Target:down",
            "menu:Bubble:down",
        ],
        "MouseDown 必须穿过 Flex 命中按钮"
    );

    log.borrow_mut().clear();
    assert!(tree.dispatch(&up(pos)).is_handled());
    assert_eq!(
        log.borrow().clone(),
        vec!["menu:Capture:up", "menu.button:Target:up", "menu:Bubble:up",],
        "MouseUp 必须走同一条完整路径"
    );
}

#[test]
fn real_button_inside_flex_receives_popup_mouse_down_and_up() {
    let mut tree = UiTree::new(Box::new(Flex::column("root")));
    assert!(tree.open_popup(
        Box::new(
            Flex::column("menu.flex").push(Box::new(button::Button::new("menu.button", "Run",)))
        ),
        Rect::new(10.0, 10.0, 80.0, 32.0),
    ));
    tree.layout(Size::new(320.0, 240.0), &Metrics);

    let button_rect = tree
        .node_as_mut::<button::Button>("menu.button")
        .expect("浮层按钮必须存在")
        .rect();
    let pos = Pos::new(button_rect.x + 5.0, button_rect.y + 5.0);
    assert_eq!(
        tree.hit_test(pos).as_deref(),
        Some("menu.button"),
        "真实 Button 必须是浮层子树的最深命中"
    );

    assert!(
        tree.dispatch(&down(pos)).needs_redraw(),
        "真实 Button 的 MouseDown 应进入按下态"
    );
    assert_eq!(
        tree.focus(),
        Some("menu.button"),
        "MouseDown 必须命中 Button 并请求焦点"
    );

    tree.drain_commands();
    assert!(
        tree.dispatch(&up(pos)).needs_redraw(),
        "真实 Button 的 MouseUp 应完成点击"
    );
    assert!(
        tree.drain_commands()
            .iter()
            .any(|cmd| matches!(cmd, Command::App { name, .. } if name == "click")),
        "MouseUp 必须到达 Button 并发出点击命令"
    );
}

#[test]
fn modal_popup_blocks_all_position_events_and_background_capture() {
    let background_log = new_log();
    let lower_log = new_log();
    let modal_log = new_log();
    let background = CaptureProbe {
        id: "background",
        rect: Rect::ZERO,
        log: background_log.clone(),
    };
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(background))));
    tree.layout(Size::new(320.0, 240.0), &Metrics);

    // 先在背景控件上建立 pointer capture。
    assert!(tree.dispatch(&down(Pos::new(5.0, 5.0))).is_handled());
    background_log.borrow_mut().clear();
    assert!(
        tree.dispatch(&move_to(Pos::new(280.0, 200.0))).is_handled(),
        "前置：背景 capture 必须能收到移动"
    );
    assert_eq!(background_log.borrow().len(), 1);
    background_log.borrow_mut().clear();

    assert!(tree.open_popup(
        Box::new(LogProbe {
            id: "lower",
            rect: Rect::ZERO,
            open: true,
            log: lower_log.clone(),
        }),
        Rect::new(190.0, 100.0, 20.0, 20.0),
    ));
    assert!(tree.open_modal_popup(
        Box::new(LogProbe {
            id: "modal",
            rect: Rect::ZERO,
            open: true,
            log: modal_log.clone(),
        }),
        Rect::new(20.0, 20.0, 20.0, 20.0),
    ));
    tree.layout(Size::new(320.0, 240.0), &Metrics);

    let lower_rect = tree.popup_rect("lower").expect("lower popup");
    let outside = Pos::new(lower_rect.x + 4.0, lower_rect.y + 4.0);

    for event in [
        move_to(outside),
        wheel(outside),
        drop_at(outside),
        down(outside),
        up(outside),
    ] {
        let _ = tree.dispatch(&event);
    }
    assert!(
        background_log.borrow().is_empty(),
        "模态外部不能穿透背景 pointer capture: {:?}",
        background_log.borrow()
    );
    assert!(
        lower_log.borrow().is_empty(),
        "模态外部不能命中下层浮层: {:?}",
        lower_log.borrow()
    );
    assert!(tree.modal_popup().is_some(), "模态浮层不能被点外关闭");

    let modal_rect = tree.popup_rect("modal").expect("modal popup");
    let inside = Pos::new(modal_rect.x + 4.0, modal_rect.y + 4.0);
    for event in [
        move_to(inside),
        wheel(inside),
        drop_at(inside),
        down(inside),
        up(inside),
    ] {
        let _ = tree.dispatch(&event);
    }
    assert_eq!(
        modal_log.borrow().len(),
        5,
        "模态内部的五类位置事件都应正常派发: {:?}",
        modal_log.borrow()
    );
    assert!(
        background_log.borrow().is_empty(),
        "模态内部事件不能复制给背景"
    );
    assert!(
        lower_log.borrow().is_empty(),
        "模态内部事件不能复制给下层浮层"
    );
}

#[test]
fn nested_modal_routes_only_to_topmost_open_modal() {
    let lower_log = new_log();
    let upper_log = new_log();
    let mut tree = UiTree::new(Box::new(Flex::column("root")));
    assert!(tree.open_modal_popup(
        Box::new(LogProbe {
            id: "modal.lower",
            rect: Rect::ZERO,
            open: true,
            log: lower_log.clone(),
        }),
        Rect::new(60.0, 60.0, 40.0, 20.0),
    ));
    assert!(tree.open_modal_popup(
        Box::new(LogProbe {
            id: "modal.upper",
            rect: Rect::ZERO,
            open: true,
            log: upper_log.clone(),
        }),
        Rect::new(60.0, 60.0, 40.0, 20.0),
    ));
    tree.layout(Size::new(320.0, 240.0), &Metrics);

    let rect = tree.popup_rect("modal.upper").expect("upper modal");
    let pos = Pos::new(rect.x + 4.0, rect.y + 4.0);
    let _ = tree.dispatch(&move_to(pos));
    assert_eq!(upper_log.borrow().len(), 1, "只有最上层模态能收到位置事件");
    assert!(lower_log.borrow().is_empty());

    // 关闭中的上层模态必须立即失去模态/命中资格，下层打开的模态接管。
    tree.node_as_mut::<LogProbe>("modal.upper")
        .expect("upper modal root")
        .open = false;
    let hit = tree.hit_test(pos);
    assert_ne!(hit.as_deref(), Some("modal.upper"), "关闭中的浮层不能命中");

    upper_log.borrow_mut().clear();
    lower_log.borrow_mut().clear();
    let _ = tree.dispatch(&down(pos));
    assert_eq!(
        lower_log.borrow().len(),
        1,
        "上层关闭后必须由下一层打开的模态接管"
    );
    assert!(upper_log.borrow().is_empty());
}
