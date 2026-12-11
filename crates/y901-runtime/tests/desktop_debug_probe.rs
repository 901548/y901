#![cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
//! 原生桌面诊断 probe 的运行时验收。
//!
//! 这些用例不创建真实窗口，而是让 `run_loop_with_debug` 驱动一个假后端：
//! - 默认不采样 RenderStats，也不把 probe 变成常驻第二棵树；
//! - 请求快照后才在帧边界读取一次 `UiTree`；
//! - 统计开关按窗口生效，打开/关闭都由后端可观测；
//! - attach / reentrant / detach / duplicate window / error unwind 的状态机；
//! - 敏感语义值、文本、动作参数与命令名不会进入快照。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use y901_runtime::debug::{DebugError, DebugNodeOrigin, DebugProbe, DebugQueryError};
use y901_runtime::diagnostic::{bundle_from_snapshot_json, DiagnosticMeta};
use y901_runtime::render_stats::{self, BackendKind, RenderStats, StageId};
use y901_runtime::runtime::{run_loop, run_loop_with_debug};
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{Host, Options, RawEvent, Waker};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Json, Pos, Rect, RenderCtx, Semantics, Size,
    TextMetrics, TextStyle, UiEvent, UiTree, Widget,
};

const TEXT_SECRET: &str = "TEXT_SECRET_DESKTOP_PROBE";
const COMPOSE_SECRET: &str = "COMPOSE_SECRET_DESKTOP_PROBE";
const ACTION_SECRET: &str = "ACTION_SECRET_DESKTOP_PROBE";
const COMMAND_SECRET: &str = "COMMAND_SECRET_DESKTOP_PROBE";
const SEMANTIC_SECRET: &str = "SEMANTIC_SECRET_DESKTOP_PROBE";
const QUERY_SECRET: &str = "QUERY_SECRET_DESKTOP_PROBE";

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "等待超时：{label}（{}ms）",
            timeout.as_millis()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn obj<'a>(json: &'a Json, key: &str) -> &'a Json {
    json.get(key)
        .unwrap_or_else(|| panic!("缺少对象字段 {key}: {}", json.dump()))
}

fn number(json: &Json, key: &str) -> f64 {
    json.get(key)
        .and_then(Json::as_f64)
        .unwrap_or_else(|| panic!("缺少数字字段 {key}: {}", json.dump()))
}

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

struct NullCtx;

impl TextMetrics for NullCtx {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        Mono.measure_text(text, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        Mono.line_height(style)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for NullCtx {
    fn size(&self) -> Size {
        Size::new(320.0, 200.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, _text: &str, _style: &TextStyle) -> f32 {
        0.0
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

struct TestWidget {
    rect: Rect,
    sensitive: bool,
}

impl TestWidget {
    fn new(sensitive: bool) -> Self {
        Self {
            rect: Rect::ZERO,
            sensitive,
        }
    }
}

impl Widget for TestWidget {
    fn id(&self) -> &str {
        "root"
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
        constraints.constrain(Size::new(200.0, 60.0))
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &[]
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Action { name, args } if name == "privacy_probe" => {
                ctx.emit_app(COMMAND_SECRET, args.clone());
                EventResult::Handled
            }
            UiEvent::Action { .. }
            | UiEvent::Text(_)
            | UiEvent::Compose(_)
            | UiEvent::Key { .. } => EventResult::Handled,
            _ => EventResult::Ignored,
        }
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(10, 20, 30));
    }

    fn semantics(&self) -> Semantics {
        let mut semantics = Semantics::default();
        semantics.label = "probe-root".to_string();
        if self.sensitive {
            semantics.value = SEMANTIC_SECRET.to_string();
            semantics.description = SEMANTIC_SECRET.to_string();
            semantics.sensitive = true;
        }
        semantics
    }
}

fn make_tree(sensitive: bool) -> UiTree {
    let mut tree = UiTree::new(Box::new(TestWidget::new(sensitive)));
    tree.layout(Size::new(320.0, 200.0), &Mono);
    tree
}

fn backend_stats() -> RenderStats {
    let mut stats = RenderStats::new(1, BackendKind::Soft);
    stats
        .stages
        .set(StageId::CpuRaster, Duration::from_micros(5));
    stats
        .stages
        .set(StageId::PresentBlocking, Duration::from_micros(7));
    stats
}

#[derive(Default)]
struct FakeShared {
    first_wait_seen: AtomicBool,
    exit: AtomicBool,
    hold_wait: AtomicBool,
    wait_calls: AtomicUsize,
    render_calls: AtomicUsize,
    backend_reports: AtomicUsize,
    take_stats_calls: AtomicUsize,
    forced_calls: Mutex<Vec<bool>>,
}

impl FakeShared {
    fn forced_calls(&self) -> Vec<bool> {
        self.forced_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn last_forced(&self) -> Option<bool> {
        self.forced_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .copied()
    }
}

struct DropExit(Arc<FakeShared>);

impl Drop for DropExit {
    fn drop(&mut self) {
        self.0.exit.store(true, Ordering::SeqCst);
        self.0.hold_wait.store(false, Ordering::SeqCst);
    }
}

struct FakeWindow {
    shared: Arc<FakeShared>,
    return_stats: bool,
    fail_render: bool,
}

impl FakeWindow {
    fn new(shared: Arc<FakeShared>, return_stats: bool) -> Self {
        Self {
            shared,
            return_stats,
            fail_render: false,
        }
    }

    fn failing(shared: Arc<FakeShared>) -> Self {
        Self {
            shared,
            return_stats: false,
            fail_render: true,
        }
    }
}

impl WindowBackend for FakeWindow {
    fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
        self.shared.wait_calls.fetch_add(1, Ordering::SeqCst);
        self.shared.first_wait_seen.store(true, Ordering::SeqCst);

        while self.shared.hold_wait.load(Ordering::SeqCst)
            && !self.shared.exit.load(Ordering::SeqCst)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.shared.exit.load(Ordering::SeqCst) {
            return None;
        }

        // 给后台 snapshot 线程一个确定的窗口去登记请求；也避免测试空转。
        std::thread::sleep(Duration::from_millis(2));
        Some(Vec::new())
    }

    fn viewport(&self) -> (u32, u32) {
        (320, 200)
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(Size::new(320.0, 200.0), &Mono);
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        self.shared.render_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_render {
            return Err("fake render failure".to_string());
        }
        if tree.dirty().is_empty() {
            return Ok(RenderOutcome::Skipped);
        }
        tree.render(&mut NullCtx);
        Ok(RenderOutcome::Presented)
    }

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }

    fn render_stats_backend(&self) -> Option<BackendKind> {
        self.shared.backend_reports.fetch_add(1, Ordering::SeqCst);
        Some(BackendKind::Soft)
    }

    fn set_forced_render_stats(&mut self, enabled: bool) -> bool {
        self.shared
            .forced_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(enabled);
        true
    }

    fn take_render_stats(&mut self) -> Option<RenderStats> {
        self.shared.take_stats_calls.fetch_add(1, Ordering::SeqCst);
        self.return_stats.then(backend_stats)
    }
}

/// 只用于验证 debug 请求登记真的会打断平台空闲等待。
///
/// `wait_events` 故意忽略传入的 `wait_ms` 并阻塞在一个很长的条件变量上：
/// 若 probe 没有注入 waker，80ms 的快照请求会假超时；只有 wake 生效，
/// 事件循环才会返回并发布快照。
#[derive(Default)]
struct WakeShared {
    entered: AtomicBool,
    exit: AtomicBool,
    zero_waits: AtomicUsize,
    gate: Mutex<bool>,
    gate_changed: Condvar,
}

struct WakeWindow {
    shared: Arc<WakeShared>,
}

struct WakeWaker(Arc<WakeShared>);

impl Waker for WakeWaker {
    fn wake(&self) {
        let mut gate = self
            .0
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *gate = true;
        self.0.gate_changed.notify_all();
    }
}

impl WindowBackend for WakeWindow {
    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        self.shared.entered.store(true, Ordering::SeqCst);
        if wait_ms == 0 {
            self.shared.zero_waits.fetch_add(1, Ordering::SeqCst);
            return Some(Vec::new());
        }
        let mut gate = self
            .shared
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !*gate && !self.shared.exit.load(Ordering::SeqCst) {
            let (next, _) = self
                .shared
                .gate_changed
                .wait_timeout(gate, Duration::from_secs(5))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            gate = next;
        }
        if self.shared.exit.load(Ordering::SeqCst) {
            return None;
        }
        *gate = false;
        Some(Vec::new())
    }

    fn debug_waker(&self) -> Option<Arc<dyn Waker>> {
        Some(Arc::new(WakeWaker(Arc::clone(&self.shared))))
    }

    fn viewport(&self) -> (u32, u32) {
        (320, 200)
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(Size::new(320.0, 200.0), &Mono);
    }

    fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
        Ok(RenderOutcome::Skipped)
    }

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }
}

/// attach 成功后注入 waker 时 panic；用于验证 detach guard 已经先建立。
struct PanicWakerWindow;

impl WindowBackend for PanicWakerWindow {
    fn wait_events(&mut self, _wait_ms: u32) -> Option<Vec<RawEvent>> {
        Some(Vec::new())
    }

    fn debug_waker(&self) -> Option<Arc<dyn Waker>> {
        panic!("debug_waker panic");
    }

    fn viewport(&self) -> (u32, u32) {
        (320, 200)
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        tree.layout(Size::new(320.0, 200.0), &Mono);
    }

    fn render(&mut self, _tree: &mut UiTree) -> Result<RenderOutcome, String> {
        Ok(RenderOutcome::Skipped)
    }

    fn set_theme(&mut self, _theme: y901_ui::theme::Theme) -> Result<(), String> {
        Ok(())
    }
}

struct QuietHost;

impl Host for QuietHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _command: y901_ui::Command) -> bool {
        false
    }
}

struct ReentrantHost {
    probe: DebugProbe,
    result: Arc<Mutex<Option<DebugError>>>,
}

impl Host for ReentrantHost {
    fn idle(&mut self, _tree: &mut UiTree) {
        let mut result = self
            .result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if result.is_none() {
            let observed = self
                .probe
                .snapshot(Duration::from_millis(1))
                .expect_err("UI 线程同步等待必须被拒绝");
            *result = Some(observed);
        }
    }

    fn command(&mut self, _tree: &mut UiTree, _command: y901_ui::Command) -> bool {
        false
    }
}

struct PrivacyHost {
    dispatched: Arc<AtomicBool>,
    sent: bool,
}

impl Host for PrivacyHost {
    fn idle(&mut self, tree: &mut UiTree) {
        if self.sent {
            return;
        }
        self.sent = true;
        let _ = tree.dispatch_to("root", &UiEvent::Text(TEXT_SECRET.to_string()));
        let _ = tree.dispatch_to("root", &UiEvent::Compose(COMPOSE_SECRET.to_string()));
        let _ = tree.dispatch_to(
            "root",
            &UiEvent::Action {
                name: "privacy_probe".to_string(),
                args: Json::obj().set("token", ACTION_SECRET),
            },
        );
        self.dispatched.store(true, Ordering::SeqCst);
    }

    fn command(&mut self, _tree: &mut UiTree, _command: y901_ui::Command) -> bool {
        false
    }
}

struct QueryNode {
    id: String,
    rect: Rect,
    kids: Vec<Box<dyn Widget>>,
    sensitive: bool,
    value: String,
}

impl QueryNode {
    fn new(id: &str, kids: Vec<Box<dyn Widget>>) -> Self {
        Self {
            id: id.to_string(),
            rect: Rect::ZERO,
            kids,
            sensitive: false,
            value: String::new(),
        }
    }

    fn secret(mut self, value: &str) -> Self {
        self.sensitive = true;
        self.value = value.to_string();
        self
    }
}

impl Widget for QueryNode {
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
        constraints.constrain(Size::new(160.0, 80.0))
    }

    fn arrange(&mut self, rect: Rect, metrics: &dyn TextMetrics, cache: &mut LayoutCache) {
        self.rect = rect;
        for (index, child) in self.kids.iter_mut().enumerate() {
            child.arrange(
                Rect::new(
                    rect.x + 8.0,
                    rect.y + 8.0 + index as f32 * 24.0,
                    rect.w.max(1.0) - 16.0,
                    20.0,
                ),
                metrics,
                cache,
            );
        }
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn children(&self) -> &[Box<dyn Widget>] {
        &self.kids
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Box<dyn Widget>>> {
        Some(&mut self.kids)
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        if matches!(event, UiEvent::Focus(true)) {
            ctx.set_ime_candidate(Pos::new(23.0, 31.0));
        }
        EventResult::Ignored
    }

    fn render(&mut self, _ctx: &mut dyn RenderCtx) {}

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .label(self.id.clone())
            .value(self.value.clone())
            .sensitive(self.sensitive)
            .exposed(true)
    }
}

fn make_query_tree() -> UiTree {
    let sensitive = QueryNode::new("query-sensitive", Vec::new()).secret(QUERY_SECRET);
    let root = QueryNode::new("query-root", vec![Box::new(sensitive)]);
    let mut tree = UiTree::new(Box::new(root));
    tree.layout(Size::new(320.0, 200.0), &Mono);
    tree
}

struct QueryHost {
    initialized: bool,
}

impl Host for QueryHost {
    fn idle(&mut self, tree: &mut UiTree) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        let popup = QueryNode::new(
            "query-popup",
            vec![Box::new(QueryNode::new("query-popup-child", Vec::new()))],
        );
        assert!(tree.open_popup(Box::new(popup), Rect::new(10.0, 10.0, 120.0, 60.0)));
        assert!(tree.set_focus(Some("query-sensitive".to_string())).is_ok());
    }

    fn command(&mut self, _tree: &mut UiTree, _command: y901_ui::Command) -> bool {
        false
    }
}

fn start_probe_loop(
    probe: DebugProbe,
    shared: Arc<FakeShared>,
    return_stats: bool,
) -> (
    std::thread::JoinHandle<Result<(), String>>,
    Arc<FakeShared>,
    Option<DropExit>,
) {
    let thread_shared = Arc::clone(&shared);
    let handle = std::thread::spawn(move || {
        let mut tree = make_tree(false);
        let mut host = QuietHost;
        let mut window = FakeWindow::new(thread_shared, return_stats);
        run_loop_with_debug(&mut window, &mut tree, &mut host, &probe)
    });
    let guard = DropExit(Arc::clone(&shared));
    (handle, shared, Some(guard))
}

#[test]
fn options_can_bind_one_debug_probe_per_window() {
    let probe = DebugProbe::new();
    let without = Options::new("without-debug", 320, 200);
    assert!(without.debug_probe_ref().is_none());

    let with = Options::new("with-debug", 320, 200).debug_probe(probe);
    assert!(with.debug_probe_ref().is_some());
}

#[test]
fn snapshots_are_pull_based_and_disabled_stats_add_no_sampling_overhead() {
    let probe = DebugProbe::new();
    let shared = Arc::new(FakeShared::default());
    let (handle, shared, _guard) = start_probe_loop(probe.clone(), Arc::clone(&shared), false);

    wait_until(
        "probe loop entered wait_events",
        Duration::from_secs(2),
        || shared.first_wait_seen.load(Ordering::SeqCst),
    );

    let first = probe
        .snapshot(Duration::from_secs(2))
        .expect("帧边界应发布第一份快照");
    assert_eq!(
        first.schema_version,
        y901_runtime::DEBUG_SNAPSHOT_SCHEMA_VERSION
    );
    assert_eq!(first.backend, Some(BackendKind::Soft));
    assert!(first.frame_id > 0);
    assert_eq!(
        obj(&first.json, "debug")
            .get("statsAvailable")
            .and_then(Json::as_bool),
        Some(false),
        "没有请求分阶段统计时不得伪造 statsAvailable"
    );

    let second = probe
        .snapshot(Duration::from_secs(2))
        .expect("第二次请求也必须等待新快照");
    assert_eq!(
        second.generation,
        first.generation + 1,
        "只有真实发布才推进 generation"
    );

    assert!(
        shared.forced_calls().is_empty(),
        "默认关闭的 probe 不得打开后端强制采样"
    );
    if !render_stats::enabled() {
        assert_eq!(
            shared.take_stats_calls.load(Ordering::SeqCst),
            0,
            "未启用统计时 runtime 不得每帧消费后端统计"
        );
    }

    shared.exit.store(true, Ordering::SeqCst);
    handle
        .join()
        .expect("probe loop thread")
        .expect("probe loop returns Ok");
    assert!(
        matches!(probe.snapshot(Duration::ZERO), Err(DebugError::Closed)),
        "guard 必须在 loop 退出时 detach"
    );
}

#[test]
fn forced_render_stats_follow_the_probe_and_are_visible_in_snapshot() {
    if render_stats::enabled() {
        // 进程级环境开关会让“关闭 probe 统计”仍是可采样状态；
        // 本用例只验证窗口级按需开关，不在污染环境下做错误断言。
        return;
    }

    let probe = DebugProbe::new();
    probe.set_frame_stats_enabled(true);
    let shared = Arc::new(FakeShared::default());
    let (handle, shared, _guard) = start_probe_loop(probe.clone(), Arc::clone(&shared), true);

    wait_until(
        "probe loop entered wait_events",
        Duration::from_secs(2),
        || shared.first_wait_seen.load(Ordering::SeqCst),
    );

    let enabled = probe
        .snapshot(Duration::from_secs(2))
        .expect("开启统计后应发布快照");
    let debug = obj(&enabled.json, "debug");
    assert_eq!(
        debug.get("statsEnabled").and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(
        debug.get("statsAvailable").and_then(Json::as_bool),
        Some(true),
        "假后端提供了合法 Soft 统计，快照必须复用而不是另造"
    );
    let profile = obj(debug, "profile");
    assert_eq!(
        profile.get("schema_version").and_then(Json::as_f64),
        Some(1.0)
    );
    assert!(
        number(profile, "samples") >= 1.0,
        "probe 统计开启后必须产生帧时分布样本：{}",
        profile.dump()
    );
    let max_frame = obj(profile, "max_frame");
    assert_eq!(
        max_frame.get("present_stage").and_then(Json::as_str),
        Some("present_blocking")
    );
    assert!(
        number(max_frame, "present_stage_us") > 0.0,
        "假后端提供了 present_blocking，profile 必须记录真实阶段名与耗时"
    );
    assert_ne!(
        enabled.json.get("renderStats"),
        Some(&Json::Null),
        "statsAvailable 为真时必须带 renderStats"
    );
    assert_eq!(shared.forced_calls(), vec![true]);
    assert!(
        shared.take_stats_calls.load(Ordering::SeqCst) > 0,
        "开启统计后必须每帧询问后端一次"
    );

    probe.set_frame_stats_enabled(false);
    wait_until("forced stats turned off", Duration::from_secs(2), || {
        shared.last_forced() == Some(false)
    });
    let disabled = probe
        .snapshot(Duration::from_secs(2))
        .expect("关闭统计后仍应能按需发布快照");
    let debug = obj(&disabled.json, "debug");
    assert_eq!(
        debug.get("statsEnabled").and_then(Json::as_bool),
        Some(false)
    );
    assert_eq!(
        debug.get("statsAvailable").and_then(Json::as_bool),
        Some(false)
    );
    assert_eq!(
        debug.get("profile"),
        Some(&Json::Null),
        "关闭 probe 统计后必须丢弃 profile，不能显示过期样本"
    );
    assert_eq!(shared.forced_calls(), vec![true, false]);
    assert_eq!(disabled.generation, enabled.generation + 1);

    shared.exit.store(true, Ordering::SeqCst);
    handle.join().expect("probe loop thread").expect("loop Ok");
}

#[test]
fn diagnostic_profile_stage_names_are_allowlisted_in_bundles() {
    const PRESENT_SECRET: &str = "PRESENT_STAGE_SECRET_INTEGRATION_901";
    const SLOWEST_SECRET: &str = "SLOWEST_STAGE_SECRET_INTEGRATION_901";

    let valid = Json::obj().set(
        "debug",
        Json::obj().set(
            "profile",
            Json::obj().set(
                "max_frame",
                Json::obj()
                    .set("present_stage", "layout")
                    .set("slowest_stage", "pixel_copy"),
            ),
        ),
    );
    let valid_bundle = bundle_from_snapshot_json(&valid, DiagnosticMeta::default());
    let valid_max_frame = obj(obj(obj(&valid_bundle, "debug"), "profile"), "max_frame");
    assert_eq!(
        valid_max_frame.get("present_stage").and_then(Json::as_str),
        Some("layout")
    );
    assert_eq!(
        valid_max_frame.get("slowest_stage").and_then(Json::as_str),
        Some("pixel_copy")
    );

    let invalid = Json::obj().set(
        "debug",
        Json::obj().set(
            "profile",
            Json::obj().set(
                "max_frame",
                Json::obj()
                    .set("present_stage", PRESENT_SECRET)
                    .set("slowest_stage", SLOWEST_SECRET),
            ),
        ),
    );
    let bundle = bundle_from_snapshot_json(&invalid, DiagnosticMeta::default());
    let max_frame = obj(obj(obj(&bundle, "debug"), "profile"), "max_frame");
    assert_eq!(max_frame.get("present_stage"), Some(&Json::Null));
    assert_eq!(max_frame.get("slowest_stage"), Some(&Json::Null));
    let dump = bundle.dump();
    assert!(
        !dump.contains(PRESENT_SECRET),
        "present stage leaked: {dump}"
    );
    assert!(
        !dump.contains(SLOWEST_SECRET),
        "slowest stage leaked: {dump}"
    );
}

#[test]
fn snapshot_from_ui_thread_is_rejected_as_reentrant() {
    let probe = DebugProbe::new();
    let result = Arc::new(Mutex::new(None));
    let shared = Arc::new(FakeShared::default());
    let thread_shared = Arc::clone(&shared);
    let thread_probe = probe.clone();
    let thread_result = Arc::clone(&result);
    let handle = std::thread::spawn(move || {
        let mut tree = make_tree(false);
        let mut host = ReentrantHost {
            probe: thread_probe.clone(),
            result: thread_result,
        };
        let mut window = FakeWindow::new(thread_shared, false);
        run_loop_with_debug(&mut window, &mut tree, &mut host, &thread_probe)
    });
    let _guard = DropExit(Arc::clone(&shared));

    wait_until(
        "UI thread attempted snapshot",
        Duration::from_secs(2),
        || {
            result
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some()
        },
    );
    assert_eq!(
        *result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        Some(DebugError::Reentrant)
    );

    shared.exit.store(true, Ordering::SeqCst);
    handle.join().expect("probe loop thread").expect("loop Ok");
}

#[test]
fn one_probe_cannot_attach_to_a_second_window() {
    let probe = DebugProbe::new();
    let first_shared = Arc::new(FakeShared::default());
    let (handle, first_shared, _guard) =
        start_probe_loop(probe.clone(), Arc::clone(&first_shared), false);
    wait_until("first window attached", Duration::from_secs(2), || {
        first_shared.first_wait_seen.load(Ordering::SeqCst)
    });

    let second_shared = Arc::new(FakeShared::default());
    let mut second_tree = make_tree(false);
    let mut second_host = QuietHost;
    let mut second_window = FakeWindow::new(Arc::clone(&second_shared), false);
    let error = run_loop_with_debug(
        &mut second_window,
        &mut second_tree,
        &mut second_host,
        &probe,
    )
    .expect_err("同一个 probe 不能绑定第二个窗口");
    assert!(
        error.contains("已绑定"),
        "重复绑定错误必须明确指出已绑定：{error}"
    );
    assert_eq!(
        second_shared.wait_calls.load(Ordering::SeqCst),
        0,
        "attach 失败时第二个窗口不得开始事件循环"
    );

    first_shared.exit.store(true, Ordering::SeqCst);
    handle.join().expect("first loop thread").expect("loop Ok");
    assert!(matches!(
        probe.snapshot(Duration::ZERO),
        Err(DebugError::Closed)
    ));
}

#[test]
fn debug_request_wakes_an_idle_backend_before_short_timeout() {
    let probe = DebugProbe::new();
    let shared = Arc::new(WakeShared::default());
    let thread_shared = Arc::clone(&shared);
    let thread_probe = probe.clone();
    let handle = std::thread::spawn(move || {
        let mut tree = make_tree(false);
        let mut host = QuietHost;
        let mut window = WakeWindow {
            shared: thread_shared,
        };
        run_loop_with_debug(&mut window, &mut tree, &mut host, &thread_probe)
    });
    wait_until("wake backend entered wait", Duration::from_secs(2), || {
        shared.entered.load(Ordering::SeqCst)
    });

    let started = Instant::now();
    let snapshot = probe
        .snapshot(Duration::from_millis(80))
        .expect("<100ms 快照请求必须被 wake 立刻唤醒，而不是等平台空闲超时");
    let elapsed = started.elapsed();
    assert_eq!(
        snapshot.schema_version,
        y901_runtime::DEBUG_SNAPSHOT_SCHEMA_VERSION
    );
    assert!(
        elapsed < Duration::from_millis(100),
        "<100ms 快照实际耗时 {elapsed:?}"
    );

    shared.exit.store(true, Ordering::SeqCst);
    let mut gate = shared
        .gate
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *gate = true;
    shared.gate_changed.notify_all();
    drop(gate);
    handle.join().expect("wake loop thread").expect("loop Ok");
}

#[test]
fn panicking_debug_waker_after_attach_still_detaches_and_wakes_waiters() {
    let probe = DebugProbe::new();
    let waiter_probe = probe.clone();
    let waiter = std::thread::spawn(move || waiter_probe.snapshot(Duration::from_secs(2)));
    wait_until(
        "snapshot request registered before attach",
        Duration::from_secs(2),
        || probe.has_pending_snapshot(),
    );

    let loop_probe = probe.clone();
    let loop_thread = std::thread::spawn(move || {
        let mut tree = make_tree(false);
        let mut host = QuietHost;
        let mut window = PanicWakerWindow;
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = run_loop_with_debug(&mut window, &mut tree, &mut host, &loop_probe);
        }));
        assert!(unwind.is_err(), "debug_waker panic 必须向调用方 unwind");
    });

    assert!(
        matches!(
            waiter.join().expect("snapshot waiter"),
            Err(DebugError::Closed)
        ),
        "waker 注入 panic 必须由已建立的 detach guard 唤醒 waiter 并关闭 probe"
    );
    loop_thread.join().expect("panic waker loop thread");
    assert!(
        matches!(probe.snapshot(Duration::ZERO), Err(DebugError::Closed)),
        "panic unwind 后 probe 不得停留在 attached"
    );
}

#[test]
fn queued_debug_reads_drain_without_idle_wait() {
    let probe = DebugProbe::new();
    // 先登记 6 个请求（超过每帧 4 个的预算），再启动事件循环。
    let waiters: Vec<_> = (0..6)
        .map(|_| {
            let waiter = probe.clone();
            std::thread::spawn(move || waiter.tree(Duration::from_millis(500)))
        })
        .collect();
    let shared = Arc::new(WakeShared::default());
    let thread_shared = Arc::clone(&shared);
    let thread_probe = probe.clone();
    let handle = std::thread::spawn(move || {
        let mut tree = make_tree(false);
        let mut host = QuietHost;
        let mut window = WakeWindow {
            shared: thread_shared,
        };
        run_loop_with_debug(&mut window, &mut tree, &mut host, &thread_probe)
    });

    for waiter in waiters {
        waiter
            .join()
            .expect("queued tree waiter")
            .expect("预算外请求必须在后续帧继续，而不是等空闲超时");
    }
    assert!(
        shared.zero_waits.load(Ordering::SeqCst) > 0,
        "有剩余 debug 请求时 wait_events 必须以 0ms 连续推进"
    );

    shared.exit.store(true, Ordering::SeqCst);
    let mut gate = shared
        .gate
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *gate = true;
    shared.gate_changed.notify_all();
    drop(gate);
    handle.join().expect("queue loop thread").expect("loop Ok");
}

#[test]
fn detach_wakes_a_blocked_snapshot_waiter() {
    let probe = DebugProbe::new();
    let shared = Arc::new(FakeShared::default());
    shared.hold_wait.store(true, Ordering::SeqCst);
    let (handle, shared, _guard) = start_probe_loop(probe.clone(), Arc::clone(&shared), false);
    wait_until("loop blocked in first wait", Duration::from_secs(2), || {
        shared.first_wait_seen.load(Ordering::SeqCst)
    });

    let waiter_started = Arc::new(AtomicBool::new(false));
    let waiter_flag = Arc::clone(&waiter_started);
    let waiter_probe = probe.clone();
    let (tx, rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        waiter_flag.store(true, Ordering::SeqCst);
        let started = Instant::now();
        let result = waiter_probe.snapshot(Duration::from_secs(5));
        tx.send((result, started.elapsed()))
            .expect("send snapshot result");
    });
    wait_until("snapshot waiter started", Duration::from_secs(2), || {
        waiter_started.load(Ordering::SeqCst)
    });
    // 直接观察 pending，而不是 sleep 猜请求是否已登记。
    wait_until(
        "snapshot request registered",
        Duration::from_secs(2),
        || probe.has_pending_snapshot(),
    );

    shared.exit.store(true, Ordering::SeqCst);
    shared.hold_wait.store(false, Ordering::SeqCst);
    let (result, elapsed) = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("detach 必须唤醒 waiter；停留在 timeout 说明 detach 没有 notify_all");
    assert!(matches!(result, Err(DebugError::Closed)));
    assert!(
        elapsed < Duration::from_secs(2),
        "detach 唤醒不应接近 5s 超时，实际 {elapsed:?}"
    );

    waiter.join().expect("snapshot waiter");
    handle.join().expect("probe loop thread").expect("loop Ok");
    assert!(matches!(
        probe.snapshot(Duration::ZERO),
        Err(DebugError::Closed)
    ));
}

#[test]
fn guard_detaches_when_the_frame_loop_returns_an_error() {
    let probe = DebugProbe::new();
    let shared = Arc::new(FakeShared::default());
    let mut tree = make_tree(false);
    let mut host = QuietHost;
    let mut window = FakeWindow::failing(Arc::clone(&shared));
    let error = run_loop_with_debug(&mut window, &mut tree, &mut host, &probe)
        .expect_err("假后端渲染错误必须向上传播");
    assert!(error.contains("fake render failure"), "{error}");
    assert!(
        matches!(probe.snapshot(Duration::ZERO), Err(DebugError::Closed)),
        "错误返回路径也必须由 drop guard detach"
    );
}

#[test]
fn snapshot_and_trace_never_leak_sensitive_payloads() {
    let probe = DebugProbe::new();
    probe.set_action_trace_enabled(true);
    let shared = Arc::new(FakeShared::default());
    let dispatched = Arc::new(AtomicBool::new(false));
    let thread_shared = Arc::clone(&shared);
    let thread_probe = probe.clone();
    let thread_dispatched = Arc::clone(&dispatched);
    let handle = std::thread::spawn(move || {
        let mut tree = make_tree(true);
        let mut host = PrivacyHost {
            dispatched: thread_dispatched,
            sent: false,
        };
        let mut window = FakeWindow::new(thread_shared, false);
        run_loop_with_debug(&mut window, &mut tree, &mut host, &thread_probe)
    });
    let _guard = DropExit(Arc::clone(&shared));

    wait_until("privacy events dispatched", Duration::from_secs(2), || {
        dispatched.load(Ordering::SeqCst)
    });
    let snapshot = probe
        .snapshot(Duration::from_secs(2))
        .expect("privacy snapshot");
    shared.exit.store(true, Ordering::SeqCst);
    handle.join().expect("probe loop thread").expect("loop Ok");

    let debug = obj(&snapshot.json, "debug");
    assert_eq!(
        debug.get("actionTraceEnabled").and_then(Json::as_bool),
        Some(true)
    );
    let tree = obj(&snapshot.json, "tree");
    let trace = obj(tree, "actionTrace");
    assert_eq!(trace.get("enabled").and_then(Json::as_bool), Some(true));
    assert!(
        number(trace, "entryCount") >= 3.0,
        "隐私断言不能建立在 trace 没记录事件的前提上：{trace:?}"
    );

    let dump = snapshot.json.dump();
    assert!(dump.contains("privacy_probe"), "证明动作本身被记录");
    for secret in [
        TEXT_SECRET,
        COMPOSE_SECRET,
        ACTION_SECRET,
        COMMAND_SECRET,
        SEMANTIC_SECRET,
    ] {
        assert!(
            !dump.contains(secret),
            "desktop-debug 快照泄漏敏感内容 {secret}: {dump}"
        );
    }
}

#[test]
fn ordinary_run_loop_has_zero_debug_sampling_cost() {
    if render_stats::enabled() {
        return;
    }
    let shared = Arc::new(FakeShared::default());
    shared.exit.store(true, Ordering::SeqCst);
    let mut tree = make_tree(false);
    let mut host = QuietHost;
    let mut window = FakeWindow::new(Arc::clone(&shared), false);
    run_loop(&mut window, &mut tree, &mut host).expect("普通 run_loop");

    assert!(
        shared.forced_calls().is_empty(),
        "没有 probe 时不得触碰按需采样开关"
    );
    assert_eq!(
        shared.take_stats_calls.load(Ordering::SeqCst),
        0,
        "没有 probe 且统计关闭时不得每帧询问后端统计"
    );
    assert_eq!(
        shared.backend_reports.load(Ordering::SeqCst),
        0,
        "没有 probe 且统计关闭时不得查询后端种类"
    );
}

#[test]
fn tree_and_query_execute_on_the_ui_thread_and_never_leak_sensitive_values() {
    let probe = DebugProbe::new();
    let shared = Arc::new(FakeShared::default());
    let thread_shared = Arc::clone(&shared);
    let thread_probe = probe.clone();
    let handle = std::thread::spawn(move || {
        let mut tree = make_query_tree();
        let mut host = QueryHost { initialized: false };
        let mut window = FakeWindow::new(thread_shared, false);
        run_loop_with_debug(&mut window, &mut tree, &mut host, &thread_probe)
    });
    let _guard = DropExit(Arc::clone(&shared));

    wait_until(
        "query probe loop entered wait_events",
        Duration::from_secs(2),
        || shared.first_wait_seen.load(Ordering::SeqCst),
    );
    let ready = probe
        .snapshot(Duration::from_secs(2))
        .expect("先拿到一帧完成后的就绪快照");
    let before = obj(&ready.json, "tree").dump();

    let full = probe.tree(Duration::from_secs(2)).expect("完整语义树");
    let dump = full.dump();
    assert!(
        !dump.contains(QUERY_SECRET),
        "完整语义树必须复用敏感值脱敏：{dump}"
    );
    assert!(dump.contains("<redacted>"), "{dump}");
    match full.get("popups") {
        Some(Json::Arr(popups)) => {
            assert_eq!(popups.len(), 1, "完整树必须包含打开 popup");
            assert_eq!(
                popups[0].get("id").and_then(Json::as_str),
                Some("query-popup")
            );
        }
        other => panic!("完整语义树缺少 popups 数组：{other:?}"),
    }

    let ordered = probe
        .query("id~=query", 3, Duration::from_secs(2))
        .expect("树查询");
    assert_eq!(
        ordered
            .iter()
            .map(|node| node.id.as_str())
            .collect::<Vec<_>>(),
        vec!["query-root", "query-sensitive", "query-popup"]
    );
    assert!(ordered[1].focused);
    assert!(ordered[1].sensitive);
    assert_eq!(ordered[1].origin, DebugNodeOrigin::Main);

    let popup_child = probe
        .query("id=query-popup-child", 1, Duration::from_secs(2))
        .expect("popup 子节点查询");
    assert_eq!(
        popup_child[0].origin,
        DebugNodeOrigin::Popup {
            id: "query-popup".to_string(),
            z_index: 0
        }
    );

    let real_value = format!("value={QUERY_SECRET}");
    assert!(
        probe
            .query(&real_value, 20, Duration::from_secs(2))
            .expect("敏感值查询")
            .is_empty(),
        "敏感节点真实 value 不得参与匹配"
    );
    let redacted = probe
        .query("value~=redacted", 20, Duration::from_secs(2))
        .expect("脱敏值查询");
    assert_eq!(redacted.len(), 1);
    assert_eq!(redacted[0].id, "query-sensitive");

    let after_snapshot = probe
        .snapshot(Duration::from_secs(2))
        .expect("查询后的对照快照");
    assert_eq!(
        before,
        obj(&after_snapshot.json, "tree").dump(),
        "查询不得改变焦点、脏区、布局、IME 候选点或 popup generation"
    );

    assert!(matches!(
        probe.query("unknown=value", 1, Duration::ZERO),
        Err(DebugQueryError::InvalidSelector(_))
    ));

    shared.exit.store(true, Ordering::SeqCst);
    handle.join().expect("probe loop thread").expect("loop Ok");
}
