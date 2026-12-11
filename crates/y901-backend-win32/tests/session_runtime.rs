#![cfg(windows)]

//! Win32 运行期多窗口会话验收。
//!
//! 常规路径使用 forced-soft，避免测试把 D3D11 设备可用性误当成会话逻辑；
//! 没有桌面/建窗能力时写 `SKIP[ENV]`，不把“没跑”伪装成“通过”。

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use y901_backend_win32::Win32Runtime;
use y901_runtime::session::{
    SessionEvent, SessionHandle, SessionSpawner, SessionWindowFactory, WindowControlReceiver,
    WindowId,
};
use y901_runtime::{Host, Options, PlatformRuntime};
use y901_ui::{Command, Flex, UiTree};

static TEST_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

fn skip(reason: &str) {
    use std::io::Write as _;

    let path = std::env::temp_dir().join("y901-test-skips.txt");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|error| panic!("无法打开测试跳过标记 {}：{error}", path.display()));
    writeln!(file, "SKIP[ENV]: session_runtime {reason}")
        .unwrap_or_else(|error| panic!("无法写入测试跳过标记 {}：{error}", path.display()));
    eprintln!("SKIP[ENV]: session_runtime {reason}");
}

fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    WaitInitialWindows,
    CloseMiddle,
    WaitMiddleClosed,
    OpenFourth,
    WaitFourthOpened,
    Done,
}

struct SmokeState {
    phase: Phase,
    leader: Option<WindowId>,
    factory_ids: Vec<WindowId>,
    factory_threads: Vec<std::thread::ThreadId>,
    initial_ids: Vec<WindowId>,
    opened: Vec<WindowId>,
    closed: Vec<WindowId>,
    fourth: Option<WindowId>,
    middle: Option<WindowId>,
    session: Option<SessionHandle>,
    errors: Vec<String>,
}

impl SmokeState {
    fn new() -> Self {
        Self {
            phase: Phase::WaitInitialWindows,
            leader: None,
            factory_ids: Vec::new(),
            factory_threads: Vec::new(),
            initial_ids: Vec::new(),
            opened: Vec::new(),
            closed: Vec::new(),
            fourth: None,
            middle: None,
            session: None,
            errors: Vec::new(),
        }
    }

    fn become_leader(&mut self, id: WindowId) -> bool {
        match self.leader {
            Some(leader) => leader == id,
            None => {
                self.leader = Some(id);
                true
            }
        }
    }

    fn observe(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Opened { id } => self.opened.push(id),
            SessionEvent::Closed { id, error } => {
                self.closed.push(id);
                if let Some(error) = error {
                    self.errors.push(format!("窗口 {id}: {error}"));
                }
            }
            SessionEvent::OpenFailed { id, error } => {
                self.errors.push(format!("窗口 {id}: 打开失败: {error}"));
            }
            SessionEvent::FocusFailed { id, error } => {
                self.errors.push(format!("窗口 {id}: 聚焦失败: {error}"));
            }
            SessionEvent::CloseFailed { id, error } => {
                self.errors.push(format!("窗口 {id}: 关闭失败: {error}"));
            }
            SessionEvent::WindowUpdateFailed { id, error } => {
                self.errors
                    .push(format!("窗口 {id}: 窗口属性更新失败: {error}"));
            }
            SessionEvent::CloseVetoed { .. } | SessionEvent::Ended { .. } => {}
        }
    }

    fn fail(&mut self, session: &SessionHandle, error: String) {
        self.errors.push(error);
        let _ = session.quit();
        self.phase = Phase::Done;
    }

    fn advance(&mut self, driver: WindowId, session: &SessionHandle) {
        match self.phase {
            Phase::WaitInitialWindows => {
                if self.factory_ids.len() < 3 {
                    return;
                }
                self.initial_ids = self.factory_ids.clone();
                self.initial_ids.sort();
                self.phase = Phase::CloseMiddle;
            }
            Phase::CloseMiddle => {
                let Some(middle) = self.initial_ids.iter().copied().find(|id| *id != driver) else {
                    self.fail(session, "初始窗口不足三个".to_string());
                    return;
                };
                if let Err(error) = session.close(middle) {
                    self.fail(session, format!("关闭中间窗口 {middle} 失败: {error}"));
                    return;
                }
                self.middle = Some(middle);
                self.phase = Phase::WaitMiddleClosed;
            }
            Phase::WaitMiddleClosed => {
                let Some(middle) = self.middle else {
                    self.fail(session, "中间窗口没有 id".to_string());
                    return;
                };
                if !self.closed.contains(&middle) {
                    return;
                }
                self.phase = Phase::OpenFourth;
            }
            Phase::OpenFourth => {
                let fourth =
                    match session.open(Options::new("y901-session-dynamic-fourth", 180, 120)) {
                        Ok(id) => id,
                        Err(error) => {
                            self.fail(session, format!("动态 open 失败: {error}"));
                            return;
                        }
                    };
                self.fourth = Some(fourth);
                self.phase = Phase::WaitFourthOpened;
            }
            Phase::WaitFourthOpened => {
                let Some(fourth) = self.fourth else {
                    self.fail(session, "动态窗口没有 id".to_string());
                    return;
                };
                if !self.opened.contains(&fourth) {
                    return;
                }
                let middle = self.middle;
                let mut remaining = self.initial_ids.clone();
                remaining.push(fourth);
                for id in remaining {
                    if Some(id) == middle {
                        continue;
                    }
                    if let Err(error) = session.close(id) {
                        self.fail(session, format!("关闭剩余窗口 {id} 失败: {error}"));
                        return;
                    }
                }
                self.phase = Phase::Done;
            }
            Phase::Done => {}
        }
    }
}

struct SmokeHost {
    id: WindowId,
    session: SessionHandle,
    state: Arc<Mutex<SmokeState>>,
}

struct SessionNoopHost;

impl Host for SessionNoopHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

struct VetoOnceHost {
    close_requests: Arc<AtomicUsize>,
}

impl Host for VetoOnceHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        self.close_requests.fetch_add(1, Ordering::SeqCst) != 0
    }
}

struct VetoOncePerWindowHost {
    id: WindowId,
    close_requests: Arc<AtomicUsize>,
    vetoed: Arc<Mutex<HashSet<WindowId>>>,
}

impl Host for VetoOncePerWindowHost {
    fn idle(&mut self, _tree: &mut UiTree) {}

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }

    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        self.close_requests.fetch_add(1, Ordering::SeqCst);
        !self
            .vetoed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(self.id)
    }
}

struct AbortExitSpawner {
    inner: Win32Runtime,
    exits: Arc<AtomicUsize>,
}

impl SessionSpawner for AbortExitSpawner {
    fn spawn_session_window(
        &mut self,
        id: WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<SessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        let exits = Arc::clone(&self.exits);
        let on_exit = Box::new(move |result| {
            exits.fetch_add(1, Ordering::SeqCst);
            on_exit(result);
        });
        self.inner
            .spawn_session_window(id, options, session, make, control, on_exit)
    }
}

impl Host for SmokeHost {
    fn idle(&mut self, _tree: &mut UiTree) {
        let is_leader = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.become_leader(self.id)
        };
        if !is_leader {
            return;
        }

        let events = self.session.drain_events();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for event in events {
            state.observe(event);
        }
        state.advance(self.id, &self.session);
    }

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

fn collect_events(state: &mut SmokeState) -> (Vec<WindowId>, Vec<WindowId>) {
    let mut opened = state.opened.clone();
    let mut closed = state.closed.clone();
    if let Some(session) = state.session.as_ref() {
        for event in session.drain_events() {
            match event {
                SessionEvent::Opened { id } => opened.push(id),
                SessionEvent::Closed { id, .. } => closed.push(id),
                SessionEvent::OpenFailed { id, error } => {
                    state.errors.push(format!("窗口 {id}: 打开失败: {error}"));
                }
                SessionEvent::FocusFailed { id, error } => {
                    state.errors.push(format!("窗口 {id}: 聚焦失败: {error}"));
                }
                SessionEvent::CloseFailed { id, error } => {
                    state.errors.push(format!("窗口 {id}: 关闭失败: {error}"));
                }
                SessionEvent::WindowUpdateFailed { id, error } => {
                    state
                        .errors
                        .push(format!("窗口 {id}: 窗口属性更新失败: {error}"));
                }
                SessionEvent::CloseVetoed { .. } | SessionEvent::Ended { .. } => {}
            }
        }
    }
    (opened, closed)
}

fn wait_for_event(
    handle: &SessionHandle,
    seen: &mut Vec<SessionEvent>,
    timeout: Duration,
    mut predicate: impl FnMut(&SessionEvent) -> bool,
) -> SessionEvent {
    let deadline = Instant::now() + timeout;
    loop {
        seen.extend(handle.drain_events());
        if let Some(event) = seen.iter().find(|event| predicate(event)).cloned() {
            return event;
        }
        assert!(
            Instant::now() < deadline,
            "等待会话事件超时；已观察事件：{seen:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn empty_initial_run_session_is_a_noop() {
    let called = Arc::new(AtomicBool::new(false));
    let called_for_factory = Arc::clone(&called);
    let make: SessionWindowFactory = Box::new(move |_id, _options, _session| {
        called_for_factory.store(true, Ordering::SeqCst);
        panic!("空 initial 旧入口不得调用窗口工厂");
    });

    let mut runtime = Win32Runtime;
    runtime
        .run_session(Vec::new(), make)
        .expect("空 initial 旧入口必须直接成功返回");
    assert!(
        !called.load(Ordering::SeqCst),
        "空 initial 旧入口不得创建窗口或进入工厂"
    );
}

#[test]
fn session_spawns_dynamic_windows_and_returns_when_all_close() {
    let _guard = test_lock();
    let _force_soft = EnvGuard::set("Y901_FORCE_SOFT", "1");
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", "1.0");

    let state = Arc::new(Mutex::new(SmokeState::new()));
    let state_for_factory = Arc::clone(&state);
    let make: SessionWindowFactory = Box::new(move |id, _options, session| {
        {
            let mut state = state_for_factory
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.factory_ids.push(id);
            state.factory_threads.push(std::thread::current().id());
            if state.session.is_none() {
                state.session = Some(session.clone());
            }
        }
        let host = SmokeHost {
            id,
            session: session.clone(),
            state: Arc::clone(&state_for_factory),
        };
        (
            Box::new(host) as Box<dyn Host>,
            UiTree::new(Box::new(Flex::column(format!("session-root-{}", id.get())))),
        )
    });

    let initial = vec![
        Options::new("y901-session-initial-a", 220, 140),
        Options::new("y901-session-initial-b", 220, 140),
        Options::new("y901-session-initial-c", 220, 140),
    ];
    let (tx, rx) = mpsc::channel();
    let state_for_timeout = Arc::clone(&state);
    std::thread::spawn(move || {
        let mut runtime = Win32Runtime;
        let _ = tx.send(runtime.run_session(initial, make));
    });

    let result = match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(result) => result,
        Err(error) => {
            if let Some(session) = state_for_timeout
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .session
                .clone()
            {
                let _ = session.quit();
            }
            let factory_count = state_for_timeout
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .factory_ids
                .len();
            if factory_count < 3 {
                skip(&format!("会话在真实建窗阶段未启动三个初始窗口：{error}"));
                return;
            }
            panic!("run_session 未在超时内结束：{error}");
        }
    };

    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.factory_ids.len() < 3 && result.is_err() {
        skip(&format!(
            "真实建窗失败：{}",
            result.expect_err("前面已确认是 Err")
        ));
        return;
    }
    result.expect("真实窗口会话应正常结束");

    assert!(state.errors.is_empty(), "会话事件错误：{:?}", state.errors);
    assert_eq!(
        state.factory_ids.len(),
        4,
        "三个初始窗口 + 关闭中间后动态第四窗"
    );
    assert_eq!(
        state
            .factory_ids
            .iter()
            .copied()
            .collect::<HashSet<_>>()
            .len(),
        4,
        "WindowId 不得复用：{:?}",
        state.factory_ids
    );
    assert_eq!(
        state
            .factory_threads
            .iter()
            .copied()
            .collect::<HashSet<_>>()
            .len(),
        4,
        "每个会话窗口必须在独立线程创建"
    );
    assert_eq!(state.initial_ids.len(), 3);

    let fourth = state.fourth.expect("动态第四窗 id");
    let middle = state.middle.expect("中间窗口 id");
    assert!(
        !state.initial_ids.contains(&fourth),
        "动态窗口不能复用初始 id"
    );
    assert!(
        state.initial_ids.iter().all(|id| *id < fourth),
        "WindowId 必须单调递增"
    );

    let (opened, closed) = collect_events(&mut state);
    assert_eq!(
        opened.iter().copied().collect::<HashSet<_>>().len(),
        4,
        "Opened 事件中的 WindowId 不得重复：{opened:?}"
    );
    assert!(closed.contains(&middle), "中间窗口必须实际关闭：{closed:?}");
    assert!(
        closed.contains(&fourth),
        "动态第四窗必须实际关闭：{closed:?}"
    );
    for id in &state.initial_ids {
        assert!(closed.contains(id), "初始窗口 {id} 必须关闭：{closed:?}");
    }
}

#[test]
fn session_factory_panic_returns_error_with_window_id() {
    let _guard = test_lock();
    let _force_soft = EnvGuard::set("Y901_FORCE_SOFT", "1");
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", "1.0");

    let called = Arc::new(AtomicBool::new(false));
    let raw_id = Arc::new(AtomicU64::new(0));
    let session_slot = Arc::new(Mutex::new(None::<SessionHandle>));
    let called_for_factory = Arc::clone(&called);
    let raw_id_for_factory = Arc::clone(&raw_id);
    let session_for_factory = Arc::clone(&session_slot);
    let make: SessionWindowFactory = Box::new(move |id, _options, session| {
        called_for_factory.store(true, Ordering::SeqCst);
        raw_id_for_factory.store(id.get(), Ordering::SeqCst);
        *session_for_factory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(session);
        panic!("session factory boom");
    });

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut runtime = Win32Runtime;
        let _ =
            tx.send(runtime.run_session(vec![Options::new("y901-session-panic", 220, 140)], make));
    });

    let result = match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => result,
        Err(error) => {
            if let Some(session) = session_slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
            {
                let _ = session.quit();
            }
            if !called.load(Ordering::SeqCst) {
                skip(&format!("真实建窗阶段未进入工厂：{error}"));
                return;
            }
            panic!("工厂 panic 后会话未在超时内结束：{error}");
        }
    };

    if !called.load(Ordering::SeqCst) {
        skip(&format!(
            "真实建窗失败：{}",
            result.expect_err("工厂未调用时 run_session 必须报建窗错误")
        ));
        return;
    }

    let error = result.expect_err("工厂 panic 必须转成会话错误");
    let id = raw_id.load(Ordering::SeqCst);
    assert!(
        error.contains(&format!("WindowId({id})")),
        "错误必须带窗口 id：{error}"
    );
    assert!(
        error.contains("session factory boom"),
        "错误必须保留 panic 诊断：{error}"
    );
}

#[test]
fn session_close_veto_is_reported_once_then_next_close_exits() {
    let _guard = test_lock();
    let _force_soft = EnvGuard::set("Y901_FORCE_SOFT", "1");
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", "1.0");

    let close_requests = Arc::new(AtomicUsize::new(0));
    let requests_for_factory = Arc::clone(&close_requests);
    let (factory_tx, factory_rx) = mpsc::channel::<(WindowId, SessionHandle)>();
    let make: SessionWindowFactory = Box::new(move |id, _options, session| {
        let _ = factory_tx.send((id, session.clone()));
        (
            Box::new(VetoOnceHost {
                close_requests: Arc::clone(&requests_for_factory),
            }) as Box<dyn Host>,
            UiTree::new(Box::new(Flex::column("session-veto-root"))),
        )
    });

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let worker = std::thread::spawn(move || {
        let mut runtime = Win32Runtime;
        let result = runtime.run_session(vec![Options::new("y901-session-veto", 220, 140)], make);
        let _ = done_tx.send(result);
    });

    let (id, handle) = match factory_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => value,
        Err(error) => {
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
            worker.join().expect("会话线程不得 panic");
            skip(&format!("真实建窗阶段未交付会话句柄：{error}"));
            return;
        }
    };

    let mut events = Vec::new();
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Opened { id: opened } if *opened == id),
    );

    handle.close(id).expect("第一次 close 应入队");
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::CloseVetoed { id: vetoed } if *vetoed == id),
    );
    assert_eq!(
        close_requests.load(Ordering::SeqCst),
        1,
        "首次 close 必须只询问一次 Host"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::Closed { .. })),
        "Host 否决后窗口不得关闭：{events:?}"
    );
    assert!(
        matches!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "Host 否决后会话不得提前结束"
    );

    handle.close(id).expect("第二次 close 应入队");
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Closed { id: closed, .. } if *closed == id),
    );

    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("第二次 close 批准后会话应结束");
    worker.join().expect("会话线程不得 panic");
    result.expect("先否决后批准的真实会话应正常结束");
    events.extend(handle.drain_events());

    assert_eq!(
        close_requests.load(Ordering::SeqCst),
        2,
        "两次 close 必须各询问一次 Host"
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(event, SessionEvent::CloseVetoed { id: vetoed } if *vetoed == id)
            )
            .count(),
        1,
        "一次 Host 否决必须恰好上报一次 CloseVetoed：{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(event, SessionEvent::Closed { id: closed, .. } if *closed == id)
            )
            .count(),
        1,
        "最终关闭必须恰好上报一次 Closed：{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::Ended { .. }))
            .count(),
        1,
        "会话必须恰好上报一次 Ended：{events:?}"
    );
    assert!(
        events.iter().all(|event| !matches!(
            event,
            SessionEvent::OpenFailed { .. }
                | SessionEvent::CloseFailed { .. }
                | SessionEvent::FocusFailed { .. }
                | SessionEvent::WindowUpdateFailed { .. }
        )),
        "否决/批准关闭路径不得出现其它失败事件：{events:?}"
    );
}

#[test]
fn session_multiple_windows_report_each_close_veto_once() {
    let _guard = test_lock();
    let _force_soft = EnvGuard::set("Y901_FORCE_SOFT", "1");
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", "1.0");

    let close_requests = Arc::new(AtomicUsize::new(0));
    let vetoed = Arc::new(Mutex::new(HashSet::new()));
    let requests_for_factory = Arc::clone(&close_requests);
    let vetoed_for_factory = Arc::clone(&vetoed);
    let (factory_tx, factory_rx) = mpsc::channel::<(WindowId, SessionHandle)>();
    let make: SessionWindowFactory = Box::new(move |id, _options, session| {
        let _ = factory_tx.send((id, session.clone()));
        (
            Box::new(VetoOncePerWindowHost {
                id,
                close_requests: Arc::clone(&requests_for_factory),
                vetoed: Arc::clone(&vetoed_for_factory),
            }) as Box<dyn Host>,
            UiTree::new(Box::new(Flex::column(format!("session-veto-multi-{id}")))),
        )
    });

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let worker = std::thread::spawn(move || {
        let mut runtime = Win32Runtime;
        let result = runtime.run_session(
            vec![
                Options::new("y901-session-veto-multi-a", 220, 140),
                Options::new("y901-session-veto-multi-b", 220, 140),
            ],
            make,
        );
        let _ = done_tx.send(result);
    });

    let (first, handle) = match factory_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => value,
        Err(error) => {
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
            worker.join().expect("会话线程不得 panic");
            skip(&format!("真实建窗阶段未交付第一个窗口句柄：{error}"));
            return;
        }
    };
    let (second, _) = match factory_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => value,
        Err(error) => {
            let _ = handle.quit();
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
            worker.join().expect("会话线程不得 panic");
            skip(&format!("真实建窗阶段未交付第二个窗口句柄：{error}"));
            return;
        }
    };
    assert_ne!(first, second, "两个初始窗口必须具有不同 WindowId");

    let mut events = Vec::new();
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Opened { id } if *id == first),
    );
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Opened { id } if *id == second),
    );

    handle.close(first).expect("第一次关闭 A 应入队");
    handle.close(second).expect("第一次关闭 B 应入队");
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::CloseVetoed { id } if *id == first),
    );
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::CloseVetoed { id } if *id == second),
    );
    assert_eq!(
        close_requests.load(Ordering::SeqCst),
        2,
        "两个窗口首次关闭必须各询问一次 Host"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::Closed { .. })),
        "两个 Host 否决后任何窗口都不得关闭：{events:?}"
    );
    assert!(
        matches!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "两个 Host 否决后会话不得提前结束"
    );

    handle.close(first).expect("第二次关闭 A 应入队");
    handle.close(second).expect("第二次关闭 B 应入队");
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Closed { id, .. } if *id == first),
    );
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Closed { id, .. } if *id == second),
    );

    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("两个窗口第二次关闭批准后会话应结束");
    worker.join().expect("会话线程不得 panic");
    result.expect("双窗口先否决后批准的真实会话应正常结束");
    events.extend(handle.drain_events());

    assert_eq!(
        close_requests.load(Ordering::SeqCst),
        4,
        "两个窗口各两次关闭必须共询问 Host 四次"
    );
    for id in [first, second] {
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::CloseVetoed { id: vetoed } if *vetoed == id))
                .count(),
            1,
            "窗口 {id} 的一次否决必须恰好上报一次 CloseVetoed：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { id: closed, .. } if *closed == id))
                .count(),
            1,
            "窗口 {id} 的最终关闭必须恰好上报一次 Closed：{events:?}"
        );
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::Ended { .. }))
            .count(),
        1,
        "双窗口会话必须恰好上报一次 Ended：{events:?}"
    );
    assert!(
        events.iter().all(|event| !matches!(
            event,
            SessionEvent::OpenFailed { .. }
                | SessionEvent::CloseFailed { .. }
                | SessionEvent::FocusFailed { .. }
                | SessionEvent::WindowUpdateFailed { .. }
        )),
        "双窗口否决/批准路径不得出现其它失败事件：{events:?}"
    );
}

#[test]
fn coordinator_abort_calls_platform_on_exit_exactly_once() {
    let _guard = test_lock();
    let _force_soft = EnvGuard::set("Y901_FORCE_SOFT", "1");
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", "1.0");

    let exits = Arc::new(AtomicUsize::new(0));
    let factory_called = Arc::new(AtomicBool::new(false));
    let called_for_factory = Arc::clone(&factory_called);
    let make: SessionWindowFactory = Box::new(move |_id, _options, _session| {
        called_for_factory.store(true, Ordering::SeqCst);
        (
            Box::new(SessionNoopHost) as Box<dyn Host>,
            UiTree::new(Box::new(Flex::column("session-abort-exit-root"))),
        )
    });

    let exits_for_worker = Arc::clone(&exits);
    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut spawner = AbortExitSpawner {
            inner: Win32Runtime,
            exits: exits_for_worker,
        };
        let result = y901_runtime::run_session_with_handle_spawner(
            &mut spawner,
            vec![Options::new("y901-session-abort-exit", 220, 140)],
            make,
            Box::new(|_handle| panic!("intentional on_ready panic")),
        );
        let _ = done_tx.send(result);
    });

    let result = match done_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => result,
        Err(error) => panic!("Abort 会话未在 10s 内结束：{error}"),
    };
    worker.join().expect("会话线程不得 panic");
    if !factory_called.load(Ordering::SeqCst) {
        skip(&format!(
            "真实建窗阶段未进入工厂：{}",
            result.expect_err("未进入工厂时 run_session_with_handle 必须报错")
        ));
        return;
    }

    let error = result.expect_err("on_ready panic 必须让会话返回错误");
    assert!(
        error.contains("on_ready panic"),
        "错误必须保留 on_ready panic 诊断：{error}"
    );
    assert_eq!(
        exits.load(Ordering::SeqCst),
        1,
        "平台 Abort 路径的 on_exit 必须恰好调用一次"
    );
}

#[test]
fn empty_initial_run_session_with_handle_opens_and_closes_dynamic_window() {
    let _guard = test_lock();
    let _force_soft = EnvGuard::set("Y901_FORCE_SOFT", "1");
    let _dpi = EnvGuard::set("Y901_TEST_DPI_SCALE", "1.0");

    let session_slot = Arc::new(Mutex::new(None::<SessionHandle>));
    let slot_for_ready = Arc::clone(&session_slot);
    let (ready_tx, ready_rx) = mpsc::channel::<(SessionHandle, WindowId)>();
    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();

    let make: SessionWindowFactory = Box::new(move |_id, _options, _session| {
        (
            Box::new(SessionNoopHost) as Box<dyn Host>,
            UiTree::new(Box::new(Flex::column("session-empty-initial-root"))),
        )
    });

    let worker = std::thread::spawn(move || {
        let mut runtime = Win32Runtime;
        let result = runtime.run_session_with_handle(
            Vec::new(),
            make,
            Box::new(move |session| {
                *slot_for_ready
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(session.clone());
                let seed = session
                    .open(Options::new("y901-session-empty-seed", 220, 140))
                    .expect("on_ready 内必须能提交首个窗口请求");
                ready_tx
                    .send((session, seed))
                    .expect("测试线程必须接收空会话句柄");
            }),
        );
        let _ = done_tx.send(result);
    });

    let (handle, seed) = match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => value,
        Err(error) => {
            if let Some(session) = session_slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
            {
                let _ = session.quit();
            }
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
            panic!("空 initial run_session_with_handle 未在 10 秒内交付 on_ready 句柄：{error}");
        }
    };

    let mut events = Vec::new();
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Opened { id } if *id == seed),
    );

    let dynamic = handle
        .open(Options::new("y901-session-empty-dynamic", 220, 140))
        .expect("空 initial 会话必须允许后续 open");
    wait_for_event(
        &handle,
        &mut events,
        Duration::from_secs(5),
        |event| matches!(event, SessionEvent::Opened { id } if *id == dynamic),
    );

    handle.close(dynamic).expect("关闭动态窗口");
    handle.close(seed).expect("关闭 seed 窗口");

    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("关闭全部窗口后空 initial 会话必须返回");
    worker.join().expect("会话线程不得 panic");
    result.expect("空 initial 会话必须正常结束");

    events.extend(handle.drain_events());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::Opened { .. }))
            .count(),
        2,
        "seed 与外部动态窗口都必须产生 Opened：{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::Closed { .. }))
            .count(),
        2,
        "两个窗口都必须产生 Closed：{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::Ended { .. }))
            .count(),
        1,
        "会话结束必须恰好产生一次 Ended：{events:?}"
    );
    assert!(
        events.iter().all(|event| !matches!(
            event,
            SessionEvent::OpenFailed { .. }
                | SessionEvent::CloseFailed { .. }
                | SessionEvent::FocusFailed { .. }
                | SessionEvent::WindowUpdateFailed { .. }
        )),
        "正常路径不得出现打开/聚焦/属性更新失败：{events:?}"
    );
}
