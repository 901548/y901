//! Y901 control gallery shared by the native and Web entry points.

use y901::app::{
    button, checkbox, column, list_view, number_input, progress, radio_group, row, scroll, select,
    slider, spinner, switch, table, tabs, text, text_area, text_input, tree, App, Cx, Element,
    ListSelection, TableSelection,
};
use y901::runtime::Options;
use y901::ui::{Color, Edges, FlexItem, Pos, Rect, RenderCtx, TextStyle};
use y901::widgets::{TableColumn, TreeItem};

const MAX_LOG_LINES: usize = 8;
const LIST_ROWS: [&str; 5] = [
    "Inbox",
    "Design notes",
    "Release checklist",
    "API draft",
    "Retro notes",
];

struct TemplateApp {
    name: String,
    notes: String,
    clicks: u32,
    uppercase: bool,
    logs: Vec<String>,
    greeting: String,
    radio_choice: usize,
    notifications: bool,
    number_value: f64,
    slider_value: f32,
    select_choice: Option<usize>,
    tab: usize,
    table_active: Option<usize>,
    table_selected_rows: Vec<usize>,
    tree_path: Vec<usize>,
    tree_status: String,
    list_selected: usize,
    list_selected_rows: Vec<usize>,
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
            radio_choice: 1,
            notifications: true,
            number_value: 3.5,
            slider_value: 0.35,
            select_choice: Some(1),
            tab: 0,
            table_active: Some(0),
            table_selected_rows: vec![0, 2],
            tree_path: vec![0, 0],
            tree_status: "Tree selection: src/lib.rs".to_string(),
            list_selected: 0,
            list_selected_rows: vec![0],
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
    Radio(usize),
    Switch(bool),
    Number(f64),
    NumberSubmitted(f64),
    Slider(f32),
    Select(usize),
    Tab(usize),
    TableSelection(TableSelection),
    Tree(Vec<usize>),
    ListSelection(ListSelection),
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

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            Msg::Name(name) => self.name = name,
            Msg::Notes(notes) => self.notes = notes,
            Msg::Uppercase(uppercase) => {
                self.uppercase = uppercase;
                self.push_log(format!("Uppercase: {uppercase}"));
            }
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
                *self = Self::default();
                self.greeting = "Cleared. Type a name and click Say hello.".to_string();
            }
            Msg::Quit => cx.request_exit(),
            Msg::Radio(index) => {
                let choice = ["Basic", "Advanced", "Expert"]
                    .get(index)
                    .copied()
                    .unwrap_or("Unknown");
                self.radio_choice = index;
                self.push_log(format!("Radio: {choice} ({index})"));
            }
            Msg::Switch(checked) => {
                self.notifications = checked;
                let state = if checked { "on" } else { "off" };
                self.push_log(format!("Switch: notifications {state}"));
            }
            Msg::Number(value) => {
                self.number_value = value;
                self.push_log(format!("Number: {value:.1}"));
            }
            Msg::NumberSubmitted(value) => {
                self.number_value = value;
                self.push_log(format!("Number submitted: {value:.1}"));
            }
            Msg::Slider(value) => {
                self.slider_value = value;
                self.push_log(format!("Slider: {:.0}%", value * 100.0));
            }
            Msg::Select(index) => {
                let choice = ["Low", "Medium", "High"]
                    .get(index)
                    .copied()
                    .unwrap_or("Unknown");
                self.select_choice = Some(index);
                self.push_log(format!("Select: {choice} ({index})"));
            }
            Msg::Tab(index) => {
                let label = ["Overview", "Details", "Activity"]
                    .get(index)
                    .copied()
                    .unwrap_or("Unknown");
                self.tab = index;
                self.push_log(format!("Tab: {label} ({index})"));
            }
            Msg::TableSelection(selection) => {
                self.table_active = Some(selection.row);
                self.table_selected_rows = selection.rows;
                self.push_log(format!(
                    "Table: active row {}, {} selected",
                    selection.row,
                    self.table_selected_rows.len()
                ));
            }
            Msg::Tree(path) => {
                let label = match path.as_slice() {
                    [0] => "src",
                    [0, 0] => "src/lib.rs",
                    [0, 1] => "src/main.rs",
                    [1] => "docs",
                    [1, 0] => "docs/APP_LAYER.md",
                    [1, 1] => "docs/FRAMEWORK.md",
                    _ => "unknown node",
                };
                self.tree_path = path.clone();
                self.tree_status = format!("Tree selection: {label}");
                self.push_log(format!("Tree: {label} ({path:?})"));
            }
            Msg::ListSelection(selection) => {
                self.list_selected = selection.row;
                self.list_selected_rows = selection.rows;
                self.push_log(format!(
                    "List: row {} ({} selected)",
                    selection.row,
                    self.list_selected_rows.len()
                ));
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        let log_lines = if self.logs.is_empty() {
            vec![text("No activity yet.").id("log.empty")]
        } else {
            self.logs
                .iter()
                .enumerate()
                .map(|(index, line)| text(line.clone()).key(format!("log-{index}")))
                .collect()
        };
        let tab_body = match self.tab {
            0 => "Overview: all controls are driven by TemplateApp state.",
            1 => "Details: each callback maps to one Msg variant.",
            _ => "Activity: committed values and selections are written to the log.",
        };
        let muted = Color::rgba(0.62, 0.68, 0.8, 1.0);
        let heading = Color::rgba(0.48, 0.72, 1.0, 1.0);
        let selected_list_row = self.list_selected;
        let selected_list_rows = self.list_selected_rows.clone();
        let table_rows = vec![
            vec!["Polish template".into(), "Doing".into(), "Ada".into()],
            vec!["Review docs".into(), "Ready".into(), "Lin".into()],
            vec!["Test wasm".into(), "Queued".into(), "Mika".into()],
            vec!["Ship v1.4 notes".into(), "Done".into(), "Team".into()],
        ];
        let tree_items = vec![
            TreeItem::branch(
                "src",
                vec![TreeItem::leaf("lib.rs"), TreeItem::leaf("main.rs")],
            ),
            TreeItem::branch(
                "docs",
                vec![
                    TreeItem::leaf("APP_LAYER.md"),
                    TreeItem::leaf("FRAMEWORK.md"),
                ],
            ),
        ];
        let progress_value = (self.number_value / 10.0).clamp(0.0, 1.0) as f32;

        let content = column(vec![
            text("Y901 control gallery")
                .id("title")
                .font_size(24.0)
                .text_color(Color::rgba(0.88, 0.92, 1.0, 1.0)),
            text("Controlled state, messages, and retained-mode list painting.")
                .id("hint")
                .text_color(muted),
            text("Basics")
                .id("basics.header")
                .font_size(18.0)
                .text_color(heading),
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
            text("v1.4 form controls")
                .id("form.header")
                .font_size(18.0)
                .text_color(heading),
            radio_group(
                vec!["Basic".into(), "Advanced".into(), "Expert".into()],
                Some(self.radio_choice),
                Msg::Radio,
            )
            .id("radio")
            .label("Experience level")
            .flex(FlexItem::height(76.0)),
            row(vec![
                switch(self.notifications, Msg::Switch)
                    .id("switch")
                    .label("Notifications")
                    .flex(FlexItem::width(44.0)),
                text(format!(
                    "Switch: notifications {}",
                    if self.notifications { "on" } else { "off" }
                ))
                .id("switch.hint")
                .text_color(muted)
                .flex(FlexItem::fill()),
            ])
            .id("switch.row")
            .gap(10.0)
            .flex(FlexItem::height(28.0)),
            text("Number input: 0..10, step 0.5, one decimal")
                .id("number.hint")
                .text_color(muted),
            number_input(self.number_value, Msg::Number)
                .id("number")
                .label("Number value")
                .step(0.5)
                .range(0.0, 10.0)
                .decimals(1)
                .on_submit(|value| Msg::NumberSubmitted(value))
                .flex(FlexItem::height(34.0)),
            row(vec![
                spinner::<Msg>()
                    .id("spinner")
                    .label("Working")
                    .spinner_size(20.0)
                    .flex(FlexItem::width(20.0)),
                text("Spinner: animated by Tick, with no application message.")
                    .id("spinner.hint")
                    .text_color(muted)
                    .flex(FlexItem::fill()),
            ])
            .id("spinner.row")
            .gap(10.0)
            .flex(FlexItem::height(28.0)),
            text("v1.3 control gallery")
                .id("gallery.header")
                .font_size(18.0)
                .text_color(heading),
            progress(progress_value)
                .id("progress")
                .show_text(true)
                .label("Progress derived from the number input")
                .flex(FlexItem::height(22.0)),
            slider(self.slider_value, Msg::Slider)
                .id("slider")
                .step(0.05)
                .label("Slider value")
                .flex(FlexItem::height(28.0)),
            select(
                vec!["Low".into(), "Medium".into(), "High".into()],
                self.select_choice,
                Msg::Select,
            )
            .id("select")
            .label("Priority")
            .flex(FlexItem::height(34.0)),
            tabs(
                vec!["Overview".into(), "Details".into(), "Activity".into()],
                self.tab,
                Msg::Tab,
            )
            .id("tabs")
            .label("Workspace tabs"),
            text(tab_body.to_string())
                .id("tabs.content")
                .text_color(muted),
            table(
                vec![
                    TableColumn::flex("Task"),
                    TableColumn::fixed("State", 100.0),
                    TableColumn::fixed("Owner", 110.0),
                ],
                table_rows,
                Msg::TableSelection,
            )
            .id("table")
            .multi_select(true)
            .selected(self.table_active)
            .selected_rows(self.table_selected_rows.clone())
            .label("Task table")
            .flex(FlexItem::height(150.0)),
            tree(tree_items, Msg::Tree)
                .id("tree")
                .selected_path(self.tree_path.clone())
                .label("Project files")
                .flex(FlexItem::height(110.0)),
            text(self.tree_status.clone())
                .id("tree.status")
                .text_color(muted),
            text("v1.4 virtual list")
                .id("list.header")
                .font_size(18.0)
                .text_color(heading),
            list_view(
                LIST_ROWS.len(),
                24.0,
                Msg::ListSelection,
                move |index: usize, rect: Rect, ctx: &mut dyn RenderCtx| {
                    let selected = selected_list_rows.contains(&index);
                    let active = index == selected_list_row;
                    let background = if selected {
                        Color::rgba(0.18, 0.34, 0.56, 1.0)
                    } else if index % 2 == 0 {
                        Color::rgba(0.08, 0.09, 0.13, 1.0)
                    } else {
                        Color::rgba(0.11, 0.12, 0.17, 1.0)
                    };
                    ctx.fill_rect(rect, background);
                    if active {
                        ctx.fill_rect(
                            Rect::new(rect.x, rect.y, 3.0, rect.h),
                            Color::rgba(0.38, 0.72, 1.0, 1.0),
                        );
                    }
                    if let Some(label) = LIST_ROWS.get(index) {
                        ctx.draw_text(
                            Pos::new(rect.x + 10.0, rect.y + 4.0),
                            label,
                            &TextStyle::fg(Color::rgba(0.88, 0.92, 1.0, 1.0)).size(14.0),
                        );
                    }
                    ctx.fill_rect(
                        Rect::new(rect.x, rect.bottom() - 1.0, rect.w, 1.0),
                        Color::rgba(0.20, 0.22, 0.30, 1.0),
                    );
                },
            )
            .id("list")
            .multi_select(true)
            .selected(Some(self.list_selected))
            .selected_rows(self.list_selected_rows.clone())
            .label("Example virtual list")
            .flex(FlexItem::height(132.0)),
            text("Activity log")
                .id("logs.header")
                .font_size(18.0)
                .text_color(heading),
            column(log_lines).id("log-lines").gap(4.0),
        ])
        .id("page.content")
        .gap(10.0)
        .padding(Edges::all(24.0));

        column(vec![scroll(content)
            .id("page.scroll")
            .label("Control gallery")
            .flex(FlexItem::fill())])
        .background(Color::from_rgb8(14, 14, 20))
    }
}

/// Run the template on the current native platform (Windows or X11).
pub fn run() -> Result<(), String> {
    y901::app::run_app(
        TemplateApp::default(),
        Options::new("Y901 app template", 760, 820),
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
