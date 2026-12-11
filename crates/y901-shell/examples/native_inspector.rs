//! Native Inspector overlay 手动验收入口。
//!
//! 运行：
//! ```text
//! cargo run -p y901-shell --example native_inspector --features devtools
//! ```
//!
//! 打开窗口后按 F12：
//! - 左侧 Inspector 不参与业务命中，点击树行只改变检查器选择；
//! - ↑/↓、PageUp/PageDown、Home/End 浏览节点；
//! - 滚轮滚动树；
//! - Esc 或 F12 关闭，画面立即恢复；
//! - 面板显示父链、焦点链、最近点击命中链、dirty、帧时间和阶段统计。
//! - 面板右上角 `Export JSON` 或 F2 生成脱敏诊断包，同时写入临时文件并复制到
//!   系统剪贴板。

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
fn main() -> Result<(), String> {
    native_inspector::run()
}

#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
mod native_inspector {
    use std::sync::Arc;

    use y901_runtime::debug::DebugProbe;
    use y901_runtime::{Host, Options};
    use y901_shell::create_runtime;
    use y901_ui::{Color, Command, Edges, Flex, FlexItem, Json, UiTree};
    use y901_widgets::{Button, Checkbox, Slider, Switch, TextInput, TextLabel};

    struct InspectorDemo {
        clicks: u32,
    }

    impl Host for InspectorDemo {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, tree: &mut UiTree, command: Command) -> bool {
            let Command::App { name, .. } = &command else {
                return false;
            };
            if name != "inspector.demo.click" {
                return false;
            }
            self.clicks = self.clicks.saturating_add(1);
            if let Some(label) = tree.node_as_mut::<TextLabel>("demo.clicks") {
                label.set_text(format!("Inspector demo clicks: {}", self.clicks));
            }
            tree.invalidate_all();
            true
        }
    }

    fn build() -> UiTree {
        let root = Flex::column("root")
            .background(Color::from_rgb8(13, 15, 20))
            .padding(Edges::all(24.0))
            .gap(12.0)
            .push(Box::new(
                TextLabel::new("demo.title", "Y901 Inspector")
                    .color(Color::rgba(0.86, 0.93, 1.0, 1.0))
                    .flex_item(FlexItem::height(30.0)),
            ))
            .push(Box::new(
                TextLabel::new(
                    "demo.subtitle",
                    "按 F12 打开；开启后业务输入由 Inspector 接管。",
                )
                .color(Color::rgba(0.62, 0.72, 0.84, 1.0))
                .flex_item(FlexItem::height(24.0)),
            ))
            .push(Box::new(
                TextLabel::new("demo.clicks", "Inspector demo clicks: 0")
                    .color(Color::rgba(0.72, 0.9, 0.78, 1.0))
                    .flex_item(FlexItem::height(26.0)),
            ))
            .push(Box::new(
                TextInput::new("demo.input")
                    .label("普通文本框（Inspector 不读取正文）")
                    .with_text("试试选中这个节点")
                    .flex_item(FlexItem::height(34.0)),
            ))
            .push(Box::new(Checkbox::new(
                "demo.checkbox",
                "启用诊断时间线",
                true,
            )))
            .push(Box::new(
                Switch::new("demo.switch", true)
                    .label("显示开发统计")
                    .flex_item(FlexItem::height(28.0)),
            ))
            .push(Box::new(Slider::new("demo.slider", 0.62).label("示例滑杆")))
            .push(Box::new(
                Button::new("demo.button", "点击计数")
                    .on_click("inspector.demo.click", Json::obj())
                    .flex_item(FlexItem::height(36.0)),
            ));
        let mut tree = UiTree::new(Box::new(root));
        tree.invalidate_all();
        tree
    }

    pub fn run() -> Result<(), String> {
        let probe = DebugProbe::new();
        probe.set_frame_stats_enabled(true);
        probe.set_action_trace_enabled(true);
        let clipboard = y901_shell::clipboard::system_clipboard();
        let sink_clipboard = Arc::clone(&clipboard);
        probe.set_diagnostic_sink(Some(Arc::new(move |bundle| {
            let json = bundle.dump();
            let path = std::env::temp_dir().join(format!(
                "y901-diagnostic-{}-{}.json",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis())
                    .unwrap_or(0)
            ));
            match std::fs::write(&path, &json) {
                Ok(()) => eprintln!("[native_inspector] 诊断包已写入 {}", path.display()),
                Err(error) => eprintln!("[native_inspector] 诊断包写入失败：{error}"),
            }
            match sink_clipboard.set_text(&json) {
                Ok(()) => eprintln!("[native_inspector] 诊断包已复制到系统剪贴板"),
                Err(error) => eprintln!("[native_inspector] 剪贴板写入失败：{error}"),
            }
        })));
        eprintln!(
            "[native_inspector] F12 打开 Inspector；F2 或 Export JSON 导出并复制诊断包；Esc/F12 关闭"
        );
        let options = Options::new("Y901 · Native Inspector", 760, 520)
            .debug_probe(probe)
            .inspector(y901_shell::debug::InspectorOptions::default());
        create_runtime().run(
            Box::new(InspectorDemo { clicks: 0 }),
            Box::new(build),
            options,
        )
    }
}
