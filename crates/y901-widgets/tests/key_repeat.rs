//! 自动重复（KeyRepeat）必须进入控件行为，但**只对导航/增量编辑生效**。
//!
//! 旧实现把重复按下转成 `UiEvent::KeyRepeat` 后，绝大多数控件只匹配
//! `UiEvent::Key`：Win32/Web 上长按退格、方向键毫无反应；同时如果粗暴地把
//! 重复当成普通按键，长按 Enter/Space 又会重复提交命令或反复切换状态。

use std::cell::Cell;
use std::rc::Rc;

use y901_ui::{Command, Flex, Key, Modifiers, Size, TextMetrics, TextStyle, UiEvent, UiTree};
use y901_widgets::{Button, Checkbox, ListView, Switch, TextArea, TextInput};

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        20.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

fn key_repeat(key: Key) -> UiEvent {
    UiEvent::KeyRepeat {
        key,
        modifiers: Modifiers::default(),
    }
}

fn key(key: Key) -> UiEvent {
    UiEvent::Key {
        key,
        modifiers: Modifiers::default(),
    }
}

fn node<'a>(value: &'a y901_ui::NodeInfo, id: &str) -> Option<&'a y901_ui::NodeInfo> {
    if value.id == id {
        return Some(value);
    }
    value.children.iter().find_map(|child| node(child, id))
}

fn layout(tree: &mut UiTree) {
    tree.layout(Size::new(480.0, 320.0), &Mono);
}

#[test]
fn text_input_repeats_navigation_and_deletion_but_not_enter_or_chars() {
    let input = TextInput::new("input").with_text("abcd");
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(input))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("input".to_string())).is_ok());

    tree.dispatch_to("input", &key_repeat(Key::Backspace));
    tree.dispatch_to("input", &key_repeat(Key::Backspace));
    let snap = tree.snapshot();
    let input = node(&snap, "input").expect("输入框");
    assert_eq!(input.semantics.value, "ab", "长按退格应连续删除");

    // 字符由 Text 事件提交；重复的 Key/KeyRepeat 不得自己插入文本。
    tree.dispatch_to("input", &key_repeat(Key::Char('x')));
    // 回车在单行输入里是一次性动作，长按不能产生副作用。
    tree.dispatch_to("input", &key_repeat(Key::Enter));
    let snap = tree.snapshot();
    let input = node(&snap, "input").expect("输入框");
    assert_eq!(input.semantics.value, "ab");
}

#[test]
fn text_area_repeats_backspace_and_ignores_repeated_enter() {
    let area = TextArea::new("area").with_text("abc");
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(area))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("area".to_string())).is_ok());

    tree.dispatch_to("area", &key_repeat(Key::Backspace));
    let snap = tree.snapshot();
    let area = node(&snap, "area").expect("多行输入");
    assert_eq!(area.semantics.value, "ab");

    tree.dispatch_to("area", &key_repeat(Key::Enter));
    let snap = tree.snapshot();
    let area = node(&snap, "area").expect("多行输入");
    assert_eq!(area.semantics.value, "ab", "长按回车不能连续插入换行");
}

#[test]
fn list_view_repeats_arrow_navigation_but_not_enter_activation() {
    let picked = Rc::new(Cell::new(usize::MAX));
    let cb = picked.clone();
    let list = ListView::from_strings(
        "list",
        (0..5).map(|i| format!("row {i}")).collect::<Vec<_>>(),
    )
    .on_row_selected(move |index| cb.set(index));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(list))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("list".to_string())).is_ok());

    tree.dispatch_to("list", &key_repeat(Key::Down));
    tree.dispatch_to("list", &key_repeat(Key::Down));
    let snap = tree.snapshot();
    let list = node(&snap, "list").expect("列表");
    assert_eq!(
        list.semantics
            .state
            .get("selected")
            .and_then(|v| v.as_f64()),
        Some(1.0),
        "长按 ↓ 应连续移动选中行"
    );

    tree.dispatch_to("list", &key_repeat(Key::Enter));
    assert_eq!(picked.get(), usize::MAX, "长按回车不能反复确认");
    tree.dispatch_to("list", &key(Key::Enter));
    assert_eq!(picked.get(), 1, "首次回车仍应确认当前行");
}

#[test]
fn button_checkbox_and_switch_never_repeat_activation() {
    let button = Button::new("btn", "Run").on_click("run", y901_ui::Json::obj());
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(button))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("btn".to_string())).is_ok());
    tree.dispatch_to("btn", &key_repeat(Key::Enter));
    assert!(tree.drain_commands().is_empty(), "长按按钮不能重复发命令");
    tree.dispatch_to("btn", &key(Key::Enter));
    assert_eq!(tree.drain_commands().len(), 1, "首次按键仍应触发");

    let toggles = Rc::new(Cell::new(0));
    let count = toggles.clone();
    let checkbox = Checkbox::new("check", "Enable", false).on_change(move |_| {
        count.set(count.get() + 1);
    });
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(checkbox))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("check".to_string())).is_ok());
    tree.dispatch_to("check", &key_repeat(Key::Char(' ')));
    assert_eq!(toggles.get(), 0, "长按空格不能反复切换复选框");
    tree.dispatch_to("check", &key(Key::Char(' ')));
    assert_eq!(toggles.get(), 1);

    let switch = Switch::new("switch", false).command(Command::app("switch", y901_ui::Json::obj()));
    let mut tree = UiTree::new(Box::new(Flex::column("root").push(Box::new(switch))));
    layout(&mut tree);
    assert!(tree.set_focus(Some("switch".to_string())).is_ok());
    tree.dispatch_to("switch", &key_repeat(Key::Enter));
    assert!(tree.drain_commands().is_empty(), "长按开关不能反复切换");
    tree.dispatch_to("switch", &key(Key::Enter));
    assert_eq!(tree.drain_commands().len(), 1, "首次 Enter 仍应切换一次");
}
