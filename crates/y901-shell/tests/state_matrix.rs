//! **状态一致性矩阵**：视觉态 / 语义 / 动作 三者必须同步。
//!
//! 与 `input_matrix` 互补：那张表管"有没有这条输入通道"，这张表管"通道走过之后，
//! 语义树里说的和控件真实状态是否一致"。读屏器只看得见语义，语义错 = 它在骗人。
//!
//! 每个用例都是**改状态 → 读语义**，不比对内部字段（内部字段本来就对，错的是导出）：
//!
//! | 状态 | 断言 |
//! |---|---|
//! | 禁用 | `sem.disabled == true` **且** `exposed_to_ai == true`（禁用 ≠ 不可见） |
//! | 勾选 | 切换后 `sem.checked` / `sem.value` 跟随 |
//! | 数值 | `set_value` 后 `sem.value` 跟随 |
//! | 选中 | 选中后 `Semantics::selected` / 值路径跟随 |
//! | 焦点 | `Focus(true)` 后语义里的 focused 跟随 |

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Key, Modifiers, Pos, Rect, Size, TextMetrics, TextStyle,
    UiEvent, Widget,
};
use y901_widgets::{
    Button, Checkbox, ListView, NumberInput, ProgressBar, Slider, Switch, Table, TableColumn,
    TextArea, TextInput, TreeItem, TreeView,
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

fn arrange(w: &mut dyn Widget) {
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(300.0, 400.0));
    let _ = w.measure(&Mono, c, &mut cache);
    w.arrange(Rect::new(0.0, 0.0, 300.0, 400.0), &Mono, &mut cache);
}

fn send(w: &mut dyn Widget, e: UiEvent) -> EventResult {
    let mut ctx = EventCtx::new(None, Size::new(300.0, 400.0));
    w.event(&mut ctx, &e)
}

/// **禁用 ≠ 不可见**：读屏器必须能念到"这个控件不可用"，而不是发现它凭空消失。
///
/// 这条抓到过真 bug（2026-11-29）：`NumberInput` 用 `exposed(!disabled)`，
/// 禁用后节点**从无障碍树里整个消失** —— 屏幕阅读器用户看到一个"什么都没有"的界面，
/// 而真实原因是控件被禁用了。`Button`/`TextInput`/`TextArea` 一直是对的。
#[test]
fn disabled_widgets_stay_visible_to_the_accessibility_tree() {
    let mut failures = Vec::new();

    let mut btn = Button::new("b", "确定").disabled(true);
    arrange(&mut btn);
    check_disabled("Button", &btn, &mut failures);

    let mut ni = NumberInput::new("n", 5.0).disabled(true);
    arrange(&mut ni);
    check_disabled("NumberInput", &ni, &mut failures);

    let mut ti = TextInput::new("t").with_text("x").disabled(true);
    arrange(&mut ti);
    check_disabled("TextInput", &ti, &mut failures);

    let mut ta = TextArea::new("a").with_text("x").disabled(true);
    arrange(&mut ta);
    check_disabled("TextArea", &ta, &mut failures);

    // 禁用控件不得响应输入（否则"看起来禁用、其实能用"）
    let mut btn2 = Button::new("b2", "确定").disabled(true);
    arrange(&mut btn2);
    let r = send(
        &mut btn2,
        UiEvent::MouseDown {
            pos: Pos::new(10.0, 10.0),
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        },
    );
    if r != EventResult::Ignored {
        failures.push("Button(disabled) 仍响应鼠标".to_string());
    }
    if EventResult::Ignored
        != send(
            &mut btn2,
            UiEvent::Key {
                key: Key::Enter,
                modifiers: Modifiers::default(),
            },
        )
    {
        failures.push("Button(disabled) 仍响应键盘".to_string());
    }

    assert!(
        failures.is_empty(),
        "禁用态语义不一致：\n  {}",
        failures.join("\n  ")
    );
}

fn check_disabled(name: &str, w: &dyn Widget, failures: &mut Vec<String>) {
    let sem = w.semantics();
    if !sem.exposed_to_ai {
        failures.push(format!(
            "{name}(disabled): 从无障碍树里消失了（禁用 ≠ 不可见）"
        ));
    }
    if !sem.disabled {
        failures.push(format!("{name}(disabled): 语义没报 disabled=true"));
    }
}

/// 勾选类：切换后 `sem.checked` 与 `sem.value` 必须跟随。
#[test]
fn toggle_state_follows_the_widget() {
    let mut cb = Checkbox::new("c", "启用", false);
    arrange(&mut cb);
    assert_eq!(cb.semantics().checked, Some(false), "初始未勾选");
    let _ = send(
        &mut cb,
        UiEvent::Key {
            key: Key::Char(' '),
            modifiers: Modifiers::default(),
        },
    );
    let sem = cb.semantics();
    assert_eq!(sem.checked, Some(true), "空格后应勾选");
    assert_eq!(sem.value, "true", "value 应跟随勾选态");

    let mut sw = Switch::new("s", true);
    arrange(&mut sw);
    assert_eq!(sw.semantics().checked, Some(true), "初始开启");
    let _ = send(
        &mut sw,
        UiEvent::Key {
            key: Key::Enter,
            modifiers: Modifiers::default(),
        },
    );
    let sem = sw.semantics();
    assert_eq!(sem.checked, Some(false), "Enter 后应关闭");
    assert_eq!(sem.value, "off", "value 应跟随开关态");
}

/// 数值类：`set_value` 之后语义里的 value 必须跟随（读屏器念的就是它）。
#[test]
fn value_state_follows_the_widget() {
    let mut sl = Slider::new("sl", 0.2);
    arrange(&mut sl);
    assert_eq!(sl.semantics().value, "0.20", "初始值");
    sl.set_value(0.75);
    assert_eq!(sl.semantics().value, "0.75", "set_value 后语义应跟随");

    let mut pb = ProgressBar::new("p", 0.1);
    arrange(&mut pb);
    pb.set_value(0.9);
    assert_eq!(pb.semantics().value, "0.90", "进度语义应跟随");

    let mut ni = NumberInput::new("n", 5.0);
    arrange(&mut ni);
    ni.set_value(42.0);
    assert_eq!(ni.semantics().value, "42", "数值输入语义应跟随");
}

/// 选中类：选中之后容器语义里的 `selected` 必须跟随，且**虚拟子项**也要标出来。
#[test]
fn selection_state_follows_the_widget() {
    // Table
    let mut t = Table::new("t")
        .column(TableColumn::fixed("a", 100.0))
        .row(vec!["x".into()])
        .row(vec!["y".into()]);
    arrange(&mut t);
    t.select(Some(1));
    let sem = t.semantics();
    assert_eq!(
        sem.state.get("selected").and_then(|v| v.as_f64()),
        Some(1.0),
        "表格容器应报 selected=1"
    );
    let kids = t.a11y_virtual_children();
    let mut selected_rows = kids
        .iter()
        .filter(|row| row.semantics.selected == Some(true));
    let selected = selected_rows.next().expect("虚拟行里应有一行被选中");
    assert_eq!(
        selected
            .semantics
            .props
            .iter()
            .find(|(key, _)| key == "index")
            .map(|(_, value)| value.as_str()),
        Some("1"),
        "选中的虚拟行应是数据下标 1"
    );
    assert_eq!(
        selected_rows.count(),
        0,
        "虚拟行里应恰好有一行带标准 selected 状态"
    );

    // ListView
    let mut lv = ListView::new("lv", 24.0);
    lv.set_len(10);
    arrange(&mut lv);
    let _ = send(
        &mut lv,
        UiEvent::Key {
            key: Key::Down,
            modifiers: Modifiers::default(),
        },
    );
    assert_eq!(
        lv.semantics()
            .state
            .get("selected")
            .and_then(|v| v.as_f64()),
        Some(0.0),
        "列表容器应报 selected=0"
    );

    // TreeView：选择通过 value（路径）表达 + 项上带 selected
    let mut tv = TreeView::new("tv", vec![TreeItem::leaf("a"), TreeItem::leaf("b")]);
    tv.rebuild();
    arrange(&mut tv);
    let _ = send(
        &mut tv,
        UiEvent::Key {
            key: Key::Down,
            modifiers: Modifiers::default(),
        },
    );
    let kids = tv.a11y_virtual_children();
    assert!(
        kids.iter()
            .any(|i| i.semantics.state.get("selected").is_some()),
        "树项里应有一项带 selected 状态"
    );
}

/// 焦点：`Focus(true)` 之后语义里的 focused 必须跟随。
#[test]
fn focus_state_follows_the_widget() {
    let mut ti = TextInput::new("t").with_text("x");
    arrange(&mut ti);
    assert!(!ti.semantics().focused, "初始未聚焦");
    let _ = send(&mut ti, UiEvent::Focus(true));
    assert!(ti.semantics().focused, "Focus(true) 后语义应跟随");
    assert_eq!(
        ti.semantics()
            .props
            .iter()
            .find(|(k, _)| k == "focused")
            .map(|(_, v)| v.as_str()),
        Some("true"),
        "props 里的 focused 也要跟随"
    );
}
