//! P9 Accessibility 集成测试：从真实 `UiTree` 快照一路验证到最终
//! AccessKit `TreeUpdate` 与 ARIA 镜像，而不是只断言控件自己的语义字段。

use super::*;
use y901_a11y::accesskit::{
    Action, ActionData, ActionRequest, HasPopup, Invalid, Live, Node as AkNode, Role as AkRole,
    Toggled, TreeId, TreeUpdate,
};
use y901_a11y::{
    dispatch_action_request, to_aria_tree, to_tree_update_with_map, A11yActionOutcome, AriaNode,
    NodeIdMap,
};
use y901_ui::{
    AnnouncementPriority, Command, Flex, Json, Key, Modifiers, NodeInfo, Role, Size, TextMetrics,
    TextStyle, UiEvent, UiTree,
};

struct Metrics;

impl TextMetrics for Metrics {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        18.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

struct Mapped {
    snapshot: NodeInfo,
    update: TreeUpdate,
    map: NodeIdMap,
    aria: AriaNode,
}

fn map_tree(tree: &UiTree) -> Mapped {
    let snapshot = tree.snapshot();
    let (update, map) = to_tree_update_with_map(snapshot.clone());
    let aria = to_aria_tree(&snapshot).expect("snapshot root 必须暴露给 ARIA");
    Mapped {
        snapshot,
        update,
        map,
        aria,
    }
}

fn ak<'a>(mapped: &'a Mapped, y901_id: &str) -> &'a AkNode {
    let node_id = mapped
        .map
        .accesskit_of(y901_id)
        .unwrap_or_else(|| panic!("{y901_id} 缺少 AccessKit NodeId 映射"));
    mapped
        .update
        .nodes
        .iter()
        .find(|(candidate, _)| *candidate == node_id)
        .map(|(_, node)| node)
        .unwrap_or_else(|| panic!("{y901_id} 不在本次 TreeUpdate 中"))
}

fn aria<'a>(mapped: &'a Mapped, y901_id: &str) -> &'a AriaNode {
    fn walk<'a>(node: &'a AriaNode, target: &str) -> Option<&'a AriaNode> {
        if node.id == target {
            return Some(node);
        }
        node.children.iter().find_map(|child| walk(child, target))
    }
    walk(&mapped.aria, y901_id).unwrap_or_else(|| panic!("ARIA 镜像缺少 {y901_id}"))
}

fn assert_child_bounds(node: &AkNode, container: &AkNode) {
    let child = node.bounds().expect("子节点必须有 bounds");
    let outer = container.bounds().expect("容器必须有 bounds");
    assert!(
        child.x1 > child.x0 && child.y1 > child.y0,
        "bounds 必须非空"
    );
    assert!(
        child.x0 >= outer.x0
            && child.y0 >= outer.y0
            && child.x1 <= outer.x1
            && child.y1 <= outer.y1,
        "子节点 bounds 必须落在容器内：child={child:?} container={outer:?}"
    );
}

#[test]
fn tree_view_levels_selection_and_active_descendant_map_to_accesskit_and_aria() {
    let roots = vec![TreeItem::branch(
        "Root",
        vec![TreeItem::branch("Child", vec![TreeItem::leaf("Leaf")])],
    )];
    let mut tree = UiTree::new(Box::new(TreeView::new("t", roots).label("Files")));
    tree.layout(Size::new(260.0, 240.0), &Metrics);
    tree.set_focus(Some("t".to_string()))
        .expect("TreeView 可聚焦");
    assert!(
        tree.node_as_mut::<TreeView>("t")
            .expect("TreeView 在树中")
            .select_path(&[0, 0, 0]),
        "三层叶子路径应可选中"
    );

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("t").expect("根节点映射"),
        "焦点必须落在 TreeView 本身"
    );
    let root_snap = mapped.snapshot.find("t").expect("TreeView 快照节点");
    assert_eq!(root_snap.semantics.label, "Files");
    assert_eq!(
        root_snap.semantics.active_descendant.as_deref(),
        Some("t#i2")
    );
    let root_ak = ak(&mapped, "t");
    assert_eq!(root_ak.role(), AkRole::Tree);
    assert_eq!(
        root_ak.active_descendant(),
        Some(mapped.map.accesskit_of("t#i2").expect("选中项映射")),
        "AccessKit active descendant 必须指向当前选中树项"
    );
    assert!(root_ak.bounds().is_some());
    let root_aria = aria(&mapped, "t");
    assert_eq!(root_aria.role, "tree");
    assert_eq!(root_aria.attr("aria-label"), Some("Files"));
    assert_eq!(
        root_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("t#i2").as_str())
    );
    assert_eq!(root_aria.attr("data-y901-focused"), Some("true"));

    let cases = [
        ("t#i0", "Root", 1u32, "0", true),
        ("t#i1", "Child", 2, "1", true),
        ("t#i2", "Leaf", 3, "2", false),
    ];
    for (id, label, level, raw_level, branch) in cases {
        let snap = mapped.snapshot.find(id).expect("可见树项快照");
        assert_eq!(snap.role, Role::TREE_ITEM);
        assert_eq!(snap.semantics.label, label);
        assert_eq!(
            snap.semantics.level,
            Some(level),
            "{id} 的顶层 level 必须是 1-based"
        );
        assert!(
            snap.semantics
                .props
                .iter()
                .any(|(key, value)| key == "level" && value == raw_level),
            "{id} 必须保留 0-based 兼容 prop"
        );
        assert_eq!(
            snap.semantics.selected,
            (id == "t#i2").then_some(true),
            "只有选中叶子报告 selected；未选中项不伪造 false"
        );

        let node = ak(&mapped, id);
        assert_eq!(node.role(), AkRole::TreeItem);
        assert_eq!(node.label(), Some(label));
        let expected_level = (level - 1) as usize;
        assert_eq!(
            node.level(),
            Some(expected_level),
            "{id} 的 AccessKit level 必须从 1-based 转成 0-based"
        );
        assert_eq!(node.is_selected(), (id == "t#i2").then_some(true));
        assert_eq!(node.is_expanded(), branch.then_some(true));
        if branch {
            assert!(
                node.supports_action(Action::Collapse),
                "展开分支必须声明 Collapse"
            );
        } else {
            assert!(node.supports_action(Action::Click), "树项必须可点击选择");
        }
        assert_child_bounds(node, root_ak);

        let aria_node = aria(&mapped, id);
        assert_eq!(aria_node.role, "treeitem");
        assert_eq!(aria_node.attr("aria-label"), Some(label));
        let expected_aria_level = level.to_string();
        assert_eq!(
            aria_node.attr("aria-level"),
            Some(expected_aria_level.as_str()),
            "{id} 的 ARIA aria-level 必须保持 1-based"
        );
        assert_eq!(
            aria_node.attr("aria-selected"),
            (id == "t#i2").then_some("true")
        );
        if branch {
            assert_eq!(aria_node.attr("aria-expanded"), Some("true"));
        }
    }
}

#[test]
fn text_inputs_export_names_values_multiline_and_text_run_selection() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                TextInput::new("name").label("Name").with_text("Alice"),
            ))
            .push(Box::new(
                TextArea::new("notes")
                    .label("Notes")
                    .rows(4)
                    .with_text("line1\nline2"),
            )),
    ));
    tree.layout(Size::new(360.0, 300.0), &Metrics);
    tree.set_focus(Some("name".to_string()))
        .expect("TextInput 可聚焦");

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("name").expect("输入框映射")
    );

    let name_snap = mapped.snapshot.find("name").expect("TextInput 快照");
    assert_eq!(name_snap.role, Role::TEXT_INPUT);
    assert_eq!(name_snap.semantics.label, "Name");
    assert_eq!(name_snap.semantics.value, "Alice");
    let name = ak(&mapped, "name");
    assert_eq!(name.role(), AkRole::TextInput);
    assert_eq!(name.label(), Some("Name"));
    assert_eq!(name.value(), Some("Alice"));
    assert!(name.supports_action(Action::SetValue));
    assert!(name.supports_action(Action::Focus));
    assert!(name.bounds().is_some());
    let selection = name.text_selection().expect("TextInput 必须导出选区");
    let run = mapped
        .update
        .nodes
        .iter()
        .find(|(id, _)| *id == selection.anchor.node)
        .map(|(_, node)| node)
        .expect("TextRun 子节点");
    assert_eq!(run.role(), AkRole::TextRun);
    assert_eq!(run.value(), Some("Alice"));
    assert_eq!(
        run.character_lengths()
            .iter()
            .map(|&length| length as usize)
            .sum::<usize>(),
        5,
        "character_lengths 之和必须等于 UTF-8 字节长度"
    );
    let name_aria = aria(&mapped, "name");
    assert_eq!(name_aria.role, "textbox");
    assert_eq!(name_aria.attr("aria-label"), Some("Name"));
    assert_eq!(name_aria.text, "Alice");
    assert_eq!(name_aria.attr("aria-readonly"), Some("false"));
    assert_eq!(name_aria.attr("aria-multiline"), Some("false"));
    assert_eq!(name_aria.attr("data-y901-focused"), Some("true"));
    assert!(name_aria
        .attr("data-y901-actions")
        .is_some_and(|actions| actions.split_whitespace().any(|name| name == "set_text")));

    let notes_snap = mapped.snapshot.find("notes").expect("TextArea 快照");
    assert_eq!(notes_snap.role, Role::TEXT_INPUT);
    assert_eq!(notes_snap.semantics.label, "Notes");
    assert_eq!(notes_snap.semantics.value, "line1\nline2");
    let notes = ak(&mapped, "notes");
    assert_eq!(notes.role(), AkRole::MultilineTextInput);
    assert_eq!(notes.label(), Some("Notes"));
    assert_eq!(notes.value(), Some("line1\nline2"));
    assert!(notes.supports_action(Action::SetValue));
    assert!(notes.bounds().is_some());
    let notes_aria = aria(&mapped, "notes");
    assert_eq!(notes_aria.role, "textbox");
    assert_eq!(notes_aria.attr("aria-label"), Some("Notes"));
    assert_eq!(notes_aria.text, "line1\nline2");
    assert_eq!(notes_aria.attr("aria-multiline"), Some("true"));
    assert_eq!(notes_aria.attr("aria-readonly"), Some("false"));
    assert_eq!(notes_aria.attr("data-y901-focused"), None);
}

#[test]
fn button_and_checkbox_export_roles_states_and_primary_actions() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                Button::new("save", "Save").on_click("saved", Json::obj()),
            ))
            .push(Box::new(
                Checkbox::new("agree", "I agree", true)
                    .change_command(Command::app("agree_changed", Json::Null)),
            )),
    ));
    tree.layout(Size::new(360.0, 180.0), &Metrics);
    tree.set_focus(Some("save".to_string()))
        .expect("Button 可聚焦");

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("save").expect("按钮映射")
    );
    let save = ak(&mapped, "save");
    assert_eq!(save.role(), AkRole::Button);
    assert_eq!(save.label(), Some("Save"));
    assert!(save.supports_action(Action::Click));
    assert!(save.bounds().is_some());
    assert_eq!(mapped.map.primary_action_of("save"), Some("click"));
    let save_aria = aria(&mapped, "save");
    assert_eq!(save_aria.role, "button");
    assert_eq!(save_aria.attr("aria-label"), Some("Save"));
    assert!(save_aria
        .attr("data-y901-actions")
        .is_some_and(|actions| actions.split_whitespace().any(|name| name == "click")));
    assert_eq!(save_aria.attr("data-y901-focused"), Some("true"));

    let agree_snap = mapped.snapshot.find("agree").expect("Checkbox 快照");
    assert_eq!(agree_snap.role, Role::CHECKBOX);
    assert_eq!(agree_snap.semantics.checked, Some(true));
    let agree = ak(&mapped, "agree");
    assert_eq!(agree.role(), AkRole::CheckBox);
    assert_eq!(agree.label(), Some("I agree"));
    assert_eq!(agree.toggled(), Some(Toggled::True));
    assert!(agree.supports_action(Action::Click));
    assert!(agree.bounds().is_some());
    assert_eq!(mapped.map.primary_action_of("agree"), Some("toggle"));
    let agree_aria = aria(&mapped, "agree");
    assert_eq!(agree_aria.role, "checkbox");
    assert_eq!(agree_aria.attr("aria-label"), Some("I agree"));
    assert_eq!(agree_aria.attr("aria-checked"), Some("true"));
    assert!(agree_aria
        .attr("data-y901-actions")
        .is_some_and(|actions| actions.split_whitespace().any(|name| name == "toggle")));
    assert_eq!(agree_aria.attr("data-y901-focused"), None);
}

#[test]
fn radio_group_and_list_view_export_selection_and_active_descendant() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                RadioGroup::new(
                    "color",
                    vec!["Red".into(), "Green".into(), "Blue".into()],
                    Some(1),
                )
                .label("Color"),
            ))
            .push(Box::new(
                ListView::from_strings("files", vec!["one".into(), "two".into(), "three".into()])
                    .label("Files")
                    .row_labeler(|index| format!("file-{index}"))
                    .selected(Some(2)),
            )),
    ));
    tree.layout(Size::new(360.0, 360.0), &Metrics);
    tree.set_focus(Some("color".to_string()))
        .expect("RadioGroup 可聚焦");

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("color").expect("RadioGroup 映射")
    );
    let radio_snap = mapped.snapshot.find("color").expect("RadioGroup 快照");
    assert_eq!(radio_snap.role, Role::RADIO_GROUP);
    assert_eq!(radio_snap.semantics.label, "Color");
    assert_eq!(
        radio_snap.semantics.active_descendant.as_deref(),
        Some("color#opt1")
    );
    let radio = ak(&mapped, "color");
    assert_eq!(radio.role(), AkRole::RadioGroup);
    assert_eq!(radio.label(), Some("Color"));
    assert_eq!(
        radio.active_descendant(),
        Some(mapped.map.accesskit_of("color#opt1").expect("单选项映射"))
    );
    assert!(radio.bounds().is_some());
    let radio_aria = aria(&mapped, "color");
    assert_eq!(radio_aria.role, "radiogroup");
    assert_eq!(radio_aria.attr("aria-label"), Some("Color"));
    assert_eq!(
        radio_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("color#opt1").as_str())
    );

    for (index, label, selected) in [
        (0usize, "Red", false),
        (1, "Green", true),
        (2, "Blue", false),
    ] {
        let id = format!("color#opt{index}");
        let snap = mapped.snapshot.find(&id).expect("单选项快照");
        assert_eq!(snap.role, Role::RADIO);
        assert_eq!(snap.semantics.label, label);
        assert_eq!(snap.semantics.checked, Some(selected));
        assert_eq!(snap.semantics.selected, Some(selected));
        let option = ak(&mapped, &id);
        assert_eq!(option.role(), AkRole::RadioButton);
        assert_eq!(option.label(), Some(label));
        assert_eq!(option.toggled(), Some(Toggled::from(selected)));
        assert_eq!(option.is_selected(), Some(selected));
        assert!(option.supports_action(Action::Click));
        assert_child_bounds(option, radio);
        let option_aria = aria(&mapped, &id);
        assert_eq!(option_aria.role, "radio");
        assert_eq!(option_aria.attr("aria-label"), Some(label));
        assert_eq!(
            option_aria.attr("aria-checked"),
            Some(if selected { "true" } else { "false" })
        );
    }

    let list_snap = mapped.snapshot.find("files").expect("ListView 快照");
    assert_eq!(list_snap.role, Role::LIST);
    assert_eq!(list_snap.semantics.label, "Files");
    assert_eq!(
        list_snap.semantics.active_descendant.as_deref(),
        Some("files#item2")
    );
    let list = ak(&mapped, "files");
    assert_eq!(list.role(), AkRole::List);
    assert_eq!(list.label(), Some("Files"));
    assert_eq!(
        list.active_descendant(),
        Some(mapped.map.accesskit_of("files#item2").expect("选中行映射"))
    );
    assert!(list.bounds().is_some());
    let list_aria = aria(&mapped, "files");
    assert_eq!(list_aria.role, "list");
    assert_eq!(list_aria.attr("aria-label"), Some("Files"));
    assert_eq!(
        list_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("files#item2").as_str())
    );
    for (index, label, selected) in [(0usize, "file-0", false), (2, "file-2", true)] {
        let id = format!("files#item{index}");
        let snap = mapped.snapshot.find(&id).expect("列表项快照");
        assert_eq!(snap.role, Role::LIST_ITEM);
        assert_eq!(snap.semantics.label, label);
        assert_eq!(snap.semantics.selected, Some(selected));
        let item = ak(&mapped, &id);
        assert_eq!(item.role(), AkRole::ListItem);
        assert_eq!(item.label(), Some(label));
        assert_eq!(item.is_selected(), Some(selected));
        assert!(item.supports_action(Action::Click));
        assert_child_bounds(item, list);
        let item_aria = aria(&mapped, &id);
        assert_eq!(item_aria.role, "listitem");
        assert_eq!(item_aria.attr("aria-label"), Some(label));
        assert_eq!(
            item_aria.attr("aria-selected"),
            Some(if selected { "true" } else { "false" })
        );
    }

    tree.set_focus(Some("files".to_string()))
        .expect("ListView 可聚焦");
    let moved = map_tree(&tree);
    assert_eq!(
        moved.update.focus,
        moved.map.accesskit_of("files").expect("列表焦点映射")
    );
    assert_eq!(
        aria(&moved, "files").attr("data-y901-focused"),
        Some("true")
    );
    assert_eq!(aria(&moved, "color").attr("data-y901-focused"), None);
}

#[test]
fn select_opens_listbox_with_options_and_focus_handoff() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root").push(Box::new(
            Select::new("priority", vec!["Low", "Mid", "High"])
                .label("Priority")
                .selected(Some(1)),
        )),
    ));
    tree.layout(Size::new(400.0, 300.0), &Metrics);
    tree.set_focus(Some("priority".to_string()))
        .expect("Select 可聚焦");

    let closed = map_tree(&tree);
    let combo = ak(&closed, "priority");
    assert_eq!(combo.role(), AkRole::ComboBox);
    assert_eq!(combo.label(), Some("Priority"));
    assert_eq!(combo.value(), Some("Mid"));
    assert_eq!(combo.is_expanded(), Some(false));
    assert_eq!(combo.has_popup(), Some(HasPopup::Listbox));
    assert!(combo.supports_action(Action::Click));
    assert!(combo.supports_action(Action::Expand));
    assert!(combo.supports_action(Action::Collapse));
    assert_eq!(
        closed.update.focus,
        closed.map.accesskit_of("priority").expect("下拉框映射")
    );
    let closed_aria = aria(&closed, "priority");
    assert_eq!(closed_aria.role, "combobox");
    assert_eq!(closed_aria.attr("aria-label"), Some("Priority"));
    assert_eq!(closed_aria.attr("data-y901-value"), Some("Mid"));
    assert_eq!(closed_aria.attr("aria-expanded"), Some("false"));
    assert_eq!(closed_aria.attr("aria-haspopup"), Some("listbox"));
    assert_eq!(closed_aria.attr("data-y901-focused"), Some("true"));

    assert!(tree
        .dispatch(&UiEvent::Key {
            key: Key::Enter,
            modifiers: Modifiers::default(),
        })
        .is_handled());
    assert!(tree.has_popup(), "Enter 必须打开下拉列表弹层");
    tree.layout(Size::new(400.0, 300.0), &Metrics);
    let open = map_tree(&tree);
    assert_eq!(
        open.update.focus,
        open.map
            .accesskit_of("priority-list")
            .expect("弹层 listbox 映射"),
        "打开后焦点必须交给 listbox"
    );

    let combo_open = ak(&open, "priority");
    assert_eq!(combo_open.is_expanded(), Some(true));
    assert_eq!(combo_open.has_popup(), Some(HasPopup::Listbox));
    assert_eq!(
        combo_open.controls(),
        &[open.map.accesskit_of("priority-list").expect("弹层映射")],
        "combobox 必须通过 controls 指向真实弹层"
    );
    let open_aria = aria(&open, "priority");
    assert_eq!(open_aria.attr("aria-expanded"), Some("true"));
    assert_eq!(
        open_aria.attr("aria-controls"),
        Some(y901_a11y::aria::dom_id("priority-list").as_str())
    );

    let listbox = ak(&open, "priority-list");
    assert_eq!(listbox.role(), AkRole::ListBox);
    assert_eq!(listbox.label(), Some("Priority"));
    assert_eq!(
        listbox.active_descendant(),
        Some(
            open.map
                .accesskit_of("priority-list#opt1")
                .expect("高亮选项映射")
        )
    );
    let listbox_aria = aria(&open, "priority-list");
    assert_eq!(listbox_aria.role, "listbox");
    assert_eq!(listbox_aria.attr("aria-label"), Some("Priority"));
    assert_eq!(
        listbox_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("priority-list#opt1").as_str())
    );
    assert_eq!(listbox_aria.attr("data-y901-focused"), Some("true"));

    for (index, label, selected) in [(0usize, "Low", false), (1, "Mid", true), (2, "High", false)] {
        let id = format!("priority-list#opt{index}");
        let snap = open.snapshot.find(&id).expect("选项快照");
        assert_eq!(snap.role, Role::OPTION);
        assert_eq!(snap.semantics.label, label);
        assert_eq!(snap.semantics.selected, Some(selected));
        let option = ak(&open, &id);
        assert_eq!(option.role(), AkRole::ListBoxOption);
        assert_eq!(option.label(), Some(label));
        assert_eq!(option.is_selected(), Some(selected));
        assert!(option.supports_action(Action::Click));
        assert_child_bounds(option, listbox);
        let option_aria = aria(&open, &id);
        assert_eq!(option_aria.role, "option");
        assert_eq!(option_aria.attr("aria-label"), Some(label));
        assert_eq!(
            option_aria.attr("aria-selected"),
            Some(if selected { "true" } else { "false" })
        );
    }
}

#[test]
fn table_exports_headers_rows_cells_selection_and_active_cell() {
    let table = Table::new("tbl")
        .label("Orders")
        .column(TableColumn::fixed("Name", 120.0))
        .column(TableColumn::fixed("Amount", 90.0))
        .row(vec!["A".into(), "1".into()])
        .row(vec!["B".into(), "2".into()])
        .selected(Some(0));
    let mut tree = UiTree::new(Box::new(table));
    tree.layout(Size::new(360.0, 220.0), &Metrics);
    tree.set_focus(Some("tbl".to_string()))
        .expect("Table 可聚焦");

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("tbl").expect("表格映射")
    );
    let snap = mapped.snapshot.find("tbl").expect("Table 快照");
    assert_eq!(snap.role, Role::TABLE);
    assert_eq!(snap.semantics.label, "Orders");
    assert_eq!(snap.semantics.value, "row 0");
    assert_eq!(
        snap.semantics.active_descendant.as_deref(),
        Some("tbl#r0c0")
    );

    let table = ak(&mapped, "tbl");
    assert_eq!(table.role(), AkRole::Table);
    assert_eq!(table.label(), Some("Orders"));
    assert_eq!(table.value(), Some("row 0"));
    assert_eq!(
        table.active_descendant(),
        Some(mapped.map.accesskit_of("tbl#r0c0").expect("活动格映射"))
    );
    assert!(table.bounds().is_some());
    let table_aria = aria(&mapped, "tbl");
    assert_eq!(table_aria.role, "table");
    assert_eq!(table_aria.attr("aria-label"), Some("Orders"));
    assert_eq!(
        table_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("tbl#r0c0").as_str())
    );
    assert_eq!(table_aria.attr("data-y901-focused"), Some("true"));

    assert_eq!(
        mapped.snapshot.find("tbl#hdr").expect("表头行").role,
        Role::ROW
    );
    for (index, title) in [(0usize, "Name"), (1, "Amount")] {
        let id = format!("tbl#hc{index}");
        let header = ak(&mapped, &id);
        assert_eq!(header.role(), AkRole::ColumnHeader);
        assert_eq!(header.label(), Some(title));
        assert!(header.supports_action(Action::Click));
        assert!(header.bounds().is_some());
        let header_aria = aria(&mapped, &id);
        assert_eq!(header_aria.role, "columnheader");
        assert_eq!(header_aria.attr("aria-label"), Some(title));
        assert!(header_aria
            .attr("data-y901-actions")
            .is_some_and(|actions| actions.split_whitespace().any(|name| name == "sort_column")));
    }

    for (display, selected) in [(0usize, true), (1, false)] {
        let row_id = format!("tbl#r{display}");
        let row_snap = mapped.snapshot.find(&row_id).expect("数据行快照");
        assert_eq!(row_snap.role, Role::ROW);
        assert_eq!(row_snap.semantics.selected, Some(selected));
        let row = ak(&mapped, &row_id);
        assert_eq!(row.role(), AkRole::Row);
        assert_eq!(row.is_selected(), Some(selected));
        assert!(row.supports_action(Action::Click));
        assert_child_bounds(row, table);
        let row_aria = aria(&mapped, &row_id);
        assert_eq!(row_aria.role, "row");
        assert_eq!(
            row_aria.attr("aria-selected"),
            Some(if selected { "true" } else { "false" })
        );
    }

    for (id, label) in [
        ("tbl#r0c0", "A"),
        ("tbl#r0c1", "1"),
        ("tbl#r1c0", "B"),
        ("tbl#r1c1", "2"),
    ] {
        let cell_snap = mapped.snapshot.find(id).expect("单元格快照");
        assert_eq!(cell_snap.role, Role::CELL);
        assert_eq!(cell_snap.semantics.label, label);
        let cell = ak(&mapped, id);
        assert_eq!(cell.role(), AkRole::Cell);
        assert_eq!(cell.label(), Some(label));
        assert!(cell.supports_action(Action::Click));
        assert_child_bounds(cell, table);
        let cell_aria = aria(&mapped, id);
        assert_eq!(cell_aria.role, "cell");
        assert_eq!(cell_aria.attr("aria-label"), Some(label));
    }
}

#[test]
fn dialog_exports_modal_state_active_button_and_actions() {
    let mut dialog =
        Dialog::new("dlg", "Confirm").buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
    dialog.open();
    let mut tree = UiTree::new(Box::new(dialog));
    tree.layout(Size::new(600.0, 400.0), &Metrics);
    tree.set_focus(Some("dlg".to_string()))
        .expect("打开的 Dialog 可聚焦");

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("dlg").expect("对话框映射")
    );
    let snap = mapped.snapshot.find("dlg").expect("Dialog 快照");
    assert_eq!(snap.role.as_str(), "dialog");
    assert_eq!(snap.semantics.label, "Confirm");
    assert_eq!(snap.semantics.modal, Some(true));
    assert_eq!(
        snap.semantics.active_descendant.as_deref(),
        Some("dlg#button1")
    );

    let dialog_node = ak(&mapped, "dlg");
    assert_eq!(dialog_node.role(), AkRole::Dialog);
    assert_eq!(dialog_node.label(), Some("Confirm"));
    assert!(dialog_node.is_modal());
    assert!(dialog_node.supports_action(Action::Click));
    assert_eq!(
        dialog_node.active_descendant(),
        Some(mapped.map.accesskit_of("dlg#button1").expect("按钮映射"))
    );
    assert!(dialog_node.bounds().is_some());
    let dialog_aria = aria(&mapped, "dlg");
    assert_eq!(dialog_aria.role, "dialog");
    assert_eq!(dialog_aria.attr("aria-label"), Some("Confirm"));
    assert_eq!(dialog_aria.attr("aria-modal"), Some("true"));
    assert_eq!(
        dialog_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("dlg#button1").as_str())
    );
    assert_eq!(dialog_aria.attr("data-y901-focused"), Some("true"));

    for (index, label, action) in [(0usize, "Cancel", "cancel"), (1, "OK", "ok")] {
        let id = format!("dlg#button{index}");
        let button_snap = mapped.snapshot.find(&id).expect("对话框按钮快照");
        assert_eq!(button_snap.role, Role::BUTTON);
        assert_eq!(button_snap.semantics.label, label);
        assert!(button_snap
            .semantics
            .props
            .iter()
            .any(|(key, value)| key == "action" && value == action));
        assert_eq!(
            button_snap
                .semantics
                .state
                .get("active")
                .and_then(Json::as_bool),
            (index == 1).then_some(true)
        );
        let button = ak(&mapped, &id);
        assert_eq!(button.role(), AkRole::Button);
        assert_eq!(button.label(), Some(label));
        assert!(button.supports_action(Action::Click));
        assert_child_bounds(button, dialog_node);
        let button_aria = aria(&mapped, &id);
        assert_eq!(button_aria.role, "button");
        assert_eq!(button_aria.attr("aria-label"), Some(label));
    }
}

#[test]
fn menu_exports_items_highlight_and_actions() {
    let mut menu =
        Menu::new("menu")
            .label("Edit")
            .items(vec!["Cut".into(), "Copy".into(), "Paste".into()]);
    menu.open();
    let mut tree = UiTree::new(Box::new(menu));
    tree.layout(Size::new(300.0, 200.0), &Metrics);
    tree.set_focus(Some("menu".to_string()))
        .expect("打开的 Menu 可聚焦");

    let mapped = map_tree(&tree);
    assert_eq!(
        mapped.update.focus,
        mapped.map.accesskit_of("menu").expect("菜单映射")
    );
    let snap = mapped.snapshot.find("menu").expect("Menu 快照");
    assert_eq!(snap.role, Role::MENU);
    assert_eq!(snap.semantics.label, "Edit");
    assert_eq!(
        snap.semantics.active_descendant.as_deref(),
        Some("menu#item0")
    );
    let menu_node = ak(&mapped, "menu");
    assert_eq!(menu_node.role(), AkRole::Menu);
    assert_eq!(menu_node.label(), Some("Edit"));
    assert_eq!(
        menu_node.active_descendant(),
        Some(mapped.map.accesskit_of("menu#item0").expect("菜单项映射"))
    );
    assert!(menu_node.bounds().is_some());
    let menu_aria = aria(&mapped, "menu");
    assert_eq!(menu_aria.role, "menu");
    assert_eq!(menu_aria.attr("aria-label"), Some("Edit"));
    assert_eq!(
        menu_aria.attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("menu#item0").as_str())
    );
    assert_eq!(menu_aria.attr("data-y901-focused"), Some("true"));

    for (index, label) in [(0usize, "Cut"), (1, "Copy"), (2, "Paste")] {
        let id = format!("menu#item{index}");
        let item_snap = mapped.snapshot.find(&id).expect("菜单项快照");
        assert_eq!(item_snap.role, Role::MENU_ITEM);
        assert_eq!(item_snap.semantics.label, label);
        assert_eq!(
            item_snap
                .semantics
                .state
                .get("highlighted")
                .and_then(Json::as_bool),
            (index == 0).then_some(true)
        );
        let item = ak(&mapped, &id);
        assert_eq!(item.role(), AkRole::MenuItem);
        assert_eq!(item.label(), Some(label));
        assert!(item.supports_action(Action::Click));
        assert_child_bounds(item, menu_node);
        let item_aria = aria(&mapped, &id);
        assert_eq!(item_aria.role, "menuitem");
        assert_eq!(item_aria.attr("aria-label"), Some(label));
        assert_eq!(item_aria.attr("data-y901-actions"), Some("select"));
    }
}

#[test]
fn dynamic_updates_support_insert_remove_focus_and_stable_ids() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                TextInput::new("name").label("Name").with_text("Alice"),
            ))
            .push(Box::new(Button::new("keep", "Keep"))),
    ));
    tree.layout(Size::new(360.0, 240.0), &Metrics);
    tree.set_focus(Some("name".to_string()))
        .expect("TextInput 可聚焦");

    let first = map_tree(&tree);
    let name_id = first.map.accesskit_of("name").expect("姓名映射");
    assert_eq!(first.update.focus, name_id, "初始焦点必须落在姓名输入框");

    assert!(
        tree.add_node("root", Box::new(Button::new("added", "Added"))),
        "根容器必须接受新子节点"
    );
    tree.layout(Size::new(360.0, 240.0), &Metrics);
    let inserted = map_tree(&tree);
    assert!(
        inserted.snapshot.find("added").is_some(),
        "新增按钮必须进入快照"
    );
    assert_eq!(
        inserted.map.accesskit_of("name"),
        Some(name_id),
        "插入兄弟节点不得改变已有控件 NodeId"
    );
    assert_eq!(inserted.update.focus, name_id, "插入节点不得抢走当前焦点");

    tree.set_focus(Some("added".to_string()))
        .expect("新增按钮可聚焦");
    let focused = map_tree(&tree);
    assert_eq!(
        focused.update.focus,
        focused.map.accesskit_of("added").expect("新增按钮映射")
    );
    assert_eq!(
        aria(&focused, "added").attr("data-y901-focused"),
        Some("true")
    );
    assert_eq!(aria(&focused, "name").attr("data-y901-focused"), None);

    let removed_id = focused.map.accesskit_of("keep").expect("待删除按钮映射");
    assert!(tree.remove_node("keep"), "已存在节点必须可移除");
    tree.layout(Size::new(360.0, 240.0), &Metrics);
    let removed = map_tree(&tree);
    assert!(removed.snapshot.find("keep").is_none());
    assert_eq!(
        removed.map.accesskit_of("name"),
        Some(name_id),
        "删除节点不得改变其他节点 NodeId"
    );
    assert!(removed.map.accesskit_of("keep").is_none());
    let stale_click = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: removed_id,
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &focused.map, &stale_click),
        A11yActionOutcome::NodeGone,
        "已删除节点的旧 NodeId 动作必须返回 NodeGone"
    );

    let replacement = Flex::column("root")
        .push(Box::new(
            TextInput::new("name").label("Name").with_text("Bob"),
        ))
        .push(Box::new(Button::new("save", "Save")));
    // `replace_root` 的返回值只表示旧焦点是否在新树中恢复；这里替换前焦点在
    // 即将被移除的 `added` 上，因此允许返回 false，替换是否成功由后续快照断言。
    let _focus_restored = tree.replace_root(Box::new(replacement));
    tree.layout(Size::new(360.0, 240.0), &Metrics);
    let replaced = map_tree(&tree);
    assert_eq!(
        replaced.map.accesskit_of("name"),
        Some(name_id),
        "replace_root 后同 id 控件仍须保持 NodeId"
    );
    assert_eq!(ak(&replaced, "name").value(), Some("Bob"));
    assert_eq!(aria(&replaced, "name").text, "Bob");
    assert!(replaced.snapshot.find("added").is_none());
    assert!(replaced.snapshot.find("save").is_some());
}

#[test]
fn dynamic_value_selection_and_live_region_updates_reach_all_exits() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                TextInput::new("name").label("Name").with_text("Alice"),
            ))
            .push(Box::new(
                TextArea::new("notes")
                    .label("Notes")
                    .rows(3)
                    .with_text("draft"),
            ))
            .push(Box::new(
                ListView::from_strings("files", vec!["one".into(), "two".into(), "three".into()])
                    .label("Files")
                    .row_labeler(|index| format!("file-{index}"))
                    .selected(Some(0)),
            )),
    ));
    tree.layout(Size::new(400.0, 420.0), &Metrics);
    tree.set_focus(Some("name".to_string()))
        .expect("TextInput 可聚焦");

    let first = map_tree(&tree);
    let name_id = first.map.accesskit_of("name").expect("姓名映射");
    let set_name = ActionRequest {
        action: Action::SetValue,
        target_tree: TreeId::ROOT,
        target_node: name_id,
        data: Some(ActionData::Value("Bob".into())),
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &first.map, &set_name),
        A11yActionOutcome::Applied
    );
    let renamed = map_tree(&tree);
    assert_eq!(
        renamed
            .snapshot
            .find("name")
            .expect("姓名快照")
            .semantics
            .value,
        "Bob"
    );
    assert_eq!(ak(&renamed, "name").value(), Some("Bob"));
    assert_eq!(aria(&renamed, "name").text, "Bob");
    assert_eq!(renamed.update.focus, name_id, "改值不得移动焦点");

    let notes_id = renamed.map.accesskit_of("notes").expect("备注映射");
    let set_notes = ActionRequest {
        action: Action::SetValue,
        target_tree: TreeId::ROOT,
        target_node: notes_id,
        data: Some(ActionData::Value("line1\nline2".into())),
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &renamed.map, &set_notes),
        A11yActionOutcome::Applied
    );
    let notes_updated = map_tree(&tree);
    assert_eq!(
        notes_updated
            .snapshot
            .find("notes")
            .expect("备注快照")
            .semantics
            .value,
        "line1\nline2"
    );
    assert_eq!(ak(&notes_updated, "notes").value(), Some("line1\nline2"));
    assert_eq!(aria(&notes_updated, "notes").text, "line1\nline2");

    tree.set_focus(Some("files".to_string()))
        .expect("ListView 可聚焦");
    let focused_list = map_tree(&tree);
    let files_id = focused_list.map.accesskit_of("files").expect("列表映射");
    assert_eq!(focused_list.update.focus, files_id);
    assert_eq!(
        ak(&focused_list, "files").active_descendant(),
        Some(
            focused_list
                .map
                .accesskit_of("files#item0")
                .expect("初始选中行映射")
        )
    );

    let item2_id = focused_list
        .map
        .accesskit_of("files#item2")
        .expect("第三行映射");
    let select_item = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: item2_id,
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &focused_list.map, &select_item),
        A11yActionOutcome::Applied
    );
    let selected = map_tree(&tree);
    assert_eq!(
        selected
            .snapshot
            .find("files#item2")
            .expect("第三行快照")
            .semantics
            .selected,
        Some(true)
    );
    assert_eq!(
        selected
            .snapshot
            .find("files#item0")
            .expect("第一行快照")
            .semantics
            .selected,
        Some(false)
    );
    assert_eq!(ak(&selected, "files#item2").is_selected(), Some(true));
    assert_eq!(
        aria(&selected, "files#item2").attr("aria-selected"),
        Some("true")
    );
    assert_eq!(
        ak(&selected, "files").active_descendant(),
        Some(
            selected
                .map
                .accesskit_of("files#item2")
                .expect("选中行映射")
        )
    );

    let sequence = tree.announce("Saved", AnnouncementPriority::Polite);
    assert!(sequence > 0);
    let announced = map_tree(&tree);
    let live_snap = announced
        .snapshot
        .find("__y901_live_polite")
        .expect("公告 live 节点");
    assert_eq!(live_snap.role, Role::STATUS);
    assert_eq!(live_snap.semantics.live, y901_ui::LiveRegion::Polite);
    assert_eq!(live_snap.semantics.label, "Saved");
    let live_ak = ak(&announced, "__y901_live_polite");
    assert_eq!(live_ak.role(), AkRole::Status);
    assert_eq!(live_ak.label(), Some("Saved"));
    assert_eq!(live_ak.live(), Some(Live::Polite));
    let live_aria = aria(&announced, "__y901_live_polite");
    assert_eq!(live_aria.role, "status");
    assert_eq!(live_aria.attr("aria-live"), Some("polite"));
    assert_eq!(live_aria.attr("aria-atomic"), Some("true"));
    assert_eq!(live_aria.text, "Saved");
}

#[test]
fn accesskit_click_actions_drive_button_and_checkbox() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                Button::new("save", "Save").on_click("saved", Json::obj()),
            ))
            .push(Box::new(
                Checkbox::new("agree", "Agree", false)
                    .change_command(Command::app("agree_changed", Json::Null)),
            )),
    ));
    tree.layout(Size::new(360.0, 180.0), &Metrics);
    let mapped = map_tree(&tree);

    let click_button = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: mapped.map.accesskit_of("save").expect("按钮映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &mapped.map, &click_button),
        A11yActionOutcome::Applied
    );
    let commands = tree.drain_commands();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, Command::App { name, .. } if name == "saved")),
        "按钮 Click 必须发出配置的业务命令：{commands:?}"
    );
    assert!(tree.drain_commands().is_empty(), "一次激活只能发一条命令");

    let click_checkbox = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: mapped.map.accesskit_of("agree").expect("复选框映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &mapped.map, &click_checkbox),
        A11yActionOutcome::Applied
    );
    assert_eq!(tree.focus(), Some("agree"), "激活后焦点必须落到复选框");
    let after = map_tree(&tree);
    assert_eq!(
        after
            .snapshot
            .find("agree")
            .expect("复选框快照")
            .semantics
            .checked,
        Some(true),
        "读屏器 Click 必须切换勾选状态"
    );
    assert_eq!(ak(&after, "agree").toggled(), Some(Toggled::True));
    assert_eq!(aria(&after, "agree").attr("aria-checked"), Some("true"));
    let commands = tree.drain_commands();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, Command::App { name, .. } if name == "agree_changed")),
        "复选框变化必须发出配置命令：{commands:?}"
    );
}

#[test]
fn accesskit_click_actions_drive_radio_select_menu_and_dialog_virtual_items() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(
                RadioGroup::new(
                    "plan",
                    vec!["Free".into(), "Pro".into(), "Team".into()],
                    Some(0),
                )
                .label("Plan")
                .change_command(Command::app("plan_changed", Json::Null)),
            ))
            .push(Box::new(
                Select::new("city", vec!["Beijing", "Shanghai", "Shenzhen"])
                    .label("City")
                    .selected(Some(0))
                    .change_command(Command::app("city_changed", Json::Null)),
            )),
    ));
    tree.layout(Size::new(420.0, 360.0), &Metrics);

    let initial = map_tree(&tree);
    assert!(ak(&initial, "plan#opt2").supports_action(Action::Click));
    let click_radio = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: initial.map.accesskit_of("plan#opt2").expect("单选项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &initial.map, &click_radio),
        A11yActionOutcome::Applied
    );
    tree.layout(Size::new(420.0, 360.0), &Metrics);
    let selected_radio = map_tree(&tree);
    assert_eq!(tree.focus(), Some("plan"), "激活单选项后焦点落到单选组");
    assert_eq!(
        selected_radio
            .snapshot
            .find("plan")
            .expect("单选组快照")
            .semantics
            .active_descendant
            .as_deref(),
        Some("plan#opt2")
    );
    assert_eq!(
        ak(&selected_radio, "plan").active_descendant(),
        Some(
            selected_radio
                .map
                .accesskit_of("plan#opt2")
                .expect("新选中项映射")
        )
    );
    assert_eq!(
        selected_radio
            .snapshot
            .find("plan#opt0")
            .expect("旧选中项快照")
            .semantics
            .checked,
        Some(false)
    );
    assert_eq!(
        selected_radio
            .snapshot
            .find("plan#opt2")
            .expect("新选中项快照")
            .semantics
            .checked,
        Some(true)
    );
    assert_eq!(
        ak(&selected_radio, "plan#opt2").toggled(),
        Some(Toggled::True)
    );
    assert_eq!(
        ak(&selected_radio, "plan#opt0").toggled(),
        Some(Toggled::False)
    );
    assert_eq!(
        aria(&selected_radio, "plan#opt2").attr("aria-checked"),
        Some("true")
    );
    assert_eq!(
        aria(&selected_radio, "plan#opt0").attr("aria-checked"),
        Some("false")
    );
    let commands = tree.drain_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            Command::App { name, args }
                if name == "plan_changed"
                    && args.get("index").and_then(Json::as_f64) == Some(2.0)
        )),
        "单选项 Click 必须携带真实索引发出命令：{commands:?}"
    );

    tree.set_focus(Some("city".to_string()))
        .expect("Select 可聚焦");
    assert!(tree
        .dispatch(&UiEvent::Key {
            key: Key::Enter,
            modifiers: Modifiers::default(),
        })
        .is_handled());
    assert!(tree.has_popup(), "Enter 必须打开下拉列表弹层");
    tree.layout(Size::new(420.0, 360.0), &Metrics);
    let opened_select = map_tree(&tree);
    assert_eq!(ak(&opened_select, "city").is_expanded(), Some(true));
    assert!(ak(&opened_select, "city-list#opt2").supports_action(Action::Click));
    let click_option = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: opened_select
            .map
            .accesskit_of("city-list#opt2")
            .expect("下拉选项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &opened_select.map, &click_option),
        A11yActionOutcome::Applied
    );
    assert!(!tree.has_popup(), "选择下拉选项后弹层必须关闭");
    tree.layout(Size::new(420.0, 360.0), &Metrics);
    let selected_city = map_tree(&tree);
    assert_eq!(
        tree.focus(),
        Some("city"),
        "下拉弹层关闭后焦点必须回到 Select"
    );
    assert_eq!(
        selected_city
            .snapshot
            .find("city")
            .expect("Select 快照")
            .semantics
            .value,
        "Shenzhen"
    );
    assert_eq!(ak(&selected_city, "city").value(), Some("Shenzhen"));
    assert_eq!(ak(&selected_city, "city").is_expanded(), Some(false));
    assert_eq!(
        aria(&selected_city, "city").attr("data-y901-value"),
        Some("Shenzhen")
    );
    assert_eq!(
        aria(&selected_city, "city").attr("aria-expanded"),
        Some("false")
    );
    assert!(selected_city.snapshot.find("city-list#opt2").is_none());
    let commands = tree.drain_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            Command::App { name, args }
                if name == "city_changed"
                    && args.get("index").and_then(Json::as_f64) == Some(2.0)
        )),
        "下拉选项 Click 必须携带真实索引发出命令：{commands:?}"
    );

    let mut menu =
        Menu::new("menu")
            .label("Edit")
            .items(vec!["Cut".into(), "Copy".into(), "Paste".into()]);
    menu.open();
    let mut menu_tree = UiTree::new(Box::new(menu));
    menu_tree.layout(Size::new(300.0, 200.0), &Metrics);
    let opened_menu = map_tree(&menu_tree);
    assert!(ak(&opened_menu, "menu#item1").supports_action(Action::Click));
    let click_menu_item = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: opened_menu
            .map
            .accesskit_of("menu#item1")
            .expect("菜单项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut menu_tree, &opened_menu.map, &click_menu_item),
        A11yActionOutcome::Applied
    );
    menu_tree.layout(Size::new(300.0, 200.0), &Metrics);
    let closed_menu = map_tree(&menu_tree);
    assert!(closed_menu.snapshot.find("menu#item1").is_none());
    assert_eq!(
        closed_menu
            .snapshot
            .find("menu")
            .expect("菜单快照")
            .semantics
            .state
            .get("open")
            .and_then(Json::as_bool),
        Some(false),
        "选中菜单项后菜单必须关闭"
    );
    assert_eq!(aria(&closed_menu, "menu").attr("aria-label"), Some("Edit"));
    let commands = menu_tree.drain_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            Command::App { name, args }
                if name == "menu.select"
                    && args.get("index").and_then(Json::as_f64) == Some(1.0)
                    && args.get("label").and_then(Json::as_str) == Some("Copy")
        )),
        "菜单项 Click 必须发出携带索引与标签的命令：{commands:?}"
    );

    let mut dialog =
        Dialog::new("dlg", "Confirm").buttons(vec![("Cancel", "cancel"), ("OK", "ok")]);
    dialog.open();
    let mut dialog_tree = UiTree::new(Box::new(dialog));
    dialog_tree.layout(Size::new(600.0, 400.0), &Metrics);
    dialog_tree
        .set_focus(Some("dlg".to_string()))
        .expect("打开的 Dialog 可聚焦");
    let opened_dialog = map_tree(&dialog_tree);
    assert!(ak(&opened_dialog, "dlg#button1").supports_action(Action::Click));
    let click_dialog_button = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: opened_dialog
            .map
            .accesskit_of("dlg#button1")
            .expect("对话框按钮映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut dialog_tree, &opened_dialog.map, &click_dialog_button),
        A11yActionOutcome::Applied
    );
    dialog_tree.layout(Size::new(600.0, 400.0), &Metrics);
    let closed_dialog = map_tree(&dialog_tree);
    assert!(closed_dialog.snapshot.find("dlg#button1").is_none());
    let closed_dialog_sem = &closed_dialog
        .snapshot
        .find("dlg")
        .expect("对话框快照")
        .semantics;
    assert_eq!(
        closed_dialog_sem.state.get("open").and_then(Json::as_bool),
        Some(false),
        "点击对话框按钮后必须关闭对话框"
    );
    assert_ne!(closed_dialog_sem.modal, Some(true));
    assert_eq!(
        aria(&closed_dialog, "dlg").attr("aria-label"),
        Some("Confirm")
    );
    let commands = dialog_tree.drain_commands();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, Command::App { name, .. } if name == "ok")),
        "对话框按钮 Click 必须发出配置的业务动作：{commands:?}"
    );
}

#[test]
fn accesskit_click_and_expand_drive_tree_and_table_virtual_items() {
    let collapsed = TreeItem {
        label: "Root".into(),
        children: vec![TreeItem::leaf("Child")],
        expanded: false,
    };
    let tree_view = TreeView::new("tree", vec![collapsed]).label("Tree");
    let table = Table::new("tbl")
        .label("Grid")
        .column(TableColumn::fixed("A", 100.0))
        .column(TableColumn::fixed("B", 100.0))
        .row(vec!["a0".into(), "b0".into()])
        .row(vec!["a1".into(), "b1".into()])
        .selected(Some(0));
    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(tree_view))
            .push(Box::new(table)),
    ));
    tree.layout(Size::new(360.0, 360.0), &Metrics);

    let first = map_tree(&tree);
    let expand = ActionRequest {
        action: Action::Expand,
        target_tree: TreeId::ROOT,
        target_node: first.map.accesskit_of("tree#i0").expect("树根项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &first.map, &expand),
        A11yActionOutcome::Applied
    );
    tree.layout(Size::new(360.0, 360.0), &Metrics);
    let expanded = map_tree(&tree);
    assert_eq!(
        expanded
            .snapshot
            .find("tree#i1")
            .expect("展开后的子项")
            .semantics
            .label,
        "Child"
    );
    assert_eq!(ak(&expanded, "tree#i1").level(), Some(1));
    assert_eq!(aria(&expanded, "tree#i1").attr("aria-level"), Some("2"));

    let click_child = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: expanded.map.accesskit_of("tree#i1").expect("子项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &expanded.map, &click_child),
        A11yActionOutcome::Applied
    );
    let selected_child = map_tree(&tree);
    assert_eq!(
        tree.node_as_mut::<TreeView>("tree")
            .expect("TreeView 在树中")
            .selected(),
        Some(&vec![0, 0]),
        "虚拟树项 Click 必须选中对应路径"
    );
    assert_eq!(
        selected_child
            .snapshot
            .find("tree#i1")
            .expect("子项快照")
            .semantics
            .selected,
        Some(true)
    );
    assert_eq!(
        selected_child.map.accesskit_of("tree#i1"),
        expanded.map.accesskit_of("tree#i1"),
        "虚拟项 NodeId 必须跨帧稳定"
    );
    assert_eq!(
        ak(&selected_child, "tree").active_descendant(),
        Some(
            selected_child
                .map
                .accesskit_of("tree#i1")
                .expect("子项映射")
        )
    );

    let click_cell = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: selected_child
            .map
            .accesskit_of("tbl#r1c1")
            .expect("单元格映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &selected_child.map, &click_cell),
        A11yActionOutcome::Applied
    );
    tree.layout(Size::new(360.0, 360.0), &Metrics);
    let selected_cell = map_tree(&tree);
    assert_eq!(
        selected_cell
            .snapshot
            .find("tbl")
            .expect("表格快照")
            .semantics
            .active_descendant
            .as_deref(),
        Some("tbl#r1c1")
    );
    assert_eq!(
        selected_cell
            .snapshot
            .find("tbl#r1")
            .expect("第二行快照")
            .semantics
            .selected,
        Some(true)
    );
    assert_eq!(
        selected_cell
            .snapshot
            .find("tbl#r0")
            .expect("第一行快照")
            .semantics
            .selected,
        Some(false)
    );
    assert_eq!(
        ak(&selected_cell, "tbl").active_descendant(),
        Some(
            selected_cell
                .map
                .accesskit_of("tbl#r1c1")
                .expect("活动格映射")
        )
    );
    assert_eq!(
        aria(&selected_cell, "tbl").attr("aria-activedescendant"),
        Some(y901_a11y::aria::dom_id("tbl#r1c1").as_str())
    );

    let collapse = ActionRequest {
        action: Action::Collapse,
        target_tree: TreeId::ROOT,
        target_node: selected_cell
            .map
            .accesskit_of("tree#i0")
            .expect("树根项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &selected_cell.map, &collapse),
        A11yActionOutcome::Applied
    );
    assert_eq!(
        tree.node_as_mut::<TreeView>("tree")
            .expect("TreeView 在树中")
            .visible_len(),
        1
    );
    let stale_click = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: expanded.map.accesskit_of("tree#i1").expect("旧子项映射"),
        data: None,
    };
    assert_eq!(
        dispatch_action_request(&mut tree, &expanded.map, &stale_click),
        A11yActionOutcome::NodeGone,
        "折叠后不可见的虚拟节点动作必须 fail closed"
    );
}

#[test]
fn table_editing_cell_maps_invalid_state_and_error_description() {
    let mut table = Table::new("tbl")
        .label("Orders")
        .column(TableColumn::fixed("Name", 140.0))
        .column(TableColumn::fixed("Value", 140.0))
        .editable(true)
        .cell_validator(|value| {
            if value == "bad" {
                Err("必须填写".to_string())
            } else {
                Ok(())
            }
        });
    table = table.row(vec!["a".into(), "".into()]);
    let mut tree = UiTree::new(Box::new(table));
    tree.layout(Size::new(360.0, 220.0), &Metrics);
    tree.set_focus(Some("tbl".to_string()))
        .expect("Table 可聚焦");
    assert!(
        tree.node_as_mut::<Table>("tbl")
            .expect("Table 在树中")
            .begin_cell_edit(0, 1),
        "第二列单元格应可进入编辑态"
    );

    let clean = map_tree(&tree);
    let clean_cell = clean.snapshot.find("tbl#r0c1").expect("无错误编辑格快照");
    assert_eq!(clean_cell.semantics.invalid, Some(false));
    assert!(clean_cell.semantics.description.is_empty());
    assert_eq!(
        ak(&clean, "tbl#r0c1").invalid(),
        None,
        "没有校验错误时不得向平台声明 invalid"
    );
    assert_eq!(aria(&clean, "tbl#r0c1").attr("aria-invalid"), None);
    assert_eq!(aria(&clean, "tbl#r0c1").attr("aria-description"), None);
    assert_eq!(
        ak(&clean, "tbl").active_descendant(),
        Some(clean.map.accesskit_of("tbl#r0c1").expect("编辑格映射"))
    );

    {
        let table = tree.node_as_mut::<Table>("tbl").expect("Table 在树中");
        assert!(table.set_editing_text("bad"));
        assert!(
            !table.commit_cell_edit(),
            "校验失败必须拒绝提交并保持编辑态"
        );
        assert_eq!(table.edit_error(), Some("必须填写"));
    }

    let invalid = map_tree(&tree);
    let cell = invalid
        .snapshot
        .find("tbl#r0c1")
        .expect("校验失败编辑格快照");
    assert_eq!(cell.semantics.invalid, Some(true));
    assert_eq!(cell.semantics.description, "必须填写");
    assert_eq!(
        cell.semantics.state.get("editing").and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(
        cell.semantics.state.get("invalid").and_then(Json::as_bool),
        Some(true)
    );
    assert!(cell
        .semantics
        .props
        .iter()
        .any(|(key, value)| key == "error" && value == "必须填写"));

    let cell_ak = ak(&invalid, "tbl#r0c1");
    assert_eq!(cell_ak.role(), AkRole::Cell);
    assert_eq!(cell_ak.label(), Some("bad"));
    assert_eq!(cell_ak.value(), Some("bad"));
    assert_eq!(cell_ak.invalid(), Some(Invalid::True));
    assert_eq!(cell_ak.description(), Some("必须填写"));
    let cell_aria = aria(&invalid, "tbl#r0c1");
    assert_eq!(cell_aria.role, "cell");
    assert_eq!(cell_aria.attr("aria-invalid"), Some("true"));
    assert_eq!(cell_aria.attr("aria-description"), Some("必须填写"));

    let table_ak = ak(&invalid, "tbl");
    assert!(
        table_ak.description().is_some_and(|text| {
            text.contains("第 1 行") && text.contains("第 2 列") && text.contains("必须填写")
        }),
        "表格根描述必须继续报告活动单元格位置与校验错误"
    );
    let table_aria = aria(&invalid, "tbl");
    assert!(table_aria
        .attr("aria-description")
        .is_some_and(|text| text.contains("必须填写")));
}
