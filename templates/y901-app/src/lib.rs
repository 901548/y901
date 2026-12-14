//! Minimal Y901 application shared by the native and Web entry points.

use y901::app::{
    button, checkbox, column, row, scroll, text, text_area, text_input, App, Cx, Element,
};
use y901::runtime::Options;
use y901::ui::{Color, Edges, FlexItem};

const MAX_LOG_LINES: usize = 8;

struct TemplateApp {
    name: String,
    notes: String,
    clicks: u32,
    uppercase: bool,
    logs: Vec<String>,
    greeting: String,
}

impl Default for TemplateApp {
    fn default() -> Self {
        Self {
            name: String::new(),
            notes: String::new(),
            clicks: 0,
            uppercase: false,
            logs: Vec::new(),
            greeting: "Ready. Type a name and click Say hello.".to_string(),
        }
    }
}

enum Msg {
    Name(String),
    Notes(String),
    Uppercase(bool),
    Hello,
    Clear,
    Quit,
}

impl TemplateApp {
    fn push_log(&mut self, line: String) {
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.remove(0);
        }
        self.logs.push(line);
    }
}

impl App for TemplateApp {
    type Msg = Msg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            Msg::Name(name) => self.name = name,
            Msg::Notes(notes) => self.notes = notes,
            Msg::Uppercase(uppercase) => self.uppercase = uppercase,
            Msg::Hello => {
                self.clicks += 1;
                let name = self.name.trim();
                let name = if name.is_empty() { "world" } else { name };
                let name = if self.uppercase {
                    name.to_uppercase()
                } else {
                    name.to_string()
                };
                self.greeting = format!("Hello, {name}! Click #{}.", self.clicks);
                self.push_log(format!("#{} {}", self.clicks, self.greeting));
            }
            Msg::Clear => {
                self.name.clear();
                self.notes.clear();
                self.uppercase = false;
                self.clicks = 0;
                self.logs.clear();
                self.greeting = "Cleared. Type a name and click Say hello.".to_string();
            }
            Msg::Quit => request_exit(),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        let log_lines = if self.logs.is_empty() {
            vec![text("No activity yet.").id("log.empty")]
        } else {
            self.logs
                .iter()
                .map(|line| text(line.clone()).key(line.clone()))
                .collect()
        };

        column(vec![
            text("Y901 app template")
                .id("title")
                .font_size(24.0)
                .text_color(Color::rgba(0.88, 0.92, 1.0, 1.0)),
            text("Edit src/lib.rs. State and messages drive this view.")
                .id("hint")
                .text_color(Color::rgba(0.62, 0.68, 0.8, 1.0)),
            text_input(self.name.clone(), |name| Msg::Name(name.to_string()))
                .id("name")
                .label("Name")
                .flex(FlexItem::height(34.0)),
            text_area(self.notes.clone(), |notes| Msg::Notes(notes.to_string()))
                .id("notes")
                .label("Notes")
                .flex(FlexItem::height(88.0)),
            checkbox("Uppercase greeting", self.uppercase, Msg::Uppercase)
                .id("uppercase")
                .flex(FlexItem::height(28.0)),
            row(vec![
                button("Say hello", || Msg::Hello)
                    .id("hello")
                    .flex(FlexItem::height(36.0)),
                button("Clear", || Msg::Clear)
                    .id("clear")
                    .flex(FlexItem::height(36.0)),
                button("Quit", || Msg::Quit)
                    .id("quit")
                    .flex(FlexItem::height(36.0)),
            ])
            .id("actions")
            .gap(8.0),
            text(self.greeting.clone())
                .id("status")
                .text_color(Color::rgba(0.75, 0.82, 0.95, 1.0)),
            scroll(column(log_lines).id("log-lines").gap(4.0))
                .id("logs")
                .label("Activity log")
                .stick_to_bottom(true)
                .flex(FlexItem::fill()),
        ])
        .background(Color::from_rgb8(14, 14, 20))
        .padding(Edges::all(24.0))
        .gap(12.0)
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

/// Run the template on the current native platform (Windows or X11).
pub fn run() -> Result<(), String> {
    y901::app::run_app(
        TemplateApp::default(),
        Options::new("Y901 app template", 560, 560),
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
