//! 异步任务运行时。
//!
//! 本模块提供与平台无关的 [`TaskRuntime`] / [`TaskSpawner`] / [`JoinHandle`]，
//! 用于承载应用层提交的 `std::future::Future` 任务。它不依赖外部异步运行时，
//! 也不认识 [`UiTree`](y901_ui::UiTree) 或任何控件类型。
//!
//! # 两种执行模式
//!
//! - **后台工作线程**（原生平台默认）：[`TaskRuntime::new`] 惰性启动少量工作线程，
//!   任务在线程池中轮询。任务必须满足 `Send + 'static`，结果也必须 `Send`。
//! - **协作模式**（`wasm32` 默认，或显式 [`TaskRuntime::with_workers`]`(0)`）：
//!   任务只进入就绪队列，由宿主在 UI 线程调用 [`TaskRuntime::drive_ready`] 轮询；
//!   任务唤醒会通过 [`TaskRuntime::attach_waker`] 安装的宿主唤醒器请求下一帧。
//!
//! # UI 线程规则
//!
//! 后台任务不会拿到 `UiTree`、`Host` 或任何 UI 句柄：这些类型本身也不是 `Send`。
//! 任务要更新界面时，只能把结果投递到宿主的跨线程消息队列（例如应用层的
//! `CxHandle`）或通过 [`crate::Waker`] 唤醒事件循环，由 UI 线程统一消费。
//!
//! # 生命周期
//!
//! - 任务由创建它的 [`TaskRuntime`] 拥有；[`JoinHandle::cancel`] 请求取消单个任务，
//!   [`TaskRuntime::cancel_all`] 取消当前全部任务但不关闭运行时，
//!   [`TaskRuntime::shutdown`] 关闭运行时并取消全部任务。
//! - 取消会尽快丢弃任务 future（在下一次轮询边界）；已在轮询中的 future 不能抢占，
//!   会在该次 `poll` 返回后丢弃。
//! - 任务 panic 会被捕获并反映为 [`JoinError::Panicked`]，不会杀死工作线程，
//!   也不会让运行时进入不可用状态。
//! - 关闭运行时后，新的 `spawn` 会返回一个立即以 [`JoinError::Shutdown`] 结束的句柄。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::task::{Context, Poll, Wake, Waker as StdWaker};

/// 任务在运行时内的稳定身份。
///
/// 从 `1` 开始单调分配，同一运行时内不复用。它只用于日志、诊断和取消请求，
/// 不是线程下标。`u64::MAX` 保留为分配耗尽时立即关闭句柄的哨兵身份，
/// 不关联任何实际任务。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(u64);

impl TaskId {
    /// 返回原始数值。
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TaskId({})", self.0)
    }
}

/// 等待任务结果时的失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinError {
    /// 任务被 [`JoinHandle::cancel`] 或 [`TaskRuntime::cancel_all`] 取消。
    Cancelled(TaskId),
    /// 任务在轮询时 panic。
    Panicked(TaskId),
    /// 任务因运行时关闭而被取消，或运行时在创建任务前已经关闭。
    Shutdown(TaskId),
}

impl JoinError {
    /// 出错任务的身份。
    pub const fn task_id(&self) -> TaskId {
        match self {
            Self::Cancelled(id) | Self::Panicked(id) | Self::Shutdown(id) => *id,
        }
    }

    /// 是否属于取消（包含显式取消与运行时关闭）。
    pub const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled(_) | Self::Shutdown(_))
    }
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled(id) => write!(f, "任务 {id} 已取消"),
            Self::Panicked(id) => write!(f, "任务 {id} 在轮询时 panic"),
            Self::Shutdown(id) => write!(f, "任务 {id} 因运行时关闭而取消"),
        }
    }
}

impl std::error::Error for JoinError {}

/// 任务结果句柄。
///
/// `JoinHandle<T>` 既是取消句柄，也是 `Future<Output = Result<T, JoinError>>`。
/// 丢弃句柄不会取消任务（detach 语义）；取消必须显式调用 [`JoinHandle::cancel`]。
pub struct JoinHandle<T> {
    id: TaskId,
    state: Arc<JoinState<T>>,
    runtime: Weak<RuntimeInner>,
}

impl<T> fmt::Debug for JoinHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinHandle")
            .field("id", &self.id)
            .field("finished", &self.is_finished())
            .finish()
    }
}

impl<T> JoinHandle<T> {
    /// 目标任务的身份。
    pub fn id(&self) -> TaskId {
        self.id
    }

    /// 任务是否已经得到最终结果（完成、取消、panic 或运行时关闭）。
    pub fn is_finished(&self) -> bool {
        matches!(*lock(&self.state.state), JoinPhase::Ready(_))
    }

    /// 是否已经请求取消或已经以取消/关闭结束。
    pub fn is_cancelled(&self) -> bool {
        if matches!(
            *lock(&self.state.state),
            JoinPhase::Ready(Some(Err(JoinError::Cancelled(_) | JoinError::Shutdown(_))))
        ) {
            return true;
        }
        let Some(runtime) = self.runtime.upgrade() else {
            return false;
        };
        let task = {
            let state = lock(&runtime.state);
            state.tasks.get(&self.id).cloned()
        };
        task.is_some_and(|task| task.is_cancelled())
    }

    /// 请求取消任务。
    ///
    /// 返回 `true` 表示本次调用把任务从活跃状态转为取消状态；任务已经结束或
    /// 已经被取消时返回 `false`。取消会立即丢弃尚未在轮询中的 future；正在
    /// 轮询的 future 会在该次 `poll` 返回后丢弃。
    pub fn cancel(&self) -> bool {
        if let Some(runtime) = self.runtime.upgrade() {
            let task = {
                let state = lock(&runtime.state);
                state.tasks.get(&self.id).cloned()
            };
            if let Some(task) = task {
                return task.request_cancel(CancelReason::Cancelled);
            }
        }
        // 运行时已经关闭或任务不在任务表里：如果 join 仍在等待，直接给出结果，
        // 避免调用方永远等不到结束。
        let mut state = lock(&self.state.state);
        match &mut *state {
            JoinPhase::Ready(_) => false,
            JoinPhase::Pending(waker) => {
                let waker = waker.take();
                *state = JoinPhase::Ready(Some(Err(JoinError::Cancelled(self.id))));
                drop(state);
                if let Some(waker) = waker {
                    waker.wake();
                }
                true
            }
        }
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.state.state);
        match &mut *state {
            JoinPhase::Ready(slot) => {
                let result = slot.take().expect("JoinHandle polled after completion");
                Poll::Ready(result)
            }
            JoinPhase::Pending(waker) => {
                *waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct JoinState<T> {
    state: Mutex<JoinPhase<T>>,
}

enum JoinPhase<T> {
    Pending(Option<StdWaker>),
    Ready(Option<Result<T, JoinError>>),
}

impl<T> JoinState<T> {
    fn pending() -> Self {
        Self {
            state: Mutex::new(JoinPhase::Pending(None)),
        }
    }

    fn ready(result: Result<T, JoinError>) -> Self {
        Self {
            state: Mutex::new(JoinPhase::Ready(Some(result))),
        }
    }
}

/// 任务被取消或关闭时的内部原因。
#[derive(Clone, Copy)]
enum CancelReason {
    Cancelled,
    Shutdown,
}

impl CancelReason {
    fn into_error(self, id: TaskId) -> JoinError {
        match self {
            Self::Cancelled => JoinError::Cancelled(id),
            Self::Shutdown => JoinError::Shutdown(id),
        }
    }
}

trait TaskObject: Send + Sync {
    fn run_once(self: Arc<Self>);
    fn request_cancel(self: Arc<Self>, reason: CancelReason) -> bool;
    fn is_cancelled(&self) -> bool;
    fn wake(self: Arc<Self>);
    fn finish_unexpected_panic(self: Arc<Self>);
}

struct TaskWaker {
    task: Weak<dyn TaskObject>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(task) = self.task.upgrade() {
            task.wake();
        }
    }
}

struct TaskInner<F: Future> {
    future: Option<Pin<Box<F>>>,
    queued: bool,
    polling: bool,
    woken_during_poll: bool,
    cancel_reason: Option<CancelReason>,
    finished: bool,
}

struct TaskCell<F: Future> {
    id: TaskId,
    runtime: Weak<RuntimeInner>,
    join: Arc<JoinState<F::Output>>,
    inner: Mutex<TaskInner<F>>,
    waker: OnceLock<StdWaker>,
}

impl<F> TaskCell<F>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn resolve(&self, result: Result<F::Output, JoinError>) {
        let waker = {
            let mut state = lock(&self.join.state);
            if matches!(*state, JoinPhase::Ready(_)) {
                return;
            }
            let previous = std::mem::replace(&mut *state, JoinPhase::Ready(Some(result)));
            match previous {
                JoinPhase::Pending(waker) => waker,
                JoinPhase::Ready(_) => None,
            }
        };
        if let Some(waker) = waker {
            let _ = catch_unwind(AssertUnwindSafe(|| waker.wake()));
        }
    }

    fn finish_with_result(&self, result: Result<F::Output, JoinError>) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.remove_task(self.id);
        }
        self.resolve(result);
    }

    fn finish_with_cancel(&self, reason: CancelReason) {
        self.finish_with_result(Err(reason.into_error(self.id)));
    }
}

fn drop_with_catch<T>(value: T) -> bool {
    catch_unwind(AssertUnwindSafe(move || drop(value))).is_err()
}

fn drop_future_with_catch<F: Future>(future: Option<Pin<Box<F>>>) -> bool {
    future.is_some_and(drop_with_catch)
}

impl<F> TaskObject for TaskCell<F>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn is_cancelled(&self) -> bool {
        let inner = lock(&self.inner);
        inner.cancel_reason.is_some()
    }

    fn request_cancel(self: Arc<Self>, reason: CancelReason) -> bool {
        let drop_future = {
            let mut inner = lock(&self.inner);
            if inner.finished || inner.cancel_reason.is_some() {
                return false;
            }
            inner.cancel_reason = Some(reason);
            if inner.polling {
                // 轮询路径会在 `poll` 返回 Pending 后看到取消标记并丢弃 future。
                None
            } else {
                inner.finished = true;
                inner.queued = false;
                inner.future.take()
            }
        };
        if let Some(future) = drop_future {
            if drop_future_with_catch(Some(future)) {
                self.finish_with_result(Err(JoinError::Panicked(self.id)));
            } else {
                self.finish_with_cancel(reason);
            }
        }
        true
    }

    fn wake(self: Arc<Self>) {
        let should_queue = {
            let mut inner = lock(&self.inner);
            if inner.finished || inner.cancel_reason.is_some() {
                false
            } else if inner.polling {
                inner.woken_during_poll = true;
                false
            } else if inner.queued {
                false
            } else {
                inner.queued = true;
                true
            }
        };
        if should_queue {
            if let Some(runtime) = self.runtime.upgrade() {
                runtime.enqueue(self as Arc<dyn TaskObject>);
            } else {
                let _ = self.request_cancel(CancelReason::Shutdown);
            }
        }
    }

    fn run_once(self: Arc<Self>) {
        let Some(waker) = self.waker.get() else {
            self.finish_unexpected_panic();
            return;
        };
        let mut cx = Context::from_waker(waker);

        enum Begin<F: Future> {
            Finished,
            Cancelled {
                reason: CancelReason,
                future: Option<Pin<Box<F>>>,
            },
            Poll(Pin<Box<F>>),
        }

        let begin = {
            let mut inner = lock(&self.inner);
            if inner.finished {
                Begin::Finished
            } else {
                inner.queued = false;
                if let Some(reason) = inner.cancel_reason {
                    inner.finished = true;
                    inner.woken_during_poll = false;
                    Begin::Cancelled {
                        reason,
                        future: inner.future.take(),
                    }
                } else if let Some(future) = inner.future.take() {
                    inner.polling = true;
                    Begin::Poll(future)
                } else {
                    inner.finished = true;
                    Begin::Finished
                }
            }
        };

        let mut future = match begin {
            Begin::Finished => return,
            Begin::Cancelled { reason, future } => {
                if drop_future_with_catch(future) {
                    self.finish_with_result(Err(JoinError::Panicked(self.id)));
                } else {
                    self.finish_with_cancel(reason);
                }
                return;
            }
            Begin::Poll(future) => future,
        };

        let polled = catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(&mut cx)));
        match polled {
            Ok(Poll::Ready(output)) => {
                {
                    let mut inner = lock(&self.inner);
                    inner.polling = false;
                    inner.finished = true;
                    inner.woken_during_poll = false;
                }
                if drop_future_with_catch(Some(future)) {
                    let _ = drop_with_catch(output);
                    self.finish_with_result(Err(JoinError::Panicked(self.id)));
                } else {
                    self.finish_with_result(Ok(output));
                }
            }
            Err(_payload) => {
                {
                    let mut inner = lock(&self.inner);
                    inner.polling = false;
                    inner.finished = true;
                    inner.woken_during_poll = false;
                }
                let _ = drop_future_with_catch(Some(future));
                self.finish_with_result(Err(JoinError::Panicked(self.id)));
            }
            Ok(Poll::Pending) => {
                enum Next<F: Future> {
                    Requeue,
                    Cancelled(CancelReason, Pin<Box<F>>),
                    Parked,
                }
                let next = {
                    let mut inner = lock(&self.inner);
                    inner.polling = false;
                    if let Some(reason) = inner.cancel_reason {
                        inner.finished = true;
                        inner.woken_during_poll = false;
                        Next::Cancelled(reason, future)
                    } else if inner.woken_during_poll {
                        inner.woken_during_poll = false;
                        inner.queued = true;
                        inner.future = Some(future);
                        Next::Requeue
                    } else {
                        inner.future = Some(future);
                        Next::Parked
                    }
                };
                match next {
                    Next::Requeue => {
                        if let Some(runtime) = self.runtime.upgrade() {
                            runtime.enqueue(self as Arc<dyn TaskObject>);
                        } else {
                            let _ = self.request_cancel(CancelReason::Shutdown);
                        }
                    }
                    Next::Cancelled(reason, future) => {
                        if drop_future_with_catch(Some(future)) {
                            self.finish_with_result(Err(JoinError::Panicked(self.id)));
                        } else {
                            self.finish_with_cancel(reason);
                        }
                    }
                    Next::Parked => {}
                }
            }
        }
    }

    fn finish_unexpected_panic(self: Arc<Self>) {
        let future = {
            let mut inner = lock(&self.inner);
            inner.polling = false;
            inner.queued = false;
            inner.woken_during_poll = false;
            inner.finished = true;
            inner.future.take()
        };
        let _ = drop_future_with_catch(future);
        self.finish_with_result(Err(JoinError::Panicked(self.id)));
    }
}

struct RuntimeState {
    closed: bool,
    ready: VecDeque<Arc<dyn TaskObject>>,
    tasks: HashMap<TaskId, Arc<dyn TaskObject>>,
    workers_started: usize,
}

struct RuntimeInner {
    state: Mutex<RuntimeState>,
    condvar: Condvar,
    next_id: AtomicU64,
    max_workers: usize,
    host_waker: Mutex<Option<Arc<dyn crate::Waker>>>,
}

impl RuntimeInner {
    fn enqueue(self: &Arc<Self>, task: Arc<dyn TaskObject>) {
        let notify_host = {
            let mut state = lock(&self.state);
            if state.closed {
                drop(state);
                task.request_cancel(CancelReason::Shutdown);
                return;
            }
            let was_empty = state.ready.is_empty();
            state.ready.push_back(task);
            if self.max_workers > 0 {
                self.condvar.notify_one();
                false
            } else {
                was_empty
            }
        };
        if notify_host {
            self.notify_host();
        }
    }

    fn notify_host(&self) {
        let waker = lock(&self.host_waker).clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn remove_task(&self, id: TaskId) {
        lock(&self.state).tasks.remove(&id);
    }

    fn active_tasks(&self) -> usize {
        lock(&self.state).tasks.len()
    }

    fn is_shutdown(&self) -> bool {
        lock(&self.state).closed
    }

    fn cancel_task(&self, id: TaskId, reason: CancelReason) -> bool {
        let task = {
            let state = lock(&self.state);
            state.tasks.get(&id).cloned()
        };
        task.is_some_and(|task| task.request_cancel(reason))
    }

    fn cancel_all(&self, reason: CancelReason) {
        let tasks: Vec<Arc<dyn TaskObject>> = lock(&self.state).tasks.values().cloned().collect();
        for task in tasks {
            let _ = task.request_cancel(reason);
        }
    }

    fn shutdown(&self) {
        let tasks: Vec<Arc<dyn TaskObject>> = {
            let mut state = lock(&self.state);
            if state.closed {
                return;
            }
            state.closed = true;
            state.ready.clear();
            state.tasks.drain().map(|(_, task)| task).collect()
        };
        self.condvar.notify_all();
        for task in tasks {
            let _ = task.request_cancel(CancelReason::Shutdown);
        }
    }
}

/// 可在任意线程提交任务并请求取消的运行时句柄。
///
/// 由 [`TaskRuntime::spawner`] 与 [`TaskRuntime`] 本身提供；`Clone + Send + Sync`。
#[derive(Clone)]
pub struct TaskSpawner {
    inner: Arc<RuntimeInner>,
}

impl fmt::Debug for TaskSpawner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskSpawner")
            .field("shutdown", &self.inner.is_shutdown())
            .field("active_tasks", &self.inner.active_tasks())
            .finish()
    }
}

impl TaskSpawner {
    /// 提交一个异步任务，返回可取消、可等待的 [`JoinHandle`]。
    ///
    /// 运行时已关闭时不会启动任务，返回的句柄立即以 [`JoinError::Shutdown`] 结束。
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.inner.clone().spawn(future)
    }

    /// 按任务 id 请求取消；返回 `true` 表示本次调用把任务转为取消状态。
    pub fn cancel(&self, id: TaskId) -> bool {
        self.inner.cancel_task(id, CancelReason::Cancelled)
    }

    /// 取消当前全部活跃任务，但保持运行时可用。
    pub fn cancel_all(&self) {
        self.inner.cancel_all(CancelReason::Cancelled);
    }

    /// 当前仍在运行或等待中的任务数量。
    pub fn active_tasks(&self) -> usize {
        self.inner.active_tasks()
    }

    /// 运行时是否已经关闭。
    pub fn is_shutdown(&self) -> bool {
        self.inner.is_shutdown()
    }

    /// 关闭共享任务运行时（等价于 [`TaskRuntime::shutdown`]）。
    ///
    /// 该操作影响所有共享同一运行时的句柄，调用后不能再提交新任务。
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

impl RuntimeInner {
    fn allocate_task_id(&self) -> Option<TaskId> {
        self.next_id
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                if current > 0 && current < u64::MAX {
                    Some(current + 1)
                } else {
                    None
                }
            })
            .ok()
            .map(TaskId)
    }

    fn spawn<F>(self: Arc<Self>, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let Some(id) = self.allocate_task_id() else {
            let id = TaskId(u64::MAX);
            return JoinHandle {
                id,
                state: Arc::new(JoinState::ready(Err(JoinError::Shutdown(id)))),
                runtime: Arc::downgrade(&self),
            };
        };
        let join = Arc::new(JoinState::pending());

        let task: Arc<dyn TaskObject> = {
            let cell = Arc::new(TaskCell {
                id,
                runtime: Arc::downgrade(&self),
                join: Arc::clone(&join),
                inner: Mutex::new(TaskInner {
                    future: Some(Box::pin(future)),
                    queued: true,
                    polling: false,
                    woken_during_poll: false,
                    cancel_reason: None,
                    finished: false,
                }),
                waker: OnceLock::new(),
            });
            let task: Arc<dyn TaskObject> = cell.clone();
            let waker = StdWaker::from(Arc::new(TaskWaker {
                task: Arc::downgrade(&task),
            }));
            let _ = cell.waker.set(waker);
            task
        };

        enum Start {
            Closed,
            Queued { notify_host: bool },
        }

        let start = {
            let mut state = lock(&self.state);
            if state.closed {
                Start::Closed
            } else {
                state.tasks.insert(id, Arc::clone(&task));
                let was_empty = state.ready.is_empty();
                state.ready.push_back(task);
                if self.max_workers > 0 {
                    self.condvar.notify_one();
                    Start::Queued { notify_host: false }
                } else {
                    Start::Queued {
                        notify_host: was_empty,
                    }
                }
            }
        };

        match start {
            Start::Closed => {
                return JoinHandle {
                    id,
                    state: Arc::new(JoinState::ready(Err(JoinError::Shutdown(id)))),
                    runtime: Arc::downgrade(&self),
                };
            }
            Start::Queued { notify_host } => {
                if notify_host {
                    self.notify_host();
                }
                if self.max_workers > 0 {
                    Self::ensure_workers(&self);
                }
            }
        }
        JoinHandle {
            id,
            state: join,
            runtime: Arc::downgrade(&self),
        }
    }

    fn ensure_workers(self: &Arc<Self>) {
        if self.max_workers == 0 {
            return;
        }
        loop {
            let spawn = {
                let mut state = lock(&self.state);
                if state.closed || state.workers_started >= self.max_workers {
                    false
                } else {
                    state.workers_started += 1;
                    true
                }
            };
            if !spawn {
                return;
            }
            let runtime = Arc::clone(self);
            let result = std::thread::Builder::new()
                .name("y901-task".to_string())
                .spawn(move || worker_loop(runtime));
            if result.is_err() {
                let mut state = lock(&self.state);
                state.workers_started = state.workers_started.saturating_sub(1);
                // 无法启动工作线程时 fail closed：关闭运行时并取消所有等待任务，
                // 避免调用方拿到永远不结束的 JoinHandle。
                state.closed = true;
                let tasks: Vec<Arc<dyn TaskObject>> = state.tasks.drain().map(|(_, t)| t).collect();
                state.ready.clear();
                drop(state);
                self.condvar.notify_all();
                for task in tasks {
                    let _ = task.request_cancel(CancelReason::Shutdown);
                }
                return;
            }
        }
    }
}

struct WorkerSlot {
    runtime: Arc<RuntimeInner>,
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        let should_replace = {
            let mut state = lock(&self.runtime.state);
            state.workers_started = state.workers_started.saturating_sub(1);
            !state.closed && self.runtime.max_workers > 0 && !state.ready.is_empty()
        };
        if should_replace {
            self.runtime.ensure_workers();
        }
    }
}

fn worker_loop(runtime: Arc<RuntimeInner>) {
    let _slot = WorkerSlot {
        runtime: Arc::clone(&runtime),
    };
    loop {
        let task = {
            let mut state = lock(&runtime.state);
            loop {
                if state.closed {
                    return;
                }
                if let Some(task) = state.ready.pop_front() {
                    break task;
                }
                state = runtime
                    .condvar
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let task_for_run = Arc::clone(&task);
        if catch_unwind(AssertUnwindSafe(move || task_for_run.run_once())).is_err() {
            task.finish_unexpected_panic();
        }
    }
}

/// 平台无关的异步任务运行时。
///
/// 一个运行时拥有自己的一组任务与（原生平台上的）工作线程。把它交给
/// [`TaskSpawner`] 克隆给需要提交任务的组件，同时由宿主在卸载或关闭时调用
/// [`TaskRuntime::shutdown`]。
pub struct TaskRuntime {
    inner: Arc<RuntimeInner>,
}

impl fmt::Debug for TaskRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskRuntime")
            .field("shutdown", &self.inner.is_shutdown())
            .field("active_tasks", &self.inner.active_tasks())
            .field("max_workers", &self.inner.max_workers)
            .finish()
    }
}

impl Default for TaskRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskRuntime {
    /// 创建默认运行时。
    ///
    /// 原生平台惰性启动最多 4 个工作线程（按可用并行度在 `1..=4` 间取值）；
    /// `wasm32` 上没有后台线程，始终使用协作模式（等价于 `with_workers(0)`）。
    pub fn new() -> Self {
        let workers = if cfg!(target_arch = "wasm32") {
            0
        } else {
            std::thread::available_parallelism()
                .map(|parallelism| parallelism.get().clamp(1, 4))
                .unwrap_or(2)
        };
        Self::with_workers(workers)
    }

    /// 创建指定工作线程数的运行时。
    ///
    /// `0` 表示协作模式：任务不会自动在线程池中运行，必须由宿主周期性调用
    /// [`TaskRuntime::drive_ready`] 在调用线程上轮询。`wasm32` 上无论传入多少都
    /// 固定为协作模式。
    pub fn with_workers(workers: usize) -> Self {
        let max_workers = if cfg!(target_arch = "wasm32") {
            0
        } else {
            workers
        };
        Self {
            inner: Arc::new(RuntimeInner {
                state: Mutex::new(RuntimeState {
                    closed: false,
                    ready: VecDeque::new(),
                    tasks: HashMap::new(),
                    workers_started: 0,
                }),
                condvar: Condvar::new(),
                next_id: AtomicU64::new(1),
                max_workers,
                host_waker: Mutex::new(None),
            }),
        }
    }

    /// 获取可克隆的提交句柄。
    pub fn spawner(&self) -> TaskSpawner {
        TaskSpawner {
            inner: Arc::clone(&self.inner),
        }
    }

    /// 提交一个异步任务（等价于 `self.spawner().spawn(future)`）。
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.inner.clone().spawn(future)
    }

    /// 按任务 id 请求取消。
    pub fn cancel(&self, id: TaskId) -> bool {
        self.inner.cancel_task(id, CancelReason::Cancelled)
    }

    /// 取消当前全部活跃任务，但保持运行时可用。
    pub fn cancel_all(&self) {
        self.inner.cancel_all(CancelReason::Cancelled);
    }

    /// 当前仍在运行或等待中的任务数量。
    pub fn active_tasks(&self) -> usize {
        self.inner.active_tasks()
    }

    /// 运行时是否已经关闭。
    pub fn is_shutdown(&self) -> bool {
        self.inner.is_shutdown()
    }

    /// 是否为协作模式（没有后台工作线程）。
    pub fn is_cooperative(&self) -> bool {
        self.inner.max_workers == 0
    }

    /// 安装宿主唤醒器。
    ///
    /// 协作模式下，任务被唤醒或首次入队时会调用该唤醒器，请求宿主在下一帧
    /// 调用 [`TaskRuntime::drive_ready`]。后台工作线程模式下该唤醒器不会被用于
    /// 调度（工作线程自己会立即消费队列）。
    pub fn attach_waker(&self, waker: Arc<dyn crate::Waker>) {
        *lock(&self.inner.host_waker) = Some(waker);
    }

    /// 在调用线程上轮询协作模式的就绪任务。
    ///
    /// `budget` 是本次最多轮询的任务次数（同一任务若在轮询中自我唤醒，可能再次
    /// 入队并在同一预算内被再次轮询）。返回 `true` 表示预算耗尽后仍可能有就绪
    /// 任务，宿主应安排下一帧继续驱动。
    ///
    /// 后台工作线程模式下本方法是 no-op，返回 `false`。
    pub fn drive_ready(&self, budget: usize) -> bool {
        if self.inner.max_workers > 0 || budget == 0 {
            return false;
        }
        for _ in 0..budget {
            let task = {
                let mut state = lock(&self.inner.state);
                if state.closed {
                    return false;
                }
                state.ready.pop_front()
            };
            let Some(task) = task else {
                return false;
            };
            let task_for_run = Arc::clone(&task);
            if catch_unwind(AssertUnwindSafe(move || task_for_run.run_once())).is_err() {
                task.finish_unexpected_panic();
            }
        }
        let has_more = {
            let state = lock(&self.inner.state);
            !state.closed && !state.ready.is_empty()
        };
        if has_more {
            self.inner.notify_host();
        }
        has_more
    }

    /// 关闭运行时：拒绝新任务、取消并丢弃全部排队任务，并让工作线程退出。
    ///
    /// 本方法不阻塞等待正在轮询中的 future 返回（无法安全抢占）；这些任务会在
    /// 其当前 `poll` 返回后以 [`JoinError::Shutdown`] 结束。重复调用是幂等的。
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

impl Drop for TaskRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    fn block_on<F: Future>(future: F) -> F::Output {
        struct ThreadWaker(std::thread::Thread);

        impl Wake for ThreadWaker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }

        let waker = StdWaker::from(Arc::new(ThreadWaker(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::park(),
            }
        }
    }

    fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        condition()
    }

    struct Gate {
        open: Mutex<bool>,
        waker: Mutex<Option<StdWaker>>,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                open: Mutex::new(false),
                waker: Mutex::new(None),
            })
        }

        fn open(&self) {
            *lock(&self.open) = true;
            let waker = lock(&self.waker).take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }

        fn wait(self: Arc<Self>) -> impl Future<Output = ()> {
            std::future::poll_fn(move |cx| {
                if *lock(&self.open) {
                    return Poll::Ready(());
                }
                *lock(&self.waker) = Some(cx.waker().clone());
                if *lock(&self.open) {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
        }
    }

    struct DropFlag(Arc<AtomicUsize>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    enum PanicDropMode {
        Ready(u32),
        Pending,
        PollPanic,
        BlockingPending(Arc<(Mutex<bool>, Condvar)>),
    }

    struct PanicDropFuture {
        mode: PanicDropMode,
        started: Arc<AtomicUsize>,
        dropped: Arc<AtomicUsize>,
    }

    impl Future for PanicDropFuture {
        type Output = u32;

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            let this = self.get_mut();
            this.started.fetch_add(1, Ordering::SeqCst);
            match &this.mode {
                PanicDropMode::Ready(value) => Poll::Ready(*value),
                PanicDropMode::Pending => Poll::Pending,
                PanicDropMode::PollPanic => panic!("poll boom"),
                PanicDropMode::BlockingPending(release) => {
                    let (lock, condvar) = &**release;
                    let mut released = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    while !*released {
                        released = condvar
                            .wait(released)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    Poll::Pending
                }
            }
        }
    }

    impl Drop for PanicDropFuture {
        fn drop(&mut self) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            panic!("future drop boom");
        }
    }

    struct ExplodingTask {
        panicked_calls: Arc<AtomicUsize>,
    }

    impl TaskObject for ExplodingTask {
        fn run_once(self: Arc<Self>) {
            panic!("worker boom");
        }

        fn request_cancel(self: Arc<Self>, _reason: CancelReason) -> bool {
            false
        }

        fn is_cancelled(&self) -> bool {
            false
        }

        fn wake(self: Arc<Self>) {}

        fn finish_unexpected_panic(self: Arc<Self>) {
            self.panicked_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct WakeOnce {
        woken: bool,
    }

    impl Future for WakeOnce {
        type Output = u32;

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            if self.woken {
                Poll::Ready(9)
            } else {
                self.woken = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    #[test]
    fn spawn_returns_output_and_cleans_up_task_entry() {
        let runtime = TaskRuntime::with_workers(1);
        let handle = runtime.spawn(async { 7u32 });
        assert_eq!(handle.id().get(), 1);
        assert_eq!(block_on(handle), Ok(7));
        assert_eq!(runtime.active_tasks(), 0);
    }

    #[test]
    fn pending_task_completes_when_woken_from_another_thread() {
        let runtime = TaskRuntime::with_workers(2);
        let gate = Gate::new();
        let wait = Arc::clone(&gate);
        let handle = runtime.spawn(async move { wait.wait().await });
        assert!(!handle.is_finished());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            gate.open();
        })
        .join()
        .expect("opener thread");
        assert_eq!(block_on(handle), Ok(()));
    }

    #[test]
    fn wake_during_poll_requeues_the_task() {
        let runtime = TaskRuntime::with_workers(1);
        let handle = runtime.spawn(WakeOnce { woken: false });
        assert_eq!(block_on(handle), Ok(9));
    }

    #[test]
    fn cancel_drops_pending_future_and_resolves_join_error() {
        let runtime = TaskRuntime::with_workers(2);
        let dropped = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let gate = Gate::new();
        let dropped_guard = Arc::clone(&dropped);
        let started_flag = Arc::clone(&started);
        let wait = Arc::clone(&gate);
        let handle = runtime.spawn(async move {
            let _guard = DropFlag(dropped_guard);
            started_flag.store(1, Ordering::SeqCst);
            wait.wait().await;
        });
        assert!(wait_until(|| started.load(Ordering::SeqCst) == 1));
        assert!(!handle.is_finished());
        assert!(handle.cancel());
        assert!(!handle.cancel());
        assert!(handle.is_cancelled());
        assert_eq!(block_on(handle), Err(JoinError::Cancelled(TaskId(1))));
        assert!(wait_until(|| dropped.load(Ordering::SeqCst) == 1));
        assert_eq!(runtime.active_tasks(), 0);
    }

    #[test]
    fn cancel_after_completion_returns_false() {
        let runtime = TaskRuntime::with_workers(1);
        let mut handle = runtime.spawn(async {});
        assert_eq!(block_on(&mut handle), Ok(()));
        assert!(!handle.cancel());
    }

    #[test]
    fn shutdown_cancels_pending_tasks_and_rejects_new_spawns() {
        let runtime = TaskRuntime::with_workers(2);
        let gate = Gate::new();
        let wait = Arc::clone(&gate);
        let handle = runtime.spawn(async move { wait.wait().await });
        runtime.shutdown();
        assert!(runtime.is_shutdown());
        assert_eq!(block_on(handle), Err(JoinError::Shutdown(TaskId(1))));
        let rejected = runtime.spawn(async { 1 });
        assert_eq!(block_on(rejected), Err(JoinError::Shutdown(TaskId(2))));
        assert_eq!(runtime.active_tasks(), 0);
    }

    #[test]
    fn panicking_task_is_isolated_and_runtime_stays_usable() {
        let runtime = TaskRuntime::with_workers(1);
        let panicking = runtime.spawn(async {
            panic!("task boom");
        });
        assert_eq!(block_on(panicking), Err(JoinError::Panicked(TaskId(1))));
        let ok = runtime.spawn(async { 11u32 });
        assert_eq!(block_on(ok), Ok(11));
    }

    #[test]
    fn cancel_catches_future_drop_panic_and_cleans_up_task() {
        let runtime = TaskRuntime::with_workers(0);
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let handle = runtime.spawn(PanicDropFuture {
            mode: PanicDropMode::Pending,
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        });

        assert!(handle.cancel());
        assert_eq!(block_on(handle), Err(JoinError::Panicked(TaskId(1))));
        assert_eq!(started.load(Ordering::SeqCst), 0);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.active_tasks(), 0);
    }

    #[test]
    fn ready_task_catches_future_drop_panic_and_worker_stays_usable() {
        let runtime = TaskRuntime::with_workers(1);
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let handle = runtime.spawn(PanicDropFuture {
            mode: PanicDropMode::Ready(7),
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        });

        assert_eq!(block_on(handle), Err(JoinError::Panicked(TaskId(1))));
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.active_tasks(), 0);
        let ok = runtime.spawn(async { 5u32 });
        assert_eq!(block_on(ok), Ok(5));
    }

    #[test]
    fn poll_panic_with_panicking_drop_still_cleans_up_and_keeps_worker() {
        let runtime = TaskRuntime::with_workers(1);
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let handle = runtime.spawn(PanicDropFuture {
            mode: PanicDropMode::PollPanic,
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        });

        assert_eq!(block_on(handle), Err(JoinError::Panicked(TaskId(1))));
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.active_tasks(), 0);
        let ok = runtime.spawn(async { 6u32 });
        assert_eq!(block_on(ok), Ok(6));
    }

    #[test]
    fn cancel_during_pending_poll_catches_future_drop_panic() {
        let runtime = TaskRuntime::with_workers(1);
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let handle = runtime.spawn(PanicDropFuture {
            mode: PanicDropMode::BlockingPending(Arc::clone(&release)),
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        });

        assert!(wait_until(|| started.load(Ordering::SeqCst) == 1));
        assert!(handle.cancel());
        {
            let (lock, condvar) = &*release;
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            condvar.notify_all();
        }

        assert_eq!(block_on(handle), Err(JoinError::Panicked(TaskId(1))));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.active_tasks(), 0);
        let ok = runtime.spawn(async { 8u32 });
        assert_eq!(block_on(ok), Ok(8));
    }

    #[test]
    fn shutdown_catches_future_drop_panic_and_clears_tasks() {
        let runtime = TaskRuntime::with_workers(0);
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let handle = runtime.spawn(PanicDropFuture {
            mode: PanicDropMode::Pending,
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        });

        assert!(!runtime.drive_ready(4));
        assert_eq!(started.load(Ordering::SeqCst), 1);
        runtime.shutdown();
        assert_eq!(block_on(handle), Err(JoinError::Panicked(TaskId(1))));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.active_tasks(), 0);
    }

    #[test]
    fn worker_loop_survives_unexpected_task_panic() {
        let runtime = TaskRuntime::with_workers(1);
        let panics = Arc::new(AtomicUsize::new(0));
        lock(&runtime.inner.state)
            .ready
            .push_back(Arc::new(ExplodingTask {
                panicked_calls: Arc::clone(&panics),
            }));
        runtime.inner.ensure_workers();

        assert!(wait_until(|| panics.load(Ordering::SeqCst) == 1));
        let ok = runtime.spawn(async { 13u32 });
        assert_eq!(block_on(ok), Ok(13));
    }

    #[test]
    fn join_handle_can_be_awaited_inside_another_task() {
        let runtime = TaskRuntime::with_workers(2);
        let spawner = runtime.spawner();
        let handle = runtime.spawn(async move {
            let inner = spawner.spawn(async { 21u32 });
            inner.await.expect("inner task") * 2
        });
        assert_eq!(block_on(handle), Ok(42));
    }

    #[test]
    fn dropping_join_handle_detaches_task() {
        let runtime = TaskRuntime::with_workers(1);
        let done = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&done);
        let handle = runtime.spawn(async move {
            flag.store(1, Ordering::SeqCst);
        });
        let _ = handle.id();
        drop(handle);
        assert!(wait_until(|| done.load(Ordering::SeqCst) == 1));
    }

    #[test]
    fn cancel_all_cancels_active_tasks_but_keeps_runtime_open() {
        let runtime = TaskRuntime::with_workers(2);
        let gate = Gate::new();
        let wait = Arc::clone(&gate);
        let first = runtime.spawn(async move { wait.wait().await });
        runtime.cancel_all();
        assert_eq!(block_on(first), Err(JoinError::Cancelled(TaskId(1))));
        assert!(!runtime.is_shutdown());
        let second = runtime.spawn(async { 5u32 });
        assert_eq!(block_on(second), Ok(5));
    }

    #[test]
    fn cooperative_runtime_polls_only_when_driven() {
        struct CountingWaker(Arc<AtomicUsize>);
        impl crate::Waker for CountingWaker {
            fn wake(&self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let runtime = TaskRuntime::with_workers(0);
        assert!(runtime.is_cooperative());
        let wakes = Arc::new(AtomicUsize::new(0));
        runtime.attach_waker(Arc::new(CountingWaker(Arc::clone(&wakes))));

        let gate = Gate::new();
        let wait = Arc::clone(&gate);
        let handle = runtime.spawn(async move {
            wait.wait().await;
            3u32
        });
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(!handle.is_finished(), "不 drive 时协作任务不应执行");

        assert!(!runtime.drive_ready(16));
        assert!(!handle.is_finished());
        gate.open();
        assert!(wakes.load(Ordering::SeqCst) >= 2);
        assert!(!runtime.drive_ready(16));
        assert_eq!(block_on(handle), Ok(3));
    }

    #[test]
    fn many_tasks_run_to_completion_without_loss() {
        let runtime = TaskRuntime::with_workers(4);
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut handles = Vec::new();
        for value in 0..128u32 {
            let sender = sender.clone();
            handles.push(runtime.spawn(async move {
                let _ = sender.send(value);
                value
            }));
        }
        drop(sender);
        let mut sum = 0u32;
        for handle in handles {
            sum += block_on(handle).expect("task result");
        }
        assert_eq!(sum, (0..128u32).sum::<u32>());
        let mut received: Vec<u32> = receiver.try_iter().collect();
        received.sort_unstable();
        assert_eq!(received, (0..128u32).collect::<Vec<_>>());
    }

    #[test]
    fn task_ids_are_monotonic_and_never_zero() {
        let runtime = TaskRuntime::with_workers(1);
        let a = runtime.spawn(async {});
        let b = runtime.spawn(async {});
        assert_eq!(a.id().get(), 1);
        assert_eq!(b.id().get(), 2);
        let _ = block_on(a);
        let _ = block_on(b);
    }

    #[test]
    fn task_id_exhaustion_fails_closed_without_wrapping_to_zero() {
        let runtime = TaskRuntime::with_workers(1);
        runtime.inner.next_id.store(u64::MAX - 1, Ordering::SeqCst);

        let last = runtime.spawn(async { 7u32 });
        assert_eq!(last.id().get(), u64::MAX - 1);
        assert_eq!(block_on(last), Ok(7));

        let exhausted = runtime.spawn(async { 9u32 });
        assert_eq!(exhausted.id().get(), u64::MAX);
        assert_eq!(
            block_on(exhausted),
            Err(JoinError::Shutdown(TaskId(u64::MAX)))
        );
        assert_eq!(
            runtime.inner.next_id.load(Ordering::SeqCst),
            u64::MAX,
            "耗尽后计数器必须保持饱和，不得回绕"
        );

        let again = runtime.spawn(async {});
        assert_eq!(again.id().get(), u64::MAX);
        assert_eq!(block_on(again), Err(JoinError::Shutdown(TaskId(u64::MAX))));
        assert_eq!(runtime.active_tasks(), 0);
    }
}
