//! **几何一致性矩阵**：视觉矩形 / 命中 / 无障碍矩形 三者必须指同一块地方。
//!
//! 为什么单独一张表：这三者由**不同代码路径**算出（`arrange` 写 `rect`、
//! `hit_test` 走 `paint_order` + `rect ∩ clip`、无障碍树走 `NodeInfo.rect`），
//! 只要有一处用了不同的坐标基准，用户看到的就是"看得见点不中"或"点中了旁边那个" ——
//! 这类 bug 肉眼极难发现，截图也看不出来。
//!
//! 每个控件断言四件事：
//!
//! 1. 无障碍矩形 == 布局矩形（同一棵树算出来，必须一致）；
//! 2. 矩形中心点命中**它自己**；
//! 3. 矩形外 4px 命中**不是它**（不许"隐形外扩"到别人身上）；
//! 4. `clip()`（如有）必须落在 `rect` 内（裁剪框跑到自己外面 = 画到别人身上）；
//!
//! 另外对虚拟化控件额外断言：导出的每个行/项**必须与容器矩形相交**
//! （完全在容器外的行不该被导出 —— 那等于把不可见的东西塞进无障碍树）。

use y901_ui::layout::LayoutCache;
use y901_ui::{Constraints, Flex, Pos, Rect, Size, TextMetrics, TextStyle, UiTree, Widget};
use y901_widgets::{
    Badge, Button, Checkbox, ComboBox, Dialog, ListView, Menu, NumberInput, ProgressBar, RichText,
    ScrollView, Skeleton, Slider, SplitView, Switch, Table, TableColumn, Tabs, TextArea, TextInput,
    TextLabel, Tooltip, TreeItem, TreeView,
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

/// 惰性控件：**关闭的浮层**与**零面积的装饰件**本来就不该接收命中（点它们的区域应当
/// 落到别处，甚至落到根上）。这类控件只校验"矩形/clip/虚拟子节点"，跳过两条命中断言。
///
/// 为什么不是放宽标准：`Menu` / `Dialog` 关闭时没有内容区，`Skeleton` 未指定尺寸时高度为 0；
/// 要求"中心点命中自己"对它们不成立 —— 与 `SplitView` 的容器模式同一性质，都是**断言本身不适用**。
fn probe_inert(name: &str, w: Box<dyn Widget>, failures: &mut Vec<String>) {
    probe_inner(name, w, false, true, failures)
}

fn probe(name: &str, w: Box<dyn Widget>, failures: &mut Vec<String>) {
    probe_inner(name, w, false, false, failures)
}

/// `container = true`：**子节点铺满**的容器（例如 `SplitView`）。
///
/// 这类控件的中心点本来就该命中**子节点**（分割面板的两栏占满整块），
/// 所以跳过"中心命中自己"这一条 —— 这不是放宽标准，而是那个断言对容器**本来就不成立**。
/// （写成注释是因为第一版矩阵就在这里误报过：把 `SplitView` 当叶子控件，结果报"命中 b"。）
fn probe_inner(
    name: &str,
    w: Box<dyn Widget>,
    container: bool,
    inert: bool,
    failures: &mut Vec<String>,
) {
    let mut tree = UiTree::new(Box::new(Flex::column("root").gap(6.0).push(w)));
    tree.layout(Size::new(400.0, 400.0), &Mono);

    let snap = tree.snapshot();
    let Some(node) = snap.children.first().cloned() else {
        failures.push(format!("{name}: 快照里没有这个节点"));
        return;
    };
    let id = node.id.clone();
    let r = node.rect;

    // 1) 无障碍矩形 == 布局矩形
    match tree.find(&id) {
        Some(widget) if widget.rect() == r => {}
        Some(widget) => failures.push(format!(
            "{name}: 无障碍矩形 {r:?} != 布局矩形 {:?}",
            widget.rect()
        )),
        None => failures.push(format!("{name}: 树里找不到 {}", id)),
    }

    // 2) 中心点命中自己（容器跳过：它的中心在子节点上，见 `probe_inner` 的说明）
    let center = Pos::new(r.x + r.w * 0.5, r.y + r.h * 0.5);
    if !container && !inert && tree.hit_test(center).as_deref() != Some(id.as_str()) {
        failures.push(format!(
            "{name}: 中心点 {:?} 命中 {:?}，期望自己",
            center,
            tree.hit_test(center)
        ));
    }

    // 3) 矩形外 4px 不命中自己
    let outside = Pos::new(r.x + r.w * 0.5, r.y - 4.0);
    if !inert && tree.hit_test(outside).as_deref() == Some(id.as_str()) {
        failures.push(format!(
            "{name}: 矩形外 {:?} 仍命中自己（隐形外扩）",
            outside
        ));
    }

    // 4) clip ⊆ rect
    if let Some(clip) = tree.find(&id).and_then(|w| w.clip()) {
        let inside = clip.x >= r.x - 0.5
            && clip.y >= r.y - 0.5
            && clip.x + clip.w <= r.x + r.w + 0.5
            && clip.y + clip.h <= r.y + r.h + 0.5;
        if !inside {
            failures.push(format!("{name}: clip {clip:?} 超出自身矩形 {r:?}"));
        }
    }

    // 5) 虚拟子节点必须与容器相交（不许导出完全不可见的行）
    for child in tree
        .find(&id)
        .map(|w| w.a11y_virtual_children())
        .unwrap_or_default()
    {
        let c = child.rect;
        let inter = c.intersect(r);
        if inter.w <= 0.0 || inter.h <= 0.0 {
            failures.push(format!(
                "{name}: 虚拟子节点 {} 的矩形 {c:?} 与容器 {r:?} 完全不相交（导出了不可见的东西）",
                child.id
            ));
        }
    }
}

#[test]
fn widget_geometry_is_consistent_across_layout_hit_testing_and_a11y() {
    let mut failures = Vec::new();

    probe("Button", Box::new(Button::new("w", "确定")), &mut failures);
    probe(
        "Checkbox",
        Box::new(Checkbox::new("w", "启用", false)),
        &mut failures,
    );
    probe("Switch", Box::new(Switch::new("w", false)), &mut failures);
    probe("Slider", Box::new(Slider::new("w", 0.5)), &mut failures);
    probe(
        "NumberInput",
        Box::new(NumberInput::new("w", 1.0)),
        &mut failures,
    );
    probe(
        "TextInput",
        Box::new(TextInput::new("w").with_text("x")),
        &mut failures,
    );
    probe(
        "TextArea",
        Box::new(TextArea::new("w").with_text("x")),
        &mut failures,
    );
    probe(
        "ComboBox",
        Box::new(ComboBox::new("w", vec!["a"])),
        &mut failures,
    );
    probe(
        "Table",
        Box::new(
            Table::new("w")
                .column(TableColumn::fixed("a", 100.0))
                .row(vec!["x".into()]),
        ),
        &mut failures,
    );
    let mut tv = TreeView::new("w", vec![TreeItem::leaf("x")]);
    tv.rebuild();
    probe("TreeView", Box::new(tv), &mut failures);
    let mut lv = ListView::new("w", 24.0);
    lv.set_len(5);
    probe("ListView", Box::new(lv), &mut failures);
    probe(
        "ScrollView",
        Box::new(ScrollView::new("w", Box::new(TextLabel::new("k", "内容")))),
        &mut failures,
    );
    probe(
        "TextLabel",
        Box::new(TextLabel::new("w", "文字")),
        &mut failures,
    );
    probe("Badge", Box::new(Badge::new("w", "新")), &mut failures);
    // 分割面板：两栏铺满整块 → 中心点命中子节点是正确的，用容器模式
    probe_inner(
        "SplitView",
        Box::new(SplitView::new(
            "w",
            y901_ui::Axis::Horizontal,
            Box::new(TextLabel::new("a", "左")),
            Box::new(TextLabel::new("b", "右")),
        )),
        true,
        false,
        &mut failures,
    );
    probe(
        "ProgressBar",
        Box::new(ProgressBar::new("w", 0.3)),
        &mut failures,
    );

    // ---- 第二波控件（2026-11-29 矩阵扫尾时补进来）----
    probe(
        "Tabs",
        Box::new(Tabs::new(
            "w",
            vec!["一".into(), "二".into()],
            Box::new(|_, _, _, _| {}),
        )),
        &mut failures,
    );
    probe(
        "Tooltip",
        Box::new(Tooltip::new("w", "提示")),
        &mut failures,
    );
    probe("RichText", Box::new(RichText::new("w")), &mut failures);
    probe_inert("Menu", Box::new(Menu::new("w")), &mut failures);
    probe_inert("Dialog", Box::new(Dialog::new("w", "标题")), &mut failures);
    probe_inert("Skeleton", Box::new(Skeleton::new("w")), &mut failures);

    assert!(
        failures.is_empty(),
        "几何一致性有 {} 项不符合期望：\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

/// **表格滚到底之后，导出的行仍然必须与容器相交** —— 否则无障碍树里会混进
/// 一堆画在别处的行（读屏器会把它们念出来，用户却找不到）。
#[test]
fn scrolled_table_does_not_export_rows_outside_itself() {
    let mut table = Table::new("w")
        .label("明细")
        .column(TableColumn::fixed("a", 80.0));
    for i in 0..40 {
        table = table.row(vec![format!("{i}")]);
    }
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(table))));
    tree.layout(Size::new(300.0, 120.0), &Mono);
    let _ = tree.set_focus(Some("w".to_string()));

    // 一路滚到底
    for _ in 0..20 {
        let _ = tree.dispatch(&y901_ui::UiEvent::Wheel {
            delta: -120.0,
            pos: Pos::new(150.0, 60.0),
            mods: y901_ui::Modifiers::default(),
        });
        tree.layout(Size::new(300.0, 120.0), &Mono);
    }

    let container = tree.find("w").expect("表格").rect();
    let kids = tree.find("w").expect("表格").a11y_virtual_children();
    assert!(!kids.is_empty(), "滚到底后仍应导出可见行");
    for child in kids {
        let inter = child.rect.intersect(container);
        assert!(
            inter.w > 0.0 && inter.h > 0.0,
            "导出的行 {} 矩形 {:?} 与容器 {container:?} 不相交",
            child.id,
            child.rect
        );
    }
    let _ = (
        Constraints::loose(Size::new(1.0, 1.0)),
        LayoutCache::new(),
        Rect::ZERO,
    );
}
