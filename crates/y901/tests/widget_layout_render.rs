//! Cross-crate integration: widgets -> layout -> paint -> event/state update.
//!
//! Keeps the whole path deterministic by using the headless software backend
//! and the checked-in DejaVu Sans fixture.

use std::sync::{Arc, Mutex};

use y901::render::soft::SoftBackend;
use y901::render::MyFontEngine;
use y901::ui::{
    Command, Edges, Modifiers, MouseButton, NodeInfo, Pos, Rect, Role, Size, UiEvent, UiTree,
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

fn pixel_in_rect(rect: Rect, x: i32, y: i32) -> bool {
    let x0 = rect.x.floor() as i32;
    let x1 = (rect.x + rect.w).ceil() as i32;
    let y0 = rect.y.floor() as i32;
    let y1 = (rect.y + rect.h).ceil() as i32;
    x >= x0 && x < x1 && y >= y0 && y < y1
}

#[test]
fn button_selected_state_update_repaints_locally_without_relayout() {
    let root = VerticalList::new("root")
        .padding(Edges::all(12.0))
        .gap(8.0)
        .push(Box::new(Button::new("first", "First")))
        .push(Box::new(Button::new("second", "Second")));
    let mut tree = UiTree::new(Box::new(root));
    let mut soft = soft();
    let viewport = Size::new(400.0, 300.0);
    tree.layout(viewport, &soft);
    soft.clear();
    tree.invalidate_all();
    tree.render(&mut soft);
    assert!(tree.dirty().is_empty(), "baseline frame must consume dirty");

    let target_rect = tree.rect_of("first").expect("first button rect");
    let other_rect = tree.rect_of("second").expect("second button rect");
    assert!(!target_rect.is_empty());
    assert!(!other_rect.is_empty());
    let before_pixels = soft.pixels().to_vec();
    let before_rev = tree.effective_revision("first");

    assert!(tree.with_node_state_mut("first", &mut |node| {
        if let Some(any) = node.as_any_mut() {
            if let Some(button) = any.downcast_mut::<Button>() {
                button.set_selected(true);
            }
        }
    }));
    assert!(
        !tree.take_layout_request(),
        "visual-only state update must not request relayout"
    );
    assert!(!tree.dirty().is_full(), "state update should stay local");
    let dirty_rects = tree.dirty().rects().to_vec();
    assert!(!dirty_rects.is_empty());
    assert!(
        dirty_rects
            .iter()
            .any(|rect| !rect.intersect(target_rect).is_empty()),
        "target button must be included in the dirty region"
    );
    assert!(
        dirty_rects
            .iter()
            .all(|rect| rect.intersect(other_rect).is_empty()),
        "unrelated sibling button must stay outside the dirty region"
    );
    assert_eq!(
        tree.effective_revision("first"),
        before_rev + 1,
        "selected state must advance the effective semantic revision"
    );
    let snapshot = tree.snapshot();
    let first = find(&snapshot, "first").expect("first button in snapshot");
    assert_eq!(
        first
            .semantics
            .state
            .get("selected")
            .and_then(y901::ui::Json::as_bool),
        Some(true)
    );

    tree.layout(viewport, &soft);
    assert!(tree.layout_stats().skipped);
    soft.clear_rects(&dirty_rects);
    tree.render(&mut soft);
    let partial_pixels = soft.pixels().to_vec();

    let mut changed = 0usize;
    for y in 0..300 {
        for x in 0..400 {
            let offset = (y * 400 + x) * 4;
            if before_pixels[offset..offset + 4] != partial_pixels[offset..offset + 4] {
                changed += 1;
                assert!(
                    dirty_rects
                        .iter()
                        .any(|rect| pixel_in_rect(*rect, x as i32, y as i32)),
                    "pixel ({x}, {y}) changed outside dirty rects {dirty_rects:?}"
                );
            }
        }
    }
    assert!(changed > 0, "selected-state update must change pixels");

    tree.invalidate_all();
    soft.clear();
    tree.render(&mut soft);
    let full_pixels = soft.pixels();
    let mut mismatch = 0usize;
    let mut mismatch_outside_dirty = 0usize;
    let mut first_mismatch = None;
    for y in 0..300 {
        for x in 0..400 {
            let offset = (y * 400 + x) * 4;
            if partial_pixels[offset..offset + 4] != full_pixels[offset..offset + 4] {
                mismatch += 1;
                if !dirty_rects
                    .iter()
                    .any(|rect| pixel_in_rect(*rect, x as i32, y as i32))
                {
                    mismatch_outside_dirty += 1;
                }
                if first_mismatch.is_none() {
                    first_mismatch = Some((x, y));
                }
            }
        }
    }
    assert_eq!(
        mismatch, 0,
        "partial redraw must match a full redraw pixel-for-pixel; first mismatch at \
         {first_mismatch:?}, outside dirty={mismatch_outside_dirty}, dirty={dirty_rects:?}"
    );
}
