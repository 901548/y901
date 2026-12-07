//! Dialog 的键盘与无障碍契约。
//!
//! 真实缺陷：按钮条原本只是绘制矩形，Dialog 也不是焦点停靠点。于是只含
//! “取消/确定”的模态框打开后，焦点仍停在背景触发按钮上，方向键与 Enter
//! 根本到不了对话框；ARIA 镜像里也看不到任何按钮。
//!
//! 这里锁定修复后的契约：Dialog 自己可聚焦、方向键选择按钮、Enter 提交、
//! Escape 关闭、外部点击不关闭，按钮以虚拟 button 子节点进入无障碍树。

use y901_ui::{
    Command, Flex, Key, Modifiers, MouseButton, Pos, Size, TextMetrics, TextStyle, UiEvent, UiTree,
};
use y901_widgets::{Button, Dialog};

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

fn open_dialog_tree() -> UiTree {
    let mut dialog = Dialog::new("dlg", "确认").buttons(vec![("取消", "cancel"), ("确定", "ok")]);
    dialog.set_size(360.0, 220.0);
    dialog.set_scrim(false);
    dialog.open();

    let root = Flex::column("root").push(Box::new(Button::new("trigger", "打开")));
    let mut tree = UiTree::new(Box::new(root));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    assert!(tree.set_focus(Some("trigger".to_string())).is_ok());
    let anchor = tree.rect_of("trigger").expect("trigger rect");
    assert!(tree.open_modal_popup(Box::new(dialog), anchor));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    tree
}

fn key(key: Key) -> UiEvent {
    UiEvent::Key {
        key,
        modifiers: Modifiers::default(),
    }
}

#[test]
fn dialog_takes_focus_and_exposes_modal_buttons() {
    let tree = open_dialog_tree();
    assert_eq!(tree.focus(), Some("dlg"), "模态框应自己取得焦点");

    let snapshot = tree.snapshot();
    let node = snapshot.find("dlg").expect("dialog in a11y snapshot");
    assert_eq!(node.semantics.modal, Some(true), "必须声明 aria-modal");
    assert_eq!(
        node.semantics.active_descendant.as_deref(),
        Some("dlg#button1"),
        "默认主操作应是最后一项（确定）"
    );

    let buttons: Vec<_> = node
        .children
        .iter()
        .filter(|child| child.id.starts_with("dlg#button"))
        .collect();
    assert_eq!(buttons.len(), 2, "两个按钮都应进入无障碍树");
    assert_eq!(buttons[0].role.as_str(), "button");
    assert_eq!(buttons[0].semantics.label, "取消");
    assert_eq!(buttons[0].semantics.props[0].0, "action");
    assert_eq!(buttons[1].semantics.label, "确定");
}

#[test]
fn arrow_keys_choose_button_and_enter_commits_it() {
    let mut tree = open_dialog_tree();
    assert_eq!(
        tree.popup_as_mut::<Dialog>("dlg")
            .and_then(|dialog| dialog.active_button()),
        Some(1),
        "默认选中“确定”"
    );

    assert!(tree.dispatch(&key(Key::Left)).needs_redraw());
    assert_eq!(
        tree.popup_as_mut::<Dialog>("dlg")
            .and_then(|dialog| dialog.active_button()),
        Some(0),
        "← 应移动到“取消”"
    );

    tree.dispatch(&key(Key::Enter));
    let commands = tree.drain_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            Command::App { name, .. } if name == "cancel"
        )),
        "Enter 应发出当前按钮命令，实际 {commands:?}"
    );
    assert!(!tree.has_popup(), "提交后模态浮层必须关闭");
    assert_eq!(tree.focus(), Some("trigger"), "焦点必须还给背景触发按钮");
}

#[test]
fn escape_closes_modal_without_committing_a_button() {
    let mut tree = open_dialog_tree();
    tree.dispatch(&key(Key::Escape));
    assert!(!tree.has_popup(), "Escape 应关闭模态浮层");
    assert!(tree.drain_commands().is_empty(), "Escape 不应发按钮命令");
    assert_eq!(tree.focus(), Some("trigger"));
}

#[test]
fn modal_swallows_outside_clicks_and_traps_tab() {
    let mut tree = open_dialog_tree();

    let outside = tree.dispatch(&UiEvent::MouseDown {
        pos: Pos::new(2.0, 2.0),
        button: MouseButton::Left,
        modifiers: Default::default(),
    });
    assert!(outside.is_handled(), "模态外的点击必须被吞掉");
    assert!(tree.has_popup(), "点外部不能关闭模态框");

    for _ in 0..4 {
        tree.dispatch(&key(Key::Tab));
        assert_eq!(
            tree.focus(),
            Some("dlg"),
            "只有 Dialog 一个焦点停靠点时，Tab 不能逃回背景"
        );
    }
}
