#![cfg(windows)]

//! Win32 运行期多窗口会话验收。
//!
//! 常规路径使用 forced-soft，避免测试把 D3D11 设备可用性误当成会话逻辑；
//! 没有桌面/建窗能力时写 `SKIP[ENV]`，不把“没跑”伪装成“通过”。

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use y901_backend_win32::Win32Runtime;
use y901_runtime::session::{SessionEvent, SessionHandle, SessionWindowFactory, WindowId};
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
            }
        }
    }
    (opened, closed)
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
