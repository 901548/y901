//! Cross-crate integration: widgets -> layout -> paint -> event/state update.
//!
//! Keeps the whole path deterministic by using the headless software backend
//! and the checked-in DejaVu Sans fixture.

use std::sync::{Arc, Mutex};

use y901::render::soft::SoftBackend;
use y901::render::MyFontEngine;
use y901::ui::{
    Command, Edges, Modifiers, MouseButton, NodeInfo, Pos, Role, Size, UiEvent, UiTree,
};
use y901::widgets::{Button, Checkbox, Slider, TextInput, VerticalList};

const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");

fn soft() -> SoftBackend {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    SoftBackend::new_headless(400, 300, Box::new(engine), cell).expect("soft backend")
}

fn find<'a>(node: &'a NodeInfo, id: &str) -> Option<&'a NodeInfo> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter().find_map(|child| find(child, id))
}

fn center(rect: y901::ui::Rect) -> Pos {
    Pos::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

fn click(tree: &mut UiTree, pos: Pos) {
    let event = |down: bool| {
        if down {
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
        }
    };
    tree.dispatch(&event(true));
    tree.dispatch(&event(false));
}

#[test]
fn widgets_layout_render_and_route_state_updates() {
    let changed = Arc::new(Mutex::new(String::new()));
    let changed_for_widget = Arc::clone(&changed);

    let root = VerticalList::new("root")
        .padding(Edges::all(12.0))
        .gap(8.0)
        .push(Box::new(Button::new("save", "Save")))
        .push(Box::new(Checkbox::new("agree", "Agree", false)))
        .push(Box::new(Slider::new("volume", 0.5).label("Volume")))
        .push(Box::new(
            TextInput::new("name")
                .label("Name")
                .placeholder("Your name")
                .on_change(move |text| {
                    *changed_for_widget.lock().expect("callback lock") = text.to_string();
                }),
        ));

    let mut tree = UiTree::new(Box::new(root));
    let mut soft = soft();
    let viewport = Size::new(400.0, 300.0);
    tree.layout(viewport, &soft);

    let snapshot = tree.snapshot();
    let ids = ["save", "agree", "volume", "name"];
    let rects: Vec<_> = ids
        .iter()
        .map(|id| {
            let node = find(&snapshot, id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(
                node.rect.w > 0.0 && node.rect.h > 0.0,
                "{id} must be laid out with a non-empty rect"
            );
            assert!(
                node.rect.x >= 0.0
                    && node.rect.y >= 0.0
                    && node.rect.x + node.rect.w <= viewport.w + 0.01
                    && node.rect.y + node.rect.h <= viewport.h + 0.01,
                "{id} rect {:?} must stay inside the viewport",
                node.rect
            );
            node.rect
        })
        .collect();

    for (i, a) in rects.iter().enumerate() {
        for b in rects.iter().skip(i + 1) {
            let disjoint =
                a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
            assert!(disjoint, "direct children must not overlap: {a:?} vs {b:?}");
        }
    }

    let button = find(&snapshot, "save").expect("save node");
    assert_eq!(button.role, Role::BUTTON);
    assert_eq!(button.semantics.label, "Save");

    let checkbox = find(&snapshot, "agree").expect("agree node");
    assert_eq!(checkbox.role, Role::CHECKBOX);
    assert_eq!(checkbox.semantics.label, "Agree");
    assert_eq!(checkbox.semantics.checked, Some(false));

    let slider = find(&snapshot, "volume").expect("volume node");
    assert_eq!(slider.role, Role::SLIDER);
    assert_eq!(slider.semantics.label, "Volume");

    let input = find(&snapshot, "name").expect("name node");
    assert_eq!(input.role, Role::TEXT_INPUT);
    assert_eq!(input.semantics.label, "Name");

    let before_hash = soft.frame_hash();
    tree.render(&mut soft);
    assert_ne!(
        soft.frame_hash(),
        before_hash,
        "rendering widgets must change the framebuffer"
    );

    click(&mut tree, center(checkbox.rect));
    let snapshot = tree.snapshot();
    let checkbox = find(&snapshot, "agree").expect("agree node after click");
    assert_eq!(
        checkbox.semantics.checked,
        Some(true),
        "clicking the checkbox must toggle its checked state"
    );

    click(&mut tree, center(input.rect));
    tree.dispatch(&UiEvent::Text("hello".to_string()));
    let snapshot = tree.snapshot();
    let input = find(&snapshot, "name").expect("name node after typing");
    assert_eq!(input.semantics.value, "hello");
    assert_eq!(
        changed.lock().expect("callback lock").as_str(),
        "hello",
        "TextInput::on_change must observe the typed value"
    );

    click(&mut tree, center(button.rect));
    let commands = tree.drain_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            Command::App { name, .. } if name == "click"
        )),
        "clicking the button must emit the app click command; got {commands:?}"
    );
}
