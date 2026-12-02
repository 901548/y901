//! **输入通道矩阵**：每个交互控件都必须同时支持 鼠标 / 键盘 / 焦点 / 无障碍动作。
//!
//! 为什么要有这张表：2026-11-29 连续三轮在"滚动"上找到 bug，事后看都是同一个形状 ——
//! **能力只挂在一条输入路径上**：
//!
//! | 缺口 | 表现 |
//! |---|---|
//! | `TreeView` 有滚动链、`Table`/`ListView` 没有 | 内层滚到底后外层滚不动（滚动陷阱） |
//! | 滚轮有、键盘没有 | 纯静态页面的 `ScrollView` 键盘完全不能滚 |
//! | 鼠标有、Tab 序没有 | `NumberInput`/`ListView` 焦点拿不到，键盘用户用不了 |
//! | 焦点有、键盘没有 | `Button` 能 Tab 到、按 Enter/Space 毫无反应 |
//!
//! 靠"想起来查"抓这类问题不可靠，所以把期望写成表，让缺失**自动失败**。
//!
//! 表里刻意保留了几行"不可交互"（`TextLabel`/`Badge`/`ProgressBar`…）：
//! 它们是展示型控件，不该进 Tab 序；写进来是为了守住"别哪天悄悄变成可聚焦"。

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Constraints, EventCtx, EventResult, Key, Modifiers, Rect, Size, TextMetrics, TextStyle,
    UiEvent, Widget,
};
use y901_widgets::{
    Alert, AlertKind, Badge, Button, Checkbox, ComboBox, ContextMenu, EmptyState, ErrorState,
    Image, ListView, MenuBar, MenuEntry, NumberInput, Popover, ProgressBar, RadioGroup, ScrollView,
    Slider, Spinner, SplitView, Switch, Table, TableColumn, TextArea, TextInput, TextLabel,
    TreeItem, TreeView, VerticalList,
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

fn arrange(w: &mut dyn Widget) -> Rect {
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(300.0, 200.0));
    let _ = w.measure(&Mono, c, &mut cache);
    let r = Rect::new(0.0, 0.0, 200.0, 60.0);
    w.arrange(r, &Mono, &mut cache);
    r
}

/// 期望值：`(名字, 可聚焦, 键盘响应, 有 a11y 动作, 虚拟子节点数)`。
///
/// `keyboard = false` 但对文本输入类控件是正常的：它们的输入走 `UiEvent::Text`，
/// 不是 `Key`（下面单独断言它们吃得下文本）。
const MATRIX: &[(&str, bool, bool, bool, usize)] = &[
    // ---- 可交互：必须可聚焦 + 键盘可用 ----
    ("Button", true, true, true, 0),
    ("Checkbox", true, true, true, 0),
    ("Switch", true, true, true, 0),
    ("Slider", true, true, true, 0),
    ("ComboBox", true, true, true, 0),
    // 单选组的动作在**虚拟 radio 子节点**上（每个选项可单独 Click 选中），
    // 组本身只提供名字与分组语义。
    ("RadioGroup", true, true, false, 2),
    ("Table", true, true, true, 2),
    ("TreeView", true, true, false, 1),
    ("ListView", true, true, true, 3),
    ("MenuBar", true, true, false, 1),
    ("SplitView", true, true, true, 0),
    // 文本输入类：可聚焦 + 有 a11y 动作，但键盘走 `UiEvent::Text`（下面单独验）
    ("NumberInput", true, false, true, 0),
    ("TextInput", true, false, true, 0),
    ("TextArea", true, false, true, 0),
    // ---- 展示型：不该可聚焦（守住"别哪天悄悄变成可聚焦"） ----
    // 文本标签暴露动作（外部工具可读取/定位），但它不该可聚焦、也不该自己处理键盘。
    ("TextLabel", false, false, true, 0),
    ("Badge", false, false, false, 0),
    ("ProgressBar", false, false, false, 0),
    ("Image", false, false, false, 0),
    ("Spinner", false, false, false, 0),
    ("Popover", false, false, false, 0),
    ("VerticalList", false, false, false, 0),
    // 右键菜单暴露 `select` 动作（与 `Menu` 一致），但自身不可聚焦 —— 键盘走菜单栏那条路径。
    ("ContextMenu", false, false, true, 0),
    ("Alert", false, false, true, 0),
    ("EmptyState", false, false, true, 0),
    ("ErrorState", false, false, true, 0),
    // `ScrollView` 视情况：内容放得下时不可聚焦（见专门的用例）
    ("ScrollView", false, false, true, 0),
];

/// 固定高度的占位控件：`TextLabel` 的 `FlexItem::height` 不参与 `ScrollView` 的
/// **无界高度测量**（flex 高度在 Flex 布局里生效），所以用它测"内容溢出"会得到 16px。
/// 这里用一个真的会报 600 高的占位件。
struct Spacer {
    id: &'static str,
    h: f32,
    rect: Rect,
}

impl Widget for Spacer {
    fn id(&self) -> &str {
        self.id
    }
    fn measure(&mut self, _m: &dyn TextMetrics, c: Constraints, _cache: &mut LayoutCache) -> Size {
        c.constrain(Size::new(c.max.w, self.h))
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
    fn a11y_virtual_children(&self) -> Vec<y901_ui::NodeInfo> {
        Vec::new()
    }
    fn render(&mut self, _c: &mut dyn y901_ui::RenderCtx) {}
    fn semantics(&self) -> y901_ui::Semantics {
        y901_ui::Semantics::default()
    }
}
fn build(name: &str) -> Box<dyn Widget> {
    match name {
        "Button" => Box::new(Button::new("w", "确定")),
        "Checkbox" => Box::new(Checkbox::new("w", "启用", false)),
        "Switch" => Box::new(Switch::new("w", false)),
        "Slider" => Box::new(Slider::new("w", 0.5)),
        "NumberInput" => Box::new(NumberInput::new("w", 1.0)),
        "TextInput" => Box::new(TextInput::new("w").with_text("x")),
        "TextArea" => Box::new(TextArea::new("w").with_text("x")),
        "ComboBox" => Box::new(ComboBox::new("w", vec!["a", "b"])),
        "RadioGroup" => Box::new(RadioGroup::new("w", vec!["a".into(), "b".into()], None)),
        "Table" => Box::new(
            Table::new("w")
                .column(TableColumn::fixed("a", 80.0))
                .row(vec!["x".into()]),
        ),
        "TreeView" => {
            let mut t = TreeView::new("w", vec![TreeItem::leaf("x")]);
            t.rebuild();
            Box::new(t)
        }
        "ListView" => {
            let mut l = ListView::new("w", 24.0);
            l.set_len(20);
            Box::new(l)
        }
        "ScrollView" => Box::new(ScrollView::new("w", Box::new(TextLabel::new("k", "内容")))),
        "ContextMenu" => Box::new(ContextMenu::new("w", vec!["x".into()]).on_select(|_, _| {})),
        "SplitView" => Box::new(SplitView::new(
            "w",
            y901_ui::Axis::Horizontal,
            Box::new(TextLabel::new("a", "左")),
            Box::new(TextLabel::new("b", "右")),
        )),
        "MenuBar" => {
            Box::new(MenuBar::new("w").menu(MenuEntry::new("文件", vec!["x".into()], "a")))
        }
        "VerticalList" => {
            Box::new(VerticalList::new("w").push(Box::new(TextLabel::new("i", "项"))))
        }
        "TextLabel" => Box::new(TextLabel::new("w", "文字")),
        "Badge" => Box::new(Badge::new("w", "新")),
        "ProgressBar" => Box::new(ProgressBar::new("w", 0.3)),
        "Alert" => Box::new(Alert::new("w", AlertKind::Warning, "注意").on_dismiss(
            y901_ui::Command::app("alert:dismiss", y901_ui::json::Json::Null),
        )),
        "EmptyState" => Box::new(EmptyState::new("w", "空").action(
            "创建",
            y901_ui::Command::app("empty_state:create", y901_ui::json::Json::Null),
        )),
        "ErrorState" => Box::new(ErrorState::new("w", "错").action(
            "重试",
            y901_ui::Command::app("error_state:retry", y901_ui::json::Json::Null),
        )),
        "Image" => Box::new(Image::from_rgba("w", 2, 2, &[0u8; 16])),
        "Spinner" => Box::new(Spinner::new("w")),
        "Popover" => Box::new(Popover::new("w", Rect::ZERO, || {
            Box::new(TextLabel::new("c", "x"))
        })),
        other => panic!("矩阵里没有为 {other} 提供构造函数"),
    }
}

/// 键盘是否被消费（`Enter` / `Space` / `↓` / `→` 任一）。
fn keyboard_hits(w: &mut dyn Widget) -> bool {
    [Key::Enter, Key::Char(' '), Key::Down, Key::Right]
        .iter()
        .any(|k| {
            let mut ctx = EventCtx::new(None, Size::new(300.0, 200.0));
            w.event(
                &mut ctx,
                &UiEvent::Key {
                    key: *k,
                    modifiers: Modifiers::default(),
                },
            ) != EventResult::Ignored
        })
}

#[test]
fn every_interactive_widget_covers_the_input_channels_it_promises() {
    let mut failures = Vec::new();
    for &(name, want_focus, want_kb, want_action, want_virtual) in MATRIX {
        let mut w = build(name);
        let _ = arrange(w.as_mut());
        let sem = w.semantics();
        let virtuals = w.a11y_virtual_children();

        let got_focus = w.focusable();
        if got_focus != want_focus {
            failures.push(format!("{name}: focusable={got_focus}，期望 {want_focus}"));
        }
        let got_kb = keyboard_hits(w.as_mut());
        // 键盘断言只在"期望可聚焦"的控件上做：不可聚焦的控件根本收不到键
        if want_focus && got_kb != want_kb {
            failures.push(format!("{name}: 键盘响应={got_kb}，期望 {want_kb}"));
        }
        let got_action = !sem.actions.is_empty();
        if got_action != want_action {
            failures.push(format!(
                "{name}: a11y 动作={got_action}，期望 {want_action}"
            ));
        }
        let got_virtual = virtuals.len();
        if got_virtual != want_virtual {
            failures.push(format!(
                "{name}: 虚拟子节点={got_virtual}，期望 {want_virtual}（虚拟化行的无障碍导出）"
            ));
        }
        if want_virtual > 0 && !virtuals.iter().any(|n| !n.semantics.actions.is_empty()) {
            failures.push(format!(
                "{name}: 导出了 {want_virtual} 个虚拟子节点，但没有任何一个暴露 a11y 动作"
            ));
        }
        if !sem.exposed_to_ai {
            failures.push(format!("{name}: 没有 exposed_to_ai —— 读屏器看不到它"));
        }
    }
    assert!(
        failures.is_empty(),
        "输入通道矩阵有 {} 项不符合期望：\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

/// 文本输入类控件必须吃得下 `UiEvent::Text`（它们的"键盘"走这条通道）。
#[test]
fn text_widgets_accept_text_input() {
    for name in ["TextInput", "TextArea", "NumberInput"] {
        let mut w = build(name);
        let _ = arrange(w.as_mut());
        let mut ctx = EventCtx::new(None, Size::new(300.0, 200.0));
        // 先给焦点：`NumberInput` 只在聚焦时接受文本（这是它的契约，不是缺陷）
        let _ = w.event(&mut ctx, &UiEvent::Focus(true));
        let r = w.event(&mut ctx, &UiEvent::Text("7".to_string()));
        assert_ne!(
            r,
            EventResult::Ignored,
            "{name} 应接受 `UiEvent::Text`（否则键盘输入不进去）"
        );
    }
}

/// `ScrollView`：内容溢出时**必须**可聚焦（否则纯静态页面键盘用户滚不动）。
#[test]
fn scroll_view_becomes_focusable_only_when_it_overflows() {
    // 内容装得下 → 不占 Tab 停靠点
    let mut short = ScrollView::new(
        "s1",
        Box::new(Spacer {
            id: "sp2",
            h: 20.0,
            rect: Rect::ZERO,
        }),
    );
    let _ = arrange(&mut short);
    assert!(!Widget::focusable(&short), "内容装得下时不该可聚焦");

    // 内容溢出 → 可聚焦 + 键盘能滚
    let mut tall = ScrollView::new(
        "s2",
        Box::new(Spacer {
            id: "sp",
            h: 600.0,
            rect: Rect::ZERO,
        }),
    );
    // 直接用真实尺寸布局（`arrange()` 助手只给 60px 高，装不下 600 内容就测不出"溢出"）
    let mut cache = LayoutCache::new();
    let c = Constraints::loose(Size::new(300.0, 200.0));
    let _ = Widget::measure(&mut tall, &Mono, c, &mut cache);
    let r = Rect::new(0.0, 0.0, 300.0, 200.0);
    Widget::arrange(&mut tall, r, &Mono, &mut cache);
    assert!(Widget::focusable(&tall), "内容溢出时必须可聚焦");
    let mut ctx = EventCtx::new(None, Size::new(300.0, 200.0));
    let before = Widget::semantics(&tall)
        .state
        .get("offset")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let _ = Widget::event(
        &mut tall,
        &mut ctx,
        &UiEvent::Key {
            key: Key::PageDown,
            modifiers: Modifiers::default(),
        },
    );
    let after = Widget::semantics(&tall)
        .state
        .get("offset")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    assert!(
        after > before,
        "溢出时 PageDown 必须真的滚动（{before} → {after}）"
    );
    let _ = r;
}
