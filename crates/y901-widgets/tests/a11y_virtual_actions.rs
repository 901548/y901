//! 读屏器对**合成节点**（列表行、树项、标签、单元格、菜单项、对话框按钮）的
//! 动作必须落到真实父控件上。虚拟节点不是 `Box<dyn Widget>`，`find_path` 找不到；
//! 这组测试钉住 `Widget::a11y_virtual_parent/event` + `UiTree::dispatch_to` 的回退。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::{Command, Flex, Json, Key, Modifiers, Size, TextMetrics, TextStyle, UiEvent, UiTree};
use y901_widgets::menu_bar::{MenuBar, MenuEntry};
use y901_widgets::tabs::Tabs;
use y901_widgets::{
    ComboBox, Dialog, ListView, Menu, RadioGroup, Table, TableColumn, TreeItem, TreeView,
};

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        20.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

fn click() -> UiEvent {
    UiEvent::Action {
        name: "click".to_string(),
        args: Json::obj(),
    }
}

fn key(key: Key) -> UiEvent {
    UiEvent::Key {
        key,
        modifiers: Modifiers::default(),
    }
}

fn node<'a>(value: &'a y901_ui::NodeInfo, id: &str) -> Option<&'a y901_ui::NodeInfo> {
    if value.id == id {
        return Some(value);
    }
    value.children.iter().find_map(|child| node(child, id))
}

fn layout(tree: &mut UiTree) {
    tree.layout(Size::new(560.0, 360.0), &Mono);
}

#[test]
fn list_row_click_selects_that_row() {
    let list = ListView::from_strings(
        "list",
        vec!["a".to_string(), "b".to_string(), "c".to_string()],
    );
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(list))));
    layout(&mut tree);

    let result = tree.dispatch_to("list#item2", &click());
    assert!(result.needs_relayout(), "虚拟行点击应改变选中并重排");
    assert_eq!(tree.focus(), Some("list"), "读屏器点击虚拟行后焦点应归列表");
    let snap = tree.snapshot();
    let list = node(&snap, "list").expect("列表");
    assert_eq!(
        list.semantics
            .state
            .get("selected")
            .and_then(|v| v.as_f64()),
        Some(2.0)
    );
}

#[test]
fn tree_item_click_selects_and_expand_action_opens_children() {
    let mut root = TreeItem::branch("root", vec![TreeItem::leaf("child")]);
    root.expanded = false;
    let tree_view = TreeView::new("tree", vec![root]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(tree_view))));
    layout(&mut tree);

    tree.dispatch_to("tree#i0", &click());
    assert_eq!(tree.focus(), Some("tree"), "读屏器点击虚拟树项后焦点应归树");
    let snap = tree.snapshot();
    let tree_view = node(&snap, "tree").expect("树");
    assert_eq!(tree_view.semantics.value, "0", "点击应收起根项选中路径 0");

    let expand = UiEvent::Action {
        name: "expand".to_string(),
        args: Json::obj(),
    };
    tree.dispatch_to("tree#i0", &expand);
    let snap = tree.snapshot();
    let tree_view = node(&snap, "tree").expect("树");
    assert_eq!(
        tree_view
            .semantics
            .props
            .iter()
            .find(|(k, _)| k == "visible_rows")
            .map(|(_, v)| v.as_str()),
        Some("2"),
        "展开虚拟项后子项应进入可见行"
    );
}

#[test]
fn tab_click_selects_the_tab() {
    let tabs = Tabs::new(
        "tabs",
        vec!["one".into(), "two".into(), "three".into()],
        Box::new(|_, _, _, _| {}),
    )
    .change_command(Command::app("tabs:changed", Json::Null));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(tabs))));
    layout(&mut tree);

    tree.dispatch_to("tabs#tab2", &click());
    assert_eq!(
        tree.focus(),
        Some("tabs"),
        "读屏器点击虚拟页签后焦点应归标签栏"
    );
    let snap = tree.snapshot();
    let tabs = node(&snap, "tabs").expect("标签栏");
    assert_eq!(tabs.semantics.value, "2");
    assert_eq!(
        tabs.semantics
            .props
            .iter()
            .find(|(k, _)| k == "selected")
            .map(|(_, v)| v.as_str()),
        Some("2")
    );
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 1, "虚拟标签点击应通知应用一次");
    let Command::App { name, args } = &commands[0] else {
        panic!("expected app command");
    };
    assert_eq!(name, "tabs:changed");
    assert_eq!(
        args.get("index").and_then(|value| value.as_f64()),
        Some(2.0)
    );

    tree.dispatch_to("tabs#tab2", &click());
    assert!(
        tree.drain_commands().is_empty(),
        "重复点击当前标签不应重复通知"
    );
}

#[test]
fn table_cell_click_selects_and_header_click_sorts() {
    let table = Table::new("table")
        .column(TableColumn::fixed("Name", 120.0))
        .column(TableColumn::fixed("Count", 100.0))
        .row(vec!["alpha".into(), "1".into()])
        .row(vec!["beta".into(), "2".into()]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    layout(&mut tree);

    tree.dispatch_to("table#r1c1", &click());
    assert_eq!(
        tree.focus(),
        Some("table"),
        "读屏器点击虚拟单元格后焦点应归表格"
    );
    let snap = tree.snapshot();
    let table = node(&snap, "table").expect("表格");
    assert_eq!(
        table
            .semantics
            .state
            .get("selected")
            .and_then(|v| v.as_f64()),
        Some(1.0)
    );
    assert_eq!(
        table
            .semantics
            .state
            .get("active_col")
            .and_then(|v| v.as_f64()),
        Some(1.0)
    );

    tree.set_focus(None).expect("清空焦点");
    tree.dispatch_to("table#hc0", &click());
    assert_eq!(
        tree.focus(),
        Some("table"),
        "焦点已先移走，读屏器点击可排序列头后仍应归表格"
    );
    let snap = tree.snapshot();
    let table = node(&snap, "table").expect("表格");
    assert_eq!(
        table
            .semantics
            .props
            .iter()
            .find(|(k, _)| k == "sort_column")
            .map(|(_, v)| v.as_str()),
        Some("0"),
        "点击列标题应按该列建立排序"
    );
}

#[test]
fn combo_popup_option_click_writes_back_and_closes() {
    let combo = ComboBox::new(
        "combo",
        vec!["red".to_string(), "green".to_string(), "blue".to_string()],
    );
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(combo))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("combo".to_string())).is_ok());
    tree.dispatch_to("combo", &key(Key::Enter));
    assert!(
        tree.snapshot_json().to_string().contains("combo-list#opt0")
            || tree
                .snapshot_json()
                .to_string()
                .contains("\"id\":\"combo-list\""),
        "Enter 应打开下拉浮层"
    );

    tree.dispatch_to("combo-list#opt1", &click());
    let snap = tree.snapshot();
    let combo = node(&snap, "combo").expect("下拉框");
    assert_eq!(combo.semantics.value, "green");
    assert!(
        snap.children.iter().all(|c| c.id != "combo-list"),
        "选中后浮层应关闭"
    );
}

#[test]
fn menu_item_click_emits_the_command_and_closes() {
    let mut menu = Menu::new("menu").items(vec![
        "Open".to_string(),
        "Save".to_string(),
        "Quit".to_string(),
    ]);
    menu.open();
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(menu))));
    layout(&mut tree);

    tree.dispatch_to("menu#item1", &click());
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 1, "菜单项点击应产生一条命令");
    let dump = format!("{:?}", commands[0]);
    assert!(dump.contains("menu.select"), "实际命令：{dump}");
    assert!(dump.contains("1"), "命令应携带菜单项下标：{dump}");
}

#[test]
fn menu_bar_title_click_opens_the_menu_popup() {
    let bar = MenuBar::new("bar")
        .menu(MenuEntry::new("File", vec!["New".into()], "file"))
        .menu(MenuEntry::new("Edit", vec!["Undo".into()], "edit"));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(bar))));
    layout(&mut tree);

    tree.dispatch_to("bar#item1", &click());
    let snapshot = tree.snapshot_json().to_string();
    assert!(
        snapshot.contains("bar.menu1"),
        "点击虚拟菜单标题应打开对应浮层：{snapshot}"
    );
}

#[test]
fn dialog_button_click_emits_action_and_closes() {
    let mut dialog = Dialog::new("dlg", "Confirm")
        .push(Box::new(y901_widgets::TextLabel::new("body", "OK?")))
        .buttons(vec![
            ("Cancel".to_string(), "cancel".to_string()),
            ("OK".to_string(), "ok".to_string()),
        ]);
    dialog.open();
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(dialog))));
    layout(&mut tree);

    tree.dispatch_to("dlg#button1", &click());
    let commands = tree.drain_commands();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, y901_ui::Command::App { name, .. } if name == "ok")),
        "虚拟按钮点击应发出 ok 命令：{commands:?}"
    );
    assert!(!tree.snapshot_json().to_string().contains("\"open\":true"));
}

#[test]
fn a11y_focus_target_resolves_virtual_ids_to_real_containers() {
    let picked = Rc::new(Cell::new(false));
    let flag = picked.clone();
    let list = ListView::from_strings("list", vec!["one".into(), "two".into()])
        .on_row_selected(move |_| flag.set(true));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(list))));
    layout(&mut tree);

    assert_eq!(
        tree.a11y_focus_target("list#item1").as_deref(),
        Some("list")
    );
    assert_eq!(tree.a11y_focus_target("list").as_deref(), Some("list"));
    assert!(tree.a11y_focus_target("nope#item1").is_none());
}

#[test]
fn virtual_rows_advertise_click_in_accesskit() {
    let list = ListView::from_strings("list", vec!["one".to_string(), "two".to_string()]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(list))));
    layout(&mut tree);
    let (update, map) = y901_a11y::to_tree_update_with_map(tree.snapshot());
    let id = map
        .accesskit_of("list#item0")
        .expect("虚拟行应有 AccessKit id");
    let row = update
        .nodes
        .iter()
        .find(|(node_id, _)| *node_id == id)
        .map(|(_, node)| node)
        .expect("虚拟行节点");
    assert!(
        row.supports_action(y901_a11y::accesskit::Action::Click),
        "读屏器必须能对虚拟行发出 Click"
    );
}

#[test]
fn radio_options_are_virtual_children_and_click_selects_by_index() {
    let radio = RadioGroup::new(
        "rg",
        vec!["小".to_string(), "中".to_string(), "大".to_string()],
        None,
    )
    .label("字号")
    .change_command(Command::app("radio:changed", Json::Null));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(radio))));
    layout(&mut tree);

    let snap = tree.snapshot();
    let group = node(&snap, "rg").expect("单选组");
    assert_eq!(group.children.len(), 3, "每个选项都必须进无障碍树");
    assert!(group.children.iter().all(|c| c.role.as_str() == "radio"));
    assert_eq!(tree.a11y_focus_target("rg#opt1").as_deref(), Some("rg"));

    tree.dispatch_to("rg#opt1", &click());
    let snap = tree.snapshot();
    let group = node(&snap, "rg").expect("单选组");
    assert_eq!(group.semantics.value, "1", "点击第 2 项应选中索引 1");
    assert_eq!(
        group.semantics.active_descendant.as_deref(),
        Some("rg#opt1"),
        "选中项必须成为单选组的活动后代，焦点代理才能播报当前选项"
    );
    let second = node(&snap, "rg#opt1").expect("第 2 个单选项");
    assert_eq!(
        second.semantics.checked,
        Some(true),
        "被点击的单选项应报告 checked=true"
    );
    assert!(
        node(&snap, "rg#opt0")
            .expect("第 1 个单选项")
            .semantics
            .checked
            != Some(true),
        "同组其它项必须保持未选中"
    );
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 1, "虚拟单选项点击应通知应用一次");
    let Command::App { name, args } = &commands[0] else {
        panic!("expected app command");
    };
    assert_eq!(name, "radio:changed");
    assert_eq!(
        args.get("index").and_then(|value| value.as_f64()),
        Some(1.0)
    );

    tree.dispatch_to("rg#opt1", &click());
    assert!(
        tree.drain_commands().is_empty(),
        "重复点击当前单选项不应重复通知"
    );

    let (update, map) = y901_a11y::to_tree_update_with_map(snap);
    let id = map.accesskit_of("rg#opt1").expect("虚拟单选项应有 id");
    let option = update
        .nodes
        .iter()
        .find(|(node_id, _)| *node_id == id)
        .map(|(_, node)| node)
        .expect("虚拟单选项节点");
    assert_eq!(
        option.role(),
        y901_a11y::accesskit::Role::RadioButton,
        "单选项必须以 RadioButton 暴露"
    );
    assert!(option.supports_action(y901_a11y::accesskit::Action::Click));
}
