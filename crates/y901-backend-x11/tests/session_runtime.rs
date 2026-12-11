#![cfg(target_os = "linux")]
//! X11 会话运行期测试。
//!
//! 无 X 的契约测试默认运行；真实建窗/动态开关窗测试需要 X server，
//! 用 `xvfb-run -a cargo test -p y901-backend-x11 --test session_runtime -- --ignored`。

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use y901_backend_x11::conn::{Connection, PointerGrabStatus};
use y901_backend_x11::encode::encode_net_active_window_event;
use y901_backend_x11::runtime::X11Runtime;
use y901_backend_x11::window::{CreateArgs, X11Window};
use y901_render::soft::SoftBackend;
use y901_runtime::session::{
    SessionEvent, SessionHandle, SessionSpawner, SessionWindowFactory, WindowControlReceiver,
    WindowId,
};
use y901_runtime::window::WindowBackend;
use y901_runtime::{Host, Options, PlatformRuntime};
use y901_ui::layout::LayoutCache;
use y901_ui::{
    Color, Command, Constraints, Flex, Rect, RenderCtx, Semantics, Size, TextMetrics, UiTree,
    Widget,
};

static X_SERVER_LOCK: Mutex<()> = Mutex::new(());

struct NoopHost;

impl Host for NoopHost {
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
    inner: X11Runtime,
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

fn noop_tree() -> UiTree {
    UiTree::new(Box::new(Flex::column("session-runtime-root")))
}

struct SessionPopupWidget {
    rect: Rect,
}

impl Widget for SessionPopupWidget {
    fn id(&self) -> &str {
        "session-runtime-popup"
    }

    fn measure(
        &mut self,
        _metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        Size::new(constraints.max.w + 80.0, constraints.max.h + 80.0)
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

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        ctx.fill_rect(self.rect, Color::from_rgb8(40, 80, 120));
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
}

struct SessionPopupHost {
    opened: bool,
}

impl Host for SessionPopupHost {
    fn idle(&mut self, tree: &mut UiTree) {
        if self.opened {
            return;
        }
        self.opened = true;
        let viewport = tree.viewport();
        let anchor = Rect::new(
            (viewport.w - 2.0).max(0.0),
            (viewport.h - 2.0).max(0.0),
            2.0,
            2.0,
        );
        let _ = tree.open_popup(Box::new(SessionPopupWidget { rect: Rect::ZERO }), anchor);
    }

    fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
        false
    }
}

fn soft_for(w: u16, h: u16, size: f32) -> SoftBackend {
    let (cw, ch) = y901_render::cell_metrics_for(size);
    let cell = Size::new(cw, ch);
    let path = y901_render::default_test_font_path();
    let engine = y901_render::MyFontEngine::new(
        y901_render::load_font(&path).expect("字体可读"),
        size,
        cell,
    )
    .expect("字形引擎");
    SoftBackend::new(w as u32, h as u32, Box::new(engine), cell, None).expect("软光栅器")
}

fn build_window(title: &str) -> X11Window {
    let display = std::env::var("DISPLAY").expect("DISPLAY");
    X11Window::create(CreateArgs {
        display: &display,
        width: 240,
        height: 160,
        title,
        soft: soft_for(240, 160, 15.0),
        fullscreen: false,
    })
    .expect("建窗")
}

#[test]
fn empty_session_is_a_noop_without_starting_a_window_or_x_server() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_factory = Arc::clone(&calls);
    let make: y901_runtime::session::SessionWindowFactory =
        Box::new(move |_id, _options, _session| {
            calls_in_factory.fetch_add(1, Ordering::SeqCst);
            (Box::new(NoopHost) as Box<dyn Host>, noop_tree())
        });

    let mut runtime = X11Runtime;
    runtime
        .run_session(Vec::new(), make)
        .expect("空初始窗口列表必须直接成功返回");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "没有初始窗口时不得调用窗口工厂，也不得要求 DISPLAY"
    );
}

#[test]
fn net_active_window_event_matches_ewmh_application_request() {
    const WINDOW: u32 = 0x0123_4567;
    const ATOM: u32 = 0x7654_3210;

    let event = encode_net_active_window_event(WINDOW, ATOM);
    assert_eq!(event[0], 33, "必须是 ClientMessage");
    assert_eq!(event[1], 32, "ClientMessage format 必须是 32");
    assert_eq!(u32::from_ne_bytes(event[4..8].try_into().unwrap()), WINDOW);
    assert_eq!(u32::from_ne_bytes(event[8..12].try_into().unwrap()), ATOM);
    assert_eq!(
        u32::from_ne_bytes(event[12..16].try_into().unwrap()),
        1,
        "data[0] 必须是 source indication = application"
    );
    assert_eq!(
        u32::from_ne_bytes(event[16..20].try_into().unwrap()),
        0,
        "data[1] 必须是 CurrentTime"
    );
}

#[test]
#[ignore = "需要 X server + xdotool；用 xvfb-run -a cargo test ... -- --ignored 运行"]
fn request_focus_switches_x11_input_focus() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if std::process::Command::new("xdotool")
        .arg("version")
        .output()
        .is_err()
    {
        eprintln!("[SKIP] 缺少 xdotool，无法读取实际 input focus");
        return;
    }

    let mut first = build_window("y901-focus-a");
    let mut second = build_window("y901-focus-b");

    second.request_focus().expect("第二个窗口应能取得焦点");
    let focused = queried_focus();
    assert_eq!(focused, second.wid, "request_focus 后焦点应属于 B");

    first.request_focus().expect("第一个窗口应能取得焦点");
    let focused = queried_focus();
    assert_eq!(focused, first.wid, "request_focus 后焦点应切换回 A");
}

fn queried_focus() -> u32 {
    let output = std::process::Command::new("xdotool")
        .arg("getwindowfocus")
        .output()
        .expect("xdotool getwindowfocus");
    assert!(
        output.status.success(),
        "xdotool getwindowfocus 失败：{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("xdotool 应输出十进制窗口 id")
}

fn wait_for_opened(
    handle: &SessionHandle,
    expected: WindowId,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            match event {
                SessionEvent::Opened { id } if id == expected => return Ok(()),
                SessionEvent::OpenFailed { id, error } if id == expected => {
                    return Err(format!("窗口 {id} 打开失败：{error}"));
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(format!("等待窗口 {expected} 打开超时"))
}

fn wait_for_closed(
    handle: &SessionHandle,
    expected: WindowId,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            match event {
                SessionEvent::Closed { id, error } if id == expected => {
                    return match error {
                        None => Ok(()),
                        Some(error) => Err(format!("窗口 {id} 关闭时报错：{error}")),
                    };
                }
                SessionEvent::OpenFailed { id, error } if id == expected => {
                    return Err(format!("窗口 {id} 打开失败：{error}"));
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(format!("等待窗口 {expected} 关闭超时"))
}

fn wait_for_session_event(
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

fn root_children(observer: &mut Connection, root: u32) -> Vec<u32> {
    observer
        .query_tree(root)
        .expect("查询根窗口 children")
        .children
}

struct TestAtoms {
    wm_name: u32,
    net_client_list: u32,
}

impl TestAtoms {
    fn new(observer: &mut Connection) -> Self {
        Self {
            wm_name: intern_atom(observer, b"WM_NAME"),
            net_client_list: intern_atom(observer, b"_NET_CLIENT_LIST"),
        }
    }
}

fn intern_atom(observer: &mut Connection, name: &[u8]) -> u32 {
    observer
        .send(&y901_backend_x11::encode::encode_intern_atom(name, false))
        .expect("发送 InternAtom");
    observer.flush().expect("flush InternAtom");
    observer.read_reply_u32().expect("读取 InternAtom")
}

fn window_title(observer: &mut Connection, wid: u32, wm_name: u32) -> Option<String> {
    let (format, data) = observer
        .get_property_all(wid, wm_name, 0, false, 4096)
        .ok()?;
    if format != 8 || data.is_empty() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&data)
            .trim_end_matches('\0')
            .to_string(),
    )
}

/// 返回 `(client_wid, has_ewmh_client_list)`。
///
/// Openbox 等真实 WM 会把客户窗口记录到根窗口的 `_NET_CLIENT_LIST`；裸 Xvfb
/// 没有这个属性，因此退回扫描根窗口的直接子节点。不能把 WM frame 当成客户窗口：
/// 标题只属于客户窗口。
fn find_window_by_title(
    observer: &mut Connection,
    root: u32,
    atoms: &TestAtoms,
    title: &str,
) -> Option<(u32, bool)> {
    let (format, data) = observer
        .get_property_all(root, atoms.net_client_list, 0, false, 1 << 20)
        .unwrap_or((0, Vec::new()));
    let has_client_list = format == 32;
    let candidates: Vec<u32> = if has_client_list {
        data.chunks_exact(4)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .collect()
    } else {
        root_children(observer, root)
    };
    candidates.into_iter().find_map(|wid| {
        (window_title(observer, wid, atoms.wm_name).as_deref() == Some(title))
            .then_some((wid, has_client_list))
    })
}

fn root_ancestor(observer: &mut Connection, root: u32, wid: u32) -> Option<u32> {
    let mut current = wid;
    for _ in 0..64 {
        let tree = observer.query_tree(current).ok()?;
        if tree.parent == 0 || tree.parent == root {
            return Some(current);
        }
        current = tree.parent;
    }
    None
}

/// 等标题出现，并返回 `(客户窗口, 根窗口下的 frame/客户窗口)`。
///
/// 有 EWMH client list 时，Openbox 可能先登记客户窗口、再完成 reparent；
/// 因此必须等根祖先从客户窗口变成 frame，避免把 reparent 的瞬间当成最终状态。
fn wait_for_titled_window(
    observer: &mut Connection,
    root: u32,
    atoms: &TestAtoms,
    title: &str,
    timeout: Duration,
) -> (u32, u32) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some((client, has_client_list)) = find_window_by_title(observer, root, atoms, title)
        {
            if let Some(frame) = root_ancestor(observer, root, client) {
                if !has_client_list || frame != client {
                    return (client, frame);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("等待标题为 {title:?} 的客户窗口超时");
}

fn is_override_redirect(observer: &mut Connection, wid: u32) -> bool {
    observer
        .get_window_attributes(wid)
        .map(|attributes| attributes.override_redirect && attributes.map_state == 2)
        .unwrap_or(false)
}

fn prune_known_popups(observer: &mut Connection, root: u32, known: &mut HashSet<u32>) {
    let children: HashSet<u32> = root_children(observer, root).into_iter().collect();
    known.retain(|wid| children.contains(wid));
}

/// 等一个新的、根窗口直属的 override-redirect 表面出现。
///
/// 旧原生弹层可能在打开新窗口时因焦点转移被产品正常关闭；因此不能要求旧 XID
/// 继续存在，只能要求“本次窗口产生了新的覆盖重定向表面”，并把它从已知集合排除。
fn wait_for_new_popup(
    observer: &mut Connection,
    root: u32,
    children_before: &HashSet<u32>,
    known_popups: &HashSet<u32>,
    label: &str,
    timeout: Duration,
) -> u32 {
    let deadline = Instant::now() + timeout;
    let mut last = Vec::new();
    while Instant::now() < deadline {
        let children = root_children(observer, root);
        last = children
            .into_iter()
            .filter(|wid| !children_before.contains(wid) && !known_popups.contains(wid))
            .filter(|wid| is_override_redirect(observer, *wid))
            .collect();
        if last.len() == 1 {
            return last[0];
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{label} 超时：未找到唯一的根窗口 override-redirect 表面，候选={last:?}");
}

fn wait_for_known_root_state(
    observer: &mut Connection,
    root: u32,
    children_before: &HashSet<u32>,
    known_frames: &HashSet<u32>,
    known_popups: &mut HashSet<u32>,
    label: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut unexpected = Vec::new();
    while Instant::now() < deadline {
        prune_known_popups(observer, root, known_popups);
        unexpected = root_children(observer, root)
            .into_iter()
            .filter(|wid| !children_before.contains(wid))
            .filter(|wid| !known_frames.contains(wid) && !known_popups.contains(wid))
            .collect();
        if unexpected.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{label} 超时：根窗口仍有未登记子窗口 {unexpected:?}");
}

fn wait_for_root_children(
    observer: &mut Connection,
    root: u32,
    label: &str,
    mut accept: impl FnMut(&[u32]) -> bool,
) -> Vec<u32> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut actual = Vec::new();
    while Instant::now() < deadline {
        actual = root_children(observer, root);
        if accept(&actual) {
            return actual;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{label} 超时：root children 未到预期状态，actual={actual:?}");
}

fn assert_xid_gone(observer: &mut Connection, wid: u32, label: &str) {
    for _ in 0..40 {
        if observer.query_pointer(wid).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{label} 的 XID 0x{wid:X} 仍然有效");
}

fn pointer_grab_is_available(observer: &mut Connection, wid: u32) -> bool {
    for _ in 0..40 {
        match observer.grab_pointer(wid).expect("观察连接请求指针抓取") {
            PointerGrabStatus::Success => {
                observer.ungrab_pointer().expect("观察连接释放指针抓取");
                let errors = observer.sync().expect("同步观察连接 UngrabPointer");
                assert!(errors.is_empty(), "UngrabPointer 报错：{errors:?}");
                return true;
            }
            PointerGrabStatus::AlreadyGrabbed => {
                std::thread::sleep(Duration::from_millis(5));
            }
            status => panic!("指针抓取状态异常：{status:?}"),
        }
    }
    false
}

#[test]
#[ignore = "需要 X server；用 xvfb-run -a cargo test ... -- --ignored 运行"]
fn session_dynamically_opens_and_closes_windows() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let (factory_tx, factory_rx) = mpsc::channel::<(WindowId, SessionHandle)>();
    let make: y901_runtime::session::SessionWindowFactory =
        Box::new(move |id, _options, session| {
            let _ = factory_tx.send((id, session));
            (Box::new(NoopHost) as Box<dyn Host>, noop_tree())
        });

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let runner = std::thread::spawn(move || {
        let mut runtime = X11Runtime;
        let result = runtime.run_session(vec![Options::new("y901-session-a", 320, 200)], make);
        let _ = done_tx.send(result);
    });

    let (first, handle) = factory_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("首个会话窗口应在 X server 上完成工厂调用");
    wait_for_opened(&handle, first, Duration::from_secs(2)).expect("首个窗口应产生 Opened 事件");

    let second = handle
        .open(Options::new("y901-session-b", 280, 180))
        .expect("运行期 open 请求应入队");
    wait_for_opened(&handle, second, Duration::from_secs(2)).expect("动态窗口应产生 Opened 事件");

    handle.close(second).expect("关闭第二个窗口");
    handle.close(first).expect("关闭第一个窗口");

    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("两个窗口关闭后会话应结束");
    runner.join().expect("会话线程不得 panic");
    result.expect("会话应正常结束");
}

#[test]
#[ignore = "需要 X server；用 xvfb-run -a cargo test -p y901-backend-x11 --test session_runtime -- --ignored 运行"]
fn session_close_veto_is_reported_once_then_next_close_exits() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let close_requests = Arc::new(AtomicUsize::new(0));
    let requests_for_factory = Arc::clone(&close_requests);
    let (factory_tx, factory_rx) = mpsc::channel::<(WindowId, SessionHandle)>();
    let make: y901_runtime::session::SessionWindowFactory =
        Box::new(move |id, _options, session| {
            let _ = factory_tx.send((id, session.clone()));
            (
                Box::new(VetoOnceHost {
                    close_requests: Arc::clone(&requests_for_factory),
                }) as Box<dyn Host>,
                noop_tree(),
            )
        });

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let runner = std::thread::spawn(move || {
        let mut runtime = X11Runtime;
        let result = runtime.run_session(vec![Options::new("y901-session-veto", 240, 160)], make);
        let _ = done_tx.send(result);
    });

    let (id, handle) = factory_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("会话窗口应交付真实会话句柄");
    let mut events = Vec::new();
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::Opened { id: opened } if *opened == id),
    );

    handle.close(id).expect("第一次 close 应入队");
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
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
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::Closed { id: closed, .. } if *closed == id),
    );
    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("第二次 close 批准后会话应结束");
    runner.join().expect("会话线程不得 panic");
    result.expect("先否决后批准的真实 X11 会话应正常结束");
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
#[ignore = "需要 X server；用 xvfb-run -a cargo test -p y901-backend-x11 --test session_runtime -- --ignored 运行"]
fn session_multiple_windows_report_each_close_veto_once() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let close_requests = Arc::new(AtomicUsize::new(0));
    let vetoed = Arc::new(Mutex::new(HashSet::new()));
    let requests_for_factory = Arc::clone(&close_requests);
    let vetoed_for_factory = Arc::clone(&vetoed);
    let (factory_tx, factory_rx) = mpsc::channel::<(WindowId, SessionHandle)>();
    let make: y901_runtime::session::SessionWindowFactory =
        Box::new(move |id, _options, session| {
            let _ = factory_tx.send((id, session.clone()));
            (
                Box::new(VetoOncePerWindowHost {
                    id,
                    close_requests: Arc::clone(&requests_for_factory),
                    vetoed: Arc::clone(&vetoed_for_factory),
                }) as Box<dyn Host>,
                noop_tree(),
            )
        });

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let runner = std::thread::spawn(move || {
        let mut runtime = X11Runtime;
        let result = runtime.run_session(
            vec![
                Options::new("y901-session-veto-multi-a", 240, 160),
                Options::new("y901-session-veto-multi-b", 240, 160),
            ],
            make,
        );
        let _ = done_tx.send(result);
    });

    let (first, handle) = factory_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("第一个会话窗口应交付真实会话句柄");
    let (second, _) = factory_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("第二个会话窗口应交付真实会话句柄");
    assert_ne!(first, second, "两个初始窗口必须具有不同 WindowId");

    let mut events = Vec::new();
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::Opened { id } if *id == first),
    );
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::Opened { id } if *id == second),
    );

    handle.close(first).expect("第一次关闭 A 应入队");
    handle.close(second).expect("第一次关闭 B 应入队");
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::CloseVetoed { id } if *id == first),
    );
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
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
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::Closed { id, .. } if *id == first),
    );
    wait_for_session_event(
        &handle,
        &mut events,
        Duration::from_secs(2),
        |event| matches!(event, SessionEvent::Closed { id, .. } if *id == second),
    );

    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("两个窗口第二次关闭批准后会话应结束");
    runner.join().expect("会话线程不得 panic");
    result.expect("双窗口先否决后批准的真实 X11 会话应正常结束");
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
#[ignore = "需要 X server；用 xvfb-run -a cargo test -p y901-backend-x11 --test session_runtime -- --include-ignored 运行"]
fn coordinator_abort_calls_platform_on_exit_exactly_once() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let exits = Arc::new(AtomicUsize::new(0));
    let factory_called = Arc::new(AtomicBool::new(false));
    let called_for_factory = Arc::clone(&factory_called);
    let make: SessionWindowFactory = Box::new(move |_id, _options, _session| {
        called_for_factory.store(true, Ordering::SeqCst);
        (Box::new(NoopHost) as Box<dyn Host>, noop_tree())
    });

    let exits_for_worker = Arc::clone(&exits);
    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut spawner = AbortExitSpawner {
            inner: X11Runtime,
            exits: exits_for_worker,
        };
        let result = y901_runtime::run_session_with_handle_spawner(
            &mut spawner,
            vec![Options::new("y901-session-abort-exit", 240, 160)],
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
        let error = result.expect_err("未进入工厂时 run_session_with_handle 必须报错");
        eprintln!("[SKIP] 真实建窗阶段未进入工厂：{error}");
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
#[ignore = "需要 X server；用 xvfb-run -a cargo test -p y901-backend-x11 --test session_runtime -- --ignored 运行"]
fn empty_initial_run_session_with_handle_opens_and_closes_window() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let (ready_tx, ready_rx) = mpsc::channel::<(SessionHandle, WindowId)>();
    let make: y901_runtime::session::SessionWindowFactory =
        Box::new(move |_id, _options, _session| (Box::new(NoopHost) as Box<dyn Host>, noop_tree()));
    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let runner = std::thread::spawn(move || {
        let mut runtime = X11Runtime;
        let result = runtime.run_session_with_handle(
            Vec::new(),
            make,
            Box::new(move |session| {
                let id = session
                    .open(Options::new("y901-session-empty-initial", 320, 200))
                    .expect("空 initial 回调必须能同步提交 open");
                ready_tx
                    .send((session.clone(), id))
                    .expect("测试线程必须接收会话句柄");
                session
                    .close(id)
                    .expect("空 initial 回调必须能同步提交 close");
            }),
        );
        let _ = done_tx.send(result);
    });

    let (handle, id) = ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("on_ready 必须交付空 initial 会话句柄");
    let result = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("空 initial 会话关闭窗口后应结束");
    runner.join().expect("会话线程不得 panic");
    result.expect("空 initial 会话应正常结束");

    let events = handle.drain_events();
    let opened = events
        .iter()
        .position(|event| matches!(event, SessionEvent::Opened { id: event_id } if *event_id == id))
        .expect("空 initial 窗口必须产生 Opened");
    let closed = events
        .iter()
        .position(
            |event| matches!(event, SessionEvent::Closed { id: event_id, .. } if *event_id == id),
        )
        .expect("空 initial 窗口必须产生 Closed");
    assert!(opened < closed, "Opened 必须先于 Closed：{events:?}");
    assert_eq!(
        events.iter().find_map(|event| match event {
            SessionEvent::Closed {
                id: event_id,
                error,
            } if *event_id == id => Some(error.clone()),
            _ => None,
        }),
        Some(None),
        "空 initial 窗口必须无错误关闭：{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![None],
        "空 initial 会话必须恰好产生一次正常 Ended：{events:?}"
    );
}

#[test]
#[ignore = "需要 X server；用 xvfb-run -a cargo test ... -- --ignored 运行"]
fn session_survives_twenty_open_close_cycles() {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("[SKIP] DISPLAY 未设置；请在 xvfb-run 或真实 X 会话下运行");
        return;
    }
    let _server = X_SERVER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let display = std::env::var("DISPLAY").expect("DISPLAY");
    let mut observer = Connection::connect(&display).expect("观察连接应能连上 X server");
    let root = observer.info().root;
    let children_before = root_children(&mut observer, root);
    let children_before_set: HashSet<u32> = children_before.iter().copied().collect();
    let atoms = TestAtoms::new(&mut observer);
    eprintln!("[session] root children 基线：{children_before:?}");

    let (factory_tx, factory_rx) = mpsc::channel::<(WindowId, SessionHandle)>();
    let make: y901_runtime::session::SessionWindowFactory =
        Box::new(move |id, _options, session| {
            let _ = factory_tx.send((id, session));
            (
                Box::new(SessionPopupHost { opened: false }) as Box<dyn Host>,
                noop_tree(),
            )
        });

    let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();
    let runner = std::thread::spawn(move || {
        let mut runtime = X11Runtime;
        let result = runtime.run_session(
            vec![Options::new("y901-session-cyclic", 260, 160).native_popups(true)],
            make,
        );
        let _ = done_tx.send(result);
    });

    let (initial, handle) = factory_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("初始会话窗口应在 X server 上完成工厂调用");
    wait_for_opened(&handle, initial, Duration::from_secs(2)).expect("初始窗口应打开");
    let (initial_main, initial_frame) = wait_for_titled_window(
        &mut observer,
        root,
        &atoms,
        "y901-session-cyclic",
        Duration::from_secs(3),
    );
    let mut known_popups = HashSet::new();
    let initial_popup = wait_for_new_popup(
        &mut observer,
        root,
        &children_before_set,
        &known_popups,
        "初始窗口原生弹层",
        Duration::from_secs(3),
    );
    known_popups.insert(initial_popup);
    let mut known_frames = HashSet::from([initial_frame]);
    observer
        .query_pointer(initial_main)
        .expect("初始主窗口 XID 应有效");
    observer
        .query_pointer(initial_popup)
        .expect("初始原生弹层 XID 应有效");
    wait_for_known_root_state(
        &mut observer,
        root,
        &children_before_set,
        &known_frames,
        &mut known_popups,
        "初始窗口稳定",
    );
    assert!(
        pointer_grab_is_available(&mut observer, root),
        "初始窗口无按键时不应占用指针抓取"
    );
    let threads_before = std::fs::read_dir("/proc/self/task")
        .map(|entries| entries.count())
        .unwrap_or(0);

    for cycle in 0..20 {
        let id = handle
            .open(
                Options::new(
                    format!("y901-session-cycle-{cycle}"),
                    240 + cycle,
                    150 + cycle,
                )
                .native_popups(true),
            )
            .expect("循环 open 请求应入队");
        wait_for_opened(&handle, id, Duration::from_secs(3))
            .unwrap_or_else(|error| panic!("第 {cycle} 轮 {error}"));
        let title = format!("y901-session-cycle-{cycle}");
        let (main_xid, frame_xid) =
            wait_for_titled_window(&mut observer, root, &atoms, &title, Duration::from_secs(3));
        let popup_xid = wait_for_new_popup(
            &mut observer,
            root,
            &children_before_set,
            &known_popups,
            &format!("第 {cycle} 轮原生弹层"),
            Duration::from_secs(3),
        );
        known_frames.insert(frame_xid);
        known_popups.insert(popup_xid);
        observer
            .query_pointer(main_xid)
            .unwrap_or_else(|error| panic!("第 {cycle} 轮主窗口 XID 无效：{error}"));
        observer
            .query_pointer(popup_xid)
            .unwrap_or_else(|error| panic!("第 {cycle} 轮原生弹层 XID 无效：{error}"));
        assert!(
            pointer_grab_is_available(&mut observer, root),
            "第 {cycle} 轮打开后不应残留指针抓取"
        );

        handle.close(id).expect("循环 close 请求应入队");
        wait_for_closed(&handle, id, Duration::from_secs(3))
            .unwrap_or_else(|error| panic!("第 {cycle} 轮 {error}"));
        assert_xid_gone(&mut observer, main_xid, &format!("第 {cycle} 轮主窗口"));
        assert_xid_gone(&mut observer, popup_xid, &format!("第 {cycle} 轮原生弹层"));
        assert_xid_gone(&mut observer, frame_xid, &format!("第 {cycle} 轮 WM frame"));
        known_frames.remove(&frame_xid);
        wait_for_known_root_state(
            &mut observer,
            root,
            &children_before_set,
            &known_frames,
            &mut known_popups,
            &format!("第 {cycle} 轮关闭后"),
        );
        assert!(
            pointer_grab_is_available(&mut observer, root),
            "第 {cycle} 轮关闭后指针抓取必须可用"
        );
        eprintln!("[session] 第 {cycle} 轮：main=0x{main_xid:X} popup=0x{popup_xid:X} 均已回收");
    }

    handle.close(initial).expect("关闭初始窗口");
    wait_for_closed(&handle, initial, Duration::from_secs(3)).expect("初始窗口应关闭");
    let result = done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("20 轮开关后会话应结束");
    runner.join().expect("会话线程不得 panic");
    result.expect("20 轮开关后会话应正常结束");
    let final_children = wait_for_root_children(
        &mut observer,
        root,
        "全部会话窗口关闭回环境基线",
        |children| children == children_before.as_slice(),
    );
    assert_eq!(
        final_children, children_before,
        "全部窗口关闭后 root children 必须回环境基线"
    );
    assert_xid_gone(&mut observer, initial_main, "初始主窗口");
    assert_xid_gone(&mut observer, initial_popup, "初始原生弹层");
    assert_xid_gone(&mut observer, initial_frame, "初始 WM frame");
    assert!(
        pointer_grab_is_available(&mut observer, root),
        "全部窗口关闭后指针抓取必须可用"
    );

    // 只做环境级泄漏烟测：所有窗口线程 join 后，/proc/self/task 不应持续增长。
    // 其他测试线程/平台线程可能让计数有小幅波动，因此用宽松上限而不是精确相等。
    let threads_after = std::fs::read_dir("/proc/self/task")
        .map(|entries| entries.count())
        .unwrap_or(0);
    eprintln!("[session] 20 轮后线程数：before={threads_before} after={threads_after}");
    if threads_before > 0 {
        assert!(
            threads_after <= threads_before + 2,
            "20 轮开关后线程数疑似泄漏：before={threads_before} after={threads_after}"
        );
    }
}
