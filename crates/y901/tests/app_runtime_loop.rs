//! Cross-crate integration: real widgets + soft rasterizer + runtime loop.
//!
//! The fake window keeps the platform boundary deterministic while still
//! exercising `UiTree` layout, rendering, event routing, app commands and the
//! close-request approval path.

use y901::render::soft::SoftBackend;
use y901::render::MyFontEngine;
use y901::runtime::runtime::run_loop;
use y901::runtime::window::{RenderOutcome, WindowBackend};
use y901::runtime::{Host, RawEvent};
use y901::ui::{
    Command, EventResult, Modifiers, MouseButton, NodeInfo, Size, Theme, UiEvent, UiTree,
};
use y901::widgets::{Button, VerticalList};

const LATIN: &[u8] = include_bytes!("../../y901-render/testdata/fonts/DejaVuSans.ttf");

fn soft() -> SoftBackend {
    let cell = Size::new(9.0, 18.0);
    let engine = MyFontEngine::new(LATIN.to_vec(), 15.0, cell).expect("fixture font");
    SoftBackend::new_headless(320, 200, Box::new(engine), cell).expect("soft backend")
}

fn find<'a>(node: &'a NodeInfo, id: &str) -> Option<&'a NodeInfo> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter().find_map(|child| find(child, id))
}

#[derive(Default)]
struct RecordingHost {
    idles: usize,
    commands: Vec<String>,
    events: Vec<UiEvent>,
    close_requests: usize,
}

impl Host for RecordingHost {
    fn idle(&mut self, _tree: &mut UiTree) {
        self.idles += 1;
    }

    fn command(&mut self, _tree: &mut UiTree, cmd: Command) -> bool {
        if let Command::App { name, .. } = cmd {
            self.commands.push(name);
        }
        true
    }

    fn event(&mut self, _tree: &mut UiTree, event: &UiEvent) -> EventResult {
        self.events.push(event.clone());
        EventResult::Ignored
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        self.close_requests += 1;
        true
    }
}

struct FakeWindow {
    soft: SoftBackend,
    polls: usize,
    button_center: Option<(f32, f32)>,
    rendered: usize,
    themes: Vec<Theme>,
}

impl FakeWindow {
    fn new() -> Self {
        Self {
            soft: soft(),
            polls: 0,
            button_center: None,
            rendered: 0,
            themes: Vec::new(),
        }
    }
}

impl WindowBackend for FakeWindow {
    fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
        self.polls += 1;
        match self.polls {
            1 => Some(Vec::new()),
            2 => {
                let (x, y) = self
                    .button_center
                    .expect("first frame must lay out the button");
                Some(vec![
                    RawEvent::MouseMove { x, y },
                    RawEvent::MouseDown {
                        x,
                        y,
                        button: MouseButton::Left,
                        mods: Modifiers::default(),
                    },
                    RawEvent::MouseUp {
                        x,
                        y,
                        button: MouseButton::Left,
                        mods: Modifiers::default(),
                    },
                ])
            }
            3 => Some(vec![RawEvent::Close]),
            _ => Some(Vec::new()),
        }
    }

    fn viewport(&self) -> (u32, u32) {
        (320, 200)
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(Size::new(320.0, 200.0), &self.soft);
        let snapshot = tree.snapshot();
        self.button_center = find(&snapshot, "save").map(|node| {
            (
                node.rect.x + node.rect.w / 2.0,
                node.rect.y + node.rect.h / 2.0,
            )
        });
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        tree.render(&mut self.soft);
        self.rendered += 1;
        Ok(RenderOutcome::Presented)
    }

    fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        self.themes.push(theme);
        self.soft.set_theme(theme)
    }
}

#[test]
fn app_loop_lays_out_renders_clicks_and_approves_close() {
    let root = VerticalList::new("root")
        .padding(y901::ui::Edges::all(12.0))
        .push(Box::new(Button::new("save", "Save")));
    let mut tree = UiTree::new(Box::new(root));
    // Real backends lay out the initial tree (or request a layout) before
    // entering the loop; mimic that contract here.
    tree.request_layout();
    let mut host = RecordingHost::default();
    let mut window = FakeWindow::new();

    run_loop(&mut window, &mut tree, &mut host).expect("runtime loop");

    assert!(host.idles >= 2, "idle must run on every frame");
    assert_eq!(
        host.close_requests, 1,
        "Close must be approved exactly once"
    );
    assert!(
        host.commands.iter().any(|name| name == "click"),
        "button click must reach Host::command; got {:?}",
        host.commands
    );
    assert!(
        window.rendered >= 1,
        "at least the first frame must be rendered"
    );
    assert!(
        window.themes.is_empty(),
        "plain run_loop must not inject a theme"
    );

    let snapshot = tree.snapshot();
    let button = find(&snapshot, "save").expect("button in snapshot");
    assert!(button.rect.w > 0.0 && button.rect.h > 0.0);
    assert_eq!(button.role, y901::ui::Role::BUTTON);
    assert_eq!(button.semantics.label, "Save");
}
