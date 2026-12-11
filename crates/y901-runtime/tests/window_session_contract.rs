//! 多窗口会话与关闭否决的纯契约测试（不需要 native window）。
//!
//! 这些用例锁定四件事：
//! 1. 同一批事件里的 `Close` 不会截断后续事件或命令；
//! 2. 同一批多个 `Close` 只询问 Host 一次；
//! 3. Host 否决后 `run_loop` 继续，直到后续请求被批准；
//! 4. `run_many` 的每个窗口只消费自己的事件，命令只投递给自己的 Host。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use y901_runtime::runtime::{frame_step, run_loop, run_loop_with_session};
use y901_runtime::session::{WindowControlAction, WindowControlSource};
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{Host, Options, PlatformRuntime, RawEvent, SessionEndInfo, WindowFactory};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Command, Constraints, EventCtx, EventResult, Json, Rect, Semantics, Size, TextMetrics,
    TextStyle, UiEvent, UiTask, UiTree, Widget,
};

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

/// 收到文本时发一条应用命令；命令必须回到同一窗口的 Host。
struct CommandWidget {
    rect: Rect,
    cleanup_tick: bool,
}

impl CommandWidget {
    fn new() -> Self {
        Self {
            rect: Rect::ZERO,
            cleanup_tick: false,
        }
    }

    fn with_cleanup_tick() -> Self {
        Self {
            rect: Rect::ZERO,
            cleanup_tick: true,
        }
    }
}

impl Widget for CommandWidget {
    fn id(&self) -> &str {
        "root"
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(100.0, 40.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Text(text) => {
                ctx.emit_app("text", Json::Str(text.clone()));
                ctx.request_redraw();
                EventResult::Handled
            }
            UiEvent::Tick if self.cleanup_tick => {
                ctx.emit_app("tick-cleanup", Json::Null);
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }

    fn focusable(&self) -> bool {
        true
    }

    fn wants_tick(&self) -> bool {
        self.cleanup_tick
    }
}

fn make_tree() -> UiTree {
    let mut tree = UiTree::new(Box::new(CommandWidget::new()));
    assert!(
        tree.set_focus(Some("root".to_string())).is_ok(),
        "测试根节点必须可聚焦"
    );
    tree
}

fn make_tree_with_cleanup_tick() -> UiTree {
    let mut tree = UiTree::new(Box::new(CommandWidget::with_cleanup_tick()));
    assert!(
        tree.set_focus(Some("root".to_string())).is_ok(),
        "测试根节点必须可聚焦"
    );
    tree
}

struct RecordingHost {
    seen: Rc<RefCell<Vec<String>>>,
    commands: Rc<RefCell<Vec<String>>>,
    decisions: VecDeque<bool>,
    close_calls: usize,
    events_at_close: Vec<usize>,
    commands_at_close: Vec<usize>,
    session_ends: Vec<SessionEndInfo>,
    idle_text: Option<String>,
}

impl RecordingHost {
    fn new(
        seen: Rc<RefCell<Vec<String>>>,
        commands: Rc<RefCell<Vec<String>>>,
        decisions: impl IntoIterator<Item = bool>,
    ) -> Self {
        Self {
            seen,
            commands,
            decisions: decisions.into_iter().collect(),
            close_calls: 0,
            events_at_close: Vec::new(),
            commands_at_close: Vec::new(),
            session_ends: Vec::new(),
            idle_text: None,
        }
    }
}

impl Host for RecordingHost {
    fn idle(&mut self, tree: &mut UiTree) {
        if let Some(text) = self.idle_text.take() {
            let _ = tree.dispatch(&UiEvent::Text(text));
        }
    }

    fn command(&mut self, _tree: &mut UiTree, command: Command) -> bool {
        match command {
            Command::App { name, args } => {
                self.commands
                    .borrow_mut()
                    .push(args.as_str().map(str::to_string).unwrap_or_else(|| name));
                true
            }
            Command::Node { .. } => false,
        }
    }

    fn event(&mut self, _tree: &mut UiTree, event: &UiEvent) -> EventResult {
        if let UiEvent::Text(text) = event {
            self.seen.borrow_mut().push(text.clone());
        }
        EventResult::Ignored
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        self.close_calls += 1;
        self.events_at_close.push(self.seen.borrow().len());
        self.commands_at_close.push(self.commands.borrow().len());
        self.decisions.pop_front().unwrap_or(true)
    }

    fn on_session_end(&mut self, _tree: &mut UiTree, info: SessionEndInfo) {
        self.session_ends.push(info);
    }
}

struct MockWindow {
    viewport: (u32, u32),
    batches: VecDeque<Vec<RawEvent>>,
    wait_calls: usize,
    wait_ms_seen: Vec<u32>,
    forced_close: bool,
    after_frame_text: Option<String>,
    render_error: Option<String>,
    focus_calls: usize,
    focus_error: Option<String>,
    update_calls: usize,
    last_attributes: Option<y901_runtime::WindowAttributes>,
    update_error: Option<String>,
    update_panic: bool,
}

impl MockWindow {
    fn idle() -> Self {
        Self {
            viewport: (320, 200),
            batches: VecDeque::new(),
            wait_calls: 0,
            wait_ms_seen: Vec::new(),
            forced_close: false,
            after_frame_text: None,
            render_error: None,
            focus_calls: 0,
            focus_error: None,
            update_calls: 0,
            last_attributes: None,
            update_error: None,
            update_panic: false,
        }
    }

    fn with_batches(batches: impl IntoIterator<Item = Vec<RawEvent>>) -> Self {
        Self {
            viewport: (320, 200),
            batches: batches.into_iter().collect(),
            wait_calls: 0,
            wait_ms_seen: Vec::new(),
            forced_close: false,
            after_frame_text: None,
            render_error: None,
            focus_calls: 0,
            focus_error: None,
            update_calls: 0,
            last_attributes: None,
            update_error: None,
            update_panic: false,
        }
    }
}

impl WindowBackend for MockWindow {
    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        self.wait_calls += 1;
        self.wait_ms_seen.push(wait_ms);
        Some(
            self.batches
                .pop_front()
                .unwrap_or_else(|| panic!("关闭批准后 run_loop 仍在继续取事件")),
        )
    }

    fn take_forced_close(&mut self) -> bool {
        std::mem::take(&mut self.forced_close)
    }

    fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(
            Size::new(self.viewport.0 as f32, self.viewport.1 as f32),
            &Mono,
        );
    }

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }

    fn after_frame(&mut self, tree: &mut UiTree, _host: &mut dyn Host) {
        if let Some(text) = self.after_frame_text.take() {
            let _ = tree.dispatch(&UiEvent::Text(text));
        }
    }

    fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
        match self.render_error.take() {
            Some(error) => Err(error),
            None => Ok(RenderOutcome::Skipped),
        }
    }

    fn request_focus(&mut self) -> Result<(), String> {
        self.focus_calls += 1;
        match self.focus_error.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn apply_window_attributes(
        &mut self,
        attributes: y901_runtime::WindowAttributes,
    ) -> Result<(), String> {
        self.update_calls += 1;
        self.last_attributes = Some(attributes);
        assert!(!self.update_panic, "模拟窗口属性更新后端 panic");
        match self.update_error.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

struct MockControl {
    actions: VecDeque<WindowControlAction>,
    focus_failures: Vec<String>,
    update_successes: Vec<u64>,
    update_failures: Vec<(u64, String)>,
    close_vetoes: usize,
}

impl WindowControlSource for MockControl {
    fn poll_control(&mut self) -> Option<WindowControlAction> {
        self.actions.pop_front()
    }

    fn record_focus_failure(&mut self, error: String) {
        self.focus_failures.push(error);
    }

    fn record_window_update_success(&mut self, token: u64) {
        self.update_successes.push(token);
    }

    fn record_window_update_failure_with_token(&mut self, token: u64, error: String) {
        self.update_failures.push((token, error));
    }

    fn record_close_vetoed(&mut self) {
        self.close_vetoes += 1;
    }
}

struct DelayedControl {
    actions: VecDeque<WindowControlAction>,
    first_poll_delay: Option<std::time::Duration>,
}

impl WindowControlSource for DelayedControl {
    fn poll_control(&mut self) -> Option<WindowControlAction> {
        if let Some(delay) = self.first_poll_delay.take() {
            std::thread::sleep(delay);
            return None;
        }
        self.actions.pop_front()
    }

    fn record_focus_failure(&mut self, _error: String) {}

    fn record_window_update_success(&mut self, _token: u64) {}

    fn record_window_update_failure_with_token(&mut self, _token: u64, _error: String) {}

    fn record_close_vetoed(&mut self) {}
}

#[test]
fn slow_control_poll_does_not_delay_timer_deadline() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree();
    tree.schedule_task(UiTask::app_after(
        std::time::Duration::from_millis(5),
        "timer-fired",
        Json::Null,
    ));

    let mut window = MockWindow::with_batches([vec![], vec![]]);
    let mut control = DelayedControl {
        actions: VecDeque::from([WindowControlAction::Close]),
        first_poll_delay: Some(std::time::Duration::from_millis(50)),
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("控制源最终请求关闭，会话应正常退出");

    assert_eq!(
        window.wait_ms_seen.first().copied(),
        Some(0),
        "控制处理已经超过 5ms timer deadline 时，首次等待必须为 0"
    );
    assert!(
        commands.borrow().iter().any(|name| name == "timer-fired"),
        "timer 必须在首轮等待后立即派发，不能被慢控制操作推迟"
    );
}

#[test]
fn session_control_focuses_then_injects_one_close_request() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::with_batches([vec![]]);
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::Focus, WindowControlAction::Close]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("控制源注入 Close 后应正常退出");

    assert_eq!(window.focus_calls, 1, "Focus 必须真正调用后端");
    assert!(
        control.focus_failures.is_empty(),
        "成功的 Focus 不得生成 FocusFailed"
    );
    assert_eq!(host.close_calls, 1, "Close 必须合并成一次关闭决策");
    assert_eq!(window.wait_calls, 1, "批准后不得继续等待下一批事件");
    assert_eq!(
        window.wait_ms_seen,
        vec![0],
        "控制 Close 到达后，本轮必须先非阻塞取事件"
    );
}

#[test]
fn session_control_abort_finishes_without_asking_host_or_waiting_for_events() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), []);
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::idle();
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::Abort]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("Abort 是不可否决的内部控制动作，应正常退出");

    assert_eq!(host.close_calls, 0, "Abort 不得调用 Host::on_close_request");
    assert_eq!(window.wait_calls, 0, "Abort 必须在等待下一批事件前退出");
    assert!(
        window.wait_ms_seen.is_empty(),
        "Abort 不得用任何 wait_ms 进入事件等待"
    );
    assert_eq!(control.close_vetoes, 0, "Abort 不得记录 CloseVetoed");
    assert_eq!(
        &*commands.borrow(),
        &["tick-cleanup".to_string()],
        "Abort 仍须执行确定性最终 Tick 收尾"
    );
}

#[test]
fn close_and_abort_in_one_control_batch_prefers_abort_without_side_effects() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::idle();
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::Close, WindowControlAction::Abort]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("同批 Abort 必须优先于 Close");

    assert_eq!(host.close_calls, 0, "Abort 优先时不得询问 Host");
    assert_eq!(window.wait_calls, 0, "Abort 优先时不得进入事件等待");
    assert_eq!(control.close_vetoes, 0);
    assert_eq!(
        &*commands.borrow(),
        &["tick-cleanup".to_string()],
        "Abort 仍须执行最终 Tick 清理"
    );
}

#[test]
fn abort_reports_window_updates_that_will_not_be_applied() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), []);
    let mut tree = make_tree();
    let mut window = MockWindow::idle();
    let mut control = MockControl {
        actions: VecDeque::from([
            WindowControlAction::ApplyWindowAttributes {
                attributes: y901_runtime::WindowAttributes::new().with_max_size(800, 600),
                token: 9,
            },
            WindowControlAction::Abort,
        ]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("Abort 必须结束会话");

    assert_eq!(window.update_calls, 0, "Abort 优先时不得执行属性更新");
    assert_eq!(
        control.update_failures,
        vec![(9, "会话已中止，属性更新未应用".to_string())],
        "不会再执行的属性更新必须回写失败"
    );
    assert!(control.update_successes.is_empty());
}

#[test]
fn abort_reports_focus_requests_that_will_not_be_applied() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), []);
    let mut tree = make_tree();
    let mut window = MockWindow::idle();
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::Focus, WindowControlAction::Abort]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("Abort 必须结束会话");

    assert_eq!(window.focus_calls, 0, "Abort 优先时不得执行 Focus");
    assert_eq!(
        control.focus_failures,
        vec!["会话已中止，聚焦请求未执行".to_string()],
        "不会再执行的 Focus 必须回写失败"
    );
}

#[test]
fn session_control_reports_backend_focus_failure() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree();
    let mut window = MockWindow::with_batches([vec![]]);
    window.focus_error = Some("SetForegroundWindow 被系统拒绝".to_string());
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::Focus, WindowControlAction::Close]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("聚焦失败不得中止窗口循环");

    assert_eq!(window.focus_calls, 1);
    assert_eq!(
        control.focus_failures,
        vec!["SetForegroundWindow 被系统拒绝".to_string()],
        "平台聚焦错误必须回写成会话事件；Close 仍须继续执行"
    );
    assert_eq!(host.close_calls, 1);
}

#[test]
fn session_control_applies_window_attributes_before_close() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree();
    let mut window = MockWindow::with_batches([vec![]]);
    let attributes = y901_runtime::WindowAttributes::new()
        .with_position(-30, 40)
        .with_min_size(320, 200)
        .with_resizable(false);
    let mut control = MockControl {
        actions: VecDeque::from([
            WindowControlAction::ApplyWindowAttributes {
                attributes,
                token: 1,
            },
            WindowControlAction::Close,
        ]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("属性更新成功后 Close 应继续执行");

    assert_eq!(window.update_calls, 1);
    assert_eq!(window.last_attributes, Some(attributes));
    assert_eq!(control.update_successes, vec![1]);
    assert!(control.update_failures.is_empty());
    assert_eq!(host.close_calls, 1);
}

#[test]
fn session_control_reports_window_attribute_failure_and_continues() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree();
    let mut window = MockWindow::with_batches([vec![]]);
    window.update_error = Some("平台拒绝窗口属性".to_string());
    let mut control = MockControl {
        actions: VecDeque::from([
            WindowControlAction::ApplyWindowAttributes {
                attributes: y901_runtime::WindowAttributes::new().with_max_size(800, 600),
                token: 2,
            },
            WindowControlAction::Close,
        ]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("属性更新失败不得终止循环");

    assert_eq!(window.update_calls, 1);
    assert_eq!(
        control.update_failures,
        vec![(2, "平台拒绝窗口属性".to_string())]
    );
    assert_eq!(host.close_calls, 1, "失败后仍须继续处理后续控制动作");
}

#[test]
fn backend_panic_reports_window_update_failure_before_unwinding() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), [true]);
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::idle();
    window.update_panic = true;
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::ApplyWindowAttributes {
            attributes: y901_runtime::WindowAttributes::new().with_max_size(800, 600),
            token: 3,
        }]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = run_loop_with_session(&mut window, &mut tree, &mut host, &mut control);
    }));

    assert!(result.is_err(), "后端 panic 不得被运行时吞掉");
    assert_eq!(
        control.update_failures,
        vec![(3, "窗口属性更新后端发生 panic".to_string())],
        "panic 展开前必须回写失败 token"
    );
    assert!(control.update_successes.is_empty());
    assert_eq!(
        &*commands.borrow(),
        &["tick-cleanup".to_string()],
        "属性更新 panic 展开前仍必须执行 Host 的最终 Tick 清理"
    );
}

#[test]
fn close_request_does_not_drop_later_events_or_commands() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(
        Rc::clone(&seen),
        Rc::clone(&commands),
        [false], // 否决关闭
    );
    let mut tree = make_tree();
    let mut window = MockWindow::idle();

    let stats = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[
            RawEvent::Char { c: 'a' },
            RawEvent::Close,
            RawEvent::Char { c: 'b' },
            RawEvent::Close,
        ],
        std::time::Duration::ZERO,
    )
    .expect("frame_step");

    assert!(stats.close_requested, "本批确实包含关闭请求");
    assert!(!stats.close_approved, "Host 否决后不得批准退出");
    assert_eq!(host.close_calls, 1, "重复 Close 在同一批内只能询问一次");
    assert_eq!(
        host.events_at_close,
        vec![2],
        "Host 必须等本批事件全部消费完再收到关闭询问"
    );
    assert_eq!(
        host.commands_at_close,
        vec![2],
        "Host 必须在同批组件命令回派完成后才收到关闭询问"
    );
    assert_eq!(
        &*seen.borrow(),
        &["a".to_string(), "b".to_string()],
        "Close 前后的文本事件都必须送达 Host"
    );
    assert_eq!(
        &*commands.borrow(),
        &["a".to_string(), "b".to_string()],
        "Close 前后的组件命令都必须回派给同一 Host"
    );
}

#[test]
fn close_decision_sees_commands_created_by_host_idle() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(
        Rc::clone(&seen),
        Rc::clone(&commands),
        [false], // 先否决，确保本帧不会进入最终退出收尾
    );
    host.idle_text = Some("idle".to_string());
    let mut tree = make_tree();
    let mut window = MockWindow::idle();

    let stats = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[RawEvent::Char { c: 'a' }, RawEvent::Close],
        std::time::Duration::ZERO,
    )
    .expect("frame_step");

    assert_eq!(host.close_calls, 1);
    assert_eq!(
        host.commands_at_close,
        vec![2],
        "host.idle 产生的命令也必须先回派，关闭决策才能看到最新 Host 状态"
    );
    assert_eq!(&*commands.borrow(), &["a".to_string(), "idle".to_string()]);
    assert!(!stats.close_approved);
}

#[test]
fn vetoed_close_keeps_run_loop_alive_until_a_later_request_is_approved() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(
        Rc::clone(&seen),
        Rc::clone(&commands),
        [false, true], // 第一次否决，第二次批准
    );
    let mut tree = make_tree();
    let mut window = MockWindow::with_batches([
        vec![],
        vec![RawEvent::Char { c: 'b' }],
        vec![RawEvent::Close],
    ]);
    let mut control = MockControl {
        actions: VecDeque::from([WindowControlAction::Close]),
        focus_failures: Vec::new(),
        update_successes: Vec::new(),
        update_failures: Vec::new(),
        close_vetoes: 0,
    };

    run_loop_with_session(&mut window, &mut tree, &mut host, &mut control)
        .expect("最终批准关闭后应正常退出");

    assert_eq!(host.close_calls, 2, "两次独立关闭请求都要询问 Host");
    assert_eq!(
        control.close_vetoes, 1,
        "session control 必须记录第一次 Host 否决"
    );
    assert_eq!(
        host.commands_at_close,
        vec![0, 1],
        "每次关闭决策都应看到当时已经回派完的组件命令"
    );
    assert_eq!(
        &*seen.borrow(),
        &["b".to_string()],
        "否决后的窗口状态仍应继续接收事件"
    );
    assert_eq!(
        &*commands.borrow(),
        &["b".to_string()],
        "否决后的命令处理不得停止"
    );
    assert_eq!(window.wait_calls, 3, "批准关闭后必须停止事件循环");
    assert_eq!(
        &window.wait_ms_seen[..2],
        &[0, 0],
        "控制 Close 被否决后，本轮与下一轮都必须非阻塞等待"
    );
}

/// 批准关闭后，after_frame 等后续阶段产生的命令以及最终 Tick 的清理命令
/// 都必须在退出前交给 Host，不能随 UiTree 一起销毁。
#[test]
fn approved_close_drains_late_commands_and_final_tick() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(
        Rc::clone(&seen),
        Rc::clone(&commands),
        [true], // 批准关闭
    );
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::with_batches([vec![RawEvent::Close]]);
    window.after_frame_text = Some("late".to_string());

    run_loop(&mut window, &mut tree, &mut host).expect("批准关闭后应正常退出");

    assert_eq!(host.close_calls, 1);
    assert_eq!(
        &*commands.borrow(),
        &["late".to_string(), "tick-cleanup".to_string()],
        "退出前必须处理 after_frame 产生的命令和最终 Tick 的清理命令"
    );
    assert_eq!(window.wait_calls, 1, "批准后不得再进入下一轮事件等待");
}

/// 普通 render 致命错误也必须走最终清理，不能跳过 PTY/后台任务的收尾命令。
#[test]
fn fatal_render_error_runs_final_cleanup_tick() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(Rc::clone(&seen), Rc::clone(&commands), []);
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::idle();
    window.render_error = Some("D3D device lost".to_string());

    let error = match frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[],
        std::time::Duration::ZERO,
    ) {
        Ok(_) => panic!("render 致命错误必须向上返回"),
        Err(error) => error,
    };

    assert_eq!(error, "D3D device lost");
    assert_eq!(
        &*commands.borrow(),
        &["tick-cleanup".to_string()],
        "render 出错也必须投递最终 Tick 清理命令"
    );
}

/// 强制终止不经过 `on_close_request`：同批普通事件仍要分发，
/// 但不能把已经不可恢复的后端交给 Host 做一次“可否决”决策。
#[test]
fn forced_close_does_not_ask_host() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(
        Rc::clone(&seen),
        Rc::clone(&commands),
        [true], // 若被错误询问，会批准并暴露 bug
    );
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::idle();
    window.forced_close = true;

    let stats = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[RawEvent::Char { c: 'x' }, RawEvent::Close],
        std::time::Duration::ZERO,
    )
    .expect("强制终止帧不应失败");

    assert!(stats.forced_close);
    assert!(!stats.close_approved);
    assert_eq!(host.close_calls, 0, "强制终止不得调用 on_close_request");
    assert_eq!(&*seen.borrow(), &["x".to_string()]);
    assert_eq!(
        &*commands.borrow(),
        &["x".to_string(), "tick-cleanup".to_string()],
        "强制终止前仍要处理同批事件命令与最终 Tick 清理命令"
    );
}

/// 操作系统会话结束是最终通知：不询问 `on_close_request`，但必须让 Host
/// 收到原因、处理同批事件命令，并执行最终 Tick 的清理命令。
#[test]
fn session_end_notifies_host_and_runs_deterministic_cleanup() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let mut host = RecordingHost::new(
        Rc::clone(&seen),
        Rc::clone(&commands),
        [true], // 若被错误询问，会批准并暴露 bug
    );
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = MockWindow::idle();
    let info = SessionEndInfo::new(true, false, false);

    let stats = frame_step(
        &mut window,
        &mut tree,
        &mut host,
        &[
            RawEvent::Char { c: 'x' },
            RawEvent::Close,
            RawEvent::SessionEnd { info },
        ],
        std::time::Duration::ZERO,
    )
    .expect("会话结束帧不应失败");

    assert!(stats.forced_close);
    assert!(!stats.close_approved);
    assert_eq!(
        host.close_calls, 0,
        "最终会话结束不得走可否决的 on_close_request"
    );
    assert_eq!(
        host.session_ends,
        vec![info],
        "Host 必须收到原始会话结束原因"
    );
    assert_eq!(&*seen.borrow(), &["x".to_string()]);
    assert_eq!(
        &*commands.borrow(),
        &["x".to_string(), "tick-cleanup".to_string()],
        "会话结束前必须处理同批命令与最终 Tick 清理命令"
    );
}

struct WaitNoneWindow;

impl WindowBackend for WaitNoneWindow {
    fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
        None
    }

    fn viewport(&self) -> (u32, u32) {
        (320, 200)
    }

    fn relayout(&mut self, _tree: &mut UiTree) {}

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }

    fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
        Ok(RenderOutcome::Skipped)
    }
}

struct PanicCleanupHost {
    attempts: Rc<Cell<u32>>,
}

impl Host for PanicCleanupHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _command: Command) -> bool {
        self.attempts.set(self.attempts.get() + 1);
        panic!("cleanup command panic");
    }
}

#[test]
fn termination_cleanup_panic_is_not_replayed_by_panic_boundary() {
    let attempts = Rc::new(Cell::new(0));
    let mut tree = make_tree_with_cleanup_tick();
    let mut window = WaitNoneWindow;
    let mut host = PanicCleanupHost {
        attempts: Rc::clone(&attempts),
    };

    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = run_loop(&mut window, &mut tree, &mut host);
    }))
    .expect_err("清理命令 panic 必须向上传播");

    assert_eq!(
        payload.downcast_ref::<&str>().copied(),
        Some("cleanup command panic"),
        "原始清理 panic 不得被替换"
    );
    assert_eq!(
        attempts.get(),
        1,
        "最终清理只允许尝试一次，panic 边界不得重放 Tick 和清理命令"
    );
}

struct PerWindowHost {
    index: usize,
    events: Arc<Mutex<Vec<(usize, String)>>>,
    commands: Arc<Mutex<Vec<(usize, String)>>>,
}

impl Host for PerWindowHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, command: Command) -> bool {
        match command {
            Command::App { args, .. } => {
                self.commands
                    .lock()
                    .unwrap()
                    .push((self.index, args.as_str().unwrap_or("").to_string()));
                true
            }
            Command::Node { .. } => false,
        }
    }

    fn event(&mut self, _tree: &mut UiTree, event: &UiEvent) -> EventResult {
        if let UiEvent::Text(text) = event {
            self.events.lock().unwrap().push((self.index, text.clone()));
        }
        EventResult::Ignored
    }
}

struct SessionRuntime {
    runs: usize,
}

impl PlatformRuntime for SessionRuntime {
    fn run(
        &mut self,
        mut host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        _options: Options,
    ) -> Result<(), String> {
        let index = self.runs;
        self.runs += 1;
        let events = match index {
            0 => vec![RawEvent::Char { c: '0' }, RawEvent::Close],
            1 => vec![RawEvent::Char { c: '1' }, RawEvent::Close],
            other => return Err(format!("unexpected session {other}")),
        };
        let mut tree = build();
        let mut window = MockWindow::idle();
        let stats = frame_step(
            &mut window,
            &mut tree,
            host.as_mut(),
            &events,
            std::time::Duration::ZERO,
        )?;
        if !stats.close_approved {
            return Err(format!("窗口 {index} 的关闭请求未被批准"));
        }
        Ok(())
    }
}

#[test]
fn run_many_keeps_window_event_and_command_streams_isolated() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let commands = Arc::new(Mutex::new(Vec::new()));
    let factory_order = Arc::new(Mutex::new(Vec::new()));

    let make_events = Arc::clone(&events);
    let make_commands = Arc::clone(&commands);
    let make_order = Arc::clone(&factory_order);
    let make: WindowFactory = Box::new(move |index| {
        make_order.lock().unwrap().push(index);
        (
            Box::new(PerWindowHost {
                index,
                events: Arc::clone(&make_events),
                commands: Arc::clone(&make_commands),
            }) as Box<dyn Host>,
            make_tree(),
        )
    });

    let mut runtime = SessionRuntime { runs: 0 };
    runtime
        .run_many(vec![Options::default(), Options::default()], make)
        .expect("关闭一个窗口不得中止同批其他窗口");

    assert_eq!(*factory_order.lock().unwrap(), vec![0, 1]);
    assert_eq!(
        &*events.lock().unwrap(),
        &[(0, "0".to_string()), (1, "1".to_string())],
        "每个窗口只能看到自己的事件"
    );
    assert_eq!(
        &*commands.lock().unwrap(),
        &[(0, "0".to_string()), (1, "1".to_string())],
        "命令必须按产生它的窗口投递，不能被窗口顺序串流"
    );
}
