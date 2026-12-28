//! 组件画廊：覆盖布局、表单、文本、编辑器、图表、文件树与停靠区。
//!
//! ```text
//! cargo run -p y901 --example component_gallery
//! ```
//!
//! 这是编译与手工验收入口，不执行文件系统访问，也不声称完成真实设备输入法验收。

use y901::prelude::*;
use y901::ui::{Command, Edges, Flex, FlexItem, Json};
use y901::widgets::{
    BarChart, Block, Button, ChartSeries, Checkbox, CodeEditor, ComboBox, Date, DatePicker,
    DockLayout, FileEntry, FileExplorer, Form, FormField, LineChart, ListView, MarkdownViewer,
    NumberInput, ProgressBar, RadioGroup, RichTextEditor, Slider, Span, Switch, Table, TableColumn,
    TextInput, TreeItem, TreeView,
};

struct GalleryHost {
    form: Form,
}

impl Host for GalleryHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Command::App { name, .. } = &cmd else {
            return false;
        };
        match name.as_str() {
            "gallery.form.validate" => {
                let email = tree
                    .node_as_mut::<TextInput>("gallery.form.email.input")
                    .map(|input| input.text().to_string())
                    .unwrap_or_default();
                let quantity = tree
                    .node_as_mut::<NumberInput>("gallery.form.quantity.input")
                    .map(|input| input.value())
                    .unwrap_or_default();
                let valid = self.form.validate_and_apply(tree, |validation| {
                    validation.required("gallery.form.email", &email, "Email is required.");
                    validation.ensure(
                        "gallery.form.email",
                        email.contains('@'),
                        "Include @ in the email.",
                    );
                    validation.ensure(
                        "gallery.form.quantity",
                        (1.0..=99.0).contains(&quantity),
                        "Choose 1-99.",
                    );
                });
                let status = if valid {
                    "Validation passed."
                } else {
                    match self.form.report().len() {
                        1 => "Validation failed (1 error).",
                        _ => "Validation failed (2 errors).",
                    }
                };
                if let Some(label) = tree.node_as_mut::<TextLabel>("gallery.form.status") {
                    label.set_text(status);
                }
                tree.invalidate_all();
                true
            }
            _ => false,
        }
    }
}

fn basic_controls() -> Box<dyn Widget> {
    Box::new(
        Flex::row("gallery.controls")
            .gap(12.0)
            .push(Box::new(
                Button::new("gallery.button", "Run command")
                    .on_click("gallery.command", Json::obj())
                    .flex_item(FlexItem::height(34.0)),
            ))
            .push(Box::new(
                Checkbox::new("gallery.checkbox", "Enable option", true)
                    .flex_item(FlexItem::height(34.0)),
            ))
            .push(Box::new(
                Slider::new("gallery.slider", 0.65)
                    .label("Intensity")
                    .step(0.05)
                    .flex_item(FlexItem::fixed(220.0, 34.0)),
            ))
            .push(Box::new(
                ProgressBar::new("gallery.progress", 0.72)
                    .label("Progress")
                    .flex_item(FlexItem::fixed(200.0, 34.0)),
            ))
            .push(Box::new(
                TextInput::new("gallery.input")
                    .label("Editable text")
                    .with_text("Typography and input")
                    .flex_item(FlexItem::fixed(270.0, 34.0)),
            )),
    )
}

fn forms() -> Box<dyn Widget> {
    let fields = Flex::row("gallery.form.fields")
        .gap(12.0)
        .push(Box::new(
            FormField::new("gallery.form.email")
                .label("Email")
                .required(true)
                .child(TextInput::new("gallery.form.email.input"))
                .flex_item(FlexItem::fixed(290.0, 0.0)),
        ))
        .push(Box::new(
            FormField::new("gallery.form.quantity")
                .label("Quantity")
                .child(
                    NumberInput::new("gallery.form.quantity.input", 0.0)
                        .range(0.0, 100.0)
                        .decimals(0)
                        .step(1.0),
                )
                .flex_item(FlexItem::fixed(190.0, 0.0)),
        ))
        .push(Box::new(
            FormField::new("gallery.form.category")
                .label("Category")
                .child(
                    ComboBox::new(
                        "gallery.form.category.input",
                        vec!["Build", "Render", "Accessibility"],
                    )
                    .selected(Some(0)),
                )
                .flex_item(FlexItem::fixed(240.0, 0.0)),
        ))
        .push(Box::new(
            FormField::new("gallery.form.due")
                .label("Review date")
                .child(DatePicker::new("gallery.form.due.input").value(Date::new(2026, 12, 28)))
                .flex_item(FlexItem::fixed(220.0, 0.0)),
        ));
    let preferences = Flex::row("gallery.form.preferences")
        .gap(18.0)
        .push(Box::new(
            FormField::new("gallery.form.notifications")
                .label("Notifications")
                .child(
                    Switch::new("gallery.form.notifications.input", true)
                        .flex_item(FlexItem::fixed(44.0, 24.0)),
                )
                .flex_item(FlexItem::fixed(180.0, 0.0)),
        ))
        .push(Box::new(
            FormField::new("gallery.form.plan")
                .label("Plan")
                .child(RadioGroup::new(
                    "gallery.form.plan.input",
                    vec![
                        "Community".to_string(),
                        "Team".to_string(),
                        "Enterprise".to_string(),
                    ],
                    Some(1),
                ))
                .flex_item(FlexItem::fixed(240.0, 0.0)),
        ))
        .push(Box::new(
            Flex::column("gallery.form.actions")
                .gap(8.0)
                .flex_item(FlexItem::fixed(360.0, 0.0))
                .push(Box::new(
                    Button::new("gallery.form.validate", "Validate form")
                        .on_click("gallery.form.validate", Json::obj())
                        .flex_item(FlexItem::fixed(160.0, 34.0)),
                ))
                .push(Box::new(
                    TextLabel::new(
                        "gallery.form.status",
                        "Submit to validate email and quantity.",
                    )
                    .color(Color::from_rgb8(150, 164, 190))
                    .flex_item(FlexItem::height(28.0)),
                )),
        ));
    Box::new(
        Flex::column("gallery.forms")
            .gap(10.0)
            .push(Box::new(
                TextLabel::new("gallery.forms.title", "Form controls + Form validation")
                    .color(Color::from_rgb8(200, 212, 232))
                    .flex_item(FlexItem::height(26.0)),
            ))
            .push(Box::new(fields))
            .push(Box::new(preferences)),
    )
}

fn data_views() -> Box<dyn Widget> {
    let list = Flex::column("gallery.data.list.column")
        .gap(6.0)
        .flex_item(FlexItem::fixed(310.0, 196.0))
        .push(Box::new(
            TextLabel::new("gallery.data.list.title", "Virtual ListView")
                .color(Color::from_rgb8(200, 212, 232))
                .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            ListView::from_strings(
                "gallery.data.list",
                vec![
                    "Typography contracts".to_string(),
                    "Cluster diagnostics".to_string(),
                    "Private mapping ownership".to_string(),
                    "Shaped cache identity".to_string(),
                    "IME preedit anchors".to_string(),
                ],
            )
            .label("Typography workstreams")
            .selected(Some(1))
            .flex_item(FlexItem::fill()),
        ));
    let table = Flex::column("gallery.data.table.column")
        .gap(6.0)
        .flex_item(FlexItem::fixed(430.0, 196.0))
        .push(Box::new(
            TextLabel::new("gallery.data.table.title", "Sortable Table")
                .color(Color::from_rgb8(200, 212, 232))
                .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            Table::new("gallery.data.table")
                .label("Build artifacts")
                .column(TableColumn::flex("Artifact"))
                .column(TableColumn::fixed("Size", 90.0))
                .row(vec!["y901-render".to_string(), "4.2 MB".to_string()])
                .row(vec!["y901-widgets".to_string(), "2.8 MB".to_string()])
                .row(vec!["y901-backend-win32".to_string(), "1.6 MB".to_string()])
                .row(vec!["y901-backend-x11".to_string(), "1.4 MB".to_string()])
                .flex_item(FlexItem::fill()),
        ));
    let tree = Flex::column("gallery.data.tree.column")
        .gap(6.0)
        .flex_item(FlexItem::fixed(320.0, 196.0))
        .push(Box::new(
            TextLabel::new("gallery.data.tree.title", "Workspace TreeView")
                .color(Color::from_rgb8(200, 212, 232))
                .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            TreeView::new(
                "gallery.data.tree",
                vec![TreeItem::branch(
                    "Y901",
                    vec![
                        TreeItem::branch(
                            "crates",
                            vec![
                                TreeItem::leaf("y901-render"),
                                TreeItem::leaf("y901-widgets"),
                                TreeItem::leaf("y901-ui"),
                            ],
                        ),
                        TreeItem::leaf("docs"),
                        TreeItem::leaf("examples"),
                    ],
                )],
            )
            .label("Workspace tree")
            .flex_item(FlexItem::fill()),
        ));
    Box::new(
        Flex::column("gallery.data_views")
            .gap(10.0)
            .push(Box::new(
                TextLabel::new("gallery.data_views.title", "Lists, tables, and trees")
                    .color(Color::from_rgb8(200, 212, 232))
                    .flex_item(FlexItem::height(26.0)),
            ))
            .push(Box::new(
                Flex::row("gallery.data_views.columns")
                    .gap(12.0)
                    .push(Box::new(list))
                    .push(Box::new(table))
                    .push(Box::new(tree)),
            )),
    )
}

fn editors() -> Box<dyn Widget> {
    let rich_blocks = vec![
        Block::Paragraph(vec![
            Span::styled("Bold", y901::widgets::InlineStyle::bold()),
            Span::new(" and "),
            Span::styled("italic", y901::widgets::InlineStyle::italic()),
            Span::new(" text backed by editable blocks."),
        ]),
        Block::Paragraph(vec![Span::new(
            "RichTextEditor supports grapheme-safe editing and undo/redo.",
        )]),
    ];
    Box::new(
        Flex::column("gallery.editors")
            .gap(12.0)
            .push(Box::new(
                CodeEditor::new("gallery.code")
                    .label("CodeEditor")
                    .rows(6)
                    .with_text(
                        "fn main() {\n    let message = \"Y901\";\n    println!(\"{message}\");\n}",
                    )
                    .flex_item(FlexItem::height(150.0)),
            ))
            .push(Box::new(
                RichTextEditor::from_blocks("gallery.rich", rich_blocks)
                    .label("RichTextEditor")
                    .flex_item(FlexItem::height(158.0)),
            )),
    )
}

fn charts() -> Box<dyn Widget> {
    let line = LineChart::new("gallery.line-chart")
        .label("Latency trend")
        .series(ChartSeries::new(
            "Cold",
            [42.0, 38.0, 35.0, 31.0, 29.0, 27.0],
        ))
        .series(ChartSeries::new(
            "Warm",
            [18.0, 17.0, 16.5, 16.0, 15.8, 15.5],
        ))
        .flex_item(FlexItem::fixed(520.0, 210.0));
    let bar = BarChart::new("gallery.bar-chart")
        .label("Widgets by category")
        .series(ChartSeries::new("Count", [12.0, 20.0, 8.0, 16.0, 10.0]))
        .flex_item(FlexItem::fixed(520.0, 210.0));
    Box::new(
        Flex::row("gallery.charts")
            .gap(12.0)
            .push(Box::new(line))
            .push(Box::new(bar)),
    )
}

fn dock_workspace() -> Box<dyn Widget> {
    let files = vec![FileEntry::branch(
        "Y901",
        vec![
            FileEntry::branch(
                "crates",
                vec![
                    FileEntry::branch(
                        "y901-widgets",
                        vec![
                            FileEntry::file("chart.rs"),
                            FileEntry::file("file_explorer.rs"),
                            FileEntry::file("rich_text_editor.rs"),
                        ],
                    ),
                    FileEntry::file("README.md"),
                ],
            ),
            FileEntry::file("Cargo.toml"),
        ],
    )];
    let explorer = FileExplorer::new("gallery.explorer", files)
        .label("Workspace files")
        .activate_command(Command::app("gallery.open-file", Json::obj()));
    let preview = MarkdownViewer::from_markdown(
        "gallery.markdown",
        "# MarkdownViewer\n\nRead-only **formatted** preview.\n\n- supports lists\n- fenced code blocks\n\n```rust\nlet ready = true;\n```",
    );
    let center = Flex::column("gallery.editor.center")
        .padding(Edges::all(12.0))
        .gap(8.0)
        .push(Box::new(
            TextLabel::new(
                "gallery.editor.note",
                "The center pane renders the editable RichTextEditor; side panes show FileExplorer and MarkdownViewer.",
            )
            .color(Color::from_rgb8(185, 196, 215))
            .flex_item(FlexItem::height(42.0)),
        ))
        .push(Box::new(
            RichTextEditor::from_plain_text(
                "gallery.editor.rich",
                "Select text, apply bold or italic, then use undo/redo. Code blocks in a block list remain read-only barriers.",
            )
            .label("Workspace editor")
            .flex_item(FlexItem::fill()),
        ));
    let dock = DockLayout::new("gallery.dock", Box::new(center))
        .left(Box::new(explorer), 260.0)
        .right(Box::new(preview), 300.0)
        .flex_item(FlexItem::height(390.0));
    Box::new(dock)
}

fn build() -> UiTree {
    let body = Flex::column("gallery.body")
        .padding(Edges::all(20.0))
        .gap(14.0)
        .push(Box::new(
            TextLabel::new("gallery.title", "Y901 Component Gallery — current worktree")
                .color(Color::from_rgb8(235, 241, 255))
                .flex_item(FlexItem::height(34.0)),
        ))
        .push(Box::new(
            TextLabel::new(
                "gallery.hint",
                "Scroll this page to inspect controls, form validation, data views, editors, charts, and the dock workspace.",
            )
            .color(Color::from_rgb8(150, 164, 190))
            .flex_item(FlexItem::height(26.0)),
        ))
        .push(basic_controls())
        .push(forms())
        .push(data_views())
        .push(editors())
        .push(charts())
        .push(dock_workspace());
    let scroll = ScrollView::new("gallery.scroll", Box::new(body))
        .label("Component gallery")
        .flex_item(FlexItem::fill());
    let root = Flex::column("gallery.root")
        .background(Color::from_rgb8(15, 18, 26))
        .push(Box::new(scroll));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    let options = Options::new("Y901 · Component Gallery", 1180, 820)
        .theme(Some(y901::ui::theme::Theme::DARK));
    let host = GalleryHost {
        form: Form::new()
            .field("gallery.form.email")
            .field("gallery.form.quantity"),
    };
    y901::create_runtime().run(Box::new(host), Box::new(build), options)
}
