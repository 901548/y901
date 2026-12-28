use super::*;
use crate::runtime::{Host, LifecycleEvent, SessionEndInfo, Waker};
use crate::ui::layout::LayoutCache;
use crate::ui::theme::ThemeTokens;
use crate::ui::{
    Color, Command, Constraints, EventCtx, EventResult, FontStyle, FontWeight, Json, Key,
    LiveRegion, Modifiers, MouseButton, Pos, Rect, RenderCtx, Role, Semantics, Size, TextAlign,
    TextDirection, TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget, WrapMode,
};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use y901_widgets::{
    AlertKind, BadgeKind, ComboBox, FormField, ListView, NumberInput, ScrollView, SearchField,
    StatusBarItem, Table, TableColumn, TextArea, TextInput, TextLabel, TreeItem, TreeView,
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

#[derive(Clone, Debug)]
struct StyledPaint {
    origin: Pos,
    text: String,
    style: TextStyle,
    typography: TypographyStyle,
    direction: Option<TextDirection>,
    baseline_offset: Option<f32>,
}

struct ElementProbe {
    size: Size,
    styled: Vec<StyledPaint>,
    legacy: Vec<String>,
    fills: Vec<Rect>,
}

impl ElementProbe {
    fn new(width: f32, height: f32) -> Self {
        Self {
            size: Size::new(width, height),
            styled: Vec::new(),
            legacy: Vec::new(),
            fills: Vec::new(),
        }
    }
}

impl TextMetrics for ElementProbe {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        let height = style.size.unwrap_or(16.0);
        Size::new(text.chars().count() as f32 * 10.0, height)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        style.size.unwrap_or(16.0)
    }

    fn scale(&self) -> f32 {
        1.0
    }

    fn styled_metrics_supported(&self) -> bool {
        true
    }

    fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
        Size::new(text.chars().count() as f32 * 7.0, 20.0)
    }

    fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
        20.0
    }

    fn baseline_offset_styled(&self, _style: &TypographyStyle) -> f32 {
        16.0
    }

    fn ink_bounds_styled(&self, _style: &TypographyStyle) -> (f32, f32) {
        (0.0, 20.0)
    }
}

impl RenderCtx for ElementProbe {
    fn size(&self) -> Size {
        self.size
    }

    fn fill_rect(&mut self, rect: Rect, _color: Color) {
        self.fills.push(rect);
    }

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, _style: &TextStyle) -> f32 {
        self.legacy.push(text.to_owned());
        text.chars().count() as f32 * 10.0
    }

    fn draw_text_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
    ) -> f32 {
        self.styled.push(StyledPaint {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: typography.clone(),
            direction: None,
            baseline_offset: None,
        });
        text.chars().count() as f32 * 7.0
    }

    fn draw_text_directional_styled(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        direction: TextDirection,
    ) -> f32 {
        self.styled.push(StyledPaint {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: typography.clone(),
            direction: Some(direction),
            baseline_offset: None,
        });
        text.chars().count() as f32 * 7.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_line_styled(
        &mut self,
        origin: Pos,
        baseline_offset: f32,
        text: &str,
        style: &TextStyle,
        typography: &TypographyStyle,
        _runs: &[y901_ui::TextRun],
        direction: TextDirection,
    ) -> f32 {
        self.styled.push(StyledPaint {
            origin,
            text: text.to_owned(),
            style: *style,
            typography: typography.clone(),
            direction: Some(direction),
            baseline_offset: Some(baseline_offset),
        });
        text.chars().count() as f32 * 7.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn render_element_with_probe(mut widget: Box<dyn Widget>, probe: &mut ElementProbe) {
    let mut cache = LayoutCache::new();
    let size = widget.measure(probe, Constraints::tight(probe.size), &mut cache);
    widget.arrange(Rect::from_size(size), probe, &mut cache);
    widget.render(probe);
}

fn semantics_prop<'a>(semantics: &'a Semantics, key: &str) -> Option<&'a str> {
    semantics
        .props
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn semantics_has_action(semantics: &Semantics, action: &str) -> bool {
    semantics
        .actions
        .iter()
        .any(|candidate| candidate.name == action)
}

fn styled_texts(probe: &ElementProbe) -> Vec<&str> {
    probe
        .styled
        .iter()
        .map(|paint| paint.text.as_str())
        .collect()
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

#[test]
fn init_message_cycle_returns_structured_error_from_try_new() {
    let error = match AppHost::try_new(InitCycle) {
        Ok(_) => panic!("init 自触发循环必须失败"),
        Err(error) => error,
    };

    assert_eq!(error, AppError::InitMessageLimitExceeded { max_rounds: 64 });
    assert!(error.to_string().contains("init 消息超过 64 轮"));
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

#[test]
fn duplicate_explicit_ids_return_structured_error_from_try_new() {
    let error = match AppHost::try_new(DuplicateIdsApp) {
        Ok(_) => panic!("重复有效 ID 必须失败"),
        Err(error) => error,
    };

    assert_eq!(
        error,
        AppError::DuplicateElementIds {
            ids: vec!["duplicate".to_string()],
        }
    );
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
fn duplicate_rebuild_reports_error_without_replacing_existing_tree() {
    let (mut host, mut tree) = AppHost::new(DuplicateOnRebuild { duplicate: false });
    assert!(host.command(&mut tree, Command::app("dup", Json::obj())));
    host.idle(&mut tree);

    assert_eq!(
        host.take_error(),
        Some(AppError::DuplicateElementIds {
            ids: vec!["rebuilt.duplicate".to_string()],
        })
    );
    assert_eq!(host.take_error(), None, "take_error 必须消费错误");
    assert!(tree.find("dup").is_some(), "失败重建不得替换旧树");
    assert!(
        tree.find("rebuilt.duplicate").is_none(),
        "重复 ID 的新树不得部分挂载"
    );
}

struct DuplicateCommandApp;

impl App for DuplicateCommandApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            number_input(1.0, |_| ()).id("quantity").on_submit(|_| ()),
            button("shadow submit", || ()).id("quantity:submit"),
        ])
    }
}

struct DuplicateFallbackApp;

impl App for DuplicateFallbackApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            Element::custom_with_commands(|id| Box::new(Flex::row(id)), |_, _| Option::<()>::None)
                .id("fallback.a"),
            Element::custom_with_commands(|id| Box::new(Flex::row(id)), |_, _| Option::<()>::None)
                .id("fallback.b"),
        ])
    }
}

#[test]
fn duplicate_command_names_keep_first_registration_and_record_error() {
    let mut registry = CommandRegistry::<u8>::default();
    registry.register("same".to_string(), |_| Some(1));
    registry.register("same".to_string(), |_| Some(2));

    assert_eq!(
        registry.dispatch(&Command::app("same", Json::obj())),
        Some(1),
        "冲突登记不得覆盖已注册的命令处理器"
    );
    assert_eq!(
        registry.take_error(),
        Some(AppError::DuplicateCommand {
            name: "same".to_string(),
        })
    );
    assert_eq!(registry.take_error(), None, "错误只报告一次");
}

#[test]
fn duplicate_custom_command_fallbacks_keep_first_and_record_error() {
    let mut registry = CommandRegistry::<u8>::default();
    registry.register_fallback(Box::new(|_, _| Some(1)));
    registry.register_fallback(Box::new(|_, _| Some(2)));

    assert_eq!(
        registry.dispatch(&Command::app("custom", Json::obj())),
        Some(1),
        "冲突登记不得覆盖已注册的回退处理器"
    );
    assert_eq!(
        registry.take_error(),
        Some(AppError::DuplicateCustomCommandFallback)
    );
    assert_eq!(registry.take_error(), None, "错误只报告一次");
}

#[test]
fn duplicate_command_app_returns_structured_error_from_try_new() {
    let error = match AppHost::try_new(DuplicateCommandApp) {
        Ok(_) => panic!("重复命令名必须失败"),
        Err(error) => error,
    };

    assert_eq!(
        error,
        AppError::DuplicateCommand {
            name: "quantity:submit".to_string(),
        }
    );
}

#[test]
fn duplicate_fallback_app_returns_structured_error_from_try_new() {
    let error = match AppHost::try_new(DuplicateFallbackApp) {
        Ok(_) => panic!("重复 custom 回退必须失败"),
        Err(error) => error,
    };

    assert_eq!(error, AppError::DuplicateCustomCommandFallback);
}

#[test]
#[should_panic(expected = "y901::app 命令名重复")]
fn duplicate_command_names_still_panic_through_compat_new() {
    let _ = AppHost::new(DuplicateCommandApp);
}

#[test]
#[should_panic(expected = "y901::app 只允许一个 custom 命令回退处理器")]
fn duplicate_custom_command_fallbacks_still_panic_through_compat_new() {
    let _ = AppHost::new(DuplicateFallbackApp);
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
    tree.set_focus(Some("app#a".to_string()))
        .expect("focused keyed input");
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::End,
        modifiers: Modifiers::default(),
    });
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Left,
        modifiers: Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    });
    assert!(host.command(&mut tree, Command::app("reorder", Json::obj())));
    host.idle(&mut tree);

    assert_eq!(input_text(&mut tree, "app#a"), "alpha");
    assert_eq!(input_text(&mut tree, "app#b"), "beta");
    assert_eq!(
        tree.focus(),
        Some("app#a"),
        "keyed focus 必须跟随控件身份而非位置"
    );
    assert_eq!(
        input_selection(&mut tree, "app#a"),
        Some((4, 5)),
        "重建后必须保留真实编辑选区，而不只是受控文本"
    );
    let order: Vec<String> = tree
        .find("app")
        .expect("root")
        .children()
        .iter()
        .map(|child| child.id().to_string())
        .collect();
    assert_eq!(order[0], "app#b");
    assert_eq!(order[1], "app#a");
}

fn input_selection(tree: &mut UiTree, id: &str) -> Option<(usize, usize)> {
    let mut selection = None;
    assert!(tree.with_node_mut(id, &mut |widget| {
        let input = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("node should be TextInput");
        selection = input.selection();
    }));
    selection
}

struct KeyEscapingApp;

impl App for KeyEscapingApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            row(vec![text("inner"), text("nested").key("b")]).key("a"),
            text("slash").key("a/0"),
            text("hash").key("a#b"),
            text("percent").key("a%2F0"),
        ])
    }
}

#[test]
fn key_components_are_escaped_so_generated_ids_cannot_collide() {
    let (_host, tree) = AppHost::new(KeyEscapingApp);
    // 父 key a 的 slot 0 子节点：`app#a/0`；兄弟 key "a/0" 必须转义成不同 id。
    assert!(tree.find("app#a/0").is_some());
    assert!(tree.find("app#a%2F0").is_some());
    // 嵌套 key b：`app#a#b`；兄弟 key "a#b" 同样必须转义。
    assert!(tree.find("app#a#b").is_some());
    assert!(tree.find("app#a%23b").is_some());
    // 已包含 `%` 的 key 不得与转义结果撞车。
    assert!(tree.find("app#a%252F0").is_some());
    assert!(tree.duplicate_ids().is_empty());
}

struct KeyedListApp {
    values: Vec<(String, String)>,
    show_a: bool,
    moved: bool,
}

enum KeyedListMsg {
    RemoveA,
    ReinsertA,
    MoveB,
}

impl App for KeyedListApp {
    type Msg = KeyedListMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            KeyedListMsg::RemoveA => self.show_a = false,
            KeyedListMsg::ReinsertA => self.show_a = true,
            KeyedListMsg::MoveB => self.moved = true,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        let mut children = Vec::new();
        let mut b = None;
        for (key, value) in &self.values {
            if key == "a" {
                if self.show_a {
                    children.push(text_input(value.clone(), |_| KeyedListMsg::ReinsertA).key("a"));
                }
            } else if key == "b" {
                b = Some(text_input(value.clone(), |_| KeyedListMsg::MoveB).key("b"));
            } else {
                children.push(text_input(value.clone(), |_| KeyedListMsg::MoveB).key(key.clone()));
            }
        }
        match b {
            Some(input) if self.moved => children.push(row(vec![input]).key("move")),
            Some(input) => children.push(input),
            None => {}
        }
        children.push(button("command", || KeyedListMsg::RemoveA).id("cmd"));
        column(children)
    }
}

fn select_last_char(tree: &mut UiTree, id: &str) {
    tree.set_focus(Some(id.to_string())).expect("focus target");
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::End,
        modifiers: Modifiers::default(),
    });
    let _ = tree.dispatch(&UiEvent::Key {
        key: Key::Left,
        modifiers: Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    });
}

#[test]
fn keyed_remove_reinsert_and_cross_parent_move_do_not_leak_state() {
    let (mut host, mut tree) = AppHost::new(KeyedListApp {
        values: vec![
            ("a".to_string(), "alpha".to_string()),
            ("b".to_string(), "beta".to_string()),
        ],
        show_a: true,
        moved: false,
    });
    assert!(tree.with_node_mut("app#a", &mut |widget| {
        widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("TextInput")
            .set_text("alpha");
    }));
    assert!(tree.with_node_mut("app#b", &mut |widget| {
        widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextInput>())
            .expect("TextInput")
            .set_text("beta");
    }));
    select_last_char(&mut tree, "app#a");
    select_last_char(&mut tree, "app#b");
    assert_eq!(input_selection(&mut tree, "app#a"), Some((4, 5)));
    assert_eq!(input_selection(&mut tree, "app#b"), Some((3, 4)));

    // 移除 a 后重建：b 的状态保留，a 的旧状态不应被保留。
    host.app.show_a = false;
    host.cx.request_redraw();
    host.idle(&mut tree);
    assert!(tree.find("app#a").is_none());
    assert_eq!(input_selection(&mut tree, "app#b"), Some((3, 4)));

    // 重新插入同 key a：新控件使用新内部状态，不继承被移除前的选区。
    host.app.show_a = true;
    host.cx.request_redraw();
    host.idle(&mut tree);
    assert!(tree.find("app#a").is_some());
    assert_eq!(input_selection(&mut tree, "app#a"), None);
    assert_eq!(input_selection(&mut tree, "app#b"), Some((3, 4)));

    // 同一 key 跨父容器移动会生成新路径 ID，旧状态不得迁移。
    host.app.moved = true;
    host.cx.request_redraw();
    host.idle(&mut tree);
    assert!(tree.find("app#b").is_none());
    assert!(tree.find("app#move#b").is_some());
    assert_eq!(input_selection(&mut tree, "app#move#b"), None);
}

struct CaptureProbe {
    id: String,
    moves: Rc<Cell<u32>>,
    rect: Rect,
}

impl Widget for CaptureProbe {
    fn id(&self) -> &str {
        &self.id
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
        match event {
            UiEvent::MouseDown { .. } => {
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Handled
            }
            UiEvent::MouseMove { .. } => {
                self.moves.set(self.moves.get() + 1);
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

struct KeyedCaptureApp {
    swapped: bool,
    moves: [Rc<Cell<u32>>; 2],
}

impl KeyedCaptureApp {
    fn probe(&self, key: &str, index: usize) -> Element<()> {
        let moves = Rc::clone(&self.moves[index]);
        Element::custom(move |id| {
            Box::new(CaptureProbe {
                id: id.to_string(),
                moves: Rc::clone(&moves),
                rect: Rect::ZERO,
            })
        })
        .key(key)
    }
}

impl App for KeyedCaptureApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        if self.swapped {
            row(vec![self.probe("b", 1), self.probe("a", 0)])
        } else {
            row(vec![self.probe("a", 0), self.probe("b", 1)])
        }
    }
}

#[test]
fn keyed_reorder_preserves_pointer_capture_identity() {
    let moves = [Rc::new(Cell::new(0u32)), Rc::new(Cell::new(0u32))];
    let (mut host, mut tree) = AppHost::new(KeyedCaptureApp {
        swapped: false,
        moves: [Rc::clone(&moves[0]), Rc::clone(&moves[1])],
    });
    tree.layout(Size::new(240.0, 40.0), &Metrics);
    let rect = tree.rect_of("app#a").expect("probe a rect");
    let down = UiEvent::MouseDown {
        pos: Pos::new(rect.x + 4.0, rect.y + 4.0),
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
    };
    assert!(tree.dispatch(&down).is_handled());

    // 同 key 重排：控件身份不变，进行中的捕获必须迁移到新树里的同一身份。
    host.app.swapped = true;
    host.cx.request_redraw();
    host.idle(&mut tree);
    tree.layout(Size::new(240.0, 40.0), &Metrics);

    let outside = Pos::new(230.0, 38.0);
    let _ = tree.dispatch(&UiEvent::MouseMove { pos: outside });
    assert_eq!(moves[0].get(), 1, "捕获必须跟随稳定 key 到新树节点");
    assert_eq!(moves[1].get(), 0, "非捕获节点不得收到移动事件");

    let up = UiEvent::MouseUp {
        pos: outside,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
    };
    let _ = tree.dispatch(&up);
    let _ = tree.dispatch(&UiEvent::MouseMove { pos: outside });
    assert_eq!(moves[0].get(), 1, "抬起后捕获必须释放");
}

#[test]
fn failed_rebuild_keeps_old_registry_and_recovers_after_view_is_fixed() {
    let (mut host, mut tree) = AppHost::new(DuplicateOnRebuild { duplicate: false });
    assert!(tree.find("dup").is_some());
    assert!(host.command(&mut tree, Command::app("dup", Json::obj())));
    host.idle(&mut tree);
    assert_eq!(
        host.take_error(),
        Some(AppError::DuplicateElementIds {
            ids: vec!["rebuilt.duplicate".to_string()],
        }),
        "重复 id 必须以结构化错误报告，而不是 panic"
    );
    assert!(tree.find("dup").is_some(), "重建前预检失败不得卸载旧树");
    assert!(tree.find("rebuilt.duplicate").is_none());
    assert!(
        host.registry
            .dispatch(&Command::app("dup", Json::obj()))
            .is_some(),
        "失败重建必须保留旧命令表"
    );

    host.app.duplicate = false;
    host.cx.request_redraw();
    host.idle(&mut tree);
    assert_eq!(host.take_error(), None, "修复后的重建不得残留错误");
    assert!(tree.find("dup").is_some());
    assert!(tree.find("rebuilt.duplicate").is_none());
}

struct RestoreProbe {
    id: String,
    value: Rc<Cell<u32>>,
    saw_on_focus: Rc<Cell<Option<u32>>>,
    rect: Rect,
}

impl Widget for RestoreProbe {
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
        constraints.constrain(Size::new(40.0, 20.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn save_state(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(self.value.get()))
    }

    fn restore_state(&mut self, state: Box<dyn std::any::Any>) {
        if let Ok(value) = state.downcast::<u32>() {
            self.value.set(*value);
        }
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Focus(true)) {
            self.saw_on_focus.set(Some(self.value.get()));
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

struct RestoreBeforeFocusApp {
    cells: Rc<std::cell::RefCell<Vec<Rc<Cell<u32>>>>>,
    saw_on_focus: Rc<Cell<Option<u32>>>,
}

impl App for RestoreBeforeFocusApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        let cells = Rc::clone(&self.cells);
        let saw_on_focus = Rc::clone(&self.saw_on_focus);
        Element::custom(move |id| {
            let value = Rc::new(Cell::new(7u32));
            cells.borrow_mut().push(Rc::clone(&value));
            Box::new(RestoreProbe {
                id: id.to_string(),
                value,
                saw_on_focus: Rc::clone(&saw_on_focus),
                rect: Rect::ZERO,
            })
        })
    }
}

#[test]
fn widget_state_is_restored_before_focus_event_during_rebuild() {
    let cells = Rc::new(std::cell::RefCell::new(Vec::new()));
    let saw_on_focus = Rc::new(Cell::new(None));
    let (mut host, mut tree) = AppHost::new(RestoreBeforeFocusApp {
        cells: Rc::clone(&cells),
        saw_on_focus: Rc::clone(&saw_on_focus),
    });
    let id = tree.root().id().to_string();
    assert_eq!(id, "app");
    cells.borrow()[0].set(42);
    tree.set_focus(Some(id.clone()))
        .expect("initial focus commits");
    assert_eq!(saw_on_focus.get(), Some(42));
    saw_on_focus.set(None);

    host.cx.request_redraw();
    host.idle(&mut tree);
    assert_eq!(tree.focus(), Some(id.as_str()));
    assert_eq!(
        cells.borrow().last().map(|cell| cell.get()),
        Some(42),
        "新实例必须先恢复控件状态"
    );
    assert_eq!(
        saw_on_focus.get(),
        Some(42),
        "Focus(true) 处理器必须看到恢复后的状态"
    );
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

#[test]
fn ui_invalidation_wakes_attached_runtime_waker_after_idle() {
    let (mut host, mut tree, _handle, _views) = external_messages_app();
    let (waker, wakes) = counting_waker();
    host.attach_waker(waker);
    host.idle(&mut tree);
    wakes.store(0, Ordering::SeqCst);

    tree.invalidation().push("app");

    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "Signal/State 失效必须唤醒已附加的事件循环 waker"
    );
    assert!(tree.take_layout_request(), "失效后必须请求下一帧重排");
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

#[cfg(not(target_arch = "wasm32"))]
struct TryManyRuntime;

#[cfg(not(target_arch = "wasm32"))]
impl y901_runtime::PlatformRuntime for TryManyRuntime {
    fn run(
        &mut self,
        _host: Box<dyn y901_runtime::Host>,
        _build: Box<dyn FnOnce() -> UiTree>,
        _options: y901_runtime::Options,
    ) -> Result<(), String> {
        Err("工厂失败后不得启动窗口事件循环".to_string())
    }

    fn try_run_many(
        &mut self,
        options_list: Vec<y901_runtime::Options>,
        mut make: y901_runtime::TryWindowFactory,
    ) -> Result<(), String> {
        for (index, _options) in options_list.into_iter().enumerate() {
            make(index).map_err(|error| format!("窗口 {index}: {error}"))?;
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn run_app_many_on_returns_init_error_without_panic() {
    let mut runtime = TryManyRuntime;

    let error = run_app_many_on(&mut runtime, vec![y901_runtime::Options::default()], |_| {
        DuplicateIdsApp
    })
    .expect_err("重复 id 应作为结构化错误返回，而不是 panic");

    assert!(error.contains("窗口 0"), "错误应带窗口序号：{error}");
    assert!(
        error.contains("duplicate"),
        "错误应保留 AppError 文本：{error}"
    );
}

#[test]
fn plain_app_host_has_no_session_window_context() {
    let (host, _tree) = AppHost::new(ScrollApp);

    assert!(host.cx.window_id().is_none());
    assert!(host.cx.session().is_none());
}

#[test]
fn app_host_try_new_has_expected_api() {
    type TryNewResult = Result<(AppHost<ScrollApp>, UiTree), AppError>;

    let _: fn(ScrollApp) -> TryNewResult = AppHost::<ScrollApp>::try_new;
    let _: fn(
        y901_runtime::session::WindowId,
        y901_runtime::session::SessionHandle,
        ScrollApp,
    ) -> TryNewResult = AppHost::<ScrollApp>::try_new_in_session;
}

fn assert_run_app_session_signatures<A, F, R>()
where
    A: App,
    F: FnMut(
            y901_runtime::session::WindowId,
            y901_runtime::Options,
            y901_runtime::session::SessionHandle,
        ) -> A
        + Send
        + 'static,
    R: FnOnce(y901_runtime::session::SessionHandle) + 'static,
{
    let _: fn(
        y901_runtime::session::WindowId,
        y901_runtime::session::SessionHandle,
        A,
    ) -> (AppHost<A>, UiTree) = AppHost::<A>::new_in_session;
    let _: fn(Vec<y901_runtime::Options>, F) -> Result<(), String> = run_app_session::<A, F>;
    let _: fn(Vec<y901_runtime::Options>, F, R) -> Result<(), String> =
        run_app_session_with_handle::<A, F, R>;
}

#[test]
fn run_app_session_has_expected_api() {
    type Factory = fn(
        y901_runtime::session::WindowId,
        y901_runtime::Options,
        y901_runtime::session::SessionHandle,
    ) -> ScrollApp;
    type Ready = fn(y901_runtime::session::SessionHandle);

    assert_run_app_session_signatures::<ScrollApp, Factory, Ready>();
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
fn number_input_decimal_separator_reaches_widget_and_ignores_invalid() {
    let mut registry = CommandRegistry::<NumberInputTestMsg>::default();
    let mut widget = number_input(1.23456, NumberInputTestMsg::Changed)
        .id("quantity")
        .decimals(2)
        .decimal_separator(',')
        .into_widget("app", None, &mut registry);
    let input = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<NumberInput>())
        .expect("widget should be NumberInput");
    assert_eq!(input.semantics().value, "1,23");

    let mut registry = CommandRegistry::<NumberInputTestMsg>::default();
    let mut widget = number_input(1.23456, NumberInputTestMsg::Changed)
        .id("quantity")
        .decimals(2)
        .decimal_separator('x')
        .into_widget("app", None, &mut registry);
    let input = widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<NumberInput>())
        .expect("widget should be NumberInput");
    assert_eq!(
        input.semantics().value,
        "1.23",
        "invalid separator must leave the ASCII default unchanged"
    );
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

fn wait_for_task_state(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    condition()
}

enum TaskMessageMsg {
    Loaded,
}

struct TaskMessageApp {
    status: &'static str,
}

impl App for TaskMessageApp {
    type Msg = TaskMessageMsg;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        let handle = cx.handle();
        std::mem::drop(cx.spawn(async move {
            handle.send(TaskMessageMsg::Loaded);
        }));
    }

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            TaskMessageMsg::Loaded => self.status = "loaded",
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        text(self.status)
    }
}

#[test]
fn spawned_task_delivers_message_to_ui_thread() {
    let (mut host, mut tree) = AppHost::new(TaskMessageApp { status: "pending" });
    let (waker, wakes) = counting_waker();
    host.attach_waker(waker);

    assert!(wait_for_task_state(|| {
        host.idle(&mut tree);
        label_text(&mut tree, "app") == "loaded"
    }));
    assert_eq!(host.app.status, "loaded");
    assert_eq!(label_text(&mut tree, "app"), "loaded");
    assert!(
        wakes.load(Ordering::SeqCst) >= 1,
        "后台任务投递消息必须唤醒事件循环"
    );
    assert_eq!(host.cx.active_tasks(), 0);
}

struct DropProbe(Arc<AtomicUsize>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct TaskLifecycleApp {
    approve: bool,
    dropped: Arc<AtomicUsize>,
    task: Option<JoinHandle<()>>,
}

impl App for TaskLifecycleApp {
    type Msg = ();

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        let probe = DropProbe(Arc::clone(&self.dropped));
        self.task = Some(cx.spawn(async move {
            let _probe = probe;
            std::future::pending::<()>().await;
        }));
    }

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        text("task")
    }

    fn on_close_request(&mut self, _cx: &mut Cx<Self::Msg>) -> bool {
        self.approve
    }
}

fn task_lifecycle_app(approve: bool) -> (AppHost<TaskLifecycleApp>, UiTree, Arc<AtomicUsize>) {
    let dropped = Arc::new(AtomicUsize::new(0));
    let (host, tree) = AppHost::new(TaskLifecycleApp {
        approve,
        dropped: Arc::clone(&dropped),
        task: None,
    });
    (host, tree, dropped)
}

#[test]
fn close_veto_keeps_tasks_alive_and_approved_close_shuts_them_down() {
    let (mut host, mut tree, dropped) = task_lifecycle_app(false);
    assert_eq!(host.cx.active_tasks(), 1);

    assert!(!host.on_close_request(&mut tree), "否决关闭必须返回 false");
    host.idle(&mut tree);
    assert_eq!(host.cx.active_tasks(), 1, "否决关闭不得取消任务");
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 0));
    assert!(!host.app.task.as_ref().expect("task handle").is_finished());

    host.app.approve = true;
    assert!(host.on_close_request(&mut tree));
    assert_eq!(
        host.cx.active_tasks(),
        1,
        "批准关闭后仍需等 runtime 最终 Tick 与命令收尾，不能在审批钩子里提前取消任务"
    );
    host.on_shutdown(&mut tree);
    assert!(
        wait_for_task_state(|| {
            dropped.load(Ordering::SeqCst) == 1
                && host.app.task.as_ref().expect("task handle").is_finished()
        }),
        "批准关闭必须取消任务并丢弃 future"
    );
    assert_eq!(host.cx.active_tasks(), 0);
}

#[test]
fn dropping_app_host_shuts_down_tasks() {
    let (host, _tree, dropped) = task_lifecycle_app(true);
    assert_eq!(host.cx.active_tasks(), 1);
    drop(host);
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 1));
}

struct TaskCancelApp {
    dropped: Arc<AtomicUsize>,
    task: Option<JoinHandle<()>>,
}

impl App for TaskCancelApp {
    type Msg = ();

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        let probe = DropProbe(Arc::clone(&self.dropped));
        self.task = Some(cx.spawn(async move {
            let _probe = probe;
            std::future::pending::<()>().await;
        }));
    }

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        text("cancel")
    }
}

#[test]
fn cancel_all_tasks_cancels_pending_work_and_keeps_runtime_open() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let (host, _tree) = AppHost::new(TaskCancelApp {
        dropped: Arc::clone(&dropped),
        task: None,
    });
    assert_eq!(host.cx.active_tasks(), 1);

    host.cx.cancel_all_tasks();
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 1));
    assert!(host.app.task.as_ref().expect("task handle").is_finished());
    assert_eq!(host.cx.active_tasks(), 0);
    assert!(!host.cx.task_spawner().is_shutdown());

    let mut follow_up = host.cx.spawn(async { 5u32 });
    assert_eq!(
        block_on_join(&mut follow_up),
        Ok(5),
        "取消全部任务后运行时仍必须可用"
    );
}

fn block_on_join<T>(handle: &mut JoinHandle<T>) -> Result<T, JoinError> {
    struct ThreadWaker(std::thread::Thread);

    impl std::task::Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = std::task::Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = std::task::Context::from_waker(&waker);
    loop {
        match std::future::Future::poll(std::pin::Pin::new(&mut *handle), &mut cx) {
            std::task::Poll::Ready(result) => return result,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

struct LifecycleProbeApp {
    events: Vec<&'static str>,
}

impl App for LifecycleProbeApp {
    type Msg = ();

    fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}

    fn view(&self) -> Element<()> {
        text("lifecycle")
    }

    fn on_background(&mut self, _cx: &mut Cx<()>) {
        self.events.push("background");
    }

    fn on_foreground(&mut self, _cx: &mut Cx<()>) {
        self.events.push("foreground");
    }

    fn on_suspend(&mut self, _cx: &mut Cx<()>) {
        self.events.push("suspend");
    }

    fn on_resume(&mut self, _cx: &mut Cx<()>) {
        self.events.push("resume");
    }
}

#[test]
fn lifecycle_hooks_deduplicate_and_track_two_independent_axes() {
    let (mut host, mut tree) = AppHost::new(LifecycleProbeApp { events: Vec::new() });

    host.on_lifecycle(&mut tree, LifecycleEvent::Deactivated);
    host.on_lifecycle(&mut tree, LifecycleEvent::Deactivated);
    assert_eq!(host.app.events, ["background"]);

    host.on_lifecycle(&mut tree, LifecycleEvent::Suspended);
    host.on_lifecycle(&mut tree, LifecycleEvent::Suspended);
    assert_eq!(host.app.events, ["background", "suspend"]);

    host.on_lifecycle(&mut tree, LifecycleEvent::Resumed);
    host.on_lifecycle(&mut tree, LifecycleEvent::Activated);
    host.on_lifecycle(&mut tree, LifecycleEvent::Activated);
    assert_eq!(
        host.app.events,
        ["background", "suspend", "resume", "foreground"],
        "挂起与前后台是独立状态轴，重复事件不得重复通知"
    );
}

struct ShutdownOrderApp {
    approve: bool,
    log: Vec<String>,
    dropped: Arc<AtomicUsize>,
    task: Option<JoinHandle<()>>,
}

impl App for ShutdownOrderApp {
    type Msg = ();

    fn init(&mut self, cx: &mut Cx<()>) {
        let probe = DropProbe(Arc::clone(&self.dropped));
        self.task = Some(cx.spawn(async move {
            let _probe = probe;
            std::future::pending::<()>().await;
        }));
    }

    fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}

    fn view(&self) -> Element<()> {
        text("shutdown")
    }

    fn on_close_request(&mut self, _cx: &mut Cx<()>) -> bool {
        self.approve
    }

    fn on_session_end(&mut self, _cx: &mut Cx<()>) {
        self.log.push("session_end".to_string());
    }

    fn on_shutdown(&mut self, _cx: &mut Cx<()>, reason: ShutdownReason) {
        self.log.push(format!("shutdown:{reason:?}"));
    }
}

fn shutdown_order_app(approve: bool) -> (AppHost<ShutdownOrderApp>, UiTree, Arc<AtomicUsize>) {
    let dropped = Arc::new(AtomicUsize::new(0));
    let (host, tree) = AppHost::new(ShutdownOrderApp {
        approve,
        log: Vec::new(),
        dropped: Arc::clone(&dropped),
        task: None,
    });
    (host, tree, dropped)
}

#[test]
fn session_end_notifies_shutdown_once_and_cancels_tasks() {
    let (mut host, mut tree, dropped) = shutdown_order_app(true);

    host.on_session_end(&mut tree, SessionEndInfo::default());
    assert_eq!(
        host.app.log,
        ["session_end"],
        "on_session_end 只保存状态；on_shutdown 必须等最终清理阶段"
    );
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 0));

    host.on_shutdown(&mut tree);
    assert_eq!(host.app.log, ["session_end", "shutdown:SessionEnd"]);
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 1));

    // 后续终止收尾或关闭审批不得重复触发 on_shutdown。
    host.on_shutdown(&mut tree);
    assert!(host.on_close_request(&mut tree));
    assert_eq!(host.app.log, ["session_end", "shutdown:SessionEnd"]);
}

#[test]
fn approved_close_reports_reason_and_veto_keeps_shutdown_hook_pending() {
    let (mut host, mut tree, dropped) = shutdown_order_app(false);

    assert!(!host.on_close_request(&mut tree));
    assert!(host.app.log.is_empty(), "否决关闭不得调用 on_shutdown");
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 0));

    host.app.approve = true;
    assert!(host.on_close_request(&mut tree));
    assert!(
        host.app.log.is_empty(),
        "批准关闭只记录原因，不得在审批钩子里提前调用 on_shutdown"
    );
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 0));

    host.on_shutdown(&mut tree);
    assert_eq!(host.app.log, ["shutdown:CloseApproved"]);
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 1));

    host.on_shutdown(&mut tree);
    assert_eq!(host.app.log, ["shutdown:CloseApproved"]);
}

#[test]
fn forced_termination_shutdown_uses_forced_reason() {
    let (mut host, mut tree, dropped) = shutdown_order_app(false);
    host.on_shutdown(&mut tree);
    assert_eq!(host.app.log, ["shutdown:ForcedOrAbort"]);
    assert!(wait_for_task_state(|| dropped.load(Ordering::SeqCst) == 1));
}

#[test]
fn dropping_app_host_notifies_shutdown_once_with_forced_reason() {
    struct DropShutdownApp {
        log: Rc<std::cell::RefCell<Vec<ShutdownReason>>>,
    }

    impl App for DropShutdownApp {
        type Msg = ();

        fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}

        fn view(&self) -> Element<()> {
            text("drop-shutdown")
        }

        fn on_shutdown(&mut self, _cx: &mut Cx<()>, reason: ShutdownReason) {
            self.log.borrow_mut().push(reason);
        }
    }

    let log = Rc::new(std::cell::RefCell::new(Vec::new()));
    let (host, _tree) = AppHost::new(DropShutdownApp {
        log: Rc::clone(&log),
    });
    drop(host);
    assert_eq!(*log.borrow(), [ShutdownReason::ForcedOrAbort]);
}

struct GrabWidget {
    id: String,
    rect: Rect,
    lost: Rc<Cell<u32>>,
    moves: Rc<Cell<u32>>,
}

impl Widget for GrabWidget {
    fn id(&self) -> &str {
        &self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(80.0, 40.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::MouseDown { .. } => {
                ctx.set_pointer_capture(self.id.clone());
                EventResult::Handled
            }
            UiEvent::MouseMove { .. } => {
                self.moves.set(self.moves.get() + 1);
                EventResult::Handled
            }
            UiEvent::MouseUp { .. } => EventResult::Handled,
            _ => EventResult::Ignored,
        }
    }

    fn pointer_capture_lost(&mut self) {
        self.lost.set(self.lost.get() + 1);
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}
}

struct GrabApp {
    lost: Rc<Cell<u32>>,
    moves: Rc<Cell<u32>>,
}

impl App for GrabApp {
    type Msg = ();

    fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}

    fn view(&self) -> Element<()> {
        let lost = Rc::clone(&self.lost);
        let moves = Rc::clone(&self.moves);
        let grab = Element::custom(move |id| {
            Box::new(GrabWidget {
                id: id.to_string(),
                rect: Rect::ZERO,
                lost: Rc::clone(&lost),
                moves: Rc::clone(&moves),
            })
        })
        .id("grab")
        .flex(FlexItem::width(80.0));
        row(vec![grab, text("rest")])
    }
}

#[test]
fn deactivation_and_suspension_cancel_tree_pointer_capture() {
    let lost = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(GrabApp {
        lost: Rc::clone(&lost),
        moves: Rc::new(Cell::new(0)),
    });
    tree.layout(Size::new(200.0, 100.0), &Metrics);

    let grab = UiEvent::MouseDown {
        pos: Pos::new(10.0, 10.0),
        button: MouseButton::Left,
        modifiers: Default::default(),
    };
    assert_eq!(tree.dispatch(&grab), EventResult::Handled);
    assert!(tree.pointer_capture_loss_epoch().is_none());

    host.on_lifecycle(&mut tree, LifecycleEvent::Deactivated);
    assert_eq!(lost.get(), 1, "失活必须结束树内指针手势");

    assert_eq!(tree.dispatch(&grab), EventResult::Handled);
    host.on_lifecycle(&mut tree, LifecycleEvent::Suspended);
    assert_eq!(lost.get(), 2, "挂起同样必须结束未完成的指针手势");

    host.on_lifecycle(&mut tree, LifecycleEvent::Deactivated);
    assert_eq!(lost.get(), 2, "没有活动捕获时重复失活不得重复通知");
}

#[test]
fn rebuild_preserves_pointer_capture_by_stable_id() {
    let lost = Rc::new(Cell::new(0));
    let moves = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(GrabApp {
        lost: Rc::clone(&lost),
        moves: Rc::clone(&moves),
    });
    tree.layout(Size::new(200.0, 100.0), &Metrics);

    let down = UiEvent::MouseDown {
        pos: Pos::new(10.0, 10.0),
        button: MouseButton::Left,
        modifiers: Default::default(),
    };
    assert_eq!(tree.dispatch(&down), EventResult::Handled);

    // 触发整树重建（`replace_root` + restore_state 路径）。
    host.cx.request_redraw();
    host.idle(&mut tree);
    tree.layout(Size::new(200.0, 100.0), &Metrics);
    assert_eq!(lost.get(), 0, "重建迁移捕获不得通知 lost");

    // 指针已经移出控件矩形，但捕获仍应把 Move 交给重建后的同名控件。
    let outside_move = UiEvent::MouseMove {
        pos: Pos::new(150.0, 10.0),
    };
    assert_eq!(tree.dispatch(&outside_move), EventResult::Handled);
    assert_eq!(moves.get(), 1, "新控件实例必须继承按稳定 id 迁移的捕获");

    let up = UiEvent::MouseUp {
        pos: Pos::new(150.0, 10.0),
        button: MouseButton::Left,
        modifiers: Default::default(),
    };
    assert_eq!(tree.dispatch(&up), EventResult::Handled);
    assert_eq!(tree.dispatch(&outside_move), EventResult::Ignored);
    assert_eq!(moves.get(), 1, "MouseUp 释放后越界移动不再交给旧捕获者");
}

/// 记录 `on_event` 收到的原始事件，并验证它不影响控件树分发。
struct EventObserverApp {
    seen: Rc<Cell<usize>>,
    last_text: Rc<std::cell::RefCell<String>>,
}

impl App for EventObserverApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![text_input("hello", |_| ()).id("field")])
    }

    fn on_event(&mut self, event: &UiEvent, _cx: &mut Cx<Self::Msg>) -> EventResult {
        self.seen.set(self.seen.get() + 1);
        if let UiEvent::Text(text) = event {
            self.last_text.replace(text.clone());
        }
        EventResult::Ignored
    }
}

#[test]
fn app_on_event_observes_raw_events_before_widget_dispatch() {
    let seen = Rc::new(Cell::new(0));
    let last_text = Rc::new(std::cell::RefCell::new(String::new()));
    let (mut host, mut tree) = AppHost::new(EventObserverApp {
        seen: Rc::clone(&seen),
        last_text: Rc::clone(&last_text),
    });
    tree.layout(Size::new(240.0, 80.0), &Metrics);
    tree.set_focus(Some("field".to_string()))
        .expect("focus field");

    let text = UiEvent::Text("x".to_string());
    assert_eq!(host.event(&mut tree, &text), EventResult::Ignored);
    assert_eq!(seen.get(), 1, "App::on_event 必须收到原始事件");
    assert_eq!(&*last_text.borrow(), "x");

    assert!(tree.dispatch(&text).is_handled(), "文本应被输入框消费");
    assert_eq!(input_text(&mut tree, "field"), "hellox");
    assert_eq!(
        seen.get(),
        1,
        "直接调用 tree.dispatch 不应重复通知 Host 钩子"
    );
}

struct EventHandlingApp {
    calls: Rc<Cell<usize>>,
}

impl App for EventHandlingApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![text("body")])
    }

    fn on_event(&mut self, _event: &UiEvent, _cx: &mut Cx<Self::Msg>) -> EventResult {
        self.calls.set(self.calls.get() + 1);
        EventResult::Handled
    }
}

#[test]
fn app_on_event_handled_does_not_replace_widget_result() {
    let calls = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(EventHandlingApp {
        calls: Rc::clone(&calls),
    });
    tree.layout(Size::new(200.0, 80.0), &Metrics);

    let tick = UiEvent::Tick;
    assert_eq!(host.event(&mut tree, &tick), EventResult::Handled);
    assert_eq!(calls.get(), 1);
    assert_eq!(
        tree.dispatch(&tick),
        EventResult::Ignored,
        "Host 的 Handled 只表示应用已观察，不改变控件树语义"
    );
}

struct StateDrivenApp {
    count: Option<State<u32>>,
    builds: Rc<Cell<usize>>,
}

impl App for StateDrivenApp {
    type Msg = ();

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        self.count = Some(cx.use_state("count", 1u32));
    }

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        self.builds.set(self.builds.get() + 1);
        let count = self.count.as_ref().map(State::get).unwrap_or(0);
        column(vec![text(format!("state={count}"))])
    }
}

#[test]
fn app_state_write_rebuilds_view_without_a_message() {
    let builds = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(StateDrivenApp {
        count: None,
        builds: Rc::clone(&builds),
    });
    assert_eq!(label_text(&mut tree, "app/0"), "state=1");
    let before = builds.get();

    host.app.count.as_ref().expect("init created state").set(2);
    assert_eq!(
        builds.get(),
        before,
        "写入 State 本身不应同步重建，等下一次 idle"
    );

    host.idle(&mut tree);
    assert_eq!(builds.get(), before + 1, "State 写入必须触发一次 view 重建");
    assert_eq!(label_text(&mut tree, "app/0"), "state=2");

    host.idle(&mut tree);
    assert_eq!(builds.get(), before + 1, "无新变化时不得重复重建");
}

struct WindowEventApp {
    seen: Rc<std::cell::RefCell<Vec<y901_runtime::WindowEvent>>>,
    redraws: Rc<Cell<usize>>,
}

impl App for WindowEventApp {
    type Msg = ();

    fn update(&mut self, _msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {}

    fn view(&self) -> Element<Self::Msg> {
        column(vec![text("window")])
    }

    fn on_window_event(&mut self, event: y901_runtime::WindowEvent, cx: &mut Cx<Self::Msg>) {
        self.seen.borrow_mut().push(event);
        self.redraws.set(self.redraws.get() + 1);
        cx.request_redraw();
    }
}

#[test]
fn app_host_forwards_window_events_to_app_hook() {
    let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
    let redraws = Rc::new(Cell::new(0));
    let (mut host, mut tree) = AppHost::new(WindowEventApp {
        seen: Rc::clone(&seen),
        redraws: Rc::clone(&redraws),
    });
    tree.layout(Size::new(200.0, 80.0), &Metrics);

    host.on_window_event(
        &mut tree,
        y901_runtime::WindowEvent::StateChanged(y901_runtime::WindowState::Minimized),
    );
    host.on_window_event(&mut tree, y901_runtime::WindowEvent::ScaleChanged(1.25));

    assert_eq!(
        *seen.borrow(),
        vec![
            y901_runtime::WindowEvent::StateChanged(y901_runtime::WindowState::Minimized),
            y901_runtime::WindowEvent::ScaleChanged(1.25),
        ],
        "窗口事件必须按平台顺序原样到达 App::on_window_event"
    );
    assert_eq!(redraws.get(), 2, "每次窗口事件都应允许应用请求重绘");

    let rebuilds_before = redraws.get();
    host.idle(&mut tree);
    assert_eq!(
        redraws.get(),
        rebuilds_before,
        "idle 只重建界面，不得重放窗口事件"
    );
}

fn element_test_typography() -> TypographyStyle {
    TypographyStyle::new("DejaVu Sans")
        .with_weight(FontWeight::BOLD)
        .with_style(FontStyle::Italic)
        .with_size(18.0)
}

#[test]
fn element_typography_and_text_layout_attributes_reach_label_render() {
    let style = element_test_typography();
    let mut registry = CommandRegistry::<()>::default();
    let widget = text("aaaaa bb ccccccccc")
        .typography(style.clone())
        .wrap(true)
        .wrap_mode(WrapMode::Word)
        .max_lines(2)
        .ellipsis(true)
        .text_align(TextAlign::Right)
        .text_direction(TextDirection::Ltr)
        .into_widget("app", None, &mut registry);
    let mut probe = ElementProbe::new(40.0, 40.0);

    render_element_with_probe(widget, &mut probe);

    assert!(
        probe.legacy.is_empty(),
        "styled label must not use legacy draw"
    );
    let lines = probe
        .styled
        .iter()
        .map(|paint| paint.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        lines,
        vec!["aaaaa", "bb…"],
        "wrap + max_lines + ellipsis must shape the final displayed lines"
    );
    for paint in &probe.styled {
        assert_eq!(paint.typography, style);
        assert_eq!(paint.direction, Some(TextDirection::Ltr));
        assert_eq!(paint.style.size, Some(18.0));
        assert!(paint.style.bold);
        assert!(paint.style.italic);
        assert!(
            paint
                .baseline_offset
                .is_some_and(|offset| offset.is_finite() && offset > 0.0),
            "styled line baseline must be carried into draw"
        );
    }
    assert_eq!(probe.styled[0].origin.x, 5.0, "right-aligned first line");
    assert_eq!(probe.styled[1].origin.x, 19.0, "right-aligned last line");
    assert!(
        probe.styled[1].origin.y > probe.styled[0].origin.y,
        "second displayed line must advance vertically"
    );
}

#[test]
fn element_typography_reaches_every_supported_widget_render() {
    let style = element_test_typography();
    let cases: Vec<(&str, Element<()>)> = vec![
        ("text", text("styled")),
        ("button", button("styled", || ())),
        ("text_input", text_input("styled", |_| ())),
        ("search_field", search_field("styled", |_| ())),
        ("text_area", text_area("styled", |_| ())),
        ("checkbox", checkbox("styled", false, |_| ())),
        (
            "radio_group",
            radio_group(vec!["styled".to_string()], Some(0), |_| ()),
        ),
        ("progress", progress(0.5).show_text(true)),
        ("number_input", number_input(3.5, |_| ())),
        (
            "select",
            select(vec!["styled".to_string()], Some(0), |_| ()),
        ),
        ("tabs", tabs(vec!["styled".to_string()], 0, |_| ())),
        ("tree", tree(vec![TreeItem::leaf("styled")], |_| ())),
        (
            "table",
            table(
                vec![TableColumn::flex("Name")],
                vec![vec!["styled".to_string()]],
                |_| (),
            ),
        ),
        ("badge", badge("styled")),
        ("alert", alert(AlertKind::Info, "styled")),
        ("empty_state", empty_state("styled")),
        ("error_state", error_state("styled")),
        ("form_field", form_field("styled", text_input("", |_| ()))),
        ("status_bar", status_bar(["styled"], ["right"])),
    ];

    for (name, element) in cases {
        let mut registry = CommandRegistry::<()>::default();
        let widget = element
            .typography(style.clone())
            .into_widget("app", None, &mut registry);
        let mut probe = ElementProbe::new(320.0, 120.0);

        render_element_with_probe(widget, &mut probe);

        assert!(
            !probe.styled.is_empty(),
            "{name} must render through styled typography hooks"
        );
        assert!(
            probe.styled.iter().all(|paint| paint.typography == style),
            "{name} must receive the exact element TypographyStyle"
        );
    }
}

#[test]
fn element_typography_reaches_list_view_row_geometry() {
    let style = element_test_typography();
    let mut registry = CommandRegistry::<()>::default();
    let row_style = style.clone();
    let widget = list_view(
        2,
        20.0,
        |_| (),
        move |index, rect, ctx| {
            let paint_style = TextStyle::fg(Color::WHITE);
            ctx.draw_text_styled(
                Pos::new(rect.x + 4.0, rect.y),
                &format!("row {index}"),
                &paint_style,
                &row_style,
            );
        },
    )
    .typography(style.clone())
    .into_widget("app", None, &mut registry);

    let mut probe = ElementProbe::new(320.0, 120.0);
    render_element_with_probe(widget, &mut probe);

    assert_eq!(probe.styled.len(), 2);
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
    assert_eq!(probe.styled[0].text, "row 0");
    assert_eq!(probe.styled[1].text, "row 1");
    assert_eq!(probe.styled[0].origin.y, 0.0);
    assert_eq!(
        probe.styled[1].origin.y, 24.0,
        "Element::typography 必须把 ListView 行高抬到 styled 行高 + 4px 余量"
    );
}

#[test]
fn element_placeholder_and_typography_reach_input_render() {
    let style = element_test_typography();
    let mut registry = CommandRegistry::<()>::default();
    let input = text_input("", |_| ())
        .placeholder("Search docs")
        .typography(style.clone())
        .into_widget("app", None, &mut registry);
    let mut input_probe = ElementProbe::new(240.0, 40.0);

    render_element_with_probe(input, &mut input_probe);

    assert!(input_probe.legacy.is_empty());
    assert_eq!(input_probe.styled.len(), 1);
    assert_eq!(input_probe.styled[0].text, "Search docs");
    assert_eq!(input_probe.styled[0].typography, style);

    let mut registry = CommandRegistry::<()>::default();
    let area = text_area("", |_| ())
        .placeholder("Write notes")
        .typography(style.clone())
        .rows(3)
        .into_widget("app", None, &mut registry);
    let mut area_probe = ElementProbe::new(240.0, 80.0);

    render_element_with_probe(area, &mut area_probe);

    assert!(area_probe.legacy.is_empty());
    assert_eq!(area_probe.styled.len(), 1);
    assert_eq!(area_probe.styled[0].text, "Write notes");
    assert_eq!(area_probe.styled[0].typography, style);

    let mut registry = CommandRegistry::<()>::default();
    let combo = select(vec!["Beijing".to_string()], None, |_| ())
        .placeholder("Select city")
        .typography(style.clone())
        .into_widget("app", None, &mut registry);
    let mut combo_probe = ElementProbe::new(240.0, 60.0);

    render_element_with_probe(combo, &mut combo_probe);

    assert!(combo_probe.legacy.is_empty());
    assert_eq!(combo_probe.styled.len(), 1);
    assert_eq!(combo_probe.styled[0].text, "Select city");
    assert_eq!(combo_probe.styled[0].typography, style);
}

#[test]
fn element_text_area_forwards_rows_and_wrap_mode() {
    let style = element_test_typography();
    let tokens = ThemeTokens::DEFAULT.control;

    let mut registry = CommandRegistry::<()>::default();
    let mut widget = text_area("", |_| ())
        .typography(style.clone())
        .rows(3)
        .into_widget("app", None, &mut registry);
    let probe = ElementProbe::new(240.0, 200.0);
    let mut cache = LayoutCache::new();
    let size = widget.measure(
        &probe,
        Constraints::loose(Size::new(240.0, 200.0)),
        &mut cache,
    );
    assert_eq!(
        size.h,
        3.0 * 20.0 + 2.0 * tokens.padding_y,
        "rows(3) must use the styled line height and theme vertical padding"
    );

    let outer_width = 5.0 * 7.0 + 2.0 * tokens.padding_x;
    let visual_lines = |mode: WrapMode| -> usize {
        let mut registry = CommandRegistry::<()>::default();
        let mut widget = text_area("aaaaa bbbbb", |_| ())
            .typography(style.clone())
            .wrap(true)
            .wrap_mode(mode)
            .rows(4)
            .into_widget("app", None, &mut registry);
        let probe = ElementProbe::new(outer_width, 200.0);
        let mut cache = LayoutCache::new();
        let size = widget.measure(
            &probe,
            Constraints::loose(Size::new(outer_width, 200.0)),
            &mut cache,
        );
        widget.arrange(Rect::from_size(size), &probe, &mut cache);
        widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<TextArea>())
            .expect("element should build TextArea")
            .visual_line_count()
    };

    assert_eq!(
        visual_lines(WrapMode::NoWrap),
        1,
        "NoWrap must keep the whole paragraph on one visual line"
    );
    assert_eq!(
        visual_lines(WrapMode::Character),
        3,
        "character wrap must break at grapheme boundaries inside the width"
    );
}

#[test]
fn element_forwards_disabled_and_scroll_attributes() {
    let mut registry = CommandRegistry::<()>::default();
    let mut table_widget = table(
        vec![TableColumn::flex("name")],
        vec![vec!["row".to_string()]],
        |_| (),
    )
    .disabled(true)
    .into_widget("app", None, &mut registry);
    assert!(table_widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Table>())
        .expect("table widget")
        .is_disabled());

    let mut registry = CommandRegistry::<()>::default();
    let mut tree_widget = tree(vec![TreeItem::leaf("root")], |_| ())
        .disabled(true)
        .into_widget("app", None, &mut registry);
    assert!(tree_widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<TreeView>())
        .expect("tree widget")
        .is_disabled());

    let mut registry = CommandRegistry::<()>::default();
    let probe = ElementProbe::new(200.0, 60.0);
    let mut list_widget = list_view(10, 20.0, |_| (), |_, _, _| {})
        .disabled(true)
        .stick_to_bottom(true)
        .into_widget("app", None, &mut registry);
    let mut cache = LayoutCache::new();
    let size = list_widget.measure(
        &probe,
        Constraints::tight(Size::new(200.0, 60.0)),
        &mut cache,
    );
    list_widget.arrange(Rect::from_size(size), &probe, &mut cache);
    let list = list_widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<ListView>())
        .expect("list widget");
    assert!(list.is_disabled());
    assert_eq!(
        list.offset(),
        140.0,
        "stick_to_bottom must follow content end"
    );
    assert!(list.is_at_bottom());

    let mut registry = CommandRegistry::<()>::default();
    let mut scroll_widget = scroll(column(vec![text("row")]))
        .disabled(true)
        .horizontal_scroll(true)
        .stick_to_bottom(true)
        .into_widget("app", None, &mut registry);
    let scroll = scroll_widget
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<ScrollView>())
        .expect("scroll widget");
    assert!(scroll.is_disabled());
    assert!(scroll.is_horizontal_scroll());
}

struct SearchApp {
    query: String,
}

enum SearchMsg {
    Query(String),
}

impl App for SearchApp {
    type Msg = SearchMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            SearchMsg::Query(query) => self.query = query,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        search_field(self.query.clone(), |query| {
            SearchMsg::Query(query.to_string())
        })
        .id("search")
        .placeholder("Search")
    }
}

#[test]
fn search_field_factory_builds_search_role_and_routes_edits() {
    let (mut host, mut tree) = AppHost::new(SearchApp {
        query: "initial".to_string(),
    });

    let mut observed = None;
    assert!(tree.with_node_mut("search", &mut |widget| {
        let field = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<SearchField>())
            .expect("node should be SearchField");
        observed = Some((field.role(), field.text().to_string()));
    }));
    assert_eq!(observed, Some((Role::SEARCH_INPUT, "initial".to_string())));

    assert!(host.command(
        &mut tree,
        Command::app("search", Json::obj().set("text", "updated"))
    ));
    host.idle(&mut tree);
    assert_eq!(host.app.query, "updated");
    let mut updated = None;
    assert!(tree.with_node_mut("search", &mut |widget| {
        updated = Some(
            widget
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<SearchField>())
                .expect("node should remain SearchField")
                .text()
                .to_string(),
        );
    }));
    assert_eq!(updated.as_deref(), Some("updated"));
}

#[derive(Debug, PartialEq, Eq)]
enum FactoryMsg {
    Dismissed,
    Created,
    Retried,
    Edited(String),
}

#[test]
fn badge_factories_forward_kind_label_typography_and_paint() {
    let style = element_test_typography();
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let widget = badge("beta")
        .id("badge.beta")
        .badge_kind(BadgeKind::Accent)
        .label("Beta channel")
        .typography(style.clone())
        .flex(flex)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.id(), "badge.beta");
    assert_eq!(widget.role(), Role::TEXT);
    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert!(semantics.exposed_to_ai);
    assert_eq!(semantics.label, "Beta channel");
    assert_eq!(semantics_prop(&semantics, "kind"), Some("accent"));
    assert_eq!(
        registry.dispatch(&Command::app("badge.beta", Json::Null)),
        None,
        "badge 是只读展示控件，不得注册命令"
    );

    let mut probe = ElementProbe::new(140.0, 32.0);
    render_element_with_probe(widget, &mut probe);
    assert!(probe.legacy.is_empty());
    assert_eq!(styled_texts(&probe), vec!["beta"]);
    assert_eq!(probe.styled[0].typography, style);
    assert!(!probe.fills.is_empty(), "badge 必须有可见底色绘制");

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let dot = badge_dot()
        .id("badge.unread")
        .badge_kind(BadgeKind::Error)
        .label("Unread alerts")
        .flex(flex)
        .into_widget("app", None, &mut registry);
    let dot_semantics = dot.semantics();
    assert!(dot_semantics.exposed_to_ai);
    assert_eq!(dot_semantics.label, "Unread alerts");
    assert_eq!(semantics_prop(&dot_semantics, "kind"), Some("error"));
    let mut dot_probe = ElementProbe::new(40.0, 32.0);
    render_element_with_probe(dot, &mut dot_probe);
    assert!(dot_probe.styled.is_empty());
    assert!(dot_probe.legacy.is_empty());
    assert!(
        !dot_probe.fills.is_empty(),
        "纯圆点徽标必须绘制圆点，而不是空白节点"
    );

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let unnamed_dot = badge_dot::<FactoryMsg>().into_widget("app", None, &mut registry);
    assert!(
        !unnamed_dot.semantics().exposed_to_ai,
        "无文字且无标签的纯圆点不得暴露为匿名语义节点"
    );
}

#[test]
fn alert_factory_forwards_description_dismiss_and_disabled_semantics() {
    let style = element_test_typography();
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let widget = alert(AlertKind::Warning, "Disk almost full")
        .id("notice.disk")
        .description("Free up space before exporting.")
        .on_dismiss(|| FactoryMsg::Dismissed)
        .typography(style.clone())
        .flex(flex)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.id(), "notice.disk");
    assert_eq!(widget.role(), Role::ALERT);
    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "Disk almost full");
    assert_eq!(semantics.description, "Free up space before exporting.");
    assert_eq!(semantics_prop(&semantics, "kind"), Some("warning"));
    assert_eq!(semantics.live, LiveRegion::Assertive);
    assert!(!semantics.disabled);
    assert!(semantics_has_action(&semantics, "dismiss"));
    assert_eq!(
        registry.dispatch(&Command::app("notice.disk", Json::Null)),
        Some(FactoryMsg::Dismissed)
    );
    assert_eq!(
        registry.dispatch(&Command::app("notice.other", Json::Null)),
        None
    );

    let mut probe = ElementProbe::new(320.0, 64.0);
    render_element_with_probe(widget, &mut probe);
    assert_eq!(
        styled_texts(&probe),
        vec!["Disk almost full", "Free up space before exporting."]
    );
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
    assert_eq!(
        probe.legacy,
        vec!["×"],
        "关闭按钮继续使用既有 legacy 字形路径"
    );
    assert!(!probe.fills.is_empty());

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let disabled = alert(AlertKind::Error, "Export failed")
        .id("notice.disabled")
        .description("Retry after fixing the input.")
        .on_dismiss(|| FactoryMsg::Dismissed)
        .disabled(true)
        .into_widget("app", None, &mut registry);
    let disabled_semantics = disabled.semantics();
    assert!(disabled_semantics.disabled);
    assert!(!semantics_has_action(&disabled_semantics, "dismiss"));
}

#[test]
fn empty_state_factory_forwards_action_description_and_disabled_semantics() {
    let style = element_test_typography();
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let widget = empty_state("No documents")
        .id("empty.docs")
        .description("Create your first document.")
        .action("Create", || FactoryMsg::Created)
        .typography(style.clone())
        .flex(flex)
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.id(), "empty.docs");
    assert_eq!(widget.role(), Role::PANEL);
    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "No documents");
    assert_eq!(
        semantics_prop(&semantics, "description"),
        Some("Create your first document.")
    );
    assert!(!semantics.disabled);
    assert!(semantics_has_action(&semantics, "action"));
    assert_eq!(
        registry.dispatch(&Command::app("empty.docs", Json::Null)),
        Some(FactoryMsg::Created)
    );
    assert_eq!(
        registry.dispatch(&Command::app("empty.other", Json::Null)),
        None
    );

    let mut probe = ElementProbe::new(320.0, 200.0);
    render_element_with_probe(widget, &mut probe);
    assert_eq!(
        styled_texts(&probe),
        vec!["No documents", "Create your first document.", "Create",]
    );
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
    assert!(probe.legacy.is_empty());
    assert!(!probe.fills.is_empty());

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let disabled = empty_state("No results")
        .id("empty.disabled")
        .description("Try another query.")
        .action("Create", || FactoryMsg::Created)
        .disabled(true)
        .into_widget("app", None, &mut registry);
    let disabled_semantics = disabled.semantics();
    assert!(disabled_semantics.disabled);
    assert!(!semantics_has_action(&disabled_semantics, "action"));
}

#[test]
fn error_state_factory_forwards_retry_description_and_disabled_semantics() {
    let style = element_test_typography();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let widget = error_state("Could not load")
        .id("error.load")
        .description("The server returned 500.")
        .action("Retry", || FactoryMsg::Retried)
        .typography(style.clone())
        .into_widget("app", None, &mut registry);

    assert_eq!(widget.id(), "error.load");
    assert_eq!(widget.role(), Role::PANEL);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "Could not load");
    assert_eq!(semantics.description, "The server returned 500.");
    assert_eq!(semantics_prop(&semantics, "kind"), Some("error"));
    assert_eq!(semantics.live, LiveRegion::Assertive);
    assert!(!semantics.disabled);
    assert!(semantics_has_action(&semantics, "retry"));
    assert_eq!(
        registry.dispatch(&Command::app("error.load", Json::Null)),
        Some(FactoryMsg::Retried)
    );
    assert_eq!(
        registry.dispatch(&Command::app("error.other", Json::Null)),
        None
    );

    let mut probe = ElementProbe::new(320.0, 200.0);
    render_element_with_probe(widget, &mut probe);
    assert_eq!(
        styled_texts(&probe),
        vec!["Could not load", "The server returned 500.", "Retry",]
    );
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
    assert!(probe.legacy.is_empty());
    assert!(!probe.fills.is_empty());

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let disabled = error_state("Permission denied")
        .id("error.disabled")
        .description("Ask an administrator for access.")
        .action("Retry", || FactoryMsg::Retried)
        .disabled(true)
        .into_widget("app", None, &mut registry);
    let disabled_semantics = disabled.semantics();
    assert!(disabled_semantics.disabled);
    assert!(!semantics_has_action(&disabled_semantics, "retry"));
}

#[test]
fn form_field_factory_projects_label_validation_and_child_identity() {
    let style = element_test_typography();
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let mut widget = form_field(
        "Initial",
        text_input("old", |text| FactoryMsg::Edited(text.to_string())),
    )
    .id("form.email")
    .label("Email")
    .help_text("Use your work address.")
    .error("Enter a valid email.")
    .required(true)
    .typography(style.clone())
    .flex(flex)
    .into_widget("app", None, &mut registry);

    assert_eq!(widget.id(), "form.email");
    assert_eq!(widget.role(), Role::FORM_FIELD);
    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "Email");
    assert_eq!(semantics.required, Some(true));
    assert_eq!(semantics.invalid, Some(true));
    assert_eq!(
        semantics.description,
        "Use your work address.\nEnter a valid email."
    );
    assert_eq!(semantics_prop(&semantics, "required"), Some("true"));
    assert_eq!(semantics_prop(&semantics, "invalid"), Some("true"));
    assert_eq!(
        semantics_prop(&semantics, "help"),
        Some("Use your work address.")
    );
    assert_eq!(
        semantics_prop(&semantics, "error"),
        Some("Enter a valid email.")
    );

    {
        let form = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<FormField>())
            .expect("element should build FormField");
        assert_eq!(form.focus_target(), Some("form.email/0"));
        assert_eq!(form.children().len(), 1);
        assert_eq!(form.children()[0].id(), "form.email/0");
        let child_semantics = form.children()[0].semantics();
        assert!(child_semantics.label.is_empty());
        let decorated = form.decorate_child_semantics("form.email/0", child_semantics);
        assert_eq!(decorated.label, "Email");
        assert_eq!(decorated.required, Some(true));
        assert_eq!(decorated.invalid, Some(true));
        assert_eq!(
            decorated.description,
            "Use your work address.\nEnter a valid email."
        );
    }

    assert_eq!(
        registry.dispatch(&Command::app(
            "form.email/0",
            Json::obj().set("text", "alice@example.com")
        )),
        Some(FactoryMsg::Edited("alice@example.com".to_string()))
    );
    assert_eq!(
        registry.dispatch(&Command::app(
            "form.email",
            Json::obj().set("text", "alice@example.com")
        )),
        None,
        "字段包装自身不得冒领子控件命令"
    );

    let mut probe = ElementProbe::new(240.0, 200.0);
    render_element_with_probe(widget, &mut probe);
    assert_eq!(
        styled_texts(&probe),
        vec![
            "Email",
            "*",
            "Use your work address.",
            "Enter a valid email.",
        ]
    );
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
}

#[test]
fn form_field_invalid_override_hides_error_but_keeps_error_text() {
    let style = element_test_typography();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let mut widget = form_field(
        "Email",
        text_input("", |text| FactoryMsg::Edited(text.to_string())),
    )
    .id("form.hidden")
    .help_text("Use your work address.")
    .error("Hidden server error")
    .invalid(false)
    .typography(style.clone())
    .into_widget("app", None, &mut registry);

    let semantics = widget.semantics();
    assert_eq!(semantics.invalid, Some(false));
    assert_eq!(semantics.description, "Use your work address.");
    assert_eq!(semantics_prop(&semantics, "error"), None);
    {
        let form = widget
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<FormField>())
            .expect("element should build FormField");
        assert!(!form.is_invalid());
        assert_eq!(form.error_text(), Some("Hidden server error"));
    }

    let mut probe = ElementProbe::new(240.0, 200.0);
    render_element_with_probe(widget, &mut probe);
    assert!(
        probe.legacy.is_empty(),
        "隐藏错误但仍有帮助文字时不得走 legacy 路径"
    );
    let texts = styled_texts(&probe);
    assert_eq!(texts, vec!["Email", "Use your work address."]);
    assert!(!texts.contains(&"Hidden server error"));
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
}

#[test]
fn status_bar_factory_forwards_items_separators_and_virtual_semantics() {
    let style = element_test_typography();
    let flex = FlexItem::fill();
    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let widget = status_bar(
        vec![
            StatusBarItem::new("Ready"),
            StatusBarItem::new("Syncing").disabled(true),
        ],
        vec![
            StatusBarItem::new("UTF-8"),
            StatusBarItem::new("Ln 1").disabled(true),
        ],
    )
    .id("status")
    .label("Workspace status")
    .separators(false)
    .typography(style.clone())
    .flex(flex)
    .into_widget("app", None, &mut registry);

    assert_eq!(widget.id(), "status");
    assert_eq!(widget.role(), Role::STATUS);
    assert_eq!(widget.flex(), flex);
    let semantics = widget.semantics();
    assert_eq!(semantics.label, "Workspace status");
    assert_eq!(semantics.value, "Ready | Syncing | UTF-8 | Ln 1");
    assert_eq!(semantics.live, LiveRegion::Polite);
    assert!(!semantics.disabled);
    assert_eq!(semantics_prop(&semantics, "left_count"), Some("2"));
    assert_eq!(semantics_prop(&semantics, "right_count"), Some("2"));
    let groups = widget.a11y_virtual_children();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].role, Role::GROUP);
    assert_eq!(groups[0].semantics.label, "Workspace status left");
    assert_eq!(groups[1].semantics.label, "Workspace status right");
    assert_eq!(
        groups[0]
            .children
            .iter()
            .map(|item| item.semantics.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Ready", "Syncing"]
    );
    assert!(!groups[0].children[0].semantics.disabled);
    assert!(groups[0].children[1].semantics.disabled);
    assert_eq!(
        groups[1]
            .children
            .iter()
            .map(|item| item.semantics.label.as_str())
            .collect::<Vec<_>>(),
        vec!["UTF-8", "Ln 1"]
    );
    assert!(!groups[1].children[0].semantics.disabled);
    assert!(groups[1].children[1].semantics.disabled);
    assert_eq!(
        registry.dispatch(&Command::app("status", Json::Null)),
        None,
        "status_bar 是只读状态控件，不得注册命令"
    );

    let mut probe = ElementProbe::new(480.0, 32.0);
    render_element_with_probe(widget, &mut probe);
    assert!(probe.legacy.is_empty());
    assert_eq!(
        styled_texts(&probe),
        vec!["Ready", "Syncing", "UTF-8", "Ln 1"]
    );
    assert!(probe.styled.iter().all(|paint| paint.typography == style));
    assert_eq!(probe.fills.len(), 2, "关闭分隔符时只应绘制底板与顶部基线");

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let separated = status_bar(["Ready", "Syncing"], ["UTF-8", "Ln 1"])
        .id("status.separated")
        .typography(style.clone())
        .into_widget("app", None, &mut registry);
    let mut separated_probe = ElementProbe::new(480.0, 32.0);
    render_element_with_probe(separated, &mut separated_probe);
    assert_eq!(
        styled_texts(&separated_probe),
        vec!["Ready", "Syncing", "UTF-8", "Ln 1"]
    );
    assert_eq!(
        separated_probe.fills.len(),
        4,
        "默认分隔符应在左右各有两项时各绘制一条分隔线"
    );

    let mut registry = CommandRegistry::<FactoryMsg>::default();
    let disabled = status_bar(["Ready"], ["v1"])
        .id("status.disabled")
        .disabled(true)
        .into_widget("app", None, &mut registry);
    let disabled_semantics = disabled.semantics();
    assert!(disabled_semantics.disabled);
    assert!(disabled.a11y_virtual_children().iter().all(|group| {
        group.semantics.disabled && group.children.iter().all(|item| item.semantics.disabled)
    }));
}

#[derive(Default)]
struct FeedbackFactoryApp {
    dismissed: bool,
    created: bool,
    retried: bool,
    query: String,
}

impl App for FeedbackFactoryApp {
    type Msg = FactoryMsg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            FactoryMsg::Dismissed => self.dismissed = true,
            FactoryMsg::Created => self.created = true,
            FactoryMsg::Retried => self.retried = true,
            FactoryMsg::Edited(query) => self.query = query,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            alert(
                AlertKind::Info,
                if self.dismissed {
                    "Notice dismissed"
                } else {
                    "Notice"
                },
            )
            .id("feedback.alert")
            .on_dismiss(|| FactoryMsg::Dismissed),
            empty_state(if self.created { "Created" } else { "No items" })
                .id("feedback.empty")
                .action("Create", || FactoryMsg::Created),
            error_state(if self.retried { "Recovered" } else { "Failed" })
                .id("feedback.error")
                .action("Retry", || FactoryMsg::Retried),
            form_field(
                "Query",
                search_field(self.query.clone(), |text| {
                    FactoryMsg::Edited(text.to_string())
                }),
            )
            .id("feedback.form")
            .help_text("Type a query"),
            status_bar(["Ready"], ["v0.16"]).id("feedback.status"),
        ])
    }
}

fn take_single_null_app_command(tree: &mut UiTree, expected_id: &str) -> Command {
    let mut commands = tree.drain_commands();
    assert_eq!(
        commands.len(),
        1,
        "{expected_id} 动作必须恰好发出一个应用命令"
    );
    let command = commands.remove(0);
    assert_eq!(command, Command::app(expected_id, Json::Null));
    command
}

#[test]
fn feedback_factories_route_actions_and_child_commands_through_app_host() {
    let (mut host, mut tree) = AppHost::new(FeedbackFactoryApp::default());
    let initial = tree.snapshot();
    assert_eq!(
        initial
            .find("feedback.alert")
            .expect("alert node")
            .semantics
            .label,
        "Notice"
    );
    assert_eq!(
        initial
            .find("feedback.form/0")
            .expect("form child node")
            .semantics
            .label,
        "Query",
        "FormField 必须把字段标签投影到默认子控件语义"
    );

    assert!(tree
        .dispatch_to(
            "feedback.alert",
            &UiEvent::Action {
                name: "dismiss".to_string(),
                args: Json::obj(),
            },
        )
        .is_handled());
    let dismiss = take_single_null_app_command(&mut tree, "feedback.alert");
    assert!(host.command(&mut tree, dismiss));
    host.idle(&mut tree);
    assert!(host.app.dismissed);
    assert_eq!(
        tree.snapshot()
            .find("feedback.alert")
            .expect("rebuilt alert node")
            .semantics
            .label,
        "Notice dismissed"
    );

    assert!(tree
        .dispatch_to(
            "feedback.empty",
            &UiEvent::Action {
                name: "action".to_string(),
                args: Json::obj(),
            },
        )
        .is_handled());
    let create = take_single_null_app_command(&mut tree, "feedback.empty");
    assert!(host.command(&mut tree, create));
    host.idle(&mut tree);
    assert!(host.app.created);
    assert_eq!(
        tree.snapshot()
            .find("feedback.empty")
            .expect("rebuilt empty-state node")
            .semantics
            .label,
        "Created"
    );

    assert!(tree
        .dispatch_to(
            "feedback.error",
            &UiEvent::Action {
                name: "retry".to_string(),
                args: Json::obj(),
            },
        )
        .is_handled());
    let retry = take_single_null_app_command(&mut tree, "feedback.error");
    assert!(host.command(&mut tree, retry));
    host.idle(&mut tree);
    assert!(host.app.retried);
    assert_eq!(
        tree.snapshot()
            .find("feedback.error")
            .expect("rebuilt error-state node")
            .semantics
            .label,
        "Recovered"
    );

    assert!(tree
        .dispatch_to(
            "feedback.form/0",
            &UiEvent::Action {
                name: "set_text".to_string(),
                args: Json::obj().set("text", "rust gui"),
            },
        )
        .is_handled());
    let mut commands = tree.drain_commands();
    assert_eq!(
        commands.len(),
        1,
        "FormField 子输入框的编辑必须通过默认子 ID 发出一个命令"
    );
    let command = commands.remove(0);
    match &command {
        Command::App { name, args } => {
            assert_eq!(name, "feedback.form/0");
            assert_eq!(args.get("text").and_then(Json::as_str), Some("rust gui"));
        }
        other => panic!("期望应用命令，实际为 {other:?}"),
    }
    assert!(host.command(&mut tree, command));
    host.idle(&mut tree);
    assert_eq!(host.app.query, "rust gui");
    let rebuilt = tree.snapshot();
    assert_eq!(
        rebuilt
            .find("feedback.form/0")
            .expect("rebuilt form child")
            .semantics
            .value,
        "rust gui"
    );
    assert_eq!(
        rebuilt
            .find("feedback.form/0")
            .expect("rebuilt form child")
            .semantics
            .label,
        "Query"
    );
}
