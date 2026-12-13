use std::cell::Cell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, NativePopupStack, PopupFocusOwner, PopupHosting,
    PopupPointerOwner, Pos, Rect, RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiEvent,
    UiTree, Widget,
};

const VW: f32 = 300.0;
const VH: f32 = 200.0;

struct Root {
    rect: Rect,
}

impl Widget for Root {
    fn id(&self) -> &str {
        "root"
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(VW, VH))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct PopupProbe {
    id: &'static str,
    height: Rc<Cell<f32>>,
    open: Rc<Cell<bool>>,
    ime_offset: Rc<Cell<Pos>>,
    rect: Rect,
    focusable: bool,
}

impl Widget for PopupProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, self.height.get()))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn is_open(&self) -> bool {
        self.open.get()
    }

    fn focusable(&self) -> bool {
        self.focusable
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Action { name, .. } if name == "capture" => {
                ctx.set_pointer_capture(self.id);
                EventResult::Handled
            }
            UiEvent::Action { name, .. } if name == "release" => {
                ctx.release_pointer_capture();
                EventResult::Handled
            }
            UiEvent::Compose(_) => {
                let offset = self.ime_offset.get();
                ctx.set_ime_candidate(Pos::new(self.rect.x + offset.x, self.rect.y + offset.y));
                EventResult::Redraw
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::WHITE);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct RenderProbe {
    id: &'static str,
    height: f32,
    rect: Rect,
    paints: Rc<Cell<usize>>,
}

impl Widget for RenderProbe {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(120.0, self.height))
    }

    fn arrange(&mut self, rect: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        self.paints.set(self.paints.get() + 1);
        ctx.fill_rect(self.rect, Color::WHITE);
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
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

struct PaintSink {
    size: Size,
}

impl TextMetrics for PaintSink {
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

impl RenderCtx for PaintSink {
    fn size(&self) -> Size {
        self.size
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn tree() -> UiTree {
    let mut tree = UiTree::new(Box::new(Root { rect: Rect::ZERO }));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    layout(&mut tree);
    tree
}

fn layout(tree: &mut UiTree) {
    tree.layout(Size::new(VW, VH), &Metrics);
}

fn anchor() -> Rect {
    Rect::new(VW - 40.0, VH - 10.0, 20.0, 10.0)
}

fn probe(id: &'static str) -> Box<dyn Widget> {
    probe_with_height(id, 80.0, false)
}

fn probe_with_height(id: &'static str, height: f32, focusable: bool) -> Box<dyn Widget> {
    Box::new(PopupProbe {
        id,
        height: Rc::new(Cell::new(height)),
        open: Rc::new(Cell::new(true)),
        ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
        rect: Rect::ZERO,
        focusable,
    })
}

fn open(tree: &mut UiTree, id: &'static str) {
    assert!(
        tree.open_popup(probe(id), anchor()),
        "popup {id} should open"
    );
}

fn open_at(tree: &mut UiTree, id: &'static str, height: f32, anchor: Rect) {
    assert!(
        tree.open_popup(probe_with_height(id, height, false), anchor),
        "popup {id} should open"
    );
}

fn fitting_anchor() -> Rect {
    Rect::new(20.0, 20.0, 20.0, 10.0)
}

fn popup_native_flags(tree: &UiTree) -> Vec<bool> {
    tree.popups()
        .iter()
        .map(|popup| popup.is_native())
        .collect()
}

fn assert_native_suffix(stack: &NativePopupStack, expected: &[bool]) {
    assert_eq!(stack.layers.len(), expected.len(), "layer count");
    let mut saw_native = false;
    for (index, layer) in stack.layers.iter().enumerate() {
        assert_eq!(
            layer.z_index, index as u32,
            "z_index must match layer order"
        );
        assert_eq!(
            layer.native, expected[index],
            "unexpected native flag for layer {}",
            layer.id
        );
        if layer.native {
            saw_native = true;
        } else {
            assert!(
                !saw_native,
                "native layers must form a contiguous suffix: {:?}",
                stack
                    .layers
                    .iter()
                    .map(|layer| (layer.id.as_str(), layer.native))
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn layers_are_bottom_to_top_and_legacy_surface_selects_the_top() {
    let mut tree = tree();
    open(&mut tree, "menu-a");
    open(&mut tree, "menu-b");
    open(&mut tree, "menu-c");
    layout(&mut tree);

    let stack = tree.native_popup_stack().expect("three visible layers");
    assert!(
        tree.popups().last().is_some_and(|popup| popup.is_native()),
        "top popup should be layout-selected as native: {:?}",
        tree.popups()
            .iter()
            .map(|popup| (popup.id(), popup.rect(), popup.is_native()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["menu-a", "menu-b", "menu-c"]
    );
    for (index, layer) in stack.layers.iter().enumerate() {
        assert_eq!(layer.z_index, index as u32);
        assert_eq!(layer.anchor, anchor());
    }
    let top = stack.layers.last().expect("top layer");
    assert!(
        top.rect.y + top.rect.h > VH,
        "test premise: top layer must remain clipped: {:?}",
        top.rect
    );
    assert_eq!(
        tree.native_popup_surface().map(|surface| surface.id),
        Some("menu-c".to_string())
    );
    assert_eq!(
        tree.native_popup_stack().expect("same stack").generation,
        stack.generation,
        "querying an unchanged stack must not advance generation"
    );
}

#[test]
fn no_clipped_layer_keeps_all_layers_in_window() {
    let mut tree = tree();
    open_at(&mut tree, "fit-a", 40.0, fitting_anchor());
    open_at(&mut tree, "fit-b", 50.0, fitting_anchor());
    open_at(&mut tree, "fit-c", 60.0, fitting_anchor());
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [false, false, false]);
    let stack = tree.native_popup_stack().expect("visible layers");
    assert!(!stack.modal_present);
    assert_native_suffix(&stack, &[false, false, false]);
    assert!(tree.native_popup_surface().is_none());
}

#[test]
fn lowest_clipped_layer_starts_native_suffix() {
    let mut tree = tree();
    open_at(&mut tree, "bottom-clipped", 80.0, anchor());
    open_at(&mut tree, "top-fit", 40.0, fitting_anchor());
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [true, true]);
    let stack = tree.native_popup_stack().expect("native suffix");
    assert_native_suffix(&stack, &[true, true]);
    assert!(stack.layers[0].rect.y + stack.layers[0].rect.h > VH);
    assert!(
        stack.layers[1].rect.y + stack.layers[1].rect.h <= VH,
        "upper layer is native only because it is above a clipped layer"
    );
}

#[test]
fn middle_clipped_layer_starts_native_suffix_above_bottom() {
    let mut tree = tree();
    open_at(&mut tree, "bottom-fit", 40.0, fitting_anchor());
    open_at(&mut tree, "middle-clipped", 80.0, anchor());
    open_at(&mut tree, "top-fit", 40.0, fitting_anchor());
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [false, true, true]);
    assert_native_suffix(
        &tree.native_popup_stack().expect("middle suffix"),
        &[false, true, true],
    );
}

#[test]
fn only_top_clipped_layer_uses_native_suffix_of_one() {
    let mut tree = tree();
    open_at(&mut tree, "bottom-fit", 40.0, fitting_anchor());
    open_at(&mut tree, "middle-fit", 40.0, fitting_anchor());
    open_at(&mut tree, "top-clipped", 80.0, anchor());
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [false, false, true]);
    assert_native_suffix(
        &tree.native_popup_stack().expect("top suffix"),
        &[false, false, true],
    );
}

#[test]
fn visible_modal_forces_entire_stack_back_to_window() {
    let mut tree = tree();
    open_at(&mut tree, "base-fit", 40.0, fitting_anchor());
    assert!(tree.open_modal_popup(probe_with_height("dialog", 80.0, false), anchor()));
    open_at(&mut tree, "top-fit", 40.0, fitting_anchor());
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [false, false, false]);
    let stack = tree.native_popup_stack().expect("modal diagnostics");
    assert!(stack.modal_present);
    assert_native_suffix(&stack, &[false, false, false]);
    assert!(tree.native_popup_surface().is_none());
}

#[test]
fn hidden_middle_layer_is_skipped_in_native_suffix_and_z_index() {
    let mut tree = tree();
    open_at(&mut tree, "bottom-clipped", 80.0, anchor());
    let hidden_open = Rc::new(Cell::new(true));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "hidden-middle",
            height: Rc::new(Cell::new(80.0)),
            open: hidden_open.clone(),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: false,
        }),
        anchor(),
    ));
    open_at(&mut tree, "top-fit", 40.0, fitting_anchor());
    layout(&mut tree);

    hidden_open.set(false);
    tree.request_layout();
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [true, false, true]);
    let stack = tree.native_popup_stack().expect("visible layers");
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["bottom-clipped", "top-fit"]
    );
    assert_native_suffix(&stack, &[true, true]);
}

#[test]
fn native_suffix_z_index_is_consistent_with_layer_order() {
    let mut tree = tree();
    open_at(&mut tree, "layer-0", 40.0, fitting_anchor());
    open_at(&mut tree, "layer-1", 80.0, anchor());
    open_at(&mut tree, "layer-2", 50.0, fitting_anchor());
    open_at(&mut tree, "layer-3", 60.0, fitting_anchor());
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [false, true, true, true]);
    assert_native_suffix(
        &tree.native_popup_stack().expect("four layers"),
        &[false, true, true, true],
    );
}

#[test]
fn generation_advances_when_native_suffix_changes() {
    let mut tree = tree();
    let height = Rc::new(Cell::new(80.0));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "moving-bottom",
            height: height.clone(),
            open: Rc::new(Cell::new(true)),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: false,
        }),
        Rect::new(20.0, 150.0, 20.0, 10.0),
    ));
    open_at(&mut tree, "top-fit", 40.0, fitting_anchor());
    layout(&mut tree);

    let before = tree
        .native_popup_stack()
        .expect("native suffix before move");
    assert_native_suffix(&before, &[true, true]);
    let top_rect = before.layers[1].rect;

    height.set(30.0);
    tree.request_layout();
    layout(&mut tree);

    assert_eq!(popup_native_flags(&tree), [false, false]);
    let after = tree.native_popup_stack().expect("overlay stack after move");
    assert_native_suffix(&after, &[false, false]);
    assert_eq!(after.layers[1].rect, top_rect);
    assert!(
        after.generation > before.generation,
        "native flag changes must advance generation"
    );
}

#[test]
fn generation_tracks_open_close_and_geometry_changes() {
    let mut tree = tree();
    let height = Rc::new(Cell::new(40.0));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "moving",
            height: height.clone(),
            open: Rc::new(Cell::new(true)),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: false,
        }),
        anchor(),
    ));
    open(&mut tree, "fixed");
    layout(&mut tree);

    let initial = tree.native_popup_stack().expect("two layers");
    let stable = tree.native_popup_stack().expect("stable query");
    assert_eq!(initial.generation, stable.generation);

    height.set(60.0);
    layout(&mut tree);
    let moved = tree.native_popup_stack().expect("moved layer");
    assert!(
        moved.generation > initial.generation,
        "rectangle change must advance generation"
    );
    assert_eq!(moved.layers[0].rect.h, 60.0);
    assert_eq!(
        tree.native_popup_stack()
            .expect("stable moved stack")
            .generation,
        moved.generation
    );

    open(&mut tree, "added");
    layout(&mut tree);
    let added = tree.native_popup_stack().expect("added layer");
    assert!(added.generation > moved.generation);
    assert_eq!(
        added.layers.last().map(|layer| layer.id.as_str()),
        Some("added")
    );

    assert!(tree.close_popup("added"));
    let closed = tree.native_popup_stack().expect("remaining layers");
    assert!(closed.generation > added.generation);
    assert_eq!(closed.layers.len(), 2);

    let closed_generation = closed.generation;
    assert_eq!(tree.close_all_popups(), 2);
    assert!(
        tree.native_popup_stack().is_none(),
        "empty stacks are not handed to backends"
    );
    open(&mut tree, "reopened");
    layout(&mut tree);
    assert!(
        tree.native_popup_stack().expect("reopened").generation > closed_generation,
        "closing all layers must still invalidate the prior generation"
    );
}

#[test]
fn modal_stack_remains_diagnostic_but_marks_whole_stack_fallback() {
    let mut tree = tree();
    open(&mut tree, "base");
    assert!(tree.open_modal_popup(probe("dialog"), anchor()));
    layout(&mut tree);

    let stack = tree.native_popup_stack().expect("modal stack diagnostics");
    assert!(stack.modal_present);
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| (layer.id.as_str(), layer.modal))
            .collect::<Vec<_>>(),
        [("base", false), ("dialog", true)]
    );
    assert!(
        stack.layers.iter().all(|layer| !layer.native),
        "a visible modal must force the whole native suffix off"
    );
    assert!(
        tree.native_popup_surface().is_none(),
        "layout must keep modal popups in-window in this slice"
    );
}

#[test]
fn nonmodal_above_modal_never_becomes_native_and_renders_in_window() {
    let mut tree = tree();
    let base_paints = Rc::new(Cell::new(0));
    let modal_paints = Rc::new(Cell::new(0));
    let top_paints = Rc::new(Cell::new(0));
    assert!(tree.open_popup(
        Box::new(RenderProbe {
            id: "base",
            height: 80.0,
            rect: Rect::ZERO,
            paints: base_paints.clone(),
        }),
        anchor(),
    ));
    assert!(tree.open_modal_popup(
        Box::new(RenderProbe {
            id: "dialog",
            height: 80.0,
            rect: Rect::ZERO,
            paints: modal_paints.clone(),
        }),
        anchor(),
    ));
    assert!(tree.open_popup(
        Box::new(RenderProbe {
            id: "top-above-modal",
            height: 80.0,
            rect: Rect::ZERO,
            paints: top_paints.clone(),
        }),
        anchor(),
    ));
    layout(&mut tree);

    assert!(
        tree.popups().iter().all(|popup| !popup.is_native()),
        "modal_present forces the whole stack back into the main window: {:?}",
        tree.popups()
            .iter()
            .map(|popup| (popup.id(), popup.is_native()))
            .collect::<Vec<_>>()
    );
    let stack = tree.native_popup_stack().expect("modal diagnostic stack");
    assert!(stack.modal_present);
    assert_eq!(
        stack
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["base", "dialog", "top-above-modal"]
    );

    tree.render(&mut PaintSink {
        size: Size::new(VW, VH),
    });
    assert_eq!(base_paints.get(), 1);
    assert_eq!(modal_paints.get(), 1);
    assert_eq!(
        top_paints.get(),
        1,
        "a nonmodal layer above a modal must not be skipped as native"
    );

    assert!(tree.close_popup("dialog"));
    assert!(
        tree.take_layout_request(),
        "closing the modal must request relayout so the top native slot can be restored"
    );
    layout(&mut tree);
    assert_eq!(
        tree.popups()
            .iter()
            .map(|popup| (popup.id(), popup.is_native()))
            .collect::<Vec<_>>(),
        [("base", true), ("top-above-modal", true)],
        "after the modal closes, the clipped suffix from the base layer becomes native"
    );
    assert_eq!(
        tree.native_popup_surface().map(|surface| surface.id),
        Some("top-above-modal".to_string())
    );

    base_paints.set(0);
    top_paints.set(0);
    tree.render(&mut PaintSink {
        size: Size::new(VW, VH),
    });
    assert_eq!(
        base_paints.get(),
        0,
        "the lower layer belongs to the native suffix after the modal closes"
    );
    assert_eq!(
        top_paints.get(),
        0,
        "after the modal closes the top layer returns to the native surface"
    );
}

#[test]
fn more_than_eight_visible_layers_fail_closed() {
    let mut tree = tree();
    for index in 0..9 {
        let id = Box::leak(format!("layer-{index}").into_boxed_str());
        open(&mut tree, id);
    }
    layout(&mut tree);
    assert!(
        tree.popups().iter().all(|popup| !popup.is_native()),
        "failed-close layout must leave every popup in the window: {:?}",
        tree.popups()
            .iter()
            .map(|popup| (popup.id(), popup.is_native()))
            .collect::<Vec<_>>()
    );
    assert!(
        tree.native_popup_stack().is_none(),
        "nine layers must not produce a partial stack"
    );
    assert!(
        tree.native_popup_surface().is_none(),
        "without a safe stack the tree must not skip any popup in main rendering"
    );

    assert!(tree.close_popup("layer-8"));
    assert!(tree.take_layout_request());
    layout(&mut tree);
    let stack = tree.native_popup_stack().expect("eight layers are valid");
    assert_eq!(stack.layers.len(), 8);
    assert!(
        stack.layers.iter().all(|layer| layer.native),
        "all eight clipped layers belong to the native suffix: {:?}",
        stack
            .layers
            .iter()
            .map(|layer| (layer.id.as_str(), layer.native))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        stack.layers.last().map(|layer| layer.id.as_str()),
        Some("layer-7")
    );
    assert!(
        tree.popups().last().is_some_and(|popup| popup.is_native()),
        "the surviving top layer must regain the native suffix"
    );
}

#[test]
fn hidden_top_popup_does_not_consume_the_native_slot() {
    let mut tree = tree();
    open(&mut tree, "visible-base");
    let hidden_open = Rc::new(Cell::new(true));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "hidden-top",
            height: Rc::new(Cell::new(80.0)),
            open: hidden_open.clone(),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: false,
        }),
        anchor(),
    ));
    layout(&mut tree);

    hidden_open.set(false);
    tree.request_layout();
    layout(&mut tree);

    assert!(!tree.popups()[1].is_native());
    assert!(
        tree.popups()[0].is_native(),
        "the visible lower popup must become the topmost native candidate"
    );
    assert_eq!(
        tree.native_popup_surface().map(|surface| surface.id),
        Some("visible-base".to_string())
    );
    assert_eq!(
        tree.native_popup_stack()
            .expect("hidden top is absent from the visible stack")
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        ["visible-base"]
    );
}

#[test]
fn zero_sized_top_popup_does_not_consume_the_native_slot() {
    let mut tree = tree();
    open(&mut tree, "visible-base");
    assert!(tree.open_popup(probe_with_height("zero-top", 0.0, false), anchor()));
    layout(&mut tree);

    assert!(tree.popups()[1].rect().is_empty());
    assert!(!tree.popups()[1].is_native());
    assert!(
        tree.popups()[0].is_native(),
        "zero-sized top layers are not visible and cannot take the native slot"
    );
    assert_eq!(
        tree.native_popup_surface().map(|surface| surface.id),
        Some("visible-base".to_string())
    );
}

#[test]
fn zero_sized_modal_does_not_publish_an_empty_stack() {
    let mut tree = tree();
    assert!(tree.open_modal_popup(probe_with_height("zero-dialog", 0.0, false), anchor()));
    layout(&mut tree);

    assert!(tree.popups()[0].rect().is_empty());
    assert!(!tree.popups()[0].is_native());
    assert!(
        tree.native_popup_stack().is_none(),
        "modal_present with no visible layer must not leak as an empty stack"
    );
}

#[test]
fn duplicate_popup_ids_are_rejected_and_never_enter_the_stack() {
    let mut tree = tree();
    assert!(tree.open_popup(probe("duplicate"), anchor()));
    assert!(
        !tree.open_popup(probe("duplicate"), anchor()),
        "popup API must reject duplicate ids"
    );
    layout(&mut tree);

    let stack = tree.native_popup_stack().expect("one valid layer");
    assert_eq!(stack.layers.len(), 1);
    assert_eq!(stack.layers[0].id, "duplicate");
    assert_eq!(
        stack
            .layers
            .iter()
            .filter(|layer| layer.id == "duplicate")
            .count(),
        1
    );
}

#[test]
fn focus_pointer_and_wants_focus_follow_the_tree_owners() {
    let mut tree = tree();
    assert!(tree.open_popup(probe_with_height("focus-a", 80.0, true), anchor()));
    open(&mut tree, "plain-b");
    layout(&mut tree);

    let focused = tree.native_popup_stack().expect("focused stack");
    assert_eq!(
        focused.focus_owner,
        PopupFocusOwner::Popup("focus-a".to_string())
    );
    assert_eq!(
        focused
            .layers
            .iter()
            .map(|layer| layer.wants_focus)
            .collect::<Vec<_>>(),
        [true, false]
    );

    assert!(tree.set_focus(None).is_ok());
    let main_focus = tree.native_popup_stack().expect("main focus stack");
    assert_eq!(main_focus.focus_owner, PopupFocusOwner::Main);
    assert!(main_focus.generation > focused.generation);

    assert!(tree.set_focus(Some("focus-a".to_string())).is_ok());
    let popup_focus = tree.native_popup_stack().expect("popup focus restored");
    assert_eq!(
        popup_focus.focus_owner,
        PopupFocusOwner::Popup("focus-a".to_string())
    );

    let capture = UiEvent::Action {
        name: "capture".to_string(),
        args: y901_ui::Json::Null,
    };
    assert!(tree.dispatch_to("focus-a", &capture).is_handled());
    let rejected_lower = tree.native_popup_stack().expect("lower capture rejected");
    assert_eq!(
        rejected_lower.pointer_owner,
        PopupPointerOwner::Main,
        "a lower popup must never acquire capture while a non-modal layer is above it"
    );

    assert!(tree.dispatch_to("plain-b", &capture).is_handled());
    let captured = tree.native_popup_stack().expect("captured stack");
    assert_eq!(
        captured.pointer_owner,
        PopupPointerOwner::Popup("plain-b".to_string())
    );
    assert!(captured.generation > popup_focus.generation);

    let release = UiEvent::Action {
        name: "release".to_string(),
        args: y901_ui::Json::Null,
    };
    assert!(tree.dispatch_to("plain-b", &release).is_handled());
    assert_eq!(
        tree.native_popup_stack()
            .expect("released stack")
            .pointer_owner,
        PopupPointerOwner::Main
    );
}

#[test]
fn capture_owner_lost_snapshot_is_stable_until_platform_ack() {
    let mut tree = tree();
    open(&mut tree, "capture-base");
    let top_open = Rc::new(Cell::new(true));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "capture-top",
            height: Rc::new(Cell::new(80.0)),
            open: top_open.clone(),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: false,
        }),
        anchor(),
    ));
    layout(&mut tree);

    let capture = UiEvent::Action {
        name: "capture".to_string(),
        args: y901_ui::Json::Null,
    };
    assert!(tree.dispatch_to("capture-top", &capture).is_handled());
    assert_eq!(
        tree.native_popup_stack()
            .expect("top capture")
            .pointer_owner,
        PopupPointerOwner::Popup("capture-top".to_string())
    );

    top_open.set(false);
    let lost = tree.native_popup_stack().expect("base layer remains");
    assert_eq!(lost.pointer_owner, PopupPointerOwner::Lost);
    let loss_epoch = tree
        .pointer_capture_loss_epoch()
        .expect("invalid capture must publish a loss epoch");
    let repeated = tree.native_popup_stack().expect("base layer remains");
    assert_eq!(
        repeated.pointer_owner,
        PopupPointerOwner::Lost,
        "extra debug/render queries must not consume Lost"
    );
    assert_eq!(repeated.generation, lost.generation);
    assert_eq!(
        tree.pointer_capture_loss_epoch(),
        Some(loss_epoch),
        "repeated snapshots must use the same stable epoch"
    );

    let debug = tree.debug_snapshot_json();
    assert_eq!(
        debug
            .get("nativeStack")
            .and_then(|stack| stack.get("pointerCaptureLossEpoch"))
            .and_then(|epoch| epoch.as_f64()),
        Some(loss_epoch as f64),
        "debug snapshot must expose the pending loss without clearing it"
    );
    assert_eq!(
        tree.native_popup_stack()
            .expect("debug query must not clear Lost")
            .pointer_owner,
        PopupPointerOwner::Lost
    );

    assert!(
        !tree.acknowledge_pointer_capture_lost(loss_epoch.wrapping_add(1)),
        "a stale epoch must not clear the capture"
    );
    assert_eq!(
        tree.native_popup_stack()
            .expect("wrong ack leaves Lost intact")
            .pointer_owner,
        PopupPointerOwner::Lost
    );

    assert!(tree.acknowledge_pointer_capture_lost(loss_epoch));
    assert_eq!(tree.pointer_capture_loss_epoch(), None);
    let cleaned = tree
        .native_popup_stack()
        .expect("capture is cleared after explicit ack");
    assert_eq!(cleaned.pointer_owner, PopupPointerOwner::Main);
    assert!(
        cleaned.generation > lost.generation,
        "Lost -> Main must advance generation after acknowledgement"
    );
}

#[test]
fn stale_loss_epoch_cannot_clear_a_new_capture() {
    let mut tree = tree();
    open(&mut tree, "epoch-base");
    let top_open = Rc::new(Cell::new(true));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "epoch-top",
            height: Rc::new(Cell::new(80.0)),
            open: top_open.clone(),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: false,
        }),
        anchor(),
    ));
    layout(&mut tree);

    let capture = UiEvent::Action {
        name: "capture".to_string(),
        args: y901_ui::Json::Null,
    };
    assert!(tree.dispatch_to("epoch-top", &capture).is_handled());
    top_open.set(false);
    assert_eq!(
        tree.native_popup_stack()
            .expect("hidden top publishes Lost")
            .pointer_owner,
        PopupPointerOwner::Lost
    );
    let old_epoch = tree.pointer_capture_loss_epoch().expect("old loss epoch");

    top_open.set(true);
    layout(&mut tree);
    assert!(tree.dispatch_to("epoch-top", &capture).is_handled());
    assert_eq!(
        tree.native_popup_stack()
            .expect("new capture")
            .pointer_owner,
        PopupPointerOwner::Popup("epoch-top".to_string()),
        "a new valid capture must supersede the old Lost snapshot"
    );
    assert!(
        !tree.acknowledge_pointer_capture_lost(old_epoch),
        "an old platform loss must not clear a newly started gesture"
    );
    assert_eq!(
        tree.native_popup_stack()
            .expect("new capture remains")
            .pointer_owner,
        PopupPointerOwner::Popup("epoch-top".to_string())
    );
}

#[test]
fn ime_anchor_is_owner_local_and_disappears_after_the_request_is_taken() {
    let mut tree = tree();
    assert!(tree.open_popup(probe_with_height("ime-popup", 80.0, true), anchor()));
    layout(&mut tree);
    let before = tree.native_popup_stack().expect("ime stack");

    assert!(tree
        .dispatch_to("ime-popup", &UiEvent::Compose("ni".to_string()))
        .is_handled());
    let composing = tree.native_popup_stack().expect("composing stack");
    let anchor = composing.ime_anchor.as_ref().expect("ime candidate");
    assert_eq!(
        anchor.owner,
        PopupFocusOwner::Popup("ime-popup".to_string())
    );
    assert_eq!(anchor.rect, Rect::new(12.0, 6.0, 0.0, 0.0));
    assert!(composing.generation > before.generation);

    assert!(tree.take_pending_ime().is_some());
    let consumed = tree.native_popup_stack().expect("consumed stack");
    assert!(consumed.ime_anchor.is_none());
    assert!(consumed.generation > composing.generation);
}

#[test]
fn ime_anchor_is_not_published_for_a_non_focused_popup() {
    let mut tree = tree();
    open(&mut tree, "plain-ime");
    layout(&mut tree);

    assert!(tree
        .dispatch_to("plain-ime", &UiEvent::Compose("ni".to_string()))
        .is_handled());
    let stack = tree.native_popup_stack().expect("visible diagnostic layer");
    assert_eq!(stack.focus_owner, PopupFocusOwner::Main);
    assert!(
        stack.ime_anchor.is_none(),
        "a candidate owned by a non-focused popup must not be published"
    );
}

#[test]
fn moving_focus_back_to_main_clears_the_popup_ime_anchor() {
    let mut tree = tree();
    assert!(tree.open_popup(probe_with_height("focused-ime", 80.0, true), anchor()));
    layout(&mut tree);

    assert!(tree
        .dispatch_to("focused-ime", &UiEvent::Compose("ni".to_string()))
        .is_handled());
    assert!(tree
        .native_popup_stack()
        .expect("focused popup stack")
        .ime_anchor
        .is_some());

    assert!(tree.set_focus(None).is_ok());
    let stack = tree.native_popup_stack().expect("main focus stack");
    assert_eq!(stack.focus_owner, PopupFocusOwner::Main);
    assert!(
        stack.ime_anchor.is_none(),
        "focus changes must discard candidates from the old owner"
    );
}

#[test]
fn moving_a_popup_clears_the_old_ime_anchor_instead_of_rebasing_it() {
    let mut tree = tree();
    let height = Rc::new(Cell::new(80.0));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "moving-anchor",
            height: height.clone(),
            open: Rc::new(Cell::new(true)),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: true,
        }),
        anchor(),
    ));
    layout(&mut tree);

    assert!(tree
        .dispatch_to("moving-anchor", &UiEvent::Compose("ni".to_string()))
        .is_handled());
    assert!(tree
        .native_popup_stack()
        .expect("candidate before move")
        .ime_anchor
        .is_some());

    height.set(64.0);
    tree.request_layout();
    layout(&mut tree);
    assert!(
        tree.native_popup_stack()
            .expect("popup after move")
            .ime_anchor
            .is_none(),
        "an old root-coordinate candidate must not be rebased onto the new popup origin"
    );

    height.set(80.0);
    tree.request_layout();
    layout(&mut tree);
    assert!(
        tree.native_popup_stack()
            .expect("popup back at old geometry")
            .ime_anchor
            .is_none(),
        "returning to the old rectangle must not resurrect the cleared candidate"
    );
}

#[test]
fn ime_candidate_movement_with_the_same_owner_advances_generation() {
    let mut tree = tree();
    let offset = Rc::new(Cell::new(Pos::new(12.0, 6.0)));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "moving-ime",
            height: Rc::new(Cell::new(80.0)),
            open: Rc::new(Cell::new(true)),
            ime_offset: offset.clone(),
            rect: Rect::ZERO,
            focusable: true,
        }),
        anchor(),
    ));
    layout(&mut tree);

    assert!(tree
        .dispatch_to("moving-ime", &UiEvent::Compose("a".to_string()))
        .is_handled());
    let first = tree.native_popup_stack().expect("first candidate");
    assert_eq!(
        first.ime_anchor.as_ref().expect("first anchor").rect,
        Rect::new(12.0, 6.0, 0.0, 0.0)
    );

    offset.set(Pos::new(31.0, 14.0));
    assert!(tree
        .dispatch_to("moving-ime", &UiEvent::Compose("ab".to_string()))
        .is_handled());
    let second = tree.native_popup_stack().expect("second candidate");
    let anchor = second.ime_anchor.as_ref().expect("second anchor");
    assert_eq!(
        anchor.owner,
        PopupFocusOwner::Popup("moving-ime".to_string())
    );
    assert_eq!(anchor.rect, Rect::new(31.0, 14.0, 0.0, 0.0));
    assert!(
        second.generation > first.generation,
        "candidate geometry changes must advance generation even when owner is stable"
    );
}

#[test]
fn hiding_or_closing_the_ime_owner_drops_the_stale_candidate() {
    let mut tree = tree();
    let open = Rc::new(Cell::new(true));
    assert!(tree.open_popup(
        Box::new(PopupProbe {
            id: "ime-owner",
            height: Rc::new(Cell::new(80.0)),
            open: open.clone(),
            ime_offset: Rc::new(Cell::new(Pos::new(12.0, 6.0))),
            rect: Rect::ZERO,
            focusable: true,
        }),
        anchor(),
    ));
    layout(&mut tree);

    assert!(tree
        .dispatch_to("ime-owner", &UiEvent::Compose("a".to_string()))
        .is_handled());
    assert!(tree
        .native_popup_stack()
        .expect("composing")
        .ime_anchor
        .is_some());

    open.set(false);
    tree.request_layout();
    layout(&mut tree);
    assert!(
        tree.native_popup_stack().is_none(),
        "hidden owner must remove the layer"
    );
    assert!(
        tree.take_pending_ime().is_none(),
        "hidden owner's old candidate must be discarded"
    );

    open.set(true);
    tree.request_layout();
    layout(&mut tree);
    assert!(
        tree.native_popup_stack()
            .expect("reopened owner")
            .ime_anchor
            .is_none(),
        "reopening the same id must not resurrect an old candidate"
    );
    // 隐藏弹层会清除框架焦点；重新打开后由调用方显式恢复焦点，
    // 而不是让旧焦点在不可见期间隐式保留。
    assert!(tree.set_focus(Some("ime-owner".to_string())).is_ok());

    assert!(tree
        .dispatch_to("ime-owner", &UiEvent::Compose("b".to_string()))
        .is_handled());
    assert!(tree
        .native_popup_stack()
        .expect("new candidate")
        .ime_anchor
        .is_some());
    assert!(tree.close_popup("ime-owner"));
    assert!(
        tree.take_pending_ime().is_none(),
        "closing the owner must discard the pending candidate"
    );
    assert!(tree.native_popup_stack().is_none());
}
