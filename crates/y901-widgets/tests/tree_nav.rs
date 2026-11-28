//! **`TreeView` 键盘导航必须让用户"看得见"**。
//!
//! 这条性质抓到一个真 bug（2026-11-29）：`↑/↓/←/→` 只改 `selected`，**不调整滚动偏移** ——
//! 选中行一旦移出视口，用户完全看不见自己选的是哪一行，键盘操作失去反馈。
//! 表格那边早就有 `scroll_selected_into_view`，树视图漏了。
//!
//! 顺带补上 `Home` / `End`（跳到首/末行并按同样规则滚进视口）。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, Key, Modifiers, Rect, Size, TextMetrics, TextStyle, UiEvent, Widget,
};
use y901_widgets::{TreeItem, TreeView};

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

fn arrange(tv: &mut TreeView, w: f32, h: f32) {
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(w, h));
    let _ = Widget::measure(tv, &Mono, c, &mut cache);
    Widget::arrange(tv, Rect::new(0.0, 0.0, w, h), &Mono, &mut cache);
}

fn press(tv: &mut TreeView, key: Key) {
    let mut ctx = EventCtx::new(None, Size::new(300.0, 120.0));
    let _ = Widget::event(
        tv,
        &mut ctx,
        &UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        },
    );
}

#[test]
fn down_arrow_keeps_the_selected_row_inside_the_viewport() {
    let roots: Vec<TreeItem> = (0..40).map(|i| TreeItem::leaf(format!("项{i}"))).collect();
    let mut tv = TreeView::new("tv", roots);
    tv.rebuild();
    arrange(&mut tv, 300.0, 120.0); // 视口只装得下几行
    for step in 0..20 {
        press(&mut tv, Key::Down);
        arrange(&mut tv, 300.0, 120.0);
        let sel = tv.selected().map(|p| p[0]).expect("应有选中行");
        let r = tv.row_rect(sel).expect("选中行应有矩形");
        let viewport = Rect::new(0.0, 0.0, 300.0, 120.0);
        assert!(
            r.y >= viewport.y - 0.5 && r.y + r.h <= viewport.bottom() + 0.5,
            "第 {step} 次 ↓ 后，选中行 {sel} 的矩形 {r:?} 不在视口 {viewport:?} 内 —— 用户看不见自己选的是什么"
        );
    }
}
/// `Home` / `End` 跳到首/末行，并且同样滚进视口。
#[test]
fn home_and_end_jump_and_scroll_into_view() {
    let roots: Vec<TreeItem> = (0..40).map(|i| TreeItem::leaf(format!("项{i}"))).collect();
    let mut tv = TreeView::new("tv", roots);
    tv.rebuild();
    arrange(&mut tv, 300.0, 120.0);

    press(&mut tv, Key::End);
    arrange(&mut tv, 300.0, 120.0);
    let sel = tv.selected().map(|p| p[0]).expect("End 后应有选中行");
    assert_eq!(sel, 39, "End 应选最后一行");
    let r = tv.row_rect(sel).expect("末行矩形");
    assert!(
        r.y >= -0.5 && r.y + r.h <= 120.5,
        "End 之后末行必须可见：{r:?}"
    );

    press(&mut tv, Key::Home);
    arrange(&mut tv, 300.0, 120.0);
    let sel = tv.selected().map(|p| p[0]).expect("Home 后应有选中行");
    assert_eq!(sel, 0, "Home 应选第一行");
    let r0 = tv.row_rect(0).expect("首行矩形");
    assert!(
        r0.y >= -0.5 && r0.y + r0.h <= 120.5,
        "Home 之后首行必须可见"
    );
}
