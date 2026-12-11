use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use y901_ui::{
    CancelToken, Command, Constraints, EventCtx, EventResult, Flex, Json, Rect, RenderCtx,
    Semantics, Size, TextMetrics, UiEvent, UiTask, UiTree, Widget,
};

struct Probe {
    hits: Arc<AtomicUsize>,
    cancel_on_hit: Option<CancelToken>,
    rect: Rect,
}

impl Widget for Probe {
    fn id(&self) -> &str {
        "probe"
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        constraints.constrain(Size::new(40.0, 20.0))
    }

    fn arrange(
        &mut self,
        rect: Rect,
        _metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Action { name, .. } if name == "hit") {
            self.hits.fetch_add(1, Ordering::SeqCst);
            if let Some(token) = &self.cancel_on_hit {
                token.cancel();
            }
            EventResult::Handled
        } else {
            EventResult::Ignored
        }
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

fn tree_with_probe() -> (UiTree, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let root = Flex::column("root").push(Box::new(Probe {
        hits: Arc::clone(&hits),
        cancel_on_hit: None,
        rect: Rect::ZERO,
    }));
    (UiTree::new(Box::new(root)), hits)
}

fn tree_with_cancelling_probe(token: CancelToken) -> (UiTree, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let root = Flex::column("root").push(Box::new(Probe {
        hits: Arc::clone(&hits),
        cancel_on_hit: Some(token),
        rect: Rect::ZERO,
    }));
    (UiTree::new(Box::new(root)), hits)
}

#[test]
fn node_task_fires_after_accumulated_delay() {
    let (mut tree, hits) = tree_with_probe();
    tree.schedule_task(UiTask::node_after(
        Duration::from_millis(30),
        "probe",
        "hit",
        Json::Null,
    ));

    assert_eq!(tree.pending_timer_count(), 1);
    assert!(
        !tree.tick_animations(Duration::from_millis(10)),
        "未到期任务不应持续报告帧工作"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(tree.tick_animations(Duration::from_millis(20)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(tree.pending_timer_count(), 0);
}

#[test]
fn task_scheduled_inside_frame_ignores_that_frames_dt() {
    let (mut tree, hits) = tree_with_probe();
    tree.begin_frame();
    tree.schedule_task(UiTask::node_after(
        Duration::from_millis(30),
        "probe",
        "hit",
        Json::Null,
    ));

    assert!(
        !tree.tick_animations(Duration::from_millis(100)),
        "本帧等待/处理耗时不能提前扣减刚调度的任务"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert_eq!(tree.next_timer_remaining(), Some(Duration::from_millis(30)));
    assert_eq!(
        tree.next_timer_wait_after(Duration::from_millis(100)),
        Some(Duration::from_millis(30)),
        "本帧 tick 后等待值仍必须保留完整延迟"
    );

    tree.begin_frame();
    assert!(tree.tick_animations(Duration::from_millis(31)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn task_scheduled_before_frame_still_consumes_current_dt() {
    let (mut tree, hits) = tree_with_probe();
    tree.schedule_task(UiTask::node_after(
        Duration::from_millis(30),
        "probe",
        "hit",
        Json::Null,
    ));

    tree.begin_frame();
    assert!(!tree.tick_animations(Duration::from_millis(20)));
    tree.begin_frame();
    assert!(tree.tick_animations(Duration::from_millis(10)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn zero_delay_task_fires_on_zero_tick() {
    let (mut tree, hits) = tree_with_probe();
    tree.schedule_task(UiTask::node_after(
        Duration::ZERO,
        "probe",
        "hit",
        Json::Null,
    ));

    assert!(tree.tick_animations(Duration::ZERO));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn app_task_is_returned_by_drain_commands_in_schedule_order() {
    let (mut tree, _) = tree_with_probe();
    tree.schedule_task(UiTask::app_after(Duration::ZERO, "first", Json::Null));
    tree.schedule_task(UiTask::app_after(Duration::ZERO, "second", Json::Null));

    assert!(tree.tick_animations(Duration::ZERO));
    let commands = tree.drain_commands();
    assert_eq!(commands.len(), 2);
    assert!(matches!(&commands[0], Command::App { name, .. } if name == "first"));
    assert!(matches!(&commands[1], Command::App { name, .. } if name == "second"));
}

#[test]
fn cancel_timer_removes_task_without_firing() {
    let (mut tree, hits) = tree_with_probe();
    let timer = tree.schedule_task(UiTask::node_after(
        Duration::from_millis(10),
        "probe",
        "hit",
        Json::Null,
    ));

    assert!(tree.cancel_timer(&timer));
    assert!(timer.is_cancelled());
    assert!(!tree.tick_animations(Duration::from_secs(1)));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert_eq!(tree.pending_timer_count(), 0);
}

#[test]
fn shared_cancel_token_cancels_without_tree_handle() {
    let (mut tree, hits) = tree_with_probe();
    let token = y901_ui::CancelToken::new();
    let timer = tree.schedule_task(
        UiTask::node_after(Duration::from_millis(10), "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );

    assert!(tree.has_pending_timers());
    token.cancel();
    assert!(timer.is_cancelled());
    assert!(!tree.has_pending_timers());
    assert!(!tree.tick_animations(Duration::from_secs(1)));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[test]
fn cancelling_one_timer_keeps_siblings_on_the_shared_token_alive() {
    let (mut tree, hits) = tree_with_probe();
    let token = y901_ui::CancelToken::new();
    let first = tree.schedule_task(
        UiTask::node_after(Duration::from_millis(10), "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );
    tree.schedule_task(
        UiTask::node_after(Duration::from_millis(20), "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );

    assert!(tree.cancel_timer(&first));
    assert!(!token.is_cancelled(), "取消单个任务不得取消共享组");
    assert_eq!(tree.pending_timer_count(), 1);
    assert!(tree.tick_animations(Duration::from_millis(20)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!tree.has_pending_timers());
}

#[test]
fn cancelling_an_already_fired_timer_does_not_cancel_shared_siblings() {
    let (mut tree, hits) = tree_with_probe();
    let token = y901_ui::CancelToken::new();
    let first = tree.schedule_task(
        UiTask::node_after(Duration::from_millis(10), "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );
    tree.schedule_task(
        UiTask::node_after(Duration::from_millis(30), "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );

    assert!(tree.tick_animations(Duration::from_millis(10)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!tree.cancel_timer(&first));
    assert!(!token.is_cancelled());
    assert_eq!(tree.pending_timer_count(), 1);
    assert!(tree.tick_animations(Duration::from_millis(20)));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[test]
fn far_future_timer_is_deadline_driven_not_frame_work() {
    let (mut tree, _) = tree_with_probe();
    tree.schedule_task(UiTask::app_after(
        Duration::from_secs(60 * 60),
        "later",
        Json::Null,
    ));

    assert!(tree.has_pending_timers());
    assert!(!tree.tick_animations(Duration::from_millis(16)));
    let remaining = tree.next_timer_remaining().expect("timer deadline");
    assert!(remaining > Duration::from_secs(59 * 60));
}

#[test]
fn wait_after_elapsed_keeps_new_frame_task_at_full_delay() {
    let (mut tree, _) = tree_with_probe();
    tree.schedule_task(UiTask::app_after(
        Duration::from_millis(30),
        "existing",
        Json::Null,
    ));
    assert_eq!(
        tree.next_timer_wait_after(Duration::from_millis(10)),
        Some(Duration::from_millis(20))
    );

    tree.begin_frame();
    tree.schedule_task(UiTask::app_after(
        Duration::from_millis(25),
        "new",
        Json::Null,
    ));
    assert_eq!(
        tree.next_timer_wait_after(Duration::from_millis(10)),
        Some(Duration::from_millis(20)),
        "已有任务扣已流逝时间，新任务保留完整 delay，取更早者"
    );

    assert!(!tree.tick_animations(Duration::from_millis(1)));
    assert_eq!(
        tree.next_timer_wait_after(Duration::ZERO),
        Some(Duration::from_millis(25)),
        "刚调度任务在下一 tick 前仍从完整 delay 开始"
    );
}

#[test]
fn wait_after_end_frame_deducts_only_time_after_scheduling() {
    let (mut tree, _) = tree_with_probe();
    tree.begin_frame();
    tree.schedule_task(UiTask::app_after(
        Duration::from_secs(10),
        "later",
        Json::Null,
    ));
    assert_eq!(
        tree.next_timer_wait_after(Duration::from_secs(1)),
        Some(Duration::from_secs(10)),
        "帧内调用仍保守返回完整 delay"
    );

    tree.end_frame();
    assert_eq!(
        tree.next_timer_wait_after(Duration::ZERO),
        Some(Duration::from_secs(10)),
        "尚未流逝时间时不能提前扣减"
    );
    let after_one_second = tree
        .next_timer_wait_after(Duration::from_secs(1))
        .expect("timer deadline");
    assert!(
        after_one_second <= Duration::from_millis(9_100)
            && after_one_second >= Duration::from_millis(8_900),
        "帧结束后必须扣除调度之后已经过的约 1s，实际为 {after_one_second:?}"
    );
    assert_eq!(
        tree.next_timer_wait_after(Duration::from_secs(1)),
        Some(after_one_second),
        "重复查询不得再次扣减 elapsed"
    );

    let after_two_seconds = tree
        .next_timer_wait_after(Duration::from_secs(2))
        .expect("timer deadline");
    assert!(
        after_two_seconds <= Duration::from_millis(8_100)
            && after_two_seconds >= Duration::from_millis(7_900),
        "elapsed 应相对调度时刻一次计算，而不是累积查询次数"
    );
}

#[test]
fn missing_node_target_is_dropped_without_panic() {
    let (mut tree, _) = tree_with_probe();
    tree.schedule_task(UiTask::node_after(
        Duration::ZERO,
        "missing",
        "hit",
        Json::Null,
    ));

    assert!(tree.tick_animations(Duration::ZERO));
    assert_eq!(tree.pending_timer_count(), 0);
}

#[test]
fn timer_ids_are_unique() {
    let (mut tree, _) = tree_with_probe();
    let first = tree.schedule_task(UiTask::app_after(Duration::from_secs(1), "a", Json::Null));
    let second = tree.schedule_task(UiTask::app_after(Duration::from_secs(1), "b", Json::Null));
    assert_ne!(first.id(), second.id());
}

#[test]
fn long_frame_work_before_scheduling_is_not_charged_to_the_new_task() {
    let (mut tree, hits) = tree_with_probe();
    tree.begin_frame();
    let frame_started = Instant::now();
    std::thread::sleep(Duration::from_millis(45));
    tree.schedule_task(UiTask::node_after(
        Duration::from_millis(10),
        "probe",
        "hit",
        Json::Null,
    ));
    tree.end_frame();

    // This is the real dt the next frame would receive: it includes the 45ms of
    // work that happened before the task was scheduled.
    let next_frame_dt = frame_started.elapsed();
    tree.begin_frame();
    assert!(
        !tree.tick_animations(next_frame_dt),
        "调度前耗时必须从下一帧 dt 中扣除"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    tree.end_frame();

    tree.begin_frame();
    assert!(tree.tick_animations(Duration::from_millis(10)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn shared_cancel_token_stops_later_tasks_in_the_same_due_batch() {
    let token = CancelToken::new();
    let (mut tree, hits) = tree_with_cancelling_probe(token.clone());
    tree.schedule_task(
        UiTask::node_after(Duration::ZERO, "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );
    tree.schedule_task(
        UiTask::node_after(Duration::ZERO, "probe", "hit", Json::Null)
            .with_cancel_token(token.clone()),
    );

    assert!(tree.tick_animations(Duration::ZERO));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "第一个任务派发时取消共享 token，同批第二个任务不得执行"
    );
    assert!(!tree.has_pending_timers());
}

#[test]
fn timer_ids_are_scoped_to_the_tree_that_issued_them() {
    let (mut first_tree, _) = tree_with_probe();
    let (mut second_tree, second_hits) = tree_with_probe();
    let first_timer = first_tree.schedule_task(UiTask::node_after(
        Duration::from_millis(10),
        "probe",
        "hit",
        Json::Null,
    ));
    let second_timer = second_tree.schedule_task(UiTask::node_after(
        Duration::from_millis(10),
        "probe",
        "hit",
        Json::Null,
    ));
    assert_eq!(first_timer.id(), second_timer.id());

    assert!(
        !second_tree.cancel_timer(&first_timer),
        "另一棵树签发的同号 Timer 不能取消本树任务"
    );
    assert!(!first_timer.is_cancelled());
    assert_eq!(second_tree.pending_timer_count(), 1);
    assert!(second_tree.tick_animations(Duration::from_millis(10)));
    assert_eq!(second_hits.load(Ordering::SeqCst), 1);
}

#[test]
fn end_frame_releases_the_current_frame_timer_skip() {
    let (mut tree, hits) = tree_with_probe();
    tree.begin_frame();
    tree.schedule_task(UiTask::node_after(
        Duration::from_millis(10),
        "probe",
        "hit",
        Json::Null,
    ));
    tree.end_frame();

    assert!(
        !tree.tick_animations(Duration::ZERO),
        "帧结束后再 tick 时，本帧任务必须恢复可推进状态"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(tree.tick_animations(Duration::from_millis(10)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn task_scheduled_between_frames_does_not_count_time_before_scheduling() {
    let (mut tree, hits) = tree_with_probe();
    tree.tick_animations(Duration::ZERO);
    std::thread::sleep(Duration::from_millis(30));
    tree.schedule_task(UiTask::node_after(
        Duration::from_millis(10),
        "probe",
        "hit",
        Json::Null,
    ));

    assert_eq!(
        tree.next_timer_wait_after(Duration::from_millis(30)),
        Some(Duration::from_millis(10)),
        "帧间调度不应把最后一次 tick 到调度之间的时间计入任务"
    );

    tree.begin_frame();
    assert!(
        !tree.tick_animations(Duration::from_millis(20)),
        "下一次 dt 中调度前的 30ms 不能提前触发 10ms 任务"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    tree.end_frame();

    tree.begin_frame();
    assert!(tree.tick_animations(Duration::from_millis(10)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}
