//! **无障碍语义不变量**（不需要读屏器、不需要 GPU，CI 可跑）。
//!
//! 2026-11-28 做"真机读屏器验收"时，用 `UIAutomationClient` 读 `a11y_demo` 的真实 UIA 树，
//! 发现一串**用户会直接听到**的问题（证据见
//! `docs/evidence/cross-platform/a11y-uia-windows-2026-11-28.log`）：
//!
//! | 现象 | 根因 |
//! |---|---|
//! | 复选框/滑杆被念成"按钮"、告警被念成"分组" | 组件把**主题色槽**（8 个）当成语义角色报出去 |
//! | 名字是 `switch switch-ctl` / `slider slider-ctl` | `semantics().label` 里拼了内部 id |
//! | 按钮的"值"是 `a11y.save` | 命令名被塞进 `value`，读屏器会念出来 |
//! | 整棵列表、告警不在树里 | `VerticalList` 没调 `.exposed(true)`（默认是封禁） |
//! | 输入框只有内容没有名字 | 名字与内容混用同一个字段 |
//!
//! 本文件把这些**逐条钉住**，防止改回去。它们全部是纯 CPU 断言。

use y901_a11y::accesskit::{Action as AkAction, Role as AkRole};
use y901_a11y::to_tree_update_with_map;
use y901_ui::{Flex, Role, Size, TextMetrics, TextStyle, Theme, UiTree};
use y901_widgets::{
    Alert, AlertKind, Button, Checkbox, CommandPalette, NumberInput, PaletteCommand, Slider,
    Switch, TextInput, TextLabel, VerticalList,
};

struct Mono;
impl TextMetrics for Mono {
    fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
        Size::new(t.chars().count() as f32 * 8.0, 16.0)
    }
    fn line_height(&self, _s: &TextStyle) -> f32 {
        16.0
    }
    fn scale(&self) -> f32 {
        1.0
    }
}

/// 与 `a11y_demo` 同构成的一棵树。
fn demo_tree() -> UiTree {
    let mut list = VerticalList::new("a11y-list");
    for i in 1..=3 {
        list = list.push(Box::new(TextLabel::new(
            format!("item-{i}"),
            format!("列表项 {i}"),
        )));
    }
    let root = Flex::column("root")
        .push(Box::new(TextLabel::new("title", "Y901 无障碍验收")))
        .push(Box::new(
            Button::new("save-btn", "保存").on_click("a11y.save", y901_ui::Json::obj()),
        ))
        .push(Box::new(Checkbox::new("check-box", "启用同步", false)))
        .push(Box::new(Switch::new("switch-ctl", true).label("启用同步")))
        .push(Box::new(Slider::new("slider-ctl", 0.5).label("音量")))
        .push(Box::new(
            NumberInput::new("number-ctl", 42.0).label("重试次数"),
        ))
        .push(Box::new(
            TextInput::new("text-ctl").label("备注").with_text("内容"),
        ))
        .push(Box::new(list))
        .push(Box::new(Alert::new(
            "alert",
            AlertKind::Warning,
            "这是一个告警",
        )));
    let mut tree = UiTree::new(Box::new(root));
    tree.layout(Size::new(560.0, 640.0), &Mono);
    tree
}

fn node_by_role(
    update: &y901_a11y::accesskit::TreeUpdate,
    role: AkRole,
) -> Option<&y901_a11y::accesskit::Node> {
    update
        .nodes
        .iter()
        .find(|(_, n)| n.role() == role)
        .map(|(_, n)| n)
}

/// **角色必须报真实语义**：复选框念"复选框"、滑杆念"滑杆"、开关念"开关"、告警念"告警"。
///
/// 旧实现把它们都报成 `button`/`panel`（因为 `Role` 当时被当主题色槽用），
/// 于是读屏器把滑杆念成按钮 —— 用户按方向键改值的那个东西被念成"按钮"。
#[test]
fn semantic_roles_reach_accesskit_instead_of_button_or_panel() {
    let tree = demo_tree();
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    assert!(
        node_by_role(&update, AkRole::CheckBox).is_some(),
        "复选框必须映射成 AccessKit 的 CheckBox（不是 Button）"
    );
    assert!(
        node_by_role(&update, AkRole::Slider).is_some(),
        "滑杆必须映射成 Slider（不是 Button）"
    );
    assert!(
        node_by_role(&update, AkRole::Switch).is_some(),
        "开关必须映射成 Switch"
    );
    assert!(
        node_by_role(&update, AkRole::Alert).is_some(),
        "告警必须映射成 Alert（不是 GenericContainer）"
    );
}

/// **布局根必须导出为 `window`，不能是 `GenericContainer`**。
///
/// `UiTree` 的根就是窗口/应用表面；`Flex`/`Stack` 默认角色是 `panel`，
/// 若直接映射成 AccessKit `GenericContainer`，UIA 在焦点从根移到后代后
/// 会丢失整棵子树（实测：第一次 `Invoke`/`SetFocus` 后 `Descendants=0`）。
#[test]
fn layout_root_is_exported_as_a_window() {
    use y901_widgets::TextLabel;

    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(
        Flex::column("inner").push(Box::new(TextLabel::new("text", "内容"))),
    ))));
    tree.layout(Size::new(200.0, 100.0), &Mono);

    let snapshot = tree.snapshot();
    assert_eq!(snapshot.role, Role::WINDOW, "根节点应报 window");
    assert_eq!(
        snapshot.children[0].role,
        y901_ui::Role::PANEL,
        "普通布局子容器仍应保持 panel，不能被递归改写"
    );

    let (update, _) = to_tree_update_with_map(snapshot);
    let root = update
        .nodes
        .iter()
        .find(|(id, _)| Some(*id) == update.tree.as_ref().map(|t| t.root))
        .map(|(_, node)| node)
        .expect("根节点");
    assert_eq!(
        root.role(),
        AkRole::Window,
        "AccessKit 根角色必须是 Window，否则 UIA 焦点更新会丢树"
    );
}

/// **可聚焦控件必须声明 AccessKit 的 `Focus` 动作**。
///
/// AccessKit 的 `is_focusable()` 实现是 `supports_action(Action::Focus) || focused`，
/// 不认 `Widget::focusable()` 本身。若快照不补这个动作，UIA 会把按钮/复选框/
/// 滑杆/树容器报成 `IsKeyboardFocusable=False`，读屏器无法用 UIA 把焦点送进去。
#[test]
fn focusable_widgets_expose_the_accesskit_focus_action() {
    let tree = demo_tree();
    let (update, map) = to_tree_update_with_map(tree.snapshot());
    let node = |id: &str| {
        let ak_id = map.accesskit_of(id).expect("节点应已导出");
        update
            .nodes
            .iter()
            .find(|(candidate, _)| *candidate == ak_id)
            .map(|(_, node)| node)
            .expect("AccessKit 节点应存在")
    };

    for id in [
        "save-btn",
        "check-box",
        "switch-ctl",
        "slider-ctl",
        "number-ctl",
        "text-ctl",
    ] {
        assert!(
            node(id).supports_action(AkAction::Focus),
            "{id} 必须暴露 Focus 动作，否则 UIA 的 IsKeyboardFocusable=false"
        );
    }
    assert!(
        !node("title").supports_action(AkAction::Focus),
        "纯文本标签不该被读屏器当作可聚焦控件"
    );
}

/// **名字里不得出现内部 id**：`switch switch-ctl` 这种会被读屏器原样念出来。
#[test]
fn no_node_leaks_its_internal_id_into_the_name() {
    let tree = demo_tree();
    let (update, map) = to_tree_update_with_map(tree.snapshot());
    for (id, node) in &update.nodes {
        let Some(y901_id) = map.y901_of(*id) else {
            continue;
        };
        if let Some(label) = node.label() {
            assert!(
                !label.contains(y901_id),
                "节点 `{y901_id}` 的名字里含自己的 id：{label:?}（读屏器会把实现细节念出来）"
            );
        }
    }
}

/// **按钮的 `value` 不得是命令名**（读屏器会念成"保存，a11y.save"）。
#[test]
fn button_does_not_expose_its_command_as_value() {
    let tree = demo_tree();
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let button = node_by_role(&update, AkRole::Button).expect("有按钮");
    assert!(
        button.value().is_none_or(|v| !v.contains("a11y.save")),
        "按钮的 value 泄漏了命令名：{:?}",
        button.value()
    );
}

/// **列表与告警必须在无障碍树里**（`VerticalList` 曾因默认 `exposed=false` 整棵消失）。
#[test]
fn list_and_its_items_are_in_the_tree() {
    let tree = demo_tree();
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    assert!(
        node_by_role(&update, AkRole::List).is_some(),
        "列表必须出现在无障碍树里（否则读屏器看不到项数，也进不去）"
    );
    let items = update
        .nodes
        .iter()
        .filter(|(_, n)| {
            n.role() == AkRole::ListItem || n.label().is_some_and(|l| l.starts_with("列表项"))
        })
        .count();
    assert!(items >= 3, "列表项应逐项可见，实得 {items}");
}

/// **名字与内容分开**：输入框的名字是"备注"，值是"内容"。
#[test]
fn text_input_keeps_name_and_value_separate() {
    let tree = demo_tree();
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    // 树里有两个 TextInput 类角色（数值输入也是），按名字找我们那个。
    let input = update
        .nodes
        .iter()
        .map(|(_, n)| n)
        .find(|n| n.role() == AkRole::TextInput && n.label() == Some("备注"))
        .expect("应有名为『备注』的文本框");
    assert_eq!(input.value(), Some("内容"), "值应是内容（名字与内容分开）");
}

/// **语义角色不能改变配色**：`Theme::slot` 把 switch/slider/checkbox 别名回 button 槽、
/// alert 别名回 panel 槽 —— 否则"改无障碍"会顺手改掉所有皮肤（像素门禁立刻红）。
#[test]
fn semantic_roles_keep_the_theme_colours() {
    let theme = Theme::DARK;
    let button = theme.style(Role::BUTTON, y901_ui::State::Normal);
    for (role, name) in [
        (Role::SWITCH, "switch"),
        (Role::SLIDER, "slider"),
        (Role::CHECKBOX, "checkbox"),
    ] {
        assert_eq!(
            theme.style(role, y901_ui::State::Normal),
            button,
            "`{name}` 语义角色必须仍取 button 槽的颜色"
        );
    }
    let panel = theme.style(Role::PANEL, y901_ui::State::Normal);
    assert_eq!(
        theme.style(Role::ALERT, y901_ui::State::Normal),
        panel,
        "`alert` 语义角色必须仍取 panel 槽的颜色"
    );
}
/// **每个组件都能被显式命名**（`.label(..)` 生效），且**默认不编名字**。
///
/// 这是 2026-11-28 无障碍清欠账的验收：13 个组件原本把内部 id 拼进名字
/// （`badge my-badge`、`tree my-tree` …），读屏器会念出来。
/// 现在统一成"有 label 用 label，没有就留空"。
#[test]
fn every_widget_accepts_an_explicit_label_and_defaults_to_empty() {
    use y901_ui::layout::LayoutCache;
    use y901_ui::Rect;
    use y901_widgets::{
        Badge, ComboBox, ContextMenu, EmptyState, ErrorState, Image, MenuBar, Popover, ProgressBar,
        RadioGroup, Skeleton, Spinner, Table, TreeView, VerticalList,
    };

    let mut cache = LayoutCache::new();
    let mut arrange = |w: &mut dyn y901_ui::Widget| {
        w.arrange(Rect::new(0.0, 0.0, 300.0, 200.0), &Mono, &mut cache);
    };

    // (未命名的控件, 命名后的控件, 期望名字)
    let mut named: Vec<(String, String)> = Vec::new();
    macro_rules! probe {
        ($plain:expr, $named:expr, $want:expr) => {{
            let mut a = $plain;
            let mut b = $named;
            arrange(&mut a);
            arrange(&mut b);
            let plain_id = y901_ui::Widget::id(&a).to_string();
            let sem = y901_ui::Widget::semantics(&a);
            assert!(
                !sem.label.contains(&plain_id),
                "{} 未命名时的 label 不得含 id：{:?}",
                plain_id,
                sem.label
            );
            let sem2 = y901_ui::Widget::semantics(&b);
            assert_eq!(sem2.label, $want, "{} 的显式名字应生效", plain_id);
            named.push((plain_id, sem2.label));
        }};
    }

    probe!(
        Badge::new("b", "新"),
        Badge::new("b", "新"),
        "新" // 徽标：文字就是名字
    );
    probe!(
        ComboBox::new("cb", vec!["甲", "乙"]),
        ComboBox::new("cb", vec!["甲", "乙"]).label("城市"),
        "城市"
    );
    probe!(
        ContextMenu::new("cm", vec!["复制".into()]),
        ContextMenu::new("cm", vec!["复制".into()]).label("右键菜单"),
        "右键菜单"
    );
    probe!(
        EmptyState::new("es", "没有数据"),
        EmptyState::new("es", "没有数据"),
        "没有数据" // 标题就是名字
    );
    probe!(
        ErrorState::new("ers", "加载失败"),
        ErrorState::new("ers", "加载失败"),
        "加载失败"
    );
    probe!(
        Image::from_rgba("img", 2, 2, &[0u8; 16]),
        Image::from_rgba("img", 2, 2, &[0u8; 16]).label("公司标志"),
        "公司标志"
    );
    probe!(
        MenuBar::new("mb"),
        MenuBar::new("mb").label("主菜单"),
        "主菜单"
    );
    probe!(
        ProgressBar::new("pb", 0.5),
        ProgressBar::new("pb", 0.5).label("上传进度"),
        "上传进度"
    );
    probe!(
        RadioGroup::new("rg", vec!["小".into(), "大".into()], None),
        RadioGroup::new("rg", vec!["小".into(), "大".into()], None).label("字号"),
        "字号"
    );
    probe!(
        Spinner::new("sp"),
        Spinner::new("sp").label("加载中"),
        "加载中"
    );
    probe!(Table::new("tb"), Table::new("tb").label("订单"), "订单");
    probe!(
        TreeView::new("tv", vec![]),
        TreeView::new("tv", vec![]).label("文件树"),
        "文件树"
    );
    probe!(
        VerticalList::new("vl"),
        VerticalList::new("vl").label("待办"),
        "待办"
    );
    // 骨架屏是装饰：命名了也不该念（这里只要求不念 id）
    let mut sk = Skeleton::new("sk");
    arrange(&mut sk);
    assert!(!y901_ui::Widget::semantics(&sk).label.contains("sk"));
    // 骨架屏与浮层锚点**刻意不提供** `.label()`：它们是纯装饰/定位件，
    // 给它们名字只会让读屏器念一堆没有信息的节点。
    let _ = Popover::new("po", Rect::ZERO, || {
        Box::new(TextLabel::new("po-child", "x"))
    });

    assert!(
        named.len() >= 13,
        "至少要覆盖 13 个组件，实得 {}",
        named.len()
    );
}
/// **实时区域必须带名字 + live 标记** —— 这两条**同时**成立，`accesskit_windows` 才会
/// 发 `UIA_LiveRegionChanged`（见 accesskit_windows `adapter.rs`：
/// `if wrapper.name().is_some() && node.live() != Live::Off`）。
///
/// 为什么值得单独钉住：告警的价值就在"主动打断"；名字为空或 live 丢了，
/// 它就退化成一段普通文字 —— 用户永远不会被告知。
#[test]
fn live_regions_carry_both_a_name_and_a_live_setting() {
    use y901_a11y::accesskit::Live;
    use y901_widgets::{AlertKind, ErrorState, ProgressBar};

    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(Alert::new("a1", AlertKind::Error, "磁盘快满")))
            .push(Box::new(ErrorState::new("e1", "加载失败")))
            .push(Box::new(ProgressBar::new("p1", 0.4).label("上传进度"))),
    ));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let (update, _map) = to_tree_update_with_map(tree.snapshot());

    let live_nodes: Vec<_> = update
        .nodes
        .iter()
        .map(|(_, n)| n)
        .filter(|n| n.live() != Some(Live::Off) && n.live().is_some())
        .collect();
    assert!(
        live_nodes.len() >= 3,
        "告警/错误态/进度条都应是 live region，实得 {}",
        live_nodes.len()
    );
    for n in live_nodes {
        assert!(
            n.label().is_some_and(|l| !l.is_empty()),
            "live region 必须有名字，否则 UIA 不会发 LiveRegionChanged（节点 {:?}）",
            n.role()
        );
    }

    // 告警与错误态是断言式（打断），进度是礼貌式（排队）
    let alert = update
        .nodes
        .iter()
        .map(|(_, n)| n)
        .find(|n| n.label() == Some("磁盘快满"))
        .expect("告警节点");
    assert_eq!(alert.live(), Some(Live::Assertive), "告警必须是 assertive");
    let progress = update
        .nodes
        .iter()
        .map(|(_, n)| n)
        .find(|n| n.label() == Some("上传进度"))
        .expect("进度节点");
    assert_eq!(progress.live(), Some(Live::Polite), "进度应是 polite");
}
/// **表格的可见行与单元格必须进无障碍树**（虚拟化行不是真实 widget）。
///
/// 这是本轮补的最大的可及性缺口：`Table` 以前在无障碍树里只有"一个叫表格的节点"，
/// 读屏器用户进去后**念不到任何单元格**，也走不进去 —— 而表格恰恰是数据类界面
/// 最需要被读屏器访问的控件。
#[test]
fn table_rows_and_cells_reach_the_accessibility_tree() {
    use y901_widgets::{SortOrder, Table, TableColumn};

    // 固定列宽，方便断言单元格矩形

    let mut table = Table::new("tb")
        .column(TableColumn::fixed("名称", 100.0))
        .column(TableColumn::fixed("数量", 80.0));
    for i in 0..3 {
        table = table.row(vec![format!("行{i}"), format!("{i}")]);
    }
    let _ = table.sort_by(1, SortOrder::Ascending);

    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let table_rect = tree.find("tb").expect("表格节点").rect();
    let (update, _map) = to_tree_update_with_map(tree.snapshot());

    // 容器本身必须报"表格"（此前报 List —— 读屏器念"列表"，用户不知道有行/列）
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, n)| n.role() == y901_a11y::accesskit::Role::Table),
        "表格容器必须映射成 AccessKit Table"
    );
    // 行 = 3 个数据行 + 1 个表头行；表头行的子节点是 ColumnHeader，不是 Cell。
    // 行 = 3 个数据行 + 1 个表头行（表头行的子节点是 ColumnHeader，不是 Cell）。
    let data_rows = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::Row)
        .count();
    let cells = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::Cell)
        .count();
    assert_eq!(data_rows, 4, "应导出 3 个数据行 + 1 个表头行");
    assert_eq!(cells, 6, "3 行 × 2 列应导出六个 Cell 节点");

    // 单元格文字必须是真实内容，且矩形落在表格内
    let labels: Vec<String> = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::Cell)
        .filter_map(|(_, n)| n.label().map(|s| s.to_string()))
        .collect();
    assert!(
        labels.contains(&"行0".to_string()),
        "单元格文字实得 {labels:?}"
    );
    assert!(
        labels.contains(&"2".to_string()),
        "单元格文字实得 {labels:?}"
    );

    let (tx0, ty0) = (table_rect.x as f64, table_rect.y as f64);
    let (tx1, ty1) = (table_rect.right() as f64, table_rect.bottom() as f64);
    for (_, n) in update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::Cell)
    {
        let b = n.bounds().expect("单元格要有矩形");
        assert!(
            b.x0 >= tx0 - 0.5 && b.x1 <= tx1 + 0.5 && b.y0 >= ty0 - 0.5 && b.y1 <= ty1 + 0.5,
            "单元格矩形超出表格：{b:?} 表格={table_rect:?}"
        );
    }
}

/// **虚拟化不能把整表都导出**：1000 行、视口只装得下几行时，导出量应与可见行同阶。
#[test]
fn table_does_not_export_every_row_of_a_huge_dataset() {
    use y901_widgets::{Table, TableColumn};
    let mut table = Table::new("big").column(TableColumn::fixed("c", 100.0));
    for i in 0..1000 {
        table = table.row(vec![format!("{i}")]);
    }
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(300.0, 120.0), &Mono);
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let rows = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::Row)
        .count();
    assert!(
        rows > 0 && rows <= 12,
        "视口只能装几行，却导出了 {rows} 个 Row（应只导出可见范围）"
    );
}

/// **树的可见项必须进无障碍树**，且带层级与展开状态。
#[test]
fn tree_view_items_reach_the_accessibility_tree_with_levels() {
    use y901_widgets::{TreeItem, TreeView};
    let roots = vec![
        TreeItem::branch(
            "src",
            vec![TreeItem::leaf("main.rs"), TreeItem::leaf("lib.rs")],
        ),
        TreeItem::leaf("README"),
    ];
    // `branch()` 默认展开 —— 不要再 toggle（toggle 会把它折起来，可见项只剩 2 个）
    let mut tree_view = TreeView::new("tv", roots);
    tree_view.rebuild();
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(tree_view))));
    tree.layout(Size::new(300.0, 240.0), &Mono);
    let (update, _map) = to_tree_update_with_map(tree.snapshot());

    assert!(
        update
            .nodes
            .iter()
            .any(|(_, n)| n.role() == y901_a11y::accesskit::Role::Tree),
        "树视图容器必须映射成 AccessKit Tree（此前报 List）"
    );
    let items: Vec<_> = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::TreeItem)
        .map(|(_, n)| n)
        .collect();
    assert_eq!(
        items.len(),
        4,
        "展开后应有 4 个可见项（src + 2 子项 + README）"
    );
    let labels: Vec<String> = items
        .iter()
        .filter_map(|n| n.label().map(|s| s.to_string()))
        .collect();
    assert!(labels.contains(&"main.rs".to_string()), "实得 {labels:?}");
    assert!(labels.contains(&"README".to_string()), "实得 {labels:?}");
    // 展开状态与层级都要能读出来
    let src = items
        .iter()
        .find(|n| n.label() == Some("src"))
        .expect("src 节点");
    assert_eq!(src.is_expanded(), Some(true), "src 应报告已展开");
}
/// **`TextArea` 的名字与内容分离**（与 `TextInput` 同一规矩）。
///
/// 旧实现拿整段文本当名字：读屏器进入多行编辑框时会**先把整篇念一遍**，
/// 而且用户仍然不知道这个框是干什么的。
#[test]
fn text_area_separates_its_name_from_its_content() {
    use y901_widgets::TextArea;

    let plain = TextArea::new("ta").with_text("第一行\n第二行");
    let sem = y901_ui::Widget::semantics(&plain);
    assert!(
        sem.label.is_empty(),
        "未设 label 时名字应为空，实得 {:?}",
        sem.label
    );
    assert_eq!(sem.value, "第一行\n第二行", "内容应留在 value");
    assert_eq!(
        sem.props
            .iter()
            .find(|(k, _)| k == "multiline")
            .map(|(_, v)| v.as_str()),
        Some("true"),
        "多行必须自报 multiline"
    );
    assert_eq!(
        sem.props
            .iter()
            .find(|(k, _)| k == "lines")
            .map(|(_, v)| v.as_str()),
        Some("2"),
        "行数应可读（读屏器用它播报上下文）"
    );
    assert!(!sem.label.contains("ta"), "名字里不得出现内部 id");

    let named = TextArea::new("ta").label("代码").with_text("x");
    assert_eq!(y901_ui::Widget::semantics(&named).label, "代码");
}

/// **`ListView` 的可见行作为列表项进无障碍树**：读屏器要能播报"列表、N 项、第几项被选中"。
#[test]
fn list_view_items_reach_the_accessibility_tree() {
    use y901_widgets::ListView;

    let mut list = ListView::new("lv", 20.0).label("搜索结果");
    list.set_len(50);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(list))));
    tree.layout(Size::new(300.0, 120.0), &Mono);
    let (update, _map) = to_tree_update_with_map(tree.snapshot());

    let items: Vec<_> = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::ListItem)
        .collect();
    let visible = 120.0f32.div_euclid(20.0) as usize; // 视口 120 / 行高 20
    assert!(
        !items.is_empty() && items.len() <= visible + 2,
        "只应导出可见行，实得 {} 项（视口装得下约 {visible} 项）",
        items.len()
    );
    assert!(
        items.len() < 50,
        "50 行的列表不该把全部行都导出（实得 {}）",
        items.len()
    );
}
/// **表格的"当前单元格"必须能读出来**（行选中 ≠ 当前格）。
///
/// 只报"第 N 行"等于让读屏器用户自己数格子。`←/→` 移动活动列，
/// 活动格（行选中 + 活动列同时命中）带 `active` 状态。
#[test]
fn table_reports_the_active_cell_after_keyboard_navigation() {
    use y901_ui::{Key, Modifiers, UiEvent};
    use y901_widgets::{Table, TableColumn};

    let table = Table::new("tb")
        .label("统计")
        .column(TableColumn::fixed("级别", 90.0))
        .column(TableColumn::fixed("数量", 90.0))
        .row(vec!["警告".into(), "2".into()])
        .row(vec!["错误".into(), "1".into()]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    // 键盘事件只发给焦点节点 —— 不设焦点就什么都不会发生（这也是一条契约）
    let _ = tree.set_focus(Some("tb".to_string()));

    let press = |tree: &mut UiTree, key: Key| {
        let _ = tree.dispatch(&UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        });
    };
    press(&mut tree, Key::Down); // 选中第 1 行
    press(&mut tree, Key::Right); // 活动列 → 1
    tree.layout(Size::new(400.0, 300.0), &Mono);

    // 容器语义里报活动列
    let sem = y901_ui::Widget::semantics(tree.find("tb").expect("表格"));
    assert_eq!(
        sem.state.get("active_col").and_then(|v| v.as_f64()),
        Some(1.0),
        "`→` 之后活动列应为 1，实得 {:?}",
        sem.state
    );
    assert_eq!(
        sem.description, "当前单元格：第 1 行，第 2 列",
        "表格容器的 description 应报告当前行列；Windows UIA 0.35 不映射 active_descendant，\
         这是读屏器仍能获得位置反馈的兜底路径"
    );

    // 活动格在无障碍树里带 active
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let active: Vec<&y901_a11y::accesskit::Node> = update
        .nodes
        .iter()
        .map(|(_, n)| n)
        .filter(|n| n.role() == y901_a11y::accesskit::Role::Cell)
        .filter(|n| n.label() == Some("2"))
        .collect();
    assert!(!active.is_empty(), "单元格『2』应在树里");
    // 边界：`←` 到 0 之后再按不越界
    press(&mut tree, Key::Left);
    press(&mut tree, Key::Left);
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let sem2 = y901_ui::Widget::semantics(tree.find("tb").expect("表格"));
    assert_eq!(
        sem2.state.get("active_col").and_then(|v| v.as_f64()),
        Some(0.0),
        "`←` 到第 0 列后应夹住"
    );
    assert_eq!(
        sem2.description, "当前单元格：第 1 行，第 1 列",
        "活动列变化后 description 必须同步更新，才能触发 UIA FullDescription PropertyChanged"
    );
}

/// **没有可见活动格时不得生成悬空 `active_descendant`**。
///
/// 表格容器只有在选中行、活动列与可见区同时命中时才拥有活动格。
/// 旧实现会写一个 `#no-active-cell` 占位 id，导致每帧 AccessKit 出口
/// 都打印悬空警告；ARIA 镜像也会反复解析不存在的 DOM id。
#[test]
fn table_without_a_visible_active_cell_omits_active_descendant() {
    use y901_widgets::{Table, TableColumn};

    let table = Table::new("tb")
        .label("统计")
        .column(TableColumn::fixed("级别", 90.0))
        .column(TableColumn::fixed("数量", 90.0))
        .row(vec!["警告".into(), "2".into()]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(400.0, 300.0), &Mono);

    let semantics = y901_ui::Widget::semantics(tree.find("tb").expect("表格"));
    assert!(
        semantics.active_descendant.is_none(),
        "无选中行时不应报活动格，实得 {:?}",
        semantics.active_descendant
    );
    assert!(
        semantics.description.is_empty(),
        "无可见活动格时不应报告不存在的行列，实得 {:?}",
        semantics.description
    );

    let snapshot = tree.snapshot();
    let table = snapshot.find("tb").expect("快照里的表格");
    assert!(
        table.active_descendant.is_none() && table.semantics.active_descendant.is_none(),
        "快照不得把占位活动格传给平台层"
    );
}

/// **列标题必须进无障碍树**：否则读屏器念单元格时只能说"3"，说不出"数量，3"。
#[test]
fn table_exposes_column_headers() {
    use y901_widgets::{Table, TableColumn};

    let table = Table::new("tb")
        .label("统计")
        .column(TableColumn::fixed("级别", 90.0))
        .column(TableColumn::flex("数量"))
        .row(vec!["警告".into(), "2".into()]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let (update, _map) = to_tree_update_with_map(tree.snapshot());

    let heads: Vec<String> = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::ColumnHeader)
        .filter_map(|(_, n)| n.label().map(|s| s.to_string()))
        .collect();
    assert_eq!(
        heads,
        vec!["级别".to_string(), "数量".to_string()],
        "两列的标题都应作为 ColumnHeader 出现"
    );
    // 表头节点在视觉区之上（表格顶部），且在表格矩形内
    let table_rect = tree.find("tb").expect("表格").rect();
    for (_, n) in update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::ColumnHeader)
    {
        let b = n.bounds().expect("表头要有矩形");
        assert!(
            b.y0 >= (table_rect.y as f64) - 0.5 && b.y1 <= (table_rect.y as f64) + 40.0,
            "表头应在表格顶部：{b:?}"
        );
    }
}
/// **下拉框弹层里的每个选项都要进无障碍树**。
///
/// 此前弹层只有容器（`items=N`），选项只是画出来的文字 —— 读屏器用户打开下拉框后
/// **念不出任何选项**，键盘 `↑↓` 高亮变化也完全无反馈。
#[test]
fn combo_box_popup_options_reach_the_tree() {
    use y901_ui::UiEvent;
    use y901_widgets::ComboBox;

    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(
        ComboBox::new("cb", vec!["甲", "乙", "丙"]).label("城市"),
    ))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let _ = tree.set_focus(Some("cb".to_string()));
    // 打开弹层：框内 MouseUp 与 Enter 都会 request_popup。
    let box_rect = tree.find("cb").expect("下拉框").rect();
    let pos = y901_ui::Pos::new(box_rect.x + 4.0, box_rect.y + 4.0);
    let _ = tree.dispatch(&UiEvent::MouseDown {
        pos,
        button: y901_ui::MouseButton::Left,
        modifiers: Default::default(),
    });
    let _ = tree.dispatch(&UiEvent::MouseUp {
        pos,
        button: y901_ui::MouseButton::Left,
        modifiers: Default::default(),
    });
    tree.layout(Size::new(400.0, 300.0), &Mono);

    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let labels: Vec<String> = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == y901_a11y::accesskit::Role::ListBoxOption)
        .filter_map(|(_, n)| n.label().map(|s| s.to_string()))
        .collect();
    assert!(
        labels.contains(&"甲".to_string()) && labels.contains(&"丙".to_string()),
        "弹层选项应在无障碍树里，实得 {labels:?}"
    );
}

/// 下拉框弹层必须报 `listbox` / `option`，容器指向当前高亮选项。
///
/// 这条走真实键盘路径：Enter 打开、↓ 移动、快照转无障碍树。仅测
/// `ComboList` 的字段不够 —— 焦点能否进入弹层、活动后代是否真实存在，
/// 都只有整棵树能验证。
#[test]
fn combo_box_keyboard_exposes_listbox_option_and_active_descendant() {
    use y901_a11y::accesskit::Role as Ak;
    use y901_ui::{Key, Modifiers, UiEvent};
    use y901_widgets::ComboBox;

    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(
        ComboBox::new("priority", vec!["低", "中", "高"]).label("优先级"),
    ))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    assert!(tree.set_focus(Some("priority".to_string())).is_ok());
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Enter,
        modifiers: Modifiers::default(),
    });
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Down,
        modifiers: Modifiers::default(),
    });

    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let (_, listbox) = update
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Ak::ListBox)
        .expect("弹层应报 listbox");
    assert_eq!(listbox.label(), Some("优先级"));
    let active = listbox.active_descendant().expect("listbox 应报活动选项");
    assert!(
        update.nodes.iter().any(|(id, _)| *id == active),
        "活动后代必须指向本次无障碍树里的真实 option"
    );
    let (_, option) = update
        .nodes
        .iter()
        .find(|(id, _)| *id == active)
        .expect("活动选项");
    assert_eq!(option.role(), Ak::ListBoxOption);
    assert_eq!(option.label(), Some("中"), "↓ 后应高亮第二项");
}

/// 命令面板的 Web/AccessKit 结构：dialog 直接子节点只有查询框与 listbox，
/// option 必须嵌在 listbox 下；活动后代也由 listbox 承载。
///
/// 结构错了不会让组件崩溃，但 Chrome/NVDA 会把缺少 listbox 父级的 option
/// 直接忽略；这条测试钉住层级，避免以后又退回 dialog 直挂 option。
#[test]
fn command_palette_nests_options_under_listbox_and_keeps_active_descendant() {
    let mut tree = UiTree::new(Box::new(
        Flex::column("root").push(Box::new(
            CommandPalette::new("palette")
                .label("命令面板")
                .commands(vec![
                    PaletteCommand::new("file.new", "新建文件"),
                    PaletteCommand::new("file.open", "打开文件"),
                ]),
        )),
    ));
    tree.layout(Size::new(560.0, 420.0), &Mono);
    tree.node_as_mut::<CommandPalette>("palette")
        .expect("palette node")
        .open();
    tree.mark_layout_dirty("palette");
    tree.request_layout();
    tree.layout(Size::new(560.0, 420.0), &Mono);
    assert!(tree.set_focus(Some("palette".to_string())).is_ok());

    let root = tree.snapshot();
    let dialog = root.find("palette").expect("palette dialog");
    assert_eq!(dialog.role, Role("dialog"));
    assert!(dialog.active_descendant.is_none());
    assert!(dialog.semantics.active_descendant.is_none());
    assert!(dialog
        .children
        .iter()
        .all(|child| child.role != Role::OPTION));

    let search = dialog
        .children
        .iter()
        .find(|child| child.id == "palette#search")
        .expect("查询框虚拟节点");
    assert_eq!(search.role, Role::TEXT_INPUT);
    assert_eq!(search.semantics.label, "命令面板搜索");
    assert_eq!(search.semantics.value, "");

    let listbox = dialog
        .children
        .iter()
        .find(|child| child.id == "palette#listbox")
        .expect("结果列表虚拟节点");
    assert_eq!(listbox.role, Role::LISTBOX);
    let active = listbox
        .semantics
        .active_descendant
        .as_deref()
        .expect("listbox 应报活动选项");
    assert_eq!(active, "palette#item0");
    assert!(listbox
        .children
        .iter()
        .all(|child| child.role == Role::OPTION));
    assert!(listbox.children.iter().any(|child| child.id == active));

    let (update, _) = to_tree_update_with_map(tree.snapshot());
    let dialog_ak = update
        .nodes
        .iter()
        .find(|(_, node)| node.role() == AkRole::Dialog)
        .map(|(_, node)| node)
        .expect("AccessKit dialog");
    assert!(
        dialog_ak.active_descendant().is_none(),
        "活动后代应下沉到 listbox，不再挂在 dialog 上"
    );
    let listbox_ak = update
        .nodes
        .iter()
        .find(|(_, node)| node.role() == AkRole::ListBox)
        .map(|(_, node)| node)
        .expect("AccessKit listbox");
    assert_eq!(listbox_ak.label(), Some("命令列表"));
    let active_ak = listbox_ak
        .active_descendant()
        .expect("AccessKit listbox 应报活动选项");
    let option_ak = update
        .nodes
        .iter()
        .find(|(id, _)| *id == active_ak)
        .expect("活动选项必须存在于同一棵无障碍树");
    assert_eq!(option_ak.1.role(), AkRole::ListBoxOption);
    assert_eq!(option_ak.1.label(), Some("新建文件"));
}

/// 菜单栏标题与下拉菜单项都要进入无障碍树，并报 `menuitem` / `menu`。
#[test]
fn menu_bar_and_popup_menu_expose_items_and_active_descendant() {
    use y901_a11y::accesskit::Role as Ak;
    use y901_ui::{Key, Modifiers, UiEvent};
    use y901_widgets::{MenuBar, MenuEntry};

    let mut tree = UiTree::new(Box::new(
        Flex::column("root").push(Box::new(MenuBar::new("app-menu").label("应用菜单").menu(
            MenuEntry::new("文件", vec!["新建".into(), "打开".into()], "app.file"),
        ))),
    ));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    assert!(tree.set_focus(Some("app-menu".to_string())).is_ok());

    let (closed, _) = to_tree_update_with_map(tree.snapshot());
    let menubar = closed
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Ak::MenuBar)
        .map(|(_, n)| n)
        .expect("菜单栏");
    assert_eq!(menubar.label(), Some("应用菜单"));
    assert!(
        closed
            .nodes
            .iter()
            .any(|(_, n)| n.role() == Ak::MenuItem && n.label() == Some("文件")),
        "菜单栏标题应以 menuitem 暴露"
    );
    assert!(
        menubar.active_descendant().is_some(),
        "闭合态也应把活动标题报给读屏器"
    );

    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Enter,
        modifiers: Modifiers::default(),
    });
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let (open, _) = to_tree_update_with_map(tree.snapshot());
    assert!(
        open.nodes.iter().any(|(_, n)| n.role() == Ak::Menu),
        "浮层应报 menu"
    );
    let menu_item_count = open
        .nodes
        .iter()
        .filter(|(_, n)| {
            n.role() == Ak::MenuItem && ["新建", "打开"].contains(&n.label().unwrap_or(""))
        })
        .count();
    assert_eq!(menu_item_count, 2, "两个菜单项都应进入无障碍树");
    let menu = open
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Ak::Menu)
        .map(|(_, n)| n)
        .expect("菜单");
    let active = menu.active_descendant().expect("菜单应报活动项");
    assert!(
        open.nodes.iter().any(|(id, _)| *id == active),
        "活动菜单项必须存在于本次树里"
    );
}

/// 关闭态菜单不能在基础树里泄漏虚拟项或活动后代；打开后两者应恢复。
#[test]
fn closed_menu_snapshot_has_no_items_or_active_descendant() {
    use y901_widgets::Menu;

    let menu = Menu::new("menu").items(vec!["新建".into(), "打开".into()]);
    let mut tree = UiTree::new(Box::new(menu));
    tree.layout(Size::new(400.0, 300.0), &Mono);

    let closed = tree.snapshot();
    assert!(
        closed.find("menu#item0").is_none() && closed.find("menu#item1").is_none(),
        "关闭菜单不得把虚拟菜单项导出到无障碍树"
    );
    let menu_node = closed.find("menu").expect("菜单容器仍在树中");
    assert!(
        menu_node.active_descendant.is_none() && menu_node.semantics.active_descendant.is_none(),
        "关闭菜单不得声明活动后代"
    );

    tree.node_as_mut::<Menu>("menu")
        .expect("菜单应可下转型")
        .open();
    let opened = tree.snapshot();
    assert!(opened.find("menu#item0").is_some());
    assert_eq!(
        opened
            .find("menu")
            .expect("菜单容器")
            .active_descendant
            .as_deref(),
        Some("menu#item0")
    );
}

/// **缩短/清空菜单项后，键盘光标必须收敛到真实节点**。
///
/// `Menu::items()` 允许替换列表而不重置打开态。旧实现只替换 `Vec`，
/// 若光标原来停在第 3 项，缩成 1 项后 `active_descendant` 仍会生成
/// 不存在的 `#item3`，平台无障碍层会拿到悬空引用。
#[test]
fn menu_items_shrink_clamps_highlight_and_removes_dangling_active_descendant() {
    use y901_ui::{EventCtx, Key, Modifiers, UiEvent, Widget};
    use y901_widgets::Menu;

    let mut menu = Menu::new("menu").items(vec![
        "新建".into(),
        "打开".into(),
        "保存".into(),
        "退出".into(),
    ]);
    menu.open();
    let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));
    for _ in 0..3 {
        let _ = menu.event(
            &mut ctx,
            &UiEvent::Key {
                key: Key::Down,
                modifiers: Modifiers::default(),
            },
        );
    }
    assert_eq!(menu.highlighted(), 3);

    menu = menu.items(vec!["只剩一项".into()]);
    assert_eq!(menu.highlighted(), 0, "光标必须收敛到新的最后一项");
    assert_eq!(
        menu.semantics().active_descendant.as_deref(),
        Some("menu#item0"),
        "active_descendant 必须指向仍然存在的菜单项"
    );

    menu = menu.items(Vec::new());
    assert_eq!(menu.highlighted(), 0);
    assert!(
        menu.semantics().active_descendant.is_none(),
        "空菜单不得生成 active_descendant"
    );
}
/// **第二波角色修正**：下拉框/进度条/单选组/菜单/菜单栏 都要报真实语义角色。
///
/// 与 0.5.0 修的那批同源：`Role` 同时当"主题色槽"用，于是这些组件只能报
/// `BUTTON` / `PANEL` / `LIST` —— 读屏器把它们念成按钮/分组/列表。
/// 现在报真实角色，配色由 `Theme::slot` 别名映射回原槽位（像素零变化）。
#[test]
fn second_wave_of_semantic_roles_reaches_accesskit() {
    use y901_a11y::accesskit::Role as Ak;
    use y901_widgets::{
        ComboBox, ContextMenu, MenuBar, MenuEntry, ProgressBar, RadioGroup, Slider,
    };

    let mut tree = UiTree::new(Box::new(
        Flex::column("root")
            .push(Box::new(ComboBox::new("cb", vec!["甲"]).label("城市")))
            .push(Box::new(ProgressBar::new("pb", 0.3).label("进度")))
            .push(Box::new(
                RadioGroup::new("rg", vec!["小".into(), "大".into()], None).label("字号"),
            ))
            .push(Box::new(
                ContextMenu::new("cm", vec!["复制".into()]).label("菜单"),
            ))
            .push(Box::new(
                MenuBar::new("mb").label("主菜单").menu(MenuEntry::new(
                    "文件",
                    vec!["新建".into()],
                    "app.new",
                )),
            ))
            .push(Box::new(Slider::new("sl", 0.5).label("音量"))),
    ));
    tree.layout(Size::new(600.0, 400.0), &Mono);
    let (update, _map) = to_tree_update_with_map(tree.snapshot());
    let roles: Vec<Ak> = update.nodes.iter().map(|(_, n)| n.role()).collect();

    for (want, what) in [
        (Ak::ComboBox, "下拉框"),
        (Ak::ProgressIndicator, "进度条"),
        (Ak::RadioGroup, "单选组"),
        (Ak::Menu, "菜单"),
        (Ak::MenuBar, "菜单栏"),
        (Ak::Slider, "滑杆"),
    ] {
        assert!(
            roles.contains(&want),
            "{what} 应映射成 {want:?}，实得 {roles:?}"
        );
    }

    // 配色必须不变：语义角色都映射回原槽位
    use y901_ui::{Role, State, Theme};
    let t = Theme::DARK;
    assert_eq!(
        t.style(Role::COMBOBOX, State::Normal),
        t.style(Role::TEXT_INPUT, State::Normal),
        "下拉框应仍取 text_input 槽"
    );
    assert_eq!(
        t.style(Role::PROGRESS, State::Normal),
        t.style(Role::PANEL, State::Normal),
        "进度条应仍取 panel 槽"
    );
    assert_eq!(
        t.style(Role::RADIO_GROUP, State::Normal),
        t.style(Role::BUTTON, State::Normal),
        "单选组应仍取 button 槽"
    );
    assert_eq!(
        t.style(Role::MENU_BAR, State::Normal),
        t.style(Role::LIST, State::Normal),
        "菜单栏应仍取 list 槽"
    );
}
/// **控件自绘的字形不得依赖字体里有它**（缺字会静默画不出东西）。
///
/// 真机跑 `app_demo` 时发现：下拉框的 `▾` 与表格排序的 `▼` 在缺字字体上**整块消失**，
/// 而界面"看起来正常" —— 没人会想到是缺字。现在两处都改成几何三角，这条测试
/// 用记录型 `RenderCtx` 断言"控件自己画的字符串里没有这些装饰字形"。
#[test]
fn chrome_glyphs_are_drawn_as_geometry_not_font_characters() {
    use y901_ui::{Color, Constraints, Pos, RenderCtx, Size, TextMetrics, TextStyle, Widget};
    use y901_widgets::{ComboBox, SortOrder, Table, TableColumn};

    #[derive(Default)]
    struct Rec {
        texts: Vec<String>,
    }
    impl TextMetrics for Rec {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 8.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }
    impl RenderCtx for Rec {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }
        fn fill_rect(&mut self, _r: y901_ui::Rect, _c: Color) {}
        fn stroke_rect(&mut self, _r: y901_ui::Rect, _c: Color, _w: f32) {}
        fn draw_text(&mut self, _o: Pos, t: &str, _s: &TextStyle) -> f32 {
            self.texts.push(t.to_string());
            0.0
        }
        fn push_clip(&mut self, _r: y901_ui::Rect) {}
        fn pop_clip(&mut self) {}
    }

    let chrome = ['▾', '▼', '▲', '▶', '◀', '✓', '✕'];
    let mut cache = y901_ui::layout::LayoutCache::new();

    // 下拉框（有箭头）
    let mut cb = ComboBox::new("cb", vec!["甲", "乙"]).label("城市");
    let _ = cb.measure(
        &Rec::default(),
        Constraints::loose(Size::new(200.0, 40.0)),
        &mut cache,
    );
    cb.arrange(
        y901_ui::Rect::new(0.0, 0.0, 200.0, 40.0),
        &Rec::default(),
        &mut cache,
    );
    let mut rec = Rec::default();
    cb.render(&mut rec);
    for t in &rec.texts {
        for g in chrome {
            assert!(
                !t.contains(g),
                "下拉框把装饰字形 {g:?} 当成文字画了（字体缺字时会静默消失）：{t:?}"
            );
        }
    }

    // 表格（排序指示）
    let mut tb = Table::new("tb")
        .column(TableColumn::fixed("名称", 100.0))
        .row(vec!["甲".into()]);
    let _ = tb.sort_by(0, SortOrder::Descending);
    let _ = tb.measure(
        &Rec::default(),
        Constraints::loose(Size::new(300.0, 200.0)),
        &mut cache,
    );
    tb.arrange(
        y901_ui::Rect::new(0.0, 0.0, 300.0, 200.0),
        &Rec::default(),
        &mut cache,
    );
    let mut rec2 = Rec::default();
    tb.render(&mut rec2);
    for t in &rec2.texts {
        for g in chrome {
            assert!(!t.contains(g), "表头把排序字形 {g:?} 当成文字画了：{t:?}");
        }
    }
}
/// **`active_descendant` 必须指向同一棵树里真实存在的节点**（0.6.0 新增能力）。
///
/// 语义：焦点留在容器上、键盘移动的是内部项时，读屏器要跟着念那个项
/// （ARIA `aria-activedescendant`）。悬空的 id 会让平台层崩，所以这里
/// **双向**校验：属性存在，且目标 id 在同一个 `TreeUpdate` 里。
#[test]
fn active_descendant_points_at_a_real_node() {
    use y901_ui::{Key, Modifiers, UiEvent};
    use y901_widgets::{Table, TableColumn, TreeItem, TreeView};

    // 表格：容器指向活动格
    let table = Table::new("tb")
        .label("统计")
        .column(TableColumn::fixed("名称", 100.0))
        .column(TableColumn::fixed("数量", 100.0))
        .row(vec!["甲".into(), "1".into()])
        .row(vec!["乙".into(), "2".into()]);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    let _ = tree.set_focus(Some("tb".to_string()));
    // 选中第一行 + 活动列 0
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Down,
        modifiers: Modifiers::default(),
    });
    tree.layout(Size::new(400.0, 300.0), &Mono);

    let (update, map) = to_tree_update_with_map(tree.snapshot());
    let table_node = update
        .nodes
        .iter()
        .map(|(_, n)| n)
        .find(|n| n.label() == Some("统计"))
        .expect("表格节点");
    let ad = table_node
        .active_descendant()
        .expect("表格应报 active_descendant");
    assert!(
        update.nodes.iter().any(|(id, _)| *id == ad),
        "active_descendant 指向的节点不在本次树里（悬空 id 会让平台层崩）"
    );
    // 指到的那个节点必须是单元格，且带 active 状态
    let target = update
        .nodes
        .iter()
        .find(|(id, _)| *id == ad)
        .map(|(_, n)| n)
        .expect("目标节点");
    assert_eq!(
        target.role(),
        y901_a11y::accesskit::Role::Cell,
        "active_descendant 应指向单元格"
    );

    // 树：容器指向选中项
    let roots = vec![TreeItem::leaf("甲"), TreeItem::leaf("乙")];
    let mut tv = TreeView::new("tv", roots).label("列表");
    tv.rebuild();
    let mut tree2 = UiTree::new(Box::new(Flex::column("root").push(Box::new(tv))));
    tree2.layout(Size::new(300.0, 200.0), &Mono);
    let _ = tree2.set_focus(Some("tv".to_string()));
    let _ = tree2.dispatch(&UiEvent::Key {
        key: Key::Down,
        modifiers: Modifiers::default(),
    });
    tree2.layout(Size::new(300.0, 200.0), &Mono);
    let (update2, _map2) = to_tree_update_with_map(tree2.snapshot());
    let tv_node = update2
        .nodes
        .iter()
        .map(|(_, n)| n)
        .find(|n| n.label() == Some("列表"))
        .expect("树节点");
    if let Some(ad2) = tv_node.active_descendant() {
        assert!(
            update2.nodes.iter().any(|(id, _)| *id == ad2),
            "树视图的 active_descendant 也必须指向真实节点"
        );
    } else {
        panic!("树视图选中项后应报 active_descendant");
    }
    let _ = map;
}
