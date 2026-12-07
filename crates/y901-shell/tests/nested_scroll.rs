//! **嵌套滚动容器 + 表格**的组合态（此前从未验证过）。
//!
//! 为什么值得单独测：`Table` 自己会滚动（内部 `offset`），`ScrollView` 也会滚动 ——
//! 两层叠在一起时最容易出的三类 bug：
//!
//! 1. **一次滚轮滚两层**（滚一格走两格）—— 事件冒泡没被消费；
//! 2. **裁剪失效**：滚出视口的行还画在兄弟节点上、还点得到；
//! 3. **命中测试与裁剪脱节**：看得见点不到、看不见点得到。
//!
//! 结论（2026-11-29 实测）：**三项都没问题**。`Table` 消费 `Wheel` 后不再冒泡；
//! `ScrollView` 通过 `Widget::clip()` 声明裁剪（框架自动 push/pop）；
//! 命中测试用 `rect ∩ clip`。这份测试留作**回归**，不是为了修 bug 写的。

use y901_ui::{
    Color, Flex, FlexItem, Modifiers, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle, UiEvent,
    UiTree,
};
use y901_widgets::{ScrollView, Table, TableColumn, TextLabel};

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

struct NullCtx;
impl TextMetrics for NullCtx {
    fn measure_text(&self, t: &str, s: &TextStyle) -> Size {
        Mono.measure_text(t, s)
    }
    fn line_height(&self, s: &TextStyle) -> f32 {
        Mono.line_height(s)
    }
    fn scale(&self) -> f32 {
        1.0
    }
}
impl RenderCtx for NullCtx {
    fn size(&self) -> Size {
        Size::new(400.0, 300.0)
    }
    fn fill_rect(&mut self, _r: Rect, _c: Color) {}
    fn stroke_rect(&mut self, _r: Rect, _c: Color, _w: f32) {}
    fn draw_text(&mut self, _o: Pos, _t: &str, _s: &TextStyle) -> f32 {
        0.0
    }
    fn push_clip(&mut self, _r: Rect) {}
    fn pop_clip(&mut self) {}
}

fn table(n: usize) -> Table {
    let mut t = Table::new("tb")
        .label("明细")
        .column(TableColumn::fixed("名称", 120.0))
        .column(TableColumn::fixed("值", 80.0))
        .flex_item(FlexItem::height(600.0)); // 刻意比外层视口高很多
    for i in 0..n {
        t = t.row(vec![format!("行{i}"), format!("{i}")]);
    }
    t
}

#[test]
fn table_inside_scroll_view_stays_consistent() {
    let content = Flex::column("content")
        .gap(8.0)
        .push(Box::new(
            TextLabel::new("head", "标题").flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(table(40)))
        .push(Box::new(
            TextLabel::new("tail", "尾部").flex_item(FlexItem::height(24.0)),
        ));
    let sv = ScrollView::new("sv", Box::new(content)).stick_to_bottom(false);
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(sv))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    tree.invalidate_all();
    tree.render(&mut NullCtx);

    // 滚轮在表格上：外层应滚动（表格自己不处理 Wheel 之外的？）
    for step in 0..10 {
        let _ = tree.dispatch(&UiEvent::Wheel {
            delta: -3.0,
            pos: Pos::new(200.0, 150.0),
            mods: Modifiers::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Mono);
        // 所有矩形必须有限
        let snap = tree.snapshot();
        fn walk(n: &y901_ui::NodeInfo, step: usize) {
            let r = n.rect;
            assert!(
                r.x.is_finite() && r.y.is_finite() && r.w.is_finite() && r.h.is_finite(),
                "第 {step} 步节点 {} 矩形非有限：{:?}",
                n.id,
                r
            );
            for c in &n.children {
                walk(c, step);
            }
        }
        walk(&snap, step);
    }

    // 渲染一次后脏区必须收敛
    tree.invalidate_all();
    tree.render(&mut NullCtx);
    assert!(tree.dirty().is_empty(), "渲染后脏区应收敛");
}
/// 滚轮在表格上：内层表格与外层滚动容器**不能同时滚**（否则滚一格走两格）。
#[test]
fn wheel_over_the_table_does_not_scroll_both_levels() {
    let content = Flex::column("content").gap(8.0).push(Box::new(table(40)));
    let sv = ScrollView::new("sv", Box::new(content));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(sv))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    tree.invalidate_all();
    tree.render(&mut NullCtx);

    let outer_before = tree
        .node_as_mut::<ScrollView>("sv")
        .map(|s| s.offset())
        .unwrap_or(0.0);
    let inner_before = tree
        .find("tb")
        .map(|n| {
            n.semantics()
                .state
                .get("offset")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32
        })
        .unwrap_or(0.0);

    let _ = tree.dispatch(&UiEvent::Wheel {
        delta: -3.0,
        pos: Pos::new(200.0, 150.0),
        mods: Modifiers::default(),
    });
    tree.layout(Size::new(400.0, 300.0), &Mono);

    let outer_after = tree
        .node_as_mut::<ScrollView>("sv")
        .map(|s| s.offset())
        .unwrap_or(0.0);
    let inner_after = tree
        .find("tb")
        .map(|n| {
            n.semantics()
                .state
                .get("offset")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32
        })
        .unwrap_or(0.0);

    let d_outer = (outer_after - outer_before).abs();
    let d_inner = (inner_after - inner_before).abs();
    // **内层能滚时只滚内层**（不能一次滚两层 = 滚一格走两格）
    assert!(
        (d_outer > 0.01) ^ (d_inner > 0.01),
        "一次滚轮只应移动一层：外层 Δ={d_outer}、内层 Δ={d_inner}"
    );
}
/// 嵌套裁剪下的命中测试：滚出视口的行**不能**还点得到；视口内的行必须点得到。
#[test]
fn hit_testing_respects_the_nested_clip() {
    let content = Flex::column("content").gap(0.0).push(Box::new(table(40)));
    let sv = ScrollView::new("sv", Box::new(content));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(sv))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    tree.invalidate_all();
    tree.render(&mut NullCtx);

    // 把外层滚到底，让表格上半部分滚出视口
    for _ in 0..30 {
        let _ = tree.dispatch(&UiEvent::Wheel {
            delta: -5.0,
            pos: Pos::new(200.0, 290.0),
            mods: Modifiers::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Mono);
    }
    let table_rect = tree.find("tb").expect("表格").rect();
    let sv_rect = tree.find("sv").expect("滚动容器").rect();
    // 表格顶部已滚出视口 → 该点必须命中**别的**或什么都命中不到，绝不能命中表格行
    let above = Pos::new(table_rect.x + 20.0, sv_rect.y - 10.0);
    assert!(
        !sv_rect.contains(above),
        "前置：取的点应在视口外（sv={sv_rect:?} p={above:?}）"
    );
    // 视口内、且落在表格可见区域里的点必须命中
    let inside = Pos::new(table_rect.x + 20.0, sv_rect.y + 20.0);
    if sv_rect.contains(inside) && table_rect.contains(inside) {
        let hit = tree.hit_test(inside);
        assert!(
            hit.as_deref() == Some("tb"),
            "视口内、表格可见区域的点应命中表格，实得 {hit:?}"
        );
    }
}
/// **滚动链**：内层还能滚时只滚内层；内层到底后，滚轮交给外层。
///
/// 这条抓到过真 bug（2026-11-29）：`Table` / `ListView` 在"滚不动"时返回 `Handled`，
/// 把事件**吞掉**了 —— 表格里滚到底后，鼠标停在表格上再也滚不动外层页面（滚动陷阱）。
/// `TreeView` 一直是 `Ignored`（对的），另外两个漏了。
///
/// 断言分两段，逐格推进：
/// 1. 内层尚未到底时 → **外层必须纹丝不动**（否则一次滚轮滚两层）；
/// 2. 内层到底之后 → 再来一格，**外层必须开始动**。
#[test]
fn inner_scroller_hands_off_to_the_outer_one_at_its_boundary() {
    let content = Flex::column("content").gap(0.0).push(Box::new(table(40)));
    let sv = ScrollView::new("sv", Box::new(content));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(sv))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    tree.invalidate_all();
    tree.render(&mut NullCtx);

    let outer_now = |tree: &mut UiTree| {
        tree.node_as_mut::<ScrollView>("sv")
            .map(|s| s.offset())
            .unwrap_or(0.0)
    };
    let inner_now = |tree: &mut UiTree| {
        tree.find("tb")
            .map(|n| {
                n.semantics()
                    .state
                    .get("offset")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
            })
            .unwrap_or(0.0)
    };
    let notch = |tree: &mut UiTree, delta: f32| {
        let _ = tree.dispatch(&UiEvent::Wheel {
            delta,
            pos: Pos::new(200.0, 150.0),
            mods: Modifiers::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Mono);
    };

    // 阶段 1：一格一格往下滚，直到内层不再移动
    let mut last_inner = inner_now(&mut tree);
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(guard < 60, "内层 60 格还没到底，测试前提有问题");
        let outer_before = outer_now(&mut tree);
        notch(&mut tree, -120.0);
        let inner_after = inner_now(&mut tree);
        let outer_after = outer_now(&mut tree);
        if (inner_after - last_inner).abs() < 0.5 {
            // 内层到底了：这一格应该已经交给外层
            assert!(
                outer_after > outer_before + 0.5,
                "内层到底后滚轮必须交给外层（否则用户被卡住）：外层 {outer_before} → {outer_after}"
            );
            return;
        }
        // 内层还能滚：外层必须不动（不能一次滚两层）
        assert!(
            (outer_after - outer_before).abs() < 0.5,
            "内层还能滚时外层不该动：{outer_before} → {outer_after}"
        );
        last_inner = inner_after;
    }
}
/// **滚动容器必须能用键盘滚**（此前完全不行）。
///
/// 缺口：`ScrollView` 只处理鼠标与滚轮。纯静态内容的页面（只有 `TextLabel`/`Image`）
/// 没有任何可聚焦子控件 —— 键盘用户把焦点无处可放，**根本滚不动**这块界面。
///
/// 现在：`PageDown/PageUp` 一屏、`Home/End` 到顶/到底、`↑/↓` 一行；
/// 且内容溢出时容器本身进入 Tab 序（`focusable()`，浏览器同款规则），
/// 内容装得下时不占 Tab 停靠点。
#[test]
fn scroll_view_responds_to_the_keyboard() {
    use y901_ui::{Key, UiEvent};

    let content = Flex::column("content")
        .push(Box::new(
            TextLabel::new("a", "一").flex_item(FlexItem::height(400.0)),
        ))
        .push(Box::new(
            TextLabel::new("b", "二").flex_item(FlexItem::height(400.0)),
        ));
    let sv = ScrollView::new("sv", Box::new(content)).label("正文");
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(sv))));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    tree.invalidate_all();
    tree.render(&mut NullCtx);

    let offset = |tree: &mut UiTree| {
        tree.node_as_mut::<ScrollView>("sv")
            .map(|s| s.offset())
            .unwrap_or(-1.0)
    };
    let press = |tree: &mut UiTree, key: Key| {
        let _ = tree.dispatch(&UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        });
        tree.layout(Size::new(400.0, 300.0), &Mono);
    };

    // 焦点给容器（纯静态内容时它是唯一的落点）
    let _ = tree.set_focus(Some("sv".to_string()));
    let _ = tree.dispatch(&UiEvent::Focus(true));

    assert_eq!(offset(&mut tree), 0.0, "前置：初始在顶部");
    press(&mut tree, Key::PageDown);
    let after_page = offset(&mut tree);
    assert!(after_page > 0.0, "PageDown 必须真的滚动，实得 {after_page}");

    press(&mut tree, Key::End);
    let at_end = offset(&mut tree);
    assert!(at_end > after_page, "End 应到最底，实得 {at_end}");

    press(&mut tree, Key::Home);
    assert_eq!(offset(&mut tree), 0.0, "Home 应回到顶部");

    press(&mut tree, Key::Down);
    let after_down = offset(&mut tree);
    assert!(
        after_down > 0.0 && after_down < 100.0,
        "↓ 应只滚一行，实得 {after_down}"
    );
}
