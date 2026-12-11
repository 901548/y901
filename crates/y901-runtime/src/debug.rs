//! 原生桌面开发者诊断入口。
//!
//! 这个模块只提供**进程内**控制面：
//! - 统计采样与 UI action trace 的按需开关；
//! - 在 UI 线程的帧边界生成一份统一诊断摘要；
//! - 通过 generation 等待下一次真实采集，而不是读取上一轮残留；
//! - 按需生成一次完整语义树快照或最小节点引用查询结果。
//!
//! 它不持有、复制或跨线程传递 `UiTree`。完整语义树只在 UI 线程序列化一次，
//! 查询复用 [`y901_ui::UiTree::debug_query_nodes`]，结果被等待线程取走后立即移除。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use y901_ui::{Json, Query};

use crate::render_stats::BackendKind;

pub use y901_ui::tree::{DebugNodeOrigin, DebugNodeRef};

/// 诊断包接收器。
///
/// runtime 只把已经过 [`crate::diagnostic::bundle_json`] allowlist 重建的 JSON
/// 交给它；不会传原始 `UiTree`、控件文本、IME/剪贴板内容或文件路径。
///
/// 回调在 UI 线程的帧边界执行，必须短小、非阻塞。需要写文件或上报网络的
/// 调用方应先入队，再由自己的后台线程处理。
pub type DiagnosticSink = Arc<dyn Fn(Json) + Send + Sync + 'static>;

/// 一次统一诊断快照。
///
/// `json` 是诊断 schema，包含 `tree` 摘要、最近完成帧元数据与可选
/// `RenderStats`。schema 不属于业务稳定 API；`generation` 只用于调试协议去重。
#[derive(Clone, Debug)]
pub struct DebugSnapshot {
    /// 快照 schema 版本。
    pub schema_version: u16,
    /// 本 probe 的单调快照序号。
    pub generation: u64,
    /// 生成快照时最近完成帧的 runtime 序号。
    pub frame_id: u64,
    /// 后端种类；未接入统计的后端为 `None`。
    pub backend: Option<BackendKind>,
    /// 统一诊断 JSON。
    pub json: Json,
}

/// 桌面诊断 probe 的错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugError {
    /// 该 probe 已被另一个 runtime 窗口绑定。
    AlreadyAttached,
    /// 当前调用发生在 UI 线程；同步等待会阻塞唯一能产出快照的帧循环。
    Reentrant,
    /// `timeout` 超出当前进程 `Instant` 能表示的范围。
    InvalidTimeout,
    /// 在超时前没有完成一次新快照。
    Timeout,
    /// runtime 已退出或 probe 已 detach。
    Closed,
}

impl std::fmt::Display for DebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DebugError::AlreadyAttached => f.write_str("debug probe 已绑定另一个窗口"),
            DebugError::Reentrant => f.write_str("不能在 UI 线程同步等待 debug 请求"),
            DebugError::InvalidTimeout => f.write_str("debug timeout 超出可表示范围"),
            DebugError::Timeout => f.write_str("debug 请求超时"),
            DebugError::Closed => f.write_str("debug probe 已关闭"),
        }
    }
}

impl std::error::Error for DebugError {}

/// 调试查询失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugQueryError {
    /// 选择器语法错误；错误文本来自 [`y901_ui::Query::parse`]。
    InvalidSelector(String),
    /// probe 生命周期或超时错误。
    Probe(DebugError),
}

impl std::fmt::Display for DebugQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DebugQueryError::InvalidSelector(error) => write!(f, "查询选择器无效：{error}"),
            DebugQueryError::Probe(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DebugQueryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DebugQueryError::InvalidSelector(_) => None,
            DebugQueryError::Probe(error) => Some(error),
        }
    }
}

impl From<DebugError> for DebugQueryError {
    fn from(error: DebugError) -> Self {
        Self::Probe(error)
    }
}

/// 原生桌面开发者诊断句柄。
///
/// 调用方在启动前通过 [`crate::Options::debug_probe`] 把它绑定到一个窗口，
/// 然后可把 clone 交给后台监控线程。所有方法都可跨线程调用；唯一例外是
/// [`DebugProbe::snapshot`] / [`DebugProbe::tree`] / [`DebugProbe::query`]
/// 不允许在 UI 线程同步等待，否则会返回 [`DebugError::Reentrant`]。
#[derive(Clone)]
pub struct DebugProbe {
    inner: Arc<Inner>,
}

/// 单帧的调试控制状态。
///
/// 只有 runtime 的 UI 线程消费它。`clear_trace_seq` 变化表示调用方请求清空
/// UI action trace；它与“是否开启 trace”分离，避免每帧重复清空。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DebugControls {
    pub(crate) frame_stats: bool,
    pub(crate) action_trace: bool,
    pub(crate) clear_trace_seq: u64,
}

/// 一次由后台线程登记、UI 线程执行的树级只读请求。
pub(crate) enum DebugReadRequest {
    Tree(u64),
    Query {
        request: u64,
        query: Query,
        limit: usize,
    },
}

impl DebugReadRequest {
    pub(crate) fn id(&self) -> u64 {
        match self {
            DebugReadRequest::Tree(request) => *request,
            DebugReadRequest::Query { request, .. } => *request,
        }
    }
}

/// UI 线程为一次树级只读请求生成的结果。
pub(crate) enum DebugReadResult {
    Tree(Json),
    Query(Vec<DebugNodeRef>),
}

struct Inner {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    attached: bool,
    closed: bool,
    ui_thread: Option<ThreadId>,
    waker: Option<Arc<dyn crate::Waker>>,
    frame_stats: bool,
    action_trace: bool,
    clear_trace_seq: u64,
    generation: u64,
    next_request: u64,
    pending_request: Option<u64>,
    snapshot_waiters: HashSet<u64>,
    served_request: u64,
    last_snapshot: Option<DebugSnapshot>,
    next_read_request: u64,
    pending_reads: VecDeque<DebugReadRequest>,
    executing_reads: HashSet<u64>,
    cancelled_reads: HashSet<u64>,
    read_results: HashMap<u64, DebugReadResult>,
    diagnostic_sink: Option<DiagnosticSink>,
    bundle_requested: bool,
    last_bundle: Option<Json>,
}

struct DetachCleanup {
    waker: Option<Arc<dyn crate::Waker>>,
    diagnostic_sink: Option<DiagnosticSink>,
    last_bundle: Option<Json>,
}

impl DetachCleanup {
    fn release(self) {
        let Self {
            waker,
            diagnostic_sink,
            last_bundle,
        } = self;
        drop(waker);
        drop(diagnostic_sink);
        drop(last_bundle);
    }
}

impl State {
    fn new() -> Self {
        Self {
            attached: false,
            closed: false,
            ui_thread: None,
            waker: None,
            frame_stats: false,
            action_trace: false,
            clear_trace_seq: 0,
            generation: 0,
            next_request: 0,
            pending_request: None,
            snapshot_waiters: HashSet::new(),
            served_request: 0,
            last_snapshot: None,
            next_read_request: 0,
            pending_reads: VecDeque::new(),
            executing_reads: HashSet::new(),
            cancelled_reads: HashSet::new(),
            read_results: HashMap::new(),
            diagnostic_sink: None,
            bundle_requested: false,
            last_bundle: None,
        }
    }
}

/// 单个帧边界最多执行的树级只读请求数。
///
/// 后台可以并发登记任意数量的 `tree` / `query`，但不能让它们在一帧里
/// 占满 UI 线程：剩余请求保留在队列中，由下一帧继续处理。
pub(crate) const DEBUG_READS_PER_FRAME: usize = 4;

/// [`DebugProbe::mark_ui_thread`] 返回的启动期 RAII 守卫。
///
/// 守卫从“把当前线程标记为 UI 线程”开始，一直持有到窗口创建、字体/后端
/// 初始化与 `build()` 结束。若这些步骤返回错误或 panic unwind，守卫会在
/// Drop 中 detach probe 并唤醒所有后台等待者，避免 probe 停在
/// “已标记 UI 线程但永远到不了 attach”的半绑定状态。
///
/// `attach()` 成功后守卫自动失效：`Drop` 检测到 `attached == true` 时不再
/// detach，生命周期交给运行时自己的 detach guard。
#[must_use = "启动守卫必须持有到 attach；提前丢弃会 detach probe"]
pub struct DebugStartupGuard {
    probe: DebugProbe,
}

impl DebugStartupGuard {
    /// 这次启动绑定保护的 probe。
    pub fn probe(&self) -> &DebugProbe {
        &self.probe
    }
}

impl Drop for DebugStartupGuard {
    fn drop(&mut self) {
        self.probe.detach_if_unattached();
    }
}

impl std::fmt::Debug for DebugStartupGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DebugStartupGuard(<opaque>)")
    }
}

impl DebugProbe {
    /// 创建一个未绑定窗口的诊断 probe。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::new()),
                changed: Condvar::new(),
            }),
        }
    }

    /// 开启或关闭分阶段 `RenderStats` 采样。
    ///
    /// 设置从下一次被 UI 线程观测到后生效。后端没有强制采样能力时，
    /// 快照会显示 `statsEnabled=true`、`statsAvailable=false`。
    pub fn set_frame_stats_enabled(&self, on: bool) {
        let mut state = self.lock();
        if !state.closed {
            state.frame_stats = on;
        }
    }

    /// 开启或关闭 `UiTree` 的 UI action/event trace。
    ///
    /// trace 关闭时释放内部环形缓冲；开启后只记录脱敏元数据。
    pub fn set_action_trace_enabled(&self, on: bool) {
        let mut state = self.lock();
        if !state.closed {
            state.action_trace = on;
        }
    }

    /// 请求清空 UI action/event trace，但不改变“是否继续采样”的开关。
    pub fn clear_action_trace(&self) {
        let mut state = self.lock();
        if !state.closed {
            state.clear_trace_seq = state.clear_trace_seq.wrapping_add(1);
        }
    }

    /// 设置或清除诊断包接收器。
    ///
    /// 接收器保存的是脱敏后的 `Json`，由 Inspector 的导出快捷键或
    /// [`DebugProbe::request_diagnostic_bundle`] 触发。传 `None` 可取消；
    /// probe detach 时接收器会被释放。
    pub fn set_diagnostic_sink(&self, sink: Option<DiagnosticSink>) {
        let old = {
            let mut state = self.lock();
            if state.closed {
                // probe 已关闭时，新 sink 也必须移到锁外析构：回调析构可能重入。
                sink
            } else {
                std::mem::replace(&mut state.diagnostic_sink, sink)
            }
        };
        drop(old);
    }

    /// 请求在一个帧边界生成并投递一份脱敏诊断包。
    ///
    /// 返回 `false` 表示 probe 已关闭。请求会唤醒空闲事件循环；同一帧的多次
    /// 请求会合并成一次。没有设置接收器时，包仍会保存在 probe 中，可用
    /// [`DebugProbe::take_diagnostic_bundle`] 取走。
    pub fn request_diagnostic_bundle(&self) -> bool {
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        state.bundle_requested = true;
        drop(state);
        self.wake_event_loop();
        true
    }

    /// 取走最近一次生成的诊断包。
    ///
    /// 语义是“取走”：第二次调用返回 `None`。没有接收器或接收器尚未被
    /// UI 线程执行时也返回 `None`；probe detach 后始终返回 `None`。
    pub fn take_diagnostic_bundle(&self) -> Option<Json> {
        self.lock().last_bundle.take()
    }

    pub(crate) fn take_diagnostic_bundle_request(&self) -> bool {
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        std::mem::take(&mut state.bundle_requested)
    }

    /// 为一次帧边界诊断包采集分配快照序号。
    ///
    /// 诊断包与 [`Self::snapshot`] 共用同一单调 generation；诊断包不经过
    /// `publish_snapshot` 的等待者合并路径，因此必须显式推进，不能固定写 0。
    pub(crate) fn next_diagnostic_generation(&self) -> u64 {
        let mut state = self.lock();
        if !state.closed {
            state.generation = state.generation.wrapping_add(1);
        }
        state.generation
    }

    pub(crate) fn publish_diagnostic_bundle(&self, bundle: Json) {
        let sink = {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            state.last_bundle = Some(bundle.clone());
            state.diagnostic_sink.clone()
        };
        // 回调必须在锁外执行：接收器可能反过来调用 probe，持锁会死锁。
        if let Some(sink) = sink {
            sink(bundle);
        }
    }

    /// 请求并等待一份**新的**统一诊断快照。
    ///
    /// 多个并发调用会被合并到同一次帧末采集；每个调用都按自己的请求序号等待。
    /// `timeout` 只限制等待时间，不修改 UI 状态。不能从 UI 线程调用，否则
    /// 会返回 [`DebugError::Reentrant`]。
    pub fn snapshot(&self, timeout: Duration) -> Result<DebugSnapshot, DebugError> {
        let current_thread = std::thread::current().id();
        let mut state = self.lock();
        if state.ui_thread == Some(current_thread) {
            return Err(DebugError::Reentrant);
        }
        if state.closed {
            return Err(DebugError::Closed);
        }
        let deadline = Self::deadline(timeout)?;

        let request = state.next_request.wrapping_add(1);
        state.next_request = request;
        state.snapshot_waiters.insert(request);
        state.pending_request = Some(
            state
                .pending_request
                .map_or(request, |pending| pending.max(request)),
        );
        drop(state);
        self.wake_event_loop();

        loop {
            let mut state = self.lock();
            if state.closed {
                return Err(DebugError::Closed);
            }
            if state.served_request >= request {
                if let Some(snapshot) = state.last_snapshot.clone() {
                    state.snapshot_waiters.remove(&request);
                    return Ok(snapshot);
                }
            }

            let now = Instant::now();
            if now >= deadline {
                Self::cancel_snapshot_locked(&mut state, request);
                return Err(DebugError::Timeout);
            }
            let wait = deadline.saturating_duration_since(now);
            let (next, result) = self
                .inner
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            if result.timed_out() {
                if state.closed {
                    return Err(DebugError::Closed);
                }
                if state.served_request >= request {
                    if let Some(snapshot) = state.last_snapshot.clone() {
                        state.snapshot_waiters.remove(&request);
                        return Ok(snapshot);
                    }
                }
                Self::cancel_snapshot_locked(&mut state, request);
                return Err(DebugError::Timeout);
            }
        }
    }

    /// 请求一份**新的一次性完整语义树**。
    ///
    /// UI 线程在帧边界调用 [`y901_ui::UiTree::snapshot_json`]，其中包含主树与
    /// 所有打开 popup，并复用既有敏感字段脱敏。结果由调用方取走后立即移除，
    /// 不会在 probe 内形成常驻树缓存。
    pub fn tree(&self, timeout: Duration) -> Result<Json, DebugError> {
        self.ensure_can_block()?;
        let deadline = Self::deadline(timeout)?;
        let request = self.register_read(DebugReadRequest::Tree)?;
        match self.wait_for_read(request, deadline)? {
            DebugReadResult::Tree(json) => Ok(json),
            DebugReadResult::Query(_) => unreachable!("tree 请求返回了查询结果"),
        }
    }

    /// 按现有 [`y901_ui::Query`] 语法查询完整语义树。
    ///
    /// 遍历顺序固定为主树前序，然后按打开 popup 的 z-order 从底到顶。
    /// 返回节点只含 id/role/rect/focused/sensitive/origin；label、value、
    /// description、state、props 不进入结果。敏感节点的 value 在匹配前被替换为
    /// `<redacted>`，因此查询命中与否不会泄漏真实值。
    ///
    /// `limit` 是调用方硬上限；选择器内 `limit=N` 进一步收紧时取较小值。
    /// 两者最终都不超过 [`y901_ui::tree::DEBUG_QUERY_MAX_LIMIT`]。
    /// `limit == 0` 在**选择器解析成功**后直接返回空结果（不登记 UI 请求）；
    /// 无效选择器仍报 [`DebugQueryError::InvalidSelector`]，已关闭的 probe
    /// 仍报 [`DebugError::Closed`]。遍历成本另受
    /// [`y901_ui::tree::DEBUG_QUERY_MAX_VISITED`] 约束。
    pub fn query(
        &self,
        selector: &str,
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<DebugNodeRef>, DebugQueryError> {
        let query = Query::parse(selector).map_err(DebugQueryError::InvalidSelector)?;
        let limit = query
            .limit
            .map_or(limit, |query_limit| query_limit.min(limit))
            .min(y901_ui::tree::DEBUG_QUERY_MAX_LIMIT);
        if limit == 0 {
            if self.lock().closed {
                return Err(DebugQueryError::Probe(DebugError::Closed));
            }
            return Ok(Vec::new());
        }
        self.ensure_can_block().map_err(DebugQueryError::Probe)?;
        let deadline = Self::deadline(timeout).map_err(DebugQueryError::Probe)?;
        let request = self
            .register_read(|request| DebugReadRequest::Query {
                request,
                query,
                limit,
            })
            .map_err(DebugQueryError::Probe)?;
        match self.wait_for_read(request, deadline)? {
            DebugReadResult::Query(nodes) => Ok(nodes),
            DebugReadResult::Tree(_) => unreachable!("query 请求返回了树快照"),
        }
    }

    fn register_read(&self, make: impl FnOnce(u64) -> DebugReadRequest) -> Result<u64, DebugError> {
        let current_thread = std::thread::current().id();
        let mut state = self.lock();
        if state.ui_thread == Some(current_thread) {
            return Err(DebugError::Reentrant);
        }
        if state.closed {
            return Err(DebugError::Closed);
        }
        let request = state.next_read_request.wrapping_add(1);
        state.next_read_request = request;
        state.pending_reads.push_back(make(request));
        drop(state);
        self.wake_event_loop();
        Ok(request)
    }

    fn wait_for_read(
        &self,
        request: u64,
        deadline: Instant,
    ) -> Result<DebugReadResult, DebugError> {
        loop {
            let mut state = self.lock();
            if state.closed {
                return Err(DebugError::Closed);
            }
            if let Some(result) = Self::take_read_result_locked(&mut state, request) {
                return Ok(result);
            }

            let now = Instant::now();
            if now >= deadline {
                Self::cancel_read_locked(&mut state, request);
                return Err(DebugError::Timeout);
            }
            let wait = deadline.saturating_duration_since(now);
            let (next, result) = self
                .inner
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            if result.timed_out() {
                if state.closed {
                    return Err(DebugError::Closed);
                }
                if let Some(result) = Self::take_read_result_locked(&mut state, request) {
                    return Ok(result);
                }
                Self::cancel_read_locked(&mut state, request);
                return Err(DebugError::Timeout);
            }
        }
    }

    fn take_read_result_locked(state: &mut State, request: u64) -> Option<DebugReadResult> {
        let result = state.read_results.remove(&request)?;
        state.executing_reads.remove(&request);
        state.cancelled_reads.remove(&request);
        Some(result)
    }

    fn cancel_read_locked(state: &mut State, request: u64) {
        if let Some(index) = state
            .pending_reads
            .iter()
            .position(|pending| pending.id() == request)
        {
            state.pending_reads.remove(index);
        } else if state.executing_reads.remove(&request) {
            state.cancelled_reads.insert(request);
        }
    }

    fn cancel_snapshot_locked(state: &mut State, request: u64) {
        state.snapshot_waiters.remove(&request);
        state.pending_request = state.snapshot_waiters.iter().copied().max();
    }

    fn deadline(timeout: Duration) -> Result<Instant, DebugError> {
        Instant::now()
            .checked_add(timeout)
            .ok_or(DebugError::InvalidTimeout)
    }

    fn ensure_can_block(&self) -> Result<(), DebugError> {
        let current_thread = std::thread::current().id();
        let state = self.lock();
        if state.ui_thread == Some(current_thread) {
            return Err(DebugError::Reentrant);
        }
        if state.closed {
            return Err(DebugError::Closed);
        }
        Ok(())
    }

    /// 注入平台事件循环的跨线程唤醒器。
    ///
    /// 运行时在 `attach()` 成功后调用；测试替身也可以直接注入。
    /// `snapshot` / `tree` / `query` 登记请求后会在**释放内部锁之后**调用它，
    /// 因此唤醒回调可以安全地重入 probe，不会死锁。
    pub fn set_waker(&self, waker: Arc<dyn crate::Waker>) {
        let (old, pending) = {
            let mut state = self.lock();
            if state.closed {
                (Some(waker), false)
            } else {
                let pending = state.pending_request.is_some()
                    || !state.pending_reads.is_empty()
                    || state.bundle_requested;
                (state.waker.replace(waker), pending)
            }
        };
        // 旧 Arc 必须在锁外 drop：自定义 waker 的析构可能重入 probe。
        drop(old);
        if pending {
            // 注入 waker 之前可能已经登记了请求（例如 attach 前的后台 waiter），
            // 换上新 waker 后必须主动补一次唤醒，避免等到空闲超时。
            self.wake_event_loop();
        }
    }

    fn wake_event_loop(&self) {
        let waker = {
            let state = self.lock();
            state.waker.clone()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 在 `build()` 之前由平台后端把当前线程标记为 UI 线程。
    ///
    /// `attach()` 发生在主循环入口，而 `build()`、窗口创建可能更早执行。
    /// 提前标记后，这些阶段里的同步查询会立即返回 [`DebugError::Reentrant`]，
    /// 而不是把唯一能服务的 UI 线程阻塞到 timeout。
    ///
    /// 返回的 [`DebugStartupGuard`] 必须一直持有到 `attach()` 成功；若窗口
    /// 创建、字体/后端初始化或 `build()` 失败/panic，守卫会 detach 并唤醒
    /// 后台等待者。`attach()` 成功后守卫自动失效。
    pub fn mark_ui_thread(&self) -> Result<DebugStartupGuard, DebugError> {
        let current_thread = std::thread::current().id();
        let mut state = self.lock();
        if state.closed {
            return Err(DebugError::Closed);
        }
        if state.attached || state.ui_thread.is_some_and(|owner| owner != current_thread) {
            return Err(DebugError::AlreadyAttached);
        }
        state.ui_thread = Some(current_thread);
        Ok(DebugStartupGuard {
            probe: self.clone(),
        })
    }

    /// 绑定到 UI 线程。一个 probe 只允许一个窗口。
    pub(crate) fn attach(&self) -> Result<(), DebugError> {
        let mut state = self.lock();
        if state.closed {
            return Err(DebugError::Closed);
        }
        if state.attached {
            return Err(DebugError::AlreadyAttached);
        }
        if state
            .ui_thread
            .is_some_and(|owner| owner != std::thread::current().id())
        {
            return Err(DebugError::AlreadyAttached);
        }
        state.attached = true;
        state.ui_thread = Some(std::thread::current().id());
        Ok(())
    }

    /// 解除绑定、清空快照与诊断缓存并唤醒全部等待者。
    pub(crate) fn detach(&self) {
        let cleanup = {
            let mut state = self.lock();
            Self::detach_locked(&mut state)
        };
        // 锁外释放：waker / sink 的 Drop 可能反过来调用 probe。
        cleanup.release();
        self.inner.changed.notify_all();
    }

    /// 仅在尚未 attach 时 detach；用于启动期 guard 的 Drop。
    ///
    /// 若 `attach()` 已成功，guard 不得抢先关闭 probe，否则主循环刚启动
    /// 就会变成 Closed。真正的生命周期由 runtime 的 detach guard 负责。
    fn detach_if_unattached(&self) {
        let cleanup = {
            let mut state = self.lock();
            if state.closed || state.attached {
                return;
            }
            Self::detach_locked(&mut state)
        };
        cleanup.release();
        self.inner.changed.notify_all();
    }

    fn detach_locked(state: &mut State) -> DetachCleanup {
        state.attached = false;
        state.closed = true;
        state.ui_thread = None;
        state.pending_request = None;
        state.snapshot_waiters.clear();
        state.last_snapshot = None;
        state.pending_reads.clear();
        state.executing_reads.clear();
        state.cancelled_reads.clear();
        state.read_results.clear();
        state.bundle_requested = false;
        DetachCleanup {
            waker: state.waker.take(),
            diagnostic_sink: state.diagnostic_sink.take(),
            last_bundle: state.last_bundle.take(),
        }
    }

    /// 读取当前控制状态；由 UI 线程在帧边界调用。
    pub(crate) fn controls(&self) -> DebugControls {
        let state = self.lock();
        DebugControls {
            frame_stats: state.frame_stats,
            action_trace: state.action_trace,
            clear_trace_seq: state.clear_trace_seq,
        }
    }

    /// 是否有一个尚未完成的采集请求；用于避免没有请求时序列化 JSON。
    ///
    /// 也用于集成测试直接观察请求登记，而不是靠 sleep 猜测。
    pub fn has_pending_snapshot(&self) -> bool {
        self.lock().pending_request.is_some()
    }

    /// 当前待服务快照请求的上界。
    ///
    /// UI 线程必须在序列化 JSON **之前**捕获它，并把同一个值传给
    /// [`Self::publish_snapshot`]。序列化期间新登记的请求不会被这份
    /// 早于其登记时刻的样本满足，而是留到下一帧重新采集。
    pub(crate) fn pending_snapshot_request(&self) -> Option<u64> {
        self.lock().pending_request
    }

    /// 是否有快照、树或查询请求需要在本帧边界执行。
    pub(crate) fn has_pending_work(&self) -> bool {
        let state = self.lock();
        state.pending_request.is_some() || !state.pending_reads.is_empty() || state.bundle_requested
    }

    /// 取走本帧要执行的树级只读请求，并将它们标记为 in-flight。
    ///
    /// 请求在完成或取消前一直保留在 in-flight 集合中；这样等待者超时后，
    /// 迟到的结果会被丢弃而不是永久留在 probe 内。
    pub(crate) fn take_pending_reads(&self) -> Vec<DebugReadRequest> {
        let mut state = self.lock();
        let take = state.pending_reads.len().min(DEBUG_READS_PER_FRAME);
        let requests: Vec<_> = state.pending_reads.drain(..take).collect();
        for request in &requests {
            state.executing_reads.insert(request.id());
        }
        requests
    }

    /// 发布一个树级只读结果。
    ///
    /// 已取消或已 detach 的请求不会保存结果。成功发布后唤醒对应等待者；
    /// 等待者取走结果时立即从 map 删除。
    pub(crate) fn publish_read(&self, request: u64, result: DebugReadResult) {
        let mut state = self.lock();
        if state.closed {
            state.executing_reads.remove(&request);
            state.cancelled_reads.remove(&request);
            return;
        }
        let executing = state.executing_reads.remove(&request);
        let cancelled = state.cancelled_reads.remove(&request);
        if executing && !cancelled {
            state.read_results.insert(request, result);
            drop(state);
            self.inner.changed.notify_all();
        }
    }

    /// 发布帧边界生成的统一摘要，并满足所有等待中的请求。
    ///
    /// 只有存在 pending request 时才推进 generation；重复读取不会生成新摘要。
    pub(crate) fn publish_snapshot(
        &self,
        served_bound: u64,
        frame_id: u64,
        backend: Option<BackendKind>,
        json: Json,
    ) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        // 只服务“序列化开始前”已经登记的等待者；序列化期间新到的请求
        // 必须等下一帧，避免拿到早于登记时刻的旧样本。
        let Some(served) = state
            .snapshot_waiters
            .iter()
            .copied()
            .filter(|request| *request <= served_bound)
            .max()
        else {
            return;
        };
        state.snapshot_waiters.retain(|request| *request > served);
        state.pending_request = state.snapshot_waiters.iter().copied().max();
        state.generation = state.generation.wrapping_add(1);
        state.served_request = state.served_request.max(served);
        state.last_snapshot = Some(DebugSnapshot {
            schema_version: crate::DEBUG_SNAPSHOT_SCHEMA_VERSION,
            generation: state.generation,
            frame_id,
            backend,
            json,
        });
        drop(state);
        self.inner.changed.notify_all();
    }
}

impl Default for DebugProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for DebugProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DebugProbe(<opaque>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Mutex;

    #[test]
    fn diagnostic_bundle_request_is_coalesced_and_sink_receives_sanitized_json() {
        let probe = DebugProbe::new();
        let received = Arc::new(Mutex::new(Vec::new()));
        probe.set_diagnostic_sink(Some(Arc::new({
            let received = Arc::clone(&received);
            move |json| received.lock().unwrap().push(json)
        })));

        assert!(probe.request_diagnostic_bundle());
        assert!(probe.request_diagnostic_bundle());
        assert!(probe.take_diagnostic_bundle_request());
        assert!(!probe.take_diagnostic_bundle_request());
        assert!(probe.take_diagnostic_bundle().is_none());

        let json = Json::obj()
            .set("schemaVersion", crate::DEBUG_SNAPSHOT_SCHEMA_VERSION)
            .set("privacy", Json::obj().set("textIncluded", false));
        probe.publish_diagnostic_bundle(json.clone());

        assert_eq!(received.lock().unwrap().len(), 1);
        assert_eq!(
            received.lock().unwrap()[0].dump(),
            json.dump(),
            "sink must receive the exact allowlisted bundle"
        );
        assert_eq!(
            probe.take_diagnostic_bundle().map(|bundle| bundle.dump()),
            Some(json.dump())
        );
        assert!(probe.take_diagnostic_bundle().is_none());
    }

    #[test]
    fn detach_clears_diagnostic_state_and_drops_sink_outside_lock() {
        struct ReentrantDropSink {
            probe: DebugProbe,
            dropped: Arc<AtomicBool>,
        }

        impl Drop for ReentrantDropSink {
            fn drop(&mut self) {
                let _ = self.probe.take_diagnostic_bundle();
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let dropped = Arc::new(AtomicBool::new(false));
        let sink_drop = ReentrantDropSink {
            probe: probe.clone(),
            dropped: Arc::clone(&dropped),
        };
        probe.set_diagnostic_sink(Some(Arc::new(move |_| {
            std::hint::black_box(&sink_drop);
        })));
        assert!(probe.request_diagnostic_bundle());
        probe.publish_diagnostic_bundle(Json::obj().set("secret", "stale-bundle"));

        let (tx, rx) = mpsc::channel();
        let detacher = probe.clone();
        let handle = std::thread::spawn(move || {
            detacher.detach();
            tx.send(()).expect("send detach result");
        });
        rx.recv_timeout(Duration::from_secs(1))
            .expect("diagnostic sink must drop outside lock");
        handle.join().expect("detacher");

        assert!(dropped.load(Ordering::SeqCst));
        assert!(probe.take_diagnostic_bundle().is_none());
        let state = probe.lock();
        assert!(!state.bundle_requested);
        assert!(state.diagnostic_sink.is_none());
        assert!(state.last_bundle.is_none());
    }

    #[test]
    fn replacing_diagnostic_sink_drops_old_sink_outside_lock() {
        struct ReentrantDropSink {
            probe: DebugProbe,
            dropped: Arc<AtomicBool>,
        }

        impl Drop for ReentrantDropSink {
            fn drop(&mut self) {
                // 若 sink 在 state 锁内析构，这里会死锁。
                let _ = self.probe.controls();
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let probe = DebugProbe::new();
        let dropped = Arc::new(AtomicBool::new(false));
        let drop_guard = ReentrantDropSink {
            probe: probe.clone(),
            dropped: Arc::clone(&dropped),
        };
        let first: DiagnosticSink = Arc::new(move |_| {
            std::hint::black_box(&drop_guard);
        });
        probe.set_diagnostic_sink(Some(first));

        let (tx, rx) = mpsc::channel();
        let replacer = probe.clone();
        std::thread::spawn(move || {
            let replacement: DiagnosticSink = Arc::new(|_| {});
            replacer.set_diagnostic_sink(Some(replacement));
            tx.send(()).expect("send replacement result");
        });
        rx.recv_timeout(Duration::from_secs(1))
            .expect("替换诊断 sink 不得在锁内 drop");
        assert!(dropped.load(Ordering::SeqCst));

        probe.detach();
    }

    #[test]
    fn duplicate_attach_is_rejected_and_detach_is_terminal() {
        let probe = DebugProbe::new();
        assert_eq!(probe.attach(), Ok(()));
        assert_eq!(probe.attach(), Err(DebugError::AlreadyAttached));
        probe.detach();
        assert_eq!(probe.attach(), Err(DebugError::Closed));
        assert_eq!(
            probe.snapshot(Duration::ZERO).unwrap_err(),
            DebugError::Closed
        );
    }

    #[test]
    fn snapshot_timeout_does_not_publish_a_snapshot() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let waiter = probe.clone();
        let handle = std::thread::spawn(move || waiter.snapshot(Duration::from_millis(1)));
        assert_eq!(
            handle.join().expect("snapshot waiter").unwrap_err(),
            DebugError::Timeout
        );
        assert!(
            !probe.has_pending_snapshot(),
            "超时请求不能留下 pending snapshot"
        );
        assert_eq!(probe.lock().generation, 0);
        probe.publish_snapshot(1, 1, Some(BackendKind::Soft), Json::obj().set("late", true));
        assert_eq!(probe.lock().generation, 0, "没有等待者时下一帧不得发布快照");
    }

    #[test]
    fn oversized_timeout_is_rejected_without_panicking() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());

        let waiter = probe.clone();
        assert!(matches!(
            std::thread::spawn(move || waiter.snapshot(Duration::MAX))
                .join()
                .expect("snapshot waiter"),
            Err(DebugError::InvalidTimeout)
        ));

        let waiter = probe.clone();
        assert_eq!(
            std::thread::spawn(move || waiter.tree(Duration::MAX))
                .join()
                .expect("tree waiter"),
            Err(DebugError::InvalidTimeout)
        );

        let waiter = probe.clone();
        assert_eq!(
            std::thread::spawn(move || waiter.query("", 1, Duration::MAX))
                .join()
                .expect("query waiter"),
            Err(DebugQueryError::Probe(DebugError::InvalidTimeout))
        );
    }

    #[test]
    fn mark_ui_thread_rejects_pre_attach_blocking_calls_quickly() {
        let probe = DebugProbe::new();
        let guard = probe.mark_ui_thread().expect("mark ui thread");
        let started = Instant::now();
        assert_eq!(
            probe.query("", 10, Duration::from_secs(5)),
            Err(DebugQueryError::Probe(DebugError::Reentrant))
        );
        assert!(matches!(
            probe.snapshot(Duration::from_secs(5)),
            Err(DebugError::Reentrant)
        ));
        assert_eq!(
            probe.tree(Duration::from_secs(5)),
            Err(DebugError::Reentrant)
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(probe.attach().is_ok());
        assert_eq!(probe.attach(), Err(DebugError::AlreadyAttached));
        drop(guard);
        assert_ne!(
            probe.tree(Duration::ZERO),
            Err(DebugError::Closed),
            "attach 成功后启动守卫必须放权，不能关掉正在运行的 probe"
        );
        probe.detach();
    }

    #[test]
    fn zero_limit_query_returns_immediately() {
        let probe = DebugProbe::new();
        let _guard = probe.mark_ui_thread().expect("mark ui thread");
        assert_eq!(probe.query("", 0, Duration::MAX), Ok(Vec::new()));
        assert!(
            matches!(
                probe.query("not_a_key=value", 0, Duration::MAX),
                Err(DebugQueryError::InvalidSelector(_))
            ),
            "limit=0 只跳过遍历；选择器仍必须先解析"
        );
    }

    #[test]
    fn startup_guard_detaches_when_pre_attach_startup_fails() {
        let probe = DebugProbe::new();
        let guard = probe.mark_ui_thread().expect("mark ui thread");

        let waiter = probe.clone();
        let handle = std::thread::spawn(move || waiter.tree(Duration::from_secs(5)));
        let deadline = Instant::now() + Duration::from_secs(1);
        while probe.lock().pending_reads.is_empty() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(
            !probe.lock().pending_reads.is_empty(),
            "后台 waiter 必须先登记请求"
        );

        // 模拟窗口创建失败 / 字体或后端初始化失败：守卫随错误路径 Drop。
        drop(guard);

        assert_eq!(
            handle.join().expect("tree waiter"),
            Err(DebugError::Closed),
            "启动失败必须 detach 并唤醒等待者"
        );
        assert!(
            matches!(probe.snapshot(Duration::ZERO), Err(DebugError::Closed)),
            "半绑定 probe 必须在失败后进入 Closed"
        );
        let other = probe.clone();
        assert_eq!(
            std::thread::spawn(move || other.mark_ui_thread().map(|_| ()))
                .join()
                .expect("rebind attempt"),
            Err(DebugError::Closed),
            "其他线程不得看到永久半绑定状态"
        );
    }

    #[test]
    fn startup_guard_detaches_during_build_panic_unwind() {
        let probe = DebugProbe::new();
        let build_probe = probe.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = build_probe.mark_ui_thread().expect("mark ui thread");
            panic!("build panic");
        }));
        assert!(result.is_err(), "测试内必须真的 panic");
        assert!(
            matches!(probe.snapshot(Duration::ZERO), Err(DebugError::Closed)),
            "build panic unwind 必须由启动守卫 detach"
        );
    }

    struct ReentrantWaker {
        probe: DebugProbe,
        called: Arc<AtomicBool>,
    }

    impl crate::Waker for ReentrantWaker {
        fn wake(&self) {
            // 若调用方仍持有 state 锁，这里会死锁。
            let _ = self.probe.controls();
            self.called.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn wake_callback_runs_outside_probe_lock() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let called = Arc::new(AtomicBool::new(false));
        probe.set_waker(Arc::new(ReentrantWaker {
            probe: probe.clone(),
            called: Arc::clone(&called),
        }));

        let waiter = probe.clone();
        let handle = std::thread::spawn(move || waiter.tree(Duration::from_millis(5)));
        let deadline = Instant::now() + Duration::from_secs(1);
        while !called.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            called.load(Ordering::SeqCst),
            "请求登记后必须在锁外调用 wake callback"
        );
        assert_eq!(
            handle.join().expect("tree waiter"),
            Err(DebugError::Timeout)
        );
        probe.detach();
    }

    struct CountingWaker(Arc<AtomicUsize>);

    impl crate::Waker for CountingWaker {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn set_waker_wakes_already_pending_work() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let waiter = probe.clone();
        let handle = std::thread::spawn(move || waiter.snapshot(Duration::from_secs(5)));
        let deadline = Instant::now() + Duration::from_secs(1);
        while !probe.has_pending_snapshot() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(probe.has_pending_snapshot());

        let wakes = Arc::new(AtomicUsize::new(0));
        probe.set_waker(Arc::new(CountingWaker(Arc::clone(&wakes))));
        let deadline = Instant::now() + Duration::from_secs(1);
        while wakes.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(
            wakes.load(Ordering::SeqCst) > 0,
            "set_waker 必须在存在 pending work 时主动唤醒"
        );

        probe.detach();
        assert!(matches!(
            handle.join().expect("snapshot waiter"),
            Err(DebugError::Closed)
        ));
    }

    #[test]
    fn diagnostic_bundle_request_is_pending_work_and_wakes_new_waker() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        assert!(!probe.has_pending_work());

        assert!(probe.request_diagnostic_bundle());
        assert!(
            probe.has_pending_work(),
            "诊断包请求必须让事件循环立即回到帧边界"
        );

        let wakes = Arc::new(AtomicUsize::new(0));
        probe.set_waker(Arc::new(CountingWaker(Arc::clone(&wakes))));
        assert!(
            wakes.load(Ordering::SeqCst) > 0,
            "注入 waker 时已有诊断包请求也必须主动唤醒"
        );

        assert!(probe.take_diagnostic_bundle_request());
        assert!(!probe.has_pending_work());
        probe.detach();
    }

    struct ReentrantDropWaker {
        probe: DebugProbe,
        dropped: Arc<AtomicBool>,
    }

    impl crate::Waker for ReentrantDropWaker {
        fn wake(&self) {}
    }

    impl Drop for ReentrantDropWaker {
        fn drop(&mut self) {
            // 若 Arc 在 state 锁内 drop，这里会死锁。
            let _ = self.probe.controls();
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn replacing_waker_drops_old_arc_outside_lock() {
        let probe = DebugProbe::new();
        let first_dropped = Arc::new(AtomicBool::new(false));
        probe.set_waker(Arc::new(ReentrantDropWaker {
            probe: probe.clone(),
            dropped: Arc::clone(&first_dropped),
        }));

        let (tx, rx) = mpsc::channel();
        let replacer = probe.clone();
        std::thread::spawn(move || {
            replacer.set_waker(Arc::new(ReentrantDropWaker {
                probe: replacer.clone(),
                dropped: Arc::new(AtomicBool::new(false)),
            }));
            tx.send(()).expect("send replacement result");
        });
        rx.recv_timeout(Duration::from_secs(1))
            .expect("替换旧 waker 不得在锁内 drop");
        assert!(first_dropped.load(Ordering::SeqCst));

        // 清掉第二个 waker，避免 DebugProbe 与 waker 互相持有形成环。
        probe.detach();
    }

    #[test]
    fn detach_drops_waker_outside_lock() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let dropped = Arc::new(AtomicBool::new(false));
        probe.set_waker(Arc::new(ReentrantDropWaker {
            probe: probe.clone(),
            dropped: Arc::clone(&dropped),
        }));

        let (tx, rx) = mpsc::channel();
        let detacher = probe.clone();
        std::thread::spawn(move || {
            detacher.detach();
            tx.send(()).expect("send detach result");
        });
        rx.recv_timeout(Duration::from_secs(1))
            .expect("detach 不得在锁内 drop waker");
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn per_frame_read_budget_keeps_remaining_requests_queued() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let registrar = probe.clone();
        std::thread::spawn(move || {
            for _ in 0..(DEBUG_READS_PER_FRAME + 2) {
                registrar
                    .register_read(DebugReadRequest::Tree)
                    .expect("register read");
            }
        })
        .join()
        .expect("registrar");

        let first = probe.take_pending_reads();
        assert_eq!(first.len(), DEBUG_READS_PER_FRAME);
        assert!(
            probe.has_pending_work(),
            "预算外的请求必须留在队列里等待下一帧"
        );
        let second = probe.take_pending_reads();
        assert_eq!(second.len(), 2);
        assert!(!probe.has_pending_work());
        probe.detach();
    }

    #[test]
    fn invalid_selector_display_does_not_echo_secret_fragments() {
        let probe = DebugProbe::new();
        for selector in ["value~TOP_SECRET", "limit=TOP_SECRET"] {
            let error = probe
                .query(selector, 8, Duration::ZERO)
                .expect_err("必须是无效选择器");
            assert!(
                !error.to_string().contains("TOP_SECRET"),
                "Display 回显了原始输入：{error}"
            );
        }
    }

    #[test]
    fn published_snapshot_satisfies_all_earlier_requests() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let p1 = probe.clone();
        let p2 = probe.clone();
        let t1 = std::thread::spawn(move || p1.snapshot(Duration::from_secs(1)));
        let t2 = std::thread::spawn(move || p2.snapshot(Duration::from_secs(1)));

        let deadline = Instant::now() + Duration::from_secs(1);
        while probe.lock().next_request < 2 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(probe.lock().next_request, 2, "两个等待者都必须先登记请求");
        let served_bound = probe
            .pending_snapshot_request()
            .expect("两个 waiter 已登记");
        probe.publish_snapshot(
            served_bound,
            7,
            Some(BackendKind::Soft),
            Json::obj().set("ok", true),
        );

        let s1 = t1.join().expect("first snapshot waiter").expect("snapshot");
        let s2 = t2
            .join()
            .expect("second snapshot waiter")
            .expect("snapshot");
        assert_eq!(s1.generation, 1);
        assert_eq!(s2.generation, 1);
        assert_eq!(s1.frame_id, 7);
        assert_eq!(s2.frame_id, 7);
    }

    #[test]
    fn diagnostic_generation_advances_without_waiters() {
        let probe = DebugProbe::new();
        assert_eq!(probe.next_diagnostic_generation(), 1);
        assert_eq!(probe.next_diagnostic_generation(), 2);
        assert_eq!(
            probe.lock().generation,
            2,
            "诊断包采集也必须推进统一的快照序号"
        );
    }

    #[test]
    fn snapshot_registered_during_serialization_waits_for_next_frame() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());

        let first_probe = probe.clone();
        let first = std::thread::spawn(move || first_probe.snapshot(Duration::from_secs(1)));
        let deadline = Instant::now() + Duration::from_secs(1);
        while !probe.has_pending_snapshot() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        let served_bound = probe
            .pending_snapshot_request()
            .expect("第一请求必须先登记");

        // 模拟“UI 线程已经开始序列化 JSON”之后才到达的请求。
        let second_probe = probe.clone();
        let second = std::thread::spawn(move || second_probe.snapshot(Duration::from_secs(1)));
        while probe.lock().next_request <= served_bound && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(probe.lock().next_request > served_bound);

        probe.publish_snapshot(
            served_bound,
            7,
            Some(BackendKind::Soft),
            Json::obj().set("frame", 7u64),
        );
        let first = first.join().expect("first waiter").expect("snapshot");
        assert_eq!(first.frame_id, 7);
        assert_eq!(first.generation, 1);
        assert!(
            probe.has_pending_snapshot(),
            "序列化期间登记的请求不得被旧样本满足"
        );

        let next_bound = probe.pending_snapshot_request().expect("第二请求仍在等待");
        probe.publish_snapshot(
            next_bound,
            8,
            Some(BackendKind::Soft),
            Json::obj().set("frame", 8u64),
        );
        let second = second.join().expect("second waiter").expect("snapshot");
        assert_eq!(second.frame_id, 8);
        assert_eq!(second.generation, 2);
    }

    #[test]
    fn tree_timeout_cancels_the_pending_read() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let waiter = probe.clone();
        let result = std::thread::spawn(move || waiter.tree(Duration::from_millis(1)))
            .join()
            .expect("tree waiter");
        assert_eq!(result, Err(DebugError::Timeout));
        let state = probe.lock();
        assert!(state.pending_reads.is_empty());
        assert!(state.executing_reads.is_empty());
        assert!(state.read_results.is_empty());
    }

    #[test]
    fn late_read_result_after_timeout_is_discarded() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let waiter = probe.clone();
        let handle = std::thread::spawn(move || waiter.tree(Duration::from_millis(20)));

        let deadline = Instant::now() + Duration::from_secs(1);
        while probe.lock().pending_reads.is_empty() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        let requests = probe.take_pending_reads();
        assert_eq!(requests.len(), 1);
        let request = requests[0].id();

        assert_eq!(
            handle.join().expect("tree waiter"),
            Err(DebugError::Timeout)
        );
        probe.publish_read(
            request,
            DebugReadResult::Tree(Json::obj().set("late", true)),
        );

        let state = probe.lock();
        assert!(state.read_results.is_empty());
        assert!(state.executing_reads.is_empty());
        assert!(state.cancelled_reads.is_empty());
    }

    #[test]
    fn detach_wakes_a_tree_waiter() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        let waiter = probe.clone();
        let handle = std::thread::spawn(move || waiter.tree(Duration::from_secs(5)));

        let deadline = Instant::now() + Duration::from_secs(1);
        while probe.lock().pending_reads.is_empty() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        probe.detach();
        assert_eq!(handle.join().expect("tree waiter"), Err(DebugError::Closed));
    }

    #[test]
    fn query_from_ui_thread_is_reentrant() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        assert_eq!(
            probe.query("", 10, Duration::ZERO),
            Err(DebugQueryError::Probe(DebugError::Reentrant))
        );
        assert_eq!(probe.tree(Duration::ZERO), Err(DebugError::Reentrant));
    }

    #[test]
    fn invalid_selector_is_rejected_before_waiting() {
        let probe = DebugProbe::new();
        assert!(matches!(
            probe.query("not_a_key=value", 10, Duration::ZERO),
            Err(DebugQueryError::InvalidSelector(_))
        ));
    }

    #[test]
    fn tree_and_query_report_closed_after_detach() {
        let probe = DebugProbe::new();
        assert!(probe.attach().is_ok());
        probe.detach();
        assert_eq!(probe.tree(Duration::ZERO), Err(DebugError::Closed));
        assert_eq!(
            probe.query("", 10, Duration::ZERO),
            Err(DebugQueryError::Probe(DebugError::Closed))
        );
    }
}
