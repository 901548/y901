//! **复杂文本可视验收**：Arabic / Hebrew / Devanagari / Thai / emoji / CJK
//! 以及混合 bidi。
//!
//! 运行（必须显式开启 shaping）：
//! ```text
//! cargo run -p y901-shell --features shaping --example text_i18n
//! ```
//!
//! 输入框中的光标和点击落点走同一份 shaped 光标表；可以尝试点击 RTL 文本
//! 左右两侧，确认逻辑偏移与视觉位置一致。

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Color, Edges, Flex, FlexItem, UiTree};
use y901_widgets::{TextInput, TextLabel};

struct Demo;

impl Host for Demo {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: y901_ui::Command) -> bool {
        false
    }
}

fn muted() -> Color {
    Color::rgba(0.62, 0.68, 0.78, 1.0)
}

fn sample(id: &'static str, caption: &'static str, text: &'static str) -> Flex {
    Flex::row(id)
        .gap(14.0)
        .push(Box::new(
            TextLabel::new(format!("{id}.caption"), caption)
                .size(12.0)
                .color(muted())
                .flex_item(FlexItem::fixed(104.0, 24.0)),
        ))
        .push(Box::new(
            TextLabel::new(format!("{id}.text"), text)
                .size(18.0)
                .flex_item(FlexItem::fill()),
        ))
}

fn build() -> UiTree {
    let root = Flex::column("root")
        .background(Color::from_rgb8(12, 13, 18))
        .padding(Edges::all(28.0))
        .gap(14.0)
        .push(Box::new(
            TextLabel::new("title", "Y901 · Text 2.0 shaping")
                .size(24.0)
                .bold()
                .color(Color::WHITE),
        ))
        .push(Box::new(
            TextLabel::new(
                "subtitle",
                "关闭 shaping 时仍走默认 cell 路径；本示例只用于可视与交互验收。",
            )
            .size(12.0)
            .color(muted()),
        ))
        .push(Box::new(sample(
            "arabic",
            "Arabic / RTL",
            "مرحبا بالعالم — أبجد هوز",
        )))
        .push(Box::new(sample(
            "hebrew",
            "Hebrew / RTL",
            "שלום עולם — 12345",
        )))
        .push(Box::new(sample(
            "devanagari",
            "Devanagari",
            "कि हिन्दी — नमस्ते दुनिया",
        )))
        .push(Box::new(sample("thai", "Thai", "สวัสดีชาวโลก — ภาษาไทย")))
        .push(Box::new(sample("emoji", "Emoji ZWJ", "👩‍👩‍👧‍👦 🧑🏽‍💻 🏳️‍🌈")))
        .push(Box::new(sample("cjk", "CJK", "中文 · 日本語 · 한국어")))
        .push(Box::new(sample(
            "mixed",
            "Mixed bidi",
            "hello مرحبا 123 שלום world",
        )))
        .push(Box::new(
            TextLabel::new("input.caption", "RTL TextInput（点击左右两端试试）")
                .size(12.0)
                .color(muted())
                .flex_item(FlexItem::height(22.0)),
        ))
        .push(Box::new(
            TextInput::new("rtl.input")
                .label("Arabic text")
                .with_text("مرحبا بالعالم")
                .flex_item(FlexItem::height(38.0)),
        ));
    UiTree::new(Box::new(root))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(Demo),
        Box::new(build),
        Options::new("Y901 · Text 2.0 shaping", 760, 560),
    )
}
