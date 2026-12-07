use y901_ui::{
    Constraints, EventCtx, EventResult, Flex, Json, Key, Modifiers, MouseButton, Pos, Rect,
    RenderCtx, Semantics, Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

const TEXT_SECRET_901: &str = "TEXT_SECRET_901";
const COMPOSE_SECRET_901: &str = "COMPOSE_SECRET_901";
const ACTION_SECRET_901: &str = "ACTION_SECRET_901";
const COMMAND_SECRET_901: &str = "COMMAND_SECRET_901";
const REMOTE_ACTION_SECRET_901: &str = "REMOTE_ACTION_SECRET_901";
const SEMANTIC_SECRET_901: &str = "SEMANTIC_SECRET_901";

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        20.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Probe {
    id: &'static str,
    rect: Rect,
}

impl Probe {
    fn new(id: &'static str) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
        }
    }
}

impl Widget for Probe {
    fn id(&self) -> &str {
        self.id
    }

    fn focusable(&self) -> bool {
        true
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(120.0, 24.0))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { .. } => EventResult::Redraw,
            UiEvent::MouseUp { .. } => EventResult::Handled,
            UiEvent::Key { .. } => {
                ctx.request_relayout();
                EventResult::Handled
            }
            UiEvent::Text(_) | UiEvent::Compose(_) => EventResult::Handled,
            UiEvent::Action { name, .. } if name == "focus_peer" => {
                ctx.request_focus("peer");
                ctx.emit_app(
                    COMMAND_SECRET_901,
                    Json::obj().set("secret", ACTION_SECRET_901),
                );
                ctx.emit_node(
                    "peer",
                    REMOTE_ACTION_SECRET_901,
                    Json::obj().set("secret", ACTION_SECRET_901),
                );
                EventResult::Handled
            }
            UiEvent::Action { .. } => EventResult::Handled,
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default();
        semantics.value = SEMANTIC_SECRET_901.to_string();
        semantics.description = SEMANTIC_SECRET_901.to_string();
        semantics.sensitive = true;
        semantics
    }
}

fn tree() -> UiTree {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(Probe::new("trace")))
            .push(Box::new(Probe::new("peer"))),
    ));
    tree.layout(Size::new(320.0, 200.0), &Mono);
    assert!(tree.set_focus(Some("trace".to_string())).is_ok());
    tree
}

fn number(json: &Json, key: &str) -> f64 {
    json.get(key)
        .and_then(Json::as_f64)
        .unwrap_or_else(|| panic!("missing numeric field {key}: {}", json.dump()))
}

fn object<'a>(json: &'a Json, key: &str) -> &'a Json {
    json.get(key)
        .unwrap_or_else(|| panic!("missing object field {key}: {}", json.dump()))
}

fn entries(json: &Json) -> &[Json] {
    match object(json, "entries") {
        Json::Arr(items) => items,
        other => panic!("entries must be an array: {other:?}"),
    }
}

fn category(entry: &Json) -> &str {
    entry
        .get("category")
        .and_then(Json::as_str)
        .unwrap_or_else(|| panic!("missing category: {}", entry.dump()))
}

#[test]
fn trace_is_disabled_by_default_and_does_not_grow() {
    let mut tree = tree();
    assert!(!tree.debug_trace_enabled());
    let before = tree.debug_trace_json();
    assert_eq!(before.get("enabled").and_then(Json::as_bool), Some(false));
    assert_eq!(number(&before, "capacity"), 0.0);
    assert_eq!(number(&before, "entryCount"), 0.0);
    assert_eq!(number(&before, "dropped"), 0.0);
    assert!(entries(&before).is_empty());

    let result = tree.dispatch_to("trace", &UiEvent::Text(TEXT_SECRET_901.to_string()));
    assert!(result.is_handled());
    let after = tree.debug_trace_json();
    assert_eq!(before, after);
    assert!(!after.dump().contains(TEXT_SECRET_901));
}

#[test]
fn enabled_trace_records_categories_flags_and_no_payloads() {
    let mut tree = tree();
    tree.debug_set_trace_enabled(true);
    let action_args = Json::obj().set("secret", ACTION_SECRET_901);

    assert!(tree
        .dispatch_to(
            "trace",
            &UiEvent::MouseDown {
                pos: Pos::new(2.0, 3.0),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        )
        .needs_redraw());
    assert!(tree
        .dispatch_to(
            "trace",
            &UiEvent::MouseUp {
                pos: Pos::new(2.0, 3.0),
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        )
        .is_handled());
    assert!(tree
        .dispatch_to(
            "trace",
            &UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        )
        .needs_relayout());
    assert!(tree
        .dispatch_to("trace", &UiEvent::Text(TEXT_SECRET_901.to_string()))
        .is_handled());
    assert!(tree
        .dispatch_to("trace", &UiEvent::Compose(COMPOSE_SECRET_901.to_string()),)
        .is_handled());
    assert!(tree
        .dispatch_to(
            "trace",
            &UiEvent::Action {
                name: "focus_peer".to_string(),
                args: action_args,
            },
        )
        .is_handled());

    let trace = tree.debug_trace_json();
    assert_eq!(trace.get("enabled").and_then(Json::as_bool), Some(true));
    assert_eq!(number(&trace, "capacity"), 128.0);
    assert_eq!(number(&trace, "entryCount"), 6.0);
    assert_eq!(number(&trace, "dropped"), 0.0);

    let items = entries(&trace);
    let categories: Vec<_> = items.iter().map(category).collect();
    assert_eq!(
        categories,
        [
            "mouseDown",
            "mouseUp",
            "key",
            "text",
            "composition",
            "action"
        ]
    );

    let key_entry = &items[2];
    let key_result = object(key_entry, "result");
    assert_eq!(
        key_result.get("handled").and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(key_result.get("redraw").and_then(Json::as_bool), Some(true));
    assert_eq!(
        key_result.get("relayout").and_then(Json::as_bool),
        Some(true)
    );

    let action = &items[5];
    assert_eq!(action.get("target").and_then(Json::as_str), Some("trace"));
    assert_eq!(
        action.get("actionName").and_then(Json::as_str),
        Some("focus_peer")
    );
    assert_eq!(number(action, "commandCount"), 2.0);
    assert_eq!(
        action.get("focusBefore").and_then(Json::as_str),
        Some("trace")
    );
    assert_eq!(
        action.get("focusAfter").and_then(Json::as_str),
        Some("peer")
    );
    assert_eq!(
        action.get("focusChanged").and_then(Json::as_bool),
        Some(true)
    );

    let dump = trace.dump();
    for secret in [
        TEXT_SECRET_901,
        COMPOSE_SECRET_901,
        ACTION_SECRET_901,
        COMMAND_SECRET_901,
        REMOTE_ACTION_SECRET_901,
        SEMANTIC_SECRET_901,
    ] {
        assert!(!dump.contains(secret), "trace leaked {secret}: {dump}");
    }

    let snapshot = tree.debug_snapshot_json();
    assert_eq!(object(&snapshot, "actionTrace"), &trace);
    assert_eq!(tree.debug_trace_json(), trace, "snapshot must be read-only");
}

#[test]
fn trace_ring_drops_oldest_entries_and_counts_overflow() {
    let mut tree = tree();
    tree.debug_set_trace_enabled(true);
    let capacity = number(&tree.debug_trace_json(), "capacity") as usize;
    assert_eq!(capacity, 128);

    for _ in 0..capacity + 3 {
        assert!(tree
            .dispatch_to(
                "trace",
                &UiEvent::Key {
                    key: Key::Char('k'),
                    modifiers: Modifiers::default(),
                },
            )
            .needs_relayout());
    }

    let trace = tree.debug_trace_json();
    assert_eq!(number(&trace, "entryCount"), capacity as f64);
    assert_eq!(number(&trace, "dropped"), 3.0);
    let items = entries(&trace);
    assert_eq!(items[0].get("sequence").and_then(Json::as_f64), Some(4.0));
    assert_eq!(
        items[capacity - 1].get("sequence").and_then(Json::as_f64),
        Some((capacity + 3) as f64)
    );
}

#[test]
fn clear_is_idempotent_and_disable_stops_recording() {
    let mut tree = tree();
    tree.debug_set_trace_enabled(true);
    let _ = tree.dispatch_to("trace", &UiEvent::Text("first".to_string()));
    assert_eq!(number(&tree.debug_trace_json(), "entryCount"), 1.0);

    tree.debug_clear_trace();
    let cleared = tree.debug_trace_json();
    assert_eq!(number(&cleared, "entryCount"), 0.0);
    assert_eq!(number(&cleared, "dropped"), 0.0);
    tree.debug_clear_trace();
    assert_eq!(tree.debug_trace_json(), cleared);

    let _ = tree.dispatch_to("trace", &UiEvent::Text("second".to_string()));
    let after_clear = tree.debug_trace_json();
    assert_eq!(
        entries(&after_clear)[0]
            .get("sequence")
            .and_then(Json::as_f64),
        Some(1.0)
    );

    tree.debug_set_trace_enabled(false);
    assert!(!tree.debug_trace_enabled());
    let disabled = tree.debug_trace_json();
    assert_eq!(disabled.get("enabled").and_then(Json::as_bool), Some(false));
    assert_eq!(number(&disabled, "capacity"), 0.0);
    assert!(entries(&disabled).is_empty());

    let _ = tree.dispatch_to("trace", &UiEvent::Text("third".to_string()));
    assert_eq!(tree.debug_trace_json(), disabled);

    tree.debug_set_trace_enabled(true);
    let reenabled = tree.debug_trace_json();
    assert_eq!(reenabled.get("enabled").and_then(Json::as_bool), Some(true));
    assert_eq!(number(&reenabled, "entryCount"), 0.0);
}

#[test]
fn trace_toggle_does_not_change_event_results() {
    let mut tree = tree();
    let event = UiEvent::Key {
        key: Key::Enter,
        modifiers: Modifiers::default(),
    };

    let disabled_before = tree.dispatch(&event);
    tree.debug_set_trace_enabled(true);
    let enabled = tree.dispatch(&event);
    tree.debug_set_trace_enabled(false);
    let disabled_after = tree.dispatch(&event);

    assert_eq!(disabled_before, EventResult::Relayout);
    assert_eq!(enabled, disabled_before);
    assert_eq!(disabled_after, disabled_before);
    assert_eq!(tree.focus(), Some("trace"));
}

#[test]
fn tick_heartbeat_does_not_flood_trace() {
    let mut tree = tree();
    tree.debug_set_trace_enabled(true);

    for _ in 0..64 {
        let _ = tree.dispatch(&UiEvent::Tick);
    }
    let idle = tree.debug_trace_json();
    assert_eq!(number(&idle, "entryCount"), 0.0);
    assert_eq!(number(&idle, "dropped"), 0.0);
    assert!(entries(&idle).is_empty());

    let _ = tree.dispatch_to("trace", &UiEvent::Text("after-ticks".to_string()));
    let trace = tree.debug_trace_json();
    assert_eq!(number(&trace, "entryCount"), 1.0);
    assert_eq!(
        entries(&trace)[0].get("sequence").and_then(Json::as_f64),
        Some(1.0)
    );
    assert_eq!(category(&entries(&trace)[0]), "text");
}
