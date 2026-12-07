//! 应用会话与运行期多窗口管理。
//!
//! 这一层只定义**平台无关**的窗口身份、请求与生命周期协调：
//! 后端负责真正建窗和跑帧循环，应用只通过 [`crate::session::SessionHandle`] 请求开窗、
//! 关窗、聚焦或退出。平台句柄（`HWND` / `XID` / canvas）不会出现在这里。
//!
//! 与会话相关的错误、窗口 id 和事件队列都属于**应用会话**，不是单个
//! `Host` 的私有状态；多个窗口可以共享同一个 [`crate::session::SessionHandle`]。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

use y901_ui::UiTree;

use crate::{Host, Options, Waker};

/// 应用会话内的稳定窗口身份。
///
/// 数值单调递增、会话内不复用。它不是线程下标，也不暴露 `HWND` / `XID`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(u64);

impl WindowId {
    /// 从原始值构造；`0` 保留给“无窗口”，返回 `None`。
    pub const fn from_raw(raw: u64) -> Option<Self> {
        if raw == 0 {
            None
        } else {
            Some(Self(raw))
        }
    }

    /// 原始值，仅供日志/持久化；组件不应依赖它做窗口路由。
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WindowId({})", self.0)
    }
}

/// 会话句柄操作失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionError {
    /// 会话已经退出，请求通道关闭。
    Closed,
    /// 窗口 id 不可用（例如 `WindowId` 已耗尽）。
    InvalidWindow(WindowId),
    /// 当前后端没有运行期窗口管理能力。
    Unsupported,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("窗口会话已结束"),
            Self::InvalidWindow(id) => write!(f, "无效窗口 id：{id}"),
            Self::Unsupported => f.write_str("当前后端不支持运行期多窗口会话"),
        }
    }
}

impl std::error::Error for SessionError {}

/// 应用可以提交的窗口生命周期请求。
///
/// 通常不必直接构造：用 [`SessionHandle`] 的 `open` / `close` / `focus` /
/// `quit` 方法。保留公开枚举是为了日志、测试和后续路由层复用。
#[derive(Clone, Debug)]
pub enum WindowRequest {
    /// 打开一个新窗口；`id` 必须由会话分配且尚未使用。
    Open {
        /// 新窗口身份。
        id: WindowId,
        /// 平台窗口参数。
        options: Box<Options>,
    },
    /// 请求关闭指定窗口；由目标窗口的 `Host::on_close_request` 最终裁决。
    Close(WindowId),
    /// 请求把指定窗口带到前台。
    Focus(WindowId),
    /// 请求关闭所有窗口并结束会话。
    Quit,
}

/// 会话生命周期事件（诊断与应用协调用）。
///
/// 事件进入 [`SessionHandle`] 共享队列；应用应只在一个协调点 `drain_events`，
/// 多个窗口同时消费会让彼此漏掉事件。队列有上限，满了丢弃最旧事件。
#[derive(Clone, Debug)]
pub enum SessionEvent {
    /// 后端已接受并启动了一个窗口线程。
    Opened {
        /// 窗口身份。
        id: WindowId,
    },
    /// 开窗在创建平台窗口或启动线程前失败。
    OpenFailed {
        /// 窗口身份。
        id: WindowId,
        /// 平台错误。
        error: String,
    },
    /// 窗口线程已经结束。
    Closed {
        /// 窗口身份。
        id: WindowId,
        /// `None` 表示正常关闭；`Some` 表示平台/宿主错误。
        error: Option<String>,
    },
    /// 聚焦请求没有送达目标窗口。
    FocusFailed {
        /// 窗口身份。
        id: WindowId,
        /// 失败原因。既包括控制动作没有送达窗口线程，也包括窗口线程调用
        /// 平台聚焦 API 后返回的错误。
        error: String,
    },
}

/// 会话句柄：可克隆，窗口 `Host` 与后台线程都可以保存它。
#[derive(Clone)]
pub struct SessionHandle {
    tx: Sender<SessionMessage>,
    next_id: Arc<AtomicU64>,
    events: Arc<Mutex<VecDeque<SessionEvent>>>,
}

impl SessionHandle {
    /// 打开一个窗口并立即返回它的稳定 id。
    ///
    /// 返回成功只表示请求已入队；平台建窗结果通过
    /// [`SessionEvent::Opened`] / [`SessionEvent::OpenFailed`] 观察。
    pub fn open(&self, options: Options) -> Result<WindowId, SessionError> {
        let id = self.allocate_id()?;
        self.send(WindowRequest::Open {
            id,
            options: Box::new(options),
        })?;
        Ok(id)
    }

    /// 请求关闭窗口。
    ///
    /// 目标窗口仍可通过 `Host::on_close_request` 否决；重复关闭同一 id 是幂等的。
    pub fn close(&self, id: WindowId) -> Result<(), SessionError> {
        self.send(WindowRequest::Close(id))
    }

    /// 请求把窗口带到前台。
    pub fn focus(&self, id: WindowId) -> Result<(), SessionError> {
        self.send(WindowRequest::Focus(id))
    }

    /// 请求结束整个会话。
    ///
    /// 这是“向所有窗口发送关闭请求”，不是强制终止；窗口仍可否决。
    pub fn quit(&self) -> Result<(), SessionError> {
        self.send(WindowRequest::Quit)
    }

    /// 取走共享事件队列中的事件。
    pub fn drain_events(&self) -> Vec<SessionEvent> {
        let mut queue = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.drain(..).collect()
    }

    fn send(&self, request: WindowRequest) -> Result<(), SessionError> {
        self.tx
            .send(SessionMessage::Request(Box::new(request)))
            .map_err(|_| SessionError::Closed)
    }

    fn allocate_id(&self) -> Result<WindowId, SessionError> {
        // `fetch_update` 在分配最后一个 u64 id 后把计数器留在 0 作为耗尽哨兵，
        // 后续调用永久返回 InvalidWindow，不会回绕复用 1..。
        let raw = self
            .next_id
            .fetch_update(
                Ordering::SeqCst,
                Ordering::SeqCst,
                |current| match current {
                    0 => None,
                    u64::MAX => Some(0),
                    id => Some(id + 1),
                },
            )
            .map_err(|exhausted| SessionError::InvalidWindow(WindowId(exhausted)))?;
        WindowId::from_raw(raw).ok_or(SessionError::InvalidWindow(WindowId(raw)))
    }

    fn record(&self, event: SessionEvent) {
        const MAX_EVENTS: usize = 256;
        let mut queue = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.len() == MAX_EVENTS {
            queue.pop_front();
        }
        queue.push_back(event);
    }
}

impl fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionHandle(<session>)")
    }
}

/// 会话窗口工厂：每个窗口线程内调用一次。
///
/// `Host` / `UiTree` 都不是 `Send`，所以必须在目标窗口线程里创建。工厂收到
/// 稳定的 `WindowId`、窗口参数与会话句柄；它不应保存平台窗口句柄。
pub type SessionWindowFactory =
    Box<dyn FnMut(WindowId, Options, SessionHandle) -> (Box<dyn Host>, UiTree) + Send>;

/// 窗口控制动作：由会话协调器送到目标窗口线程。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControlAction {
    /// 注入一次可否决的关闭请求。
    Close,
    /// 请求平台把窗口带到前台。
    Focus,
}

/// 运行循环每轮拉取窗口控制动作的接口。
///
/// 只有后端会话路径会实现/传入它；普通 `run_loop` 不产生额外开销。
pub trait WindowControlSource {
    /// 取走一个待执行动作；没有时返回 `None`。
    fn poll_control(&mut self) -> Option<WindowControlAction>;

    /// 记录后端聚焦失败；默认实现忽略。
    ///
    /// 只有会话接收器会把错误回写成 [`SessionEvent::FocusFailed`]；测试或
    /// 自定义控制源可以保持无操作。
    fn record_focus_failure(&mut self, _error: String) {}
}

struct ControlShared {
    waker: Mutex<Option<Arc<dyn Waker>>>,
}

impl ControlShared {
    fn wake(&self) {
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// 协调器持有的控制发送端。
pub(crate) struct WindowControlSender {
    tx: Sender<WindowControlAction>,
    shared: Arc<ControlShared>,
}

impl WindowControlSender {
    fn pair(id: WindowId, session: SessionHandle) -> (Self, WindowControlReceiver) {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(ControlShared {
            waker: Mutex::new(None),
        });
        (
            Self {
                tx,
                shared: Arc::clone(&shared),
            },
            WindowControlReceiver {
                rx,
                shared,
                id,
                session,
            },
        )
    }

    fn send(&self, action: WindowControlAction) -> bool {
        let sent = self.tx.send(action).is_ok();
        self.shared.wake();
        sent
    }
}

/// 目标窗口线程持有的控制接收端。
pub struct WindowControlReceiver {
    rx: Receiver<WindowControlAction>,
    shared: Arc<ControlShared>,
    id: WindowId,
    session: SessionHandle,
}

impl WindowControlReceiver {
    /// 注册窗口唤醒器；协调器发送 Close/Focus 后会调用它打断阻塞等待。
    pub fn set_waker(&self, waker: Arc<dyn Waker>) {
        *self
            .shared
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(waker);
    }
}

impl WindowControlSource for WindowControlReceiver {
    fn poll_control(&mut self) -> Option<WindowControlAction> {
        self.rx.try_recv().ok()
    }

    fn record_focus_failure(&mut self, error: String) {
        self.session
            .record(SessionEvent::FocusFailed { id: self.id, error });
    }
}

/// 后端实现：把会话请求真正变成一个平台窗口线程。
///
/// `on_exit` 必须在线程结束（包括 panic）时恰好调用一次；协调器依赖它
/// 判断最后一个窗口是否退出。
pub trait SessionSpawner {
    /// 启动一个窗口线程。
    fn spawn_session_window(
        &mut self,
        id: WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<SessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String>;
}

enum SessionMessage {
    Request(Box<WindowRequest>),
    Exited {
        id: WindowId,
        result: Result<(), String>,
    },
}

struct Coordinator<'a, S: SessionSpawner> {
    spawner: &'a mut S,
    make: Arc<Mutex<SessionWindowFactory>>,
    tx: Sender<SessionMessage>,
    handle: SessionHandle,
    live: HashMap<WindowId, WindowControlSender>,
    threads: Vec<std::thread::JoinHandle<Result<(), String>>>,
    errors: Vec<String>,
    quitting: bool,
}

impl<S: SessionSpawner> Coordinator<'_, S> {
    fn alloc_id(&self) -> Result<WindowId, String> {
        self.handle.allocate_id().map_err(|error| error.to_string())
    }

    fn spawn(&mut self, id: WindowId, options: Options) {
        if self.quitting {
            self.handle.record(SessionEvent::OpenFailed {
                id,
                error: "会话正在退出".to_string(),
            });
            return;
        }
        let (control_tx, control_rx) = WindowControlSender::pair(id, self.handle.clone());
        let exit_tx = self.tx.clone();
        let on_exit: Box<dyn FnOnce(Result<(), String>) + Send> = Box::new(move |result| {
            let _ = exit_tx.send(SessionMessage::Exited { id, result });
        });
        match self.spawner.spawn_session_window(
            id,
            options,
            self.handle.clone(),
            Arc::clone(&self.make),
            control_rx,
            on_exit,
        ) {
            Ok(thread) => {
                self.live.insert(id, control_tx);
                self.threads.push(thread);
                self.handle.record(SessionEvent::Opened { id });
            }
            Err(error) => {
                self.errors.push(format!("窗口 {id}: {error}"));
                self.handle.record(SessionEvent::OpenFailed { id, error });
            }
        }
    }

    fn request(&mut self, request: WindowRequest) {
        match request {
            WindowRequest::Open { id, options } => self.spawn(id, *options),
            WindowRequest::Close(id) => {
                if let Some(control) = self.live.get(&id) {
                    let _ = control.send(WindowControlAction::Close);
                }
            }
            WindowRequest::Focus(id) => match self.live.get(&id) {
                Some(control) => {
                    if !control.send(WindowControlAction::Focus) {
                        self.handle.record(SessionEvent::FocusFailed {
                            id,
                            error: "窗口控制通道已关闭".to_string(),
                        });
                    }
                }
                None => self.handle.record(SessionEvent::FocusFailed {
                    id,
                    error: "窗口不存在或已经关闭".to_string(),
                }),
            },
            WindowRequest::Quit => {
                self.quitting = true;
                for control in self.live.values() {
                    let _ = control.send(WindowControlAction::Close);
                }
            }
        }
    }

    fn exited(&mut self, id: WindowId, result: Result<(), String>) {
        self.live.remove(&id);
        if let Err(error) = &result {
            self.errors.push(format!("窗口 {id}: {error}"));
        }
        self.handle.record(SessionEvent::Closed {
            id,
            error: result.err(),
        });
    }

    fn finish(mut self) -> Result<(), String> {
        for thread in self.threads {
            if thread.join().is_err() {
                self.errors.push("窗口线程 panic".to_string());
            }
        }
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self.errors.join("; "))
        }
    }
}

/// 用给定后端 spawner 运行一次应用会话。
///
/// 这是 `PlatformRuntime::run_session` 的共享实现：初始窗口由
/// `initial` 提供，之后应用可以继续通过会话句柄开窗。所有窗口关闭后返回；
/// 任何窗口错误会聚合到最终 `Err`，但不会提前杀死其他窗口。
///
/// `initial` 为空时直接返回 `Ok(())`（没有可用的会话句柄，因此不能后续开窗）。
pub fn run_with_spawner<S: SessionSpawner>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: SessionWindowFactory,
) -> Result<(), String> {
    if initial.is_empty() {
        return Ok(());
    }
    let (tx, rx) = mpsc::channel();
    let next_id = Arc::new(AtomicU64::new(1));
    let events = Arc::new(Mutex::new(VecDeque::new()));
    let handle = SessionHandle {
        tx: tx.clone(),
        next_id,
        events,
    };
    let mut coordinator = Coordinator {
        spawner,
        make: Arc::new(Mutex::new(make)),
        tx,
        handle,
        live: HashMap::new(),
        threads: Vec::new(),
        errors: Vec::new(),
        quitting: false,
    };

    for options in initial {
        match coordinator.alloc_id() {
            Ok(id) => coordinator.spawn(id, options),
            Err(error) => coordinator.errors.push(error),
        }
    }
    if coordinator.live.is_empty() {
        return coordinator.finish();
    }

    loop {
        match rx.recv() {
            Ok(SessionMessage::Request(request)) => coordinator.request(*request),
            Ok(SessionMessage::Exited { id, result }) => coordinator.exited(id, result),
            Err(_) => {
                coordinator
                    .errors
                    .push("窗口会话消息通道意外关闭".to_string());
                break;
            }
        }
        if coordinator.live.is_empty() {
            // 最后一个窗口退出前可能已经排队了 Open；先清空队列再决定是否结束。
            loop {
                match rx.try_recv() {
                    Ok(SessionMessage::Request(request)) => coordinator.request(*request),
                    Ok(SessionMessage::Exited { id, result }) => coordinator.exited(id, result),
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
                }
            }
            if coordinator.live.is_empty() {
                break;
            }
        }
    }
    coordinator.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;
    use y901_ui::{Command, UiTree, Widget};

    struct NoopHost;

    impl Host for NoopHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    struct NoopWidget;

    impl Widget for NoopWidget {
        fn id(&self) -> &str {
            "root"
        }

        fn measure(
            &mut self,
            _m: &dyn y901_ui::TextMetrics,
            c: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            c.constrain(y901_ui::Size::new(10.0, 10.0))
        }

        fn arrange(
            &mut self,
            _rect: y901_ui::Rect,
            _m: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> y901_ui::Rect {
            y901_ui::Rect::ZERO
        }

        fn event(
            &mut self,
            _c: &mut y901_ui::EventCtx,
            _e: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            y901_ui::EventResult::Ignored
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn semantics(&self) -> y901_ui::Semantics {
            y901_ui::Semantics::default()
        }
    }

    struct FakeSpawner {
        sessions: Sender<SessionHandle>,
    }

    impl SessionSpawner for FakeSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            mut control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let tx = self.sessions.clone();
            Ok(std::thread::spawn(move || {
                let _ = tx.send(session);
                loop {
                    match control.poll_control() {
                        Some(WindowControlAction::Close) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Some(WindowControlAction::Focus) => {}
                        None => std::thread::sleep(std::time::Duration::from_millis(5)),
                    }
                }
            }))
        }
    }

    #[test]
    fn window_ids_are_unique_and_not_reused() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
            events: Arc::new(Mutex::new(VecDeque::new())),
        };
        let a = handle.open(Options::default()).expect("open a");
        let b = handle.open(Options::default()).expect("open b");
        assert!(a.get() < b.get());
        assert_ne!(a, b);
    }

    #[test]
    fn window_id_exhaustion_is_sticky_and_never_reuses_ids() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle {
            tx,
            next_id: Arc::new(AtomicU64::new(u64::MAX)),
            events: Arc::new(Mutex::new(VecDeque::new())),
        };

        let last = handle.open(Options::default()).expect("最后一个 id");
        assert_eq!(last.get(), u64::MAX);
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::InvalidWindow(id)) if id.get() == 0
        ));
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::InvalidWindow(id)) if id.get() == 0
        ));
    }

    #[test]
    fn dynamic_close_ends_session_and_exposes_events() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let make: SessionWindowFactory = Box::new(|_id, _options, _session| {
            (
                Box::new(NoopHost) as Box<dyn Host>,
                UiTree::new(Box::new(NoopWidget)),
            )
        });
        let worker = std::thread::spawn(move || {
            run_with_spawner(&mut spawner, vec![Options::default()], make)
        });
        let handle = session_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("fake spawner must publish the session handle");
        let second = handle.open(Options::default()).expect("open second");
        handle.close(second).expect("close second");
        let first = handle
            .drain_events()
            .iter()
            .find_map(|event| match event {
                SessionEvent::Opened { id } => Some(*id),
                _ => None,
            })
            .expect("first opened event");
        handle.close(first).expect("close first");
        worker
            .join()
            .expect("session worker")
            .expect("session should close cleanly");
    }

    #[test]
    fn quit_closes_live_windows_and_rejects_late_open() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let make: SessionWindowFactory = Box::new(|_id, _options, _session| {
            (
                Box::new(NoopHost) as Box<dyn Host>,
                UiTree::new(Box::new(NoopWidget)),
            )
        });
        let worker = std::thread::spawn(move || {
            run_with_spawner(
                &mut spawner,
                vec![Options::default(), Options::default()],
                make,
            )
        });
        let handle = session_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("fake spawner must publish the session handle");

        handle.quit().expect("quit request");
        let late = handle
            .open(Options::default())
            .expect("late open request must reach the coordinator");
        worker
            .join()
            .expect("session worker")
            .expect("quit should close both windows cleanly");

        let events = handle.drain_events();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::OpenFailed { id, .. } if *id == late)),
            "quit 后到达的 open 必须产生 OpenFailed：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            2,
            "quit 必须关闭两个存活窗口：{events:?}"
        );
    }

    #[test]
    fn event_queue_is_bounded_and_drops_oldest() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
            events: Arc::new(Mutex::new(VecDeque::new())),
        };

        for raw in 1..=257 {
            handle.record(SessionEvent::Opened {
                id: WindowId::from_raw(raw).expect("非零 id"),
            });
        }
        let events = handle.drain_events();
        assert_eq!(events.len(), 256);
        assert!(matches!(
            events.first(),
            Some(SessionEvent::Opened { id }) if id.get() == 2
        ));
        assert!(matches!(
            events.last(),
            Some(SessionEvent::Opened { id }) if id.get() == 257
        ));
    }

    #[test]
    fn session_control_receiver_records_focus_failure_with_its_window_id() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
            events: Arc::new(Mutex::new(VecDeque::new())),
        };
        let id = WindowId::from_raw(7).expect("非零 id");
        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());

        control.record_focus_failure("平台拒绝聚焦".to_string());

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::FocusFailed { id: event_id, error }]
                    if *event_id == id && error == "平台拒绝聚焦"
            ),
            "控制源必须把平台错误写成带 WindowId 的 FocusFailed：{events:?}"
        );
    }
}
