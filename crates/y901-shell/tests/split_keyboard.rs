//! **`SplitView` 键盘可达性**：分隔条不能只能用鼠标拖。
//!
//! 缺口（2026-11-29）：`SplitView` 之前
//! ① `focusable()` 默认 `false` —— 键盘拿不到焦点；
//! ② 事件里只有 `MouseDown/Move/Up`，**完全没有键盘** —— 键盘用户无法调整两栏大小；
//! ③ 语义里 `label` 硬编码英文 `"split"`，且没有值/范围/动作（读屏器念不出当前比例）。
//!
//! 现在：`←/→`（水平分栏）或 `↑/↓`（垂直分栏）按 2% 调整，`Home/End` 到两端，
//! 夹紧规则与拖拽**完全一致**（不会出现"键盘能到、鼠标到不了"的位置）。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Axis, Constraints, EventCtx, EventResult, FlexItem, Key, Modifiers, Rect, Size, TextMetrics,
    TextStyle, UiEvent, Widget,
};
use y901_widgets::{combo_box::ComboBox, split::SplitView, TextLabel};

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

fn make(axis: Axis) -> SplitView {
    SplitView::new(
        "split",
        axis,
        Box::new(TextLabel::new("a", "左").flex_item(FlexItem::fill())),
        Box::new(TextLabel::new("b", "右").flex_item(FlexItem::fill())),
    )
    .label("分栏")
}

fn arrange(sv: &mut SplitView, w: f32, h: f32) {
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(w, h));
    let _ = Widget::measure(sv, &Mono, c, &mut cache);
    Widget::arrange(sv, Rect::new(0.0, 0.0, w, h), &Mono, &mut cache);
}

fn press(sv: &mut SplitView, key: Key) -> EventResult {
    let mut ctx = EventCtx::new(None, Size::new(600.0, 400.0));
    Widget::event(
        sv,
        &mut ctx,
        &UiEvent::Key {
            key,
            modifiers: Modifiers::default(),
        },
    )
}

#[test]
fn splitter_is_focusable_and_has_separator_semantics() {
    let mut sv = make(Axis::Horizontal);
    arrange(&mut sv, 600.0, 400.0);
    assert!(Widget::focusable(&sv), "分隔条必须可聚焦（键盘要能调）");

    let sem = Widget::semantics(&sv);
    assert!(
        sem.exposed_to_ai && !sem.label.is_empty(),
        "语义里要有名字（{:?}）",
        sem.label
    );
    assert!(
        sem.value_range.is_some(),
        "分隔条应报值域（读屏器念得出百分比）"
    );
    assert!(
        sem.actions.iter().any(|a| a.name == "set_ratio"),
        "应暴露 set_ratio 动作，实得 {:?}",
        sem.actions
            .iter()
            .map(|a| a.name.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn arrow_keys_adjust_the_ratio_along_the_split_axis() {
    let mut sv = make(Axis::Horizontal);
    arrange(&mut sv, 600.0, 400.0);
    let before = sv.current_ratio();

    assert_eq!(
        press(&mut sv, Key::Right),
        EventResult::Relayout,
        "水平分栏：→ 应调整比例"
    );
    let after = sv.current_ratio();
    assert!(after > before, "→ 应增大第一栏比例（{before} → {after}）");

    assert_eq!(
        press(&mut sv, Key::Left),
        EventResult::Relayout,
        "← 应调回去"
    );
    assert!((sv.current_ratio() - before).abs() < 1e-4, "← 应回到原值");

    // 垂直分栏用 ↑/↓，不是 ←/→
    let mut vs = make(Axis::Vertical);
    arrange(&mut vs, 600.0, 400.0);
    assert_eq!(
        press(&mut vs, Key::Down),
        EventResult::Relayout,
        "垂直分栏：↓ 应调整比例"
    );
    assert_eq!(
        press(&mut vs, Key::Right),
        EventResult::Ignored,
        "垂直分栏：→ 不应处理（那是水平分栏的键）"
    );
}

#[test]
fn home_and_end_respect_the_minimum_sizes() {
    let mut sv = make(Axis::Horizontal).min_sizes(120.0, 200.0);
    arrange(&mut sv, 600.0, 400.0);

    let _ = press(&mut sv, Key::End);
    let max = sv.current_ratio();
    // 两栏最小 120 + 200 = 320 < 600，所以右侧至少留 200/600 ≈ 0.333
    assert!(
        max <= 1.0 - 200.0 / 600.0 + 1e-3,
        "End 不能越过第二栏最小宽（实得 {max}）"
    );

    let _ = press(&mut sv, Key::Home);
    let min = sv.current_ratio();
    assert!(
        min >= 120.0 / 600.0 - 1e-3,
        "Home 不能越过第一栏最小宽（实得 {min}）"
    );
    // 再按一次不改动 → 放行（滚动链同样的规则）
    assert_eq!(
        press(&mut sv, Key::Home),
        EventResult::Ignored,
        "已到边界时应返回 Ignored 让外层处理"
    );
    let _ = (ComboBox::new("x", vec!["a"]), FlexItem::fill());
}
