use super::*;
use crate::runtime::{Host, SessionEndInfo, Waker};
use crate::ui::layout::LayoutCache;
use crate::ui::{
    Color, Command, Constraints, EventCtx, EventResult, Json, MouseButton, Pos, Rect, RenderCtx,
    Size, TextMetrics, TextStyle, UiEvent, Widget,
};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use y901_widgets::{
    ComboBox, ListView, NumberInput, ScrollView, Table, TableColumn, TextArea, TextInput,
    TextLabel, TreeItem, TreeView,
};

struct Metrics;

impl TextMetrics for Metrics {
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

#[derive(Default)]
struct RenderProbe {
    fills: Vec<Color>,
    texts: Vec<TextStyle>,
}

impl TextMetrics for RenderProbe {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        let size = style.size.unwrap_or(16.0);
        Size::new(text.chars().count() as f32 * size * 0.5, size)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        style.size.unwrap_or(16.0)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for RenderProbe {
    fn size(&self) -> Size {
        Size::new(160.0, 40.0)
    }

    fn fill_rect(&mut self, _rect: Rect, color: Color) {
        self.fills.push(color);
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.texts.push(*style);
        text.chars().count() as f32 * style.size.unwrap_or(16.0) * 0.5
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn render_widget(mut widget: Box<dyn Widget>, probe: &mut RenderProbe) {
    let mut cache = LayoutCache::new();
    let size = widget.measure(
        probe,
        Constraints::tight(Size::new(160.0, 40.0)),
        &mut cache,
    );
    widget.arrange(Rect::from_size(size), probe, &mut cache);
    widget.render(probe);
}

struct InitFollowUp {
    status: &'static str,
}

enum InitFollowUpMsg {
    Start,
    FollowUp,
}

impl App for InitFollowUp {
    type Msg = InitFollowUpMsg;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        cx.send(InitFollowUpMsg::Start);
    }

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            InitFollowUpMsg::Start => {
                self.status = "start";
                cx.send(InitFollowUpMsg::FollowUp);
            }
            InitFollowUpMsg::FollowUp => self.status = "ready",
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        text(self.status)
    }
}

#[test]
fn init_follow_up_messages_apply_before_first_view() {
    let (_host, mut tree) = AppHost::new(InitFollowUp { status: "unset" });

    assert_eq!(label_text(&mut tree, "app"), "ready");
}

struct InitCycle;

enum InitCycleMsg {
    Again,
}

impl App for InitCycle {
    type Msg = InitCycleMsg;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        cx.send(InitCycleMsg::Again);
    }

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            InitCycleMsg::Again => cx.send(InitCycleMsg::Again),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        text("cycle")
    }
}

#[test]
#[should_panic(expected = "init 消息超过 64 轮")]
fn init_message_cycle_panics_after_round_limit() {
    let _ = AppHost::new(InitCycle);
}

struct Counter {
    count: u32,
}

enum CounterMsg {
    Inc,
}

impl App for Counter {
    type Msg = CounterMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            CounterMsg::Inc => {
                self.count += 1;
                cx.request_redraw();
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text(format!("count={}", self.count)),
            button("increment", || CounterMsg::Inc),
        ])
    }
}

fn label_text(tree: &mut UiTree, id: &str) -> String {
    let mut text = None;
    assert!(tree.with_node_mut(id, &mut |widget| {
        let label = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextLabel>())
            .expect("node should be TextLabel");
        text = Some(label.text());
    }));
    text.expect("label text")
}

fn input_text(tree: &mut UiTree, id: &str) -> String {
    let mut text = None;
    assert!(tree.with_node_mut(id, &mut |widget| {
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("node should be TextInput");
        text = Some(input.text().to_string());
    }));
    text.expect("input text")
}

#[test]
fn button_command_updates_counter_label() {
    let (mut host, mut tree) = AppHost::new(Counter { count: 0 });
    assert_eq!(label_text(&mut tree, "app/0"), "count=0");

    assert!(host.command(&mut tree, Command::app("app/1", Json::obj())));
    host.idle(&mut tree);

    assert_eq!(label_text(&mut tree, "app/0"), "count=1");
}

struct DuplicateIdsApp;

impl App for DuplicateIdsApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text("first").id("duplicate"),
            text("second").id("duplicate"),
        ])
    }
}

#[test]
#[should_panic(expected = "y901::app 要求树内唯一 id")]
fn duplicate_explicit_ids_panic_during_app_host_new() {
    let _ = AppHost::new(DuplicateIdsApp);
}

struct DuplicateOnRebuild {
    duplicate: bool,
}

enum DuplicateOnRebuildMsg {
    MakeDuplicate,
}

impl App for DuplicateOnRebuild {
    type Msg = DuplicateOnRebuildMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            DuplicateOnRebuildMsg::MakeDuplicate => self.duplicate = true,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        if self.duplicate {
            column(vec![
                text("first").id("rebuilt.duplicate"),
                text("second").id("rebuilt.duplicate"),
            ])
        } else {
            button("make duplicate", || DuplicateOnRebuildMsg::MakeDuplicate).id("dup")
        }
    }
}

#[test]
#[should_panic(expected = "y901::app 要求树内唯一 id")]
fn duplicate_explicit_ids_panic_after_rebuild() {
    let (mut host, mut tree) = AppHost::new(DuplicateOnRebuild { duplicate: false });
    assert!(host.command(&mut tree, Command::app("dup", Json::obj())));
    host.idle(&mut tree);
}

#[test]
#[should_panic(expected = "y901::app 命令名重复")]
fn duplicate_command_names_fail_fast() {
    let mut registry = CommandRegistry::<()>::default();
    registry.register("same".to_string(), |_| None);
    registry.register("same".to_string(), |_| None);
}

#[test]
#[should_panic(expected = "y901::app 只允许一个 custom 命令回退处理器")]
fn duplicate_custom_command_fallbacks_fail_fast() {
    let mut registry = CommandRegistry::<()>::default();
    registry.register_fallback(Box::new(|_, _| None));
    registry.register_fallback(Box::new(|_, _| None));
}

struct Editor {
    value: String,
}

enum EditorMsg {
    Rebuild,
}

impl App for Editor {
    type Msg = EditorMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            EditorMsg::Rebuild => cx.request_redraw(),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text_input(self.value.clone(), |_| EditorMsg::Rebuild),
            button("rebuild", || EditorMsg::Rebuild),
        ])
    }
}

#[test]
fn input_text_and_focus_survive_rebuild() {
    let (mut host, mut tree) = AppHost::new(Editor {
        value: "initial".to_string(),
    });
    assert!(tree.set_focus(Some("app/0".to_string())).is_ok());
    assert!(tree.with_node_mut("app/0", &mut |widget| {
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("node should be TextInput");
        input.set_text("typed");
    }));
    assert_eq!(input_text(&mut tree, "app/0"), "typed");

    host.app.value = "typed".to_string();
    assert!(host.command(&mut tree, Command::app("app/1", Json::obj())));
    host.idle(&mut tree);
    tree.layout(Size::new(320.0, 120.0), &Metrics);

    assert_eq!(input_text(&mut tree, "app/0"), "typed");
    assert_eq!(tree.focus(), Some("app/0"));
}

struct Queued {
    seen: Vec<&'static str>,
}

enum QueuedMsg {
    Start,
    FollowUp,
}

impl App for Queued {
    type Msg = QueuedMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            QueuedMsg::Start => {
                self.seen.push("start");
                cx.request_redraw();
                cx.send(QueuedMsg::FollowUp);
            }
            QueuedMsg::FollowUp => {
                self.seen.push("follow-up");
                cx.request_redraw();
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        button("start", || QueuedMsg::Start)
    }
}

#[test]
fn messages_sent_from_update_wait_for_next_idle() {
    let (mut host, mut tree) = AppHost::new(Queued { seen: Vec::new() });
    assert!(host.command(&mut tree, Command::app("app", Json::obj())));

    host.idle(&mut tree);
    assert_eq!(host.app.seen, vec!["start"]);

    host.idle(&mut tree);
    assert_eq!(host.app.seen, vec!["start", "follow-up"]);
}

struct QuietMessage {
    seen: Vec<&'static str>,
    views: Rc<Cell<usize>>,
}

enum QuietMessageMsg {
    Start,
    Quiet,
}

impl App for QuietMessage {
    type Msg = QuietMessageMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            QuietMessageMsg::Start => {
                self.seen.push("start");
                cx.send_without_redraw(QuietMessageMsg::Quiet);
            }
            QuietMessageMsg::Quiet => self.seen.push("quiet"),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        column(vec![
            text("quiet"),
            button("start", || QuietMessageMsg::Start).id("start"),
        ])
    }
}

#[test]
fn send_without_redraw_processes_message_without_rebuilding() {
    let views = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(QuietMessage {
        seen: Vec::new(),
        views: Rc::clone(&views),
    });
    assert_eq!(views.get(), 1);

    assert!(host.command(&mut tree, Command::app("start", Json::obj())));
    host.idle(&mut tree);
    assert_eq!(host.app.seen, vec!["start"]);
    assert_eq!(views.get(), 2, "默认 send 必须触发重建");

    host.idle(&mut tree);
    assert_eq!(host.app.seen, vec!["start", "quiet"]);
    assert_eq!(views.get(), 2, "send_without_redraw 不得重建 view");
}

struct CommandEmittingProbe {
    id: String,
    rect: Rect,
}

impl CommandEmittingProbe {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            rect: Rect::ZERO,
        }
    }
}

impl Widget for CommandEmittingProbe {
    fn id(&self) -> &str {
        &self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(120.0, 20.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Action { name, .. } if name == "emit") {
            ctx.emit_app("custom_action", Json::obj());
            EventResult::Handled
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

#[derive(Default)]
struct CustomCommandApp {
    received: Vec<String>,
}

enum CustomCommandMsg {
    Action(String),
}

impl App for CustomCommandApp {
    type Msg = CustomCommandMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            CustomCommandMsg::Action(name) => self.received.push(name),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        Element::custom_with_commands(
            |id| Box::new(CommandEmittingProbe::new(id)),
            |name, _args| {
                (name == "custom_action").then(|| CustomCommandMsg::Action(name.to_string()))
            },
        )
    }
}

#[test]
fn custom_widget_command_uses_registered_fallback() {
    let (mut host, mut tree) = AppHost::new(CustomCommandApp::default());
    assert!(matches!(
        tree.dispatch_to(
            "app",
            &UiEvent::Action {
                name: "emit".to_string(),
                args: Json::obj(),
            },
        ),
        EventResult::Handled
    ));

    let commands = tree.drain_commands();
    assert_eq!(commands, vec![Command::app("custom_action", Json::obj())]);
    for command in commands {
        assert!(host.command(&mut tree, command));
    }
    host.idle(&mut tree);

    assert_eq!(host.app.received, vec!["custom_action"]);
}

struct EventPathApp {
    clicked: bool,
}

enum EventPathMsg {
    Clicked,
}

impl App for EventPathApp {
    type Msg = EventPathMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            EventPathMsg::Clicked => self.clicked = true,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text(if self.clicked { "clicked" } else { "idle" }),
            button("click", || EventPathMsg::Clicked).id("event.click"),
        ])
    }
}

#[test]
fn real_mouse_event_reaches_command_then_updates_view() {
    let (mut host, mut tree) = AppHost::new(EventPathApp { clicked: false });
    tree.layout(Size::new(320.0, 160.0), &Metrics);

    let button_rect = tree.rect_of("event.click").expect("button rect");
    let pos = Pos::new(
        button_rect.x + button_rect.w / 2.0,
        button_rect.y + button_rect.h / 2.0,
    );
    let mouse_down = UiEvent::MouseDown {
        pos,
        button: MouseButton::Left,
        modifiers: Default::default(),
    };
    let mouse_up = UiEvent::MouseUp {
        pos,
        button: MouseButton::Left,
        modifiers: Default::default(),
    };
    assert!(tree.dispatch(&mouse_down).is_handled());
    assert!(tree.dispatch(&mouse_up).is_handled());

    let commands = tree.drain_commands();
    assert_eq!(commands, vec![Command::app("event.click", Json::obj())]);
    for command in commands {
        assert!(host.command(&mut tree, command));
    }
    host.idle(&mut tree);

    assert_eq!(label_text(&mut tree, "app/0"), "clicked");
}

struct KeyedReorderApp {
    reordered: bool,
    values: [String; 2],
}

enum KeyedReorderMsg {
    Change,
    Reorder,
}

impl App for KeyedReorderApp {
    type Msg = KeyedReorderMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            KeyedReorderMsg::Change => {}
            KeyedReorderMsg::Reorder => self.reordered = !self.reordered,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        let first = text_input(self.values[0].clone(), |_| KeyedReorderMsg::Change).key("a");
        let second = text_input(self.values[1].clone(), |_| KeyedReorderMsg::Change).key("b");
        let (first, second) = if self.reordered {
            (second, first)
        } else {
            (first, second)
        };
        column(vec![
            first,
            second,
            button("reorder", || KeyedReorderMsg::Reorder).id("reorder"),
        ])
    }
}

#[test]
fn keyed_inputs_keep_state_when_reordered() {
    let (mut host, mut tree) = AppHost::new(KeyedReorderApp {
        reordered: false,
        values: [String::new(), String::new()],
    });
    assert!(tree.with_node_mut("app#a", &mut |widget| {
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("node should be TextInput");
        input.set_text("alpha");
    }));
    assert!(tree.with_node_mut("app#b", &mut |widget| {
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("node should be TextInput");
        input.set_text("beta");
    }));

    host.app.values = ["alpha".to_string(), "beta".to_string()];
    assert!(host.command(&mut tree, Command::app("reorder", Json::obj())));
    host.idle(&mut tree);

    assert_eq!(input_text(&mut tree, "app#a"), "alpha");
    assert_eq!(input_text(&mut tree, "app#b"), "beta");
}

struct FocusProbe {
    id: String,
    attempts: Rc<Cell<usize>>,
    veto: bool,
    rect: Rect,
}

impl FocusProbe {
    fn new(id: &str, attempts: Rc<Cell<usize>>, veto: bool) -> Self {
        Self {
            id: id.to_string(),
            attempts,
            veto,
            rect: Rect::ZERO,
        }
    }
}

impl Widget for FocusProbe {
    fn id(&self) -> &str {
        &self.id
    }

    fn focusable(&self) -> bool {
        true
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(80.0, 20.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Focus(true)) {
            self.attempts.set(self.attempts.get() + 1);
            if self.veto {
                ctx.veto_focus();
            }
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

struct FocusApp {
    attempts: Rc<Cell<usize>>,
    veto: bool,
}

enum FocusMsg {
    Rebuild,
}

impl App for FocusApp {
    type Msg = FocusMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            FocusMsg::Rebuild => {
                self.veto = true;
                cx.request_redraw();
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        let attempts = Rc::clone(&self.attempts);
        let veto = self.veto;
        column(vec![
            Element::custom(move |id| Box::new(FocusProbe::new(id, Rc::clone(&attempts), veto))),
            button("rebuild", || FocusMsg::Rebuild),
        ])
    }
}

#[test]
fn rebuild_does_not_retry_vetoed_focus() {
    let attempts = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(FocusApp {
        attempts: Rc::clone(&attempts),
        veto: false,
    });
    tree.set_focus(Some("app/0".to_string()))
        .expect("initial focus");
    assert_eq!(attempts.get(), 1);

    assert!(host.command(&mut tree, Command::app("app/1", Json::obj())));
    host.idle(&mut tree);

    assert_eq!(tree.focus(), None);
    assert_eq!(
        attempts.get(),
        2,
        "replace_root 只能尝试恢复一次焦点，不得在 idle 末尾重试"
    );
}

#[test]
fn background_reaches_flex_render() {
    let background = Color::rgb(0.15, 0.35, 0.55);
    let mut registry = CommandRegistry::<()>::default();
    let widget =
        row(vec![text("child")])
            .background(background)
            .into_widget("app", None, &mut registry);
    let mut probe = RenderProbe::default();

    render_widget(widget, &mut probe);

    assert!(
        probe.fills.contains(&background),
        "row 的 background 应通过 Flex 渲染为填充色：{:?}",
        probe.fills
    );
}

#[test]
fn text_color_and_font_size_reach_text_render() {
    let color = Color::rgb(0.2, 0.6, 0.9);
    let mut registry = CommandRegistry::<()>::default();
    let widget = text("styled")
        .text_color(color)
        .font_size(24.0)
        .into_widget("app", None, &mut registry);
    let mut probe = RenderProbe::default();

    render_widget(widget, &mut probe);

    assert_eq!(probe.texts.len(), 1, "标签应绘制一行文字");
    assert_eq!(probe.texts[0].fg, color);
    assert_eq!(probe.texts[0].size, Some(24.0));
}

#[test]
fn invalid_font_size_is_ignored() {
    let mut registry = CommandRegistry::<()>::default();
    let widget = text("default size")
        .font_size(f32::NAN)
        .into_widget("app", None, &mut registry);
    let mut probe = RenderProbe::default();

    render_widget(widget, &mut probe);

    assert_eq!(probe.texts.len(), 1);
    assert_eq!(probe.texts[0].size, None, "非有限字号必须保留默认字号");
}

struct TextAreaEditor {
    value: String,
    changed: Vec<String>,
}

enum TextAreaMsg {
    Changed(String),
}

impl App for TextAreaEditor {
    type Msg = TextAreaMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            TextAreaMsg::Changed(text) => {
                self.value = text.clone();
                self.changed.push(text);
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        text_area(self.value.clone(), |text| {
            TextAreaMsg::Changed(text.to_string())
        })
        .id("editor")
    }
}

#[test]
fn text_area_edit_command_routes_text_to_message() {
    let (mut host, mut tree) = AppHost::new(TextAreaEditor {
        value: "before".to_string(),
        changed: Vec::new(),
    });

    let mut initial = None;
    assert!(tree.with_node_mut("editor", &mut |widget| {
        let area = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextArea>())
            .expect("node should be TextArea");
        initial = Some(area.text().to_string());
    }));
    assert_eq!(initial.as_deref(), Some("before"));

    let command = Command::app(
        "editor",
        Json::obj()
            .set("text", "after\nline")
            .set("len", 10)
            .set("cursor", 10)
            .set("anchor", 10),
    );
    assert!(host.command(&mut tree, command));
    assert!(
        !host.command(&mut tree, Command::app("editor", Json::obj())),
        "缺少 text 参数时 registry 必须拒绝"
    );
    host.idle(&mut tree);

    assert_eq!(host.app.changed, vec!["after\nline".to_string()]);
    assert_eq!(host.app.value, "after\nline");
}

struct ScrollApp;

impl App for ScrollApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        scroll(column(vec![text("inside")]))
            .id("scroll")
            .label("log")
            .stick_to_bottom(true)
            .flex(FlexItem::fill())
    }
}

#[test]
fn scroll_builds_child_with_parent_path_and_applies_flex() {
    let (_host, mut tree) = AppHost::new(ScrollApp);

    assert!(tree.find_path("scroll/0").is_some(), "滚动子节点应存在");
    assert!(
        tree.find_path("scroll/0/0").is_some(),
        "滚动子节点的后代应沿用父路径"
    );

    let mut observed = None;
    assert!(tree.with_node_mut("scroll", &mut |widget| {
        let scroll = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<ScrollView>())
            .expect("node should be ScrollView");
        observed = Some((
            scroll
                .children()
                .iter()
                .map(|child| child.id().to_string())
                .collect::<Vec<_>>(),
            scroll.flex(),
            scroll.semantics().label,
        ));
    }));
    let (children, flex, label) = observed.expect("scroll observation");
    assert_eq!(children, vec!["scroll/0".to_string()]);
    assert_eq!(flex, FlexItem::fill());
    assert_eq!(label, "log");
}

#[test]
fn checkbox_flex_reaches_widget() {
    let item = FlexItem::fill();
    let mut registry = CommandRegistry::<()>::default();
    let widget = checkbox("remember", true, |_| ())
        .id("checkbox")
        .flex(item)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.flex(), item);
}

struct ExternalMessagesApp {
    handle: Option<CxHandle<u32>>,
    seen: Vec<u32>,
    views: Rc<Cell<usize>>,
}

impl App for ExternalMessagesApp {
    type Msg = u32;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        self.handle = Some(cx.handle());
    }

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        self.seen.push(msg);
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        text(format!("messages={}", self.seen.len()))
    }
}

fn external_messages_app() -> (
    AppHost<ExternalMessagesApp>,
    UiTree,
    CxHandle<u32>,
    Rc<Cell<usize>>,
) {
    let views = Rc::new(Cell::new(0));
    let (host, tree) = AppHost::new(ExternalMessagesApp {
        handle: None,
        seen: Vec::new(),
        views: Rc::clone(&views),
    });
    let handle = host
        .app
        .handle
        .clone()
        .expect("App::init should expose an external handle");
    (host, tree, handle, views)
}

struct CountingWaker(Arc<AtomicUsize>);

impl Waker for CountingWaker {
    fn wake(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn counting_waker() -> (Arc<dyn Waker>, Arc<AtomicUsize>) {
    let wakes = Arc::new(AtomicUsize::new(0));
    let waker: Arc<dyn Waker> = Arc::new(CountingWaker(Arc::clone(&wakes)));
    (waker, wakes)
}

#[test]
fn background_thread_send_wakes_and_idle_rebuilds_view() {
    let (mut host, mut tree, handle, views) = external_messages_app();
    let (waker, wakes) = counting_waker();
    host.attach_waker(waker);

    let sender = std::thread::spawn(move || handle.send(7));
    assert!(sender.join().expect("background sender should not panic"));

    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(views.get(), 1, "首棵树由 AppHost::new 构建");

    host.idle(&mut tree);

    assert_eq!(host.app.seen, vec![7]);
    assert_eq!(views.get(), 2, "外部队列中的 send 必须触发重建");
    assert_eq!(label_text(&mut tree, "app"), "messages=1");
}

#[test]
fn external_send_without_redraw_applies_message_without_rebuild() {
    let (mut host, mut tree, handle, views) = external_messages_app();

    assert!(handle.send_without_redraw(9));
    assert_eq!(views.get(), 1);

    host.idle(&mut tree);

    assert_eq!(host.app.seen, vec![9]);
    assert_eq!(views.get(), 1, "send_without_redraw 不得单独触发重建");
    assert_eq!(label_text(&mut tree, "app"), "messages=0");
}

#[test]
fn external_budget_limits_one_idle_and_wakes_for_backlog() {
    let (mut host, mut tree, handle, views) = external_messages_app();
    let total = EXTERNAL_MESSAGE_BUDGET + 1;
    for value in 0..total {
        assert!(handle.send(value as u32));
    }

    let (waker, wakes) = counting_waker();
    host.attach_waker(waker);
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "attach 时已有积压应唤醒一次"
    );
    wakes.store(0, Ordering::SeqCst);

    host.idle(&mut tree);

    assert_eq!(host.app.seen.len(), EXTERNAL_MESSAGE_BUDGET);
    assert_eq!(
        host.app.seen.last(),
        Some(&((EXTERNAL_MESSAGE_BUDGET - 1) as u32))
    );
    assert_eq!(views.get(), 2);
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "预算耗尽且仍有积压时必须再唤醒一次"
    );

    host.idle(&mut tree);

    assert_eq!(host.app.seen.len(), total);
    assert_eq!(
        host.app.seen.last(),
        Some(&(EXTERNAL_MESSAGE_BUDGET as u32))
    );
    assert_eq!(views.get(), 3, "剩余的 send 仍必须触发重建");
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "队列排空后不应继续唤醒");
}

#[test]
fn external_queue_full_drops_newest_and_preserves_queued_messages() {
    let (mut host, mut tree, handle, views) = external_messages_app();
    for value in 0..EXTERNAL_MESSAGE_CAPACITY {
        assert!(handle.send(value as u32));
    }

    assert!(!handle.send(u32::MAX), "队列满时必须拒绝新消息");
    assert_eq!(handle.dropped(), 1);

    let idles = EXTERNAL_MESSAGE_CAPACITY.div_ceil(EXTERNAL_MESSAGE_BUDGET);
    for _ in 0..idles {
        host.idle(&mut tree);
    }

    assert_eq!(host.app.seen.len(), EXTERNAL_MESSAGE_CAPACITY);
    assert_eq!(host.app.seen.first(), Some(&0));
    assert_eq!(
        host.app.seen.last(),
        Some(&((EXTERNAL_MESSAGE_CAPACITY - 1) as u32))
    );
    assert!(!host.app.seen.contains(&u32::MAX));
    assert_eq!(views.get(), 1 + idles);
    assert_eq!(handle.dropped(), 1);
}

#[test]
fn send_before_waker_attach_is_consumed_by_first_idle() {
    let (mut host, mut tree, handle, views) = external_messages_app();

    assert!(handle.send(21));
    assert_eq!(views.get(), 1);

    let (waker, wakes) = counting_waker();
    host.attach_waker(waker);
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "attach 应唤醒已有积压消息");

    host.idle(&mut tree);

    assert_eq!(host.app.seen, vec![21]);
    assert_eq!(views.get(), 2);
}

struct NonCloneMessage;

fn assert_cx_handle_traits<T: Clone + Send + Sync>() {}

#[test]
fn cx_handle_is_clone_send_and_sync_without_clone_message() {
    assert_cx_handle_traits::<CxHandle<NonCloneMessage>>();
}

struct ExitRequestApp {
    views: Rc<Cell<usize>>,
}

impl App for ExitRequestApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        text("exit")
    }
}

#[test]
fn exit_request_is_consumed_once_without_redraw_or_wake() {
    let views = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(ExitRequestApp {
        views: Rc::clone(&views),
    });
    let (waker, wakes) = counting_waker();
    host.attach_waker(waker);

    host.cx.request_exit();

    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert_eq!(views.get(), 1);
    host.idle(&mut tree);
    assert_eq!(views.get(), 1, "request_exit 不得触发重建");

    assert!(host.take_exit_request());
    assert!(!host.take_exit_request(), "同一请求只能消费一次");
}

struct CloseRequestApp {
    approve: bool,
    label: &'static str,
    views: Rc<Cell<usize>>,
    hook_calls: Rc<Cell<usize>>,
}

enum CloseRequestMsg {
    ShowDialog,
}

impl App for CloseRequestApp {
    type Msg = CloseRequestMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            CloseRequestMsg::ShowDialog => {
                self.label = "dialog";
                cx.request_redraw();
            }
        }
    }

    fn on_close_request(&mut self, cx: &mut Cx<Self::Msg>) -> bool {
        self.hook_calls.set(self.hook_calls.get() + 1);
        cx.send(CloseRequestMsg::ShowDialog);
        cx.request_redraw();
        cx.request_exit();
        self.approve
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        text(self.label).id("status")
    }
}

#[test]
fn denied_close_flushes_hook_messages_and_clears_exit_request() {
    let views = Rc::new(Cell::new(0));
    let hook_calls = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(CloseRequestApp {
        approve: false,
        label: "idle",
        views: Rc::clone(&views),
        hook_calls: Rc::clone(&hook_calls),
    });
    assert_eq!(label_text(&mut tree, "status"), "idle");
    assert_eq!(views.get(), 1);

    assert!(!host.on_close_request(&mut tree));

    assert_eq!(hook_calls.get(), 1);
    assert_eq!(
        label_text(&mut tree, "status"),
        "dialog",
        "否决当帧必须重建树"
    );
    assert_eq!(views.get(), 2);
    assert!(
        !host.take_exit_request(),
        "关闭钩子内误触的 request_exit 必须被清除"
    );
}

#[test]
fn approved_close_does_not_rebuild_tree() {
    let views = Rc::new(Cell::new(0));
    let hook_calls = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(CloseRequestApp {
        approve: true,
        label: "idle",
        views: Rc::clone(&views),
        hook_calls: Rc::clone(&hook_calls),
    });

    assert!(host.on_close_request(&mut tree));

    assert_eq!(hook_calls.get(), 1);
    assert_eq!(views.get(), 1, "批准关闭后运行时即将终止，不应额外重建");
    assert_eq!(label_text(&mut tree, "status"), "idle");
    assert!(!host.take_exit_request());
}

enum SessionEndMsg {
    Queued,
}

struct SessionEndApp {
    saved: bool,
    queued_seen: bool,
    views: Rc<Cell<usize>>,
}

impl App for SessionEndApp {
    type Msg = SessionEndMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            SessionEndMsg::Queued => self.queued_seen = true,
        }
    }

    fn on_session_end(&mut self, cx: &mut Cx<Self::Msg>) {
        self.saved = true;
        cx.send(SessionEndMsg::Queued);
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        text("session")
    }
}

#[test]
fn session_end_saves_state_synchronously_without_pumping_messages() {
    let views = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(SessionEndApp {
        saved: false,
        queued_seen: false,
        views: Rc::clone(&views),
    });
    let info = SessionEndInfo::new(true, false, true);
    assert!(info.logoff());
    assert!(info.close_application());

    host.on_session_end(&mut tree, info);

    assert!(host.app.saved, "会话结束钩子必须同步保存应用状态");
    assert!(!host.app.queued_seen, "会话结束路径不能依赖消息队列");
    assert_eq!(views.get(), 1);
}

fn assert_run_app_many_signature<A, F>()
where
    A: App,
    F: FnMut(usize) -> A + Send + 'static,
{
    let _: fn(Vec<y901_runtime::Options>, F) -> Result<(), String> = run_app_many::<A, F>;
}

#[test]
fn run_app_many_has_expected_api() {
    fn make_window(_: usize) -> ScrollApp {
        ScrollApp
    }

    assert_run_app_many_signature::<ScrollApp, fn(usize) -> ScrollApp>();
    let _ = make_window;
}

#[test]
fn progress_clamps_value_and_forwards_show_text_label_and_flex() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<()>::default();
    let widget = progress(1.5)
        .id("progress")
        .show_text(true)
        .label("upload")
        .flex(flex)
        .into_widget("app", None, &mut registry);
    let semantics = widget.semantics();
    assert_eq!(semantics.value, "1.00");
    assert_eq!(semantics.label, "upload");
    assert_eq!(widget.flex(), flex);
    let mut probe = RenderProbe::default();
    render_widget(widget, &mut probe);
    assert_eq!(probe.texts.len(), 1, "show_text(true) 应绘制百分比文字");

    let mut registry = CommandRegistry::<()>::default();
    let widget = progress(-0.5)
        .show_text(false)
        .into_widget("app", None, &mut registry);
    assert_eq!(widget.semantics().value, "0.00");
    let mut probe = RenderProbe::default();
    render_widget(widget, &mut probe);
    assert!(probe.texts.is_empty(), "show_text(false) 不得绘制文字");
}

#[derive(Debug, PartialEq, Eq)]
enum SelectTestMsg {
    Changed(usize),
}

#[test]
fn select_forwards_attrs_and_dispatches_strict_index_commands() {
    let flex = FlexItem::width(140.0);
    let mut registry = CommandRegistry::<SelectTestMsg>::default();
    let mut widget = select(
        vec!["low".to_string(), "medium".to_string(), "high".to_string()],
        Some(1),
        SelectTestMsg::Changed,
    )
    .id("priority")
    .label("priority")
    .disabled(true)
    .flex(flex)
    .into_widget("app", None, &mut registry);
    let combo = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<ComboBox>())
        .expect("widget should be ComboBox");
    assert_eq!(combo.selected_index(), Some(1));
    assert!(combo.is_disabled());
    assert_eq!(combo.semantics().label, "priority");
    assert_eq!(combo.flex(), flex);

    assert_eq!(
        registry.dispatch(&Command::app("priority", Json::obj().set("index", 2))),
        Some(SelectTestMsg::Changed(2))
    );
    for args in [
        Json::obj().set("index", -1),
        Json::obj().set("index", 0.5),
        Json::obj().set("index", f32::NAN),
        Json::obj().set("index", "2"),
        Json::obj(),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("priority", args)),
            None,
            "非法 index 必须被拒绝"
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TabsTestMsg {
    Changed(usize),
}

#[test]
fn tabs_is_header_only_and_dispatches_change_index() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<TabsTestMsg>::default();
    let mut widget = tabs(
        vec!["one".to_string(), "two".to_string(), "three".to_string()],
        1,
        TabsTestMsg::Changed,
    )
    .id("views")
    .label("workspace views")
    .disabled(true)
    .flex(flex)
    .into_widget("app", None, &mut registry);
    let semantics = widget.semantics();
    assert_eq!(semantics.value, "1");
    assert!(!widget.wants_tick(), "初始选择不得启动过渡动画或订阅 Tick");
    assert_eq!(semantics.label, "workspace views");
    assert!(widget.is_disabled());
    assert_eq!(widget.flex(), flex);
    assert!(
        widget.children().is_empty(),
        "应用层 tabs 只承载标签栏，不构造成内容容器"
    );
    let mut cache = LayoutCache::new();
    let measured = widget.measure(
        &Metrics,
        Constraints::loose(Size::new(240.0, 120.0)),
        &mut cache,
    );
    assert_eq!(measured.h, 32.0, "content_height(0.0) 应只剩标签栏高度");

    assert_eq!(
        registry.dispatch(&Command::app("views", Json::obj().set("index", 2))),
        Some(TabsTestMsg::Changed(2))
    );
    assert_eq!(
        registry.dispatch(&Command::app("views", Json::obj().set("index", -1))),
        None
    );
}

#[derive(Debug, PartialEq, Eq)]
enum TableTestMsg {
    Selected(TableSelection),
}

#[test]
fn table_forwards_attrs_and_dispatches_selection_payloads() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<TableTestMsg>::default();
    let mut widget = table(
        vec![TableColumn::flex("name"), TableColumn::flex("status")],
        vec![
            vec!["a".to_string(), "queued".to_string()],
            vec!["b".to_string(), "running".to_string()],
            vec!["c".to_string(), "done".to_string()],
            vec!["d".to_string(), "done".to_string()],
        ],
        TableTestMsg::Selected,
    )
    .id("tasks")
    .selected(Some(1))
    .selected_rows(vec![1, 3])
    .multi_select(true)
    .label("tasks")
    .flex(flex)
    .into_widget("app", None, &mut registry);
    let table_widget = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Table>())
        .expect("widget should be Table");
    assert_eq!(table_widget.len(), 4);
    assert_eq!(table_widget.selected_index(), Some(1));
    assert_eq!(table_widget.selected_indices(), vec![1, 3]);
    assert!(table_widget.is_multi_select());
    assert_eq!(table_widget.semantics().label, "tasks");
    assert_eq!(table_widget.flex(), flex);
    let semantics = table_widget.semantics();
    assert!(semantics
        .props
        .iter()
        .any(|(key, value)| key == "columns" && value == "2"));
    assert!(semantics
        .props
        .iter()
        .any(|(key, value)| key == "rows" && value == "4"));

    assert_eq!(
        registry.dispatch(&Command::app(
            "tasks",
            Json::obj().set("row", 1).set("rows", vec![1, 3]),
        )),
        Some(TableTestMsg::Selected(TableSelection {
            row: 1,
            rows: vec![1, 3],
        }))
    );
    assert_eq!(
        registry.dispatch(&Command::app("tasks", Json::obj().set("row", 2))),
        Some(TableTestMsg::Selected(TableSelection {
            row: 2,
            rows: vec![2],
        })),
        "rows 缺失时必须回退为 [row]"
    );
    assert_eq!(
        registry.dispatch(&Command::app(
            "tasks",
            Json::obj().set("row", 2).set("rows", vec!["bad"]),
        )),
        Some(TableTestMsg::Selected(TableSelection {
            row: 2,
            rows: vec![2],
        })),
        "rows 非法时同样回退为 [row]"
    );
    assert_eq!(
        registry.dispatch(&Command::app(
            "tasks",
            Json::obj().set("row", 0.5).set("rows", vec![1]),
        )),
        None,
        "非法 row 必须拒绝整条命令"
    );
}

#[test]
fn table_without_selected_rows_keeps_single_row_selection() {
    let mut registry = CommandRegistry::<TableTestMsg>::default();
    let mut widget = table(
        vec![TableColumn::flex("name")],
        vec![
            vec!["a".to_string()],
            vec!["b".to_string()],
            vec!["c".to_string()],
        ],
        TableTestMsg::Selected,
    )
    .id("tasks")
    .selected(Some(1))
    .multi_select(true)
    .into_widget("app", None, &mut registry);
    let table_widget = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Table>())
        .expect("widget should be Table");
    assert_eq!(table_widget.selected_index(), Some(1));
    assert_eq!(table_widget.selected_indices(), vec![1]);
    assert!(table_widget.is_multi_select());
}

#[test]
fn table_selected_rows_with_active_row_outside_set_uses_first_visible_member() {
    let mut registry = CommandRegistry::<TableTestMsg>::default();
    let mut widget = table(
        vec![TableColumn::flex("name")],
        vec![
            vec!["a".to_string()],
            vec!["b".to_string()],
            vec!["c".to_string()],
            vec!["d".to_string()],
        ],
        TableTestMsg::Selected,
    )
    .id("tasks")
    .selected(Some(2))
    .selected_rows(vec![3, 1])
    .multi_select(true)
    .into_widget("app", None, &mut registry);
    let table_widget = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Table>())
        .expect("widget should be Table");
    assert_eq!(table_widget.selected_index(), Some(1));
    assert_eq!(table_widget.selected_indices(), vec![1, 3]);
}

struct TableControlledApp {
    active_row: Option<usize>,
    selected_rows: Vec<usize>,
    views: Rc<Cell<usize>>,
}

impl App for TableControlledApp {
    type Msg = TableTestMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            TableTestMsg::Selected(selection) => {
                self.active_row = Some(selection.row);
                self.selected_rows = selection.rows;
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        table(
            vec![TableColumn::flex("name")],
            vec![
                vec!["a".to_string()],
                vec!["b".to_string()],
                vec!["c".to_string()],
                vec!["d".to_string()],
            ],
            TableTestMsg::Selected,
        )
        .id("tasks")
        .selected(self.active_row)
        .selected_rows(self.selected_rows.clone())
        .multi_select(true)
    }
}

#[test]
fn table_controlled_multi_selection_survives_rebuild() {
    let views = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(TableControlledApp {
        active_row: None,
        selected_rows: Vec::new(),
        views: Rc::clone(&views),
    });
    assert_eq!(views.get(), 1);

    assert!(host.command(
        &mut tree,
        Command::app("tasks", Json::obj().set("row", 3).set("rows", vec![1, 3])),
    ));
    host.idle(&mut tree);

    assert_eq!(host.app.active_row, Some(3));
    assert_eq!(host.app.selected_rows, vec![1, 3]);
    assert_eq!(views.get(), 2, "命令消息应触发一次重建");

    let mut state = None;
    assert!(tree.with_node_mut("tasks", &mut |widget| {
        let table = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<Table>())
            .expect("node should be Table");
        state = Some((
            table.selected_index(),
            table.selected_indices(),
            table.is_multi_select(),
        ));
    }));
    let (active, selected, multi) = state.expect("Table node should exist");
    assert_eq!(active, Some(3));
    assert_eq!(selected, vec![1, 3]);
    assert!(multi);
}

enum FocusTestMsg {
    FocusInput,
    Clear,
}

struct FocusTestApp {
    init_focus: bool,
    views: Rc<Cell<usize>>,
}

impl App for FocusTestApp {
    type Msg = FocusTestMsg;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        if self.init_focus {
            cx.focus("focus.input");
        }
    }

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            FocusTestMsg::FocusInput => cx.focus("focus.input"),
            FocusTestMsg::Clear => cx.clear_focus(),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        column(vec![
            button("focus", || FocusTestMsg::FocusInput).id("focus.button"),
            button("clear", || FocusTestMsg::Clear).id("clear.button"),
            text_input(String::new(), |_| FocusTestMsg::FocusInput).id("focus.input"),
        ])
    }
}

#[test]
fn focus_requests_apply_after_init_and_idle_without_triggering_rebuilds() {
    let views = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(FocusTestApp {
        init_focus: true,
        views: Rc::clone(&views),
    });
    assert_eq!(tree.focus(), Some("focus.input"), "init 中的 focus 应生效");
    assert_eq!(views.get(), 1);

    host.cx.clear_focus();
    host.idle(&mut tree);
    assert_eq!(tree.focus(), None);
    assert_eq!(views.get(), 1, "clear_focus 不得触发重建");

    assert!(host.command(&mut tree, Command::app("focus.button", Json::obj())));
    host.idle(&mut tree);
    assert_eq!(
        tree.focus(),
        Some("focus.input"),
        "update 中的 focus 应在 idle 末尾生效"
    );
    assert_eq!(views.get(), 2, "按钮消息本身应触发一次重建");

    assert!(host.command(&mut tree, Command::app("clear.button", Json::obj())));
    host.idle(&mut tree);
    assert_eq!(tree.focus(), None, "update 中的 clear_focus 应生效");
    assert_eq!(views.get(), 3);

    host.cx.focus("focus.input");
    host.cx.clear_focus();
    host.idle(&mut tree);
    assert_eq!(tree.focus(), None, "后写的 clear_focus 应覆盖 focus");
    assert_eq!(views.get(), 3, "焦点请求不得触发重建");

    host.cx.focus("focus.input");
    host.idle(&mut tree);
    assert_eq!(tree.focus(), Some("focus.input"));
    assert_eq!(views.get(), 3, "已有 id 的焦点请求也不得触发重建");

    host.cx.focus("missing.focus");
    host.idle(&mut tree);
    assert_eq!(
        tree.focus(),
        Some("focus.input"),
        "不存在的 id 应 best-effort 失败且保留旧焦点"
    );
    assert_eq!(views.get(), 3);
}

enum ThemeTestMsg {
    Switch,
}

struct ThemeTestApp {
    views: Rc<Cell<usize>>,
}

impl App for ThemeTestApp {
    type Msg = ThemeTestMsg;

    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match msg {
            ThemeTestMsg::Switch => cx.set_theme(y901_ui::theme::Theme::DARK),
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        self.views.set(self.views.get() + 1);
        button("switch theme", || ThemeTestMsg::Switch).id("theme.button")
    }
}

#[test]
fn theme_request_is_consumed_once_and_does_not_mark_dirty() {
    let views = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(ThemeTestApp {
        views: Rc::clone(&views),
    });
    assert_eq!(Host::take_theme_request(&mut host), None);

    assert!(host.command(&mut tree, Command::app("theme.button", Json::obj())));
    host.idle(&mut tree);
    assert_eq!(
        Host::take_theme_request(&mut host),
        Some(y901_ui::theme::Theme::DARK)
    );
    assert_eq!(Host::take_theme_request(&mut host), None);
    assert_eq!(views.get(), 2);

    host.cx.set_theme(y901_ui::theme::LIGHT);
    host.idle(&mut tree);
    assert_eq!(views.get(), 2, "set_theme 不得触发重建");
    assert_eq!(
        Host::take_theme_request(&mut host),
        Some(y901_ui::theme::LIGHT)
    );
    assert_eq!(Host::take_theme_request(&mut host), None);
}

#[derive(Debug, PartialEq)]
enum SliderTestMsg {
    Changed(f32),
}

#[test]
fn slider_forwards_attrs_and_dispatches_strict_clamped_values() {
    let flex = FlexItem::width(180.0);
    let mut registry = CommandRegistry::<SliderTestMsg>::default();
    let widget = slider(0.2, SliderTestMsg::Changed)
        .id("volume")
        .step(0.25)
        .label("volume")
        .disabled(true)
        .flex(flex)
        .into_widget("app", None, &mut registry);
    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.value, "0.20");
    assert_eq!(semantics.value_step, Some(0.25));
    assert_eq!(semantics.label, "volume");
    assert!(semantics.disabled);

    assert_eq!(
        registry.dispatch(&Command::app("volume", Json::obj().set("value", 0.25))),
        Some(SliderTestMsg::Changed(0.25))
    );
    assert_eq!(
        registry.dispatch(&Command::app("volume", Json::obj().set("value", 1.5))),
        Some(SliderTestMsg::Changed(1.0)),
        "超界值必须 clamp 到 1"
    );
    assert_eq!(
        registry.dispatch(&Command::app("volume", Json::obj().set("value", -0.5))),
        Some(SliderTestMsg::Changed(0.0)),
        "超界值必须 clamp 到 0"
    );
    for args in [
        Json::obj().set("value", f64::NAN),
        Json::obj().set("value", f64::INFINITY),
        Json::obj().set("value", f64::NEG_INFINITY),
        Json::obj().set("value", "0.5"),
        Json::obj(),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("volume", args)),
            None,
            "NaN、Infinity、非数字与缺失 value 必须被拒绝"
        );
    }
}

#[test]
fn slider_keyboard_step_is_reflected_in_change_command() {
    let mut registry = CommandRegistry::<SliderTestMsg>::default();
    let root = slider(0.0, SliderTestMsg::Changed)
        .id("volume")
        .step(0.25)
        .flex(FlexItem::fill())
        .into_widget("app", None, &mut registry);
    let mut tree = UiTree::new(root);
    tree.layout(Size::new(200.0, 40.0), &Metrics);
    assert!(tree.set_focus(Some("volume".to_string())).is_ok());

    let event = UiEvent::Key {
        key: y901_ui::Key::Right,
        modifiers: Default::default(),
    };
    assert_eq!(tree.dispatch(&event), EventResult::Redraw);
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 1, "一次方向键输入应只发一条命令");
    assert!(matches!(
        &commands[0],
        Command::App { name, args }
            if name == "volume"
                && args
                    .get("value")
                    .and_then(Json::as_f64)
                    .is_some_and(|value| (value - 0.25).abs() < 1e-6)
    ));
    assert_eq!(
        registry.dispatch(&commands[0]),
        Some(SliderTestMsg::Changed(0.25)),
        "step(0.25) 后方向键应产生 0.25"
    );
}

#[derive(Debug, PartialEq, Eq)]
enum TreeTestMsg {
    Selected(Vec<usize>),
}

fn tree_test_items() -> Vec<TreeItem> {
    vec![TreeItem::branch(
        "root",
        vec![
            TreeItem::leaf("first"),
            TreeItem::branch("second", vec![TreeItem::leaf("nested")]),
        ],
    )]
}

#[test]
fn tree_forwards_attrs_and_dispatches_strict_visible_paths() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<TreeTestMsg>::default();
    let mut widget = tree(tree_test_items(), TreeTestMsg::Selected)
        .id("files")
        .selected_path(vec![0, 1])
        .label("files")
        .flex(flex)
        .into_widget("app", None, &mut registry);
    let tree_view = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<TreeView>())
        .expect("widget should be TreeView");
    assert_eq!(tree_view.visible_len(), 4);
    assert_eq!(tree_view.selected(), Some(&vec![0, 1]));
    assert_eq!(tree_view.semantics().label, "files");
    assert_eq!(tree_view.flex(), flex);

    assert_eq!(
        registry.dispatch(&Command::app("files", Json::obj().set("path", vec![0, 1]),)),
        Some(TreeTestMsg::Selected(vec![0, 1]))
    );
    for path in [
        Json::Arr(vec![Json::Num(-1.0)]),
        Json::Arr(vec![Json::Num(0.5)]),
        Json::Arr(vec![Json::Str("0".to_string())]),
        Json::Arr(vec![Json::Num(0.0), Json::Str("1".to_string())]),
        Json::Num(0.0),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("files", Json::obj().set("path", path))),
            None,
            "含负数、小数、非数字或非数组的 path 必须被拒绝"
        );
    }
    assert_eq!(
        registry.dispatch(&Command::app("files", Json::obj())),
        None,
        "缺失 path 必须被拒绝"
    );
}

#[test]
fn tree_invalid_initial_path_is_ignored_without_panicking() {
    let mut registry = CommandRegistry::<TreeTestMsg>::default();
    let mut widget = tree(tree_test_items(), TreeTestMsg::Selected)
        .id("files")
        .selected_path(vec![99])
        .into_widget("app", None, &mut registry);
    let tree_view = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<TreeView>())
        .expect("widget should be TreeView");
    assert_eq!(tree_view.selected(), None);
    assert_eq!(tree_view.visible_len(), 4);
}

#[derive(Debug, PartialEq, Eq)]
enum RadioGroupTestMsg {
    Changed(usize),
}

#[test]
fn radio_group_forwards_attrs_and_dispatches_strict_index_commands() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<RadioGroupTestMsg>::default();
    let widget = radio_group(
        vec!["low".to_string(), "medium".to_string(), "high".to_string()],
        Some(1),
        RadioGroupTestMsg::Changed,
    )
    .id("plan")
    .label("plan")
    .disabled(true)
    .flex(flex)
    .into_widget("app", None, &mut registry);

    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "plan");
    assert!(semantics.disabled);
    assert_eq!(semantics.value, "1");

    assert_eq!(
        registry.dispatch(&Command::app("plan", Json::obj().set("index", 2))),
        Some(RadioGroupTestMsg::Changed(2))
    );
    for args in [
        Json::obj().set("index", 3),
        Json::obj().set("index", -1),
        Json::obj().set("index", 0.5),
        Json::obj().set("index", "2"),
        Json::obj(),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("plan", args)),
            None,
            "越界、负数、小数、非数字与缺失 index 必须被拒绝"
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SwitchTestMsg {
    Changed(bool),
}

#[test]
fn switch_maps_bare_bool_payload_and_rejects_invalid_commands() {
    let flex = FlexItem::width(80.0);
    let mut registry = CommandRegistry::<SwitchTestMsg>::default();
    let widget = switch(true, SwitchTestMsg::Changed)
        .id("notify")
        .label("notifications")
        .disabled(true)
        .flex(flex)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "notifications");
    assert!(semantics.disabled);
    assert_eq!(semantics.checked, Some(true));

    assert_eq!(
        registry.dispatch(&Command::app("notify", Json::from(false))),
        Some(SwitchTestMsg::Changed(false))
    );
    for args in [
        Json::obj().set("checked", true),
        Json::Str("true".to_string()),
        Json::Null,
        Json::Num(1.0),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("notify", args)),
            None,
            "开关只接受裸 JSON bool"
        );
    }
}

#[derive(Debug, PartialEq)]
enum NumberInputTestMsg {
    Changed(f64),
    Submitted(f64),
}

#[test]
fn number_input_forwards_range_step_decimals_and_dispatches_finite_values() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<NumberInputTestMsg>::default();
    let mut widget = number_input(1.23456, NumberInputTestMsg::Changed)
        .id("quantity")
        .step(0.25)
        .range(0.0, 10.0)
        .decimals(2)
        .label("quantity")
        .disabled(true)
        .flex(flex)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.flex(), flex);
    let input = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<NumberInput>())
        .expect("widget should be NumberInput");
    assert_eq!(input.value(), 1.23);
    let semantics = input.semantics();
    assert_eq!(semantics.label, "quantity");
    assert!(semantics.disabled);
    assert_eq!(semantics.value, "1.23");
    assert_eq!(semantics.value_step, Some(0.25));
    assert_eq!(semantics.value_range, Some((0.0, 10.0)));

    assert_eq!(
        registry.dispatch(&Command::app("quantity", Json::obj().set("value", 2.5))),
        Some(NumberInputTestMsg::Changed(2.5))
    );
    for args in [
        Json::obj().set("value", f64::NAN),
        Json::obj().set("value", f64::INFINITY),
        Json::obj().set("value", f64::NEG_INFINITY),
        Json::obj().set("value", "2.5"),
        Json::obj(),
        Json::Num(2.5),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("quantity", args)),
            None,
            "缺失、非数字、非有限或非对象载荷必须被拒绝"
        );
    }
}

#[test]
fn number_input_invalid_range_is_ignored_without_panicking() {
    for (min, max) in [(f64::NAN, 10.0), (0.0, f64::INFINITY), (9.0, 1.0)] {
        let mut registry = CommandRegistry::<NumberInputTestMsg>::default();
        let mut widget = number_input(5.0, NumberInputTestMsg::Changed)
            .id("number")
            .range(min, max)
            .into_widget("app", None, &mut registry);
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<NumberInput>())
            .expect("widget should be NumberInput");
        assert_eq!(
            input.semantics().value_range,
            None,
            "非法 range 必须由控件忽略且不 panic"
        );
    }
}

#[test]
fn number_input_on_submit_registers_suffixed_strict_command() {
    let mut registry = CommandRegistry::<NumberInputTestMsg>::default();
    number_input(1.0, NumberInputTestMsg::Changed)
        .id("qty")
        .on_submit(NumberInputTestMsg::Submitted)
        .into_widget("app", None, &mut registry);

    assert_eq!(
        registry.dispatch(&Command::app("qty:submit", Json::obj().set("value", 3.5),)),
        Some(NumberInputTestMsg::Submitted(3.5))
    );
    assert_eq!(
        registry.dispatch(&Command::app("qty", Json::obj().set("value", 2.5))),
        Some(NumberInputTestMsg::Changed(2.5)),
        "submit handler 不得覆盖原 change 命令"
    );
    for args in [
        Json::obj().set("value", f64::NAN),
        Json::obj().set("value", f64::INFINITY),
        Json::obj().set("value", f64::NEG_INFINITY),
        Json::obj().set("value", "3.5"),
        Json::obj(),
        Json::Num(3.5),
    ] {
        assert_eq!(
            registry.dispatch(&Command::app("qty:submit", args)),
            None,
            "缺失、非数字或非有限的 submit value 必须被拒绝"
        );
    }
}

#[test]
fn on_submit_is_ignored_for_non_number_input_elements() {
    let mut registry = CommandRegistry::<()>::default();
    let widget = checkbox("accept", false, |_| ())
        .id("accept")
        .on_submit(|_| ())
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.semantics().checked, Some(false));
    assert_eq!(
        registry.dispatch(&Command::app("accept", Json::from(true))),
        Some(())
    );
    assert_eq!(
        registry.dispatch(&Command::app(
            "accept:submit",
            Json::obj().set("value", 1.0)
        )),
        None,
        "非 number_input 元素不得注册 submit 命令"
    );
}

#[test]
fn spinner_builds_without_command_and_forwards_label_flex_size() {
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<()>::default();
    let mut widget = spinner()
        .id("loading")
        .label("loading")
        .flex(flex)
        .spinner_size(48.0)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "loading");
    assert!(semantics
        .props
        .iter()
        .any(|(key, value)| key == "busy" && value == "true"));
    assert_eq!(
        registry.dispatch(&Command::app("loading", Json::obj())),
        None,
        "Spinner 是显示型控件，不得注册命令"
    );

    let mut cache = LayoutCache::new();
    let measured = widget.measure(
        &Metrics,
        Constraints::loose(Size::new(200.0, 200.0)),
        &mut cache,
    );
    assert_eq!(measured, Size::new(48.0, 48.0));
}

#[derive(Debug, PartialEq, Eq)]
enum ListViewTestMsg {
    Selected(ListSelection),
}

#[test]
fn list_view_forwards_selection_attrs_and_dispatches_selection_payloads() {
    let flex = FlexItem::fill();
    let painted = Rc::new(Cell::new(0usize));
    let painter_count = Rc::clone(&painted);
    let mut registry = CommandRegistry::<ListViewTestMsg>::default();
    let mut widget = list_view(4, 20.0, ListViewTestMsg::Selected, move |_, _, _| {
        painter_count.set(painter_count.get() + 1)
    })
    .id("rows")
    .selected(Some(2))
    .multi_select(true)
    .label("rows")
    .flex(flex)
    .into_widget("app", None, &mut registry);

    assert_eq!(widget.flex(), flex);
    let list = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<ListView>())
        .expect("widget should be ListView");
    assert_eq!(list.row_count(), 4);
    assert_eq!(list.selected_index(), Some(2));
    assert!(list.is_multi_select());
    assert_eq!(list.selected_indices(), vec![2]);
    assert_eq!(list.semantics().label, "rows");

    assert_eq!(
        registry.dispatch(&Command::app(
            "rows",
            Json::obj()
                .set("row", 1)
                .set("rows", vec![1, 3])
                .set("selected_count", 99),
        )),
        Some(ListViewTestMsg::Selected(ListSelection {
            row: 1,
            rows: vec![1, 3],
        })),
        "selected_count 应被忽略"
    );
    assert_eq!(
        registry.dispatch(&Command::app("rows", Json::obj().set("row", 2))),
        Some(ListViewTestMsg::Selected(ListSelection {
            row: 2,
            rows: vec![2],
        })),
        "rows 缺失时必须回退为 [row]"
    );
    assert_eq!(
        registry.dispatch(&Command::app(
            "rows",
            Json::obj().set("row", 2).set("rows", vec!["bad"]),
        )),
        Some(ListViewTestMsg::Selected(ListSelection {
            row: 2,
            rows: vec![2],
        })),
        "rows 非法时同样回退为 [row]"
    );
    assert_eq!(
        registry.dispatch(&Command::app(
            "rows",
            Json::obj().set("row", 0.5).set("rows", vec![1]),
        )),
        None,
        "非法 row 必须拒绝整条命令"
    );

    let mut probe = RenderProbe::default();
    render_widget(widget, &mut probe);
    assert!(painted.get() > 0, "painter 应在可见行绘制时被调用");
}

#[test]
fn list_view_selected_rows_backfills_controlled_multi_selection_without_commands() {
    let selected_calls = Rc::new(Cell::new(0usize));
    let callback_count = Rc::clone(&selected_calls);
    let mut registry = CommandRegistry::<ListViewTestMsg>::default();
    let mut widget = list_view(
        4,
        20.0,
        move |selection| {
            callback_count.set(callback_count.get() + 1);
            ListViewTestMsg::Selected(selection)
        },
        |_, _, _| {},
    )
    .id("rows")
    .multi_select(true)
    .selected(Some(1))
    .selected_rows(vec![0, 3])
    .into_widget("app", None, &mut registry);

    let list = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<ListView>())
        .expect("widget should be ListView");
    assert_eq!(list.selected_indices(), vec![0, 3]);
    assert_eq!(selected_calls.get(), 0, "构建期不得调用选择回调");

    let mut tree = UiTree::new(widget);
    assert!(tree.drain_commands().is_empty(), "构建期不得发出选择命令");
}

#[test]
fn list_view_selected_rows_with_multiple_rows_is_ignored_in_single_select_mode() {
    let mut registry = CommandRegistry::<ListViewTestMsg>::default();
    let mut widget = list_view(4, 20.0, ListViewTestMsg::Selected, |_, _, _| {})
        .id("rows")
        .selected(Some(1))
        .selected_rows(vec![0, 3])
        .into_widget("app", None, &mut registry);

    let list = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<ListView>())
        .expect("widget should be ListView");
    assert_eq!(
        list.selected_indices(),
        vec![1],
        "单选模式下多行集合必须整次拒绝并保持当前选择"
    );
}

struct NumberInputDraftApp {
    value: f64,
    changes: usize,
    submits: usize,
}

enum NumberInputDraftMsg {
    Changed(f64),
    Submitted(f64),
}

impl App for NumberInputDraftApp {
    type Msg = NumberInputDraftMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            NumberInputDraftMsg::Changed(value) => {
                self.changes += 1;
                self.value = value;
            }
            NumberInputDraftMsg::Submitted(value) => {
                assert!(value.is_finite());
                self.submits += 1;
            }
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        number_input(self.value, NumberInputDraftMsg::Changed)
            .id("num")
            .on_submit(NumberInputDraftMsg::Submitted)
    }
}

fn number_input_display_text(tree: &mut UiTree, id: &str) -> String {
    let mut text = None;
    assert!(tree.with_node_mut(id, &mut |widget| {
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<NumberInput>())
            .expect("node should be NumberInput");
        text = Some(input.semantics().value);
    }));
    text.expect("number input display text")
}

#[test]
fn number_input_draft_is_not_committed_by_unrelated_rebuild() {
    let (mut host, mut tree) = AppHost::new(NumberInputDraftApp {
        value: 5.0,
        changes: 0,
        submits: 0,
    });
    tree.layout(Size::new(240.0, 80.0), &Metrics);

    assert!(tree.set_focus(Some("num".to_string())).is_ok());
    assert!(tree.drain_commands().is_empty(), "初始化与聚焦不应产生命令");

    tree.dispatch(&UiEvent::Text("9".to_string()));
    assert_eq!(number_input_display_text(&mut tree, "num"), "59");
    assert!(
        tree.drain_commands().is_empty(),
        "未提交草稿本身不得产生命令"
    );

    host.cx.request_redraw();
    host.idle(&mut tree);

    assert_eq!(host.app.changes, 0, "无关重建不得提交草稿");
    assert_eq!(host.app.submits, 0, "无关重建不得触发提交");
    assert!(
        tree.drain_commands().is_empty(),
        "旧树 synthetic blur 命令必须被 replace_root 丢弃"
    );
    assert_eq!(
        number_input_display_text(&mut tree, "num"),
        "59",
        "草稿必须跨整树重建保留"
    );
    assert_eq!(tree.focus(), Some("num"));

    assert!(tree.set_focus(None).is_ok());
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 1, "真实失焦必须恰好提交一次");
    for command in commands {
        assert!(host.command(&mut tree, command));
    }
    host.idle(&mut tree);

    assert_eq!(host.app.changes, 1);
    assert_eq!(host.app.value, 59.0);
    assert_eq!(host.app.submits, 0);

    assert!(tree.set_focus(Some("num".to_string())).is_ok());
    tree.dispatch(&UiEvent::Text("9".to_string()));
    assert_eq!(number_input_display_text(&mut tree, "num"), "599");
    tree.dispatch(&UiEvent::Key {
        key: y901_ui::Key::Enter,
        modifiers: Default::default(),
    });
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 2, "Enter 应产生变更与提交两条命令");
    for command in commands {
        assert!(host.command(&mut tree, command));
    }
    host.idle(&mut tree);

    assert_eq!(host.app.submits, 1);
    assert_eq!(host.app.changes, 2);
    assert_eq!(host.app.value, 599.0);
}
