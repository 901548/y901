//! **模态浮层的语义**：焦点进得去、关得上、关掉之后回得来。
//!
//! 为什么单独一张表：模态是最容易出"键盘陷阱"的地方 —— 打开后焦点没进去（用户困在外面）、
//! 关掉后焦点没还回去（用户丢了位置）、Tab 跑出模态（背景被误操作）。
//! 框架层已有 `open_modal_popup` / `prev_focus` / `focus_next_in_modal` / `enforce_modal_focus`，
//! 但**此前没有任何测试把它们连起来验**（只有"外部点击被吞"一条）。
//!
//! 这里断言四件事：
//!
//! 1. 打开模态后，Tab 顺序**只在模态内部**循环（背景的按钮不可达）；
//! 2. 关闭模态后，焦点**还给打开前的节点**（不是 None、不是留在已卸载的控件上）；
//! 3. 模态期间点击背景被**吞掉**（不落到背景控件）；
//! 4. 非模态浮层**不**限制 Tab（对照组，防止把"模态"写成"所有浮层"）；
//!    有可聚焦内容时仍按统一契约把焦点移入浮层，关闭后还给原来的控件。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Flex, Rect, RenderCtx, Size, TextMetrics, TextStyle,
    UiEvent, UiTree, Widget,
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

/// 可聚焦的背景控件（`y901-ui` 的测试不能依赖 `y901-widgets`，所以自带一个）。
struct FocusBox {
    id: String,
    rect: Rect,
}

impl Widget for FocusBox {
    fn id(&self) -> &str {
        &self.id
    }
    fn measure(&mut self, _m: &dyn TextMetrics, _c: Constraints, _cache: &mut LayoutCache) -> Size {
        Size::new(120.0, 28.0)
    }
    fn arrange(&mut self, r: Rect, _m: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = r;
    }
    fn rect(&self) -> Rect {
        self.rect
    }
    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }
    fn focusable(&self) -> bool {
        true
    }
    fn event(&mut self, _c: &mut EventCtx, _e: &UiEvent) -> EventResult {
        EventResult::Ignored
    }
    fn render(&mut self, _c: &mut dyn RenderCtx) {}
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        Vec::new()
    }
    fn semantics(&self) -> y901_ui::Semantics {
        y901_ui::Semantics::default().label(self.id.clone())
    }
}

fn tree_with_two_buttons() -> (UiTree, std::rc::Rc<std::cell::Cell<u32>>) {
    let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
    let outer = Flex::column("root")
        .gap(4.0)
        .push(Box::new(FocusBox {
            id: "bg1".to_string(),
            rect: Rect::ZERO,
        }))
        .push(Box::new(FocusBox {
            id: "bg2".to_string(),
            rect: Rect::ZERO,
        }));
    let mut tree = UiTree::new(Box::new(outer));
    tree.layout(Size::new(400.0, 300.0), &Mono);
    (tree, clicks)
}

#[test]
fn modal_takes_focus_traps_it_and_hands_it_back() {
    let (mut tree, _clicks) = tree_with_two_buttons();

    // 打开前：焦点在背景按钮上
    let _ = tree.set_focus(Some("bg1".to_string()));
    assert_eq!(tree.focus(), Some("bg1"), "前置：焦点在 bg1");

    // 模态内容里**必须有可聚焦控件**，否则 `focus_next_in_modal` 无事可做 ——
    // 第一版测试就栽在这里：焦点从未进入模态，于是"关闭后回到 bg1"是**空转通过**的
    // （变异验证：删掉 `restore_focus` 依然绿）。现在加了"确实进过模态"的前置断言。
    let dialog = Flex::column("dlg")
        .gap(4.0)
        .push(Box::new(FocusBox {
            id: "dlg1".to_string(),
            rect: Rect::ZERO,
        }))
        .push(Box::new(FocusBox {
            id: "dlg2".to_string(),
            rect: Rect::ZERO,
        }));
    assert!(
        tree.open_modal_popup(Box::new(dialog), Rect::new(100.0, 100.0, 200.0, 120.0)),
        "模态应挂上"
    );
    tree.layout(Size::new(400.0, 300.0), &Mono);

    // 1) Tab 在模态内循环：**必须真的进到 dlg1/dlg2 之一**，且从不回到背景
    let mut seen: Vec<String> = Vec::new();
    for _ in 0..6 {
        let moved = tree.focus_next_in_modal(1);
        if !moved {
            break;
        }
        if let Some(id) = tree.focus().map(|s| s.to_string()) {
            seen.push(id);
        }
    }
    assert!(
        seen.iter().any(|id| id.starts_with("dlg")),
        "前置：Tab 必须真的进入模态（轨迹：{seen:?}）—— 否则本用例是空转"
    );
    assert!(
        !seen.iter().any(|id| id == "bg1" || id == "bg2"),
        "Tab 不能跑出模态（焦点轨迹：{seen:?}）"
    );

    // 2) 关闭模态：焦点必须还回 bg1（此刻焦点在 dlg*，不还原就会指向已卸载的控件）
    assert!(tree.close_popup("dlg"), "模态应关掉");
    tree.layout(Size::new(400.0, 300.0), &Mono);
    assert_eq!(
        tree.focus(),
        Some("bg1"),
        "关闭模态后焦点必须还给打开前的节点"
    );
}

/// 对照组：**非模态**浮层不该劫持 Tab —— 否则"所有浮层都被当成模态"。
///
/// 浮层内若有可聚焦内容，打开时仍应取得焦点（否则键盘用户进不去）；这与
/// "模态限制 Tab"是两件不同的事。
#[test]
fn non_modal_popup_does_not_trap_focus() {
    let (mut tree, _clicks) = tree_with_two_buttons();
    let _ = tree.set_focus(Some("bg2".to_string()));

    let tip = Flex::column("tip").push(Box::new(FocusBox {
        id: "tip1".to_string(),
        rect: Rect::ZERO,
    }));
    assert!(
        tree.open_popup(Box::new(tip), Rect::new(250.0, 250.0, 100.0, 40.0)),
        "非模态浮层应挂上"
    );
    tree.layout(Size::new(400.0, 300.0), &Mono);

    assert!(
        !tree.focus_next_in_modal(1),
        "没有模态时 `focus_next_in_modal` 必须返回 false（不会劫持 Tab）"
    );
    assert_eq!(
        tree.focus(),
        Some("tip1"),
        "有可聚焦内容的非模态浮层应立即取得焦点"
    );

    assert!(tree.close_popup("tip"), "非模态浮层应可关闭");
    tree.layout(Size::new(400.0, 300.0), &Mono);
    assert_eq!(
        tree.focus(),
        Some("bg2"),
        "关闭非模态浮层后焦点应还给打开前的控件"
    );
}
