//! 浮层内控件拖拽捕获的集成回归。
//!
//! 这些场景跨 `UiTree` 的浮层命中、指针捕获与控件内部 `dragging` 状态，
//! 单独调用控件 `event` 抓不到：
//! - 拖出浮层后捕获目标仍要连续收到 Move/Up；
//! - MouseUp 后必须释放捕获，背景才能重新收到指针事件；
//! - 浮层 `is_open=false` / 被关闭时，控件必须收到 `pointer_capture_lost()`；
//! - 非 owner 释放捕获不能误伤其他控件。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Json, MouseButton, Pos, Rect, RenderCtx, Semantics, Size,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};
use y901_widgets::{Slider, TextInput};

const VIEW_W: f32 = 480.0;
const VIEW_H: f32 = 240.0;

struct Mono;

impl TextMetrics for Mono {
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

/// 主树背景探针：用于证明捕获期间事件不会漏到背景，释放后会重新命中。
struct BackgroundProbe {
    rect: Rect,
    moves: Rc<Cell<u32>>,
    ups: Rc<Cell<u32>>,
    release_on_action: bool,
}

impl BackgroundProbe {
    fn new(moves: Rc<Cell<u32>>, ups: Rc<Cell<u32>>, release_on_action: bool) -> Self {
        Self {
            rect: Rect::ZERO,
            moves,
            ups,
            release_on_action,
        }
    }
}

impl Widget for BackgroundProbe {
    fn id(&self) -> &str {
        "background"
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(constraints.max)
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseMove { .. } => {
                self.moves.set(self.moves.get() + 1);
                EventResult::Ignored
            }
            UiEvent::MouseUp { .. } => {
                self.ups.set(self.ups.get() + 1);
                EventResult::Ignored
            }
            UiEvent::Action { name, .. } if self.release_on_action && name == "release" => {
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default().exposed(true)
    }
}

fn tree_with_background(release_on_action: bool) -> (UiTree, Rc<Cell<u32>>, Rc<Cell<u32>>) {
    let moves = Rc::new(Cell::new(0));
    let ups = Rc::new(Cell::new(0));
    let mut tree = UiTree::new(Box::new(BackgroundProbe::new(
        moves.clone(),
        ups.clone(),
        release_on_action,
    )));
    tree.layout(Size::new(VIEW_W, VIEW_H), &Mono);
    (tree, moves, ups)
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

fn outside_popup() -> Pos {
    Pos::new(VIEW_W - 4.0, VIEW_H - 4.0)
}

fn slider_value(tree: &UiTree) -> f32 {
    tree.node_semantics("popup.slider")
        .and_then(|semantics| semantics.value.parse::<f32>().ok())
        .expect("Slider 必须把自己的值写进语义")
}

/// 滑块在浮层内按下后，拖出浮层仍连续更新；MouseUp 后背景重新收到移动。
#[test]
fn slider_keeps_capture_outside_popup_until_mouseup() {
    let (mut tree, background_moves, background_ups) = tree_with_background(false);
    assert!(tree.open_popup(
        Box::new(Slider::new("popup.slider", 0.25)),
        Rect::new(20.0, 20.0, 240.0, 24.0),
    ));
    tree.layout(Size::new(VIEW_W, VIEW_H), &Mono);

    let slider_rect = tree.popup_rect("popup.slider").expect("滑块浮层必须布局");
    let start = Pos::new(slider_rect.x + 12.0, slider_rect.y + slider_rect.h * 0.5);
    assert!(tree.dispatch(&down(start)).is_handled());
    let after_down = slider_value(&tree);

    let far_outside = outside_popup();
    assert!(tree.dispatch(&move_to(far_outside)).is_handled());
    let after_move = slider_value(&tree);
    assert!(
        after_move > after_down + 0.5,
        "拖出浮层后仍必须按指针位置更新滑块：{after_down} -> {after_move}"
    );
    assert_eq!(
        background_moves.get(),
        0,
        "有效捕获期间背景不能收到 MouseMove"
    );

    assert!(tree.dispatch(&up(far_outside)).is_handled());
    assert_eq!(background_ups.get(), 0, "捕获期间 MouseUp 不能漏给背景");

    tree.dispatch(&move_to(far_outside));
    assert_eq!(
        background_moves.get(),
        1,
        "MouseUp 后必须释放捕获，背景重新收到 MouseMove"
    );
}

/// 文本输入在浮层内开始拖选后，指针移出浮层仍扩选；MouseUp 后结束拖拽。
#[test]
fn text_input_drag_selection_survives_leaving_popup() {
    let (mut tree, background_moves, _background_ups) = tree_with_background(false);
    assert!(tree.open_popup(
        Box::new(TextInput::new("popup.input").with_text("abcdefghij")),
        Rect::new(20.0, 20.0, 240.0, 24.0),
    ));
    tree.layout(Size::new(VIEW_W, VIEW_H), &Mono);

    let input_rect = tree.popup_rect("popup.input").expect("输入框浮层必须布局");
    let start = Pos::new(input_rect.x + 9.0, input_rect.y + input_rect.h * 0.5);
    assert!(tree.dispatch(&down(start)).is_handled());

    let outside = Pos::new(input_rect.x + 9.0 + 8.0 * 7.0, VIEW_H - 4.0);
    assert!(tree.dispatch(&move_to(outside)).is_handled());
    let selection = tree
        .popup_as_mut::<TextInput>("popup.input")
        .expect("输入框必须仍在浮层中")
        .selection()
        .expect("拖出浮层后仍应有选区");
    assert!(
        selection.1 > selection.0 + 4,
        "拖选必须跨出浮层继续扩展：{selection:?}"
    );
    assert_eq!(
        background_moves.get(),
        0,
        "输入框捕获期间背景不能收到 MouseMove"
    );

    assert!(tree.dispatch(&up(outside)).is_handled());
    assert_eq!(
        tree.popup_as_mut::<TextInput>("popup.input")
            .expect("输入框必须仍在浮层中")
            .text(),
        "abcdefghij",
        "结束拖选不能修改正文"
    );

    tree.dispatch(&move_to(outside_popup()));
    assert_eq!(background_moves.get(), 1, "MouseUp 后输入框必须释放捕获");
}

/// 浮层被控件自己置为 `is_open=false` 时，损坏的拖拽态必须由 lost 钩子清理。
#[test]
fn popup_is_open_false_notifies_capture_lost_and_clears_dragging() {
    struct PopupPane {
        id: &'static str,
        rect: Rect,
        size: Size,
        open: Rc<Cell<bool>>,
        children: Vec<Box<dyn Widget>>,
    }

    impl Widget for PopupPane {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(self.size)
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

        fn is_open(&self) -> bool {
            self.open.get()
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &self.children
        }

        fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
            Some(&mut self.children)
        }

        fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
            EventResult::Ignored
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    struct DragProbe {
        id: &'static str,
        rect: Rect,
        dragging: Rc<Cell<bool>>,
        lost: Rc<Cell<u32>>,
    }

    impl Widget for DragProbe {
        fn id(&self) -> &str {
            self.id
        }

        fn measure(
            &mut self,
            _metrics: &dyn TextMetrics,
            constraints: Constraints,
            _cache: &mut LayoutCache,
        ) -> Size {
            constraints.constrain(Size::new(80.0, 24.0))
        }

        fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
            self.rect = rect;
        }

        fn rect(&self) -> Rect {
            self.rect
        }

        fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
            if !ctx.is_target() {
                return EventResult::Ignored;
            }
            match event {
                UiEvent::MouseDown { .. } => {
                    self.dragging.set(true);
                    ctx.set_pointer_capture(self.id);
                    EventResult::Handled
                }
                UiEvent::MouseMove { .. } if self.dragging.get() => EventResult::Handled,
                UiEvent::MouseUp { .. } if self.dragging.get() => {
                    self.dragging.set(false);
                    EventResult::Handled
                }
                _ => EventResult::Ignored,
            }
        }

        fn pointer_capture_lost(&mut self) {
            self.lost.set(self.lost.get() + 1);
            self.dragging.set(false);
        }

        fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
    }

    let (mut tree, _background_moves, _background_ups) = tree_with_background(false);
    let open = Rc::new(Cell::new(true));
    let dragging = Rc::new(Cell::new(false));
    let lost = Rc::new(Cell::new(0));
    let pane = PopupPane {
        id: "menu",
        rect: Rect::ZERO,
        size: Size::new(80.0, 24.0),
        open: open.clone(),
        children: vec![Box::new(DragProbe {
            id: "menu.item",
            rect: Rect::ZERO,
            dragging: dragging.clone(),
            lost: lost.clone(),
        })],
    };
    assert!(tree.open_popup(Box::new(pane), Rect::new(20.0, 20.0, 80.0, 24.0)));
    tree.layout(Size::new(VIEW_W, VIEW_H), &Mono);

    let popup_rect = tree.popup_rect("menu").expect("浮层必须布局");
    assert!(tree
        .dispatch(&down(Pos::new(popup_rect.x + 4.0, popup_rect.y + 4.0)))
        .is_handled());
    assert!(dragging.get(), "MouseDown 后探针必须进入拖拽态");

    open.set(false);
    tree.dispatch(&move_to(outside_popup()));
    assert!(!tree.has_popup(), "is_open=false 的浮层必须被输入入口拆除");
    assert_eq!(lost.get(), 1, "浮层拆除前必须通知捕获目标一次");
    assert!(!dragging.get(), "lost 钩子必须清掉内部拖拽态");
}

/// 主树背景（非 owner）的 Release 不能放掉浮层滑块的捕获。
#[test]
fn release_from_non_owner_does_not_clear_popup_slider_capture() {
    let (mut tree, _background_moves, _background_ups) = tree_with_background(true);
    assert!(tree.open_popup(
        Box::new(Slider::new("popup.slider", 0.1)),
        Rect::new(20.0, 20.0, 240.0, 24.0),
    ));
    tree.layout(Size::new(VIEW_W, VIEW_H), &Mono);

    let slider_rect = tree.popup_rect("popup.slider").expect("滑块浮层必须布局");
    assert!(tree
        .dispatch(&down(Pos::new(
            slider_rect.x + 12.0,
            slider_rect.y + slider_rect.h * 0.5
        )))
        .is_handled());

    assert!(tree
        .dispatch_to(
            "background",
            &UiEvent::Action {
                name: "release".into(),
                args: Json::obj(),
            },
        )
        .is_handled());

    let outside = outside_popup();
    assert!(tree.dispatch(&move_to(outside)).is_handled());
    let value = slider_value(&tree);
    assert!(
        value > 0.5,
        "非 owner Release 后滑块捕获必须仍有效并继续更新：{value}"
    );
}
