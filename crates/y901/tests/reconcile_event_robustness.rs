//! Robustness for event sequences and widget-tree reconciliation.
//!
//! Drives real widgets with deterministic hostile input sequences and verifies
//! that geometry stays finite and saved widget state survives root replacement.

use y901::render::soft::SoftBackend;
use y901::render::MyFontEngine;
use y901::ui::{
    Command, Edges, Json, Key, Modifiers, MouseButton, NodeInfo, Pos, Rect, ScrollDelta,
    ScrollSource, Size, UiEvent, UiTree,
};
use y901::widgets::{Button, Checkbox, Slider, TextInput, VerticalList};

const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");

fn soft() -> SoftBackend {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    SoftBackend::new_headless(420, 360, Box::new(engine), cell).expect("soft backend")
}

fn find<'a>(node: &'a NodeInfo, id: &str) -> Option<&'a NodeInfo> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter().find_map(|child| find(child, id))
}

fn center(rect: Rect) -> Pos {
    Pos::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

fn click(tree: &mut UiTree, pos: Pos) {
    for down in [true, false] {
        let event = if down {
            UiEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            }
        } else {
            UiEvent::MouseUp {
                pos,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            }
        };
        tree.dispatch(&event);
    }
}

fn assert_rect_finite(id: &str, rect: Rect) {
    assert!(
        rect.x.is_finite() && rect.y.is_finite() && rect.w.is_finite() && rect.h.is_finite(),
        "{id} produced non-finite geometry: {rect:?}"
    );
}

fn assert_snapshot_geometry(snapshot: &NodeInfo) {
    snapshot.walk(&mut |node| assert_rect_finite(&node.id, node.rect));
}

fn build_root(extra: bool, button_label: &str, name_text: &str) -> VerticalList {
    let mut root = VerticalList::new("root")
        .label("Root")
        .padding(Edges::all(12.0))
        .gap(8.0)
        .push(Box::new(
            TextInput::new("name").label("Name").with_text(name_text),
        ))
        .push(Box::new(Button::new("save", button_label)));
    if extra {
        root = root
            .push(Box::new(Checkbox::new("agree", "Agree", false)))
            .push(Box::new(Slider::new("volume", 0.5).label("Volume")));
    }
    root
}

#[test]
fn hostile_event_sequence_keeps_tree_consistent() {
    let mut tree = UiTree::new(Box::new(build_root(true, "Save", "")));
    let mut soft = soft();
    let viewport = Size::new(420.0, 360.0);
    tree.layout(viewport, &soft);
    tree.render(&mut soft);

    let input_rect = find(&tree.snapshot(), "name").expect("name input").rect;
    assert!(
        input_rect.w > 0.0 && input_rect.h > 0.0,
        "input must have a non-empty layout rect: {input_rect:?}"
    );
    click(&mut tree, center(input_rect));
    assert_eq!(
        tree.focus(),
        Some("name"),
        "clicking the input must focus it"
    );

    let mut events = vec![
        UiEvent::Compose("预览".to_string()),
        UiEvent::Text("e\u{0301} 👩🏽‍💻 مرحبا بالعالم".to_string()),
        UiEvent::Text("नमस्ते".to_string()),
        UiEvent::Compose(String::new()),
        UiEvent::Text("\u{0000}\u{FFFD}".to_string()),
        UiEvent::Text("a".repeat(2048)),
        UiEvent::Focus(false),
        UiEvent::Focus(true),
        UiEvent::MouseMove {
            pos: Pos::new(f32::NAN, f32::INFINITY),
        },
        UiEvent::MouseMove {
            pos: Pos::new(-1e20, 1e20),
        },
        UiEvent::Wheel {
            delta: f32::NAN,
            pos: Pos::new(f32::INFINITY, f32::NEG_INFINITY),
            mods: Modifiers::default(),
        },
        UiEvent::Scroll {
            delta: ScrollDelta::new(f32::INFINITY, f32::NAN),
            pos: Pos::new(-1.0, -1.0),
            source: ScrollSource::Trackpad,
        },
        UiEvent::Action {
            name: "unknown.action".to_string(),
            args: Json::Null,
        },
        UiEvent::Key {
            key: Key::Tab,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::Left,
            modifiers: Modifiers::default(),
        },
        UiEvent::KeyUp {
            key: Key::Left,
            modifiers: Modifiers::default(),
        },
        UiEvent::KeyRepeat {
            key: Key::Backspace,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::Delete,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::Home,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::End,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::Up,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::PageDown,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::Unknown,
            modifiers: Modifiers::default(),
        },
        UiEvent::Key {
            key: Key::Function(13),
            modifiers: Modifiers::default(),
        },
        UiEvent::Resize,
        UiEvent::Tick,
    ];

    for event in events.drain(..) {
        let _ = tree.dispatch(&event);
        tree.layout(viewport, &soft);
        tree.render(&mut soft);
        assert_snapshot_geometry(&tree.snapshot());
    }

    let rect = find(&tree.snapshot(), "name").expect("name input").rect;
    click(&mut tree, center(rect));
    assert_eq!(
        tree.focus(),
        Some("name"),
        "final click must refocus the previously unfocused input"
    );
    tree.dispatch(&UiEvent::Key {
        key: Key::End,
        modifiers: Modifiers::default(),
    });
    tree.dispatch(&UiEvent::Text("final".to_string()));
    tree.layout(viewport, &soft);
    tree.render(&mut soft);

    let snapshot = tree.snapshot();
    assert_snapshot_geometry(&snapshot);
    let input = find(&snapshot, "name").expect("name input");
    assert!(input.semantics.value.ends_with("final"));
    let _ = tree.drain_commands();

    let click_pos = center(find(&snapshot, "save").expect("save button").rect);
    click(&mut tree, click_pos);
    assert!(tree
        .drain_commands()
        .iter()
        .any(|command| matches!(command, Command::App { name, .. } if name == "click")));
}

#[test]
fn root_reconciliation_restores_widget_state_by_id() {
    let mut tree = UiTree::new(Box::new(build_root(true, "Save", "")));
    let mut soft = soft();
    let viewport = Size::new(420.0, 360.0);
    tree.layout(viewport, &soft);

    let input_rect = find(&tree.snapshot(), "name").expect("name input").rect;
    assert!(
        input_rect.w > 0.0 && input_rect.h > 0.0,
        "input must have a non-empty layout rect: {input_rect:?}"
    );
    click(&mut tree, center(input_rect));
    assert_eq!(
        tree.focus(),
        Some("name"),
        "clicking the input must focus it"
    );
    let expected = "reconciled e\u{0301} 👩🏽‍💻 مرحبا";
    tree.dispatch(&UiEvent::Text(expected.to_string()));
    tree.render(&mut soft);
    assert_eq!(
        find(&tree.snapshot(), "name")
            .expect("original name input")
            .semantics
            .value,
        expected,
        "typed text must reach the input before reconciliation"
    );
    // Move the caret into the middle of the controlled text so restoring the
    // widget can be distinguished from merely rebuilding it at "caret = end".
    for _ in 0..2 {
        tree.dispatch(&UiEvent::Key {
            key: Key::Left,
            modifiers: Modifiers::default(),
        });
    }
    tree.render(&mut soft);
    let saved_caret = find(&tree.snapshot(), "name")
        .expect("original name input")
        .semantics
        .state
        .get("caret")
        .and_then(Json::as_f64)
        .expect("input caret state");
    assert!(
        saved_caret > 0.0 && saved_caret < expected.len() as f64,
        "caret must sit inside the text before saving: {saved_caret}"
    );
    let before_hash = soft.frame_hash();

    let states = tree.save_widget_states();
    let restored_focus = tree.replace_root_with_widget_states(
        Box::new(build_root(false, "Save Again", expected)),
        states,
    );
    assert!(restored_focus, "focus should follow the stable widget id");
    tree.layout(viewport, &soft);
    tree.render(&mut soft);

    let snapshot = tree.snapshot();
    assert_snapshot_geometry(&snapshot);
    let input = find(&snapshot, "name").expect("restored name input");
    assert_eq!(
        input.semantics.value, expected,
        "TextInput state must survive root replacement"
    );
    assert_eq!(
        input.semantics.state.get("caret").and_then(Json::as_f64),
        Some(saved_caret),
        "caret position must migrate with saved widget state"
    );
    assert!(input.focused, "focus should be restored to the same id");
    assert_eq!(
        find(&snapshot, "save")
            .expect("save button")
            .semantics
            .label,
        "Save Again"
    );
    assert!(find(&snapshot, "agree").is_none());
    assert!(find(&snapshot, "volume").is_none());
    assert_ne!(
        soft.frame_hash(),
        before_hash,
        "reconciled tree should repaint visibly changed content"
    );

    // Replacing with the same structure repeatedly must remain stable.
    for _ in 0..8 {
        let states = tree.save_widget_states();
        let _ = tree.replace_root_with_widget_states(
            Box::new(build_root(false, "Save Again", expected)),
            states,
        );
        tree.layout(viewport, &soft);
        tree.render(&mut soft);
    }
    let final_snapshot = tree.snapshot();
    assert_snapshot_geometry(&final_snapshot);
    assert_eq!(
        find(&final_snapshot, "name")
            .expect("name input")
            .semantics
            .value,
        expected
    );
}
