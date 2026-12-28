//! 原生开发者工具入口：DebugProbe、Inspector overlay、RenderStats、action trace
//! 与运行时主题切换。
//!
//! 原生构建需启用 `devtools` feature：
//!
//! ```text
//! cargo run -p y901 --example developer_tools --features devtools
//! ```
//!
//! 未启用时仍可编译，但运行会返回明确的 feature 提示。

#[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
mod native {
    use y901::prelude::*;
    use y901::runtime::debug::DebugProbe;
    use y901::runtime::inspector::InspectorOptions;
    use y901::ui::{Command, Edges, Flex, FlexItem, Json};
    use y901::widgets::{BarChart, ChartSeries, TextArea};

    struct ToolsHost {
        dark: bool,
        theme_request: Option<y901::ui::theme::Theme>,
    }

    impl Host for ToolsHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn take_theme_request(&mut self) -> Option<y901::ui::theme::Theme> {
            self.theme_request.take()
        }

        fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
            let Command::App { name, .. } = &cmd else {
                return false;
            };
            match name.as_str() {
                "tools.theme.toggle" => {
                    self.dark = !self.dark;
                    self.theme_request = Some(if self.dark {
                        y901::ui::theme::Theme::DARK
                    } else {
                        y901::ui::theme::Theme::LIGHT
                    });
                    if let Some(label) = tree.node_as_mut::<TextLabel>("tools.status") {
                        label.set_text(if self.dark {
                            "Theme request: Dark · press F12 for Inspector, F2 to export"
                        } else {
                            "Theme request: Light · press F12 for Inspector, F2 to export"
                        });
                    }
                    tree.invalidate_all();
                    true
                }
                "tools.log" => {
                    if let Some(label) = tree.node_as_mut::<TextLabel>("tools.status") {
                        label.set_text("Command received by Host; action trace should record it.");
                    }
                    tree.invalidate_all();
                    true
                }
                _ => false,
            }
        }
    }

    fn build() -> UiTree {
        let root = Flex::column("tools.root")
            .background(Color::from_rgb8(14, 17, 24))
            .padding(Edges::all(24.0))
            .gap(12.0)
            .push(Box::new(
                TextLabel::new(
                    "tools.title",
                    "Y901 Developer Tools · DebugProbe + Inspector",
                )
                .color(Color::from_rgb8(235, 241, 255))
                .flex_item(FlexItem::height(34.0)),
            ))
            .push(Box::new(
                TextLabel::new(
                    "tools.status",
                    "Press F12 for Inspector, F2 to export · toggle theme or emit a traced command",
                )
                .color(Color::from_rgb8(155, 171, 198))
                .flex_item(FlexItem::height(28.0)),
            ))
            .push(Box::new(
                Flex::row("tools.actions")
                    .gap(12.0)
                    .push(Box::new(
                        Button::new("tools.theme.button", "Toggle theme")
                            .on_click("tools.theme.toggle", Json::obj())
                            .flex_item(FlexItem::height(36.0)),
                    ))
                    .push(Box::new(
                        Button::new("tools.command.button", "Emit command")
                            .on_click("tools.log", Json::obj())
                            .flex_item(FlexItem::height(36.0)),
                    )),
            ))
            .push(Box::new(
                TextArea::new("tools.notes")
                    .label("Developer notes")
                    .rows(6)
                    .with_text("The Inspector reads a desynchronized read-only snapshot at frame boundaries.\nText content is redacted in exported diagnostic bundles.")
                    .flex_item(FlexItem::height(150.0)),
            ))
            .push(Box::new(
                BarChart::new("tools.chart")
                    .label("Frame distribution sample")
                    .series(ChartSeries::new("Frames", [12.0, 18.0, 9.0, 21.0, 15.0]))
                    .flex_item(FlexItem::height(220.0)),
            ));
        UiTree::new(Box::new(root))
    }

    pub fn run() -> Result<(), String> {
        let probe = DebugProbe::new();
        probe.set_frame_stats_enabled(true);
        probe.set_action_trace_enabled(true);
        probe.set_diagnostic_sink(Some(std::sync::Arc::new(|bundle: Json| {
            eprintln!(
                "[developer_tools] exported diagnostic bundle: {} bytes",
                bundle.dump().len()
            );
        })));
        let options = Options::new("Y901 · Developer Tools", 940, 660)
            .theme(Some(y901::ui::theme::Theme::DARK))
            .debug_probe(probe)
            .inspector(
                InspectorOptions::new()
                    .panel_width(480.0)
                    .slow_frame_us(16_700)
                    .recent_actions(12),
            );
        y901::create_runtime().run(
            Box::new(ToolsHost {
                dark: true,
                theme_request: None,
            }),
            Box::new(build),
            options,
        )
    }
}

#[cfg(not(all(feature = "devtools", not(target_arch = "wasm32"))))]
fn main() -> Result<(), String> {
    Err(
        "developer_tools requires a native target and `--features devtools` (which enables desktop-debug)"
            .to_string(),
    )
}

#[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
fn main() -> Result<(), String> {
    native::run()
}
