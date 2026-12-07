//! 表单交互控件的禁用态契约。
//!
//! 禁用不只是“颜色变灰”：节点必须退出 Tab 顺序、拒绝鼠标/键盘/滚轮/无障碍
//! 动作，同时仍在语义树中报告 `disabled`。程序侧状态同步不属于用户输入，
//! 因此 `select` / `set_value` 仍然可用。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use y901_ui::{
    Color, Command, EventCtx, EventResult, Flex, FlexItem, Json, Key, Modifiers, Pos, Rect,
    RenderCtx, Role, Size, State, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};
use y901_widgets::{Checkbox, ComboBox, RadioGroup, Slider, Switch, Tabs};

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

fn arrange<W: Widget>(widget: &mut W, rect: Rect) {
    let mut cache = y901_ui::layout::LayoutCache::new();
    widget.arrange(rect, &Mono, &mut cache);
}

fn mouse_down(x: f32, y: f32) -> UiEvent {
    UiEvent::MouseDown {
        pos: Pos::new(x, y),
        button: y901_ui::MouseButton::Left,
        modifiers: Modifiers::default(),
    }
}

fn mouse_up(x: f32, y: f32) -> UiEvent {
    UiEvent::MouseUp {
        pos: Pos::new(x, y),
        button: y901_ui::MouseButton::Left,
        modifiers: Modifiers::default(),
    }
}

fn key(key: Key) -> UiEvent {
    UiEvent::Key {
        key,
        modifiers: Modifiers::default(),
    }
}

fn repeat(key: Key) -> UiEvent {
    UiEvent::KeyRepeat {
        key,
        modifiers: Modifiers::default(),
    }
}

fn action(name: &str, args: Json) -> UiEvent {
    UiEvent::Action {
        name: name.to_string(),
        args,
    }
}

#[test]
fn disabled_state_and_semantics_are_in_sync() {
    let checkbox = Checkbox::new("check", "记住", true).disabled(true);
    assert!(checkbox.is_disabled());
    assert!(checkbox.semantics().disabled);
    assert!(checkbox.semantics().exposed_to_ai, "禁用不等于不可见");

    let switch = Switch::new("switch", false).label("同步").disabled(true);
    assert!(switch.is_disabled());
    assert!(switch.semantics().disabled);

    let radio = RadioGroup::new("radio", vec!["a".into(), "b".into()], Some(0)).disabled(true);
    assert!(radio.is_disabled());
    assert!(radio.semantics().disabled);

    let tabs = Tabs::new(
        "tabs",
        vec!["one".into(), "two".into()],
        Box::new(|_, _, _, _| {}),
    )
    .disabled(true);
    assert!(tabs.is_disabled());
    assert!(tabs.semantics().disabled);

    let slider = Slider::new("slider", 0.4).disabled(true);
    assert!(slider.is_disabled());
    assert!(slider.semantics().disabled);

    let combo = ComboBox::new("combo", vec!["a", "b"]).disabled(true);
    assert!(combo.is_disabled());
    assert!(combo.semantics().disabled);
}

#[test]
fn checkbox_ignores_all_user_input_when_disabled() {
    let hits = Rc::new(Cell::new(0));
    let sink = hits.clone();
    let mut checkbox = Checkbox::new("check", "x", false)
        .disabled(true)
        .on_change(move |_| sink.set(sink.get() + 1))
        .change_command(Command::app("check:changed", Json::Null));
    arrange(&mut checkbox, Rect::new(0.0, 0.0, 120.0, 24.0));
    let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

    for event in [
        mouse_down(20.0, 12.0),
        key(Key::Char(' ')),
        repeat(Key::Char(' ')),
        action("click", Json::obj()),
        action("toggle", Json::obj()),
    ] {
        assert_eq!(checkbox.event(&mut ctx, &event), EventResult::Ignored);
    }
    assert!(!checkbox.checked());
    assert_eq!(hits.get(), 0);
    assert!(ctx.commands.is_empty());
}

#[test]
fn switch_ignores_all_user_input_when_disabled() {
    let hits = Rc::new(Cell::new(0));
    let sink = hits.clone();
    let mut switch = Switch::new("switch", false)
        .disabled(true)
        .on_change(move |_| sink.set(sink.get() + 1))
        .change_command(Command::app("switch:changed", Json::Null));
    arrange(&mut switch, Rect::new(0.0, 0.0, 44.0, 24.0));
    let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

    for event in [
        mouse_up(20.0, 12.0),
        key(Key::Enter),
        repeat(Key::Char(' ')),
        action("click", Json::obj()),
        action("toggle", Json::obj()),
    ] {
        assert_eq!(switch.event(&mut ctx, &event), EventResult::Ignored);
    }
    assert!(!switch.checked());
    assert_eq!(hits.get(), 0);
    assert!(ctx.commands.is_empty());
    assert!(ctx.anim_requests.is_empty());
}

#[test]
fn radio_group_ignores_pointer_keyboard_and_a11y_when_disabled() {
    let hits = Rc::new(Cell::new(0));
    let sink = hits.clone();
    let mut radio = RadioGroup::new("radio", vec!["a".into(), "b".into(), "c".into()], Some(0))
        .disabled(true)
        .on_change(move |_| sink.set(sink.get() + 1))
        .change_command(Command::app("radio:changed", Json::Null));
    arrange(&mut radio, Rect::new(0.0, 0.0, 120.0, 60.0));
    let mut ctx = EventCtx::new(None, Size::new(200.0, 120.0));

    for event in [
        mouse_down(20.0, 28.0),
        key(Key::Down),
        key(Key::Up),
        action("select", Json::obj().set("index", 1)),
    ] {
        assert_eq!(radio.event(&mut ctx, &event), EventResult::Ignored);
    }
    assert_eq!(radio.selected(), Some(0));
    assert_eq!(hits.get(), 0);
    assert!(ctx.commands.is_empty());
}

#[test]
fn tabs_ignore_navigation_but_keep_animation_ticks_when_disabled() {
    let changes = Rc::new(RefCell::new(Vec::<usize>::new()));
    let sink = changes.clone();
    let mut tabs = Tabs::new(
        "tabs",
        vec!["one".into(), "two".into(), "three".into()],
        Box::new(|_, _, _, _| {}),
    )
    .disabled(true)
    .on_change(move |index| sink.borrow_mut().push(index))
    .change_command(Command::app("tabs:changed", Json::Null));
    arrange(&mut tabs, Rect::new(0.0, 0.0, 300.0, 100.0));
    let mut ctx = EventCtx::new(None, Size::new(300.0, 100.0));

    for event in [
        mouse_down(250.0, 10.0),
        key(Key::Right),
        key(Key::Left),
        key(Key::Home),
        key(Key::End),
        action("select", Json::obj().set("index", 2)),
    ] {
        assert_eq!(tabs.event(&mut ctx, &event), EventResult::Ignored);
    }
    assert_eq!(tabs.selected(), 0);
    assert!(changes.borrow().is_empty());
    assert!(ctx.commands.is_empty());

    assert!(tabs.select(1), "程序侧选择仍应可用");
    assert_eq!(*changes.borrow(), vec![1]);
    assert_eq!(tabs.event(&mut ctx, &UiEvent::Tick), EventResult::Redraw);
    assert!(ctx.commands.is_empty(), "程序侧选择不发输入命令");
}

#[test]
fn slider_ignores_pointer_keyboard_wheel_and_a11y_when_disabled() {
    let hits = Rc::new(Cell::new(0));
    let sink = hits.clone();
    let mut slider = Slider::new("slider", 0.2)
        .disabled(true)
        .on_change(move |_| sink.set(sink.get() + 1));
    arrange(&mut slider, Rect::new(0.0, 0.0, 100.0, 20.0));
    let mut ctx = EventCtx::new(None, Size::new(200.0, 100.0));

    for event in [
        mouse_down(50.0, 10.0),
        UiEvent::MouseMove {
            pos: Pos::new(75.0, 10.0),
        },
        UiEvent::Wheel {
            delta: 1.0,
            pos: Pos::new(50.0, 10.0),
            mods: Modifiers::default(),
        },
        key(Key::Right),
        key(Key::End),
        action("set_value", Json::obj().set("value", 0.9)),
    ] {
        assert_eq!(slider.event(&mut ctx, &event), EventResult::Ignored);
    }
    assert!((slider.value() - 0.2).abs() < 1e-6);
    assert_eq!(hits.get(), 0);
    assert!(ctx.commands.is_empty());
    assert!(ctx.pointer_capture.is_none(), "禁用时不得抢占指针");
}

#[test]
fn combo_box_ignores_input_and_never_opens_when_disabled() {
    let hits = Rc::new(Cell::new(0));
    let sink = hits.clone();
    let mut combo = ComboBox::new("combo", vec!["a", "b", "c"])
        .selected(Some(0))
        .disabled(true)
        .on_change(move |_| sink.set(sink.get() + 1))
        .change_command(Command::app("combo:changed", Json::Null));
    arrange(&mut combo, Rect::new(0.0, 0.0, 200.0, 32.0));
    let mut ctx = EventCtx::new(None, Size::new(400.0, 300.0));

    for event in [
        mouse_up(20.0, 10.0),
        key(Key::Down),
        key(Key::Up),
        key(Key::Enter),
        action("select", Json::obj()),
    ] {
        assert_eq!(combo.event(&mut ctx, &event), EventResult::Ignored);
    }
    assert_eq!(combo.selected_index(), Some(0));
    assert_eq!(hits.get(), 0);
    assert!(ctx.popup_requests.is_empty());
    assert!(ctx.commands.is_empty());
}

#[test]
fn disabled_form_controls_are_skipped_by_tab_focus() {
    let root = Flex::column("root")
        .push(Box::new(
            Checkbox::new("check", "check", false).disabled(true),
        ))
        .push(Box::new(
            Switch::new("switch", false)
                .disabled(true)
                .flex_item(FlexItem::height(24.0)),
        ))
        .push(Box::new(
            RadioGroup::new("radio", vec!["a".into(), "b".into()], Some(0)).disabled(true),
        ))
        .push(Box::new(
            Tabs::new(
                "tabs",
                vec!["one".into(), "two".into()],
                Box::new(|_, _, _, _| {}),
            )
            .disabled(true),
        ))
        .push(Box::new(Slider::new("slider", 0.5).disabled(true)))
        .push(Box::new(
            ComboBox::new("combo", vec!["a", "b"])
                .disabled(true)
                .flex_item(FlexItem::height(32.0)),
        ));
    let mut tree = UiTree::new(Box::new(root));
    tree.layout(Size::new(400.0, 400.0), &Mono);

    assert_eq!(tree.focus_order_len(), 0);
    for id in ["check", "switch", "radio", "tabs", "slider", "combo"] {
        assert!(
            tree.set_focus(Some(id.to_string())).is_err(),
            "禁用节点 {id} 不能被程序侧设为焦点"
        );
    }
    tree.dispatch(&UiEvent::Key {
        key: Key::Tab,
        modifiers: Modifiers::default(),
    });
    assert_eq!(tree.focus(), None);
}

#[test]
fn disabled_virtual_children_report_disabled() {
    let radio = RadioGroup::new("radio", vec!["a".into(), "b".into()], Some(0)).disabled(true);
    let radio_children = radio.a11y_virtual_children();
    assert_eq!(radio_children.len(), 2);
    assert!(radio_children.iter().all(|child| child.semantics.disabled));

    let tabs = Tabs::new(
        "tabs",
        vec!["one".into(), "two".into()],
        Box::new(|_, _, _, _| {}),
    )
    .disabled(true);
    let tab_children = tabs.a11y_virtual_children();
    assert_eq!(tab_children.len(), 2);
    assert!(tab_children.iter().all(|child| child.semantics.disabled));
}

#[test]
fn programmatic_state_updates_stay_available_when_disabled() {
    let mut radio = RadioGroup::new("radio", vec!["a".into(), "b".into()], Some(0)).disabled(true);
    assert!(radio.select(1));
    assert_eq!(radio.selected(), Some(1));

    let mut slider = Slider::new("slider", 0.2).disabled(true);
    slider.set_value(0.75);
    assert!((slider.value() - 0.75).abs() < 1e-6);
}

#[derive(Default)]
struct Recorder {
    fills: Vec<(Rect, Color)>,
    texts: Vec<Color>,
}

impl TextMetrics for Recorder {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        Size::new(text.chars().count() as f32 * 8.0, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for Recorder {
    fn size(&self) -> Size {
        Size::new(400.0, 300.0)
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.fills.push((rect, color));
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, _text: &str, style: &TextStyle) -> f32 {
        self.texts.push(style.fg);
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn assert_painted(recorder: &Recorder, bg: Color, fg: Color, label: &str) {
    assert!(
        recorder.fills.iter().any(|(_, color)| *color == bg),
        "{label} 必须使用禁用背景色，实测 fills={:?}",
        recorder.fills
    );
    assert!(
        recorder.fills.iter().any(|(_, color)| *color == fg) || recorder.texts.contains(&fg),
        "{label} 必须使用禁用前景色，实测 texts={:?}",
        recorder.texts
    );
}

#[test]
fn disabled_controls_render_with_the_disabled_theme_state() {
    let button_disabled = y901_ui::theme::Theme::DARK.style(Role::BUTTON, State::Disabled);
    let input_disabled = y901_ui::theme::Theme::DARK.style(Role::TEXT_INPUT, State::Disabled);

    let mut checkbox = Checkbox::new("check", "x", true).disabled(true);
    arrange(&mut checkbox, Rect::new(0.0, 0.0, 120.0, 24.0));
    let mut recorder = Recorder::default();
    checkbox.render(&mut recorder);
    assert_painted(
        &recorder,
        button_disabled.bg,
        button_disabled.fg,
        "Checkbox",
    );

    let mut switch = Switch::new("switch", true).disabled(true);
    arrange(&mut switch, Rect::new(0.0, 0.0, 44.0, 24.0));
    let mut recorder = Recorder::default();
    switch.render(&mut recorder);
    assert_painted(&recorder, button_disabled.bg, button_disabled.fg, "Switch");

    let mut radio = RadioGroup::new("radio", vec!["a".into(), "b".into()], Some(0)).disabled(true);
    arrange(&mut radio, Rect::new(0.0, 0.0, 120.0, 60.0));
    let mut recorder = Recorder::default();
    radio.render(&mut recorder);
    assert_painted(
        &recorder,
        button_disabled.bg,
        button_disabled.fg,
        "RadioGroup",
    );

    let mut tabs = Tabs::new(
        "tabs",
        vec!["one".into(), "two".into()],
        Box::new(|_, _, _, _| {}),
    )
    .disabled(true);
    arrange(&mut tabs, Rect::new(0.0, 0.0, 300.0, 100.0));
    let mut recorder = Recorder::default();
    tabs.render(&mut recorder);
    assert_painted(&recorder, button_disabled.bg, button_disabled.fg, "Tabs");

    let mut slider = Slider::new("slider", 0.5).disabled(true);
    arrange(&mut slider, Rect::new(0.0, 0.0, 100.0, 20.0));
    let mut recorder = Recorder::default();
    slider.render(&mut recorder);
    assert_painted(&recorder, button_disabled.bg, button_disabled.fg, "Slider");

    let mut combo = ComboBox::new("combo", vec!["a", "b"])
        .selected(Some(0))
        .disabled(true);
    arrange(&mut combo, Rect::new(0.0, 0.0, 200.0, 32.0));
    let mut recorder = Recorder::default();
    combo.render(&mut recorder);
    assert_painted(&recorder, input_disabled.bg, input_disabled.fg, "ComboBox");
}
