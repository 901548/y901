use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Json, Pos, Rect, RenderCtx, Semantics, Size,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

const VIEWPORT: Size = Size::new(320.0, 200.0);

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

struct Sink {
    size: Size,
}

impl TextMetrics for Sink {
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

impl RenderCtx for Sink {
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

struct Node {
    id: &'static str,
    size: Size,
    rect: Rect,
    children: Vec<Box<dyn Widget>>,
    focusable: bool,
    revision: u64,
}

impl Node {
    fn make(
        id: &'static str,
        size: Size,
        children: Vec<Box<dyn Widget>>,
        focusable: bool,
        revision: u64,
    ) -> Box<dyn Widget> {
        Box::new(Self {
            id,
            size,
            rect: Rect::ZERO,
            children,
            focusable,
            revision,
        })
    }

    fn leaf(id: &'static str) -> Box<dyn Widget> {
        Self::make(id, Size::new(120.0, 80.0), Vec::new(), false, 0)
    }
}

impl Widget for Node {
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

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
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

    fn focusable(&self) -> bool {
        self.focusable
    }

    fn revision(&self) -> u64 {
        self.revision
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Compose(_) => {
                ctx.set_ime_candidate(Pos::new(self.rect.x + 4.0, self.rect.y + 6.0));
                EventResult::Redraw
            }
            UiEvent::Action { name, .. } if name == "capture" => {
                ctx.set_pointer_capture(self.id);
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn tree(root: Box<dyn Widget>) -> UiTree {
    UiTree::new(root)
}

fn layout(tree: &mut UiTree) {
    tree.layout(VIEWPORT, &Metrics);
}

fn num(json: &Json, key: &str) -> f64 {
    json.get(key)
        .and_then(Json::as_f64)
        .unwrap_or_else(|| panic!("missing numeric field {key}: {}", json.dump()))
}

fn obj<'a>(json: &'a Json, key: &str) -> &'a Json {
    json.get(key)
        .unwrap_or_else(|| panic!("missing object field {key}: {}", json.dump()))
}

fn arr<'a>(json: &'a Json, key: &str) -> &'a [Json] {
    match obj(json, key) {
        Json::Arr(items) => items,
        other => panic!("field {key} is not an array: {other:?}"),
    }
}

fn owner_kind(owner: &Json) -> &str {
    owner
        .get("kind")
        .and_then(Json::as_str)
        .unwrap_or_else(|| panic!("missing owner kind: {}", owner.dump()))
}

fn owner_id(owner: &Json) -> Option<&str> {
    owner.get("id").and_then(Json::as_str)
}

fn parse_snapshot(tree: &UiTree) -> Json {
    let snapshot = tree.debug_snapshot_json();
    let parsed = Json::parse(&snapshot.dump()).expect("debug snapshot must be valid JSON");
    assert_eq!(parsed, snapshot, "JSON round-trip must be lossless");
    parsed
}

#[test]
fn empty_tree_snapshot_is_parseable_and_stable() {
    let mut tree = tree(Node::make("root", VIEWPORT, Vec::new(), false, 0));
    layout(&mut tree);
    let first = parse_snapshot(&tree);
    let second = parse_snapshot(&tree);

    assert_eq!(first, second, "debug snapshot must be idempotent");
    assert_eq!(num(&first, "nodeCount"), 1.0);
    assert_eq!(first.get("focus"), Some(&Json::Null));
    assert_eq!(first.get("hovered"), Some(&Json::Null));
    assert_eq!(num(obj(&first, "dirty"), "rectCount"), 0.0);
    assert!(obj(&first, "dirty")
        .get("full")
        .and_then(Json::as_bool)
        .unwrap());
    assert!(arr(&first, "popups").is_empty());
    assert!(arr(&first, "duplicateIds").is_empty());
    assert_eq!(
        num(obj(&first, "semanticRevision"), "count"),
        1.0,
        "empty tree still has its root node"
    );
    let native = obj(&first, "nativeStack");
    assert_eq!(
        native.get("hosting").and_then(Json::as_str),
        Some("inWindow")
    );
    assert!(!native.get("available").and_then(Json::as_bool).unwrap());
    assert_eq!(owner_kind(obj(native, "focusOwner")), "main");
    assert_eq!(owner_kind(obj(native, "pointerOwner")), "main");
    assert_eq!(native.get("imeOwner"), Some(&Json::Null));
}

#[test]
fn dirty_focus_hover_and_generation_are_not_mutated_by_snapshot() {
    let mut tree = tree(Node::make("root", VIEWPORT, Vec::new(), true, 0));
    layout(&mut tree);
    assert!(tree.set_focus(Some("root".to_string())).is_ok());
    tree.dispatch(&UiEvent::MouseMove {
        pos: Pos::new(4.0, 5.0),
    });
    tree.render(&mut Sink { size: VIEWPORT });
    tree.invalidate_rect(Rect::new(10.0, 20.0, 30.0, 40.0));

    let dirty_rects = tree.dirty().rects().to_vec();
    assert_eq!(dirty_rects.len(), 1);
    let expected_area = dirty_rects[0].w.max(0.0) as f64 * dirty_rects[0].h.max(0.0) as f64;
    let focus_before = tree.focus().map(str::to_string);
    let hovered_before = tree.hovered().map(str::to_string);

    let snapshot = parse_snapshot(&tree);
    let dirty = obj(&snapshot, "dirty");
    assert!(!dirty.get("full").and_then(Json::as_bool).unwrap());
    assert_eq!(num(dirty, "rectCount"), 1.0);
    assert!(
        (num(dirty, "area") - expected_area).abs() < 1e-6,
        "dirty area must be the sum of explicit rects: {} vs {}",
        num(dirty, "area"),
        expected_area
    );
    assert_eq!(
        snapshot.get("focus").and_then(Json::as_str),
        focus_before.as_deref()
    );
    assert_eq!(
        snapshot.get("hovered").and_then(Json::as_str),
        hovered_before.as_deref()
    );

    let stable = parse_snapshot(&tree);
    assert_eq!(snapshot, stable);
    assert_eq!(tree.focus(), focus_before.as_deref());
    assert_eq!(tree.hovered(), hovered_before.as_deref());
    assert_eq!(tree.dirty().rects(), dirty_rects.as_slice());
}

#[test]
fn duplicate_ids_are_reported_without_rejecting_the_snapshot() {
    let mut tree = tree(Node::make(
        "root",
        VIEWPORT,
        vec![Node::leaf("dup"), Node::leaf("dup")],
        false,
        0,
    ));
    layout(&mut tree);
    let snapshot = parse_snapshot(&tree);
    let duplicates = arr(&snapshot, "duplicateIds");

    assert_eq!(duplicates.len(), 1);
    assert_eq!(duplicates[0].as_str(), Some("dup"));
    assert_eq!(
        num(&snapshot, "nodeCount"),
        2.0,
        "the index keyed by id collapses the duplicate id; semanticRevision still walks all three nodes"
    );
    assert_eq!(num(obj(&snapshot, "semanticRevision"), "count"), 3.0);
}

#[test]
fn popup_layers_and_owners_are_read_only_and_consistent() {
    let mut tree = tree(Node::make("root", VIEWPORT, Vec::new(), false, 0));
    tree.set_popup_hosting(y901_ui::PopupHosting::NativeWhenClipped);
    assert!(tree.open_popup(
        Node::make("menu-a", Size::new(120.0, 80.0), Vec::new(), true, 0),
        Rect::new(300.0, 180.0, 20.0, 10.0)
    ));
    assert!(tree.open_popup(
        Node::make("menu-b", Size::new(120.0, 80.0), Vec::new(), true, 0),
        Rect::new(300.0, 180.0, 20.0, 10.0)
    ));
    layout(&mut tree);

    let before = tree.native_popup_stack().expect("two native layers");
    let generation_before = before.generation;
    let first = parse_snapshot(&tree);
    let stable = parse_snapshot(&tree);
    assert_eq!(first, stable);
    let after_debug = tree.native_popup_stack().expect("stable stack");
    assert_eq!(
        after_debug.generation, generation_before,
        "debug reads must not advance native stack generation"
    );

    let popups = arr(&first, "popups");
    assert_eq!(popups.len(), 2);
    assert_eq!(popups[0].get("id").and_then(Json::as_str), Some("menu-a"));
    assert_eq!(num(&popups[0], "z"), 0.0);
    assert_eq!(popups[1].get("id").and_then(Json::as_str), Some("menu-b"));
    assert_eq!(num(&popups[1], "z"), 1.0);
    assert_eq!(popups[0].get("focus").and_then(Json::as_bool), Some(false));
    assert_eq!(popups[1].get("focus").and_then(Json::as_bool), Some(true));
    assert_eq!(
        popups[0].get("native").and_then(Json::as_bool),
        Some(tree.popups()[0].is_native())
    );
    assert_eq!(
        popups[1].get("native").and_then(Json::as_bool),
        Some(tree.popups()[1].is_native())
    );

    let native = obj(&first, "nativeStack");
    assert!(native.get("available").and_then(Json::as_bool).unwrap());
    assert_eq!(num(native, "generation"), generation_before as f64);
    assert_eq!(num(native, "visibleLayerCount"), 2.0);
    assert_eq!(owner_kind(obj(native, "focusOwner")), "popup");
    assert_eq!(owner_id(obj(native, "focusOwner")), Some("menu-b"));
    assert_eq!(owner_kind(obj(native, "pointerOwner")), "main");
    assert_eq!(native.get("imeOwner"), Some(&Json::Null));

    assert!(tree
        .dispatch_to(
            "menu-b",
            &UiEvent::Action {
                name: "capture".to_string(),
                args: Json::obj(),
            }
        )
        .is_handled());
    assert!(tree
        .dispatch_to("menu-b", &UiEvent::Compose("x".to_string()))
        .is_handled());
    let after_events = tree.native_popup_stack().expect("stack after events");
    let generation_after_events = after_events.generation;
    let with_owners = parse_snapshot(&tree);
    let native_with_owners = obj(&with_owners, "nativeStack");
    assert_eq!(
        num(native_with_owners, "generation"),
        generation_after_events as f64
    );
    assert_eq!(owner_kind(obj(native_with_owners, "focusOwner")), "popup");
    assert_eq!(
        owner_id(obj(native_with_owners, "focusOwner")),
        Some("menu-b")
    );
    assert_eq!(owner_kind(obj(native_with_owners, "pointerOwner")), "popup");
    assert_eq!(
        owner_id(obj(native_with_owners, "pointerOwner")),
        Some("menu-b")
    );
    assert_eq!(owner_kind(obj(native_with_owners, "imeOwner")), "popup");
    assert_eq!(
        owner_id(obj(native_with_owners, "imeOwner")),
        Some("menu-b")
    );
    let stable_with_owners = parse_snapshot(&tree);
    assert_eq!(with_owners, stable_with_owners);
    let final_stack = tree.native_popup_stack().expect("final stable stack");
    assert_eq!(final_stack.generation, generation_after_events);
}
