#![cfg(windows)]

//! **`WM_CLOSE` 不再立刻销毁窗口**（审计 #4）。
//!
//! 旧行为：点标题栏 X → `DefWindowProcW` → 同步 `DestroyWindow` → 宿主收到的
//! `RawEvent::Close` 到达时 HWND **已经不在了**。于是：
//! - 应用**无法否决**关闭（"还有未保存的改动，确定退出？"做不到）；
//! - `Window::close()` 也没有参与的机会。
//!
//! 新行为：`WM_CLOSE` 只投递 `RawEvent::Close`，窗口继续存在；宿主决定
//! 「否决（什么都不做）」还是「同意（调 `Window::close()`）」。
//! 默认 Host 批准关闭，所以默认体验不变；实现 `on_close_request` 返回 `false`
//! 即可否决，窗口与状态不会被提前清掉。
//!
//! 本文件钉住：
//! 1. `WM_CLOSE` 之后窗口**仍然存在**（`IsWindow` 为真）；
//! 2. 事件队列里确实有 `RawEvent::Close`；
//! 3. 之后调 `close()` 才真正销毁，且重复 `close()` 不 panic（幂等）；
//! 4. 窗口销毁后的下一次 pump 只表达 forced-close，不再伪装成用户关闭请求；
//! 5. `WM_QUIT` 前已派发到队列的同轮事件不会被丢弃。

use y901_backend_win32::window::Window;
use y901_runtime::window::WindowBackend;
use y901_runtime::{EventSource, Options, RawEvent};

const W: u32 = 320;
const H: u32 = 160;

/// 同一进程内只允许一个窗口（共享消息队列，串行更稳）。
static WIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const WM_CLOSE: u32 = 0x0010;
const WM_MOUSEMOVE: u32 = 0x0200;

fn window(title: &str) -> Option<Window> {
    let options = Options::new(title.to_string(), W, H);
    match Window::create(&options) {
        Ok(w) => Some(w),
        Err(e) => {
            use std::io::Write as _;
            let path = std::env::temp_dir().join("y901-test-skips.txt");
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
            writeln!(f, "SKIP[ENV]: wm_close 建窗失败：{e}")
                .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
            eprintln!("[wm-close] 跳过：建窗失败 {e}");
            None
        }
    }
}

fn is_window(hwnd: isize) -> bool {
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd as *mut core::ffi::c_void) != 0
    }
}

#[test]
fn wm_close_notifies_without_destroying_the_window() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let Some(mut win) = window("y901-wm-close") else {
        return;
    };
    let hwnd = win.hwnd() as isize;
    assert!(is_window(hwnd), "前置：窗口已创建");

    // 先把创建过程中攒下的事件吃掉，避免误判。
    let _ = win.wait_events(0);

    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
            hwnd as *mut core::ffi::c_void,
            WM_CLOSE,
            0,
            0,
        );
    }
    let events = win.wait_events(50).unwrap_or_default();
    assert!(
        events.iter().any(|e| matches!(e, RawEvent::Close)),
        "WM_CLOSE 必须投递 RawEvent::Close，实得 {events:?}"
    );
    assert!(
        is_window(hwnd),
        "WM_CLOSE 之后窗口**必须仍然存在**（旧实现在这里已经被 DestroyWindow 了，\
         应用根本没有否决关闭的机会）"
    );

    // 同意关闭：调 close() 才真正销毁。
    win.close();
    assert!(!is_window(hwnd), "close() 之后窗口应被销毁");
    // 幂等：再调一次不应 panic（内部 IsWindow 短路）。
    win.close();
}

#[test]
fn try_close_is_idempotent_and_keeps_close_compatible() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let Some(win) = window("y901-wm-try-close") else {
        return;
    };
    let hwnd = win.hwnd() as isize;

    assert!(win.try_close().is_ok(), "首次 try_close 应成功");
    assert!(!is_window(hwnd), "try_close 必须同步销毁窗口");
    assert!(win.try_close().is_ok(), "重复 try_close 必须幂等");
    win.close(); // 兼容旧签名：失败只记录，不 panic
    assert!(!is_window(hwnd));
}

/// 不调 `close()` 时，窗口一直活着 —— 这就是"否决关闭"。
#[test]
fn ignoring_the_close_event_keeps_the_window_alive() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let Some(mut win) = window("y901-wm-close-veto") else {
        return;
    };
    let hwnd = win.hwnd() as isize;
    let _ = win.wait_events(0);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
            hwnd as *mut core::ffi::c_void,
            WM_CLOSE,
            0,
            0,
        );
    }
    let _ = win.wait_events(50);
    assert!(is_window(hwnd), "否决关闭后窗口必须继续存在");

    // 再泵几轮、甚至等一会儿，窗口仍然在（没有后台的 DestroyWindow 兜底）。
    std::thread::sleep(std::time::Duration::from_millis(60));
    let _ = win.wait_events(10);
    assert!(is_window(hwnd), "否决之后不得被偷偷销毁");

    win.close();
    assert!(!is_window(hwnd));
}

/// 窗口已经被销毁后的下一次 pump 是不可否决的强制终止，不是新的关闭请求。
#[test]
fn destroyed_window_reports_forced_close_not_a_host_request() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let Some(mut win) = window("y901-wm-forced-close") else {
        return;
    };
    let hwnd = win.hwnd() as isize;
    let _ = win.wait_events(0);

    win.close();
    assert!(!is_window(hwnd), "前置：窗口已真实销毁");

    let events = win
        .wait_events(0)
        .expect("WM_QUIT 必须由 forced-close 标记表达，而不是再生成 Close 事件");
    assert!(
        events.is_empty(),
        "强制终止不得伪装成可否决的 RawEvent::Close：{events:?}"
    );
    assert!(
        win.take_forced_close(),
        "runtime 必须能从 WindowBackend 取走强制终止标记"
    );
    assert!(!win.take_forced_close(), "标记是取走语义，只能生效一次");
}

/// 旧 `EventSource::poll` 仍保留 `Close` 的兼容观测，但 WM_QUIT 的
/// 不可否决语义必须落在 forced-close 标记上；且遇到 WM_QUIT 前已经派发的
/// 同轮事件必须先被 drain，不能因为退出而丢掉输入。
#[test]
fn legacy_event_source_poll_preserves_forced_close_and_drains_same_round_events() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let Some(mut win) = window("y901-event-source-forced-close") else {
        return;
    };
    let hwnd = win.hwnd() as isize;
    let _ = win.wait_events(0);

    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
            hwnd as *mut core::ffi::c_void,
            WM_MOUSEMOVE,
            0,
            ((23 << 16) | 17) as isize,
        );
        windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
    }

    let events = EventSource::poll(&mut win, 0);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RawEvent::MouseMove { x: 17.0, y: 23.0 }))
            .count(),
        1,
        "WM_QUIT 前已派发的同轮事件必须先 drain，实得 {events:?}"
    );
    assert!(
        matches!(events.last(), Some(RawEvent::Close)),
        "兼容路径仍须把 Close 放在同轮事件之后，实得 {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RawEvent::Close))
            .count(),
        1,
        "强制终止兼容路径不得重复产生 Close，实得 {events:?}"
    );
    assert!(
        WindowBackend::take_forced_close(&mut win),
        "EventSource 兼容路径必须保留 forced-close 标记"
    );
    assert!(
        !WindowBackend::take_forced_close(&mut win),
        "forced-close 标记仍是取走语义"
    );
}

/// `WindowBackend::wait_events` 遇到 `WM_QUIT` 时也不能丢掉同轮已入队事件：
/// runtime 仍要先处理它们，再执行最终 Tick/命令收尾。
#[test]
fn backend_wait_events_drains_same_round_before_forced_close() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
    let Some(mut win) = window("y901-wait-events-forced-close") else {
        return;
    };
    let hwnd = win.hwnd() as isize;
    let _ = win.wait_events(0);

    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
            hwnd as *mut core::ffi::c_void,
            WM_MOUSEMOVE,
            0,
            ((41 << 16) | 29) as isize,
        );
        windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
    }

    let events = win
        .wait_events(0)
        .expect("WM_QUIT 必须表达为 forced-close，而不是 None");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RawEvent::MouseMove { x: 29.0, y: 41.0 })),
        "WM_QUIT 前已派发的同轮事件必须 drain，实得 {events:?}"
    );
    assert!(
        WindowBackend::take_forced_close(&mut win),
        "drain 同轮事件后仍须保留 forced-close 标记"
    );
}
