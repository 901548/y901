//! Minimal Y901 application shared by the native and Web entry points.

use y901::prelude::*;
use y901::ui::{Command, Edges, Flex, FlexItem, Json};
use y901::widgets::{Button, TextInput, TextLabel};

#[derive(Default)]
struct TemplateApp {
    clicks: u32,
}

impl Host for TemplateApp {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, .. } = &cmd else {
            return false;
        };
        match name.as_str() {
            "template.hello" => {
                self.clicks += 1;
                let name = tree
                    .node_as_mut::<TextInput>("name")
                    .map(|input| input.text().trim().to_string())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "world".to_string());
                if let Some(status) = tree.node_as_mut::<TextLabel>("status") {
                    status.set_text(format!("Hello, {name}! Click #{}.", self.clicks));
                }
                tree.invalidate("status");
                true
            }
            "template.quit" => {
                request_exit();
                true
            }
            _ => false,
        }
    }
}

fn request_exit() {
    #[cfg(target_arch = "wasm32")]
    {
        // Stop the browser runtime. Closing the tab/window is still the final
        // browser-level exit; this makes the UI's Quit button deterministic.
        y901::shell::wasm_entry::y901_dispose();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Windows and X11 own a process-level event loop, so Quit is a real
        // process exit. Applications with cleanup work should replace this
        // with their own shutdown flow.
        std::process::exit(0);
    }
}

fn build() -> UiTree {
    let root = Flex::column("root")
        .background(Color::from_rgb8(14, 14, 20))
        .padding(Edges::all(24.0))
        .gap(12.0)
        .push(Box::new(
            TextLabel::new("title", "Y901 app template")
                .size(24.0)
                .color(Color::rgba(0.88, 0.92, 1.0, 1.0)),
        ))
        .push(Box::new(TextLabel::new(
            "hint",
            "Edit src/lib.rs. This page uses a real text field and buttons.",
        )))
        .push(Box::new(
            TextInput::new("name")
                .with_text("world")
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            Button::new("hello", "Say hello")
                .on_click("template.hello", Json::Null)
                .flex_item(FlexItem::height(36.0)),
        ))
        .push(Box::new(TextLabel::new(
            "status",
            "Ready. Type a name and click Say hello.",
        )))
        .push(Box::new(
            Button::new("quit", "Quit")
                .on_click("template.quit", Json::Null)
                .flex_item(FlexItem::height(36.0)),
        ));
    let mut tree = UiTree::new(Box::new(root));
    let _ = tree.set_focus(Some("name".to_string()));
    tree
}

/// Run the template on the current native platform (Windows or X11).
pub fn run() -> Result<(), String> {
    y901::create_runtime().run(
        Box::new(TemplateApp::default()),
        Box::new(build),
        Options::new("Y901 app template", 520, 320),
    )
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

/// Browser entry point. `wasm-pack` exposes this as `start()` in the generated JS.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn start() -> Result<(), JsValue> {
    run().map_err(|error| JsValue::from_str(&error))
}
