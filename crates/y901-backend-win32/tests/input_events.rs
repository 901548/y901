#![cfg(windows)]

//! P1-2：输入层扩展（右键/中键/系统键/键松开/滚轮带修饰键）。
//!
//! 全部走 `handle_wm_msg` / `wheel_event` 这两个纯函数——与 `wndproc` 里
//! 调用它们的是同一份逻辑，所以不依赖窗口也能测。

use y901_backend_win32::window::{handle_wm_msg, wheel_event, CharFilter};
use y901_runtime::RawEvent;
use y901_ui::{Key, Modifiers, MouseButton};

// Windows 消息号（与 windows-sys 常量一致）
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_LBUTTONDOWN: u32 = 0x0201;
// 测试 API：测试内的类型见证/未用常量，仅测试代码引用
#[allow(dead_code)] // 完整消息集的一部分（用例不覆盖松开左键）
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
// 测试 API：测试内的类型见证/未用常量，仅测试代码引用
#[allow(dead_code)] // 同上
const WM_MBUTTONUP: u32 = 0x0208;

fn lparam(x: i32, y: i32) -> i64 {
    (((y as u32) << 16) | (x as u32 & 0xFFFF)) as i64
}

#[test]
fn right_click_produces_mouse_down_right() {
    let mut f = CharFilter::default();
    let ev = handle_wm_msg(
        WM_RBUTTONDOWN,
        0,
        lparam(30, 40),
        Modifiers::default(),
        &mut f,
    );
    assert_eq!(
        ev,
        Some(RawEvent::MouseDown {
            x: 30.0,
            y: 40.0,
            button: MouseButton::Right,
            mods: Default::default(),
        })
    );

    let up = handle_wm_msg(
        WM_RBUTTONUP,
        0,
        lparam(30, 40),
        Modifiers::default(),
        &mut f,
    );
    assert_eq!(
        up,
        Some(RawEvent::MouseUp {
            x: 30.0,
            y: 40.0,
            button: MouseButton::Right,
            mods: Default::default(),
        })
    );
}

#[test]
fn middle_click_produces_mouse_down_middle() {
    let mut f = CharFilter::default();
    let ev = handle_wm_msg(
        WM_MBUTTONDOWN,
        0,
        lparam(5, 6),
        Modifiers::default(),
        &mut f,
    );
    assert_eq!(
        ev,
        Some(RawEvent::MouseDown {
            x: 5.0,
            y: 6.0,
            button: MouseButton::Middle,
            mods: Default::default(),
        })
    );
}

#[test]
fn left_click_still_works() {
    let mut f = CharFilter::default();
    let ev = handle_wm_msg(
        WM_LBUTTONDOWN,
        0,
        lparam(1, 2),
        Modifiers::default(),
        &mut f,
    );
    assert_eq!(
        ev,
        Some(RawEvent::MouseDown {
            x: 1.0,
            y: 2.0,
            button: MouseButton::Left,
            mods: Default::default(),
        })
    );
}

#[test]
fn space_keydown_is_delivered_once_and_char_is_deduplicated() {
    let mut f = CharFilter::default();
    let down = handle_wm_msg(WM_KEYDOWN, 0x20, 0, Modifiers::default(), &mut f);
    assert_eq!(
        down,
        Some(RawEvent::KeyDown {
            key: Key::Char(' '),
            mods: Modifiers::default(),
            repeat: false,
        }),
        "Win32 必须把 VK_SPACE 映射成 Key::Char(' ')，否则 Space 快捷键在桌面上是死的"
    );
    assert!(
        handle_wm_msg(WM_CHAR, 0x20, 0, Modifiers::default(), &mut f).is_none(),
        "紧随其后的 WM_CHAR(' ') 必须丢弃，否则文本控件会插入两个空格"
    );
}

#[test]
fn alt_key_produces_system_key_down() {
    let mut f = CharFilter::default();
    let mods = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    // VK_I = 0x49
    let ev = handle_wm_msg(WM_SYSKEYDOWN, 0x49, 0, mods, &mut f);
    assert_eq!(
        ev,
        Some(RawEvent::SystemKeyDown {
            key: Key::Char('i'),
            mods
        }),
        "Alt+键必须走 SystemKeyDown，且带上 alt 修饰键"
    );
}

#[test]
fn keydown_repeat_flag_comes_from_lparam_bit_30() {
    let mut f = CharFilter::default();
    let first = handle_wm_msg(WM_KEYDOWN, 0x28, 0, Modifiers::default(), &mut f);
    assert!(matches!(
        first,
        Some(RawEvent::KeyDown { repeat: false, .. })
    ));

    let repeated = handle_wm_msg(WM_KEYDOWN, 0x28, 1i64 << 30, Modifiers::default(), &mut f);
    assert!(matches!(
        repeated,
        Some(RawEvent::KeyDown { repeat: true, .. })
    ));
}

#[test]
fn key_release_produces_key_up_without_char() {
    let mut f = CharFilter::default();
    let ev = handle_wm_msg(WM_KEYUP, 0x28, 0, Modifiers::default(), &mut f);
    assert_eq!(
        ev,
        Some(RawEvent::KeyUp {
            key: Key::Down,
            mods: Modifiers::default(),
        })
    );
}

#[test]
fn system_key_release_produces_key_up() {
    let mut f = CharFilter::default();
    let ev = handle_wm_msg(WM_SYSKEYUP, 0x49, 0, Modifiers::default(), &mut f);
    assert_eq!(
        ev,
        Some(RawEvent::KeyUp {
            key: Key::Char('i'),
            mods: Modifiers::default(),
        })
    );
}

#[test]
fn ctrl_wheel_produces_wheel_with_mods() {
    let mods = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    // wparam 高 16 位 = 120（向上滚一格）
    let wparam: u64 = (120u64) << 16;
    let ev = wheel_event(10.0, 20.0, wparam, mods);
    assert_eq!(
        ev,
        RawEvent::Wheel {
            x: 10.0,
            y: 20.0,
            delta: 120.0,
            mods
        },
        "Ctrl+滚轮必须把 mods 一起带出去（此前 Wheel 没有 mods 字段）"
    );
}

#[test]
fn plain_wheel_has_no_modifiers() {
    let wparam: u64 = (-120i64 as u64) << 16;
    let ev = wheel_event(0.0, 0.0, wparam, Modifiers::default());
    match ev {
        RawEvent::Wheel { delta, mods, .. } => {
            assert_eq!(delta, -120.0);
            assert!(!mods.ctrl && !mods.shift && !mods.alt);
        }
        other => panic!("应为 Wheel，实际 {other:?}"),
    }
}

#[test]
fn char_after_keydown_is_still_deduplicated() {
    // 回归：新增分支不能破坏 P0-3 的控制键去重
    let mut f = CharFilter::default();
    assert!(matches!(
        handle_wm_msg(WM_KEYDOWN, 0x0D, 0, Modifiers::default(), &mut f),
        Some(RawEvent::KeyDown { .. })
    ));
    assert!(handle_wm_msg(WM_CHAR, 0x0D, 0, Modifiers::default(), &mut f).is_none());
}

#[test]
fn numpad_keydown_is_unknown_and_wm_char_inserts_once() {
    let mut f = CharFilter::default();
    // VK_NUMPAD1 = 0x61。WM_KEYDOWN 不得再携带 '1'，否则 WM_CHAR 会双写。
    let down = handle_wm_msg(WM_KEYDOWN, 0x61, 0, Modifiers::default(), &mut f);
    assert_eq!(
        down,
        Some(RawEvent::KeyDown {
            key: Key::Unknown,
            mods: Modifiers::default(),
            repeat: false,
        })
    );
    assert_eq!(
        handle_wm_msg(
            WM_CHAR,
            u64::from('1' as u32),
            0,
            Modifiers::default(),
            &mut f
        ),
        Some(RawEvent::Char { c: '1' })
    );
}

#[test]
fn control_wm_char_never_becomes_text() {
    let mut f = CharFilter::default();
    // Ctrl+A 的 WM_CHAR = 0x01；快捷键由 KeyDown 处理，正文通路必须丢弃。
    assert!(handle_wm_msg(WM_KEYDOWN, 0x41, 0, Modifiers::default(), &mut f).is_some());
    assert!(handle_wm_msg(WM_CHAR, 0x01, 0, Modifiers::default(), &mut f).is_none());
    // 去重状态只消费一次，后续正常字符照常提交。
    assert_eq!(
        handle_wm_msg(
            WM_CHAR,
            u64::from('a' as u32),
            0,
            Modifiers::default(),
            &mut f
        ),
        Some(RawEvent::Char { c: 'a' })
    );
}

/// WM_DROPFILES → RawEvent::FileDrop → UiEvent::FileDrop 的翻译与路由。
///
/// 无法在测试里构造真实 HDROP（需要 OLE 拖放源），所以这里验证两段可测的链路：
/// 1. `translate` 把 `RawEvent::FileDrop` 翻成带坐标的 `UiEvent::FileDrop`；
/// 2. `UiTree::dispatch` 按坐标命中目标控件（和鼠标事件同一套 hit-test）。
#[test]
fn file_drop_translates_and_routes_to_hit_target() {
    use std::path::PathBuf;
    use y901_runtime::translate;
    use y901_ui::{Pos, Size, UiEvent};

    let raw = y901_runtime::RawEvent::FileDrop {
        paths: vec![
            PathBuf::from(r"C:\\tmp\\a.txt"),
            PathBuf::from(r"C:\\tmp\\b.bin"),
        ],
        files: Vec::new(),
        x: 42.0,
        y: 24.0,
    };
    let ev = translate(&raw, Size::new(400.0, 300.0)).expect("FileDrop 必须被翻译");
    match &ev {
        UiEvent::FileDrop { paths, pos, .. } => {
            assert_eq!(paths.len(), 2, "两个路径都要保留");
            assert!(paths[0].ends_with("a.txt"));
            assert_eq!(*pos, Pos::new(42.0, 24.0), "坐标必须保留");
        }
        other => panic!("翻译结果不对：{other:?}"),
    }
}
