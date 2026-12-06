#![cfg(windows)]

//! Windows 会话生命周期回归。
//!
//! 覆盖：
//! 1. `WM_QUERYENDSESSION` 默认放行；
//! 2. 应用守卫可以同步否决，且收到原始原因；
//! 3. 关键关机无法被否决；
//! 4. `WM_ENDSESSION` 最终通知产生 `RawEvent::SessionEnd`，取消通知会撤回尚未消费的事件；
//! 5. 同线程顺序建窗 / 并存窗口：一个窗口销毁不得 forced-close 另一个；
//! 6. 旧 `Window` 对象在窗口销毁、HWND 可能被复用后，close/drop/事件 API
//!    都不得读取或销毁新窗口；
//! 7. 已消费的外部 `WM_QUIT` 标志不会污染后续新循环；仍留在 Win32 队列里的
//!    未消费退出继续按线程级语义生效；
//! 8. 外部 `WM_QUIT` 由同线程任一窗口消费后，兄弟窗口的下一次 pump 也退出；
//! 9. `WM_ENDSESSION` 与 `WM_QUIT` 同轮到达时，已派发到队列的最终会话通知不丢失。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsWindow, PostMessageW, PostQuitMessage, SendMessageW, ENDSESSION_CLOSEAPP,
    ENDSESSION_CRITICAL, ENDSESSION_LOGOFF, WM_ENDSESSION, WM_MOUSEMOVE, WM_QUERYENDSESSION,
};
use y901_backend_win32::window::Window;
use y901_runtime::window::WindowBackend;
use y901_runtime::{Options, RawEvent};

const W: u32 = 320;
const H: u32 = 160;

static WIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 建窗失败时留痕跳过：免桌面 CI 可以继续，但门禁必须看到 SKIP。
fn skip(reason: &str) {
    let path = std::env::temp_dir().join("y901-test-skips.txt");
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
    writeln!(f, "SKIP[ENV]: wm_session {reason}")
        .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
    eprintln!("SKIP[ENV]: wm_session {reason}");
}

fn window(options: Options) -> Option<Window> {
    match Window::create(&options) {
        Ok(window) => Some(window),
        Err(error) => {
            skip(&format!("建窗失败 {error}"));
            None
        }
    }
}

fn default_options(title: &str) -> Options {
    Options::new(title.to_string(), W, H)
}

fn is_window(hwnd: isize) -> bool {
    unsafe { IsWindow(hwnd as *mut core::ffi::c_void) != 0 }
}

#[test]
fn query_defaults_to_allow() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(window) = window(default_options("y901-session-query-default")) else {
        return;
    };
    let hwnd = window.hwnd();

    let result = unsafe { SendMessageW(hwnd, WM_QUERYENDSESSION, 0, ENDSESSION_LOGOFF as isize) };
    assert_eq!(result, 1, "没有守卫时必须默认允许会话结束");
    assert!(is_window(hwnd as isize));

    window.close();
}

#[test]
fn query_guard_can_veto_and_sees_reason() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let seen = Arc::new(Mutex::new(None));
    let seen_by_guard = Arc::clone(&seen);
    let options = default_options("y901-session-query-veto").on_session_end_query(move |info| {
        *seen_by_guard.lock().unwrap() = Some(info);
        false
    });
    let Some(window) = window(options) else {
        return;
    };
    let hwnd = window.hwnd();

    let result = unsafe {
        SendMessageW(
            hwnd,
            WM_QUERYENDSESSION,
            0,
            (ENDSESSION_LOGOFF | ENDSESSION_CLOSEAPP) as isize,
        )
    };
    assert_eq!(result, 0, "守卫返回 false 时必须否决会话结束");
    let info = seen.lock().unwrap().expect("守卫必须被调用");
    assert!(info.logoff(), "必须保留 ENDSESSION_LOGOFF");
    assert!(!info.critical(), "本次不是关键关机");
    assert!(info.close_application(), "必须保留 ENDSESSION_CLOSEAPP");
    assert!(is_window(hwnd as isize), "否决会话结束不能销毁窗口或进程");

    window.close();
}

#[test]
fn critical_shutdown_cannot_be_vetoed() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_by_guard = Arc::clone(&calls);
    let options =
        default_options("y901-session-query-critical").on_session_end_query(move |_info| {
            calls_by_guard.fetch_add(1, Ordering::SeqCst);
            false
        });
    let Some(window) = window(options) else {
        return;
    };
    let hwnd = window.hwnd();

    let result = unsafe {
        SendMessageW(
            hwnd,
            WM_QUERYENDSESSION,
            0,
            (ENDSESSION_CRITICAL | ENDSESSION_LOGOFF) as isize,
        )
    };
    assert_eq!(result, 1, "关键关机不能被应用否决");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "即使无法否决，守卫仍应收到通知以便观察"
    );

    window.close();
}

#[test]
fn end_session_emits_final_event_with_reason() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut window) = window(default_options("y901-session-final")) else {
        return;
    };
    let hwnd = window.hwnd();
    let _ = window.wait_events(0);

    unsafe {
        PostMessageW(
            hwnd,
            WM_ENDSESSION,
            1,
            (ENDSESSION_LOGOFF | ENDSESSION_CLOSEAPP) as isize,
        );
    }
    let events = window.wait_events(50).unwrap_or_default();
    let info = events
        .iter()
        .find_map(|event| match event {
            RawEvent::SessionEnd { info } => Some(*info),
            _ => None,
        })
        .expect("WM_ENDSESSION(wParam=TRUE) 必须产生 RawEvent::SessionEnd");
    assert!(info.logoff());
    assert!(!info.critical());
    assert!(info.close_application());
    assert!(
        !events.iter().any(|event| matches!(event, RawEvent::Close)),
        "会话结束不得伪装成可否决的用户关窗请求"
    );

    window.close();
}

#[test]
fn canceled_end_session_withdraws_unconsumed_event() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut window) = window(default_options("y901-session-cancel")) else {
        return;
    };
    let hwnd = window.hwnd();
    let _ = window.wait_events(0);

    unsafe {
        PostMessageW(hwnd, WM_ENDSESSION, 1, ENDSESSION_LOGOFF as isize);
        PostMessageW(hwnd, WM_ENDSESSION, 0, ENDSESSION_LOGOFF as isize);
    }
    let events = window.wait_events(50).unwrap_or_default();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RawEvent::SessionEnd { .. })),
        "系统取消会话结束时必须撤回尚未消费的最终通知：{events:?}"
    );

    window.close();
}

#[test]
fn same_thread_recreate_after_close_is_not_forced_close() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(first) = window(default_options("y901-session-recreate-first")) else {
        return;
    };
    let first_hwnd = first.hwnd();
    first.close();
    assert!(
        !is_window(first_hwnd as isize),
        "close 必须同步销毁第一个窗口"
    );
    drop(first);

    let Some(mut second) = window(default_options("y901-session-recreate-second")) else {
        return;
    };
    let second_hwnd = second.hwnd();
    let _ = second
        .wait_events(0)
        .expect("旧窗口销毁不得污染同线程新窗口的消息泵");
    assert!(
        !WindowBackend::take_forced_close(&mut second),
        "旧窗口销毁不得 forced-close 同线程新窗口"
    );
    assert!(is_window(second_hwnd as isize), "第二个窗口必须仍然存活");

    second.close();
}

#[test]
fn closing_sibling_window_does_not_force_close_other() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(first) = window(default_options("y901-session-sibling-first")) else {
        return;
    };
    let first_hwnd = first.hwnd();
    let Some(mut second) = window(default_options("y901-session-sibling-second")) else {
        first.close();
        return;
    };
    let second_hwnd = second.hwnd();
    let _ = second.wait_events(0);

    first.close();
    assert!(!is_window(first_hwnd as isize), "前置：A 已销毁");

    let _ = second
        .wait_events(0)
        .expect("销毁兄弟窗口不得让当前窗口的 pump 返回 None");
    assert!(
        !WindowBackend::take_forced_close(&mut second),
        "销毁兄弟窗口不得 forced-close 当前窗口"
    );
    assert!(is_window(second_hwnd as isize), "B 必须仍然存活");

    second.close();
}

#[test]
fn pump_after_close_returns_false_and_reports_forced_close() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut window) = window(default_options("y901-session-pump-after-close")) else {
        return;
    };
    let hwnd = window.hwnd();
    window.close();
    assert!(!is_window(hwnd as isize), "前置：窗口已销毁");

    assert!(!window.pump(), "close 后直接 pump 必须返回 false");
    assert!(
        WindowBackend::take_forced_close(&mut window),
        "pump 必须自行置位 forced_close，不能依赖 wait_events 补设"
    );
    assert!(
        !WindowBackend::take_forced_close(&mut window),
        "forced-close 是取走语义，只能生效一次"
    );
}

#[test]
fn destroyed_window_object_cannot_affect_recreated_window() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut first) = window(default_options("y901-session-stale-object-first")) else {
        return;
    };
    let first_hwnd = first.hwnd();
    first.close();
    assert!(!is_window(first_hwnd as isize), "前置：旧窗口已销毁");

    let Some(mut second) = window(default_options("y901-session-stale-object-second")) else {
        return;
    };
    let second_hwnd = second.hwnd();

    // 旧 Window 对象仍活着；若 HWND 恰好被系统复用，任何 IsWindow/DestroyWindow
    // 都可能落到新窗口上。生命周期标志必须先短路。
    let _ = first.wait_events(0);
    assert!(first.drain_events().is_empty(), "旧对象不得读取新窗口事件");
    assert!(!first.pump(), "旧对象已销毁，pump 必须返回 false");

    unsafe {
        PostMessageW(second_hwnd, WM_MOUSEMOVE, 0, 0);
    }
    assert!(
        first.drain_events().is_empty(),
        "HWND 复用时旧对象不得偷走新窗口队列"
    );
    first.close();
    assert!(
        is_window(second_hwnd as isize),
        "旧 Window::close 不得销毁新窗口"
    );
    drop(first);
    assert!(
        is_window(second_hwnd as isize),
        "旧 Window::drop 不得销毁新窗口"
    );

    let _ = second
        .wait_events(0)
        .expect("新窗口的消息泵不得被旧对象影响");
    assert!(
        is_window(second_hwnd as isize),
        "旧对象的事件 API 不得影响新窗口"
    );
    assert!(!WindowBackend::take_forced_close(&mut second));

    second.close();
}

#[test]
fn stale_window_try_close_and_fullscreen_cannot_touch_recreated_window() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut first) = window(default_options("y901-session-stale-close-first")) else {
        return;
    };
    let first_hwnd = first.hwnd();
    assert!(first.try_close().is_ok(), "首次 try_close 应成功");
    assert!(!is_window(first_hwnd as isize), "try_close 必须同步销毁");
    assert!(
        first.try_close().is_ok(),
        "重复 try_close 必须幂等，不能对旧 HWND 再调用 DestroyWindow"
    );

    let Some(mut second) = window(default_options("y901-session-stale-close-second")) else {
        return;
    };
    let second_hwnd = second.hwnd();

    let err =
        WindowBackend::set_fullscreen(&mut first, true).expect_err("已销毁的旧对象不得切换全屏");
    assert!(
        err.contains("销毁") || err.contains("身份"),
        "诊断应说明生命周期/身份失效，实得：{err}"
    );
    first.close();
    drop(first);
    assert!(
        is_window(second_hwnd as isize),
        "旧对象的 try_close/close/drop/set_fullscreen 不得触碰新 HWND"
    );

    let _ = second
        .wait_events(0)
        .expect("新窗口消息泵不得因旧对象操作而退出");
    assert!(!WindowBackend::take_forced_close(&mut second));
    second.close();
}

#[test]
fn consumed_quit_flag_does_not_poison_new_loop() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut first) = window(default_options("y901-session-consumed-quit-first")) else {
        return;
    };
    unsafe {
        PostQuitMessage(0);
    }
    let _ = first
        .wait_events(0)
        .expect("消费 WM_QUIT 时必须表达为 forced-close");
    assert!(
        WindowBackend::take_forced_close(&mut first),
        "前置：第一个窗口必须消费并记录线程退出"
    );
    first.close();
    drop(first);

    // 旧 WM_QUIT 已经被消费；全部旧窗口销毁后，新循环可以重新开始。
    let Some(mut second) = window(default_options("y901-session-consumed-quit-second")) else {
        return;
    };
    let second_hwnd = second.hwnd();
    let _ = second
        .wait_events(0)
        .expect("已消费的旧退出不得污染新消息循环");
    assert!(
        !WindowBackend::take_forced_close(&mut second),
        "新窗口不得继承已被消费的线程退出标志"
    );
    assert!(is_window(second_hwnd as isize));
    second.close();
}

#[test]
fn unconsumed_thread_quit_still_forces_new_window() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(first) = window(default_options("y901-session-unconsumed-quit-first")) else {
        return;
    };
    first.close();
    drop(first);

    // Win32 的 WM_QUIT 是线程级的，且可能排在其它旧消息之后。框架不冒险
    // 重排/丢弃队列，因此未消费的退出仍然对同线程新窗口生效。
    unsafe {
        PostQuitMessage(0);
    }
    let Some(mut second) = window(default_options("y901-session-unconsumed-quit-second")) else {
        return;
    };
    let _ = second
        .wait_events(0)
        .expect("未消费的 WM_QUIT 仍须表达为 forced-close");
    assert!(
        WindowBackend::take_forced_close(&mut second),
        "未消费的线程退出不能因建窗而消失"
    );
    second.close();
}

#[test]
fn wm_quit_consumed_by_one_window_stops_sibling() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut first) = window(default_options("y901-session-quit-first")) else {
        return;
    };
    let Some(mut second) = window(default_options("y901-session-quit-second")) else {
        first.close();
        return;
    };
    let _ = first.wait_events(0);
    let _ = second.wait_events(0);

    unsafe {
        PostQuitMessage(0);
    }
    let _ = first
        .wait_events(0)
        .expect("WM_QUIT 必须由第一个窗口表达为 forced-close");
    assert!(
        WindowBackend::take_forced_close(&mut first),
        "消费 WM_QUIT 的窗口必须 forced-close"
    );
    assert!(
        is_window(first.hwnd() as isize),
        "forced-close 不自行销毁 HWND"
    );

    let _ = second
        .wait_events(0)
        .expect("同线程第二个窗口也必须观察到 WM_QUIT");
    assert!(
        WindowBackend::take_forced_close(&mut second),
        "WM_QUIT 是线程级不可否决终止，兄弟窗口不得继续运行"
    );

    first.close();
    second.close();
}

/// `WM_ENDSESSION` 与 `WM_QUIT` 同轮到达时，最终会话通知不能因强制终止被丢掉。
#[test]
fn end_session_survives_same_round_forced_close() {
    let _guard = WIN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut window) = window(default_options("y901-session-final-quit")) else {
        return;
    };
    let hwnd = window.hwnd();
    let _ = window.wait_events(0);

    unsafe {
        PostMessageW(hwnd, WM_ENDSESSION, 1, ENDSESSION_LOGOFF as isize);
        windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
    }
    let events = window
        .wait_events(0)
        .expect("WM_QUIT 必须表达为 forced-close，而不是 None");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RawEvent::SessionEnd { info } if info.logoff())),
        "同轮 WM_QUIT 不得丢掉最终会话通知：{events:?}"
    );
    assert!(
        WindowBackend::take_forced_close(&mut window),
        "drain 最终会话通知后仍须保留 forced-close 标记"
    );
}
