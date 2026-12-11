//! **Win32 真实输入法双文本框验收靶子**。
//!
//! 运行：
//! ```text
//! cargo run -p y901-shell --features a11y --example ime_acceptance
//! ```
//!
//! 本示例只放两个单行 `TextInput`：UIA 名称分别为“备注”和“补充备注”。
//! `scripts/win32-ime-acceptance.ps1` 用它验证 A→B 切焦时旧组合串不会落入
//! 任意文本控件 B，而不是只能验证 `NumberInput`。没有业务逻辑，Host 只保留
//! 空实现。

use y901_runtime::{Host, Options};
use y901_shell::create_runtime;
use y901_ui::{Command, Edges, Flex, FlexItem, Role, State, Theme, UiTree};
use y901_widgets::{TextInput, TextLabel};

struct ImeAcceptanceHost;

impl Host for ImeAcceptanceHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

fn build() -> UiTree {
    let theme = Theme::DARK;
    let bg = theme.style(Role::PANEL, State::Normal).bg;
    let card = theme.style(Role::PANEL, State::Hovered).bg;
    let fg = theme.style(Role::TEXT, State::Normal).fg;

    let body = Flex::column("ime-body")
        .gap(16.0)
        .padding(Edges::all(20.0))
        .background(card)
        .radius(8.0)
        .push(Box::new(
            TextLabel::new("ime-title", "Y901 IME 双文本框验收")
                .size(20.0)
                .color(fg)
                .flex_item(FlexItem::height(32.0)),
        ))
        .push(Box::new(
            TextLabel::new(
                "ime-hint",
                "A/B 都是单行 TextInput；用于真实输入法切焦与迟到事件隔离。",
            )
            .color(theme.muted_text_color())
            .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            TextInput::new("ime-b")
                .label("补充备注")
                .flex_item(FlexItem::height(36.0)),
        ))
        .push(Box::new(
            TextInput::new("ime-a")
                .label("备注")
                .flex_item(FlexItem::height(36.0)),
        ));

    UiTree::new(Box::new(
        Flex::column("root")
            .background(bg)
            .padding(Edges::all(20.0))
            .push(Box::new(body)),
    ))
}

fn main() -> Result<(), String> {
    create_runtime().run(
        Box::new(ImeAcceptanceHost),
        Box::new(build),
        Options::new("Y901 IME 双文本框验收".to_string(), 560, 260),
    )
}
