//! Win32 原生弹层表面。
//!
//! 控件、焦点与语义仍归同一个 `UiTree`；这里提供一个独立的无边框顶层窗口，
//! 负责把浮层画到主窗口之外，并把鼠标事件换算回主窗口客户区坐标。
//!
//! 启用 `a11y` feature 时，每个原生 HWND 还在首次显示前挂载自己的
//! `accesskit_windows::SubclassingAdapter`。弹层只暴露快照中对应 id 的子树，
//! 不复制主窗口语义节点；UIA 动作队列由主线程在 `Window::pump_a11y` 中消费。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, ScreenToClient, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetFocus, SetCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, GetWindowLongPtrW,
    IsWindow, LoadCursorW, RegisterClassExW, SetWindowLongPtrW, SetWindowPos, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, GWL_EXSTYLE, IDC_ARROW, MA_ACTIVATE, MA_NOACTIVATE,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WA_INACTIVE,
    WM_ACTIVATE, WM_ACTIVATEAPP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_DROPFILES,
    WM_ERASEBKGND, WM_GETOBJECT, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_NCDESTROY, WM_PAINT, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERENTER,
    WM_POINTERLEAVE, WM_POINTERUP, WM_POINTERUPDATE, WM_POWERBROADCAST, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use y901_runtime::{FontConfig, RawEvent};
use y901_ui::{MouseButton, Rect, RenderCtx, UiTree};

use crate::backend::D3dBackend;

#[cfg(feature = "a11y")]
use y901_a11y::accesskit::{ActionRequest, TreeUpdate};
#[cfg(feature = "a11y")]
use y901_a11y::platform::windows_uia::{AccessKitHwnd, WindowsUia};
#[cfg(feature = "a11y")]
use y901_a11y::platform::NodeIdMap;

/// 焦点同步失败的性质。
///
/// 瞬时错误可以保留表面并在下一次同步重试；永久错误说明表面身份/ownership
/// 已经失效，继续重试只会让旧 HWND 处于半可信状态，必须丢弃表面并回退。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PopupFocusSyncError {
    Transient(String),
    Permanent(String),
}

impl PopupFocusSyncError {
    pub(crate) fn is_permanent(&self) -> bool {
        matches!(self, Self::Permanent(_))
    }

    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Transient(message) | Self::Permanent(message) => message,
        }
    }
}

#[derive(Clone, Copy)]
struct PopupOwnerEntry {
    owner: isize,
    token: u64,
    keyboard_focused: bool,
    pointer_grabbed: bool,
    pointer_buttons_down: u8,
    ime_epoch: u64,
    pending_dpi: Option<u32>,
}

/// `HWND` → owner 与键盘焦点状态。
///
/// 焦点事实源仍是 `UiTree.native_popup_stack().focus_owner`；这里只记录该事实
/// 已成功落实到哪个 OS 弹层，供 `WM_MOUSEACTIVATE` 同步返回结果，避免维护
/// 第二份可独立改变的焦点策略。
static OWNERS: Mutex<Option<std::collections::HashMap<isize, PopupOwnerEntry>>> = Mutex::new(None);
static CLASS_READY: OnceLock<bool> = OnceLock::new();
/// 每个原生表面唯一。HWND 可以被系统复用，token 不会。
static NEXT_POPUP_TOKEN: AtomicU64 = AtomicU64::new(1);

/// 移动/缩放弹层时只改变几何，不让 Windows 顺手调整 z-order。
const POPUP_SET_RECT_FLAGS: u32 =
    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;

/// 扩展样式变更后让非客户区缓存立即重算；焦点切换必须在这次刷新之后进行。
const POPUP_STYLE_REFRESH_FLAGS: u32 =
    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;

fn with_owners<R>(
    f: impl FnOnce(&mut std::collections::HashMap<isize, PopupOwnerEntry>) -> R,
) -> R {
    let mut guard = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(std::collections::HashMap::new))
}

fn next_popup_token() -> u64 {
    let token = NEXT_POPUP_TOKEN.fetch_add(1, Ordering::Relaxed);
    if token == 0 {
        // 只有 u64 回绕才会拿到 0；0 保留为 GWLP_USERDATA 的“未登记”。
        NEXT_POPUP_TOKEN.fetch_add(1, Ordering::Relaxed)
    } else {
        token
    }
}

fn register_owner(popup: HWND, owner: HWND, token: u64) {
    with_owners(|m| {
        m.insert(
            popup as isize,
            PopupOwnerEntry {
                owner: owner as isize,
                token,
                keyboard_focused: false,
                pointer_grabbed: false,
                pointer_buttons_down: 0,
                ime_epoch: 0,
                pending_dpi: None,
            },
        );
    });
}

/// 只有表项 token 完全匹配时才移除；旧表面 Drop/收口不能误删复用 HWND 的新表项。
fn unregister_owner_if_token(popup: HWND, token: u64) -> bool {
    with_owners(|m| match m.get(&(popup as isize)) {
        Some(entry) if entry.token == token => {
            m.remove(&(popup as isize));
            true
        }
        _ => false,
    })
}

fn entry_for(popup: HWND, token: u64) -> Option<PopupOwnerEntry> {
    with_owners(|m| m.get(&(popup as isize)).copied()).filter(|entry| entry.token == token)
}

fn window_token(hwnd: HWND) -> u64 {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u64 }
}

fn set_window_token(hwnd: HWND, token: u64) {
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, token as isize);
    }
}

/// 同时检查窗口自己的 USERDATA token 与 OWNERS 表项。
///
/// `identity_alive()` 还需要 `IsWindow`，这里是所有 raw 改动前的轻量身份
/// 前置条件；调用方仍必须在 raw 调用后再次检查，因为 `SetWindowPos` 等调用
/// 可能派发消息，给外部销毁/复用 HWND 留下窗口。
fn registered_identity(hwnd: HWND, owner: HWND, token: u64) -> bool {
    token != 0
        && entry_for(hwnd, token).is_some_and(|entry| entry.owner == owner as isize)
        && window_token(hwnd) == token
}

/// 销毁一个仍登记在 OWNERS 中的弹层 HWND。
///
/// **顺序很重要**：在 `DestroyWindow` 之前不能先按 token 注销，否则一旦外部
/// 销毁/复用发生在释放焦点与销毁之间，后续裸 `IsWindow`/`DestroyWindow` 就
/// 失去了判断新 HWND 是否属于本表面的唯一凭据。成功路径让 `WM_NCDESTROY`
/// 按 token 注销；只有 `DestroyWindow` 失败且窗口仍存活时才做 token 兜底。
fn destroy_registered_popup(hwnd: HWND, owner: HWND, token: u64, context: &str) -> bool {
    if hwnd.is_null() || !registered_identity(hwnd, owner, token) {
        // 身份已失效时不能对数字 HWND 做任何 raw 销毁操作；这里也不注销
        // 表项，避免旧对象误删同 HWND 的新表项。
        return false;
    }
    if unsafe { DestroyWindow(hwnd) } != 0 {
        // `WM_NCDESTROY` 已经按窗口自己的 USERDATA token 注销。
        return true;
    }

    let still_alive = unsafe { IsWindow(hwnd) } != 0;
    if still_alive {
        let unregistered = unregister_owner_if_token(hwnd, token);
        eprintln!(
            "[y901] {context} DestroyWindow 返回失败，窗口仍存活：hwnd=0x{:X} token={token} unregistered={unregistered}",
            hwnd as isize
        );
    }
    false
}

/// 只按**当前窗口自己的 USERDATA token** 查 owner。
///
/// 不能只按数字 HWND 查表：HWND 被系统复用后，旧表项可能还在（或新窗口
/// 属于别的 owner），按数字查会把消息路由给错误的主窗口。
fn owner_for_window(popup: HWND) -> Option<HWND> {
    let token = window_token(popup);
    if token == 0 {
        return None;
    }
    entry_for(popup, token)
        .map(|entry| entry.owner)
        .map(|owner| owner as HWND)
        .filter(|owner| !owner.is_null())
}

fn registered_keyboard_focused(hwnd: HWND, token: u64, owner: HWND) -> bool {
    token != 0
        && entry_for(hwnd, token)
            .is_some_and(|entry| entry.owner == owner as isize && entry.keyboard_focused)
}

fn update_keyboard_focus_state(popup: HWND, owner: HWND, token: u64, focused: bool) -> bool {
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != token {
            return false;
        }
        entry.keyboard_focused = focused;
        true
    })
}

fn update_ime_epoch_state(popup: HWND, owner: HWND, token: u64, epoch: u64) -> bool {
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != token {
            return false;
        }
        entry.ime_epoch = epoch;
        true
    })
}

/// 把 IME 事实源绑定到本弹层，并把当前 epoch 记进弹层身份表。
///
/// 返回 `None` 表示 HWND/token/owner 已失效；调用方不得继续转发 IME。
pub(crate) fn bind_popup_ime_source(popup: HWND, owner: HWND) -> Option<u64> {
    let token = window_token(popup);
    if !registered_identity(popup, owner, token) {
        return None;
    }
    let epoch = crate::window::bind_ime_owner(owner, popup);
    update_ime_epoch_state(popup, owner, token, epoch).then_some(epoch)
}

pub(crate) fn clear_popup_ime_source(popup: HWND, owner: HWND) {
    let token = window_token(popup);
    if token == 0 || !registered_identity(popup, owner, token) {
        return;
    }
    let _ = crate::window::clear_ime_owner_if_source(owner, popup);
    update_ime_epoch_state(popup, owner, token, 0);
}

/// 弹层转发 IME 消息时携带的绑定世代。
pub(crate) fn ime_epoch_for_window(popup: HWND, owner: HWND) -> Option<u64> {
    let token = window_token(popup);
    if !registered_identity(popup, owner, token) {
        return None;
    }
    entry_for(popup, token)
        .filter(|entry| entry.owner == owner as isize)
        .map(|entry| entry.ime_epoch)
}

fn set_pending_dpi(popup: HWND, owner: HWND, dpi: u32) -> bool {
    let token = window_token(popup);
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != token {
            return false;
        }
        entry.pending_dpi = Some(dpi);
        true
    })
}

fn pending_dpi(popup: HWND, owner: HWND) -> Option<u32> {
    let token = window_token(popup);
    if !registered_identity(popup, owner, token) {
        return None;
    }
    entry_for(popup, token)
        .filter(|entry| entry.owner == owner as isize)
        .and_then(|entry| entry.pending_dpi)
}

fn clear_pending_dpi(popup: HWND, owner: HWND) -> bool {
    let token = window_token(popup);
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != token {
            return false;
        }
        entry.pending_dpi = None;
        true
    })
}

fn registered_pointer_grabbed(hwnd: HWND, token: u64, owner: HWND) -> bool {
    token != 0
        && entry_for(hwnd, token)
            .is_some_and(|entry| entry.owner == owner as isize && entry.pointer_grabbed)
}

fn update_pointer_grab_state(popup: HWND, owner: HWND, token: u64, grabbed: bool) -> bool {
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != token {
            return false;
        }
        entry.pointer_grabbed = grabbed;
        true
    })
}

pub(crate) fn update_pointer_buttons(popup: HWND, owner: HWND, mask: u8, down: bool) -> bool {
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != window_token(popup) {
            return false;
        }
        if down {
            entry.pointer_buttons_down |= mask;
        } else {
            entry.pointer_buttons_down &= !mask;
        }
        true
    })
}

pub(crate) fn take_pointer_buttons(popup: HWND, owner: HWND) -> u8 {
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return 0;
        };
        if entry.owner != owner as isize || entry.token != window_token(popup) {
            return 0;
        }
        std::mem::take(&mut entry.pointer_buttons_down)
    })
}

pub(crate) fn add_pointer_buttons(popup: HWND, owner: HWND, mask: u8) -> bool {
    with_owners(|m| {
        let Some(entry) = m.get_mut(&(popup as isize)) else {
            return false;
        };
        if entry.owner != owner as isize || entry.token != window_token(popup) {
            return false;
        }
        entry.pointer_buttons_down |= mask;
        true
    })
}

fn registered_pointer_buttons_down(popup: HWND, token: u64, owner: HWND) -> u8 {
    if token == 0 {
        return 0;
    }
    entry_for(popup, token)
        .filter(|entry| entry.owner == owner as isize)
        .map(|entry| entry.pointer_buttons_down)
        .unwrap_or(0)
}

pub(crate) fn pointer_buttons(popup: HWND, owner: HWND) -> u8 {
    let token = window_token(popup);
    if token == 0 {
        return 0;
    }
    entry_for(popup, token)
        .filter(|entry| entry.owner == owner as isize)
        .map(|entry| entry.pointer_buttons_down)
        .unwrap_or(0)
}

/// 新激活窗口是否属于本主窗口的 Y901 原生弹层。
///
/// 只认 OWNERS 中登记过的直接弹层 HWND；外部应用窗口或未知窗口一律返回
/// `false`，让主窗口保持原有的失焦关闭语义。
pub(crate) fn is_popup_owned_by(owner: HWND, candidate: HWND) -> bool {
    !candidate.is_null() && candidate != owner && owner_for_window(candidate) == Some(owner)
}

/// `WM_ACTIVATE(WA_INACTIVE)` 的新激活窗口是否仍属于同一输入域。
///
/// 主窗口与同 owner 的原生弹层之间切换焦点不需要关闭弹层；`null`、外部
/// 应用窗口以及其它 owner 的弹层都属于真正失活。
fn activation_target_is_internal(owner: HWND, next: HWND, next_popup_owner: Option<HWND>) -> bool {
    !next.is_null() && (next == owner || next_popup_owner == Some(owner))
}

fn deactivation_target_is_internal(owner: HWND, next: HWND) -> bool {
    activation_target_is_internal(owner, next, owner_for_window(next))
}

pub(crate) fn capture_target_is_internal(owner: HWND, next: HWND) -> bool {
    deactivation_target_is_internal(owner, next)
}

fn has_no_activate(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    style & WS_EX_NOACTIVATE != 0
}

fn style_refresh_failure_injected() -> bool {
    std::env::var_os("Y901_TEST_POPUP_STYLE_REFRESH_FAIL").is_some()
}

fn popup_create_failure_injected(id: &str) -> bool {
    std::env::var_os("Y901_TEST_POPUP_CREATE_FAIL").is_some()
        || std::env::var("Y901_TEST_POPUP_CREATE_FAIL_ID")
            .ok()
            .is_some_and(|candidate| candidate == id)
}

fn popup_set_rect_failure_injected(id: &str) -> bool {
    if !cfg!(debug_assertions) {
        return false;
    }
    std::env::var("Y901_TEST_POPUP_SET_RECT_FAIL_ID")
        .ok()
        .is_some_and(|candidate| candidate == id)
}

fn popup_render_failure_injected(id: &str) -> bool {
    if !cfg!(debug_assertions) {
        return false;
    }
    std::env::var("Y901_TEST_POPUP_RENDER_FAIL_ID")
        .ok()
        .is_some_and(|candidate| candidate == id)
}

fn set_focus_failure_injected() -> bool {
    std::env::var_os("Y901_TEST_POPUP_SET_FOCUS_FAIL").is_some()
}

fn permanent_focus_failure_injected() -> bool {
    std::env::var_os("Y901_TEST_POPUP_FOCUS_PERMANENT_FAIL").is_some()
}

#[cfg(feature = "a11y")]
fn popup_a11y_failure_injected() -> bool {
    cfg!(debug_assertions) && std::env::var_os("Y901_TEST_POPUP_A11Y_FAIL").is_some()
}

fn set_no_activate(
    hwnd: HWND,
    owner: HWND,
    token: u64,
    enabled: bool,
) -> Result<(), PopupFocusSyncError> {
    if !registered_identity(hwnd, owner, token) {
        return Err(PopupFocusSyncError::Permanent(
            "更新弹层扩展样式前身份已失效".into(),
        ));
    }
    let current = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let desired = if enabled {
        current | WS_EX_NOACTIVATE
    } else {
        current & !WS_EX_NOACTIVATE
    };
    if desired != current {
        if !registered_identity(hwnd, owner, token) {
            return Err(PopupFocusSyncError::Permanent(
                "写弹层扩展样式前身份已失效".into(),
            ));
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired as isize);
        }
        if style_refresh_failure_injected() {
            // 模拟 SetWindowPos(SWP_FRAMECHANGED) 失败：样式已写入，必须回滚，
            // 否则会出现“样式改了但非客户区未刷新”的半应用状态。
            if registered_identity(hwnd, owner, token) {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current as isize);
                }
                return Err(PopupFocusSyncError::Transient(
                    "注入的 SetWindowPos(SWP_FRAMECHANGED) 刷新失败".into(),
                ));
            }
            return Err(PopupFocusSyncError::Permanent(
                "弹层身份在写入扩展样式后失效，无法安全回滚".into(),
            ));
        }
        let refreshed = unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                POPUP_STYLE_REFRESH_FLAGS,
            )
        };
        if !registered_identity(hwnd, owner, token) {
            return Err(PopupFocusSyncError::Permanent(
                "弹层身份在刷新扩展样式期间失效".into(),
            ));
        }
        if refreshed == 0 {
            // 样式位已经写进窗口，但非客户区刷新失败。回滚到旧值，让下一次
            // 焦点同步重新走完整的 SetWindowLongPtrW + SWP_FRAMECHANGED。
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current as isize);
            }
            return Err(PopupFocusSyncError::Transient(
                "SetWindowPos(SWP_FRAMECHANGED) 刷新弹层扩展样式失败，暂不切换键盘焦点".into(),
            ));
        }
    }
    if !registered_identity(hwnd, owner, token) {
        return Err(PopupFocusSyncError::Permanent(
            "更新弹层扩展样式后身份已失效".into(),
        ));
    }
    let actual = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if (actual & WS_EX_NOACTIVATE != 0) == enabled {
        Ok(())
    } else {
        // 最终读回不一致时尽量恢复旧样式，避免留下“样式已改但没有焦点”的
        // 半状态；若身份已经失效则不能再碰可能被复用的 HWND。
        if registered_identity(hwnd, owner, token) {
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current as isize);
            }
        }
        Err(PopupFocusSyncError::Transient(format!(
            "更新弹层 WS_EX_NOACTIVATE 失败：期望 {enabled}，实际 exstyle=0x{actual:08X}"
        )))
    }
}

/// `WM_MOUSEACTIVATE` 的纯决策核心：登记焦点、实际样式、实际焦点三者都
/// 必须支持“可激活”，不能只信 OWNERS 里的缓存位。
fn mouse_activation_decision(
    registered_focused: bool,
    has_no_activate_style: bool,
    actual_focus: HWND,
    popup: HWND,
) -> bool {
    registered_focused && !has_no_activate_style && actual_focus == popup
}

fn effective_keyboard_focused(hwnd: HWND) -> bool {
    let token = window_token(hwnd);
    let registered =
        token != 0 && entry_for(hwnd, token).is_some_and(|entry| entry.keyboard_focused);
    mouse_activation_decision(
        registered,
        has_no_activate(hwnd),
        unsafe { GetFocus() },
        hwnd,
    )
}

fn mouse_activate_result(focused: bool) -> LRESULT {
    if focused {
        MA_ACTIVATE as LRESULT
    } else {
        MA_NOACTIVATE as LRESULT
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn popup_class_ready() -> bool {
    *CLASS_READY.get_or_init(|| unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return false;
        }
        let class_name = wide("Y901PopupSurfaceClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc) != 0
    })
}

fn local_to_owner(popup: HWND, owner: HWND, x: i32, y: i32) -> Option<POINT> {
    let mut pt = POINT { x, y };
    if unsafe { ClientToScreen(popup, &mut pt) } == 0 {
        return None;
    }
    if unsafe { ScreenToClient(owner, &mut pt) } == 0 {
        return None;
    }
    Some(pt)
}

fn cursor_in_owner(owner: HWND) -> Option<POINT> {
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    if unsafe { ScreenToClient(owner, &mut pt) } == 0 {
        return None;
    }
    Some(pt)
}

fn mouse_button(msg: u32) -> MouseButton {
    match msg {
        WM_RBUTTONDOWN | WM_RBUTTONUP => MouseButton::Right,
        WM_MBUTTONDOWN | WM_MBUTTONUP => MouseButton::Middle,
        _ => MouseButton::Left,
    }
}

unsafe extern "system" fn popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // 默认处理会消费 `CREATESTRUCTW.lpszName` 并建立标准窗口非客户区状态。
        // 生产弹层标题为空且使用 `WS_POPUP`（没有标题栏），但仍不能伪造
        // “已成功创建”的返回值；与主窗口保持同一条默认处理路径。
        WM_NCCREATE => DefWindowProcW(hwnd, msg, wparam, lparam),
        WM_GETOBJECT => 0,
        WM_MOUSEACTIVATE => mouse_activate_result(effective_keyboard_focused(hwnd)),
        // 外部 WM_CLOSE（Alt+F4、任务栏关闭、显式 SendMessage）不能交给
        // DefWindowProc 静默 DestroyWindow：那会让表面在 OWNERS 已注销、
        // 树却仍认为它打开的状态下消失。这里只请求 owner 关闭原生弹层，
        // 由 after_frame/tree.close_native_popups 统一收口。
        WM_CLOSE => {
            if let Some(owner) = owner_for_window(hwnd) {
                crate::window::request_native_popup_dismiss(owner);
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam as u32 & 0xFFFF) == WA_INACTIVE {
                if let Some(owner) = owner_for_window(hwnd) {
                    let next_active = lparam as HWND;
                    if !deactivation_target_is_internal(owner, next_active) {
                        crate::window::set_window_active(owner, false);
                        crate::window::request_native_popup_dismiss(owner);
                        crate::window::cancel_pointer_input_all(owner);
                        crate::window::request_pointer_capture_lost(owner);
                    } else {
                        crate::window::set_window_active(owner, true);
                    }
                }
            } else if let Some(owner) = owner_for_window(hwnd) {
                crate::window::set_window_active(owner, true);
            }
            0
        }
        // `WM_ACTIVATEAPP(FALSE)` 是线程整体离开前台时最可靠的通知；主窗口
        // 与弹层都接收，避免 active window 已经是弹层时主窗口漏掉失焦。
        WM_ACTIVATEAPP => {
            if wparam == 0 {
                if let Some(owner) = owner_for_window(hwnd) {
                    crate::window::set_window_active(owner, false);
                    crate::window::request_native_popup_dismiss(owner);
                    crate::window::cancel_pointer_input_all(owner);
                    crate::window::request_pointer_capture_lost(owner);
                }
            }
            0
        }
        WM_POWERBROADCAST => match wparam as u32 {
            PBT_APMSUSPEND => {
                if let Some(owner) = owner_for_window(hwnd) {
                    crate::window::set_window_suspended(owner, true);
                }
                1
            }
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                if let Some(owner) = owner_for_window(hwnd) {
                    crate::window::set_window_suspended(owner, false);
                }
                1
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        },
        WM_SETFOCUS => {
            if let Some(owner) = owner_for_window(hwnd) {
                let _ = bind_popup_ime_source(hwnd, owner);
            }
            0
        }
        WM_KILLFOCUS => {
            if let Some(owner) = owner_for_window(hwnd) {
                clear_popup_ime_source(hwnd, owner);
            }
            0
        }
        WM_DPICHANGED => {
            let Some(owner) = owner_for_window(hwnd) else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            let new_dpi = (wparam as u32) & 0xFFFF;
            if !set_pending_dpi(hwnd, owner, new_dpi) {
                return 0;
            }
            // 原生弹层的几何由 UiTree 的 layer rect 单一所有；这里不能按
            // suggested rect 自行缩放，否则下一次 `set_rect` 会把它覆盖回去，
            // 造成“字体已 1.5x、窗口仍 1.0x”的半状态。只登记 DPI，字体与
            // 渲染器在 render 阶段提交，尺寸继续跟随树几何。
            crate::window::request_full_redraw(owner);
            0
        }
        WM_ERASEBKGND => 1,
        WM_DROPFILES => {
            // 落点是弹层客户区坐标；必须经屏幕坐标投回 owner，才能由主树命中。
            // `take_file_drop` 同时负责 DragFinish，即使 owner 已失效也会释放载荷。
            let (paths, local) = crate::window::take_file_drop(wparam as *mut std::ffi::c_void);
            if !paths.is_empty() {
                if let Some(owner) = owner_for_window(hwnd) {
                    if let Some(pt) = local_to_owner(hwnd, owner, local.x, local.y) {
                        crate::window::push(
                            owner,
                            RawEvent::FileDrop {
                                paths,
                                files: Vec::new(),
                                x: pt.x as f32,
                                y: pt.y as f32,
                            },
                        );
                        crate::window::request_full_redraw(owner);
                    }
                }
            }
            0
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_CHAR => {
            if let Some(owner) = owner_for_window(hwnd) {
                crate::window::dispatch_keyboard_message(owner, msg, wparam, lparam);
            }
            0
        }
        WM_SYSCHAR => 0,
        WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            let Some(owner) = owner_for_window(hwnd) else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            crate::window::dispatch_ime_message(hwnd, owner, msg, wparam, lparam)
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
        | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            let Some(owner) = owner_for_window(hwnd) else {
                return 0;
            };
            let x = (lparam as u32 & 0xFFFF) as i16 as i32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i16 as i32;
            let Some(pt) = local_to_owner(hwnd, owner, x, y) else {
                return 0;
            };
            let down = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN);
            let up = matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP);
            if up && !crate::window::pointer_button_is_down(hwnd, owner, msg) {
                return 0;
            }
            crate::window::note_pointer_button(hwnd, owner, msg, down);
            if down {
                // 与主窗口同语义：按下即捕获，不能等下一帧树确认
                // pointer_owner 后才启动 —— 用户可能在首帧前就拖出弹层。
                SetCapture(hwnd);
            } else if up && unsafe { GetCapture() } == hwnd {
                crate::window::release_pointer_capture_intentionally(owner);
            }
            match msg {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                    crate::window::push(
                        owner,
                        RawEvent::MouseDown {
                            x: pt.x as f32,
                            y: pt.y as f32,
                            button: mouse_button(msg),
                            mods: crate::window::modifiers(),
                        },
                    );
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                    crate::window::push(
                        owner,
                        RawEvent::MouseUp {
                            x: pt.x as f32,
                            y: pt.y as f32,
                            button: mouse_button(msg),
                            mods: crate::window::modifiers(),
                        },
                    );
                }
                _ => {
                    crate::window::push(
                        owner,
                        RawEvent::MouseMove {
                            x: pt.x as f32,
                            y: pt.y as f32,
                        },
                    );
                }
            }
            0
        }
        WM_POINTERDOWN
        | WM_POINTERUPDATE
        | WM_POINTERUP
        | WM_POINTERCAPTURECHANGED
        | WM_POINTERENTER
        | WM_POINTERLEAVE => {
            let Some(owner) = owner_for_window(hwnd) else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            if crate::window::dispatch_pointer_input_message(owner, hwnd, msg, wparam) {
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_CAPTURECHANGED => {
            if let Some(owner) = owner_for_window(hwnd) {
                crate::window::handle_pointer_capture_changed(hwnd, owner, lparam as HWND);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let Some(owner) = owner_for_window(hwnd) else {
                return 0;
            };
            let Some(pt) = crate::window::wheel_client_pos(owner, lparam) else {
                return 0;
            };
            crate::window::push(
                owner,
                crate::window::wheel_event(pt.x, pt.y, wparam as u64, crate::window::modifiers()),
            );
            0
        }
        WM_SETCURSOR => {
            let Some(owner) = owner_for_window(hwnd) else {
                return 0;
            };
            let Some(pt) = cursor_in_owner(owner) else {
                return 1;
            };
            crate::window::push(
                owner,
                RawEvent::SetCursor {
                    x: pt.x as f32,
                    y: pt.y as f32,
                },
            );
            1
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT {
                hdc: std::ptr::null_mut(),
                fErase: 0,
                rcPaint: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                fRestore: 0,
                fIncUpdate: 0,
                rgbReserved: [0; 32],
            };
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            if let Some(owner) = owner_for_window(hwnd) {
                crate::window::request_full_redraw(owner);
            }
            0
        }
        WM_NCDESTROY => {
            let token = window_token(hwnd);
            if let Some(owner) = owner_for_window(hwnd) {
                clear_popup_ime_source(hwnd, owner);
                crate::ime::tsf_destroy_source(owner as isize, hwnd as isize);
                crate::window::cancel_pointer_input_for_source(owner, hwnd);
            }
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            if token != 0 {
                unregister_owner_if_token(hwnd, token);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(feature = "a11y")]
#[derive(Default)]
struct NativePopupA11y {
    bridge: Option<WindowsUia>,
    node_ids: NodeIdMap,
    diagnostic: Option<String>,
    root_label: Option<String>,
}

#[cfg(feature = "a11y")]
fn update_root_label(update: &TreeUpdate) -> Option<String> {
    let root_id = update.tree.as_ref().map(|tree| tree.root)?;
    update
        .nodes
        .iter()
        .find(|(id, _)| *id == root_id)
        .and_then(|(_, node)| node.label())
        .filter(|label| !label.is_empty())
        .map(str::to_string)
}

pub(crate) struct NativePopupSurface {
    hwnd: HWND,
    /// 本表面唯一的身份 token；所有 OWNERS/Drop/焦点校验都必须同时匹配。
    token: u64,
    /// 登记时的主窗口 owner（用于身份校验，不维护第二份焦点事实源）。
    owner: HWND,
    id: String,
    d3d: Option<D3dBackend>,
    soft: Option<y901_render::soft::SoftBackend>,
    size: (u32, u32),
    keyboard_focused: bool,
    font_family: String,
    base_font_size: f32,
    dpi_scale: f32,
    #[cfg(feature = "a11y")]
    a11y: NativePopupA11y,
}

impl NativePopupSurface {
    pub(crate) fn open(
        owner: HWND,
        id: String,
        rect: Rect,
        soft_mode: bool,
        font: FontConfig,
        dpi_scale: f32,
        theme: y901_ui::theme::Theme,
    ) -> Result<Self, String> {
        if popup_create_failure_injected(&id) {
            return Err(format!("注入的原生弹层创建失败：{id}"));
        }
        if !popup_class_ready() {
            return Err("RegisterClassExW(Y901PopupSurfaceClass) failed".into());
        }
        let w = rect.w.round().max(1.0) as u32;
        let h = rect.h.round().max(1.0) as u32;
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        if instance.is_null() {
            return Err("GetModuleHandleW failed".into());
        }
        let token = next_popup_token();
        let class_name = wide("Y901PopupSurfaceClass");
        let title = wide("");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                w as i32,
                h as i32,
                owner,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err("CreateWindowExW(popup) failed".into());
        }
        set_window_token(hwnd, token);
        register_owner(hwnd, owner, token);
        // 原生弹层是覆盖在主窗口之上的独立顶层窗口；只给主窗口注册会让
        // 指针位于弹层时 OS 直接拒绝文件拖放。
        crate::window::enable_file_drop(hwnd);
        let base_font_size = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            font.size() / dpi_scale
        } else {
            font.size()
        };
        let font_family = font.family().to_string();

        let built = (|| -> Result<Self, String> {
            if soft_mode {
                let font_context = crate::backend::font::new_font_context()?;
                let (engine, cell) = crate::window::build_soft_font_engine(
                    &font_context,
                    font.family(),
                    font.size(),
                    true,
                )?;
                let mut soft = y901_render::soft::SoftBackend::new_with_font_context(
                    w,
                    h,
                    engine,
                    cell,
                    Some(theme),
                    font_context,
                )
                .map_err(|e| format!("popup soft backend init failed: {e}"))?;
                soft.set_dpi_scale(dpi_scale);
                Ok(Self {
                    hwnd,
                    token,
                    owner,
                    id,
                    d3d: None,
                    soft: Some(soft),
                    size: (w, h),
                    keyboard_focused: false,
                    font_family: font_family.clone(),
                    base_font_size,
                    dpi_scale,
                    #[cfg(feature = "a11y")]
                    a11y: NativePopupA11y::default(),
                })
            } else {
                let mut d3d = unsafe { D3dBackend::new(hwnd, w, h, theme, &font) }
                    .map_err(|e| format!("popup D3D11 init failed: {e}"))?;
                d3d.set_dpi_scale(dpi_scale);
                Ok(Self {
                    hwnd,
                    token,
                    owner,
                    id,
                    d3d: Some(d3d),
                    soft: None,
                    size: (w, h),
                    keyboard_focused: false,
                    font_family,
                    base_font_size,
                    dpi_scale,
                    #[cfg(feature = "a11y")]
                    a11y: NativePopupA11y::default(),
                })
            }
        })();
        match built {
            Ok(mut surface) => {
                #[cfg(feature = "a11y")]
                surface.attach_a11y();
                surface.show_at(owner, rect)?;
                Ok(surface)
            }
            Err(e) => {
                // 仍然保持 OWNERS 身份直到 DestroyWindow 进入 WM_NCDESTROY；
                // 失败路径在 helper 内按 token 收口并输出诊断。
                let _ = destroy_registered_popup(hwnd, owner, token, "弹层构造失败清理");
                Err(e)
            }
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn physical_size(&self) -> (u32, u32) {
        self.size
    }

    pub(crate) fn token_for_test(&self) -> u64 {
        self.token
    }

    /// 在窗口第一次显示前挂独立 UIA 根。
    ///
    /// 失败只记录在表面诊断里，不改变弹层创建结果；主窗口推送仍会保留该
    /// popup 子树，作为无障碍降级路径。
    #[cfg(feature = "a11y")]
    fn attach_a11y(&mut self) {
        if popup_a11y_failure_injected() {
            self.a11y.diagnostic = Some("注入的原生弹层 UIA 挂载失败".to_string());
        } else {
            match WindowsUia::try_new(AccessKitHwnd(self.hwnd)) {
                Ok(bridge) => self.a11y.bridge = Some(bridge),
                Err(error) => self.a11y.diagnostic = Some(error),
            }
        }
        if let Some(error) = self.a11y.diagnostic.as_deref() {
            eprintln!(
                "[y901] 原生弹层 {} 的 UIA 根不可用（表面继续运行）：{error}",
                self.id
            );
        }
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn a11y_active(&self) -> bool {
        self.a11y.bridge.is_some() && self.identity_alive()
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn push_a11y(&mut self, update: TreeUpdate, node_ids: NodeIdMap) -> bool {
        if !self.a11y_active() {
            return false;
        }
        let root_label = update_root_label(&update);
        let Some(bridge) = self.a11y.bridge.as_mut() else {
            return false;
        };
        bridge.push(update);
        self.a11y.node_ids = node_ids;
        self.a11y.root_label = root_label;
        true
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn take_a11y_actions(&mut self) -> Vec<ActionRequest> {
        if !self.a11y_active() {
            return Vec::new();
        }
        let Some(bridge) = self.a11y.bridge.as_mut() else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        while let Some(request) = bridge.poll_action() {
            actions.push(request);
        }
        actions
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn a11y_node_ids(&self) -> Option<&NodeIdMap> {
        self.a11y_active().then_some(&self.a11y.node_ids)
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn a11y_has_node(&self, y901_id: &str) -> bool {
        self.a11y_node_ids()
            .is_some_and(|map| map.accesskit_of(y901_id).is_some())
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn a11y_root_label_for_test(&self) -> Option<&str> {
        self.a11y.root_label.as_deref()
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn a11y_diagnostic_for_test(&self) -> Option<&str> {
        self.a11y.diagnostic.as_deref()
    }

    #[cfg(feature = "a11y")]
    fn release_a11y_before_destroy(&mut self) {
        if let Some(bridge) = self.a11y.bridge.take() {
            bridge.shutdown();
        }
        self.a11y.node_ids = NodeIdMap::default();
        self.a11y.root_label = None;
    }

    /// 表面是否仍由本 token/owner 唯一拥有。
    ///
    /// 不能只信 `IsWindow`：外部销毁后 HWND 可能被系统复用给新窗口，
    /// `IsWindow` 会返回真但已经不属于本表面。
    pub(crate) fn identity_alive(&self) -> bool {
        !self.hwnd.is_null()
            && !self.owner.is_null()
            && entry_for(self.hwnd, self.token)
                .is_some_and(|entry| entry.owner == self.owner as isize)
            && window_token(self.hwnd) == self.token
            && unsafe { IsWindow(self.hwnd) } != 0
    }

    fn rebuild_font_for_scale(&mut self, scale: f32) -> Result<(), String> {
        let physical_size = (self.base_font_size * scale).max(1.0);
        if let Some(d3d) = self.d3d.as_mut() {
            let font = y901_runtime::FontConfig::new(self.font_family.clone(), physical_size);
            d3d.set_font_for_scale(&font)?;
            d3d.set_dpi_scale(scale);
        } else if let Some(soft) = self.soft.as_mut() {
            let (engine, cell) = crate::window::build_soft_font_engine(
                soft.font_context(),
                &self.font_family,
                physical_size,
                false,
            )?;
            soft.set_font_for_scale(engine, cell);
            soft.set_dpi_scale(scale);
        } else {
            return Err("native popup has no renderer".into());
        }
        self.dpi_scale = scale;
        Ok(())
    }

    fn refresh_surface_size(&mut self) -> Result<(), String> {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetClientRect(self.hwnd, &mut rect) } == 0 {
            return Err("GetClientRect(popup) failed".into());
        }
        let w = (rect.right - rect.left).max(1) as u32;
        let h = (rect.bottom - rect.top).max(1) as u32;
        if self.size == (w, h) {
            return Ok(());
        }
        let resized = if let Some(d3d) = self.d3d.as_mut() {
            unsafe { d3d.resize(w, h) }
        } else if let Some(soft) = self.soft.as_mut() {
            soft.resize(w, h)
        } else {
            false
        };
        if !resized {
            return Err(format!("popup DPI resize failed: {w}x{h}"));
        }
        self.size = (w, h);
        Ok(())
    }

    /// 消费 wndproc 在 `WM_DPICHANGED` 登记的 DPI，并重建字体/表面。
    ///
    /// 失败时保留 pending 并返回 `Err`；当前调用方按既有策略整栈回退，
    /// 不会把半更新的 DPI 当成功。这里不宣称“下一帧一定还能重试”。
    pub(crate) fn apply_pending_dpi(&mut self) -> Result<(), String> {
        let Some(dpi) = pending_dpi(self.hwnd, self.owner) else {
            return Ok(());
        };
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        if (scale - self.dpi_scale).abs() > 0.001 {
            self.rebuild_font_for_scale(scale)?;
        }
        self.refresh_surface_size()?;
        let _ = clear_pending_dpi(self.hwnd, self.owner);
        Ok(())
    }

    #[doc(hidden)]
    pub(crate) fn dpi_scale_for_test(&self) -> f32 {
        self.dpi_scale
    }

    /// 永久失败时同步清掉两侧缓存，避免留下 `keyboard_focused=true`
    /// 但实际没有焦点的半状态。
    fn permanent_focus_error(&mut self, message: impl Into<String>) -> PopupFocusSyncError {
        self.keyboard_focused = false;
        let _ = update_keyboard_focus_state(self.hwnd, self.owner, self.token, false);
        PopupFocusSyncError::Permanent(message.into())
    }

    /// 瞬时失败后升级为永久：身份已丢失时重试没有意义。
    fn retry_or_permanent(&mut self, error: PopupFocusSyncError) -> PopupFocusSyncError {
        if self.identity_alive() {
            error
        } else {
            self.permanent_focus_error(format!("弹层身份在焦点同步期间失效：{}", error.message()))
        }
    }

    /// 让 OS 键盘焦点跟随树发布的 `NativePopupStack.focus_owner`。
    ///
    /// 幂等：已处于目标状态时不重复改样式或抢焦点。释放焦点时只有当前焦点
    /// 仍在该弹层上才回给主窗口，绝不把外部应用的前台焦点抢走。
    ///
    /// 错误分为瞬时可重试与永久失效（HWND/token/owner 不匹配）。永久错误
    /// 绝不能每帧保留表面重试，调用方必须丢弃表面并回退/重建。
    pub(crate) fn set_keyboard_focused(
        &mut self,
        owner: HWND,
        focused: bool,
    ) -> Result<(), PopupFocusSyncError> {
        if self.hwnd.is_null()
            || !registered_identity(self.hwnd, self.owner, self.token)
            || unsafe { IsWindow(self.hwnd) } == 0
        {
            return Err(self.permanent_focus_error("原生弹层 HWND 已失效，无法同步键盘焦点"));
        }
        if owner != self.owner {
            return Err(self.permanent_focus_error("原生弹层 owner 参数与登记身份不一致"));
        }
        match entry_for(self.hwnd, self.token) {
            Some(entry) if entry.owner == owner as isize => {}
            Some(_) => {
                return Err(
                    self.permanent_focus_error("原生弹层 ownership 已变化，拒绝同步键盘焦点")
                )
            }
            None => return Err(self.permanent_focus_error("原生弹层未登记 owner 或 token 已过期")),
        }
        if permanent_focus_failure_injected() {
            return Err(self.permanent_focus_error("注入的永久焦点同步失败"));
        }

        if focused {
            let focus_is_popup = unsafe { GetFocus() } == self.hwnd;
            if self.keyboard_focused
                && focus_is_popup
                && !has_no_activate(self.hwnd)
                && registered_keyboard_focused(self.hwnd, self.token, owner)
            {
                return Ok(());
            }
            if let Err(err) = set_no_activate(self.hwnd, owner, self.token, false) {
                self.keyboard_focused = false;
                let _ = update_keyboard_focus_state(self.hwnd, owner, self.token, false);
                return Err(self.retry_or_permanent(err));
            }
            if set_focus_failure_injected() {
                let restore = set_no_activate(self.hwnd, owner, self.token, true);
                self.keyboard_focused = false;
                let _ = update_keyboard_focus_state(self.hwnd, owner, self.token, false);
                return Err(PopupFocusSyncError::Transient(match restore {
                    Ok(()) => "注入的 SetFocus(原生弹层) 失败".into(),
                    Err(err) => format!(
                        "注入的 SetFocus 失败，且恢复 NOACTIVATE 失败：{}",
                        err.message()
                    ),
                }));
            }
            unsafe {
                SetFocus(self.hwnd);
            }
            if unsafe { GetFocus() } != self.hwnd {
                let restore = set_no_activate(self.hwnd, owner, self.token, true);
                self.keyboard_focused = false;
                let _ = update_keyboard_focus_state(self.hwnd, owner, self.token, false);
                let error = PopupFocusSyncError::Transient(match restore {
                    Ok(()) => "SetFocus(原生弹层) 失败".into(),
                    Err(err) => format!(
                        "SetFocus(原生弹层) 失败，且恢复 NOACTIVATE 失败：{}",
                        err.message()
                    ),
                });
                return Err(self.retry_or_permanent(error));
            }
            self.keyboard_focused = true;
            if !update_keyboard_focus_state(self.hwnd, owner, self.token, true) {
                // 实际焦点已经在本窗口，但 OWNERS 身份已失效；不能把半状态
                // 报成成功，也不能把焦点留给一个不再受控的 HWND。
                self.keyboard_focused = false;
                let _ = set_no_activate(self.hwnd, owner, self.token, true);
                // owner 仍存活时 best-effort 归还键盘焦点；弹层之后会被丢弃，
                // 不能让焦点停在一个 OWNERS 已不认识的 HWND 上。
                if unsafe { IsWindow(owner) } != 0 {
                    unsafe {
                        SetFocus(owner);
                    }
                }
                return Err(self.permanent_focus_error("原生弹层 owner/token 在同步焦点期间消失"));
            }
            let _ = bind_popup_ime_source(self.hwnd, owner);
            return Ok(());
        }

        if let Err(err) = set_no_activate(self.hwnd, owner, self.token, true) {
            self.keyboard_focused = false;
            let _ = update_keyboard_focus_state(self.hwnd, owner, self.token, false);
            return Err(self.retry_or_permanent(err));
        }
        self.keyboard_focused = false;
        if !update_keyboard_focus_state(self.hwnd, owner, self.token, false) {
            return Err(self.permanent_focus_error("原生弹层 owner/token 在释放焦点期间消失"));
        }
        // 样式恢复后再看实际焦点：如果样式切换已经让焦点离开弹层，绝不能
        // 再调用 SetFocus(owner) 抢走外部应用/其他窗口的焦点。
        let had_focus = unsafe { GetFocus() } == self.hwnd;
        if !had_focus {
            return Ok(());
        }
        if unsafe { IsWindow(owner) } == 0 {
            return Err(self.permanent_focus_error("主窗口 HWND 已失效，无法归还弹层键盘焦点"));
        }
        unsafe {
            SetFocus(owner);
        }
        if unsafe { GetFocus() } != owner {
            return Err(self.retry_or_permanent(PopupFocusSyncError::Transient(
                "SetFocus(主窗口) 归还弹层焦点失败".into(),
            )));
        }
        clear_popup_ime_source(self.hwnd, owner);
        let _ = crate::window::bind_ime_owner(owner, owner);
        Ok(())
    }

    pub(crate) fn keyboard_focused_for_test(&self) -> bool {
        self.keyboard_focused
    }

    /// 只有树发布的 `pointer_owner` 对应表面才允许在鼠标按下时抓取指针。
    pub(crate) fn set_pointer_capture_enabled(
        &mut self,
        owner: HWND,
        enabled: bool,
    ) -> Result<(), PopupFocusSyncError> {
        if owner != self.owner
            || !registered_identity(self.hwnd, self.owner, self.token)
            || unsafe { IsWindow(self.hwnd) } == 0
        {
            return Err(PopupFocusSyncError::Permanent(
                "原生弹层身份已失效，无法同步指针抓取所有权".into(),
            ));
        }
        let was_enabled = registered_pointer_grabbed(self.hwnd, self.token, owner);
        if !update_pointer_grab_state(self.hwnd, owner, self.token, enabled) {
            return Err(PopupFocusSyncError::Permanent(
                "原生弹层 owner/token 在同步指针抓取期间消失".into(),
            ));
        }
        let buttons_down = registered_pointer_buttons_down(self.hwnd, self.token, owner);
        if enabled {
            // 首帧同步前用户可能已经按住并拖出弹层。树确认 pointer_owner
            // 后补一次 SetCapture，保证后续 Move/Up 不会落到桌面上。
            if buttons_down != 0 && unsafe { GetCapture() } != self.hwnd {
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
        } else if unsafe { GetCapture() } == self.hwnd && (was_enabled || buttons_down == 0) {
            // 普通点击在树里没有持久 capture：保持 OS 捕获到 MouseUp，
            // 不能在首帧渲染时提前释放。只有树确实撤回授权，或按键已全部
            // 松开，才由后端主动释放。
            crate::window::release_pointer_capture_intentionally(owner);
        }
        Ok(())
    }

    #[doc(hidden)]
    pub(crate) fn pointer_grabbed_for_test(&self) -> bool {
        registered_pointer_grabbed(self.hwnd, self.token, self.owner)
    }

    /// 显式把表面插到 owned popup 组的指定位置之后。
    ///
    /// 几何更新使用 `SWP_NOZORDER`；本方法只负责快照层序变化后的 restack，
    /// 由调用方从底到顶以 `HWND_TOP, 前一层, ...` 串成相对链，避免每帧
    /// 扰动 z-order，也避免依赖窗口创建顺序。
    pub(crate) fn restack_after(&self, owner: HWND, insert_after: HWND) -> Result<(), String> {
        if owner != self.owner || !self.identity_alive() {
            return Err(format!(
                "原生弹层身份已失效，拒绝 restack：hwnd=0x{:X} token={}",
                self.hwnd as isize, self.token
            ));
        }
        let ok = unsafe {
            SetWindowPos(
                self.hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
        };
        if ok == 0 {
            return Err(format!(
                "SetWindowPos(popup restack) failed: hwnd=0x{:X} token={}",
                self.hwnd as isize, self.token
            ));
        }
        if !self.identity_alive() {
            return Err(format!(
                "原生弹层身份在 restack 期间失效：hwnd=0x{:X} token={}",
                self.hwnd as isize, self.token
            ));
        }
        Ok(())
    }

    pub(crate) fn set_rect(&mut self, owner: HWND, rect: Rect) -> Result<(), String> {
        if owner != self.owner || !self.identity_alive() {
            return Err(format!(
                "原生弹层身份已失效，拒绝移动：hwnd=0x{:X} token={}",
                self.hwnd as isize, self.token
            ));
        }
        if popup_set_rect_failure_injected(&self.id) {
            return Err(format!("注入的原生弹层几何更新失败：{}", self.id));
        }
        self.show_at(owner, rect)
    }

    fn show_at(&mut self, owner: HWND, rect: Rect) -> Result<(), String> {
        let mut origin = POINT { x: 0, y: 0 };
        if unsafe { ClientToScreen(owner, &mut origin) } == 0 {
            return Err("ClientToScreen(owner) failed".into());
        }
        let w = rect.w.round().max(1.0) as u32;
        let h = rect.h.round().max(1.0) as u32;
        if (w, h) != self.size {
            let resized = if let Some(d3d) = self.d3d.as_mut() {
                unsafe { d3d.resize(w, h) }
            } else if let Some(soft) = self.soft.as_mut() {
                soft.resize(w, h)
            } else {
                false
            };
            if !resized {
                return Err(format!("popup resize failed: {w}x{h}"));
            }
            self.size = (w, h);
        }
        let x = origin.x + rect.x.round() as i32;
        let y = origin.y + rect.y.round() as i32;
        let ok = unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                x,
                y,
                w as i32,
                h as i32,
                POPUP_SET_RECT_FLAGS,
            )
        };
        if ok == 0 {
            return Err("SetWindowPos(popup) failed".into());
        }
        Ok(())
    }

    pub(crate) fn render(
        &mut self,
        tree: &mut UiTree,
        layout_metrics: &dyn y901_ui::TextMetrics,
    ) -> Result<(), String> {
        if !self.identity_alive() {
            return Err(format!(
                "原生弹层身份已失效，拒绝渲染：hwnd=0x{:X} token={}",
                self.hwnd as isize, self.token
            ));
        }
        self.apply_pending_dpi()?;
        if popup_render_failure_injected(&self.id) {
            return Err(format!("注入的原生弹层渲染失败：{}", self.id));
        }
        let (w, h) = self.size;
        if let Some(d3d) = self.d3d.as_mut() {
            d3d.begin();
            d3d.set_dirty_bounds(None);
            if !tree.render_native_popup_with_metrics(&self.id, d3d, layout_metrics) {
                return Err(format!("native popup not renderable: {}", self.id));
            }
            let _ = unsafe { d3d.present(self.hwnd, w, h, 1) }?;
            return Ok(());
        }
        if let Some(soft) = self.soft.as_mut() {
            soft.begin_frame();
            soft.clear();
            if !tree.render_native_popup_with_metrics(&self.id, soft, layout_metrics) {
                return Err(format!("native popup not renderable: {}", self.id));
            }
            crate::window::gdi_present(self.hwnd, soft.pixels(), soft.width(), soft.height())
                .map_err(|err| format!("原生弹层 GDI 上屏失败：{err}"))?;
            return Ok(());
        }
        Err("native popup has no renderer".into())
    }
}

impl Drop for NativePopupSurface {
    fn drop(&mut self) {
        // 只有表项仍是本 token/owner 时才能触碰 HWND。外部 DestroyWindow
        // 后 HWND 可能被系统复用给新窗口：旧 Drop 绝不能 unregister、
        // SetFocus 或 Destroy 那个新窗口。
        if self.identity_alive() {
            if unsafe { GetCapture() } == self.hwnd {
                crate::window::release_pointer_capture_intentionally(self.owner);
            }
            let _ = self.set_keyboard_focused(self.owner, false);
        }
        // 渲染器必须先于 HWND 释放：D3D 交换链/soft 帧缓冲的析构不得依赖
        // 已 DestroyWindow 的句柄。即使窗口身份已失效，这里也要无条件清空。
        #[cfg(feature = "a11y")]
        if self.identity_alive() {
            self.release_a11y_before_destroy();
        }
        self.d3d = None;
        self.soft = None;
        // 释放焦点/渲染器期间可能派发消息，外部销毁或 HWND 复用仍可能发生；
        // 销毁前必须再次确认身份，且不能提前 unregister（WM_NCDESTROY 才是
        // 成功销毁的注销点）。
        if self.identity_alive() {
            crate::ime::tsf_destroy_source(self.owner as isize, self.hwnd as isize);
            let _ = destroy_registered_popup(self.hwnd, self.owner, self.token, "弹层 Drop");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        activation_target_is_internal, destroy_registered_popup, entry_for, local_to_owner,
        mouse_activate_result, mouse_activation_decision, next_popup_token, popup_class_ready,
        register_owner, unregister_owner_if_token, wide, with_owners, NativePopupSurface,
        POPUP_SET_RECT_FLAGS, POPUP_STYLE_REFRESH_FLAGS,
    };
    use crate::window::Window;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetWindowTextLengthW, GetWindowTextW, IsWindow,
        MA_ACTIVATE, MA_NOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WS_POPUP,
    };
    use y901_runtime::{FontConfig, Options};
    use y901_ui::{theme::Theme, Rect};

    static OWNER_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_owner_identity() -> (HWND, HWND, u64, u64) {
        let owner = 0x1001usize as HWND;
        let popup = 0xDEAD_BEEFusize as HWND;
        (owner, popup, next_popup_token(), next_popup_token())
    }

    #[test]
    fn popup_set_rect_flags_keep_z_order_stable() {
        assert_eq!(
            POPUP_SET_RECT_FLAGS & SWP_NOZORDER,
            SWP_NOZORDER,
            "移动/缩放原生弹层必须带 SWP_NOZORDER，不能隐式改变相对 z-order"
        );
        assert_eq!(POPUP_SET_RECT_FLAGS & SWP_NOACTIVATE, SWP_NOACTIVATE);
        assert_eq!(POPUP_SET_RECT_FLAGS & SWP_NOOWNERZORDER, SWP_NOOWNERZORDER);
        assert_eq!(POPUP_SET_RECT_FLAGS & SWP_SHOWWINDOW, SWP_SHOWWINDOW);
    }

    #[test]
    fn mouse_activation_tracks_keyboard_focus() {
        assert_eq!(
            mouse_activate_result(true) as u32,
            MA_ACTIVATE,
            "获得键盘所有权的弹层应允许鼠标激活"
        );
        assert_eq!(
            mouse_activate_result(false) as u32,
            MA_NOACTIVATE,
            "无键盘所有权的 Tooltip 类弹层不得抢焦点"
        );
    }

    #[test]
    fn popup_deactivation_ignores_only_same_owner_windows() {
        let owner = 1usize as HWND;
        let sibling_popup = 2usize as HWND;
        let external = 3usize as HWND;
        let other_owner_popup = 4usize as HWND;

        assert!(
            activation_target_is_internal(owner, owner, None),
            "弹层失焦给主窗口属于内部焦点转移"
        );
        assert!(
            activation_target_is_internal(owner, sibling_popup, Some(owner)),
            "同 owner 的已登记弹层属于内部焦点转移"
        );
        assert!(
            !activation_target_is_internal(owner, external, None),
            "外部窗口必须触发 dismiss"
        );
        assert!(
            !activation_target_is_internal(owner, other_owner_popup, Some(external)),
            "其它 owner 的弹层不能让当前 owner 保持打开"
        );
        assert!(
            !activation_target_is_internal(owner, std::ptr::null_mut(), None),
            "空 next 表示没有内部接管者，必须按失活处理"
        );
    }

    #[test]
    fn keyboard_focus_style_change_refreshes_nonclient_frame_first() {
        assert_eq!(
            POPUP_STYLE_REFRESH_FLAGS & SWP_FRAMECHANGED,
            SWP_FRAMECHANGED,
            "GWL_EXSTYLE 变更后必须用 SWP_FRAMECHANGED 让非客户区缓存立即生效"
        );
        assert_eq!(POPUP_STYLE_REFRESH_FLAGS & SWP_NOMOVE, SWP_NOMOVE);
        assert_eq!(POPUP_STYLE_REFRESH_FLAGS & SWP_NOSIZE, SWP_NOSIZE);
        assert_eq!(POPUP_STYLE_REFRESH_FLAGS & SWP_NOZORDER, SWP_NOZORDER);
        assert_eq!(POPUP_STYLE_REFRESH_FLAGS & SWP_NOACTIVATE, SWP_NOACTIVATE);
    }

    #[test]
    fn owner_registry_is_token_scoped_and_old_unregister_is_a_noop() {
        let _guard = OWNER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        with_owners(|m| m.clear());
        let (owner, popup, old_token, new_token) = test_owner_identity();

        register_owner(popup, owner, old_token);
        assert_eq!(
            entry_for(popup, old_token).map(|entry| entry.owner),
            Some(owner as isize)
        );

        // 同一 HWND 的系统复用/新表面登记：旧 token 的任何注销都必须失效。
        register_owner(popup, owner, new_token);
        assert!(!unregister_owner_if_token(popup, old_token));
        assert!(entry_for(popup, new_token).is_some());

        // 老对象走销毁收口时，身份不匹配就不得碰新表项；即使 fake HWND
        // 本身没有被系统创建，这个分支也只能停留在 registry 层。
        assert!(!destroy_registered_popup(
            popup,
            owner,
            old_token,
            "token 复用测试"
        ));
        assert!(entry_for(popup, new_token).is_some());
        assert!(unregister_owner_if_token(popup, new_token));
        with_owners(|m| m.clear());
    }

    #[test]
    fn mouse_activation_requires_registered_style_and_actual_focus() {
        let popup = 0x2002usize as HWND;
        let other = 0x3003usize as HWND;
        assert!(mouse_activation_decision(true, false, popup, popup));
        assert!(
            !mouse_activation_decision(true, true, popup, popup),
            "OWNERS 缓存为真但实际仍带 NOACTIVATE 时必须拒绝激活"
        );
        assert!(
            !mouse_activation_decision(true, false, other, popup),
            "实际焦点不在弹层时不能返回 MA_ACTIVATE"
        );
        assert!(!mouse_activation_decision(false, false, popup, popup));
    }

    /// 生产弹层故意使用空标题 + `WS_POPUP`（不需要标题栏）；但 wndproc 仍必须
    /// 走默认 `WM_NCCREATE`，不能用裸 `return 1` 跳过 `CREATESTRUCTW.lpszName`。
    /// 这里用真实窗口类传非空标题，直接证明默认处理确实建立了窗口标题。
    #[test]
    fn popup_nccreate_default_proc_applies_nonempty_title() {
        let _guard = OWNER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(popup_class_ready(), "弹层窗口类必须可注册");
        let expected = "Y901 原生弹层标题回归";

        // SAFETY: 使用当前模块的窗口类创建真实 HWND；所有指针在调用期间有效，
        // 测试结束前显式 DestroyWindow。
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            assert!(!instance.is_null(), "GetModuleHandleW 失败");
            let class_name = wide("Y901PopupSurfaceClass");
            let title = wide(expected);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                64,
                32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            assert!(!hwnd.is_null(), "CreateWindowExW(popup title probe) 失败");

            let len = GetWindowTextLengthW(hwnd);
            assert!(len > 0, "WM_NCCREATE 绕过默认处理后标题长度应为 0");
            let mut buffer = vec![0u16; len as usize + 1];
            let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
            assert_eq!(copied, len);
            assert_eq!(
                String::from_utf16_lossy(&buffer[..copied as usize]),
                expected
            );

            assert_ne!(DestroyWindow(hwnd), 0, "销毁标题探针窗口失败");
            assert_eq!(IsWindow(hwnd), 0);
        }
    }

    /// Drop 必须先把 D3D/soft 渲染器释放，再 DestroyWindow；从外部可观察的结果
    /// 是 HWND 消失且 owner registry 按 token 回收。渲染器内存泄漏没有进程级
    /// allocator 计数，无法在单测中量化。
    #[test]
    fn popup_drop_reclaims_window_and_owner_registry() {
        let _guard = OWNER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let owner_options = Options::new("popup drop owner", 320, 200);
        let owner = Window::create_forced_soft(&owner_options).expect("forced-soft owner");
        let popup = NativePopupSurface::open(
            owner.hwnd(),
            "popup-drop-regression".to_string(),
            Rect::new(10.0, 10.0, 120.0, 80.0),
            true,
            FontConfig::default(),
            owner.handle().scale(),
            Theme::DARK,
        )
        .expect("forced-soft 原生弹层应可创建");
        let hwnd = popup.hwnd();
        let token = popup.token_for_test();
        assert!(popup.identity_alive(), "弹层刚创建后身份必须有效");
        assert!(
            crate::window::file_drop_enabled(owner.hwnd()),
            "主窗口必须接受 WM_DROPFILES"
        );
        assert!(
            crate::window::file_drop_enabled(hwnd),
            "原生弹层必须单独注册 WS_EX_ACCEPTFILES，否则落在弹层上的文件没有目标"
        );
        let mapped = local_to_owner(hwnd, owner.hwnd(), 5, 7).expect("弹层落点必须可投回 owner");
        assert_eq!(
            (mapped.x, mapped.y),
            (15, 17),
            "弹层落点换算必须回到主树使用的 owner 客户区坐标系"
        );
        assert!(
            entry_for(hwnd, token).is_some(),
            "弹层创建后必须有 owner registry 表项"
        );

        drop(popup);

        // SAFETY: 只查询先前创建、现已由 Drop 销毁的句柄；不转移所有权。
        assert_eq!(unsafe { IsWindow(hwnd) }, 0, "Drop 后弹层 HWND 必须消失");
        assert!(
            entry_for(hwnd, token).is_none(),
            "WM_NCDESTROY 必须按 token 回收 owner registry"
        );
        // SAFETY: owner 仍在作用域内，查询只读。
        assert_ne!(
            unsafe { IsWindow(owner.hwnd()) },
            0,
            "弹层 Drop 不得销毁 owner"
        );
    }
}
