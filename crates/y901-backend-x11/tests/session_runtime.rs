#![cfg(target_os = "linux")]
//! X11 会话运行期测试。
//!
//! 无 X 的契约测试默认运行；真实建窗/动态开关窗测试需要 X server，
//! 用 `xvfb-run -a cargo test -p y901-backend-x11 --test session_runtime -- --ignored`。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use y901_backend_x11::conn::{Connection, PointerGrabStatus};
use y901_backend_x11::encode::encode_net_active_window_event;
use y901_backend_x11::runtime::X11Runtime;
use y901_backend_x11::window::{CreateArgs, X11Window};
use y901_render::soft::SoftBackend;
use y901_runtime::session::{SessionEvent, SessionHandle, WindowId};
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

fn root_children(observer: &mut Connection, root: u32) -> Vec<u32> {
    observer
        .query_tree(root)
        .expect("查询根窗口 children")
        .children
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
    let mut steady_children = wait_for_root_children(
        &mut observer,
        root,
        "初始窗口与原生弹层",
        |children| {
            children.len() == children_before.len() + 2
                && children_before.iter().all(|wid| children.contains(wid))
        },
    );
    let initial_new: Vec<u32> = steady_children
        .iter()
        .copied()
        .filter(|wid| !children_before.contains(wid))
        .collect();
    assert_eq!(
        initial_new.len(),
        2,
        "每个会话窗口必须恰好创建一个主窗口 XID 和一个原生弹层 XID"
    );
    let (initial_main, initial_popup) = (initial_new[0], initial_new[1]);
    observer
        .query_pointer(initial_main)
        .expect("初始主窗口 XID 应有效");
    observer
        .query_pointer(initial_popup)
        .expect("初始原生弹层 XID 应有效");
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
        let opened_children = wait_for_root_children(
            &mut observer,
            root,
            &format!("第 {cycle} 轮窗口与原生弹层"),
            |children| {
                children.len() == steady_children.len() + 2
                    && steady_children.iter().all(|wid| children.contains(wid))
            },
        );
        let new_children: Vec<u32> = opened_children
            .iter()
            .copied()
            .filter(|wid| !steady_children.contains(wid))
            .collect();
        assert_eq!(
            new_children.len(),
            2,
            "第 {cycle} 轮必须恰好出现主窗口与原生弹层两个 XID"
        );
        let (main_xid, popup_xid) = (new_children[0], new_children[1]);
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
        let closed_children = wait_for_root_children(
            &mut observer,
            root,
            &format!("第 {cycle} 轮关闭回基线"),
            |children| children == steady_children.as_slice(),
        );
        assert_eq!(
            closed_children, steady_children,
            "第 {cycle} 轮关闭后 root children 必须回基线"
        );
        assert_xid_gone(&mut observer, main_xid, &format!("第 {cycle} 轮主窗口"));
        assert_xid_gone(&mut observer, popup_xid, &format!("第 {cycle} 轮原生弹层"));
        assert!(
            pointer_grab_is_available(&mut observer, root),
            "第 {cycle} 轮关闭后指针抓取必须可用"
        );
        eprintln!("[session] 第 {cycle} 轮：main=0x{main_xid:X} popup=0x{popup_xid:X} 均已回收");
        steady_children = closed_children;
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
