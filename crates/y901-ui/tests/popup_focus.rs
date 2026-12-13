//! 浮层焦点必须真正派发 `Focus(true/false)`，不能只改 `UiTree::focus`。
//!
//! 浮层控件不在主树路径里；如果 `send_focus` 只查主树，`tree.focus()` 会显示
//! 浮层输入框已聚焦，但控件自己的 `focused` 仍是 false，随后键盘/文本事件会被它忽略。

use std::cell::RefCell;
use std::rc::Rc;

use y901_ui::layout::LayoutCache;
use y901_ui::{
    Command, Constraints, EventCtx, EventPhase, EventResult, Json, PopupHosting, Rect, RenderCtx,
    Semantics, Size, TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

// `y901-ui` 的测试 crate 不能依赖 `y901-widgets`（会形成
// ui → widgets → ui 的循环）。直接嵌入真实 NumberInput 源码，既不改
// widgets/Cargo.toml，也能验证其 Focus(false) 命令在浮层关闭时确实到达 Host。
#[path = "../../y901-widgets/src/clipboard.rs"]
mod clipboard;
#[allow(dead_code)]
#[path = "../../y901-widgets/src/number_input.rs"]
mod number_input_impl;

use number_input_impl::NumberInput;

fn command_with_args(cmd: &Command, args: Json) -> Command {
    match cmd {
        Command::App { name, .. } => Command::app(name.clone(), args),
        Command::Node { target, action, .. } => Command::node(target.clone(), action.clone(), args),
    }
}

type FocusLogs = Rc<RefCell<Vec<FocusLog>>>;

#[derive(Clone, Debug, PartialEq)]
struct FocusLog {
    id: &'static str,
    phase: EventPhase,
    focused: bool,
}

impl FocusLog {
    fn new(id: &'static str, phase: EventPhase, focused: bool) -> Self {
        Self { id, phase, focused }
    }
}

fn new_logs() -> FocusLogs {
    Rc::new(RefCell::new(Vec::new()))
}

fn snapshot(logs: &FocusLogs) -> Vec<FocusLog> {
    logs.borrow().clone()
}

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

struct Probe {
    id: &'static str,
    rect: Rect,
    focusable: bool,
    disabled: bool,
    open: bool,
    focused: bool,
    veto_blur: bool,
    veto_focus: bool,
    close_on_blur: Option<&'static str>,
    logs: FocusLogs,
}

impl Probe {
    fn new(id: &'static str, focusable: bool, veto_blur: bool, logs: FocusLogs) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            focusable,
            disabled: false,
            open: true,
            focused: false,
            veto_blur,
            veto_focus: false,
            close_on_blur: None,
            logs,
        }
    }

    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    fn closed(mut self) -> Self {
        self.open = false;
        self
    }

    fn close_on_blur(mut self, popup: &'static str) -> Self {
        self.close_on_blur = Some(popup);
        self
    }

    fn mirror_focused(&self) -> bool {
        self.focused
    }
}

impl Widget for Probe {
    fn id(&self) -> &str {
        self.id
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

    fn focusable(&self) -> bool {
        self.focusable && self.open
    }

    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            self.logs
                .borrow_mut()
                .push(FocusLog::new(self.id, ctx.phase, *focused));
            let vetoed = (!*focused && self.veto_blur) || (*focused && self.veto_focus);
            if vetoed {
                ctx.veto_focus();
            } else {
                self.focused = *focused;
            }
            if !*focused {
                if let Some(popup) = self.close_on_blur {
                    ctx.request_close_popup(popup);
                }
            }
            // 允许继续冒泡，测试才能观察到完整的三阶段。
            ctx.allow_propagation();
            return EventResult::Redraw;
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct ProbeHost {
    id: &'static str,
    rect: Rect,
    height: f32,
    open: bool,
    modal: bool,
    children: Vec<Box<dyn Widget>>,
    logs: FocusLogs,
}

impl ProbeHost {
    fn new(id: &'static str, children: Vec<Box<dyn Widget>>, logs: FocusLogs) -> Self {
        Self {
            id,
            rect: Rect::ZERO,
            height: 40.0,
            open: true,
            modal: false,
            children,
            logs,
        }
    }

    fn with_height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    fn with_open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    fn with_modal(mut self, modal: bool) -> Self {
        self.modal = modal;
        self
    }
}

impl Widget for ProbeHost {
    fn id(&self) -> &str {
        self.id
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(120.0, self.height))
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        let mut y = rect.y;
        for child in &mut self.children {
            let size = child.measure(metrics, Constraints::loose(rect.size()), cache);
            child.arrange(Rect::new(rect.x, y, size.w, size.h), metrics, cache);
            y += size.h;
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn is_modal(&self) -> bool {
        self.modal
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.children)
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if let UiEvent::Focus(focused) = event {
            self.logs
                .borrow_mut()
                .push(FocusLog::new(self.id, ctx.phase, *focused));
            ctx.allow_propagation();
            return EventResult::Redraw;
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

#[test]
fn popup_focus_dispatches_capture_target_bubble() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));

    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(Probe::new(
                "popup.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));

    assert_eq!(tree.focus(), Some("popup.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup", EventPhase::Capture, true),
            FocusLog::new("popup.input", EventPhase::Target, true),
            FocusLog::new("popup", EventPhase::Bubble, true),
        ]
    );
}

#[test]
fn switching_between_main_tree_and_popup_dispatches_blur_and_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(Probe::new(
                "popup.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    logs.borrow_mut().clear();

    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert_eq!(tree.focus(), Some("main.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup", EventPhase::Capture, false),
            FocusLog::new("popup.input", EventPhase::Target, false),
            FocusLog::new("popup", EventPhase::Bubble, false),
            FocusLog::new("root", EventPhase::Capture, true),
            FocusLog::new("main.input", EventPhase::Target, true),
            FocusLog::new("root", EventPhase::Bubble, true),
        ]
    );

    logs.borrow_mut().clear();
    assert!(tree.set_focus(Some("popup.input".into())).is_ok());
    assert_eq!(tree.focus(), Some("popup.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("root", EventPhase::Capture, false),
            FocusLog::new("main.input", EventPhase::Target, false),
            FocusLog::new("root", EventPhase::Bubble, false),
            FocusLog::new("popup", EventPhase::Capture, true),
            FocusLog::new("popup.input", EventPhase::Target, true),
            FocusLog::new("popup", EventPhase::Bubble, true),
        ]
    );
}

#[test]
fn popup_focus_loss_can_be_vetoed() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(Probe::new(
                "popup.input",
                true,
                true,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    logs.borrow_mut().clear();

    assert!(tree.set_focus(Some("main.input".into())).is_err());
    assert_eq!(tree.focus(), Some("popup.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup", EventPhase::Capture, false),
            FocusLog::new("popup.input", EventPhase::Target, false),
            FocusLog::new("popup", EventPhase::Bubble, false),
        ]
    );
}

#[test]
fn rollback_focus_veto_clears_focus_and_allows_a_later_set_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![
            Box::new(Probe::new("a", true, false, logs.clone())),
            Box::new(Probe::new("b", true, false, logs.clone())),
        ],
        logs.clone(),
    )));

    assert!(tree.set_focus(Some("a".to_string())).is_ok());
    {
        let a = tree.node_as_mut::<Probe>("a").expect("a");
        a.veto_focus = true;
    }
    {
        let b = tree.node_as_mut::<Probe>("b").expect("b");
        b.veto_focus = true;
    }

    assert!(
        tree.set_focus(Some("b".to_string())).is_err(),
        "新目标与回滚目标都 veto 时焦点变更失败"
    );
    assert_eq!(
        tree.focus(),
        None,
        "回滚自身被 veto 后不能保留一个镜像为 false 的旧焦点"
    );
    assert!(
        !tree.node_as_mut::<Probe>("a").expect("a").mirror_focused(),
        "旧控件已收到失焦且拒绝回滚，镜像必须保持 false"
    );

    tree.node_as_mut::<Probe>("a").expect("a").veto_focus = false;
    assert!(
        tree.set_focus(Some("a".to_string())).is_ok(),
        "失败回滚退出焦点事务后，后续 set_focus 必须仍可用"
    );
    assert_eq!(tree.focus(), Some("a"));
    assert!(tree.node_as_mut::<Probe>("a").expect("a").mirror_focused());
}

#[test]
fn new_target_focus_veto_restores_old_control_mirror() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));

    let mut target = Probe::new("popup.input", true, false, logs.clone());
    target.veto_focus = true;
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(target)],
            logs.clone(),
        )),
        Rect::ZERO,
    ));

    // 打开浮层时目标自己的 Focus(true) 已被否决；先把焦点建立到主树。
    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert_eq!(tree.focus(), Some("main.input"));
    logs.borrow_mut().clear();

    assert!(
        tree.set_focus(Some("popup.input".into())).is_err(),
        "新目标 Focus(true) veto 时焦点事务必须失败"
    );
    assert_eq!(
        tree.focus(),
        Some("main.input"),
        "失败后 UiTree 必须继续报告旧焦点"
    );
    assert!(
        tree.node_as_mut::<Probe>("main.input")
            .expect("main.input")
            .mirror_focused(),
        "旧控件收到 Focus(false) 后必须再收到回滚的 Focus(true)"
    );
    assert!(
        !tree
            .node_as_mut::<Probe>("popup.input")
            .expect("popup.input")
            .mirror_focused(),
        "veto 的新目标不能留下 focused=true 镜像"
    );
}

#[test]
fn close_popup_blurs_focused_control_even_when_it_vetoes() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(Probe::new(
                "popup.input",
                true,
                true,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.input"));
    logs.borrow_mut().clear();

    assert!(tree.close_popup("popup"), "veto 不得阻止浮层关闭");
    assert!(!tree.has_popup());
    assert_eq!(tree.focus(), Some("main.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup", EventPhase::Capture, false),
            FocusLog::new("popup.input", EventPhase::Target, false),
            FocusLog::new("popup", EventPhase::Bubble, false),
            FocusLog::new("root", EventPhase::Capture, true),
            FocusLog::new("main.input", EventPhase::Target, true),
            FocusLog::new("root", EventPhase::Bubble, true),
        ]
    );
}

#[test]
fn closing_another_popup_keeps_current_popup_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup.a",
            vec![Box::new(Probe::new(
                "popup.a.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup.b",
            vec![Box::new(Probe::new(
                "popup.b.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.b.input"));
    logs.borrow_mut().clear();

    assert!(tree.close_popup("popup.a"));
    assert_eq!(tree.popups().len(), 1);
    assert_eq!(tree.popups()[0].id(), "popup.b");
    assert_eq!(
        tree.focus(),
        Some("popup.b.input"),
        "关闭非焦点浮层不得抢走当前浮层焦点"
    );
    assert!(snapshot(&logs).is_empty(), "非焦点浮层不应收到失焦事件");
}

#[test]
fn close_all_popups_blurs_only_the_focused_popup() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup.a",
            vec![Box::new(Probe::new(
                "popup.a.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup.b",
            vec![Box::new(Probe::new(
                "popup.b.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.b.input"));
    logs.borrow_mut().clear();

    assert_eq!(tree.close_all_popups(), 2);
    assert!(!tree.has_popup());
    assert_eq!(tree.focus(), Some("main.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup.b", EventPhase::Capture, false),
            FocusLog::new("popup.b.input", EventPhase::Target, false),
            FocusLog::new("popup.b", EventPhase::Bubble, false),
            FocusLog::new("root", EventPhase::Capture, true),
            FocusLog::new("main.input", EventPhase::Target, true),
            FocusLog::new("root", EventPhase::Bubble, true),
        ],
        "只应失焦当前持有焦点的 popup.b，不应误伤 popup.a"
    );
}

#[test]
fn close_native_popups_blurs_focused_native_and_restores_other_popup() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    assert!(tree.set_focus(Some("main.input".into())).is_ok());

    assert!(tree.open_popup(
        Box::new(
            ProbeHost::new(
                "popup.a",
                vec![Box::new(Probe::new(
                    "popup.a.input",
                    true,
                    false,
                    logs.clone(),
                ))],
                logs.clone(),
            )
            .with_height(40.0),
        ),
        Rect::new(10.0, 10.0, 100.0, 20.0),
    ));
    assert!(tree.open_popup(
        Box::new(
            ProbeHost::new(
                "popup.b",
                vec![Box::new(Probe::new(
                    "popup.b.input",
                    true,
                    false,
                    logs.clone(),
                ))],
                logs.clone(),
            )
            .with_height(160.0),
        ),
        Rect::new(10.0, 190.0, 100.0, 20.0),
    ));
    tree.layout(Size::new(300.0, 200.0), &Metrics);
    assert!(tree.popups()[1].is_native(), "popup.b 应走原生浮层");
    assert_eq!(tree.focus(), Some("popup.b.input"));
    logs.borrow_mut().clear();

    assert_eq!(tree.close_native_popups(), 1);
    assert_eq!(tree.popups().len(), 1);
    assert_eq!(tree.popups()[0].id(), "popup.a");
    assert_eq!(tree.focus(), Some("popup.a.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup.b", EventPhase::Capture, false),
            FocusLog::new("popup.b.input", EventPhase::Target, false),
            FocusLog::new("popup.b", EventPhase::Bubble, false),
            FocusLog::new("popup.a", EventPhase::Capture, true),
            FocusLog::new("popup.a.input", EventPhase::Target, true),
            FocusLog::new("popup.a", EventPhase::Bubble, true),
        ]
    );
}

#[test]
fn close_native_popups_keeps_non_native_popup_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    tree.set_popup_hosting(PopupHosting::NativeWhenClipped);
    assert!(tree.open_popup(
        Box::new(
            ProbeHost::new(
                "popup.a",
                vec![Box::new(Probe::new(
                    "popup.a.input",
                    true,
                    false,
                    logs.clone(),
                ))],
                logs.clone(),
            )
            .with_height(40.0),
        ),
        Rect::new(10.0, 10.0, 100.0, 20.0),
    ));
    assert!(tree.open_popup(
        Box::new(
            ProbeHost::new(
                "popup.b",
                vec![Box::new(Probe::new(
                    "popup.b.input",
                    true,
                    false,
                    logs.clone(),
                ))],
                logs.clone(),
            )
            .with_height(160.0),
        ),
        Rect::new(10.0, 190.0, 100.0, 20.0),
    ));
    tree.layout(Size::new(300.0, 200.0), &Metrics);
    assert!(tree.popups()[1].is_native());

    // 焦点放回非原生浮层，关闭原生浮层不得抢走它。
    assert!(tree.set_focus(Some("popup.a.input".into())).is_ok());
    assert_eq!(tree.focus(), Some("popup.a.input"));
    logs.borrow_mut().clear();

    assert_eq!(tree.close_native_popups(), 1);
    assert_eq!(tree.popups().len(), 1);
    assert_eq!(tree.popups()[0].id(), "popup.a");
    assert_eq!(tree.focus(), Some("popup.a.input"));
    assert!(
        snapshot(&logs).is_empty(),
        "关闭原生浮层不应给非原生浮层派发失焦事件"
    );
}

#[test]
fn closing_lower_modal_does_not_steal_top_modal_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert!(tree.open_modal_popup(
        Box::new(ProbeHost::new(
            "popup.a",
            vec![Box::new(Probe::new(
                "popup.a.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert!(tree.open_modal_popup(
        Box::new(ProbeHost::new(
            "popup.b",
            vec![Box::new(Probe::new(
                "popup.b.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.b.input"));
    logs.borrow_mut().clear();

    assert!(tree.close_popup("popup.a"));
    assert_eq!(tree.popups().len(), 1);
    assert_eq!(tree.popups()[0].id(), "popup.b");
    assert_eq!(tree.focus(), Some("popup.b.input"));
    assert!(
        snapshot(&logs).is_empty(),
        "关闭下层模态不得影响当前顶层模态的焦点"
    );
}

#[test]
fn closing_lower_popup_retargets_upper_prev_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert!(tree.open_modal_popup(
        Box::new(ProbeHost::new(
            "popup.a",
            vec![Box::new(Probe::new(
                "popup.a.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert!(tree.open_modal_popup(
        Box::new(ProbeHost::new(
            "popup.b",
            vec![Box::new(Probe::new(
                "popup.b.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.b.input"));
    logs.borrow_mut().clear();

    // 非 LIFO：先关下方浮层，上层浮层的 prev_focus 必须从 a.input
    // 重接到 a 打开前的主树焦点，否则关 b 时焦点会永久丢失。
    assert!(tree.close_popup("popup.a"));
    assert_eq!(tree.focus(), Some("popup.b.input"));
    assert!(tree.close_popup("popup.b"));
    assert_eq!(tree.focus(), Some("main.input"));
    assert_eq!(
        snapshot(&logs),
        vec![
            FocusLog::new("popup.b", EventPhase::Capture, false),
            FocusLog::new("popup.b.input", EventPhase::Target, false),
            FocusLog::new("popup.b", EventPhase::Bubble, false),
            FocusLog::new("root", EventPhase::Capture, true),
            FocusLog::new("main.input", EventPhase::Target, true),
            FocusLog::new("root", EventPhase::Bubble, true),
        ]
    );
}

#[test]
fn closed_popup_subtree_is_skipped_by_focus_collection_and_rejected_by_set_focus() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());

    let hidden = ProbeHost::new(
        "popup.hidden",
        vec![Box::new(
            Probe::new("popup.hidden.input", true, false, logs.clone()).closed(),
        )],
        logs.clone(),
    )
    .with_open(false);
    let visible = Probe::new("popup.visible.input", true, false, logs.clone());
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(hidden), Box::new(visible)],
            logs.clone(),
        )),
        Rect::ZERO,
    ));

    assert_eq!(
        tree.focus(),
        Some("popup.visible.input"),
        "自动聚焦必须跳过关闭子树，不能选中隐藏后代"
    );
    assert!(
        tree.set_focus(Some("popup.hidden.input".into())).is_err(),
        "关闭子树里的节点不得成为焦点目标"
    );
    assert_eq!(tree.focus(), Some("popup.visible.input"));

    assert!(tree.close_popup("popup"));
    assert_eq!(tree.focus(), Some("main.input"));
}

#[test]
fn focus_blur_can_request_popup_close_without_duplicate_blur() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());
    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![
                Box::new(
                    Probe::new("popup.a.input", true, false, logs.clone()).close_on_blur("popup"),
                ),
                Box::new(Probe::new("popup.b.input", true, false, logs.clone())),
            ],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.a.input"));
    logs.borrow_mut().clear();

    // Focus(false) 处理期间请求关闭浮层：关闭必须延迟到焦点事务提交后，
    // 但切换目标仍要拿到一次 Focus(true)，随后再收到一次 Focus(false)。
    assert!(tree.set_focus(Some("popup.b.input".into())).is_ok());
    assert!(!tree.has_popup());
    assert_eq!(tree.focus(), Some("main.input"));

    let entries = snapshot(&logs);
    let count = |id: &str, focused: bool| {
        entries
            .iter()
            .filter(|entry| entry.id == id && entry.phase == EventPhase::Target)
            .filter(|entry| entry.focused == focused)
            .count()
    };
    assert_eq!(count("popup.a.input", false), 1, "a 只应失焦一次");
    assert_eq!(count("popup.b.input", true), 1, "b 应收到一次获焦");
    assert_eq!(count("popup.b.input", false), 1, "b 拆除时应收到一次失焦");
    assert_eq!(count("main.input", true), 1, "焦点应回到主树");
}

#[test]
fn closing_number_input_popup_preserves_blur_command() {
    let logs = new_logs();
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(Probe::new(
            "main.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )));
    assert!(tree.set_focus(Some("main.input".into())).is_ok());

    let input = NumberInput::new("popup.number", 0.0)
        .change_command(Command::app("number:changed", Json::obj()));
    assert!(tree.open_popup(
        Box::new(ProbeHost::new("popup", vec![Box::new(input)], logs.clone(),)),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.number"));

    let _ = tree.dispatch(&UiEvent::Text("42".into()));
    assert!(tree.drain_commands().is_empty(), "输入阶段只改缓冲");
    assert!(tree.close_popup("popup"));

    let commands = tree.drain_commands();
    assert!(
        commands.iter().any(|command| {
            matches!(
                command,
                Command::App { name, args }
                    if name == "number:changed"
                        && args.get("value").and_then(Json::as_f64) == Some(42.0)
            )
        }),
        "关闭浮层的失焦通知必须保留 NumberInput 的提交命令，got {commands:?}"
    );
}

#[test]
fn modal_restore_skips_closed_and_disabled_and_continues_after_veto() {
    let logs = new_logs();
    let hidden = ProbeHost::new(
        "dialog.hidden",
        vec![Box::new(Probe::new(
            "dialog.hidden.input",
            true,
            false,
            logs.clone(),
        ))],
        logs.clone(),
    )
    .with_open(false);
    let disabled = Probe::new("dialog.disabled", true, false, logs.clone()).disabled(true);
    let veto = Probe::new("dialog.veto", true, false, logs.clone());
    let valid = Probe::new("dialog.valid", true, false, logs.clone());
    let dialog = ProbeHost::new(
        "dialog",
        vec![
            Box::new(hidden),
            Box::new(disabled),
            Box::new(veto),
            Box::new(valid),
        ],
        logs.clone(),
    )
    .with_modal(true);
    let mut tree = UiTree::new(Box::new(ProbeHost::new(
        "root",
        vec![Box::new(dialog)],
        logs.clone(),
    )));
    tree.layout(Size::new(320.0, 240.0), &Metrics);
    assert!(tree.set_focus(Some("dialog.veto".into())).is_ok());

    assert!(tree.open_popup(
        Box::new(ProbeHost::new(
            "popup",
            vec![Box::new(Probe::new(
                "popup.input",
                true,
                false,
                logs.clone(),
            ))],
            logs.clone(),
        )),
        Rect::ZERO,
    ));
    assert_eq!(tree.focus(), Some("popup.input"));

    // prev 先指向 veto 控件；关闭后它拒绝 Focus(true)，恢复逻辑必须继续尝试
    // 同作用域里的下一个有效候选，而不是把焦点丢在 None。
    tree.node_as_mut::<Probe>("dialog.veto")
        .expect("dialog.veto")
        .veto_focus = true;
    assert!(tree.close_popup("popup"));
    assert_eq!(tree.focus(), Some("dialog.valid"));
}
