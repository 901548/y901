use super::*;
use crate::runtime::Host;
use crate::ui::layout::LayoutCache;
use crate::ui::{
    Color, Command, Constraints, EventCtx, EventResult, Json, MouseButton, Pos, Rect, RenderCtx,
    Size, TextMetrics, TextStyle, UiEvent, Widget,
};
use std::cell::Cell;
use std::rc::Rc;
use y901_widgets::{ScrollView, TextArea, TextInput, TextLabel};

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
