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
    Axis, Constraints, EventCtx, EventResult, FlexItem, Json, Key, Modifiers, Rect, Size,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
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

fn dispatch_action(sv: &mut SplitView, name: &str, args: Json) -> EventResult {
    let mut ctx = EventCtx::new(None, Size::new(600.0, 400.0));
    Widget::event(
        sv,
        &mut ctx,
        &UiEvent::Action {
            name: name.to_string(),
            args,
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
    assert_eq!(
        sem.orientation,
        Some(Axis::Vertical),
        "左右分栏的分隔条应报垂直方向"
    );
    assert_eq!(sem.value_step, Some(0.02));
    for expected in ["click", "step", "set_ratio"] {
        assert!(
            sem.actions.iter().any(|action| action.name == expected),
            "缺少无障碍动作 {expected}"
        );
    }

    let mut vertical = make(Axis::Vertical);
    arrange(&mut vertical, 600.0, 400.0);
    assert_eq!(
        Widget::semantics(&vertical).orientation,
        Some(Axis::Horizontal),
        "上下分栏的分隔条应报水平方向"
    );
}

#[test]
fn accessibility_actions_step_set_ratio_and_clamp() {
    let mut sv = make(Axis::Horizontal);
    arrange(&mut sv, 600.0, 400.0);
    assert!((sv.current_ratio() - 0.28).abs() < 1e-6);

    assert_eq!(
        dispatch_action(&mut sv, "step", Json::obj().set("delta", 1.0)),
        EventResult::Relayout
    );
    assert!((sv.current_ratio() - 0.30).abs() < 1e-6);

    assert_eq!(
        dispatch_action(&mut sv, "set_ratio", Json::obj().set("ratio", 0.5)),
        EventResult::Relayout
    );
    assert!((sv.current_ratio() - 0.5).abs() < 1e-6);

    // 600px 宽、第二栏最小 200px → 比例上限 2/3。
    assert_eq!(
        dispatch_action(&mut sv, "set_ratio", Json::obj().set("ratio", 2.0)),
        EventResult::Relayout
    );
    assert!((sv.current_ratio() - 2.0 / 3.0).abs() < 1e-6);
    assert_eq!(
        dispatch_action(&mut sv, "step", Json::obj().set("delta", 1.0)),
        EventResult::Ignored,
        "已到边界时不能持续触发重排"
    );

    for (name, args) in [
        ("set_ratio", Json::obj().set("ratio", f64::NAN)),
        ("set_ratio", Json::obj().set("ratio", "half")),
        ("step", Json::obj().set("delta", f64::INFINITY)),
        ("step", Json::obj().set("delta", "one")),
    ] {
        assert_eq!(
            dispatch_action(&mut sv, name, args),
            EventResult::Ignored,
            "{name} 的非法参数必须被拒绝"
        );
    }
    assert!((sv.current_ratio() - 2.0 / 3.0).abs() < 1e-6);
}

#[test]
fn click_action_focuses_the_splitter() {
    let mut tree = UiTree::new(Box::new(make(Axis::Horizontal)));
    tree.layout(Size::new(600.0, 400.0), &Mono);

    let click = UiEvent::Action {
        name: "click".to_string(),
        args: Json::Null,
    };
    assert_eq!(
        tree.dispatch_to("split", &click),
        EventResult::Handled,
        "读屏器默认激活应被处理"
    );
    assert_eq!(tree.focus(), Some("split"));
}

#[test]
fn value_actions_focus_the_splitter() {
    let mut sv = make(Axis::Horizontal);
    arrange(&mut sv, 600.0, 400.0);

    let mut step_ctx = EventCtx::new(None, Size::new(600.0, 400.0));
    assert_eq!(
        Widget::event(
            &mut sv,
            &mut step_ctx,
            &UiEvent::Action {
                name: "step".to_string(),
                args: Json::obj().set("delta", 1.0),
            }
        ),
        EventResult::Relayout
    );
    assert_eq!(step_ctx.focus_request.as_deref(), Some("split"));

    let mut set_ctx = EventCtx::new(None, Size::new(600.0, 400.0));
    assert_eq!(
        Widget::event(
            &mut sv,
            &mut set_ctx,
            &UiEvent::Action {
                name: "set_ratio".to_string(),
                args: Json::obj().set("ratio", 0.5),
            }
        ),
        EventResult::Relayout
    );
    assert_eq!(set_ctx.focus_request.as_deref(), Some("split"));

    let mut invalid_ctx = EventCtx::new(None, Size::new(600.0, 400.0));
    assert_eq!(
        Widget::event(
            &mut sv,
            &mut invalid_ctx,
            &UiEvent::Action {
                name: "set_ratio".to_string(),
                args: Json::obj().set("ratio", f64::NAN),
            }
        ),
        EventResult::Ignored
    );
    assert!(invalid_ctx.focus_request.is_none());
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
