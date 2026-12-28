//! Win32 窗口与消息泵。
//!
//! **纪律**：`wndproc` 只把平台事件翻译成 `RawEvent` 推进队列，
//! 绝不触碰 `UiTree` / `Host`。这样窗口层可以被任何宿主复用，
//! 也让"事件翻译"成为可单测的纯函数（见 `y901_runtime::translate`）。

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 脏区列表的上限：超过就降级为整窗重绘。
///
/// 为什么要有上限：每块脏区都要一次 `scissor + clear`，且 CPU 侧要为每块
/// 脏区分别生成裁剪后的实例；碎片化到几十块时，清屏与命令生成本身反而
/// 比一次整帧更慢。
const MAX_DIRTY_RECTS: usize = 16;

/// 软件上屏允许连续暂缓重试的次数。
///
/// 首次失败 + 最多 3 次重试都返回可恢复状态；**第 4 次连续失败**才升级为
/// 致命错误。阈值必须是明确的，避免“永远重试”把 GDI 故障伪装成正常空闲。
const MAX_SOFT_PRESENT_RETRIES: u32 = 3;

/// 首次退避 16ms，之后 32ms、64ms。与 60fps 帧预算对齐，且不会忙等。
const SOFT_PRESENT_RETRY_BASE_MS: u64 = 16;

type PixelRect = (i32, i32, i32, i32);
type DirtyPlan = (Option<Vec<PixelRect>>, (u32, u64));

fn soft_present_retry_delay(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(3);
    Duration::from_millis(SOFT_PRESENT_RETRY_BASE_MS << shift)
}

#[derive(Debug, Default)]
struct SoftPresentRetry {
    /// 当前连续失败次数；成功上屏后清零。
    consecutive_failures: u32,
    /// 下一次允许尝试上屏的时间点。
    retry_at: Option<Instant>,
    /// 已安排的退避次数（诊断/验收）。
    retries_scheduled: u64,
    /// 失败后下一次尝试成功的次数。
    successful_retries: u64,
    /// `after_frame` 消费到并处理的整窗重绘请求次数（诊断/验收）。
    repaint_requests_consumed: u64,
}

impl SoftPresentRetry {
    fn wait_cap_ms(&self) -> Option<u32> {
        let remaining = self.retry_at?.saturating_duration_since(Instant::now());
        let millis = remaining
            .as_nanos()
            .saturating_add(999_999)
            .saturating_div(1_000_000);
        Some(millis.min(u32::MAX as u128) as u32)
    }

    fn remaining(&self) -> Option<Duration> {
        let remaining = self.retry_at?.saturating_duration_since(Instant::now());
        Some(remaining)
    }

    fn due(&self) -> bool {
        self.retry_at
            .is_none_or(|deadline| deadline <= Instant::now())
    }

    fn note_success(&mut self) {
        if self.consecutive_failures > 0 {
            self.successful_retries = self.successful_retries.saturating_add(1);
        }
        self.consecutive_failures = 0;
        self.retry_at = None;
    }
}

#[derive(Debug)]
enum RenderInnerError {
    /// GetDC/StretchDIBits 等可以靠下一帧重试恢复的上屏失败。
    TransientPresent(String),
    /// 设备丢失、契约破坏等不可恢复错误。
    Fatal(String),
}

impl std::fmt::Display for RenderInnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TransientPresent(error) | Self::Fatal(error) => f.write_str(error),
        }
    }
}

/// 脏区计数（供统计）：`(块数, 覆盖像素数)`。
///
/// `full` = 本帧整窗重绘（含"碎片超限升级"的情况）→ 块数记 1、面积记整窗。
/// 面积**不扣重叠**（各块之和），与 `FrameCounters::damaged_pixels` 的口径一致。
/// 宽高先升到 `i64` 再相减，面积用 `u128` 饱和累加，最后夹到 `u64`。
fn dirty_stats(
    list: Option<&[(i32, i32, i32, i32)]>,
    full: bool,
    viewport: (u32, u32),
) -> (u32, u64) {
    if full {
        let area = (viewport.0 as u128) * (viewport.1 as u128);
        return (1, area.min(u64::MAX as u128) as u64);
    }
    match list {
        Some(rects) => {
            let count = u32::try_from(rects.len()).unwrap_or(u32::MAX);
            let area = rects.iter().fold(0u128, |sum, &(l, t, r, b)| {
                // 先升到 i64 再相减：`i32::MAX - i32::MIN` 在 i32 上会溢出。
                let w = (r as i64 - l as i64).max(0) as u128;
                let h = (b as i64 - t as i64).max(0) as u128;
                sum.saturating_add(w.saturating_mul(h))
            });
            (count, area.min(u64::MAX as u128) as u64)
        }
        // 既不是整窗、又没有矩形列表：不可能发生（`plan_dirty_rects` 的契约），
        // 记 0 而不是猜。
        None => (0, 0),
    }
}

/// 把 `DirtyRegion` 转成后端要的矩形列表。
///
/// 返回：`None` = 整窗重绘（`full` 或脏区碎片超过上限）；
/// `Some(list)` = 逐块重绘。
///
/// 抽成独立函数是为了可测：`Window::render` 需要真实窗口，
/// 而这个决策本身只依赖 `DirtyRegion`。
fn plan_dirty_rects(dirty: &y901_ui::DirtyRegion) -> Option<Vec<(i32, i32, i32, i32)>> {
    if dirty.is_full() {
        return None;
    }
    let list: Vec<(i32, i32, i32, i32)> = dirty
        .rects()
        .iter()
        .map(|r| {
            (
                r.x.floor() as i32,
                r.y.floor() as i32,
                (r.x + r.w).ceil() as i32,
                (r.y + r.h).ceil() as i32,
            )
        })
        .collect();
    if list.is_empty() || list.len() > MAX_DIRTY_RECTS {
        return None;
    }
    Some(list)
}

/// 把脏矩形裁剪到视口内，返回实际会清屏/上屏的设备像素矩形。
///
/// `dirty_stats` 和 GDI 都必须使用同一份裁剪后的列表：否则统计会把视口外的
/// 面积算进受损像素，GDI 也可能收到负坐标。完全落在视口外的矩形直接丢弃。
fn clamp_dirty_rects(
    list: &[(i32, i32, i32, i32)],
    viewport: (u32, u32),
) -> Vec<(i32, i32, i32, i32)> {
    let max_x = viewport.0.min(i32::MAX as u32) as i32;
    let max_y = viewport.1.min(i32::MAX as u32) as i32;
    list.iter()
        .filter_map(|&(l, t, r, b)| {
            let l = l.clamp(0, max_x);
            let t = t.clamp(0, max_y);
            let r = r.clamp(0, max_x);
            let b = b.clamp(0, max_y);
            (r > l && b > t).then_some((l, t, r, b))
        })
        .collect()
}

/// 后端脏区规划：统计与实际提交必须消费**同一份**裁剪结果。
///
/// `rects == None` 或 `was_full` 都表示整窗；局部列表先裁到 viewport，
/// 再把裁剪后的同一份列表同时交给 `dirty_stats` 和 `set_dirty_bounds`。
/// 全裁掉时返回 `Some(empty)` 与 `(0, 0)`，而不是谎报整窗受损。
fn backend_dirty_plan(
    rects: Option<Vec<PixelRect>>,
    was_full: bool,
    viewport: (u32, u32),
) -> DirtyPlan {
    let full = was_full || rects.is_none();
    if full {
        return (None, dirty_stats(None, true, viewport));
    }
    let clamped = clamp_dirty_rects(rects.as_deref().unwrap_or(&[]), viewport);
    let stats = dirty_stats(Some(&clamped), false, viewport);
    (Some(clamped), stats)
}

use windows_sys::Win32::Foundation::{
    GetLastError, SetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetForegroundWindow, GetWindowLongPtrW, IsIconic, IsWindow, IsZoomed, LoadCursorW,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostMessageW, RegisterClassExW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, ENDSESSION_CLOSEAPP, ENDSESSION_CRITICAL,
    ENDSESSION_LOGOFF, GWLP_USERDATA, HTCLIENT, IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_SIZEALL,
    IDC_SIZENS, IDC_SIZEWE, MINMAXINFO, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
    PBT_APMSUSPEND, PM_REMOVE, QS_ALLINPUT, SIZE_MAXIMIZED, SIZE_MINIMIZED, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_ACTIVATEAPP, WM_CAPTURECHANGED,
    WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DROPFILES, WM_ENDSESSION,
    WM_FONTCHANGE, WM_GETMINMAXINFO, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCCREATE, WM_NCDESTROY,
    WM_NULL, WM_PAINT, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERENTER, WM_POINTERLEAVE,
    WM_POINTERUP, WM_POINTERUPDATE, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_QUIT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SIZE, WM_SYSCHAR,
    WM_SYSCOLORCHANGE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_THEMECHANGED, WNDCLASSEXW, WS_MAXIMIZEBOX,
    WS_OVERLAPPEDWINDOW, WS_THICKFRAME,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, MoveWindow, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_POPUP, WS_VISIBLE,
};
#[cfg(test)]
use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_ACCEPTFILES};

use y901_runtime::{
    LifecycleEvent, Options, RawEvent, SessionEndGuard, SessionEndInfo, WindowAttributes,
    WindowEvent, WindowPosition, WindowSize, WindowState,
};
use y901_ui::tree::MAX_NATIVE_POPUP_LAYERS;
use y901_ui::{
    Composition, Cursor, Key, Modifiers, MouseButton, NativePopupStack, PopupFocusOwner,
    PopupHosting, PopupImeAnchor, PopupPointerOwner, Pos, Rect, Role, Size, TextStoreCapabilities,
    UiTree, Widget,
};

use crate::backend::D3dBackend;
use crate::ime::{handle_ime_message, ImeAction, ImeState};

mod pointer_input;

thread_local! {
    /// 每个 GUI 线程一个高分辨率可等待定时器句柄；进程退出时由系统回收。
    static FRAME_TIMER: std::cell::Cell<windows_sys::Win32::Foundation::HANDLE> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
    /// 本线程是否已有窗口消费过外部 `WM_QUIT`。
    ///
    /// `WM_QUIT` 是线程级消息，但它只会被**一个** `PeekMessage` 取走；这里记住
    /// “本线程已收到退出”，让同线程其余窗口的下一次 `pump` 也返回 false。
    /// **未消费的 `WM_QUIT` 不做清除**：它可能排在其它的窗口/线程消息之后，
    /// 只摘除它会破坏 Win32 消息顺序。只要它仍在队列里，新窗口就按系统语义
    /// 看到退出；已消费后的标志才在最后一个旧窗口销毁后重置。
    static THREAD_QUIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// 本线程仍存活的 Y901 窗口数（成功创建 +1，`WM_NCDESTROY` 且 counted 时 -1）。
    ///
    /// 用途：本线程最后一个窗口销毁后，下一次建窗视为新消息循环，清掉
    /// `THREAD_QUIT`；窗口仍存活时则保留，保证兄弟窗口仍能看到线程级退出。
    static THREAD_WINDOWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 当前线程中「已进入 `WM_NCCREATE`、尚未从 `CreateWindowExW` 返回」的窗口栈。
    ///
    /// 用途：`CreateWindowExW` 可能在 `WM_NCCREATE` 之后失败并返回 NULL；此时
    /// 没有 HWND 可用来清理表项。记录 `(HWND, Arc<WindowLifecycle>)` 后，失败
    /// 清理只能按身份 `take_shared_if_lifecycle`，不会误删嵌套创建或已成功
    /// 窗口，也不会裸按可能被复用的 HWND 移除表项。
    static PENDING_NCCREATE: std::cell::RefCell<
        Vec<(HWND, Arc<WindowLifecycle>)>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

/// 跨线程唤醒句柄：后台线程（PTY 读、RPC）用它打断主循环的阻塞等待。
///
/// 为什么需要：主循环空闲时阻塞在 `MsgWaitForMultipleObjectsEx` 上（0% CPU），
/// 此时"网络/管道里来了数据"不会产生 Windows 消息，必须有人显式唤醒。
/// 该句柄是 `Send + Sync`，可以安全地clone到任意线程。
#[derive(Clone)]
pub struct WakeHandle {
    hwnd: HWND,
    /// 与本窗口共享的生命周期身份；用于在窗口销毁/句柄复用后拒绝投递。
    lifecycle: Arc<WindowLifecycle>,
}

// SAFETY: `PostMessageW` 是线程安全的；HWND 在窗口存活期间有效，
// 调用方需保证不在窗口销毁后继续使用（与 `Window` 同一个生命周期约束）。
unsafe impl Send for WakeHandle {}
unsafe impl Sync for WakeHandle {}

impl WakeHandle {
    /// 句柄仍属于创建它时的那个存活窗口。
    fn owns_live_window(&self) -> bool {
        !self.hwnd.is_null()
            && !self.lifecycle.destroyed.load(Ordering::SeqCst)
            && with_own_shared(self.hwnd, &self.lifecycle, false, |_| true)
    }

    /// 唤醒主循环（可在任意线程调用）。
    ///
    /// 原理：往窗口投一条 `WM_NULL`，`MsgWaitForMultipleObjectsEx` 会立刻返回。
    /// 副作用：主循环跑一帧（若无脏区则立刻回到等待）。
    /// 失败：窗口已销毁时静默忽略。
    pub fn wake(&self) {
        if !self.owns_live_window() {
            return;
        }
        // SAFETY: 句柄来自 Window::create，且刚按生命周期身份确认仍属于本窗口；
        // wndproc 对 WM_NULL 走 DefWindowProc。
        //
        // 注意：校验与 PostMessageW 之间仍存在极窄的销毁窗口；这里消除的是
        // “窗口已销毁后继续拿旧句柄投递”的常见错误，不是跨线程原子销毁协议。
        unsafe {
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
        }
    }
}

/// 一个窗口实例的生命周期状态，由 `WindowShared` 与 `Window` 共同持有。
///
/// **为何不靠线程消息**：线程消息没有窗口归属，可能被同线程另一个窗口或
/// 嵌套消息循环先取走。把“本窗口已销毁”放在两者共享的原子标志里，
/// 窗口自己的下一次 `pump` 一定能观察到，与消息队列如何分配无关。
struct WindowLifecycle {
    /// `WM_NCDESTROY` 已处理（或调用方确认窗口已销毁）。
    destroyed: AtomicBool,
    /// 仅诊断：区分同一 HWND 被系统复用前后的窗口实例。
    generation: u64,
}

impl WindowLifecycle {
    fn new() -> Self {
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
        Self {
            destroyed: AtomicBool::new(false),
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
        }
    }
}

const FONT_REFRESH_DEBOUNCE: Duration = Duration::from_millis(150);
const FONT_REFRESH_RETRY_BASE: Duration = Duration::from_millis(250);
const FONT_REFRESH_MAX_ATTEMPTS: u8 = 3;

/// `WM_FONTCHANGE` 的去抖与有限重试状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FontRefreshState {
    generation: u64,
    pending_generation: Option<u64>,
    deadline: Option<Instant>,
    failures: u8,
}

impl FontRefreshState {
    fn note(&mut self, now: Instant) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.pending_generation = Some(self.generation);
        self.deadline = Some(now + FONT_REFRESH_DEBOUNCE);
        self.failures = 0;
    }

    fn due_generation(&self, now: Instant) -> Option<u64> {
        let pending = self.pending_generation?;
        self.deadline
            .is_some_and(|deadline| deadline <= now)
            .then_some(pending)
    }

    fn wait_cap(&self, now: Instant) -> Option<Duration> {
        self.pending_generation?;
        Some(self.deadline.map_or(Duration::ZERO, |deadline| {
            deadline.saturating_duration_since(now)
        }))
    }

    fn finish_success(&mut self, attempted_generation: u64) -> bool {
        if self.pending_generation != Some(attempted_generation) {
            return false;
        }
        self.pending_generation = None;
        self.deadline = None;
        self.failures = 0;
        true
    }

    fn finish_failure(&mut self, attempted_generation: u64, now: Instant) -> bool {
        if self.pending_generation != Some(attempted_generation) {
            return self.pending_generation.is_some();
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= FONT_REFRESH_MAX_ATTEMPTS {
            self.pending_generation = None;
            self.deadline = None;
            self.failures = 0;
            return false;
        }
        let shift = u32::from(self.failures.saturating_sub(1)).min(4);
        self.deadline = Some(now + FONT_REFRESH_RETRY_BASE * (1u32 << shift));
        true
    }
}

fn ceil_wait_ms(duration: Duration) -> u32 {
    let millis = duration.as_millis();
    let rounded = if duration.subsec_nanos().is_multiple_of(1_000_000) {
        millis
    } else {
        millis.saturating_add(1)
    };
    rounded.min(u128::from(u32::MAX)) as u32
}

/// 每个窗口的共享状态，按 `HWND` 索引。
///
/// **为何用表而非裸指针**：`wndproc` 是自由函数，只拿得到 `hwnd`；
/// 表项在 `WM_NCCREATE` 插入、`WM_NCDESTROY` 移除，与窗口生死一一对应，
/// 没有裸指针就没有悬垂和 double free。
struct WindowShared {
    /// 与 `Window` 共享的销毁标志。
    lifecycle: Arc<WindowLifecycle>,
    /// 是否已计入 `WINDOW_COUNT` / `THREAD_WINDOWS`。
    ///
    /// `CreateWindowExW` 成功返回后才置 true；若系统在 `WM_NCCREATE` 之后
    /// 仍让创建失败，`WM_NCDESTROY` 不能递减一个从未加过的计数。
    counted: bool,
    /// 平台事件队列：wndproc 写，宿主读。
    queue: Vec<RawEvent>,
    /// 最近一次 `WM_SIZE` 的客户区尺寸。
    size: (u32, u32),
    /// 需要整帧重绘（一窗置位，只影响本窗）。
    need_full_redraw: bool,
    /// 输入过滤（语义绑当前窗口）。
    char_filter: Option<CharFilter>,
    /// 当前是否 fullscreen（状态机，避免重复切换）。
    fullscreen: bool,
    /// 全屏下按 Esc：wndproc 置位，`wait_events`（`&mut self`）消费。
    want_exit_fs: bool,
    /// 主窗口失焦：只关闭由原生表面托管的非模态浮层。
    dismiss_native_popups: bool,
    /// 当前在这个 owner 输入域内按下的鼠标键位图。
    ///
    /// 主窗口与弹层是不同 HWND，但共用同一 `UiTree`。Win32 的 capture
    /// 可能在同 owner 的窗口之间转移；转移时必须把“仍在按住”的事实一并
    /// 带过去，否则目标窗口之后的 `WM_CAPTURECHANGED` 会丢失手势。
    pointer_buttons_down: u8,
    /// 指针手势世代。新的 MouseDown 会推进世代并清掉旧的 lost 记录，
    /// 防止上一世代迟到的捕获丢失通知误伤同批次刚建立的新拖拽。
    pointer_gesture_epoch: u64,
    /// 待下一帧交给 `UiTree::notify_pointer_capture_lost` 的世代。
    pointer_capture_lost_epoch: Option<u64>,
    /// 后端主动 `ReleaseCapture` 时抑制一次“平台丢失”通知。
    ///
    /// 后端同步 `pointer_owner` 或正常 MouseUp 释放捕获不是失败；若不抑制，
    /// 下一帧会把仍在进行的新 owner 手势误当成平台收回。
    suppress_pointer_capture_lost: bool,
    /// **DPI 变化待处理标记**：`wndproc` 在 `WM_DPICHANGED` 时写入新 DPI，
    /// `after_frame`（拿得到 `&mut self` + `tree`）用 `take()` 消费 —— **只触发一次**。
    ///
    /// 为何不在 `wndproc` 里直接重建引擎：它是**自由函数**，拿不到 `Window`/`backend`/`tree`。
    pending_dpi: Option<u32>,
    /// **系统主题变化待检查标记**：`wndproc` 在 `WM_SETTINGCHANGE`（外观相关）、
    /// `WM_SYSCOLORCHANGE`、`WM_THEMECHANGED` 时置位；窗口的主题阶段消费。
    /// 只做一次注册表/高对比度查询，不在消息回调里做重活。
    theme_change_pending: bool,
    /// 系统字体变化待刷新状态：`WM_FONTCHANGE` 只记录去抖 deadline，
    /// 实际 DirectWrite 目录刷新和引擎重建留给帧边界。
    font_refresh: FontRefreshState,
    /// IME 组字状态。
    ///
    /// **必须每窗口一份**：它是输入法进程的**镜像**（正在组的那串字），
    /// 两个窗口同时组字时共用一份会**串字**（A 窗口的组字字符串出现在 B）。
    /// 旧实现是进程级 `static IME: OnceLock<Mutex<ImeState>>`。
    ime: ImeState,
    /// 会话结束查询守卫（Win32 `WM_QUERYENDSESSION`）。
    ///
    /// 与其它窗口状态一样按 `HWND` 分桶；多窗口各自持有自己的策略。
    session_end_guard: Option<SessionEndGuard>,
    /// 当前窗口属性；`WM_GETMINMAXINFO` 在消息回调里直接读取。
    window_attributes: WindowAttributes,
    /// 主窗口与原生弹层共享的触控/手写笔指针账本。
    pointer_input: pointer_input::PointerInputState,
    /// 最近一次上报给应用的窗口状态；只在真实转换时入队。
    reported_window_state: WindowState,
    /// 最近一次上报的客户区左上角（屏幕坐标，物理像素）。
    ///
    /// `None` 表示尚未观测到；`WM_MOVE` 在窗口创建/恢复期间可能重复发送同一坐标，
    /// 去重后应用不会收到无意义的移动事件。
    reported_window_pos: Option<(i32, i32)>,
    /// 平台级激活 / 挂起状态。两条轴独立，只在真实转换时入队。
    ///
    /// 初始值与 `AppHost` 一致：窗口创建后视为 active、未 suspended。
    lifecycle_state: PlatformLifecycleState,
}

/// 平台生命周期状态机。
///
/// 把去重逻辑放在 owner 级共享状态里，而不是依赖 `AppHost` 再吞一次重复事件：
/// 重复的 `RawEvent` 仍会污染事件队列、调试计数和 Inspector 时间线。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlatformLifecycleState {
    active: bool,
    suspended: bool,
}

impl PlatformLifecycleState {
    const fn new() -> Self {
        Self {
            active: true,
            suspended: false,
        }
    }

    fn set_active(&mut self, active: bool) -> Option<LifecycleEvent> {
        if self.active == active {
            return None;
        }
        self.active = active;
        Some(if active {
            LifecycleEvent::Activated
        } else {
            LifecycleEvent::Deactivated
        })
    }

    fn set_suspended(&mut self, suspended: bool) -> Option<LifecycleEvent> {
        if self.suspended == suspended {
            return None;
        }
        self.suspended = suspended;
        Some(if suspended {
            LifecycleEvent::Suspended
        } else {
            LifecycleEvent::Resumed
        })
    }
}

impl WindowShared {
    fn new() -> Self {
        Self {
            lifecycle: Arc::new(WindowLifecycle::new()),
            counted: false,
            pending_dpi: None,
            theme_change_pending: false,
            font_refresh: FontRefreshState::default(),
            queue: Vec::new(),
            size: (0, 0),
            need_full_redraw: false,
            char_filter: None,
            fullscreen: false,
            want_exit_fs: false,
            dismiss_native_popups: false,
            pointer_buttons_down: 0,
            pointer_gesture_epoch: 0,
            pointer_capture_lost_epoch: None,
            suppress_pointer_capture_lost: false,
            ime: ImeState::default(),
            session_end_guard: None,
            window_attributes: WindowAttributes::default(),
            pointer_input: pointer_input::PointerInputState::default(),
            reported_window_state: WindowState::Normal,
            reported_window_pos: None,
            lifecycle_state: PlatformLifecycleState::new(),
        }
    }
}

/// 纯函数：把一次系统快照映射成需要应用的主题更新。
///
/// - 只有 `ThemeMode::System` 才跟随；固定模式返回 `None`。
/// - 与当前主题一致时返回 `None`，避免重复 `set_theme` + 整树失效。
fn system_theme_update(
    mode: Option<y901_ui::theme::ThemeMode>,
    observed: y901_ui::theme::SystemTheme,
    current: y901_ui::theme::Theme,
) -> Option<y901_ui::theme::Theme> {
    if mode != Some(y901_ui::theme::ThemeMode::System) {
        return None;
    }
    let desired = y901_ui::theme::Theme::resolve(y901_ui::theme::ThemeMode::System, observed);
    (desired != current).then_some(desired)
}

/// 标记本窗口需要重新检查系统主题。
fn note_theme_change(hwnd: HWND) {
    with_shared(hwnd, (), |shared| shared.theme_change_pending = true);
}

fn note_font_change(hwnd: HWND) {
    with_shared(hwnd, (), |shared| {
        shared.font_refresh.note(Instant::now());
    });
}

/// `WM_SETTINGCHANGE` 的 `lParam` 是否可能描述外观/高对比度变化。
///
/// 只有 `ImmersiveColorSet`（Windows 10/11 深浅色切换）和 `HighContrast`
/// 需要额外查询；未知设置项直接忽略，避免每次系统设置变化都读注册表。
/// `lParam == 0` 表示“未指明具体设置”，按可能变化处理。
///
/// # Safety
///
/// `lParam` 必须为 0 或指向窗口消息生命周期内有效的 NUL 结尾 UTF-16 字符串。
unsafe fn setting_change_affects_appearance(lparam: LPARAM) -> bool {
    if lparam == 0 {
        return true;
    }
    let ptr = lparam as *const u16;
    let mut len = 0usize;
    // 系统设置名都是短字符串；硬上限防止坏指针导致无界扫描。
    while len < 64 && *ptr.add(len) != 0 {
        len += 1;
    }
    if len >= 64 {
        // 无法确认的异常长字符串：宁可多查一次，也不漏掉真实变化。
        return true;
    }
    let name = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
    name.eq_ignore_ascii_case("ImmersiveColorSet") || name.eq_ignore_ascii_case("HighContrast")
}

/// `HWND` → 窗口共享状态。
///
/// 键用 `isize`（`HWND` 的裸整数值）而非 `HWND`：`HWND` 本身是
/// `*mut c_void`，**不能直接做 `HashMap` 键**（没有 `Hash`/`Eq` 实现）。
static TABLE: Mutex<Option<std::collections::HashMap<isize, WindowShared>>> = Mutex::new(None);

/// 当前存活的窗口数。
///
/// **注意**：窗口退出不依赖本计数。`WM_NCDESTROY` 会先把共享生命周期标记
/// 置为 destroyed，窗口自己的下一次 `pump` 据此退出；即使本计数下溢，
/// 也不会出现“销毁通知没发出、线程永远等待”的情况。
static WINDOW_COUNT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_FAIL_NEXT_DESTROY: AtomicBool = AtomicBool::new(false);
/// 待注入失败的目标窗口。用多槽而不是单个 HWND：同一测试二进制的多个用例
/// 会并行创建窗口，单槽会被后写入的目标覆盖，导致注入偶发失效。
#[cfg(test)]
static TEST_FAIL_NEXT_SET_FONT_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// 待注入失败的目标窗口（运行期位置 SetWindowPos）。
#[cfg(test)]
static TEST_FAIL_NEXT_POSITION_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// 待注入失败的目标窗口（运行期尺寸 SetWindowPos）。
#[cfg(test)]
static TEST_FAIL_NEXT_SIZE_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
#[cfg(test)]
const FULLSCREEN_FAIL_STYLE: u8 = 1;
#[cfg(test)]
const FULLSCREEN_FAIL_POSITION: u8 = 2;
#[cfg(test)]
const FULLSCREEN_FAIL_MONITOR: u8 = 3;
#[cfg(test)]
const FULLSCREEN_FAIL_MOVE: u8 = 4;
/// 只让指定 HWND 的全屏事务在指定阶段失败。
#[cfg(test)]
static TEST_FAIL_NEXT_FULLSCREEN_STEPS: Mutex<Vec<(isize, u8)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn with_test_failure_targets<R>(
    targets: &Mutex<Vec<isize>>,
    f: impl FnOnce(&mut Vec<isize>) -> R,
) -> R {
    let mut guard = targets.lock().unwrap_or_else(|error| error.into_inner());
    f(&mut guard)
}

#[cfg(test)]
fn inject_test_failure(targets: &Mutex<Vec<isize>>, hwnd: HWND) {
    with_test_failure_targets(targets, |targets| targets.push(hwnd as isize));
}

#[cfg(test)]
fn take_test_failure(targets: &Mutex<Vec<isize>>, hwnd: HWND) -> bool {
    with_test_failure_targets(targets, |targets| {
        let Some(index) = targets.iter().position(|&target| target == hwnd as isize) else {
            return false;
        };
        targets.swap_remove(index);
        true
    })
}

#[cfg(test)]
fn test_failure_pending(targets: &Mutex<Vec<isize>>, hwnd: HWND) -> bool {
    with_test_failure_targets(targets, |targets| targets.contains(&(hwnd as isize)))
}

#[cfg(test)]
fn inject_fullscreen_failure(hwnd: HWND, step: u8) {
    let mut guard = TEST_FAIL_NEXT_FULLSCREEN_STEPS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    guard.push((hwnd as isize, step));
}

#[cfg(test)]
fn fullscreen_failure_injected(hwnd: HWND, step: u8) -> bool {
    let mut guard = TEST_FAIL_NEXT_FULLSCREEN_STEPS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(index) = guard
        .iter()
        .position(|&(target, expected)| target == hwnd as isize && expected == step)
    else {
        return false;
    };
    guard.swap_remove(index);
    true
}

#[cfg(test)]
fn fullscreen_failure_pending(hwnd: HWND, step: u8) -> bool {
    let guard = TEST_FAIL_NEXT_FULLSCREEN_STEPS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    guard
        .iter()
        .any(|&(target, expected)| target == hwnd as isize && expected == step)
}

/// 最近一次客户区尺寸。
static CLASS_READY: OnceLock<bool> = OnceLock::new();

/// 取表的锁。
///
/// 为何是 `Option<HashMap>`：`HashMap::new()` 不是 `const fn`，
/// 无法在 `static` 初始化器里直接构造（E0015）；
/// 用 `None` 起始、第一次访问时建表。
fn with_table<R>(f: impl FnOnce(&mut std::collections::HashMap<isize, WindowShared>) -> R) -> R {
    let mut guard = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(std::collections::HashMap::new);
    f(map)
}

/// 把一个平台事件塞进**该窗口自己**的队列。
///
/// 表项已在 `WM_NCDESTROY` 移除后，这里会**静默丢弃**（`get_mut` 返 `None`）——
/// 那是正确行为：窗口已死，再收集事件没意义。
/// **测试专用**：为一个伪造的 `hwnd` 建表项（不需要真窗右）。
///
/// 用途："整窗重绘标志是一次性"这类语义可以在**无 GUI** 下验证，
/// 而不必为此真建一个 D3D 窗口。
#[cfg(test)]
pub fn test_seed_shared(hwnd: isize) {
    with_table(|map| {
        map.insert(hwnd, WindowShared::new());
    });
}

/// **测试专用**：删除伪造表项。
#[cfg(test)]
pub fn test_drop_shared(hwnd: isize) {
    with_table(|map| {
        map.remove(&hwnd);
    });
}

/// 按 `hwnd` 读一个字段；表项不存在（窗口已死）时用 `default`。
fn with_shared<R>(hwnd: HWND, default: R, f: impl FnOnce(&mut WindowShared) -> R) -> R {
    with_table(|map| match map.get_mut(&(hwnd as isize)) {
        Some(shared) => f(shared),
        None => default,
    })
}

/// 按 `(HWND, 生命周期身份)` 查表。
///
/// **为什么不能只按 HWND**：系统会在窗口销毁后复用句柄。旧 `Window` 对象若只拿
/// 裸 HWND 查全局表，就会读到新窗口的队列/状态。这里要求共享生命周期的
/// `Arc` 指针一致，旧对象永远碰不到复用后的新窗口。
fn with_own_shared<R>(
    hwnd: HWND,
    lifecycle: &Arc<WindowLifecycle>,
    default: R,
    f: impl FnOnce(&mut WindowShared) -> R,
) -> R {
    with_table(|map| match map.get_mut(&(hwnd as isize)) {
        Some(shared) if Arc::ptr_eq(&shared.lifecycle, lifecycle) => f(shared),
        _ => default,
    })
}

/// 无条件移除某个窗口的表项（只在 `WM_NCDESTROY` / 明确失败清理时调用）。
fn take_shared(hwnd: HWND) -> Option<WindowShared> {
    with_table(|map| map.remove(&(hwnd as isize)))
}

/// 仅当表项生命周期身份匹配时移除；用于「HWND 可能已被复用」的兜底路径。
fn take_shared_if_lifecycle(hwnd: HWND, lifecycle: &Arc<WindowLifecycle>) -> Option<WindowShared> {
    with_table(|map| {
        let key = hwnd as isize;
        let matches = map
            .get(&key)
            .map(|shared| Arc::ptr_eq(&shared.lifecycle, lifecycle))
            .unwrap_or(false);
        matches.then(|| map.remove(&key)).flatten()
    })
}

/// 带下溢检测的饱和递减。不能用 `fetch_sub` 后 `store(0)`：那会覆盖另一线程
/// 同时递增的结果，制造新的计数竞态。
fn decrement_window_count(hwnd: HWND, generation: u64) {
    let mut current = WINDOW_COUNT.load(Ordering::SeqCst);
    loop {
        if current == 0 {
            eprintln!(
                "[y901] 警告：WINDOW_COUNT 下溢（WM_NCDESTROY 时计数已为 0，hwnd=0x{:X}, generation={}）",
                hwnd as isize, generation
            );
            return;
        }
        match WINDOW_COUNT.compare_exchange_weak(
            current,
            current - 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

/// 把「窗口已销毁」事实一次性写入共享生命周期与计数。
///
/// 表项移除是唯一的认领点：`WM_NCDESTROY` 与异常兜底同时到达时，只有先移除
/// 表项的一方会递减计数。
fn mark_shared_destroyed(hwnd: HWND, shared: &WindowShared) {
    shared.lifecycle.destroyed.store(true, Ordering::SeqCst);
    if shared.counted {
        decrement_window_count(hwnd, shared.lifecycle.generation);
        THREAD_WINDOWS.with(|live| live.set(live.get().saturating_sub(1)));
    }
}

/// 系统已确认窗口不存在、但不保证留下 `WM_NCDESTROY` 时的兜底收口。
fn finalize_destroyed_window(hwnd: HWND, lifecycle: &Arc<WindowLifecycle>) {
    if let Some(shared) = take_shared_if_lifecycle(hwnd, lifecycle) {
        crate::ime::tsf_destroy_owner(hwnd as isize);
        mark_shared_destroyed(hwnd, &shared);
    } else {
        // 表项已被 `WM_NCDESTROY` 移除，或 HWND 已属于另一个新窗口：
        // 只标记旧对象，不碰别人的表项。
        lifecycle.destroyed.store(true, Ordering::SeqCst);
    }
}

/// `CreateWindowExW` 在 `WM_NCCREATE` 之后返回 NULL 时的残留清理。
///
/// 必须带生命周期身份：失败清理可能与嵌套建窗或已经复用的 HWND 交错，
/// 裸按 key 删除会误删后来者的表项。
fn cleanup_partial_window(hwnd: HWND, lifecycle: &Arc<WindowLifecycle>) {
    if let Some(shared) = take_shared_if_lifecycle(hwnd, lifecycle) {
        mark_shared_destroyed(hwnd, &shared);
    } else {
        // 表项已被 `WM_NCDESTROY` 收走，或该 HWND 已属于另一个窗口。
        // 无论哪种情况，都只能标记旧生命周期，不能摸当前 HWND。
        lifecycle.destroyed.store(true, Ordering::SeqCst);
    }
}

/// 销毁操作的实际结果。
///
/// `NotOwned` 不是失败：它表示该 HWND 已不再属于本对象（表项已移除或被
/// 新窗口复用），调用方只能收口旧生命周期，不能声称窗口已被销毁。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestroyHwndOutcome {
    Destroyed,
    NotOwned,
}

/// 销毁前先确认表项仍属于本对象。
///
/// 任何 raw `IsWindow` / `DestroyWindow` 之前都必须先做生命周期身份校验；
/// 身份不匹配时只标记旧对象，绝不触碰可能已经属于新窗口的句柄。
fn destroy_window_hwnd(
    hwnd: HWND,
    lifecycle: &Arc<WindowLifecycle>,
    context: &str,
) -> Result<DestroyHwndOutcome, String> {
    if lifecycle.destroyed.load(Ordering::SeqCst) {
        return Ok(DestroyHwndOutcome::Destroyed);
    }
    if !with_own_shared(hwnd, lifecycle, false, |_| true) {
        // 表项已被移除或已被新窗口占用：本对象已经没有可安全操作的 HWND。
        let table_has_entry = with_table(|map| map.contains_key(&(hwnd as isize)));
        lifecycle.destroyed.store(true, Ordering::SeqCst);
        return if table_has_entry {
            Ok(DestroyHwndOutcome::NotOwned)
        } else {
            Err(format!(
                "{context}：WindowShared 表项缺失，无法确认 HWND 身份；未调用 DestroyWindow，窗口可能仍存活（hwnd=0x{:X}, generation={}）",
                hwnd as isize, lifecycle.generation
            ))
        };
    }

    #[cfg(test)]
    if TEST_FAIL_NEXT_DESTROY.swap(false, Ordering::SeqCst) {
        return Err(format!("{context}：模拟 DestroyWindow 失败（测试注入）"));
    }

    // SAFETY：身份已确认；`IsWindow` 只读，`DestroyWindow` 只接受本线程创建的句柄。
    unsafe {
        if windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd) == 0 {
            // 系统已经销毁，但没有留下可观察的 WM_NCDESTROY；按身份兜底收口。
            finalize_destroyed_window(hwnd, lifecycle);
            return Ok(DestroyHwndOutcome::Destroyed);
        }

        let destroyed = DestroyWindow(hwnd);
        if destroyed != 0 {
            // 正常路径下 WM_NCDESTROY 已同步完成；异常未派发时按身份兜底。
            if !lifecycle.destroyed.load(Ordering::SeqCst) {
                finalize_destroyed_window(hwnd, lifecycle);
            }
            return Ok(DestroyHwndOutcome::Destroyed);
        }

        if windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd) == 0 {
            finalize_destroyed_window(hwnd, lifecycle);
            return Ok(DestroyHwndOutcome::Destroyed);
        }
    }

    Err(format!(
        "{context} DestroyWindow 失败且窗口仍存活（hwnd=0x{:X}, generation={}）；保留生命周期，等待重试",
        hwnd as isize, lifecycle.generation
    ))
}

pub(crate) fn push(hwnd: HWND, ev: RawEvent) {
    with_table(|map| {
        if let Some(shared) = map.get_mut(&(hwnd as isize)) {
            shared.queue.push(ev);
        }
    });
}

const POINTER_BUTTON_LEFT: u8 = 1 << 0;
const POINTER_BUTTON_RIGHT: u8 = 1 << 1;
const POINTER_BUTTON_MIDDLE: u8 = 1 << 2;

fn pointer_button_mask(msg: u32) -> u8 {
    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONUP => POINTER_BUTTON_LEFT,
        WM_RBUTTONDOWN | WM_RBUTTONUP => POINTER_BUTTON_RIGHT,
        WM_MBUTTONDOWN | WM_MBUTTONUP => POINTER_BUTTON_MIDDLE,
        _ => 0,
    }
}

fn update_pointer_buttons_for_window(hwnd: HWND, owner: HWND, mask: u8, down: bool) -> bool {
    if mask == 0 {
        return true;
    }
    if hwnd == owner {
        with_shared(owner, false, |shared| {
            if down {
                shared.pointer_buttons_down |= mask;
            } else {
                shared.pointer_buttons_down &= !mask;
            }
            true
        })
    } else {
        crate::popup_surface::update_pointer_buttons(hwnd, owner, mask, down)
    }
}

/// 记录一次真实的鼠标键状态变化。
///
/// 主窗口和原生弹层都会调用；owner 的共享表保存手势世代，窗口级键位图
/// 保存“该 HWND 当前仍按住哪些键”。新 MouseDown 是手势边界，必须清掉
/// 上一世代尚未消费的 capture-lost。
pub(crate) fn note_pointer_button(hwnd: HWND, owner: HWND, msg: u32, down: bool) {
    let mask = pointer_button_mask(msg);
    if mask == 0 || !update_pointer_buttons_for_window(hwnd, owner, mask, down) {
        return;
    }
    if down {
        with_shared(owner, (), |shared| {
            shared.pointer_capture_lost_epoch = None;
            shared.pointer_gesture_epoch = shared.pointer_gesture_epoch.wrapping_add(1).max(1);
        });
    }
}

fn take_pointer_buttons_for_window(hwnd: HWND, owner: HWND) -> u8 {
    if hwnd == owner {
        with_shared(owner, 0, |shared| {
            std::mem::take(&mut shared.pointer_buttons_down)
        })
    } else {
        crate::popup_surface::take_pointer_buttons(hwnd, owner)
    }
}

pub(crate) fn pointer_button_is_down(hwnd: HWND, owner: HWND, msg: u32) -> bool {
    let mask = pointer_button_mask(msg);
    if mask == 0 {
        return false;
    }
    let buttons = if hwnd == owner {
        with_shared(owner, 0, |shared| shared.pointer_buttons_down)
    } else {
        crate::popup_surface::pointer_buttons(hwnd, owner)
    };
    buttons & mask != 0
}

fn add_pointer_buttons_to_window(hwnd: HWND, owner: HWND, mask: u8) {
    if mask == 0 {
        return;
    }
    if hwnd == owner {
        with_shared(owner, (), |shared| {
            shared.pointer_buttons_down |= mask;
        });
    } else {
        let _ = crate::popup_surface::add_pointer_buttons(hwnd, owner, mask);
    }
}

pub(crate) fn suppress_pointer_capture_lost_once(owner: HWND) {
    with_shared(owner, (), |shared| {
        shared.suppress_pointer_capture_lost = true;
    });
}

/// 后端主动释放捕获。
///
/// `WM_CAPTURECHANGED` 对 `ReleaseCapture` 是同步派发的；释放期间设置一次
/// 抑制标记，成功派发后自然被消费。若系统没有派发（说明调用方判断的
/// capture owner 已过期），返回后清掉标记，绝不污染下一次真实丢失。
pub(crate) fn release_pointer_capture_intentionally(owner: HWND) {
    suppress_pointer_capture_lost_once(owner);
    unsafe {
        ReleaseCapture();
    }
    with_shared(owner, (), |shared| {
        shared.suppress_pointer_capture_lost = false;
    });
}

pub(crate) fn request_pointer_capture_lost(owner: HWND) {
    with_shared(owner, (), |shared| {
        if shared.pointer_capture_lost_epoch.is_none() {
            shared.pointer_capture_lost_epoch = Some(shared.pointer_gesture_epoch);
        }
    });
}

/// 处理主窗口或原生弹层收到的 `WM_POINTER*` 消息。
///
/// 返回 `true` 表示事件已由统一 pointer 路径消费；`false` 必须交回
/// `DefWindowProcW`，保留 PT_MOUSE 等传统输入行为。
pub(crate) fn dispatch_pointer_input_message(
    owner: HWND,
    source: HWND,
    msg: u32,
    wparam: WPARAM,
) -> bool {
    pointer_input::dispatch_message(owner, source, msg, wparam)
}

pub(crate) fn cancel_pointer_input_for_source(owner: HWND, source: HWND) {
    pointer_input::cancel_pointers_for_source(owner, source);
}

pub(crate) fn cancel_pointer_input_all(owner: HWND) {
    pointer_input::cancel_all_pointers(owner);
}

/// 更新 owner 的激活状态，并在真实转换时把生命周期事件排进该窗口队列。
pub(crate) fn set_window_active(owner: HWND, active: bool) {
    with_shared(owner, (), |shared| {
        if let Some(event) = shared.lifecycle_state.set_active(active) {
            shared.queue.push(RawEvent::Lifecycle { event });
        }
    });
}

/// 记录窗口状态，并在真实转换时排入一条 [`WindowEvent::StateChanged`]。
///
/// `WM_SIZE` 在拖拽缩放期间会连续发送 `SIZE_RESTORED`；只有状态真的变化才入队，
/// 避免应用收到成百上千条重复通知。
fn note_window_state(owner: HWND, state: WindowState) {
    with_shared(owner, (), |shared| {
        if shared.reported_window_state == state {
            return;
        }
        shared.reported_window_state = state;
        shared.queue.push(RawEvent::Window {
            event: WindowEvent::StateChanged(state),
        });
    });
}

/// 记录客户区左上角（屏幕坐标，物理像素），坐标变化时排入 [`WindowEvent::Moved`]。
fn note_window_position(owner: HWND, x: i32, y: i32) {
    with_shared(owner, (), |shared| {
        if shared.reported_window_pos == Some((x, y)) {
            return;
        }
        shared.reported_window_pos = Some((x, y));
        shared.queue.push(RawEvent::Window {
            event: WindowEvent::Moved { x, y },
        });
    });
}

/// 更新 owner 的挂起状态，并在真实转换时把生命周期事件排进该窗口队列。
pub(crate) fn set_window_suspended(owner: HWND, suspended: bool) {
    with_shared(owner, (), |shared| {
        if let Some(event) = shared.lifecycle_state.set_suspended(suspended) {
            shared.queue.push(RawEvent::Lifecycle { event });
        }
    });
}

pub(crate) fn clear_pointer_capture_lost_pending(owner: HWND) {
    with_shared(owner, (), |shared| {
        shared.pointer_capture_lost_epoch = None;
    });
}

/// 取走**仍属于当前手势世代**的捕获丢失。
///
/// 若同批次里已经出现新的 MouseDown，旧 lost 已在 `note_pointer_button`
/// 中清除；这里不会再取消新手势。
pub(crate) fn take_pointer_capture_lost(owner: HWND) -> bool {
    with_shared(owner, false, |shared| {
        let Some(lost_epoch) = shared.pointer_capture_lost_epoch.take() else {
            return false;
        };
        let current = shared.pointer_gesture_epoch;
        lost_epoch == current
    })
}

/// 处理 Win32 `WM_CAPTURECHANGED`。
///
/// - 同一 owner 的窗口之间转移捕获：把按住的键位图转给新窗口，手势继续；
/// - 后端主动释放：不报丢失；
/// - 真正丢到外部：只记一次 owner 级 lost，下一帧由 `after_frame` 交给树。
pub(crate) fn handle_pointer_capture_changed(loser: HWND, owner: HWND, next: HWND) {
    let suppressed = with_shared(owner, false, |shared| {
        std::mem::take(&mut shared.suppress_pointer_capture_lost)
    });
    let buttons = take_pointer_buttons_for_window(loser, owner);
    if buttons == 0 {
        return;
    }

    if crate::popup_surface::capture_target_is_internal(owner, next) {
        add_pointer_buttons_to_window(next, owner, buttons);
    } else if !suppressed {
        request_pointer_capture_lost(owner);
    }
}

/// wndproc 只登记“下一次平台收尾应关闭原生弹层”，不改 `UiTree`/HWND。
pub(crate) fn request_native_popup_dismiss(owner: HWND) {
    with_shared(owner, (), |shared| shared.dismiss_native_popups = true);
}

/// 把本 owner 的 IME 事实源重绑到 `source`。
///
/// 同一来源幂等；来源变化会推进 epoch 并清掉旧组字。
pub(crate) fn bind_ime_owner(owner: HWND, source: HWND) -> u64 {
    let (epoch, previous) = with_shared(owner, (0, None), |shared| {
        let previous = shared
            .ime
            .source_hwnd()
            .filter(|previous| *previous != source);
        let epoch = shared.ime.bind_source(source);
        (epoch, previous)
    });
    if let Some(previous) = previous {
        // 不在 TABLE 锁内调用 TSF/COM：失焦清理可能同步回调并入队事件。
        crate::ime::tsf_deactivate_source(owner as isize, previous as isize);
    }
    epoch
}

/// 仅当 owner 的当前 IME 事实源仍是 `source` 时返回其世代。
///
/// 用于异步/迟到失焦路径：旧来源销毁时不能把空预编辑挂到已经绑定到新来源的
/// 世代上，否则会误清新焦点控件的组合态。
pub(crate) fn current_ime_epoch_if_source(owner: HWND, source: HWND) -> Option<u64> {
    with_shared(owner, None, |shared| {
        (shared.ime.source_hwnd() == Some(source))
            .then(|| shared.ime.epoch())
            .filter(|epoch| *epoch != 0)
    })
}

/// 仅当 IME 事实源仍是 `source` 时清空，避免迟到失焦消息误清新焦点。
///
/// 窗口级失焦不经过控件级 `Focus(false)`；若清除前仍处于组字态，这里向
/// owner 队列补一条携带清除后新世代的空 `Compose`，让控件清掉预编辑覆盖层。
/// 迟到旧事件仍会被 runtime 按世代丢弃。
pub(crate) fn clear_ime_owner_if_source(owner: HWND, source: HWND) -> bool {
    let cleared = with_shared(owner, None, |shared| {
        let was_composing = shared.ime.is_composing();
        shared
            .ime
            .clear_source_if(source)
            .then(|| (was_composing, shared.ime.epoch()))
    });
    // TSF 与 IMM 共用同一 owner/source 身份；即使 IMM 侧已经先行清空，
    // 幂等解除 TSF 焦点也不会误伤后续绑定到其他来源的文档。
    let tsf_preedit = crate::ime::tsf_deactivate_source(owner as isize, source as isize);
    let Some((was_composing, epoch)) = cleared else {
        return false;
    };
    if was_composing || tsf_preedit {
        push(
            owner,
            RawEvent::ImePreedit {
                preedit: Composition::empty(),
                epoch,
            },
        );
    }
    true
}

/// 确认消息来源仍是当前 IME 焦点 owner，并在漏掉 WM_SETFOCUS 时按实际
/// 线程焦点补绑。返回当前 epoch，供弹层转发消息时做二次校验。
fn ensure_ime_source(owner: HWND, window_hwnd: HWND) -> Option<u64> {
    let focus = unsafe { GetFocus() };
    if focus != window_hwnd {
        return None;
    }
    if !with_shared(owner, false, |_| true) {
        return None;
    }
    // 与 WM_SETFOCUS 共用来源重绑路径：旧来源的 TSF 组合同样需要失效，
    // 不能因为漏掉系统焦点消息而把旧弹层/窗口的 context 留在激活状态。
    let epoch = bind_ime_owner(owner, window_hwnd);
    if epoch == 0 {
        return None;
    }
    if window_hwnd != owner {
        let popup_epoch = crate::popup_surface::bind_popup_ime_source(window_hwnd, owner)?;
        if popup_epoch != epoch {
            return None;
        }
    }
    Some(epoch)
}

/// 键盘消息路由到事件队列 owner。
///
/// 原生弹层只借用主窗口的 `CharFilter`，不维护第二份按键去重状态。先取事件
/// 再 `push`，因为 `TABLE` 的 std Mutex 不可重入。
pub(crate) fn dispatch_keyboard_message(owner: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) {
    let ev = with_shared(owner, None, |shared| {
        let filter = shared.char_filter.get_or_insert_with(CharFilter::default);
        handle_wm_msg(msg, wparam as u64, lparam as i64, modifiers(), filter)
    });
    if let Some(ev) = ev {
        push(owner, ev);
    }
}

/// IME 消息路由到事件队列 owner。
///
/// `window_hwnd` 是真正持有 IMM 上下文的原生表面（主窗口或弹层），
/// `queue_owner` 始终是主窗口。组字状态只存在主窗口的 `WindowShared.ime`，
/// 弹层不复制 IME 事实源。
pub(crate) fn dispatch_ime_message(
    window_hwnd: HWND,
    queue_owner: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if crate::ime::tsf_source_is_owned(queue_owner as isize, window_hwnd as isize) {
        // TSF 已接管该来源：IMM32 兼容层消息不得再次驱动预编辑或提交。
        return 0;
    }
    let Some(current_epoch) = ensure_ime_source(queue_owner, window_hwnd) else {
        // 来源已经失去焦点：迟到的 START/COMPOSITION/END 不得触碰新 owner 的组字。
        return 0;
    };
    if window_hwnd != queue_owner {
        let forwarded_epoch =
            crate::popup_surface::ime_epoch_for_window(window_hwnd, queue_owner).unwrap_or(0);
        if forwarded_epoch != current_epoch {
            // HWND 被复用或焦点已经 A→B→A 切换过；旧消息不得命中新世代。
            return 0;
        }
    }
    let action = with_shared(queue_owner, ImeAction::Unhandled, |shared| unsafe {
        handle_ime_message(window_hwnd, msg, lparam, &mut shared.ime)
    });
    match action {
        ImeAction::Unhandled => unsafe { DefWindowProcW(window_hwnd, msg, wparam, lparam) },
        ImeAction::Redraw => {
            // 不能在 with_shared 闭包里再次取 TABLE 锁。
            let (text, cursor, attributes, clauses, epoch) = with_shared(
                queue_owner,
                (String::new(), None, Vec::new(), Vec::new(), 0),
                |shared| {
                    (
                        shared.ime.composing_text(),
                        shared.ime.composing_cursor_utf8(),
                        shared.ime.composing_attributes_utf8(),
                        shared.ime.composing_clauses_utf8(),
                        shared.ime.epoch(),
                    )
                },
            );
            // `Redraw` 也可能携带空串（START/END、删掉最后一个拼音字符）。
            // 空串必须仍然走 `Compose("")` 清掉预编辑，不能降级成
            // `Text("")`，否则控件会把一次清空误当成文本提交。
            let mut preedit = Composition::empty();
            preedit.set_with_metadata(text, None, cursor, attributes, clauses);
            push(queue_owner, RawEvent::ImePreedit { preedit, epoch });
            0
        }
        ImeAction::Commit(text) => {
            let epoch = with_shared(queue_owner, 0, |shared| shared.ime.epoch());
            push(
                queue_owner,
                RawEvent::Ime {
                    text,
                    composition: false,
                    epoch,
                },
            );
            0
        }
    }
}

/// Win32 会话结束标志 → 平台无关信息。
fn session_end_info(flags: u32) -> SessionEndInfo {
    SessionEndInfo::new(
        flags & ENDSESSION_LOGOFF != 0,
        flags & ENDSESSION_CRITICAL != 0,
        flags & ENDSESSION_CLOSEAPP != 0,
    )
}

/// 同步询问本窗口的会话结束守卫。
///
/// `wndproc` 只拿得到 `HWND`，所以先把 `Arc` 复制出来、释放全局表锁，再执行
/// 应用回调：回调里即使查询窗口状态也不能与 `TABLE` 死锁。
fn query_session_end(hwnd: HWND, info: SessionEndInfo) -> bool {
    let guard = with_shared(hwnd, None, |shared| shared.session_end_guard.clone());
    let allowed = guard.is_none_or(|guard| guard.allows(info));
    // 关键关机无法被应用否决；仍执行回调以便应用观察原因，但不使用其返回值。
    allowed || info.critical()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn modifiers() -> Modifiers {
    // SAFETY：`GetKeyState` 是 user32 的查询函数，无指针参数、无可失败前置条件；
    // 它读的是**调用线程**的键盘状态队列，所以必须在本 GUI 线程调用（跨线程读到的是别的队列）。
    // 违反后果：跨线程读到错误/恒为 0 的状态 —— 修饰键永远不放映，界面表现为按键行为异常。
    unsafe {
        let shift = GetKeyState(0x10) < 0;
        let ctrl = GetKeyState(0x11) < 0;
        let alt = GetKeyState(0x12) < 0;
        // **AltGr 不是 Ctrl+Alt**：德语/波兰语等布局用 AltGr 输入 `ą`/`@`，
        // Windows 把它合成"右 Alt + 假左 Ctrl"（MSDN: Keyboard Input）。
        // 不区分的话 `AltGr+A` 会被上层当成 Ctrl+A（全选），输入字符的同时触发快捷键。
        let altgr = GetKeyState(0x12) < 0 && GetKeyState(0xA2) < 0; // VK_RMENU
        Modifiers {
            shift,
            ctrl: ctrl && !altgr,
            alt,
        }
    }
}

fn vk_to_key(vk: u32) -> Key {
    match vk {
        0x0D => Key::Enter,
        0x1B => Key::Escape,
        0x08 => Key::Backspace,
        0x09 => Key::Tab,
        0x20 => Key::Char(' '),
        0x2E => Key::Delete,
        0x26 => Key::Up,
        0x28 => Key::Down,
        0x25 => Key::Left,
        0x27 => Key::Right,
        0x24 => Key::Home,
        0x23 => Key::End,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        // **小键盘（NumPad）只产出一个字符**：字符统一由紧随的 `WM_CHAR` 投递。
        // 若这里也映射成 `Key::Char`，TextInput 会先插一次 KeyDown 字符、
        // 再由 WM_CHAR 插一次（0x60..=0x6F 全段，含运算符）。
        0x60..=0x6F => Key::Unknown,
        0x70..=0x87 => Key::Function((vk - 0x70 + 1) as u8),
        // SAFETY：同上（`GetKeyState` 无指针参数）；这里额外用它判断 CapsLock 是否开启，
        // 只有在 GUI 线程才有意义。违反后果：大写锁定判断恒错 —— 字母大小写翻转。
        // **Ctrl+字母 ⇒ 小写 `Char`**（0x11 = VK_CONTROL）。
        // 为何需要：普通字母的字符由 `WM_CHAR` 提供，但 Ctrl 组合不会产生 `WM_CHAR`，
        // 而 `TextInput` 的 Ctrl+A / Ctrl+C / Ctrl+V 走 `handle_key(Key::Char('a'), ctrl)`。
        // **注意**：原注释写成"CapsLock(0x14)"是错的 —— 改成 0x14 会弄坏所有 Ctrl 快捷键。
        0x41..=0x5A if unsafe { GetKeyState(0x11) < 0 } => char::from_u32(vk + 0x20)
            .map(Key::Char)
            .unwrap_or(Key::Unknown),
        _ => Key::Unknown,
    }
}

/// `WM_SYSKEYDOWN`（Alt+键）专用的键码映射。
///
/// 与 [`vk_to_key`] 的区别：Alt 组合键**不会**产生 `WM_CHAR`（字符被系统吞掉），
/// 因此字母/数字必须在这里翻译成 `Key::Char`，否则 `SystemKeyDown` 永远只有
/// `Key::Unknown`，宿主无法知道用户按了哪个键。
///
/// 说明：普通 `WM_KEYDOWN` 仍走 [`vk_to_key`]——字母字符由 `WM_CHAR` 投递，
/// 若这里也返回 `Key::Char`，组件（`TextInput` 的 Ctrl+A/C 分支）会处理两次。
fn vk_to_key_for_system(vk: u32) -> Key {
    match vk {
        0x41..=0x5A => char::from_u32(vk + 0x20)
            .map(Key::Char)
            .unwrap_or(Key::Unknown),
        0x30..=0x39 => char::from_u32(vk).map(Key::Char).unwrap_or(Key::Unknown),
        _ => vk_to_key(vk),
    }
}

/// # Safety
///
/// `hwnd` 必须仍是**有效且未销毁**的窗口句柄；本函数只读光标位置与客户区矩形。
/// 违反后果：对已销毁的 HWND 调用 `GetClientRect`/`ScreenToClient` 会失败并留下未初始化的 `POINT`，
/// 返回的坐标是垃圾值（鼠标命中会偏移到别处）。
unsafe fn client_pos(hwnd: HWND) -> Pos {
    let mut pt = POINT { x: 0, y: 0 };
    let _ = GetCursorPos(&mut pt);
    let _ = ScreenToClient(hwnd, &mut pt);
    Pos::new(pt.x as f32, pt.y as f32)
}

/// 解析 `WM_MOUSEWHEEL` 的 `lParam`：低 16 位为有符号 x，高 16 位为有符号 y
/// （两者都是屏幕坐标，16 位补码）。
pub(crate) fn mouse_wheel_screen_coords(lparam: isize) -> (i32, i32) {
    let packed = lparam as u32;
    let x = (packed as u16 as i16) as i32;
    let y = ((packed >> 16) as u16 as i16) as i32;
    (x, y)
}

/// 把 `WM_MOUSEWHEEL` 自带的屏幕坐标换算成 `hwnd` 的客户区坐标。
///
/// 滚轮消息的坐标以消息参数为准；用 `GetCursorPos` 重新取光标位置会在
/// 鼠标捕获或消息排队期间与事件位置不一致。
///
/// # Safety
///
/// `hwnd` 必须仍是有效且未销毁的窗口句柄。
pub(crate) unsafe fn wheel_client_pos(hwnd: HWND, lparam: isize) -> Option<Pos> {
    let (x, y) = mouse_wheel_screen_coords(lparam);
    let mut pt = POINT { x, y };
    if ScreenToClient(hwnd, &mut pt) == 0 {
        return None;
    }
    Some(Pos::new(pt.x as f32, pt.y as f32))
}

/// 让窗口接收 OS 文件拖放（`WM_DROPFILES`）。
///
/// 主窗口与每个原生弹层都必须分别注册；只在主窗口调用时，落在独立弹层上的
/// 文件会被系统当成“没有目标”而拒绝。
pub(crate) fn enable_file_drop(hwnd: HWND) {
    unsafe {
        DragAcceptFiles(hwnd, 1);
    }
}

#[cfg(test)]
pub(crate) fn file_drop_enabled(hwnd: HWND) -> bool {
    (unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_ACCEPTFILES) != 0
}

/// 读取并释放一次 `WM_DROPFILES` 载荷，返回路径和接收窗口客户区内的落点。
///
/// 无论路径是否解析成功都必须调用 `DragFinish`，否则系统不会释放该次拖放
/// 分配的内存。调用方随后负责把客户区落点换算到主窗口坐标系。
pub(crate) fn take_file_drop(drop: *mut std::ffi::c_void) -> (Vec<std::path::PathBuf>, POINT) {
    if drop.is_null() {
        return (Vec::new(), POINT { x: 0, y: 0 });
    }
    let mut paths = Vec::new();
    let count = unsafe { DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0) };
    for index in 0..count {
        let len = unsafe { DragQueryFileW(drop, index, std::ptr::null_mut(), 0) };
        if len == 0 {
            continue;
        }
        let mut buffer = vec![0u16; len as usize + 1];
        let written =
            unsafe { DragQueryFileW(drop, index, buffer.as_mut_ptr(), buffer.len() as u32) };
        if written == 0 {
            continue;
        }
        buffer.truncate(written as usize);
        if let Ok(text) = String::from_utf16(&buffer) {
            paths.push(std::path::PathBuf::from(text));
        }
    }
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        DragQueryPoint(drop, &mut point);
        DragFinish(drop);
    }
    (paths, point)
}

/// "下一帧必须整窗重绘"标记：由 `WM_PAINT` 置位，由 runtime 取走。
///
/// 为什么需要：D3D 交换链的内容**不受** Windows 保护——
/// 遮挡/最小化恢复后，窗口客户区是未定义的（黑或花）。
/// 而我们的渲染是"有脏区才画"，恢复时通常没有脏区，所以必须显式请求一次全量。
/// 请求下一帧整窗重绘（`WM_PAINT` 走这里）。
///
/// 副作用：置位一次性标志；不会被覆盖、不会重复触发（多次调用等价于一次）。
#[doc(hidden)]
pub fn request_full_redraw(hwnd: HWND) {
    // 该标志已按窗口分桶：多窗口下"请求重绘 A"不应让 B 也整帧重绘。
    with_shared(hwnd, (), |shared| shared.need_full_redraw = true);
}

/// 取走"整窗重绘"请求（runtime 每帧调一次）。
///
/// 返回：`true` = 有人在上一帧之后请求过；取走即清零。
#[doc(hidden)]
pub fn take_full_redraw(hwnd: HWND) -> bool {
    with_shared(hwnd, false, |shared| {
        std::mem::replace(&mut shared.need_full_redraw, false)
    })
}

/// 全局按键去重状态（`wndproc` 是无状态的 C 回调，只能放静态）。
///
/// 用 `Mutex` 而不是 `AtomicU32`：`CharFilter` 有"取走并清空"的复合语义，
/// 用原子实现要两次 CAS，容易写错；窗口消息本来就在同一线程串行处理。
/// 会在 `WM_KEYDOWN` 之后同时产生 `WM_CHAR` 的键 → 那个字符。
///
/// 覆盖 Enter(0x0D) / Tab(0x09) / Backspace(0x08) / Escape(0x1B) 与空格(0x20)。
/// 前四个是控制字符；空格虽然是可打印字符，但 `vk_to_key` 已经把它映射成
/// `Key::Char(' ')`，不丢弃紧随的 `WM_CHAR(' ')` 会让文本控件插入两个空格。
fn duplicate_char_for_vk(vk: u32) -> Option<char> {
    match vk {
        0x0D => Some('\r'),
        0x09 => Some('\t'),
        0x08 => Some('\u{8}'),
        0x1B => Some('\u{1b}'),
        0x20 => Some(' '),
        _ => None,
    }
}

/// 这个 `WM_CHAR` 是否是紧邻 `WM_KEYDOWN` 的重复投递（应当丢弃）。
///
/// 输入：`last_vk`（上一次 WM_KEYDOWN 的键码，0 表示没有）、`c`（WM_CHAR 的字符）。
/// 返回：`true` = 已由 `WM_KEYDOWN` 处理过，丢弃。
/// 失败：无（纯判断）。
fn is_duplicate_char(last_vk: u32, c: char) -> bool {
    duplicate_char_for_vk(last_vk) == Some(c)
}

/// 按键去重的状态机：`WM_KEYDOWN` 记键码，`WM_CHAR` 判断是否重复。
///
/// 抽成结构体是为了**可测**：`wndproc` 本身需要真窗口才能跑，
/// 但"按键 → 字符"的序列语义可以直接单测（见 `key_filter_tests`）。
#[derive(Default)]
/// 见 [handle_wm_msg]：按键去重状态机（跨 crate 可见以便集成测试）。
#[doc(hidden)]
pub struct CharFilter {
    last_vk: u32,
    /// 上一个尚未配对的 UTF-16 高代理项。
    ///
    /// Windows 的 Unicode `WM_CHAR` 按 UTF-16 code unit 投递；非 BMP 字符会
    /// 先来一个 `D800..=DBFF`，再来一个 `DC00..=DFFF`。这里显式缓存高代理，
    /// 低代理到达时合并成一个 `char`；孤立代理项则丢弃（不是合法 Unicode
    /// 标量值）。如果下一个 `WM_CHAR` 不是低代理，旧高代理会被丢弃。
    pending_high_surrogate: Option<u16>,
}

/// 键盘消息 → 平台事件（纯函数，**可单测**）。
///
/// 输入：`msg`（只处理 `WM_KEYDOWN` / `WM_CHAR`）、`wparam`、去重状态。
/// 返回：`Some(event)` 表示应当投递；`None` 表示丢弃（重复的控制字符、
/// 非法码点、或与该函数无关的消息）。
/// 失败：无（纯逻辑；除 `modifiers()` 读键盘状态外无副作用）。
/// 见模块文档：键盘/鼠标消息 → 平台事件（跨 crate 可见以便集成测试）。
#[doc(hidden)]
pub fn handle_wm_msg(
    msg: u32,
    wparam: u64,
    lparam: i64,
    mods: Modifiers,
    filter: &mut CharFilter,
) -> Option<RawEvent> {
    // 鼠标消息的坐标在 lparam 里（客户区坐标，低 16 位 x、高 16 位 y）
    let (mx, my) = (
        (lparam as u32 & 0xFFFF) as i16 as f32,
        (((lparam as u32) >> 16) & 0xFFFF) as i16 as f32,
    );
    match msg {
        WM_KEYDOWN => {
            filter.on_key_down(wparam as u32);
            Some(RawEvent::KeyDown {
                key: vk_to_key(wparam as u32),
                mods,
                // WM_KEYDOWN 的 lParam bit 30 = 之前已经按下（长按重复）。
                repeat: ((lparam as u64) & (1 << 30)) != 0,
            })
        }
        // Alt+键：系统键单独成事件，避免与普通按键混淆
        WM_SYSKEYDOWN => Some(RawEvent::SystemKeyDown {
            key: vk_to_key_for_system(wparam as u32),
            mods,
        }),
        WM_KEYUP => Some(RawEvent::KeyUp {
            key: vk_to_key(wparam as u32),
            mods,
        }),
        WM_SYSKEYUP => Some(RawEvent::KeyUp {
            key: vk_to_key_for_system(wparam as u32),
            mods,
        }),

        WM_CHAR => {
            let unit = wparam as u32;
            if unit > u16::MAX as u32 {
                // WM_CHAR 的 wParam 是 UTF-16 code unit；超出 16 位只可能来自
                // 测试注入或错误的调用方。它仍必须消费掉前一条 WM_KEYDOWN 的
                // 去重状态，否则下一次合法空格会被误判为重复。
                filter.consume_invalid_char();
                return None;
            }
            let c = filter.on_char_unit(unit as u16)?;
            // Ctrl+A/C/V/Z 等会伴随 WM_CHAR(0x01..=0x1A)。它们是控制字符，
            // 不能沿 ASCII 文本通路插入正文；KeyDown 已把快捷键交给组件。
            // 代理对在 `on_char_unit` 内合并；单独的高/低代理项不会到这里。
            if c.is_control() {
                return None;
            }
            Some(RawEvent::Char { c })
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => Some(RawEvent::MouseDown {
            x: mx,
            y: my,
            button: button_of(msg),
            mods,
        }),
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => Some(RawEvent::MouseUp {
            x: mx,
            y: my,
            button: button_of(msg),
            mods,
        }),
        _ => None,
    }
}

/// 鼠标消息 → 按键枚举。
fn button_of(msg: u32) -> MouseButton {
    match msg {
        WM_RBUTTONDOWN | WM_RBUTTONUP => MouseButton::Right,
        WM_MBUTTONDOWN | WM_MBUTTONUP => MouseButton::Middle,
        _ => MouseButton::Left,
    }
}

/// 滚轮事件（纯函数，可单测）：`wparam` 高 16 位是 ±120 的倍数。
/// 滚轮事件构造（跨 crate 可见以便集成测试）。
#[doc(hidden)]
pub fn wheel_event(x: f32, y: f32, wparam: u64, mods: Modifiers) -> RawEvent {
    let delta = ((wparam >> 16) as u16 as i16) as f32;
    RawEvent::Wheel { x, y, delta, mods }
}
impl CharFilter {
    /// 记录一次 `WM_KEYDOWN`。
    fn on_key_down(&mut self, vk: u32) {
        self.last_vk = vk;
    }

    /// 处理一次 `WM_CHAR`：返回 `Some(c)` 表示应当投递，`None` 表示丢弃。
    ///
    /// 无论是否丢弃，键码都会被清空（`WM_CHAR` 只跟随一个 `WM_KEYDOWN`）。
    #[cfg(test)]
    fn on_char(&mut self, c: char) -> Option<char> {
        let vk = std::mem::take(&mut self.last_vk);
        // 直接收到完整字符（例如 IME/测试注入）时，任何未配对的高代理都作废。
        self.pending_high_surrogate = None;
        if is_duplicate_char(vk, c) {
            None
        } else {
            Some(c)
        }
    }

    /// 处理一个 UTF-16 code unit；无论是否产出字符，都会消费 `last_vk`。
    ///
    /// 高代理项只缓存不产出；低代理项与缓存的高代理合并。孤立低代理、
    /// 高代理后跟非低代理等非法序列按“丢弃坏单元，保留后续合法字符”处理。
    fn on_char_unit(&mut self, unit: u16) -> Option<char> {
        let vk = std::mem::take(&mut self.last_vk);

        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high_surrogate = Some(unit);
            return None;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            let high = self.pending_high_surrogate.take()?;
            return char::decode_utf16([high, unit]).next()?.ok();
        }

        // 非代理单元意味着上一条高代理永远不会配对；丢掉它再处理当前字符。
        self.pending_high_surrogate = None;
        let c = char::from_u32(unit as u32)?;
        if is_duplicate_char(vk, c) {
            None
        } else {
            Some(c)
        }
    }

    /// 消费一条无法解析的 `WM_CHAR`：清空按键去重与未配对代理状态。
    fn consume_invalid_char(&mut self) {
        self.last_vk = 0;
        self.pending_high_surrogate = None;
    }
}

/// # Safety
///
/// 这是 `extern "system"` 回调，由 Windows 消息循环在**创建窗口的那个 GUI 线程**上调用：
/// - 返回值必须是合法 `LRESULT`；未处理的消息必须交给 `DefWindowProcW` 兜底，
/// - 不得跨线程触碰 `Window` 的内部状态；
/// - 通过 `GetWindowLongPtrW(GWLP_USERDATA)` 取出的 `Box<Window>` 指针**只在窗口存活期间有效**，
///   且必须在 `WM_NCCREATE` 之后才可能非空。
///
/// 违反后果：返回错误的 `LRESULT` 会让系统消息处理异常（窗口不响应或无法关闭）；
/// 跨线程触碰状态会在 `Box` 已释放后读写它 —— 典型的 use-after-free，崩溃点通常在消息回调深处。
/// 当前窗口是否处于 borderless fullscreen（SPIKE 期间由环境变量控制）。
///
/// 只读一次：`wndproc` 每帧都会调，不能反复读环境变量。
fn is_fullscreen_window(hwnd: HWND) -> bool {
    with_shared(hwnd, false, |shared| shared.fullscreen)
}

/// 进程级全局：当前每进程单窗口，`create_inner` 时 store，`wndproc` 里读。
///
/// `wndproc` 是自由函数，拿不到 `Options`；单窗口架构下一个标志就够。
/// 若将来支持多窗口，改为从 `GWLP_USERDATA` 取实例指针。
/// 全屏下按 Esc：`wndproc`（自由函数）置位，`wait_events`（`&mut self`）消费。
/// **逻辑字号 × DPI 缩放 = 物理字号**（下限 1px）。
///
/// 抽成纯函数是为了可测：“运行期改字号丢 DPI 缩放”这个 bug 就是
/// 启动路径乘、运行期路径不乘造成的。
/// **DPI → 缩放比**（96 = 100%）。
fn scale_from_dpi(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// **创建窗口时用的缩放比**（决定客户区物理像素数）。
///
/// 优先级与后端初始化时一致：`Y901_TEST_DPI_SCALE` 覆盖一切（门禁要可复现），
/// 否则用系统 DPI。
///
/// 为什么必须两处同源：`Options.width/height` 自 `docs/design/dpi-policy.md` 起是 DIP，
/// 客户区 = `round(DIP × scale)`。若这里用系统 DPI 而字形/布局用被覆盖的 scale，
/// 门禁在 150% 机器上会拿到 600×330 的客户区，哈希基线与所有按尺寸断言的用例一起失效。
fn create_time_dpi_scale() -> f32 {
    forced_dpi_scale().unwrap_or_else(|| {
        // SAFETY：`GetDpiForSystem` 是无参只读查询，无前置条件。
        scale_from_dpi(unsafe { GetDpiForSystem() })
    })
}

/// `Y901_TEST_DPI_SCALE` 的显式覆盖值（仅测试/门禁使用）。
fn forced_dpi_scale() -> Option<f32> {
    std::env::var("Y901_TEST_DPI_SCALE")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
}

/// DIP 客户区尺寸 → 物理像素客户区尺寸。
fn client_size_from_dip(width_dip: u32, height_dip: u32, scale: f32) -> (u32, u32) {
    (
        ((width_dip as f32) * scale).round().max(1.0) as u32,
        ((height_dip as f32) * scale).round().max(1.0) as u32,
    )
}

/// 把启动期客户区物理尺寸夹到窗口属性约束内。
fn client_size_within_attributes(
    desired: (u32, u32),
    attributes: WindowAttributes,
    scale: f32,
) -> Result<(u32, u32), String> {
    let min = attributes
        .min_size()
        .map(|size| dip_size_to_px(size, scale))
        .transpose()?;
    let max = attributes
        .max_size()
        .map(|size| dip_size_to_px(size, scale))
        .transpose()?;
    let mut width = desired.0.max(1);
    let mut height = desired.1.max(1);
    if let Some((min_w, min_h)) = min {
        width = width.max(min_w);
        height = height.max(min_h);
    }
    if let Some((max_w, max_h)) = max {
        width = width.min(max_w);
        height = height.min(max_h);
    }
    Ok((width.max(1), height.max(1)))
}

/// 根据可缩放性设置 `WS_THICKFRAME` / `WS_MAXIMIZEBOX`。
///
/// 只改这两个位：关闭交互式缩放时仍保留最小化与普通标题栏行为，也不碰
/// 全屏保存/恢复使用的其它样式位。
fn style_with_resizable(style: u32, resizable: bool) -> u32 {
    let resize_bits = WS_THICKFRAME | WS_MAXIMIZEBOX;
    if resizable {
        style | resize_bits
    } else {
        style & !resize_bits
    }
}

/// DIP 坐标 → 物理像素；失败表示值超出 Win32 `i32` 坐标范围。
fn dip_coord_to_px(value: i32, scale: f32) -> Result<i32, String> {
    let physical = (value as f64 * scale as f64).round();
    if !physical.is_finite() || physical < i32::MIN as f64 || physical > i32::MAX as f64 {
        return Err(format!(
            "窗口坐标 {value} DIP 在 scale={scale} 下超出 Win32 像素范围"
        ));
    }
    Ok(physical as i32)
}

/// 启动期位置换算。
///
/// 始终从原始 DIP 坐标和当前（最终）窗口 scale 计算，不能把创建期已经
/// 换算过的物理坐标再次缩放，否则跨 DPI 显示器会叠加偏移。
fn startup_position_px(position: WindowPosition, scale: f32) -> Result<(i32, i32), String> {
    Ok((
        dip_coord_to_px(position.x(), scale)?,
        dip_coord_to_px(position.y(), scale)?,
    ))
}

/// DIP 客户区尺寸 → 物理像素；上限按 Win32 `i32` 尺寸字段校验。
fn dip_size_to_px(size: WindowSize, scale: f32) -> Result<(u32, u32), String> {
    let width = (size.width() as f64 * scale as f64).round();
    let height = (size.height() as f64 * scale as f64).round();
    if !width.is_finite()
        || !height.is_finite()
        || width < 1.0
        || height < 1.0
        || width > i32::MAX as f64
        || height > i32::MAX as f64
    {
        return Err(format!(
            "窗口尺寸 {}x{} DIP 在 scale={scale} 下超出 Win32 像素范围",
            size.width(),
            size.height()
        ));
    }
    Ok((width as u32, height as u32))
}

/// 当前窗口样式。
fn window_style(hwnd: HWND) -> u32 {
    // SAFETY：只读查询；调用点都持有本线程创建的 HWND。
    unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 }
}

fn replace_window_style_checked(hwnd: HWND, style: isize) -> Result<isize, String> {
    // SAFETY：调用者持有本线程创建的 HWND；只写窗口样式。
    unsafe {
        SetLastError(0);
        let previous = SetWindowLongPtrW(hwnd, GWL_STYLE, style);
        if previous == 0 {
            let error = GetLastError();
            if error != 0 {
                return Err(format!(
                    "SetWindowLongPtrW(GWL_STYLE) 失败（hwnd=0x{:X}, GetLastError={error}）",
                    hwnd as isize
                ));
            }
        }
        // 注入点在真实 SetWindowLongPtrW 及其错误检查之后：测试失败路径
        // 不再绕过平台调用，避免掩盖返回值检查缺失。
        #[cfg(test)]
        if fullscreen_failure_injected(hwnd, FULLSCREEN_FAIL_STYLE) {
            return Err(format!(
                "注入的全屏样式更新失败（hwnd=0x{:X}）",
                hwnd as isize
            ));
        }
        Ok(previous)
    }
}

fn refresh_window_frame_checked(hwnd: HWND) -> Result<(), String> {
    // SAFETY：调用者持有本线程创建的 HWND；只刷新非客户区。
    let changed = unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        )
    } != 0;
    if !changed {
        return Err(format!(
            "SetWindowPos(SWP_FRAMECHANGED) 失败（hwnd=0x{:X}）",
            hwnd as isize
        ));
    }
    #[cfg(test)]
    if fullscreen_failure_injected(hwnd, FULLSCREEN_FAIL_POSITION) {
        return Err(format!(
            "注入的全屏边框刷新失败（hwnd=0x{:X}）",
            hwnd as isize
        ));
    }
    Ok(())
}

fn move_window_checked(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) -> Result<(), String> {
    // SAFETY：调用者持有本线程创建的 HWND；参数来自显示器或已保存的窗口矩形。
    if unsafe { MoveWindow(hwnd, x, y, w, h, 1) } == 0 {
        return Err(format!(
            "MoveWindow({x},{y},{w},{h}) 失败（hwnd=0x{:X}）",
            hwnd as isize
        ));
    }
    #[cfg(test)]
    if fullscreen_failure_injected(hwnd, FULLSCREEN_FAIL_MOVE) {
        return Err(format!(
            "注入的全屏矩形更新失败（hwnd=0x{:X}）",
            hwnd as isize
        ));
    }
    Ok(())
}

fn restore_window_snapshot(hwnd: HWND, style: isize, rect: (i32, i32, i32, i32)) -> Vec<String> {
    let mut errors = Vec::new();
    if let Err(error) = replace_window_style_checked(hwnd, style) {
        errors.push(error);
    }
    if let Err(error) = refresh_window_frame_checked(hwnd) {
        errors.push(error);
    }
    if let Err(error) = move_window_checked(hwnd, rect.0, rect.1, rect.2, rect.3) {
        errors.push(error);
    }
    errors
}

/// 当前窗口 DPI 缩放；测试环境变量仍可固定比例。
fn window_dpi_scale(hwnd: HWND) -> f32 {
    forced_dpi_scale().unwrap_or_else(|| {
        // SAFETY：只读查询；HWND 匹配时 GetDpiForWindow 返回 0 时按 100% 处理。
        scale_from_dpi(unsafe { GetDpiForWindow(hwnd) })
    })
}

/// 已换算为 Win32 外框尺寸的一个 tracking 边界。
type TrackingSize = Option<(i32, i32)>;

/// `WM_GETMINMAXINFO` 使用的 tracking 尺寸。
///
/// Win32 的 min/max tracking size 是**外框**尺寸，而公开 API 的约束描述
/// **客户区**，所以这里必须按当前样式与 DPI 反算。
fn minmax_tracking_sizes(
    attributes: WindowAttributes,
    dpi: u32,
    style: u32,
) -> (TrackingSize, TrackingSize) {
    let scale = scale_from_dpi(dpi);
    let convert = |size: Option<WindowSize>| {
        size.and_then(|size| {
            let (w, h) = dip_size_to_px(size, scale).ok()?;
            Some(outer_size_for_client_style(w, h, dpi.max(1), style))
        })
    };
    (
        convert(attributes.min_size()),
        convert(attributes.max_size()),
    )
}

/// 把客户区 DIP 约束写入 Win32 `MINMAXINFO`。
fn apply_minmax_info(info: &mut MINMAXINFO, attributes: WindowAttributes, dpi: u32, style: u32) {
    let (min, max) = minmax_tracking_sizes(attributes, dpi, style);
    if let Some((w, h)) = min {
        info.ptMinTrackSize.x = w;
        info.ptMinTrackSize.y = h;
    }
    if let Some((w, h)) = max {
        info.ptMaxTrackSize.x = w;
        info.ptMaxTrackSize.y = h;
        // ptMaxTrackSize 只限制用户拖拽；SW_MAXIMIZE 走 ptMaxSize/ptMaxPosition。
        // 系统给出的默认值通常等于工作区，先按默认工作区收敛，再在剩余空间内居中。
        let available_w = if info.ptMaxSize.x > 0 {
            info.ptMaxSize.x.min(w)
        } else {
            w
        };
        let available_h = if info.ptMaxSize.y > 0 {
            info.ptMaxSize.y.min(h)
        } else {
            h
        };
        if available_w < info.ptMaxSize.x || info.ptMaxSize.x <= 0 {
            info.ptMaxPosition.x += (info.ptMaxSize.x.max(available_w) - available_w) / 2;
            info.ptMaxSize.x = available_w;
        }
        if available_h < info.ptMaxSize.y || info.ptMaxSize.y <= 0 {
            info.ptMaxPosition.y += (info.ptMaxSize.y.max(available_h) - available_h) / 2;
            info.ptMaxSize.y = available_h;
        }
    }
}

/// 按指定 DPI 反算“客户区为给定物理尺寸”所需的外框尺寸。
#[cfg(test)]
fn outer_size_for_client(client_w: u32, client_h: u32, dpi: u32) -> (i32, i32) {
    outer_size_for_client_style(client_w, client_h, dpi, WS_OVERLAPPEDWINDOW)
}

/// 同 [`outer_size_for_client`]，但使用窗口当前样式位。
fn outer_size_for_client_style(client_w: u32, client_h: u32, dpi: u32, style: u32) -> (i32, i32) {
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: client_w.min(i32::MAX as u32) as i32,
        bottom: client_h.min(i32::MAX as u32) as i32,
    };
    // SAFETY：纯计算，不接触窗口句柄；参数为固定窗口样式与调用方给出的 DPI。
    unsafe {
        AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi.max(1));
    }
    (
        (frame.right - frame.left).max(1),
        (frame.bottom - frame.top).max(1),
    )
}

/// ShowWindow 后按真实窗口 DPI 反算外框，确保客户区回到 `desired`。
///
/// 输入：`hwnd`（已 ShowWindow）、目标物理客户区尺寸、当前窗口 DPI。
/// 返回：校准后的实际 `GetClientRect` 尺寸。
/// 失败：取客户区或 `SetWindowPos` 失败；调用方应终止建窗，不能把
/// “未知的客户区”留给布局层。
unsafe fn refresh_client_viewport(
    hwnd: HWND,
    desired: (u32, u32),
    dpi: u32,
) -> Result<(u32, u32), String> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetClientRect(hwnd, &mut rect) == 0 {
        return Err("ShowWindow 后 GetClientRect 失败".to_string());
    }
    let current = (
        (rect.right - rect.left).max(1) as u32,
        (rect.bottom - rect.top).max(1) as u32,
    );
    if current == desired {
        return Ok(current);
    }

    let style = window_style(hwnd);
    if style == 0 {
        return Err("ShowWindow 后读取窗口样式失败".to_string());
    }
    let (win_w, win_h) = outer_size_for_client_style(desired.0, desired.1, dpi, style);
    if SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        0,
        0,
        win_w,
        win_h,
        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
    ) == 0
    {
        return Err(format!(
            "ShowWindow 后校准客户区失败（目标={}x{}，当前={}x{}）",
            desired.0, desired.1, current.0, current.1
        ));
    }

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetClientRect(hwnd, &mut rect) == 0 {
        return Err("校准客户区后 GetClientRect 失败".to_string());
    }
    Ok((
        (rect.right - rect.left).max(1) as u32,
        (rect.bottom - rect.top).max(1) as u32,
    ))
}

/// **构造软渲染用的字形引擎**（`Y901_FORCE_SOFT=1` 时走这个后端）。
///
/// 默认使用自研引擎并注册平台回退链；只有显式 `Y901_FONT=legacy` 才走 DirectWrite。
/// 抽成函数是为了让 **运行期 `set_font`（DPI 变化）** 也能重建软后端的引擎 ——
/// 旧实现只重建 D3D 的，软后端在 DPI 变化后仍用旧字号（且 `set_font` 会直接返回 Err）。
pub(crate) fn build_soft_font_engine(
    context: &y901_render::backend_font::FontContext,
    family: &str,
    size: f32,
    refresh_catalog: bool,
) -> Result<(Box<dyn crate::backend::font::FontEngine>, y901_ui::Size), String> {
    let requested = std::env::var("Y901_FONT").ok();
    let use_self_font = forced_soft_use_self(requested.as_deref());
    eprintln!(
        "[y901] forced-soft 字形引擎：{}（Y901_FONT={:?}）",
        if use_self_font {
            "自研 MyFontEngine + 平台回退链"
        } else {
            "DirectWrite（显式 legacy）"
        },
        requested
    );
    build_soft_font_engine_with(context, family, size, use_self_font, refresh_catalog)
}

fn forced_soft_use_self(requested: Option<&str>) -> bool {
    requested != Some("legacy")
}

fn forced_soft_engine_name(requested: Option<&str>) -> &'static str {
    if forced_soft_use_self(requested) {
        "self"
    } else {
        "legacy"
    }
}

fn build_soft_font_engine_with(
    context: &y901_render::backend_font::FontContext,
    family: &str,
    size: f32,
    use_self_font: bool,
    refresh_catalog: bool,
) -> Result<(Box<dyn crate::backend::font::FontEngine>, y901_ui::Size), String> {
    let (cw, ch) = crate::backend::font::cell_metrics_for(size);
    let cell = y901_ui::Size::new(cw, ch);
    let engine: Box<dyn crate::backend::font::FontEngine> = if use_self_font {
        let built = crate::backend::font::build_self_font_engine(
            context,
            family,
            size,
            cell,
            refresh_catalog,
        );
        match built {
            Ok(built) => {
                eprintln!(
                    "[y901] forced-soft 自研引擎：来源 {}，回退面 {}",
                    built.source.name(),
                    built.engine.fallback_count()
                );
                Box::new(built.engine)
            }
            Err(error) => {
                return Err(format!("MyFontEngine init failed: {error}"));
            }
        }
    } else {
        Box::new(crate::backend::font::TextEngine::new(family, size, cw, ch)?)
    };
    Ok((engine, cell))
}

fn physical_font_size(logical: f32, dpi_scale: f32) -> f32 {
    (logical * dpi_scale).max(1.0)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = lparam as *const CREATESTRUCTW;
            if create.is_null() {
                return 0;
            }
            // 建表项：与窗口生死一一对应（`WM_NCDESTROY` 移除）。
            // 同时把生命周期身份压入 PENDING 栈；CreateWindowExW 失败时
            // 只能凭这个 Arc 精确清理本次残留，不能裸按 HWND 删除。
            let lifecycle = with_table(|map| {
                let shared = WindowShared::new();
                let lifecycle = Arc::clone(&shared.lifecycle);
                map.insert(hwnd as isize, shared);
                lifecycle
            });
            PENDING_NCCREATE.with(|stack| {
                stack.borrow_mut().push((hwnd, lifecycle));
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, hwnd as isize);
            // WM_NCCREATE 的默认处理会把 CREATESTRUCTW.lpszName 写进窗口标题。
            // 直接返回 1 会跳过它，导致任务栏/标题栏标题为空。
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_GETMINMAXINFO => {
            let info = lparam as *mut MINMAXINFO;
            if !info.is_null() {
                let attributes = with_shared(hwnd, WindowAttributes::default(), |shared| {
                    shared.window_attributes
                });
                let dpi = (window_dpi_scale(hwnd) * 96.0).round().max(1.0) as u32;
                apply_minmax_info(&mut *info, attributes, dpi, window_style(hwnd));
            }
            0
        }
        WM_SIZE => {
            let w = (lparam as u32) & 0xFFFF;
            let h = ((lparam as u32) >> 16) & 0xFFFF;
            // 先上报状态：最小化/最大化与客户区尺寸是两条独立信息，
            // 0×0 占位尺寸不能进入 viewport，但状态转换必须让应用看见。
            note_window_state(
                hwnd,
                if wparam as u32 == SIZE_MINIMIZED {
                    WindowState::Minimized
                } else if wparam as u32 == SIZE_MAXIMIZED {
                    WindowState::Maximized
                } else {
                    WindowState::Normal
                },
            );
            // 最小化时系统会发 `WM_SIZE(SIZE_MINIMIZED, 0, 0)`。这不是可渲染
            // 客户区，不能推进 viewport，更不能制造一个永远重试的 0×0 resize。
            // 恢复时系统还会再发一次真实的 `SIZE_RESTORED/MAXIMIZED`。
            if wparam as u32 == SIZE_MINIMIZED || w == 0 || h == 0 {
                if wparam as u32 == SIZE_MINIMIZED {
                    // 最小化意味着窗口离开前台；真正的激活恢复仍等 WM_ACTIVATE，
                    // 不在 SIZE_RESTORED 里猜测状态。
                    set_window_active(hwnd, false);
                }
                return 0;
            }
            with_shared(hwnd, (), |shared| shared.size = (w, h));
            push(hwnd, RawEvent::Resize { w, h });
            0
        }
        WM_MOVE => {
            // `lParam` 是客户区左上角的屏幕坐标（有符号 16 位）。
            let x = (lparam as u32 & 0xFFFF) as i16 as i32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i16 as i32;
            note_window_position(hwnd, x, y);
            0
        }
        WM_ACTIVATE => {
            let activation = (wparam as u32) & 0xFFFF;
            if activation == WA_INACTIVE {
                let next_active = lparam as HWND;
                if !crate::popup_surface::is_popup_owned_by(hwnd, next_active) {
                    set_window_active(hwnd, false);
                    request_native_popup_dismiss(hwnd);
                    cancel_pointer_input_all(hwnd);
                    request_pointer_capture_lost(hwnd);
                }
            } else {
                set_window_active(hwnd, true);
            }
            0
        }
        // 线程整体离开前台时，即使 active window 已经是原生弹层，主窗口也
        // 可能收不到 `WM_ACTIVATE(WA_INACTIVE)`；这里补上应用级失活通知。
        WM_ACTIVATEAPP => {
            if wparam == 0 {
                set_window_active(hwnd, false);
                request_native_popup_dismiss(hwnd);
                cancel_pointer_input_all(hwnd);
                request_pointer_capture_lost(hwnd);
            } else {
                // 同进程可能有多个顶层窗口：只有前台窗口属于本 owner
                //（窗口自身或它拥有的原生弹层）时才恢复激活，不能把所有
                // 收到 WM_ACTIVATEAPP(TRUE) 的窗口都误报为 active。
                let foreground = unsafe { GetForegroundWindow() };
                if foreground == hwnd || crate::popup_surface::is_popup_owned_by(hwnd, foreground) {
                    set_window_active(hwnd, true);
                }
            }
            0
        }
        WM_POWERBROADCAST => match wparam as u32 {
            PBT_APMSUSPEND => {
                set_window_suspended(hwnd, true);
                1
            }
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                set_window_suspended(hwnd, false);
                1
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        },
        WM_SETFOCUS => {
            let _ = bind_ime_owner(hwnd, hwnd);
            0
        }
        WM_KILLFOCUS => {
            let _ = clear_ime_owner_if_source(hwnd, hwnd);
            0
        }
        // **系统主题/高对比度变化**。Windows 没有单独的“深浅色切换”消息：
        // - 10/11 的主题切换通过 `WM_SETTINGCHANGE` + `"ImmersiveColorSet"` 广播；
        // - 高对比度/主题包变化还会发 `WM_SYSCOLORCHANGE` / `WM_THEMECHANGED`。
        //
        // 消息回调只置位；真正查询注册表/高对比度状态由窗口的主题阶段消费。
        WM_SETTINGCHANGE => {
            if unsafe { setting_change_affects_appearance(lparam) } {
                note_theme_change(hwnd);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            note_theme_change(hwnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_FONTCHANGE => {
            note_font_change(hwnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        // **显示拓扑/分辨率变化**：只上报“需要重新查询显示环境”的通知。
        //
        // 本回调拿不到应用状态，也不能可靠地在这里重建布局；应用应在下一帧
        // 重新查询显示器信息并按需恢复窗口位置。`WM_DISPLAYCHANGE` 可能因
        // 分辨率、方向或显示器增减而广播，事件本身不做去重（物理变化很稀少，
        // 而漏报会让应用停留在错误拓扑上）。
        WM_DISPLAYCHANGE => {
            push(
                hwnd,
                RawEvent::Window {
                    event: WindowEvent::DisplayChanged,
                },
            );
            // 工作区/显示器可能已变化，旧帧不再可信。
            request_full_redraw(hwnd);
            0
        }
        // **DPI 变化**（拖窗口到另一个显示器）。
        //
        // `wParam`：LOWORD = 新的水平 DPI，HIWORD = 新的垂直 DPI（Windows 实践中两者相等）。
        // `lParam`：系统建议的新窗口矩形（`RECT*`）—— 必须采用，否则窗口尺寸与新 DPI
        // 不匹配（看起来像被裁切）。
        //
        // **重建引擎不在这里**：本函数是自由函数，拿不到 `Window`/`tree`。
        // 这里只记标记 + 调窗口尺寸，真正的重建由 `after_frame` 消费。
        WM_DPICHANGED => {
            let new_dpi = (wparam as u32) & 0xFFFF;
            with_shared(hwnd, (), |s| {
                s.pending_dpi = Some(new_dpi);
            });
            let rc = lparam as *const RECT;
            if !rc.is_null() {
                let r = *rc;
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam as u32 & 0xFFFF) as i16 as f32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i16 as f32;
            push(hwnd, RawEvent::MouseMove { x, y });
            0
        }
        WM_POINTERDOWN
        | WM_POINTERUPDATE
        | WM_POINTERUP
        | WM_POINTERCAPTURECHANGED
        | WM_POINTERENTER
        | WM_POINTERLEAVE => {
            if dispatch_pointer_input_message(hwnd, hwnd, msg, wparam) {
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
        | WM_MBUTTONUP => {
            // **鼠标捕获**：不捕获时 `WM_*BUTTONUP` 只发给"松手处下面的窗口"，
            // 拖拽一旦拖出客户区就再也收不到抬起事件 —— 控件会永久停在
            // `dragging = true`（滑块/分隔条/文本选区全中招，表现为鼠标一动就继续拖）。
            // MSDN: Mouse Input / SetCapture。
            let down = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN);
            if !down && !pointer_button_is_down(hwnd, hwnd, msg) {
                // 丢失配对 Down 的 Up 不能再投递一次：同线程内某个旧窗口
                // 收到迟到 Up 时，树必须保持“一次手势一次 MouseUp”。
                return 0;
            }
            note_pointer_button(hwnd, hwnd, msg, down);
            unsafe {
                if down {
                    SetCapture(hwnd);
                } else if GetCapture() == hwnd {
                    // 只释放本窗口真正持有的捕获，避免同线程另一窗口
                    // （尤其是 owner-owned 弹层）的拖拽被主窗口的 Up 误放。
                    release_pointer_capture_intentionally(hwnd);
                }
            }
            // **先取事件再 push**：`push` 会再次加 `TABLE` 锁，
            // 而 std 的 `Mutex` **不可重入** —— 在闭包里 `push` 会直接死锁。
            let ev = with_shared(hwnd, None, |shared| {
                let filter = shared.char_filter.get_or_insert_with(CharFilter::default);
                handle_wm_msg(msg, wparam as u64, lparam as i64, modifiers(), filter)
            });
            if let Some(ev) = ev {
                push(hwnd, ev);
            }
            0
        }
        WM_CAPTURECHANGED => {
            handle_pointer_capture_changed(hwnd, hwnd, lparam as HWND);
            0
        }
        WM_MOUSEWHEEL => {
            if let Some(pos) = wheel_client_pos(hwnd, lparam) {
                push(hwnd, wheel_event(pos.x, pos.y, wparam as u64, modifiers()));
            }
            0
        }
        WM_DROPFILES => {
            let (paths, pt) = take_file_drop(wparam as *mut std::ffi::c_void);
            if !paths.is_empty() {
                push(
                    hwnd,
                    RawEvent::FileDrop {
                        paths,
                        files: Vec::new(),
                        x: pt.x as f32,
                        y: pt.y as f32,
                    },
                );
                // 拖放后要求重绘（高亮状态可能需要更新）
                request_full_redraw(hwnd);
            }
            0
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_CHAR => {
            // 临时诊断：确认 wndproc 到底收到了什么键。
            // borderless fullscreen 没有标题栏与关闭按钮，必须给用户一条出路。
            // 只在全屏下生效：普通窗口的 Esc 仍作为普通按键上报（用户可能用它取消输入）。
            if is_fullscreen_window(hwnd) && msg == WM_KEYDOWN && wparam as u32 == VK_ESCAPE as u32
            {
                // 全屏下 Esc = **退出全屏**（不关进程）。
                // `wndproc` 是自由函数、拿不到 `&mut self`，
                // 所以只置全局标志，由 `wait_events`（`&mut self`）消费。
                with_shared(hwnd, (), |shared| shared.want_exit_fs = true);
                return 0;
            }
            // 键盘消息统一走 owner 的 `CharFilter`；原生弹层使用同一个 helper。
            dispatch_keyboard_message(hwnd, msg, wparam, lparam);
            0
        }
        // WM_SYSCHAR 是 Windows 在 WM_SYSKEYDOWN 之后发的"系统菜单输入"；
        // 框架不处理系统菜单，直接吞掉（返回 0），避免 Alt+键触发系统提示音。
        WM_SYSCHAR => 0,
        WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            // IME 状态已按窗口分桶（`WindowShared.ime`）；弹层使用同一个 helper。
            dispatch_ime_message(hwnd, hwnd, msg, wparam, lparam)
        }
        WM_SETCURSOR => {
            let hit = (lparam as u32) & 0xFFFF;
            if hit == HTCLIENT {
                let pos = client_pos(hwnd);
                push(hwnd, RawEvent::SetCursor { x: pos.x, y: pos.y });
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_PAINT => {
            let mut ps = windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT {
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
            windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            // 系统要求重画（遮挡后恢复、最小化恢复、首帧）：**不能**只 Begin/EndPaint，
            // D3D 的交换链内容不会被 Windows 恢复，必须让 runtime 下一帧整窗重绘，
            // 否则窗口是黑的/花的。这里只置标记，真正的 invalidate_all 由 runtime 做
            // （wndproc 拿不到 UiTree）。
            request_full_redraw(hwnd);
            0
        }
        // **会话结束查询**：系统在注销/关机前同步询问每个顶层窗口。
        //
        // 这里必须立即返回 TRUE/FALSE，不能把决策排到下一帧：`WM_QUERYENDSESSION`
        // 是 `SendMessage` 的同步询问，延迟回答会让系统挂住。应用通过
        // `Options::on_session_end_query` 安装的守卫在 GUI 线程上同步执行。
        WM_QUERYENDSESSION => {
            let info = session_end_info(lparam as u32);
            if query_session_end(hwnd, info) {
                1
            } else {
                0
            }
        }
        // **最终会话结束通知**：`wParam != 0` 表示会话确实结束。
        //
        // 它不能复用 `RawEvent::Close`：后者是可否决的用户关窗请求。运行时收到
        // `SessionEnd` 后会调用 `Host::on_session_end`，再走不可否决的确定性收尾。
        // `wParam == 0` 表示系统取消了本次会话结束；若事件尚未被消费，必须撤回，
        // 否则主循环会误以为会话仍将结束。
        WM_ENDSESSION => {
            if wparam != 0 {
                push(
                    hwnd,
                    RawEvent::SessionEnd {
                        info: session_end_info(lparam as u32),
                    },
                );
            } else {
                with_shared(hwnd, (), |shared| {
                    shared
                        .queue
                        .retain(|event| !matches!(event, RawEvent::SessionEnd { .. }));
                });
            }
            0
        }
        // **拦截 `WM_CLOSE`，不立刻销毁窗口**（审计 #4）。
        //
        // 默认行为（`DefWindowProcW`）是同步 `DestroyWindow`：于是宿主收到
        // `RawEvent::Close` 时 HWND **已经没了** —— 想"问你确定要退出吗？"再否决
        // 都做不到，`Window::close()` 也没机会参与。
        //
        // 现在只投递事件并返回 0：窗口活着，Host 可通过
        // `on_close_request` 决定是否批准：
        //   - 否决：run_loop 继续，窗口与全部状态保持原样；
        //   - 批准：run_loop 退出，随后 `Window` drop 时销毁 HWND。
        // 这里绝不能同步调用 `DestroyWindow`，否则 Host 收到请求时已无状态可保。
        WM_CLOSE => {
            push(hwnd, RawEvent::Close);
            0
        }
        WM_DESTROY => {
            // `WM_DESTROY` 是“窗口已经被销毁”的事实，不是可否决的关闭请求，
            // 因此不得再投递 `RawEvent::Close`。本窗口的退出由随后的
            // `WM_NCDESTROY` 设置共享 destroyed 标记完成；`WM_CLOSE` 才是唯一
            // 的请求入口。销毁一个窗口不得影响同线程的其它窗口。
            // 不能在这里直接 `PostQuitMessage`：多窗口下那会让“关一个窗口”
            // 变成“杀整个进程”。
            0
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            crate::ime::tsf_destroy_owner(hwnd as isize);
            // 移除表项（与 `WM_NCCREATE` 的插入配对），并在移除时先置
            // destroyed：窗口对象可能还活着，它的下一次 `pump` 必须能退出。
            let shared = take_shared(hwnd);
            if let Some(shared) = shared {
                // 只有 `CreateWindowExW` 成功返回过的窗口才加过计数；
                // `mark_shared_destroyed` 会检查 `counted`，构造失败不会下溢。
                mark_shared_destroyed(hwnd, &shared);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 已成功应用到原生表面的栈快照。
///
/// `generation` 用于确认当前表面确实对应该版快照；但同一 id 的几何变化
/// 只更新窗口位置/尺寸，不能为了追赶 generation 重建 HWND。
#[derive(Clone, Debug, PartialEq, Eq)]
struct AppliedNativePopupSurface {
    id: String,
    generation: u64,
}

/// 一帧内需要由平台托管的连续 native 后缀。
#[derive(Clone, Debug, PartialEq)]
struct NativePopupLayerTarget {
    id: String,
    rect: Rect,
    generation: u64,
    keyboard_focused: bool,
    pointer_grabbed: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct NativePopupStackTarget {
    generation: u64,
    layers: Vec<NativePopupLayerTarget>,
}

/// `native_popup_stack()` 到 Win32 表面表的动作。
#[derive(Clone, Debug, PartialEq)]
enum NativePopupSyncPlan {
    /// 保持窗口内 Overlay；有旧表面时销毁它，但不永久改宿主策略。
    NoSurface,
    /// 模态浮层由主窗口 Overlay 统一绘制；关闭后下一帧仍可恢复原生顶层。
    ModalOverlay,
    /// 维护快照中的连续 native 后缀（P1b 多层）。
    ShowStack(NativePopupStackTarget),
    /// 结构不一致时整栈回退 Overlay，绝不能只画一部分原生层。
    FailClosed(&'static str),
}

/// 后端本地表面表项。id/token 由 `NativePopupSurface` 提供，这里额外保存
/// 已应用的快照 generation 与矩形，避免把 `HashMap`/创建顺序当事实源。
struct NativePopupSurfaceEntry {
    surface: crate::popup_surface::NativePopupSurface,
    generation: u64,
    rect: Rect,
    pointer_grabbed: bool,
}

impl NativePopupSurfaceEntry {
    fn id(&self) -> &str {
        self.surface.id()
    }

    fn token(&self) -> u64 {
        self.surface.token_for_test()
    }

    fn hwnd(&self) -> HWND {
        self.surface.hwnd()
    }

    fn keyboard_focused(&self) -> bool {
        self.surface.keyboard_focused_for_test()
    }

    fn pointer_grabbed(&self) -> bool {
        self.pointer_grabbed
    }
}

/// 按快照顺序（底到顶）保存的表面表；单表面阶段也使用同一张表。
#[derive(Default)]
struct NativePopupSurfaceTable {
    entries: Vec<NativePopupSurfaceEntry>,
}

impl NativePopupSurfaceTable {
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| entry.id().to_string())
            .collect()
    }

    fn get(&self, id: &str) -> Option<&NativePopupSurfaceEntry> {
        self.entries.iter().find(|entry| entry.id() == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut NativePopupSurfaceEntry> {
        self.entries.iter_mut().find(|entry| entry.id() == id)
    }

    fn remove(&mut self, id: &str) -> Option<NativePopupSurfaceEntry> {
        let index = self.entries.iter().position(|entry| entry.id() == id)?;
        Some(self.entries.remove(index))
    }

    fn top(&self) -> Option<&NativePopupSurfaceEntry> {
        self.entries.last()
    }

    /// 当前已落到 OS 的最上层可聚焦原生弹层。
    fn keyboard_focus_target(&self) -> Option<HWND> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.keyboard_focused() && entry.surface.identity_alive())
            .map(NativePopupSurfaceEntry::hwnd)
    }

    /// 只在层序真正变化时重排；返回是否发生变化。
    fn reorder(&mut self, desired_ids: &[String]) -> bool {
        if self.ids() == desired_ids {
            return false;
        }
        let mut old = std::mem::take(&mut self.entries);
        let mut ordered = Vec::with_capacity(old.len().max(desired_ids.len()));
        for id in desired_ids {
            if let Some(index) = old.iter().position(|entry| entry.id() == id) {
                ordered.push(old.remove(index));
            }
        }
        // 计划已经验证所有 desired id 都存在；保留未覆盖项只用于异常诊断，
        // 但不允许它们参与 z-order。
        self.entries = ordered;
        true
    }
}

/// 焦点同步是附着在“已存在表面”上的可重试操作，失败不能反推为表面不可用。
#[derive(Clone, Debug, PartialEq, Eq)]
enum NativePopupFocusSyncOutcome {
    Applied,
    RetainSurfaceAndRetry { diagnostic: String },
    DiscardSurfaceAndFallback { diagnostic: String },
}

fn classify_native_popup_focus_sync(
    result: Result<(), crate::popup_surface::PopupFocusSyncError>,
) -> NativePopupFocusSyncOutcome {
    match result {
        Ok(()) => NativePopupFocusSyncOutcome::Applied,
        Err(error) if error.is_permanent() => {
            NativePopupFocusSyncOutcome::DiscardSurfaceAndFallback {
                diagnostic: error.message().to_string(),
            }
        }
        Err(error) => NativePopupFocusSyncOutcome::RetainSurfaceAndRetry {
            diagnostic: error.message().to_string(),
        },
    }
}

/// 把完整栈快照折叠成表面表动作。
///
/// 只认 `layers[].native`，并要求它形成到栈顶的连续后缀；任何缺口、重复
/// id、错误 z_index、模态混用或超限都失败闭合。`native_layer_ids` 仅用于
/// 断言调用方与快照没有出现两套事实源。
fn plan_native_popup_stack(
    stack: Option<&NativePopupStack>,
    native_layer_ids: &[&str],
) -> NativePopupSyncPlan {
    let Some(stack) = stack else {
        return if native_layer_ids.is_empty() {
            NativePopupSyncPlan::NoSurface
        } else {
            NativePopupSyncPlan::FailClosed("native_popup_stack 失败闭合，但布局仍标记了原生层")
        };
    };
    if stack.layers.is_empty() {
        return if native_layer_ids.is_empty() {
            if stack.modal_present {
                NativePopupSyncPlan::ModalOverlay
            } else {
                NativePopupSyncPlan::NoSurface
            }
        } else {
            NativePopupSyncPlan::FailClosed("栈快照为空，但布局仍标记了原生层")
        };
    }

    if stack.layers.len() > MAX_NATIVE_POPUP_LAYERS {
        return NativePopupSyncPlan::FailClosed("可见浮层数超过原生表面上限");
    }
    let mut seen_ids = std::collections::HashSet::with_capacity(stack.layers.len());
    for (index, layer) in stack.layers.iter().enumerate() {
        if layer.id.is_empty() || !seen_ids.insert(layer.id.as_str()) {
            return NativePopupSyncPlan::FailClosed("NativePopupStack 存在空/重复层 id");
        }
        if layer.z_index as usize != index {
            return NativePopupSyncPlan::FailClosed("NativePopupLayer.z_index 与层序不一致");
        }
    }
    if stack.modal_present != stack.layers.iter().any(|layer| layer.modal) {
        return NativePopupSyncPlan::FailClosed("NativePopupStack.modal_present 与层标记不一致");
    }
    if let PopupFocusOwner::Popup(id) = &stack.focus_owner {
        if !stack.layers.iter().any(|layer| &layer.id == id) {
            return NativePopupSyncPlan::FailClosed("focus_owner 不在可见层栈中");
        }
    }
    if let PopupPointerOwner::Popup(id) = &stack.pointer_owner {
        if !stack.layers.iter().any(|layer| &layer.id == id) {
            return NativePopupSyncPlan::FailClosed("pointer_owner 不在可见层栈中");
        }
    }
    if stack
        .ime_anchor
        .as_ref()
        .is_some_and(|anchor| anchor.owner != stack.focus_owner)
    {
        return NativePopupSyncPlan::FailClosed("ime_anchor.owner 与 focus_owner 不一致");
    }

    let actual_native_ids: Vec<&str> = stack
        .layers
        .iter()
        .filter(|layer| layer.native)
        .map(|layer| layer.id.as_str())
        .collect();
    if actual_native_ids != native_layer_ids {
        return NativePopupSyncPlan::FailClosed(
            "native 层列表与 NativePopupStack.layers[].native 不一致",
        );
    }
    if actual_native_ids.is_empty() {
        return if stack.modal_present {
            NativePopupSyncPlan::ModalOverlay
        } else {
            NativePopupSyncPlan::NoSurface
        };
    }
    if stack.modal_present {
        return NativePopupSyncPlan::FailClosed("模态栈仍携带原生层标记");
    }

    let Some(first_native) = stack.layers.iter().position(|layer| layer.native) else {
        return NativePopupSyncPlan::FailClosed("native 层列表存在但没有 native 后缀起点");
    };
    if !stack.layers[first_native..]
        .iter()
        .all(|layer| layer.native)
    {
        return NativePopupSyncPlan::FailClosed("native 层不是连续后缀");
    }
    if stack.layers[first_native..].len() != actual_native_ids.len() {
        return NativePopupSyncPlan::FailClosed("native 后缀长度与可见层不一致");
    }

    let layers = stack.layers[first_native..]
        .iter()
        .map(|layer| NativePopupLayerTarget {
            id: layer.id.clone(),
            rect: layer.rect,
            generation: stack.generation,
            keyboard_focused: matches!(
                &stack.focus_owner,
                PopupFocusOwner::Popup(owner) if owner == &layer.id
            ),
            pointer_grabbed: matches!(
                &stack.pointer_owner,
                PopupPointerOwner::Popup(owner) if owner == &layer.id
            ),
        })
        .collect();
    NativePopupSyncPlan::ShowStack(NativePopupStackTarget {
        generation: stack.generation,
        layers,
    })
}

/// 唯一原生的 native 选择来自栈快照本身（`layers[].native`）。
fn native_layer_ids_from_stack(stack: Option<&NativePopupStack>) -> Vec<&str> {
    stack
        .map(|stack| {
            stack
                .layers
                .iter()
                .filter(|layer| layer.native)
                .map(|layer| layer.id.as_str())
                .collect()
        })
        .unwrap_or_default()
}

/// `native_popup_stack()` 失败闭合时，仅用于确认布局是否仍把某层当原生。
///
/// 栈快照是事实源；只有拿不到快照时才允许回读布局标志，否则 layout 会
/// 跳过绘制而平台也不建窗，层会静默消失。
fn layout_marks_native_popups(tree: &UiTree) -> bool {
    tree.popups()
        .iter()
        .any(|popup| popup.is_native() && popup.widget().is_open() && !popup.rect().is_empty())
}

/// 外部销毁后表面重建预算。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExternalLossAction {
    /// 不是外部丢失，或表面仍健康。
    None,
    /// 第一次外部丢失：允许重建一次，随后消耗预算。
    RebuildOnce,
    /// 重建后的表面又在健康同步前丢失：整栈回退，不再无限重建。
    Fallback,
}

fn plan_external_loss_rebuild(
    had_surface: bool,
    surface_alive: bool,
    rebuild_budget: bool,
) -> ExternalLossAction {
    if !had_surface || surface_alive {
        ExternalLossAction::None
    } else if rebuild_budget {
        ExternalLossAction::RebuildOnce
    } else {
        ExternalLossAction::Fallback
    }
}

/// 一帧内由 `NativePopupStack` 决定的 IME 候选点落点。
///
/// 这里的坐标都是 **owner-local**：`Main` 用主窗口客户区坐标，`Popup` 用
/// 弹层自己的客户区坐标。调用方只能把 `Popup` 坐标交给对应弹层 HWND，
/// 绝不能投影回主窗口。
#[derive(Clone, Debug, PartialEq)]
enum PopupImeTarget {
    /// 候选点属于主窗口，使用主 HWND。
    Main { x: f32, y: f32 },
    /// 候选点属于指定原生弹层，使用该弹层 HWND。
    Popup { id: String, x: f32, y: f32 },
    /// 树已经发布弹层候选点，但本帧还没有匹配的原生表面；保留 pending。
    WaitForSurface,
    /// 表面已经存在，但键盘焦点尚未成功落到该表面；保留 pending。
    WaitForFocus,
    /// 没有可消费的候选点，或候选点 owner 与焦点 owner 不一致。
    Ignore,
}

/// 根据同帧栈身份决定 IME 候选点的安全落点。
///
/// 弹层候选必须同时满足：表面存活、id 与候选 owner 相同、已应用快照的
/// generation 与当前栈一致、键盘焦点已成功落到该表面。任一条件不满足都
/// 不能让旧坐标复活，也不能把 owner-local 坐标错投到主窗口。
fn plan_popup_ime_target(
    anchor: Option<&PopupImeAnchor>,
    focus_owner: Option<&PopupFocusOwner>,
    generation: Option<u64>,
    applied: Option<&AppliedNativePopupSurface>,
    surface_id: Option<&str>,
    surface_alive: bool,
    keyboard_focused: bool,
) -> PopupImeTarget {
    let Some(anchor) = anchor else {
        return PopupImeTarget::Ignore;
    };
    if focus_owner != Some(&anchor.owner) {
        return PopupImeTarget::Ignore;
    }
    match &anchor.owner {
        PopupFocusOwner::Main => PopupImeTarget::Main {
            x: anchor.rect.x,
            y: anchor.rect.y,
        },
        PopupFocusOwner::Popup(id) => {
            if !surface_alive || surface_id != Some(id.as_str()) {
                return PopupImeTarget::WaitForSurface;
            }
            if applied
                .is_none_or(|applied| applied.id != *id || Some(applied.generation) != generation)
            {
                return PopupImeTarget::WaitForSurface;
            }
            if !keyboard_focused {
                return PopupImeTarget::WaitForFocus;
            }
            PopupImeTarget::Popup {
                id: id.clone(),
                x: anchor.rect.x,
                y: anchor.rect.y,
            }
        }
    }
}

/// 语义角色是否属于会驱动 IME 组字的文本类控件。
///
/// 角色是静态语义（与当前 `focused` 状态无关），所以切焦后仍可按旧焦点 id
/// 反查。表控件只在进入单元格编辑时发布 IME 锚点，但角色本身仍按文本类处理。
fn role_is_ime_text(role: Role) -> bool {
    role.is_text_editing() || role == Role::COMBOBOX || role == Role::TABLE
}

/// 仅用于按 id 在浮层控件树里递归查找；主树走 `UiTree::find`。
fn find_widget_in<'a>(node: &'a dyn Widget, id: &str) -> Option<&'a dyn Widget> {
    if node.id() == id {
        return Some(node);
    }
    node.children()
        .iter()
        .find_map(|child| find_widget_in(child.as_ref(), id))
}

/// 旧焦点控件是否属于文本类角色。
///
/// 控件可能已经从树/浮层移除；此时返回 `false`，由 `ime_active` 兜底。
fn widget_is_ime_text(tree: &UiTree, id: &str) -> bool {
    if let Some(widget) = tree.find(id) {
        return role_is_ime_text(widget.role());
    }
    tree.popups()
        .iter()
        .filter(|popup| popup.widget().is_open())
        .any(|popup| {
            find_widget_in(popup.widget(), id).is_some_and(|widget| role_is_ime_text(widget.role()))
        })
}

/// 切焦时是否需要一次 `SetFocus(NULL)` + 恢复的“焦点环”。
///
/// - `pending`：上一轮恢复失败，必须继续重试；
/// - `old_focus_is_text`：旧焦点是文本类角色，TSF 自绘候选窗可能仍留在屏幕上；
/// - `ime_active`：取消前框架仍记录着组字态（IMM 兼容层不一定能清掉 TSF 候选窗）。
///
/// 三者都为 `false` 时只推进世代并清 IME 锚点，不做焦点环（例如按钮→按钮）。
fn needs_ime_focus_cycle(pending: bool, old_focus_is_text: bool, ime_active: bool) -> bool {
    pending || old_focus_is_text || ime_active
}

/// 同一焦点 id 时是否可以直接跳过切焦处理。
///
/// **pending 时不能跳过**：A→B 恢复失败后焦点回到 A，`last_ime_focus` 仍是 A；
/// 若按 id 相等提前返回，就不会再重试 `SetFocus`，键盘焦点可能永久为空。
fn should_skip_ime_focus_change(same_focus: bool, restore_pending: bool) -> bool {
    same_focus && !restore_pending
}

/// 纯判定 IME 事件世代是否仍有效。
///
/// 窗口身份失效时一律拒绝；`epoch == 0` 表示无世代，只在窗口存活时接受。
/// 旧实现把 `epoch == 0` 直接当有效，窗口销毁后仍会放行迟到事件。
fn ime_event_epoch_is_current(epoch: u64, live: bool, current_epoch: u64) -> bool {
    live && (epoch == 0 || epoch == current_epoch)
}

/// 一帧原生弹层快照中与 IME 有关的身份信息。
struct NativePopupImeSnapshot {
    plan: NativePopupSyncPlan,
    generation: Option<u64>,
    focus_owner: Option<PopupFocusOwner>,
    ime_anchor: Option<PopupImeAnchor>,
}

/// 当前帧 TSF 文本存储应绑定的原生来源。
///
/// 这个决定必须与原生弹层栈共用同一份计划：原生表面不可用、代次未追上、
/// 键盘焦点未落地或栈快照失败闭合时，宁可不激活 TSF，也不能把某个控件的
/// surrounding text 挂到无关 HWND 上。
#[derive(Clone, Debug, PartialEq)]
enum TsfSourceRoute {
    Main,
    Popup { rect: Rect },
    Deactivate,
}

/// 用于纯路由判断的原生弹层表面事实；不持有 HWND 或可变引用。
#[derive(Clone, Copy, Debug, PartialEq)]
struct PopupImeSurfaceFacts<'a> {
    id: &'a str,
    generation: u64,
    alive: bool,
    keyboard_focused: bool,
    rect: Rect,
}

fn plan_tsf_source_route(
    plan: &NativePopupSyncPlan,
    focus_owner: Option<&PopupFocusOwner>,
    surface: Option<PopupImeSurfaceFacts<'_>>,
) -> TsfSourceRoute {
    if matches!(plan, NativePopupSyncPlan::FailClosed(_)) {
        return TsfSourceRoute::Deactivate;
    }
    let focus_owner = match focus_owner {
        None | Some(PopupFocusOwner::Main) => return TsfSourceRoute::Main,
        Some(PopupFocusOwner::Popup(id)) => id,
    };
    let NativePopupSyncPlan::ShowStack(target) = plan else {
        return TsfSourceRoute::Deactivate;
    };
    if !target.layers.iter().any(|layer| &layer.id == focus_owner) {
        return TsfSourceRoute::Deactivate;
    }
    let Some(surface) = surface else {
        return TsfSourceRoute::Deactivate;
    };
    if surface.id != focus_owner.as_str()
        || surface.generation != target.generation
        || !surface.alive
        || !surface.keyboard_focused
    {
        return TsfSourceRoute::Deactivate;
    }
    TsfSourceRoute::Popup { rect: surface.rect }
}

/// 读取栈快照，并直接消费快照里布局发布的 native 选择算出计划。
///
/// 不直接使用 `native_popup_surface()`：后者是单表面兼容入口，不能表达
/// 失败闭合、模态回退等状态。IME 落点必须和表面同步共享同一份计划。
fn native_popup_ime_snapshot(tree: &mut UiTree) -> NativePopupImeSnapshot {
    let stack = tree.native_popup_stack();
    let generation = stack.as_ref().map(|stack| stack.generation);
    let focus_owner = stack.as_ref().map(|stack| stack.focus_owner.clone());
    let ime_anchor = stack.as_ref().and_then(|stack| stack.ime_anchor.clone());
    let native_layer_ids = native_layer_ids_from_stack(stack.as_ref());
    let plan = plan_native_popup_stack(stack.as_ref(), &native_layer_ids);
    NativePopupImeSnapshot {
        plan,
        generation,
        focus_owner,
        ime_anchor,
    }
}

/// 是否还有可见浮层（与 `native_popup_stack` 的可见层口径一致）。
fn has_visible_popups(tree: &UiTree) -> bool {
    tree.popups()
        .iter()
        .any(|popup| popup.widget().is_open() && !popup.rect().is_empty())
}

/// 一个 Win32 窗口。持有 HWND 与 D3D11 后端，不认识 UI 树。
pub struct Window {
    hwnd: HWND,
    /// 与 `WindowShared` 共享的生命周期状态；`WM_NCDESTROY` 后不再触碰 HWND。
    lifecycle: Arc<WindowLifecycle>,
    backend: Option<D3dBackend>,
    /// 纯 CPU 后端（`Y901_FORCE_SOFT=1` 时启用；与 `backend` 互斥）。
    soft: Option<y901_render::soft::SoftBackend>,
    /// forced-soft 启动时选择的字形引擎名（`self` / `legacy`）。
    soft_font_engine: &'static str,
    /// **软渲染路径的分阶段统计收集器**（`Y901_RENDER_STATS` 开启时才有值）。
    ///
    /// 为什么不放在 `D3dBackend` 里：软路径根本没有 `D3dBackend`
    /// （两条路径在同一个 `Window` 里二选一），所以只能由 `Window` 自己持有。
    /// 规则（开关、复用、取走语义、CPU 后端没有的量写 0）都在
    /// `render_stats::Collector`，三个软后端共用一份实现。
    soft_stats: y901_runtime::render_stats::Collector,
    /// 软件 GDI 上屏的有限重试状态。失败帧会保留整窗脏区，按 16/32/64ms
    /// 退避；成功或达到阈值后清零/升级。
    soft_present_retry: SoftPresentRetry,
    /// 仅测试：强制 D3D 局部帧走 `set_dirty_bounds` 的安全 scissor fallback。
    #[cfg(test)]
    force_safe_dirty: bool,
    /// D3D 交换链重建失败的目标尺寸。
    ///
    /// 保留该值后由下一帧再次调用 `try_resize`；在成功前不渲染旧布局，
    /// 避免“逻辑尺寸已变、GPU 仍是旧交换链”的半状态上屏。
    pending_backend_resize: Option<(u32, u32)>,
    viewport: (u32, u32),
    /// 最近一次 `SetCursor` 事件里的鼠标位置；
    /// 事件消费发生在 `wait_events` 内部，所以在这里记一下，
    /// 供 `after_frame` 计算光标形状。
    pending_cursor: Option<y901_ui::Pos>,
    /// 窗口已不可恢复地终止（外部 `WM_QUIT` 或本窗口已销毁）。由 runtime 通过
    /// `WindowBackend::take_forced_close` 取走；不得当作可否决的关闭请求。
    forced_close: bool,
    /// 进全屏前的 `GWL_STYLE`（恢复用）。
    saved_style: isize,
    /// 进全屏前的 `GetWindowRect`（x, y, w, h）；`None` = 退回默认位置。
    saved_rect: Option<(i32, i32, i32, i32)>,
    /// 当前是否全屏（状态机，避免重复切换）。
    fullscreen: bool,
    /// **用户配置的逻辑字号**（未乘 `dpi_scale`）。
    ///
    /// 为何要存：`WM_DPICHANGED` 时需重建引擎，若从当前 `font.size()` 反推，
    /// 会因陷入"已乘过 scale 再乘一次"的双重缩放。
    base_font_size: f32,
    /// 字体族名（重建引擎时需要）。
    font_family: String,
    /// **当前窗口的 DPI 缩放比**（物理 / 逻辑）。
    ///
    /// 为何要存：`set_font` 收**逻辑字号**、内部乘它得物理字号；
    /// 否则“启动时乘、运行期改字号不乘”会让 125% 下的字号突然变小。
    /// 由 `create_inner` 初始化；ShowWindow 后可能校准一次，运行期由
    /// `WM_DPICHANGED` 处理更新。
    dpi_scale: f32,
    /// 当前累积窗口属性；会话更新以增量方式合并到这里。
    window_attributes: WindowAttributes,
    /// 按 `NativePopupStack.layers` 底到顶保存的原生表面表。
    ///
    /// 空表表示当前整栈由主窗口 Overlay 绘制；任何部分失败都会清空整表并
    /// 回退，不允许“半原生半 Overlay”。
    popup_surfaces: NativePopupSurfaceTable,
    /// 每个 id 是否还允许一次“外部销毁后重建”。健康同步一帧后恢复；
    /// 重建后再次丢失则整栈回退，避免外部恶意销毁导致每帧重建。
    native_popup_rebuild_credits: std::collections::HashSet<String>,
    /// 上一帧从栈计划出的原生层 id 列表；用于识别关闭/切换帧，避免 IME
    /// 命中旧表面或让缓存型 Host 复活旧坐标。
    last_requested_native_popup_ids: Vec<String>,
    /// 最近一次实际提交的 IME 目标（HWND + owner-local 坐标），诊断用。
    last_ime_target: Option<(HWND, f32, f32)>,
    /// 最近一次实际提交的 IME 屏幕坐标；客户区坐标相同但窗口移动时仍需重提。
    last_ime_screen_target: Option<(HWND, i32, i32)>,
    /// 实际提交 IME 目标的次数；用于证明过渡/关闭帧没有重放旧坐标。
    ime_target_applications: u64,
    /// 上一帧的框架焦点 id。
    ///
    /// 同一个 HWND 内从 A 输入框切到 B 时，Win32 不会触发 `WM_KILLFOCUS`，
    /// 系统 IME 的自绘候选窗也不会自行关闭。后端靠这份快照识别框架内部焦点
    /// 变化，并显式取消旧组合。
    last_ime_focus: Option<String>,
    /// IME 切焦时曾主动摘除键盘焦点，但恢复尚未成功。
    ///
    /// 只在 `SetFocus(NULL)` 已执行且 `SetFocus(target)` 失败时置位；后续
    /// 事件/帧会继续重试恢复，不能把“当前焦点为空”误判成无需处理。
    ime_focus_restore_pending: bool,
    /// 当前主题副本，供新建原生弹层时的离屏渲染器使用。
    popup_theme: y901_ui::theme::Theme,
    /// 主题模式；`Some(ThemeMode::System)` 时消费系统主题变化并自动跟随。
    ///
    /// 固定主题或未选择模式的窗口保持 `None`，`take_system_theme_update`
    /// 不查询系统，也不产生额外开销。
    theme_mode: Option<y901_ui::theme::ThemeMode>,
    /// 当前**物理字号**字体副本，供新建原生弹层时的离屏渲染器使用。
    popup_font: y901_runtime::FontConfig,
    /// 本帧 Inspector overlay；仅桌面调试构建存在。
    ///
    /// 由 runtime 每帧通过 `WindowBackend::set_inspector_overlay` 更新。窗口只
    /// 保存数据，在主业务树渲染之后、上屏之前交给 `inspector::paint` 绘制。
    #[cfg(feature = "desktop-debug")]
    inspector_overlay: Option<y901_runtime::inspector::InspectorOverlay>,
    /// **UIA 无障碍桥**（feature `a11y`）。
    ///
    /// 必须在 `ShowWindow` **之前**建立（`accesskit_windows` 的硬约束），
    /// 所以它在 `create_inner` 里紧跟建窗之后创建。
    #[cfg(feature = "a11y")]
    a11y: std::cell::RefCell<Option<y901_a11y::platform::windows_uia::WindowsUia>>,
    /// **最近一次推给 UIA 的 id 映射**（feature `a11y`）。
    ///
    /// 动作是**异步**到达的：那一刻的树可能已经变了，而用户操作的永远是
    /// "他看到的那个节点" —— 所以要用最近一次推送时的映射，而不是重新推一遍
    /// 再按遍历序号猜（旧实现的做法，删行后会点到邻居）。
    ///
    /// `NodeId` 本身是 Y901 节点 id 的稳定哈希，跨帧不变；映射表额外负责
    /// "这个 id 现在还在不在树里"，查不到就说明动作指向已删除的节点。
    #[cfg(feature = "a11y")]
    a11y_node_ids: y901_a11y::platform::NodeIdMap,
    /// 窗口标题：作为无障碍树**根节点**的名字（读屏器进入应用时先念它）。
    #[cfg(feature = "a11y")]
    a11y_window_name: String,
}

impl Window {
    /// 创建窗口与渲染后端。
    ///
    /// **`Options.width/height` 是客户区尺寸，单位 DIP（逻辑像素）**：
    /// 实际客户区 = `round(DIP × dpi_scale)`，见 `docs/design/dpi-policy.md`。
    /// 渲染用 `GetClientRect` 得到的物理像素尺寸（高 DPI 下比 DIP 大）。
    pub fn create(options: &Options) -> Result<Self, String> {
        // SAFETY：`create_inner` 的唯一前置条件是“在 GUI 线程、且 `options` 在调用期间有效”，
        // 两者在这里都成立（本函数由调用方在准备窗口的线程上执行，`options` 是借用参数）。
        // 违反后果：跨线程创建会让消息循环绑定到错误的线程，窗口收不到输入事件。
        unsafe { Self::create_inner(options, None) }
    }

    /// 单元测试专用的 forced-soft 构造入口，避免用进程级环境变量污染并行测试。
    #[cfg(test)]
    pub(crate) fn create_forced_soft(options: &Options) -> Result<Self, String> {
        // SAFETY：调用方与 `Window::create` 一样必须在 GUI 线程且借用有效。
        unsafe { Self::create_inner(options, Some(true)) }
    }

    /// # Safety
    ///
    /// 只在 **GUI 线程**调用；`options` 的所有字段在调用期间保持有效（本函数只借用它）。
    /// `CreateWindowExW` 的 `lpParam` 必须指向一个能活到 `WM_NCCREATE` 的 `Box` ——
    /// 回调在 `WM_NCCREATE` 里把它取回并接管所有权；若提前释放，`wndproc` 会读到悬垂指针。
    ///
    /// 违反后果：跨线程创建让消息循环绑定错误线程；`lpParam` 悬垂 → `WM_NCCREATE` 里 use-after-free；
    /// 若中途失败而不 `DestroyWindow`，窗口类句柄泄漏并最终耗尽。
    unsafe fn create_inner(
        options: &Options,
        force_soft_override: Option<bool>,
    ) -> Result<Self, String> {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let initial_attributes = options.window_attributes();
        initial_attributes.validate()?;

        // `Options.width/height` 是**客户区尺寸，单位 DIP**（逻辑像素）。
        //
        // 为什么按 DIP：Windows 应用在 125% 缩放下，窗口与文字一起变大 ——
        // 这正是 `docs/design/dpi-policy.md` 选定的策略（选项 A）。
        // 客户区物理像素 = `round(DIP × dpi_scale)`。
        //
        // 为什么要反算外框：直接把它们传给 CreateWindowExW 时，那是**窗口**尺寸，
        // 客户区要减掉边框与标题栏，而那个差值随 DPI / 主题 / DWM 状态变化——
        // 实测在同一台机器上来回在 378x164 与 382x173 之间摆动，
        // 直接让像素哈希门禁在“重建基线”与“报回归”之间反复横跳。
        // 现在用 AdjustWindowRectExForDpi 反算：**客户区恒为调用者说的大小 × scale**。
        let dpi = GetDpiForSystem();
        let scale = create_time_dpi_scale();
        let initial_resizable = initial_attributes.resizable().unwrap_or(true);
        let style = style_with_resizable(WS_OVERLAPPEDWINDOW, initial_resizable);
        let (initial_width, initial_height) =
            initial_attributes.constrain_size(options.width(), options.height());
        if let Some(size) = initial_attributes.min_size() {
            dip_size_to_px(size, scale)?;
        }
        if let Some(size) = initial_attributes.max_size() {
            dip_size_to_px(size, scale)?;
        }
        let client_w = ((initial_width as f32) * scale).round().max(1.0) as i32;
        let client_h = ((initial_height as f32) * scale).round().max(1.0) as i32;
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi);
        let win_w = (frame.right - frame.left).max(1);
        let win_h = (frame.bottom - frame.top).max(1);

        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err("GetModuleHandleW failed".into());
        }

        let class_name = wide("Y901WindowClass");
        let ready = CLASS_READY.get_or_init(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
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
            let atom = RegisterClassExW(&wc);
            atom != 0
        });
        if !*ready {
            return Err("RegisterClassExW failed".into());
        }

        let title = wide(options.title());
        // SPIKE：`Y901_FULLSCREEN=1` 时用 borderless 样式。
        // 为何用环境变量：不想在 SPIKE 阶段动 `Options` 公开字段（会破十几处构造点）。
        // 正式 API：`options.fullscreen`；环境变量保留作为**测试覆盖**（OR）。
        let fullscreen =
            options.fullscreen_enabled() || std::env::var_os("Y901_FULLSCREEN").is_some();
        // **先创建普通窗口，需要全屏再切换**：
        // 这样 `set_fullscreen(true)` 能保存到**真实的"进全屏前"样式与 rect**。
        // 若直接用 `WS_POPUP` 创建，退出全屏时就只能重建一个几何。
        let start_position = initial_attributes.position();
        let (create_x, create_y) = match start_position {
            Some(position) => startup_position_px(position, scale)?,
            None => (CW_USEDEFAULT, CW_USEDEFAULT),
        };
        let nccreate_depth = PENDING_NCCREATE.with(|stack| stack.borrow().len());
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            create_x,
            create_y,
            win_w,
            win_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        // `WM_NCCREATE` 是同步派发的。若本次创建确实进入过它，栈顶就是本次
        // 窗口；成功/失败都在这里弹出，避免把后续消息循环的建窗记录串在一起。
        let pending_nccreate = PENDING_NCCREATE.with(|stack| {
            let mut stack = stack.borrow_mut();
            if stack.len() > nccreate_depth {
                stack.pop()
            } else {
                None
            }
        });
        if hwnd.is_null() {
            // `CreateWindowExW` 可能在 `WM_NCCREATE` 之后失败；此时没有 HWND
            // 可用于 `DestroyWindow`，只能按 pending 中记录的生命周期身份清理残留表项。
            if let Some((pending_hwnd, lifecycle)) = pending_nccreate {
                cleanup_partial_window(pending_hwnd, &lifecycle);
            }
            return Err("CreateWindowExW failed".into());
        }
        let lifecycle = match pending_nccreate {
            Some((pending_hwnd, lifecycle)) if pending_hwnd == hwnd => lifecycle,
            Some((pending_hwnd, lifecycle)) => {
                // 这是内部不变量破坏。不要对 `hwnd` 调用任何 raw Win32 销毁
                // 函数：它可能已经属于另一个窗口；只能按身份清理本次残留。
                cleanup_partial_window(pending_hwnd, &lifecycle);
                return Err(format!(
                    "CreateWindowExW 返回的 HWND 与 WM_NCCREATE 记录不一致（returned=0x{:X}, pending=0x{:X}, generation={}）；未调用 DestroyWindow，窗口可能仍存活",
                    hwnd as isize, pending_hwnd as isize, lifecycle.generation
                ));
            }
            None => {
                // 没有生命周期身份就不能证明这个 HWND 属于本次创建。
                // 宁可明确报告未回收，也不冒误销毁复用句柄的风险。
                return Err(format!(
                    "CreateWindowExW 成功但缺少 WM_NCCREATE 生命周期记录（hwnd=0x{:X}）；未调用 DestroyWindow，窗口可能仍存活",
                    hwnd as isize
                ));
            }
        };
        // `WM_NCCREATE` 已建好表项；在窗口进入消息循环前把守卫装进去，
        // 保证第一次 `WM_QUERYENDSESSION` 就能看到应用策略。
        //
        // 同时标记 counted：`CreateWindowExW` 已成功返回，从这一刻起
        // `WM_NCDESTROY` 才允许递减计数。这里必须用 WM_NCCREATE 留下的
        // 生命周期身份查表，不能再裸按 HWND 命中复用后的新表项。
        let installed = with_own_shared(hwnd, &lifecycle, false, |shared| {
            shared.session_end_guard = options.session_end_guard_ref().cloned();
            shared.window_attributes = initial_attributes;
            shared.counted = true;
            true
        });
        if !installed {
            // 表项缺失或被另一个生命周期占用时没有安全方式销毁该 HWND。
            // 明确保留“可能仍存活”的事实，绝不伪报回收成功。
            cleanup_partial_window(hwnd, &lifecycle);
            return Err(format!(
                "WindowShared 表项在 CreateWindowExW 成功后缺失或身份不匹配（hwnd=0x{:X}, generation={}）；未调用 DestroyWindow，窗口可能仍存活",
                hwnd as isize, lifecycle.generation
            ));
        }
        // **计数在此 +1**：窗口已真实存在。
        // 后续失败路径在确认表项身份后必须尝试 `DestroyWindow`，让
        // `WM_NCDESTROY` 把计数减回来；若表项已丢失则不得裸调用。
        WINDOW_COUNT.fetch_add(1, Ordering::SeqCst);
        // 本线程最后一个窗口销毁后，下一次建窗视为新消息循环：
        // 清掉线程级 WM_QUIT 记忆，避免上一条消息循环的退出污染新窗口。
        THREAD_WINDOWS.with(|live| {
            if live.get() == 0 {
                // 只重置「已经被消费过」的线程退出记忆；仍然排在 Win32 队列里的
                // WM_QUIT 不能安全摘除，按系统语义继续生效。
                THREAD_QUIT.with(|quit| quit.set(false));
            }
            live.set(live.get() + 1);
        });
        let built = (|| -> Result<Self, String> {
            // 接受 OS 级文件拖放：没这一步 WM_DROPFILES 永远不会来。
            enable_file_drop(hwnd);

            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let _ = GetClientRect(hwnd, &mut rect);
            let mut viewport = (
                (rect.right - rect.left).max(1) as u32,
                (rect.bottom - rect.top).max(1) as u32,
            );

            // `theme_mode(System)` 在启动时也要按当前系统快照解析；显式主题
            // 已由 `resolved_theme` 优先返回，后端不再重复做优先级判断。
            let theme = options
                .resolved_theme(crate::system_theme())
                .unwrap_or(y901_ui::theme::Theme::DARK);
            // **DPI 缩放（唯一注入点）**：`FontConfig.size` 是**逻辑像素**（用户在配置里填 16），
            // 而布局/绘制/字形引擎**全程物理像素**。因此在这里把它乘上设备缩放比。
            //
            // 为何在这里而不是在 `y901-runtime`：`FontConfig` 是平台无关的（X11 也用它），
            // 而 DPI 是 **平台事实**；只有后端知道该用哪个 scale。
            // 而且此时 `hwnd` 已存在（L766 创建），可用**窗口级** DPI。
            //
            // SAFETY：`GetDpiForWindow` 只读查询，参数是刚创建成功的有效 HWND。
            // **测试/诊断覆盖**：`Y901_TEST_DPI_SCALE=1.0` 可强制固定缩放。
            //
            // 为何需要：像素哈希门禁（`font_3c_pixels`）画的是**文字**，
            // 而字号自 `75af5b1` 起乘了 DPI 缩放 → **同一代码在 96/120 DPI 会算出不同哈希**。
            // 门禁应只报"渲染回归"，不应因换显示器而报警。
            let dpi_scale = forced_dpi_scale().unwrap_or_else(|| {
                // SAFETY：`GetDpiForWindow` 只读查询，参数是刚创建成功的有效 HWND。
                scale_from_dpi(unsafe { GetDpiForWindow(hwnd) })
            });
            // **保留逻辑字号与族名**：`WM_DPICHANGED` 重建引擎时要用它们。
            let font_cfg = options.font_ref().cloned().unwrap_or_default();
            let base_font_size = font_cfg.size();
            let font_family = font_cfg.family().to_string();
            let font = {
                // 字体族不变，只把逻辑字号换成物理字号。
                y901_runtime::FontConfig::new(
                    font_cfg.family(),
                    (font_cfg.size() * dpi_scale).max(1.0),
                )
            };

            // 纯 CPU 模式：不创建 D3D11 设备。
            // 为什么用环境变量而不是 `Options` 字段：`Options` 是公开结构体，
            // 加字段会破坏所有现有构造点（测试里有十几处）。
            // `--force-soft` 在 app 层译成这个环境变量。
            let force_soft = force_soft_override
                .unwrap_or_else(|| std::env::var_os("Y901_FORCE_SOFT").is_some());
            let soft_font_engine =
                forced_soft_engine_name(std::env::var("Y901_FONT").ok().as_deref());
            let mut soft = if force_soft {
                Some({
                    let font_context = crate::backend::font::new_font_context()?;
                    let (engine, cell) =
                        build_soft_font_engine(&font_context, font.family(), font.size(), true)?;
                    let mut soft = y901_render::soft::SoftBackend::new_with_font_context(
                        viewport.0,
                        viewport.1,
                        engine,
                        cell,
                        Some(theme),
                        font_context,
                    )
                    .map_err(|e| format!("soft backend init failed: {e}"))?;
                    // 软渲染同样需要真实 DPI（Windows fallback 也会走这里）。
                    soft.set_dpi_scale(dpi_scale);
                    soft
                })
            } else {
                None
            };
            if force_soft {
                eprintln!("[y901] 纯 CPU 渲染后端已启用（Y901_FORCE_SOFT）：不创建 D3D11 设备");
            }
            let mut backend = if force_soft {
                None
            } else {
                Some({
                    let mut d3d = D3dBackend::new(hwnd, viewport.0, viewport.1, theme, &font)
                        .map_err(|e| format!("D3D11 init failed: {e}"))?;
                    // **DPI 注入：**此处有 hwnd，用窗口级 DPI（不是系统 DPI）。
                    d3d.set_dpi_scale(dpi_scale);
                    d3d
                })
            };

            // **UIA 桥必须在 ShowWindow 之前挂上**：窗口已可见时 `SubclassingAdapter::new` 会 panic。
            // 进来就建，避免漏掉"用户开着读屏器启动应用"的场景。
            #[cfg(feature = "a11y")]
            let a11y = Some(y901_a11y::platform::windows_uia::WindowsUia::new(
                // windows-sys 的 HWND 是裸指针；accesskit_windows 用 windows crate 的 newtype。
                y901_a11y::platform::windows_uia::AccessKitHwnd(hwnd),
            ));

            ShowWindow(hwnd, SW_SHOW);

            // ShowWindow 可能把窗口落到非系统 DPI 的显示器：创建时按系统 DPI
            // 反算的外框，到这里客户区就可能不是 `Options` 的 DIP 尺寸。
            // 以窗口真实 DPI 重新反算一次，并让 backend 直接按最终客户区初始化
            // 尺寸（布局尚未开始，不需要 tree）。
            let dpi_after = GetDpiForWindow(hwnd);
            let dpi_for_frame = if dpi_after == 0 {
                GetDpiForSystem()
            } else {
                dpi_after
            };
            let scale_after = forced_dpi_scale().unwrap_or_else(|| scale_from_dpi(dpi_for_frame));
            let desired = client_size_within_attributes(
                client_size_from_dip(options.width(), options.height(), scale_after),
                initial_attributes,
                scale_after,
            )?;
            if let Some(position) = start_position {
                let (final_x, final_y) = startup_position_px(position, scale_after)?;
                // ShowWindow 后窗口已经落到真实显示器；位置必须从原始 DIP 按
                // 最终窗口 DPI 重新应用，不能基于创建期物理坐标做增量偏移。
                let positioned = unsafe {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        final_x,
                        final_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                } != 0;
                if !positioned {
                    return Err(format!(
                        "ShowWindow 后按最终 DPI 设置窗口位置失败（position={}x{} DIP，scale={scale_after}，hwnd=0x{:X}）",
                        position.x(),
                        position.y(),
                        hwnd as isize
                    ));
                }
            }
            let viewport_after = refresh_client_viewport(hwnd, desired, dpi_for_frame)?;
            if viewport_after != viewport {
                if let Some(backend) = backend.as_mut() {
                    unsafe {
                        // SAFETY: 同一 GUI 线程、刚创建且尚无外部引用；尺寸 > 0。
                        backend
                            .try_resize(viewport_after.0, viewport_after.1)
                            .map_err(|err| {
                                format!(
                                    "ShowWindow 后交换链 resize 失败（{}x{}）：{err}",
                                    viewport_after.0, viewport_after.1
                                )
                            })?;
                    }
                }
                if let Some(soft) = soft.as_mut() {
                    soft.resize(viewport_after.0, viewport_after.1);
                }
                viewport = viewport_after;
            }
            // `pump()` 每轮会用 `shared.size` 覆盖 `viewport`；这里同步成最终
            // 客户区，避免首帧又被 ShowWindow 前的旧 WM_SIZE 值打回去。
            with_own_shared(hwnd, &lifecycle, (), |shared| {
                shared.size = viewport;
            });

            let mut win = Self {
                hwnd,
                lifecycle: Arc::clone(&lifecycle),
                backend,
                soft,
                soft_font_engine,
                soft_stats: y901_runtime::render_stats::Collector::new(
                    y901_runtime::render_stats::BackendKind::Soft,
                ),
                soft_present_retry: SoftPresentRetry::default(),
                #[cfg(test)]
                force_safe_dirty: false,
                pending_backend_resize: None,
                viewport,
                pending_cursor: None,
                forced_close: false,
                saved_style: 0,
                saved_rect: None,
                fullscreen: false,
                base_font_size,
                font_family,
                dpi_scale,
                window_attributes: initial_attributes,
                popup_surfaces: NativePopupSurfaceTable::default(),
                native_popup_rebuild_credits: std::collections::HashSet::new(),
                last_requested_native_popup_ids: Vec::new(),
                last_ime_target: None,
                last_ime_screen_target: None,
                ime_target_applications: 0,
                last_ime_focus: None,
                ime_focus_restore_pending: false,
                popup_theme: theme,
                theme_mode: options.theme_mode_ref(),
                popup_font: font.clone(),
                #[cfg(feature = "desktop-debug")]
                inspector_overlay: None,
                #[cfg(feature = "a11y")]
                a11y: std::cell::RefCell::new(a11y),
                #[cfg(feature = "a11y")]
                a11y_node_ids: y901_a11y::platform::NodeIdMap::default(),
                #[cfg(feature = "a11y")]
                a11y_window_name: options.title().to_string(),
            };
            // 此时窗口已以普通样式存在，`set_fullscreen` 能保存到真实原状态。
            if fullscreen {
                win.set_fullscreen(true)?;
            }
            // 字体/后端 scale 在 ShowWindow 前初始化；若真实 DPI 与创建期不同，
            // 用同一条 `apply_dpi` 路径重建。客户区已在上面的 ShowWindow 校准
            // 中按最终 DPI 调整，因此这里只负责字号与图集。
            if (scale_after - win.dpi_scale).abs() > 0.01 {
                // 此时尚未调用过 `tree.layout()`（由调用方在 `create` 之后做），
                // 所以**不需要重排**：起始布局就会用正确的 scale。
                win.apply_dpi(scale_after)?;
            }
            Ok(win)
        })();
        match built {
            Ok(win) => Ok(win),
            Err(build_err) => {
                // 窗口已建但构造失败 → 主动销毁（否则不仅计数泄漏，屏幕上还会
                // 残留一个无人管的空窗口）。若 `Window` 已临时构造后 Drop，
                // 这里会因为生命周期已收口而成为幂等空操作。
                if lifecycle.destroyed.load(Ordering::SeqCst) {
                    return Err(build_err);
                }
                if !with_own_shared(hwnd, &lifecycle, false, |_| true) {
                    // 表项已丢失或已被新窗口复用；没有身份依据，不能对
                    // 当前 HWND 调用 `DestroyWindow`。只收口旧生命周期，
                    // 并把“可能仍存活”明确写进错误。
                    cleanup_partial_window(hwnd, &lifecycle);
                    return Err(format!(
                        "{build_err}；构造失败清理时找不到属于本窗口的表项（hwnd=0x{:X}, generation={}），未调用 DestroyWindow，窗口可能仍存活",
                        hwnd as isize, lifecycle.generation
                    ));
                }
                match destroy_window_hwnd(hwnd, &lifecycle, "Window::create 构造失败清理") {
                    Ok(DestroyHwndOutcome::Destroyed) => Err(build_err),
                    Ok(DestroyHwndOutcome::NotOwned) => Err(format!(
                        "{build_err}；构造失败清理时 HWND 身份已失效（hwnd=0x{:X}, generation={}），未调用 DestroyWindow，窗口可能仍存活",
                        hwnd as isize, lifecycle.generation
                    )),
                    Err(cleanup_err) => {
                        eprintln!(
                            "[y901] Window::create 构造失败后的清理也失败：{cleanup_err}"
                        );
                        Err(format!("{build_err}；清理窗口失败：{cleanup_err}"))
                    }
                }
            }
        }
    }

    /// 把当前客户区尺寸夹到累积属性约束内。
    ///
    /// 返回 `true` 表示发出了尺寸调整；实际 `viewport` 更新仍由下一轮
    /// `WM_SIZE` 驱动，确保所有后端走同一条重排路径。
    fn enforce_window_size_constraints_for(
        &self,
        attributes: WindowAttributes,
    ) -> Result<bool, String> {
        self.enforce_window_size_constraints_inner(attributes, !self.fullscreen)
    }

    /// 退出全屏事务中的尺寸约束：此时逻辑状态仍为 fullscreen=true，
    /// 但窗口样式已经恢复成普通窗口，必须按 windowed 规则检查。
    fn enforce_window_size_constraints_after_fullscreen_exit(&self) -> Result<bool, String> {
        self.enforce_window_size_constraints_inner(self.window_attributes, true)
    }

    fn enforce_window_size_constraints_inner(
        &self,
        attributes: WindowAttributes,
        windowed: bool,
    ) -> Result<bool, String> {
        if !windowed {
            return Ok(false);
        }
        if attributes.min_size().is_none() && attributes.max_size().is_none() {
            return Ok(false);
        }

        let min = attributes
            .min_size()
            .map(|size| dip_size_to_px(size, self.dpi_scale))
            .transpose()?;
        let max = attributes
            .max_size()
            .map(|size| dip_size_to_px(size, self.dpi_scale))
            .transpose()?;

        let mut client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY：只读当前本线程窗口客户区。
        if unsafe { GetClientRect(self.hwnd, &mut client) } == 0 {
            return Err(format!(
                "读取窗口客户区失败（hwnd=0x{:X}）",
                self.hwnd as isize
            ));
        }
        let current_w = (client.right - client.left).max(1) as u32;
        let current_h = (client.bottom - client.top).max(1) as u32;
        let mut target_w = current_w;
        let mut target_h = current_h;
        if let Some((w, h)) = min {
            target_w = target_w.max(w);
            target_h = target_h.max(h);
        }
        if let Some((w, h)) = max {
            target_w = target_w.min(w);
            target_h = target_h.min(h);
        }
        target_w = target_w.max(1);
        target_h = target_h.max(1);
        if (target_w, target_h) == (current_w, current_h) {
            return Ok(false);
        }

        let style = window_style(self.hwnd);
        let dpi = (self.dpi_scale * 96.0).round().max(1.0) as u32;
        let (outer_w, outer_h) = outer_size_for_client_style(target_w, target_h, dpi, style);
        // SAFETY：只改外框尺寸，保持位置与 z-order；不抢焦点。
        let changed = unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                0,
                0,
                outer_w,
                outer_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        } != 0;
        if !changed {
            return Err(format!(
                "应用窗口尺寸约束失败（hwnd=0x{:X}）",
                self.hwnd as isize
            ));
        }
        // 注入点放在真实 SetWindowPos 及其返回值检查之后：删掉上面的
        // `if !changed` 检查时，这个失败测试仍会走到真实调用并暴露问题。
        #[cfg(test)]
        if take_test_failure(&TEST_FAIL_NEXT_SIZE_HWNDS, self.hwnd) {
            return Err("注入的下一次窗口尺寸更新失败".to_string());
        }
        let mut actual = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SetWindowPos 返回成功不等于客户区真的落在新约束内：如果
        // WM_GETMINMAXINFO 仍看到旧缓存，系统会静默夹回旧边界。
        if unsafe { GetClientRect(self.hwnd, &mut actual) } == 0 {
            return Err(format!(
                "应用窗口尺寸约束后读取客户区失败（hwnd=0x{:X}）",
                self.hwnd as isize
            ));
        }
        let actual_w = (actual.right - actual.left).max(1) as u32;
        let actual_h = (actual.bottom - actual.top).max(1) as u32;
        let violates_min = min.is_some_and(|(w, h)| actual_w < w || actual_h < h);
        let violates_max = max.is_some_and(|(w, h)| actual_w > w || actual_h > h);
        if violates_min || violates_max {
            return Err(format!(
                "应用窗口尺寸约束后客户区仍越界（target={}x{}，actual={}x{}，min={:?}，max={:?}，hwnd=0x{:X}）",
                target_w,
                target_h,
                actual_w,
                actual_h,
                min,
                max,
                self.hwnd as isize
            ));
        }
        Ok(true)
    }

    fn apply_window_attributes_impl(&mut self, update: WindowAttributes) -> Result<(), String> {
        self.require_live_own("更新窗口属性")?;
        update.validate()?;
        let merged = self.window_attributes.merged(update);
        merged.validate()?;

        // 先完成所有可能失败的 DIP→物理换算，避免样式已改、坐标却非法。
        if let Some(position) = merged.position() {
            dip_coord_to_px(position.x(), self.dpi_scale)?;
            dip_coord_to_px(position.y(), self.dpi_scale)?;
        }
        if let Some(size) = merged.min_size() {
            dip_size_to_px(size, self.dpi_scale)?;
        }
        if let Some(size) = merged.max_size() {
            dip_size_to_px(size, self.dpi_scale)?;
        }

        let original_style = window_style(self.hwnd);
        if original_style == 0 {
            return Err(format!(
                "读取窗口样式失败（hwnd=0x{:X}）",
                self.hwnd as isize
            ));
        }
        let original_saved_style = self.saved_style;
        let mut original_rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(self.hwnd, &mut original_rect) } == 0 {
            return Err(format!(
                "读取窗口矩形失败（hwnd=0x{:X}）",
                self.hwnd as isize
            ));
        }
        let original_rect = (
            original_rect.left,
            original_rect.top,
            original_rect.right - original_rect.left,
            original_rect.bottom - original_rect.top,
        );
        let was_zoomed = unsafe { IsZoomed(self.hwnd) } != 0;
        // WM_GETMINMAXINFO 可能由下面的 SetWindowLongPtrW/SetWindowPos 同步派发。
        // 必须先把本次 merged 约束事务性发布到共享表，否则尺寸夹取会读到旧
        // min/max；失败时在回滚平台之前恢复旧缓存。
        let Some(original_shared_attributes) = self.with_live_shared(None, |shared| {
            Some(std::mem::replace(&mut shared.window_attributes, merged))
        }) else {
            return Err(format!(
                "发布窗口属性前窗口生命周期身份已失效（hwnd=0x{:X}, generation={}）",
                self.hwnd as isize, self.lifecycle.generation
            ));
        };
        let mut style_changed = false;
        let mut resized = false;
        let platform_result =
            self.apply_window_attributes_platform(update, merged, &mut style_changed, &mut resized);
        if let Err(error) = platform_result {
            let mut rollback_errors = Vec::new();
            if !self.with_live_shared(false, |shared| {
                shared.window_attributes = original_shared_attributes;
                true
            }) {
                rollback_errors.push(format!(
                    "恢复共享窗口属性缓存失败（hwnd=0x{:X}）",
                    self.hwnd as isize
                ));
            }
            rollback_errors.extend(self.rollback_window_attributes_platform(
                original_style,
                original_saved_style,
                original_rect,
                was_zoomed,
            ));
            if rollback_errors.is_empty() {
                return Err(format!("{error}；已回滚窗口属性"));
            }
            return Err(format!(
                "{error}；回滚窗口属性时仍有错误：{}",
                rollback_errors.join("；")
            ));
        }

        self.window_attributes = merged;
        if style_changed || resized {
            request_full_redraw(self.hwnd);
        }
        self.require_live_own("更新窗口属性")?;
        Ok(())
    }

    fn apply_window_attributes_platform(
        &mut self,
        update: WindowAttributes,
        merged: WindowAttributes,
        style_changed: &mut bool,
        resized: &mut bool,
    ) -> Result<(), String> {
        if let Some(resizable) = update.resizable() {
            if self.fullscreen {
                self.saved_style = style_with_resizable(
                    if self.saved_style != 0 {
                        self.saved_style as u32
                    } else {
                        WS_OVERLAPPEDWINDOW
                    },
                    resizable,
                ) as isize;
            } else {
                if !resizable && unsafe { IsZoomed(self.hwnd) } != 0 {
                    unsafe {
                        ShowWindow(self.hwnd, SW_RESTORE);
                    }
                }
                let current_style = window_style(self.hwnd);
                let next_style = style_with_resizable(current_style, resizable);
                if next_style != current_style {
                    // SAFETY：同一 GUI 线程、本对象拥有的 HWND；仅改样式位。
                    let previous =
                        unsafe { SetWindowLongPtrW(self.hwnd, GWL_STYLE, next_style as isize) };
                    if previous == 0 {
                        return Err(format!(
                            "设置窗口样式失败（hwnd=0x{:X}）",
                            self.hwnd as isize
                        ));
                    }
                    *style_changed = true;
                    // SAFETY：同一 GUI 线程、本对象拥有的 HWND；只重算非客户区。
                    let changed = unsafe {
                        SetWindowPos(
                            self.hwnd,
                            std::ptr::null_mut(),
                            0,
                            0,
                            0,
                            0,
                            SWP_FRAMECHANGED
                                | SWP_NOMOVE
                                | SWP_NOSIZE
                                | SWP_NOZORDER
                                | SWP_NOACTIVATE,
                        )
                    } != 0;
                    if !changed {
                        return Err(format!(
                            "刷新窗口边框失败（hwnd=0x{:X}）",
                            self.hwnd as isize
                        ));
                    }
                }
            }
        }

        if update.position().is_some() {
            if let Some(position) = merged.position() {
                let x = dip_coord_to_px(position.x(), self.dpi_scale)?;
                let y = dip_coord_to_px(position.y(), self.dpi_scale)?;
                // SAFETY：只移动外框，保持尺寸、z-order 与焦点。
                let moved = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        std::ptr::null_mut(),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                } != 0;
                if !moved {
                    return Err(format!(
                        "设置窗口位置失败（hwnd=0x{:X}）",
                        self.hwnd as isize
                    ));
                }
                // 注入点放在真实 SetWindowPos 及返回值检查之后（见尺寸约束的说明）。
                #[cfg(test)]
                if take_test_failure(&TEST_FAIL_NEXT_POSITION_HWNDS, self.hwnd) {
                    return Err("注入的下一次窗口位置更新失败".to_string());
                }
            }
        }

        *resized = self.enforce_window_size_constraints_for(merged)?;
        Ok(())
    }

    fn rollback_window_attributes_platform(
        &mut self,
        original_style: u32,
        original_saved_style: isize,
        original_rect: (i32, i32, i32, i32),
        was_zoomed: bool,
    ) -> Vec<String> {
        self.saved_style = original_saved_style;
        let mut errors = Vec::new();
        if window_style(self.hwnd) != original_style {
            let previous =
                unsafe { SetWindowLongPtrW(self.hwnd, GWL_STYLE, original_style as isize) };
            if previous == 0 {
                errors.push(format!(
                    "恢复窗口样式失败（hwnd=0x{:X}）",
                    self.hwnd as isize
                ));
            }
            let changed = unsafe {
                SetWindowPos(
                    self.hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            } != 0;
            if !changed {
                errors.push(format!(
                    "恢复窗口边框失败（hwnd=0x{:X}）",
                    self.hwnd as isize
                ));
            }
        }
        let changed = unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                original_rect.0,
                original_rect.1,
                original_rect.2,
                original_rect.3,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        } != 0;
        if !changed {
            errors.push(format!(
                "恢复窗口矩形失败（hwnd=0x{:X}）",
                self.hwnd as isize
            ));
        }
        if was_zoomed && unsafe { IsZoomed(self.hwnd) } == 0 {
            unsafe {
                ShowWindow(self.hwnd, SW_MAXIMIZE);
            }
        }
        errors
    }

    /// 运行时切换 borderless fullscreen。
    ///
    /// 进全屏：保存 `GWL_STYLE` 与 `GetWindowRect`，改为 `WS_POPUP | WS_VISIBLE`，
    /// 再 `SetWindowPos(.., SWP_FRAMECHANGED)`。
    /// 退全屏：恢复样式与 rect。
    ///
    /// **`SWP_FRAMECHANGED` 必须有**：否则系统不重算非客户区，
    /// 标题栏与关闭按钮不会出现。
    ///
    /// # Safety
    ///
    /// 只在 GUI 线程调用，且 `hwnd` 在调用期间有效（与 `Window` 同生命周期）。
    fn set_fullscreen(&mut self, on: bool) -> Result<(), String> {
        self.require_live_own("切换全屏")?;
        if self.fullscreen == on {
            return Ok(()); // 状态机：不重复切换
        }
        let mut constraints_resized = false;
        if on {
            // 只读当前样式，不再先写一份默认样式：非可缩放窗口也必须在
            // 进全屏前保存它真实的 `WS_THICKFRAME` / `WS_MAXIMIZEBOX` 状态。
            unsafe {
                SetLastError(0);
            }
            let original_style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) };
            if original_style == 0 {
                let error = unsafe { GetLastError() };
                if error != 0 {
                    return Err(format!(
                        "进入全屏前读取窗口样式失败（hwnd=0x{:X}, GetLastError={error}）",
                        self.hwnd as isize
                    ));
                }
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(self.hwnd, &mut rect) } == 0 {
                return Err(format!(
                    "进入全屏前读取窗口矩形失败（hwnd=0x{:X}）",
                    self.hwnd as isize
                ));
            }
            let original_rect = (
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            );
            let switched = (|| -> Result<(), String> {
                replace_window_style_checked(self.hwnd, (WS_POPUP | WS_VISIBLE) as isize)?;
                refresh_window_frame_checked(self.hwnd)?;
                let mon = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
                if mon.is_null() {
                    return Err(format!(
                        "MonitorFromWindow 返回空句柄（hwnd=0x{:X}）",
                        self.hwnd as isize
                    ));
                }
                let mut monitor = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    rcMonitor: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    rcWork: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    dwFlags: 0,
                };
                if unsafe { GetMonitorInfoW(mon, &mut monitor) } == 0 {
                    return Err(format!(
                        "GetMonitorInfoW 失败（hwnd=0x{:X}）",
                        self.hwnd as isize
                    ));
                }
                // 注入点放在真实 MonitorFromWindow/GetMonitorInfoW 返回检查之后：
                // 删掉平台调用或返回值检查时，测试不会在调用前短路而掩盖问题。
                #[cfg(test)]
                if fullscreen_failure_injected(self.hwnd, FULLSCREEN_FAIL_MONITOR) {
                    return Err(format!(
                        "注入的全屏显示器查询失败（hwnd=0x{:X}）",
                        self.hwnd as isize
                    ));
                }
                let target = monitor.rcMonitor;
                move_window_checked(
                    self.hwnd,
                    target.left,
                    target.top,
                    target.right - target.left,
                    target.bottom - target.top,
                )
            })();
            if let Err(error) = switched {
                let rollback = restore_window_snapshot(self.hwnd, original_style, original_rect);
                return Err(if rollback.is_empty() {
                    format!("进入全屏失败：{error}；已恢复原窗口状态")
                } else {
                    format!(
                        "进入全屏失败：{error}；恢复原窗口状态也失败：{}",
                        rollback.join("；")
                    )
                });
            }
            self.saved_style = original_style;
            self.saved_rect = Some(original_rect);
        } else {
            // 退出失败时必须尽量回到切换前的全屏快照；状态只在全部成功后才翻转。
            unsafe {
                SetLastError(0);
            }
            let fullscreen_style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) };
            if fullscreen_style == 0 {
                let error = unsafe { GetLastError() };
                if error != 0 {
                    return Err(format!(
                        "退出全屏前读取窗口样式失败（hwnd=0x{:X}, GetLastError={error}）",
                        self.hwnd as isize
                    ));
                }
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(self.hwnd, &mut rect) } == 0 {
                return Err(format!(
                    "退出全屏前读取窗口矩形失败（hwnd=0x{:X}）",
                    self.hwnd as isize
                ));
            }
            let fullscreen_rect = (
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            );
            let style = if self.saved_style != 0 {
                self.saved_style
            } else {
                WS_OVERLAPPEDWINDOW as isize
            };
            let target_rect = self.saved_rect.unwrap_or_else(|| {
                // **不能用 `CW_USEDEFAULT`**：它只对 `CreateWindowExW` 有效，
                // 传给 `MoveWindow` 会得到巨大负坐标（实测窗口变成 -127x0）。
                let (w, h) = self.viewport;
                (100, 100, w.max(1) as i32, h.max(1) as i32)
            });
            let switched = (|| -> Result<bool, String> {
                replace_window_style_checked(self.hwnd, style)?;
                refresh_window_frame_checked(self.hwnd)?;
                move_window_checked(
                    self.hwnd,
                    target_rect.0,
                    target_rect.1,
                    target_rect.2,
                    target_rect.3,
                )?;
                // 约束应用属于退出全屏事务的一部分：失败时回到全屏快照，
                // 不得先提交 fullscreen=false 留下不可重试的半状态。
                self.enforce_window_size_constraints_after_fullscreen_exit()
            })();
            match switched {
                Ok(resized) => constraints_resized = resized,
                Err(error) => {
                    let rollback =
                        restore_window_snapshot(self.hwnd, fullscreen_style, fullscreen_rect);
                    return Err(if rollback.is_empty() {
                        format!("退出全屏失败：{error}；已恢复全屏状态")
                    } else {
                        format!(
                            "退出全屏失败：{error}；恢复全屏状态也失败：{}",
                            rollback.join("；")
                        )
                    });
                }
            }
        }
        self.fullscreen = on;
        self.with_live_shared((), |shared| shared.fullscreen = on);
        if constraints_resized {
            request_full_redraw(self.hwnd);
        }
        Ok(())
    }

    /// 运行时切换主题（转发到后端）。
    ///
    /// 返回：`Ok(())` 已切换；`Err` 表示后端尚未就绪。
    /// 副作用：主题字段更新。**全量重绘需要调用方做**
    /// （`UiTree::invalidate_all`）——窗口不认识 UI 树。
    pub fn set_theme(&mut self, theme: y901_ui::theme::Theme) -> Result<(), String> {
        let result = if let Some(soft) = self.soft.as_mut() {
            soft.set_theme(theme)
        } else {
            match self.backend.as_mut() {
                Some(b) => b.set_theme(theme),
                None => Err("渲染后端尚未就绪".to_string()),
            }
        };
        if result.is_ok() {
            self.popup_theme = theme;
            self.discard_native_popup_surfaces();
        }
        result
    }

    /// 运行时切换字体（转发到后端）。
    ///
    /// 返回：`Ok(())` 已切换；`Err` = 后端未就绪或字体加载失败（此时旧字体保持不变）。
    /// 副作用：图集将在下一帧整张重传；**重排需要调用方做**
    /// （cell 尺寸变了 → `mark_layout_dirty` + 重新 `layout`）。
    /// **`font.size()` 是逻辑字号**；本函数内部乘 `dpi_scale` 得物理字号后再交给后端。
    ///
    /// 为何放在这里而不是调用方：这是**唯一的字体切换入口**，
    /// 放在这里才能保证“所有路径都乘一次、且只乘一次”。
    pub fn set_font(&mut self, font: &y901_runtime::FontConfig) -> Result<(), String> {
        self.set_font_impl(font, true)
    }

    /// DPI/scale 变化触发的字体重建：不递增字体上下文 revision。
    fn set_font_for_scale(&mut self, font: &y901_runtime::FontConfig) -> Result<(), String> {
        self.set_font_impl(font, false)
    }

    fn set_font_impl(
        &mut self,
        font: &y901_runtime::FontConfig,
        context_changed: bool,
    ) -> Result<(), String> {
        #[cfg(test)]
        if take_test_failure(&TEST_FAIL_NEXT_SET_FONT_HWNDS, self.hwnd) {
            return Err("注入的下一次 set_font 失败".to_string());
        }
        let physical = y901_runtime::FontConfig::new(
            font.family(),
            physical_font_size(font.size(), self.dpi_scale),
        );
        let result = match self.backend.as_mut() {
            Some(b) => {
                if context_changed {
                    b.set_font(&physical)
                } else {
                    b.set_font_for_scale(&physical)
                }
            }
            // **软后端（`Y901_FORCE_SOFT=1`）也必须走这条路径**：两个后端互斥，
            // 旧实现只处理 `backend`，导致纯 CPU 模式下任何 `set_font`（含 DPI 校准）
            // 都直接返回 `Err("渲染后端尚未就绪")`，DPI 变化后字号不再更新。
            None => match self.soft.as_mut() {
                Some(soft) => {
                    let revision_before = soft.font_context().revision();
                    let (engine, cell) = build_soft_font_engine(
                        soft.font_context(),
                        physical.family(),
                        physical.size(),
                        context_changed,
                    )?;
                    let catalog_changed = soft.font_context().revision() != revision_before;
                    if context_changed && !catalog_changed {
                        soft.set_font(engine, cell);
                    } else {
                        soft.set_font_for_scale(engine, cell);
                    }
                    Ok(())
                }
                None => Err("渲染后端尚未就绪".to_string()),
            },
        };
        if result.is_ok() {
            self.popup_font = physical;
            self.discard_native_popup_surfaces();
        }
        result
    }

    /// D3D11 直通路径是否真正启用了 shaped 文本。
    ///
    /// 纯 CPU 后端或显式 `Y901_FONT=legacy` 时返回 `false`；测试/诊断可据此区分
    /// “像素看似正确”与“实际走了 shaping”。
    #[cfg(feature = "shaping")]
    pub fn shaping_active(&self) -> bool {
        self.backend
            .as_ref()
            .is_some_and(crate::backend::D3dBackend::shaping_active)
    }

    /// 当前 D3D11 shaped 路径的引擎名；纯 CPU 后端返回 `"soft"`。
    #[cfg(feature = "shaping")]
    pub fn shaping_engine_name(&self) -> &'static str {
        self.backend
            .as_ref()
            .map_or("soft", crate::backend::D3dBackend::shaping_engine_name)
    }

    /// 当前窗口实际使用的字形引擎；forced-soft 启动测试据此避免像素自证。
    #[doc(hidden)]
    pub fn active_font_engine_name(&self) -> &'static str {
        if self.soft.is_some() {
            self.soft_font_engine
        } else {
            "d3d"
        }
    }

    /// **应用一个新的 DPI 缩放比**：重建字体引擎 + 同步两个后端的 scale。
    ///
    /// 返回：`Ok(())` = 字体与两个后端的 scale 均已提交；`Err` = 字体重建失败，
    /// `dpi_scale` 与后端 scale 都已回滚到调用前的值，旧引擎仍可用。
    /// 副作用：图集将在下一帧整张重传；**重排由调用方做**（需 `tree`）。
    fn apply_dpi(&mut self, scale: f32) -> Result<(), String> {
        let previous = self.dpi_scale;
        self.dpi_scale = scale;
        // `set_font` 收**逻辑字号**并内部乘 `dpi_scale`。
        let font = y901_runtime::FontConfig::new(self.font_family.clone(), self.base_font_size);
        if let Err(err) = self.set_font_for_scale(&font) {
            self.dpi_scale = previous;
            self.sync_backend_dpi_scale(previous);
            return Err(format!(
                "DPI 字体切换失败，已回滚到 scale={previous}: {err}"
            ));
        }
        self.sync_backend_dpi_scale(scale);
        Ok(())
    }

    /// 消费 `WM_DPICHANGED` 留下的 DPI；失败时把值放回 pending 并请求下一帧重试。
    fn consume_pending_dpi(&mut self, tree: &mut UiTree) -> Result<(), String> {
        let Some(dpi) = self.with_live_shared(None, |shared| shared.pending_dpi.take()) else {
            return Ok(());
        };
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        match self.apply_dpi(scale) {
            Ok(()) => {
                // 字体/后端已按新 scale 提交，此时才对外声明缩放变化；
                // 失败回滚路径不能上报，否则应用会按错误的 DPI 缓存布局。
                push(
                    self.hwnd,
                    RawEvent::Window {
                        event: WindowEvent::ScaleChanged(scale),
                    },
                );
                // 重建后字形图集为空 → 必须整窗重排 + 重绘。
                self.resize(tree);
                tree.invalidate_all();
                Ok(())
            }
            Err(err) => {
                // 同一时刻最多只有一个 GUI 线程；若期间出现了更新的 DPI，不能
                // 用旧值覆盖它。否则恢复本次值，确保下一次 after_frame 会重试。
                let retained = self.with_live_shared(None, |shared| {
                    if shared.pending_dpi.is_none() {
                        shared.pending_dpi = Some(dpi);
                    }
                    shared.pending_dpi
                });
                tree.invalidate_all();
                crate::window::request_full_redraw(self.hwnd);
                Err(format!(
                    "{err}；已保留 pending DPI {:?} 并请求下一帧重试",
                    retained
                ))
            }
        }
    }

    fn consume_pending_font_change(
        &mut self,
        tree: &mut UiTree,
        now: Instant,
    ) -> Result<bool, String> {
        let Some(attempted_generation) =
            self.with_live_shared(None, |shared| shared.font_refresh.due_generation(now))
        else {
            return Ok(false);
        };
        let font = y901_runtime::FontConfig::new(self.font_family.clone(), self.base_font_size);
        match self.set_font(&font) {
            Ok(()) => {
                let completed = self.with_live_shared(false, |shared| {
                    shared.font_refresh.finish_success(attempted_generation)
                });
                self.resize(tree);
                tree.invalidate_all();
                Ok(completed)
            }
            Err(error) => {
                let retry_scheduled = self.with_live_shared(false, |shared| {
                    shared
                        .font_refresh
                        .finish_failure(attempted_generation, now)
                });
                tree.invalidate_all();
                request_full_redraw(self.hwnd);
                if retry_scheduled {
                    Err(format!("字体热刷新失败，已保留旧字体并安排重试：{error}"))
                } else {
                    Err(format!("字体热刷新失败，已达重试上限并保留旧字体：{error}"))
                }
            }
        }
    }

    /// 把窗口级 DPI scale 同步到当前实际使用的渲染后端。
    ///
    /// 两个 setter 当前都不可失败；`apply_dpi` 在字体提交成功后才调用它，
    /// 失败回滚时则用它把可能先行写入的后端 scale 拉回旧值。
    fn sync_backend_dpi_scale(&mut self, scale: f32) {
        if let Some(b) = self.backend.as_mut() {
            b.set_dpi_scale(scale);
        }
        if let Some(soft) = self.soft.as_mut() {
            soft.set_dpi_scale(scale);
        }
    }

    /// 原始 `HWND`。
    ///
    /// **业务/组件不要用它**——请用 [`Window::handle`] 拿平台无关句柄。
    /// 保留公开仅为同仓库的集成测试（热重建纯 CPU 后端时需要真实 hwnd）。
    #[doc(hidden)]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 只访问「本对象自己的」共享状态；HWND 被系统复用后不会读到新窗口。
    fn with_live_shared<R>(&self, default: R, f: impl FnOnce(&mut WindowShared) -> R) -> R {
        with_own_shared(self.hwnd, &self.lifecycle, default, f)
    }

    /// 本对象是否仍然拥有一个存活的原生窗口。
    ///
    /// destroyed 标志只能证明“本对象曾经收口”；表项身份还必须匹配，才能
    /// 排除 HWND 已被系统复用给另一个窗口的情况。
    fn is_live_own(&self) -> bool {
        !self.lifecycle.destroyed.load(Ordering::SeqCst)
            && with_own_shared(self.hwnd, &self.lifecycle, false, |_| true)
    }

    /// close 之后仍会触碰 HWND 的可诊断入口必须经过此守卫。
    fn require_live_own(&self, action: &str) -> Result<(), String> {
        if self.lifecycle.destroyed.load(Ordering::SeqCst) {
            return Err(format!("窗口已销毁，无法{action}"));
        }
        if !with_own_shared(self.hwnd, &self.lifecycle, false, |_| true) {
            return Err(format!(
                "窗口生命周期身份已失效，无法{action}（hwnd=0x{:X}, generation={}）",
                self.hwnd as isize, self.lifecycle.generation
            ));
        }
        Ok(())
    }

    /// 当前原生弹层表面的 HWND（集成测试/诊断用）。
    ///
    /// 多表面阶段返回栈顶表面的 HWND；需要完整栈时用
    /// [`Window::native_popup_surfaces_for_test`]。
    #[doc(hidden)]
    pub fn native_popup_hwnd_for_test(&self) -> Option<HWND> {
        self.popup_surfaces.top().map(|entry| entry.hwnd())
    }

    /// 当前原生弹层表面承载的浮层 id（集成测试/诊断用）。
    #[doc(hidden)]
    pub fn native_popup_surface_id_for_test(&self) -> Option<&str> {
        self.popup_surfaces.top().map(|entry| entry.id())
    }

    /// 当前原生弹层表面的唯一 token（集成测试/诊断用）。
    #[doc(hidden)]
    pub fn native_popup_token_for_test(&self) -> Option<u64> {
        self.popup_surfaces.top().map(|entry| entry.token())
    }

    /// 最近一次成功应用的栈 generation（集成测试/诊断用）。
    #[doc(hidden)]
    pub fn native_popup_applied_generation_for_test(&self) -> Option<u64> {
        self.popup_surfaces.top().map(|entry| entry.generation)
    }

    /// 当前原生弹层是否已成功获得 OS 键盘焦点（集成测试/诊断用）。
    #[doc(hidden)]
    pub fn native_popup_keyboard_focused_for_test(&self) -> Option<bool> {
        self.popup_surfaces
            .top()
            .map(|entry| entry.keyboard_focused())
    }

    /// 指定原生弹层当前采用的 DPI 缩放比（集成测试/诊断用）。
    #[doc(hidden)]
    pub fn popup_dpi_scale_for_test(&self, hwnd: HWND) -> Option<f32> {
        self.popup_surfaces
            .entries
            .iter()
            .find(|entry| entry.hwnd() == hwnd)
            .map(|entry| entry.surface.dpi_scale_for_test())
    }

    /// 当前 IME 来源、epoch、是否组字中，以及组合串（集成测试/诊断用）。
    #[doc(hidden)]
    pub fn ime_state_for_test(&self) -> Option<(HWND, u64, bool, String)> {
        self.with_live_shared(None, |shared| {
            shared.ime.source_hwnd().map(|source| {
                (
                    source,
                    shared.ime.epoch(),
                    shared.ime.active,
                    shared.ime.composing_text(),
                )
            })
        })
    }

    /// 当前整张原生表面表，底到顶。
    ///
    /// 元组：`(id, HWND, token, applied generation, keyboard focused, pointer grabbed)`。
    #[doc(hidden)]
    pub fn native_popup_surfaces_for_test(&self) -> Vec<(String, HWND, u64, u64, bool, bool)> {
        self.popup_surfaces
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.id().to_string(),
                    entry.hwnd(),
                    entry.token(),
                    entry.generation,
                    entry.keyboard_focused(),
                    entry.pointer_grabbed(),
                )
            })
            .collect()
    }

    /// 指定原生弹层是否拥有可用的独立 UIA 根。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_active_for_test(&self, id: &str) -> Option<bool> {
        self.popup_surfaces
            .get(id)
            .map(|entry| entry.surface.a11y_active())
    }

    /// 指定原生弹层最近一次推送的树里是否有某个 Y901 节点。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_has_node_for_test(&self, popup_id: &str, y901_id: &str) -> bool {
        self.popup_surfaces
            .get(popup_id)
            .is_some_and(|entry| entry.surface.a11y_has_node(y901_id))
    }

    /// 指定原生弹层独立 UIA 根的最近一次名称。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_root_label_for_test(&self, popup_id: &str) -> Option<String> {
        self.popup_surfaces
            .get(popup_id)
            .and_then(|entry| entry.surface.a11y_root_label_for_test())
            .map(str::to_string)
    }

    /// 指定原生弹层的 UIA 挂载诊断（成功时为 `None`）。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_diagnostic_for_test(&self, popup_id: &str) -> Option<String> {
        self.popup_surfaces
            .get(popup_id)
            .and_then(|entry| entry.surface.a11y_diagnostic_for_test())
            .map(str::to_string)
    }

    /// 主窗口最近一次独立 UIA 树里是否仍有某个 Y901 节点。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn main_a11y_has_node_for_test(&self, y901_id: &str) -> bool {
        self.a11y_node_ids.accesskit_of(y901_id).is_some()
    }

    /// 用指定弹层最近一次 NodeIdMap 模拟一次 AccessKit Click。
    ///
    /// 只走生产回派函数，用于验证“AccessKit id → Y901 id → 同一 UiTree”的
    /// 映射链，不复制动作路由逻辑。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_click_for_test(
        &self,
        tree: &mut UiTree,
        popup_id: &str,
        y901_id: &str,
    ) -> Result<bool, String> {
        let entry = self
            .popup_surfaces
            .get(popup_id)
            .ok_or_else(|| format!("找不到原生弹层 {popup_id:?}"))?;
        let map = entry
            .surface
            .a11y_node_ids()
            .ok_or_else(|| format!("原生弹层 {popup_id:?} 没有 UIA 根"))?;
        let target_node = map
            .accesskit_of(y901_id)
            .ok_or_else(|| format!("UIA 树中找不到 Y901 节点 {y901_id:?}"))?;
        let request = y901_a11y::accesskit::ActionRequest {
            action: y901_a11y::accesskit::Action::Click,
            target_tree: y901_a11y::accesskit::TreeId::ROOT,
            target_node,
            data: None,
        };
        Ok(matches!(
            y901_a11y::dispatch_action_request(tree, map, &request),
            y901_a11y::A11yActionOutcome::Applied
        ))
    }

    /// 最近一次实际提交的 IME 目标：`(HWND, owner-local x, owner-local y)`。
    #[doc(hidden)]
    pub fn native_popup_last_ime_target_for_test(&self) -> Option<(HWND, f32, f32)> {
        self.last_ime_target
    }

    /// 实际提交 IME 目标的次数；关闭/过渡帧不得增加。
    #[doc(hidden)]
    pub fn native_popup_ime_target_applications_for_test(&self) -> u64 {
        self.ime_target_applications
    }

    /// 窗口句柄的**平台无关包装**（业务与组件只能拿到这个）。
    pub fn handle(&self) -> y901_runtime::WindowHandle {
        // 用窗口自己维护的有效 scale：正常路径它来自 `GetDpiForWindow`，
        // 测试门禁下则来自 `Y901_TEST_DPI_SCALE`。这样 `handle().size()` 与
        // `viewport()` 永远描述同一个客户区，且与布局/字体使用同一比例。
        y901_runtime::WindowHandle::new(
            y901_runtime::gfx::PlatformWindowHandle::Win32(self.hwnd),
            self.viewport.0,
            self.viewport.1,
            self.dpi_scale,
        )
    }

    /// 当前客户区尺寸（像素）；布局与渲染都以它为准。
    pub fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    /// 测试专用：查询当前窗口自带的 D3D11 后端是否已上传图集。
    #[cfg(test)]
    pub(crate) fn d3d_atlas_uploaded_for_test(&self) -> Option<bool> {
        self.backend
            .as_ref()
            .map(crate::backend::D3dBackend::atlas_uploaded_for_test)
    }

    /// 测试专用：重建当前窗口已有的 D3D11 后端，禁止另建第二个交换链。
    #[cfg(test)]
    pub(crate) fn rebuild_d3d_backend_for_test(&mut self) -> Result<(), String> {
        let (width, height) = self.viewport;
        let backend = self.backend.as_mut().ok_or_else(|| {
            "Window 当前没有 D3D11 后端（可能由 Y901_FORCE_SOFT=1 创建）".to_string()
        })?;
        <crate::backend::D3dBackend as y901_runtime::gfx::RenderBackend>::rebuild(
            backend, width, height,
        )
    }

    /// 泵一轮消息。返回 false 表示窗口已退出
    ///（外部 `WM_QUIT`，或本窗口已被 `WM_NCDESTROY` 销毁）。
    ///
    /// 返回 false 时一定同时置位 `forced_close`，因此直接调用本方法的
    /// 调用方也能通过 `take_forced_close` 取走不可否决的终止状态。
    pub fn pump(&mut self) -> bool {
        // 入口先看三个“已退出”事实：
        // - 本窗口已销毁（`WM_NCDESTROY` 置位，与消息队列无关）；
        // - 表项身份已不属于本对象（HWND 可能被复用）；
        // - 同线程已有窗口消费过外部 `WM_QUIT`（线程级不可否决终止）。
        if !self.is_live_own() {
            self.lifecycle.destroyed.store(true, Ordering::SeqCst);
            self.forced_close = true;
            return false;
        }
        if THREAD_QUIT.with(|quit| quit.get()) {
            self.forced_close = true;
            return false;
        }
        // SAFETY：`PeekMessageW` 只在本 GUI 线程的消息队列上操作；`msg` 是栈上的 `MSG`，
        // 由系统写入、对齐正确。违反后果：跨线程抽消息会拿到别的线程队列（本线程永远收不到输入）。
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    // `WM_QUIT` 是线程级消息：记住它，让同线程其它窗口的下一次
                    // pump 也退出，而不是让它们继续跑在一条已经要求退出的线程上。
                    THREAD_QUIT.with(|quit| quit.set(true));
                    self.forced_close = true;
                    return false;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                // 本窗口可能就在刚才派发的消息里被销毁（例如 `WM_NCDESTROY`、
                // 或消息处理中调用了 `close()`）。表项此时已移除，不能再依赖
                // 后续消息或线程消息；共享标志是唯一的可靠依据。
                if self.lifecycle.destroyed.load(Ordering::SeqCst) {
                    self.forced_close = true;
                    return false;
                }
            }
        }
        // 尺寸可能在本轮变化；忽略尚未初始化或被最小化污染的 (0,0)。
        let (w, h) = self.with_live_shared((0, 0), |shared| shared.size);
        if w > 0 && h > 0 {
            self.viewport = (w, h);
        }
        true
    }

    /// 空闲等待：**没有消息时阻塞**，避免主循环空转吃满 CPU。
    ///
    /// 输入：`timeout_ms`（毫秒）。期间若有消息到达会提前返回。
    /// 返回：`true` = 有消息、定时器到点或等待被唤醒；`false` = 降级等待路径
    /// 超时。它**不判断 `WM_QUIT`**：退出信号由后续 [`Window::pump`] 观察。
    /// 失败：无（等待失败按超时处理）。
    ///
    /// 为什么不能无限等：PTY 输出走的是 channel 而不是 Windows 消息，
    /// 主循环必须周期性醒来 `pump` 一次，所以这里用**有限超时**。
    pub fn wait_message(&self, timeout_ms: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
        };
        // **高分辨率等待**：`MsgWaitForMultipleObjectsEx` 的超时精度受系统定时器
        // （约 15.6ms）限制 —— 16ms 的帧预算会落在 15.6/31.2 两档上，帧率在 32–64fps
        // 之间摆动。这里改用**进程级**高分辨率可等待定时器担任"到点"，
        // 精度 ~1ms，且**不用 `timeBeginPeriod`**（不抬高全系统定时器频率）。
        unsafe {
            let timer = FRAME_TIMER.with(|slot| {
                if slot.get().is_null() {
                    let h = CreateWaitableTimerExW(
                        std::ptr::null(),
                        std::ptr::null(),
                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                        0x001F_0003, // TIMER_ALL_ACCESS
                    );
                    slot.set(h);
                }
                slot.get()
            });
            // 只在**短超时**（帧预算级别）才用高分辨率定时器：
            // 长等待（闲置 100ms）用旧路径已经足够，且避免定时器
            // 在长等待中的状态异常导致空转（实测：闲置界面 7000次/秒）。
            if timeout_ms <= 32 && !timer.is_null() && timer as isize != -1 {
                // 相对时间（单位 100ns，负数 = 相对）
                let due: i64 = -(timeout_ms as i64 * 10_000);
                let _ = SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0);
                let handles = [timer];
                // 无限等待：定时器到点或消息到达都会唤醒
                let r = MsgWaitForMultipleObjectsEx(1, handles.as_ptr(), u32::MAX, QS_ALLINPUT, 0);
                return r != 258;
            }
            // 降级：定时器创建失败时保持旧行为
            let r = MsgWaitForMultipleObjectsEx(0, std::ptr::null(), timeout_ms, QS_ALLINPUT, 0);
            r != 258
        }
    }

    /// 取走本轮平台事件。
    pub fn drain_events(&mut self) -> Vec<RawEvent> {
        // 旧对象即使与复用后的新窗口共享数值 HWND，也不能取走新窗口的事件。
        if self.lifecycle.destroyed.load(Ordering::SeqCst) {
            return Vec::new();
        }
        self.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue))
    }

    /// 把 UI 树画到交换链。
    /// 渲染一帧（公开 API，**不向上传播错误**）。
    ///
    /// 为什么保留 `()` 而不改成 `Result`：它被大量测试/基准调用，
    /// 改签名会连带改几十处；而**真实上屏失败已经会在这里打日志**。
    /// 需要向上传播的调用方走 `WindowBackend::render`（它返 `Result`）。
    /// 上屏失败会保留/恢复整窗脏区，下一次调用会重试。
    pub fn render(&mut self, tree: &mut UiTree) {
        if let Err(e) = self.render_with_policy(tree, 1) {
            eprintln!("[y901] 渲染失败（上屏失败）：{e}");
        }
    }

    /// 渲染一帧，**显式指定 `sync_interval`**（仅供基准测试）。
    ///
    /// 注意：**窗口模式下 DWM 合成器会将帧节奏限制在 ~1/刷新率**，
    /// 因此 `sync = 0` 并不会更快（实测 p50 差仅 18µs）。要测纯提交耗时需独占全屏。
    pub fn render_with_sync(&mut self, tree: &mut UiTree, sync_interval: u32) {
        if let Err(e) = self.render_with_policy(tree, sync_interval) {
            eprintln!("[y901] 渲染失败（上屏失败，sync={sync_interval}）：{e}");
        }
    }

    /// 仅测试：取出 `present` 记录的 `sync_interval` 序列（转发到 `D3dBackend`）。
    #[cfg(test)]
    pub fn take_present_sync_log(&self) -> Vec<u32> {
        self.backend
            .as_ref()
            .map(|b| b.take_present_sync_log())
            .unwrap_or_default()
    }

    /// 带有限重试的渲染入口。瞬态上屏失败不返回 `Err`，而是返回
    /// [`RenderOutcome::RetryScheduled`]；调用方必须继续下一帧。
    fn render_with_policy(
        &mut self,
        tree: &mut UiTree,
        sync_interval: u32,
    ) -> Result<RenderOutcome, String> {
        let resize_pending = self.pending_backend_resize.is_some();
        let retry_pending = self.soft_present_retry.retry_at.is_some() || resize_pending;
        if retry_pending && !self.soft_present_retry.due() {
            let after = self.soft_present_retry.remaining().unwrap_or_default();
            return Ok(RenderOutcome::RetryScheduled { after });
        }
        // outcome 只由**进入本函数时**的脏区与 pending retry 决定：
        // - clean + 无 retry：render_inner 跳过 Present，返回 Skipped；
        // - clean + retry due：下面主动整窗标脏，本次仍必须 Present；
        // - dirty：正常 Present。
        //
        // render_inner 内的 capture-loss epoch 收尾、弹层同步等内部状态
        // 可能补脏，但不能反过来改变调用前已经确定的 outcome。
        let had_dirty = !tree.dirty().is_empty();
        let must_present = had_dirty || retry_pending;
        if retry_pending && !had_dirty {
            // 防线：失败后脏区绝不能丢；即使外部误清，也必须整窗重试。
            tree.invalidate_all();
        }

        self.soft_present_retry.retry_at = None;
        match self.render_inner(tree, sync_interval) {
            Ok(()) => {
                self.soft_present_retry.note_success();
                Ok(if must_present {
                    RenderOutcome::Presented
                } else {
                    RenderOutcome::Skipped
                })
            }
            Err(RenderInnerError::TransientPresent(error)) => {
                self.soft_present_retry.consecutive_failures = self
                    .soft_present_retry
                    .consecutive_failures
                    .saturating_add(1);
                let failures = self.soft_present_retry.consecutive_failures;
                if failures <= MAX_SOFT_PRESENT_RETRIES {
                    let after = soft_present_retry_delay(failures);
                    self.soft_present_retry.retry_at = Some(Instant::now() + after);
                    self.soft_present_retry.retries_scheduled =
                        self.soft_present_retry.retries_scheduled.saturating_add(1);
                    tree.invalidate_all();
                    crate::window::request_full_redraw(self.hwnd);
                    eprintln!(
                        "[y901] 软件上屏暂时失败（第 {failures}/{} 次），{:?} 后重试：{error}",
                        MAX_SOFT_PRESENT_RETRIES + 1,
                        after
                    );
                    Ok(RenderOutcome::RetryScheduled { after })
                } else {
                    self.soft_present_retry.retry_at = None;
                    Err(format!(
                        "软件上屏连续失败 {failures} 次（阈值 {} 次后致命）：{error}",
                        MAX_SOFT_PRESENT_RETRIES + 1
                    ))
                }
            }
            Err(RenderInnerError::Fatal(error)) => Err(error),
        }
    }

    /// `render` 与 `render_with_sync` 的共同实现。
    fn render_inner(
        &mut self,
        tree: &mut UiTree,
        sync_interval: u32,
    ) -> Result<(), RenderInnerError> {
        if !self.is_live_own() {
            // 关闭/复用后不能继续让后端持有旧 HWND，也不能通过
            // `sync_native_popup`/`gdi_present` 触碰新窗口。
            return Ok(());
        }
        self.retry_pending_backend_resize(tree)?;
        // 直接 `render`（测试/宿主路径）可能不经过 `after_frame`。树内失效
        // capture 必须在任何渲染/表面同步前收口，否则本帧会继续按旧 owner
        // 抓取，并把 `Lost` 永久留在树里。
        let stack = tree.native_popup_stack();
        let _ = self.reconcile_native_popup_pointer_capture_loss(tree, stack.as_ref());
        // **没有脏区就不清屏、不 Present**：保留上一帧。
        //
        // 之前每帧都 begin()+present()：`begin` 清空实例，`tree.render` 在脏区为空时
        // 直接返回，于是 Present 出一个"零实例"的空帧 → 屏幕变黑；
        // 下次输入产生脏区才画一帧，然后又被下一帧冲掉（表现为"闪一下又黑"）。
        if tree.dirty().is_empty() {
            // **跳过帧**：后端没有渲染，但统计对象照常交付（`frame_skipped=true`），
            // 这样基准能区分"跳过"与"统计关闭/未接入"。Runtime 已测量的阶段
            //（事件/layout/after_frame/after_present/total_frame）不受影响。
            if let Some(backend) = self.backend.as_mut() {
                backend.stats_begin_frame();
                backend.stats_mark_skipped();
            } else if self.soft.is_some() {
                self.soft_stats.begin_frame();
                self.soft_stats.mark_skipped();
            }
            // 主窗口没有像素变化，但窗口可能被拖动/DPI 变化：弹层表面仍需跟位。
            self.sync_native_popup(tree, false);
            return Ok(());
        }
        // 先克隆本帧 overlay，避免后续 `soft`/`backend` 的可变借用在绘制阶段与
        // `self.inspector_overlay` 冲突。`None` 时下列分支没有额外绘制开销。
        #[cfg(feature = "desktop-debug")]
        let inspector_overlay = self.inspector_overlay.clone();
        if self.soft.is_some() {
            use y901_runtime::render_stats as rs;
            // 必须在 `tree.render` 之前快照：render 会清空脏区。
            // 软缓冲保留上一帧像素，因此 partial 只清/画/上屏实际脏矩形；
            // full 才退化为整屏清屏 + 整屏 GDI。
            self.soft_stats.begin_frame();
            let dirty = tree.dirty().clone();
            let rects = plan_dirty_rects(&dirty);
            let mut full = dirty.is_full();
            if rects.is_none() && !full {
                // 碎片超过上限：升级为整窗重绘，并重新标脏所有节点。
                full = true;
            }
            let present_rects = if full {
                Vec::new()
            } else {
                clamp_dirty_rects(rects.as_deref().unwrap_or(&[]), self.viewport)
            };
            let (rect_count, damaged_px) = dirty_stats(
                if full {
                    None
                } else {
                    Some(present_rects.as_slice())
                },
                full,
                self.viewport,
            );
            self.soft_stats.set_dirty(rect_count, damaged_px);
            let on = self.soft_stats.enabled();

            let t_prepare = rs::mark(on);
            let soft = self.soft.as_mut().expect("上面已判断 soft.is_some()");
            if full {
                tree.invalidate_all();
                soft.clear();
            } else {
                // 只洗脏区，保留视口其余像素；随后 `tree.render` 会按同一批
                // 脏矩形逐块重画完整的父背景→子→文字层级，避免旧像素残留。
                let clear_rects: Vec<Rect> = present_rects
                    .iter()
                    .map(|&(l, t, r, b)| {
                        Rect::new(l as f32, t as f32, (r - l) as f32, (b - t) as f32)
                    })
                    .collect();
                soft.clear_rects(&clear_rects);
            }
            self.soft_stats
                .record(rs::StageId::RenderPrepare, t_prepare);

            let t_raster = rs::mark(on);
            tree.render(soft);
            #[cfg(feature = "desktop-debug")]
            if let Some(overlay) = &inspector_overlay {
                y901_runtime::inspector::paint(soft, overlay);
            }
            self.soft_stats.record(rs::StageId::CpuRaster, t_raster);

            // GDI 的 `StretchDIBits` 就是软路径的"上屏"，它本身是阻塞调用。
            let t_present = rs::mark(on);
            let present_result = if full {
                gdi_present(self.hwnd, soft.pixels(), soft.width(), soft.height())
            } else {
                gdi_present_rects(
                    self.hwnd,
                    soft.pixels(),
                    soft.width(),
                    soft.height(),
                    &present_rects,
                )
            };
            self.soft_stats
                .record(rs::StageId::PresentBlocking, t_present);
            if let Err(error) = present_result {
                // `tree.render` 已经消费了本帧脏区；上屏失败时必须重新标脏，
                // 否则下一次 render 会按“无变化”跳过，屏幕永久停旧内容。
                tree.invalidate_all();
                crate::window::request_full_redraw(self.hwnd);
                self.soft_stats.finish();
                let message = format!("软件上屏失败：{error}；已整窗重新标脏并请求下一帧重试");
                return Err(if error.is_retryable() {
                    RenderInnerError::TransientPresent(message)
                } else {
                    RenderInnerError::Fatal(message)
                });
            }
            // 软路径没有 GPU 图集上传、没有实例化绘制（`finish` 统一写 0）。
            self.soft_stats.finish();
            self.sync_native_popup(tree, true);
            return Ok(());
        }
        {
            let Some(backend) = self.backend.as_mut() else {
                return Ok(());
            };
            // ---- 分阶段统计：每帧开头重置（失败帧的残留不会带到下一帧）----
            backend.stats_begin_frame();
            // `render_prepare` 起点：脏区规划之前（含 `begin()` 的清实例/清裁剪栈）。
            let t_prepare = backend.stats_mark();

            // Inspector overlay 在 `tree.render` 之后追加实例，且不带脏区裁剪。
            // D3D 路径每帧把整张自持 RT blit 到交换链，因此局部帧必须升级为
            // 整窗，才能保持旧实现"逐脏区 scissor 兜底"的语义。normal runtime
            // 在 Inspector 打开时本来就会整窗标脏；这里保护直接调用后端 API 的宿主。
            #[cfg(feature = "desktop-debug")]
            if inspector_overlay.is_some() && !tree.dirty().is_full() {
                tree.invalidate_all();
            }

            // 必须在 tree.render 之前取脏区（render 会清空它）
            let dirty = tree.dirty();
            // 按**列表**传给后端：不相邻的脏区不能合并成包围盒
            // （包围盒会把中间空隙也清掉，而 CPU 侧剪枝已经跳过了那些节点）。
            let rects = plan_dirty_rects(dirty);
            let was_full = dirty.is_full();
            if rects.is_none() && !was_full {
                // 脏区碎片化（> MAX_DIRTY_RECTS）：升级为整窗重绘，
                // 并重新标脏以保证所有节点都被画。
                tree.invalidate_all();
            }
            // 统计和 Gfx 必须消费同一份裁剪结果；否则负坐标/视口外面积
            // 会被算进 damaged_pixels，甚至传给 scissor。
            let (dirty_bounds, (rect_count, damaged_px)) =
                backend_dirty_plan(rects, was_full, self.viewport);
            // 本路径后面由 `tree.render(backend)` 为每块脏区 push_clip，
            // 所以实例流已按脏区预裁剪，可以走合并提交。
            #[cfg(test)]
            if self.force_safe_dirty {
                backend.set_dirty_bounds(dirty_bounds);
            } else {
                backend.set_dirty_bounds_preclipped(dirty_bounds);
            }
            #[cfg(not(test))]
            backend.set_dirty_bounds_preclipped(dirty_bounds);
            backend.begin();
            backend.stats_record(
                y901_runtime::render_stats::StageId::RenderPrepare,
                t_prepare,
            );
            backend.stats_dirty(rect_count, damaged_px);

            // `command_gen` 起点：`tree.render()` 之前。
            // **语义是混合的**：含实例生成 + 图片纹理上传 + 字形按需光栅化 + 纹理引用计数。
            let t_command = backend.stats_mark();
            tree.render(backend);
            #[cfg(feature = "desktop-debug")]
            if let Some(overlay) = &inspector_overlay {
                y901_runtime::inspector::paint(backend, overlay);
            }
            backend.stats_record(y901_runtime::render_stats::StageId::CommandGen, t_command);
            let (w, h) = self.viewport;
            // SAFETY：`backend` 与 `self.hwnd` 都来自同一个 `Window`，`w`/`h` 取自当前客户区；
            // `present` 内部会重新校验设备状态，失败时返回 HRESULT 而不是 UB。
            // 违反后果：若在窗口已销毁后 present，交换链仍持有失效的 HWND —— 表现为黑屏或 Present 失败。
            unsafe {
                // **上屏失败要传上去**（设备丢失且重建失败 = 这个窗口已无法正常渲染）。
                // `Ok(visible)` 的 `false` 只表示"被遮挡"，**不是失败**，不应影响控制流。
                if let Err(error) = backend.present(self.hwnd, w, h, sync_interval) {
                    tree.invalidate_all();
                    crate::window::request_full_redraw(self.hwnd);
                    return Err(RenderInnerError::TransientPresent(format!(
                        "D3D 渲染/上屏失败：{error}；已保留整窗脏区等待重试"
                    )));
                }
            }
        }
        self.sync_native_popup(tree, true);
        Ok(())
    }

    /// 同步原生弹层表面表与 `UiTree` 的当前状态。
    ///
    /// 只消费一次 `native_popup_stack()`；快照里的 `layers[].native` 连续后缀
    /// 是唯一事实源。任何结构非法、创建、几何、层序、焦点永久错误或渲染
    /// 失败都会销毁整表并回退窗口内 Overlay，不允许半原生半 Overlay。
    ///
    /// generation 只用于确认表面已追上当前快照；同一 id 的几何变化走
    /// `set_rect`，不会为了追赶 generation 重建 HWND。稳定内容不重复
    /// restack，移动/缩放也显式保持相对 z-order。
    fn sync_native_popup(&mut self, tree: &mut UiTree, repaint: bool) {
        let mut stack = tree.native_popup_stack();
        // 树发布 `Lost` 时，平台必须先摘掉自己的 capture，再按同一 epoch
        // 确认树内失效捕获。ack 会清 capture 并推进快照内容；必须重新读取
        // 当前栈，不能拿仍带 `Lost` 的旧快照继续应用表面表。
        if self.reconcile_native_popup_pointer_capture_loss(tree, stack.as_ref()) {
            stack = tree.native_popup_stack();
        }
        // 快照缺失是失败闭合。若布局仍把层标成原生，主窗口会跳过绘制；
        // 此时绝不能把 None 当成“没有浮层”。这是唯一允许回读布局标志
        // 的路径，正常路径只消费 `layers[].native`。
        if stack.is_none() && layout_marks_native_popups(tree) {
            self.fallback_native_popups(
                tree,
                "native_popup_stack 失败闭合，但布局仍标记了原生层".into(),
            );
            return;
        }
        let native_layer_ids = native_layer_ids_from_stack(stack.as_ref());

        match plan_native_popup_stack(stack.as_ref(), &native_layer_ids) {
            NativePopupSyncPlan::NoSurface | NativePopupSyncPlan::ModalOverlay => {
                // 模态只临时让主窗口 Overlay 接管，不永久改宿主策略；
                // 模态关闭后下一帧仍由同一 NativeWhenClipped 策略恢复原生后缀。
                self.clear_native_popup_surfaces(tree);
            }
            NativePopupSyncPlan::FailClosed(reason) => {
                self.fallback_native_popups(tree, reason.to_string());
            }
            NativePopupSyncPlan::ShowStack(desired) => {
                if let Err(err) = self.apply_native_popup_stack(tree, &desired, repaint) {
                    self.fallback_native_popups(tree, err);
                }
            }
        }
    }

    /// 释放在本窗口输入域内的 OS 指针捕获。
    ///
    /// 只处理主窗口和当前原生表面，不能调用全局 `ReleaseCapture` 去抢走
    /// 其它应用的捕获。释放是“后端主动收尾”，必须走 intentional 路径，
    /// 让同步派发的 `WM_CAPTURECHANGED` 被抑制，不能再次登记平台丢失。
    fn release_internal_pointer_capture_for_tree_loss(&mut self) {
        let capture = unsafe { GetCapture() };
        let captured_internally = capture == self.hwnd
            || self
                .popup_surfaces
                .entries
                .iter()
                .any(|entry| entry.hwnd() == capture);
        if captured_internally {
            release_pointer_capture_intentionally(self.hwnd);
        }

        // 树内手势已经失效；即使系统 capture 已为空，也要清掉按键位图，
        // 防止旧 Down 状态让后续迟到的 Up/Move 继续被当成同一手势。
        let _ = take_pointer_buttons_for_window(self.hwnd, self.hwnd);
        for entry in &self.popup_surfaces.entries {
            let _ = take_pointer_buttons_for_window(entry.hwnd(), self.hwnd);
        }
    }

    /// 收口树快照发布的失效指针捕获。
    ///
    /// 正常契约是 `pointer_owner == Lost` 且 `pointer_capture_loss_epoch`
    /// 给出同一次失效事件。顺序固定为：释放内部 OS capture → ack epoch。
    /// ack 会把控件 `pointer_capture_lost` 通知收敛为恰好一次，并清掉
    /// `pointer_button`/`dismiss_guard`/hover；随后重新查询栈即可得到 Main。
    ///
    /// 返回 `true` 表示本函数观察并处理了一次树级失效，调用方持有的旧
    /// 栈快照已经过期。平台 `WM_CAPTURECHANGED` 是另一条事实源，仍由
    /// existing pending-lost 路径处理；两条路径通过同一手势世代和 ack
    /// 幂等去重，不会重复通知控件。
    fn reconcile_native_popup_pointer_capture_loss(
        &mut self,
        tree: &mut UiTree,
        stack: Option<&NativePopupStack>,
    ) -> bool {
        let epoch = tree.pointer_capture_loss_epoch();
        let owner_lost =
            stack.is_some_and(|stack| matches!(&stack.pointer_owner, PopupPointerOwner::Lost));
        if epoch.is_none() && !owner_lost {
            return false;
        }

        self.release_internal_pointer_capture_for_tree_loss();
        let had_capture = match epoch {
            Some(epoch) => tree.acknowledge_pointer_capture_lost(epoch),
            None => {
                // 契约要求 Lost 同时发布稳定 epoch；这里保留 fail-open 的
                // 手势清理，避免任何后端/树版本错配永久停在 Lost。
                eprintln!("[y901] Win32 收到 Lost 快照但缺少 capture-loss epoch，回退 notify");
                tree.notify_pointer_capture_lost()
            }
        };
        // 本次 ack 已完整结束当前手势；同一手势里迟到的平台 lost 不得在
        // after_frame 再取消一次，更不能误伤随后建立的新手势。
        clear_pointer_capture_lost_pending(self.hwnd);
        if had_capture {
            tree.invalidate_all();
        }
        true
    }

    /// 事务式应用一个合法 native 后缀；成功后才更新 generation/重建信用。
    ///
    /// 先把旧表对齐到 desired（删除已关闭层、按 id 重建外部丢失层），再按
    /// 底到顶更新几何/restack、焦点、抓取和渲染。任何一步失败都由调用方
    /// 整栈回退；本函数自身不修改 `PopupHosting`。
    fn apply_native_popup_stack(
        &mut self,
        tree: &mut UiTree,
        desired: &NativePopupStackTarget,
        repaint: bool,
    ) -> Result<(), String> {
        if desired.layers.is_empty() {
            return Err("native 后缀计划为空".into());
        }
        let desired_ids: Vec<String> = desired
            .layers
            .iter()
            .map(|layer| layer.id.clone())
            .collect();
        if desired_ids.iter().any(String::is_empty) {
            return Err("NativePopupStack 存在空层 id".into());
        }
        {
            let mut seen = std::collections::HashSet::with_capacity(desired_ids.len());
            if desired_ids.iter().any(|id| !seen.insert(id.as_str())) {
                return Err("NativePopupStack 存在重复层 id".into());
            }
        }

        let previous_ids = self.popup_surfaces.ids();
        let mut set_changed = false;
        let mut surface_capture_lost = false;

        // 关闭层不再出现在快照里：先让 Drop 做身份校验、释放焦点/抓取并销毁。
        for id in previous_ids
            .iter()
            .filter(|id| !desired_ids.iter().any(|desired| desired == *id))
        {
            if let Some(entry) = self.popup_surfaces.remove(id) {
                self.forget_ime_target_for_hwnd(entry.hwnd());
                set_changed = true;
            }
            self.native_popup_rebuild_credits.remove(id);
        }
        self.native_popup_rebuild_credits
            .retain(|id| desired_ids.iter().any(|desired| desired == id));

        let mut healthy_before = std::collections::HashSet::new();
        let mut created_or_rebuilt = std::collections::HashSet::new();
        let mut freshly_created = std::collections::HashSet::new();
        for target in &desired.layers {
            let had_existing_entry = self.popup_surfaces.get(&target.id).is_some();
            if let Some(entry) = self.popup_surfaces.get(&target.id) {
                if entry.surface.identity_alive() {
                    healthy_before.insert(target.id.clone());
                } else {
                    // HWND 被外部销毁就是平台级 capture 丢失。即使马上重建
                    // 表面，也不能让旧控件的半完成拖拽跨过“窗口已经消失”
                    // 这个事实继续存在。
                    if target.pointer_grabbed && tree.notify_pointer_capture_lost() {
                        surface_capture_lost = true;
                        tree.invalidate_all();
                    }
                    if target.pointer_grabbed {
                        clear_pointer_capture_lost_pending(self.hwnd);
                    }
                    let has_credit = self.native_popup_rebuild_credits.contains(&target.id);
                    match plan_external_loss_rebuild(true, false, has_credit) {
                        ExternalLossAction::RebuildOnce => {
                            self.native_popup_rebuild_credits.remove(&target.id);
                            if let Some(old) = self.popup_surfaces.remove(&target.id) {
                                self.forget_ime_target_for_hwnd(old.hwnd());
                            }
                            set_changed = true;
                        }
                        ExternalLossAction::Fallback => {
                            return Err(format!(
                                "原生弹层 {} 在重建后又失效，整栈拒绝继续重建",
                                target.id
                            ));
                        }
                        ExternalLossAction::None => {}
                    }
                }
            }

            if self.popup_surfaces.get(&target.id).is_none() {
                let surface = crate::popup_surface::NativePopupSurface::open(
                    self.hwnd,
                    target.id.clone(),
                    target.rect,
                    self.soft.is_some(),
                    self.popup_font.clone(),
                    self.dpi_scale,
                    self.popup_theme,
                )
                .map_err(|err| format!("创建原生弹层 {} 失败：{err}", target.id))?;
                self.popup_surfaces.entries.push(NativePopupSurfaceEntry {
                    surface,
                    generation: target.generation,
                    rect: target.rect,
                    pointer_grabbed: false,
                });
                created_or_rebuilt.insert(target.id.clone());
                if !had_existing_entry {
                    freshly_created.insert(target.id.clone());
                }
                set_changed = true;
            }
        }

        let order_changed = self.popup_surfaces.reorder(&desired_ids);
        if order_changed {
            set_changed = true;
        }
        if self.popup_surfaces.len() != desired.layers.len() {
            return Err(format!(
                "原生表面表与快照层数不一致：{} != {}",
                self.popup_surfaces.len(),
                desired.layers.len()
            ));
        }

        // 几何更新永远带 SWP_NOZORDER；不会因移动/缩放隐式 restack。
        for target in &desired.layers {
            let entry = self
                .popup_surfaces
                .get_mut(&target.id)
                .ok_or_else(|| format!("原生表面表缺少层 {}", target.id))?;
            entry
                .surface
                .set_rect(self.hwnd, target.rect)
                .map_err(|err| format!("更新原生弹层 {} 几何失败：{err}", target.id))?;
        }

        // 新建、重建或层序变化才显式建立 owned popup 相对顺序。
        // Win32 的 `hWndInsertAfter` 表示“目标排在该句柄之后（下方）”，
        // 因此从栈顶开始向下串链：top -> middle -> bottom。
        if order_changed || !created_or_rebuilt.is_empty() {
            let mut insert_after = windows_sys::Win32::UI::WindowsAndMessaging::HWND_TOP;
            for target in desired.layers.iter().rev() {
                let entry = self
                    .popup_surfaces
                    .get(&target.id)
                    .ok_or_else(|| format!("restack 时缺少层 {}", target.id))?;
                entry
                    .surface
                    .restack_after(self.hwnd, insert_after)
                    .map_err(|err| format!("重排原生弹层 {} 失败：{err}", target.id))?;
                insert_after = entry.hwnd();
            }
        }

        let focus_id = desired
            .layers
            .iter()
            .find(|layer| layer.keyboard_focused)
            .map(|layer| layer.id.as_str());

        // 先释放所有非目标表面，再把键盘焦点交给唯一 owner；这样 A→B 切换
        // 不会出现两个表面同时声称拥有键盘/IME。
        for target in &desired.layers {
            if focus_id == Some(target.id.as_str()) {
                continue;
            }
            let entry = self
                .popup_surfaces
                .get_mut(&target.id)
                .ok_or_else(|| format!("焦点同步时缺少层 {}", target.id))?;
            match classify_native_popup_focus_sync(
                entry.surface.set_keyboard_focused(self.hwnd, false),
            ) {
                NativePopupFocusSyncOutcome::Applied => {}
                NativePopupFocusSyncOutcome::RetainSurfaceAndRetry { diagnostic } => {
                    eprintln!(
                        "[y901] 原生弹层 {} 释放键盘焦点暂时失败，保留表面重试：{diagnostic}",
                        target.id
                    );
                }
                NativePopupFocusSyncOutcome::DiscardSurfaceAndFallback { diagnostic } => {
                    return Err(format!(
                        "原生弹层 {} 释放键盘焦点出现永久错误：{diagnostic}",
                        target.id
                    ));
                }
            }
        }
        if let Some(focus_id) = focus_id {
            let entry = self
                .popup_surfaces
                .get_mut(focus_id)
                .ok_or_else(|| format!("焦点 owner 层 {focus_id} 不在表面表中"))?;
            match classify_native_popup_focus_sync(
                entry.surface.set_keyboard_focused(self.hwnd, true),
            ) {
                NativePopupFocusSyncOutcome::Applied => {}
                NativePopupFocusSyncOutcome::RetainSurfaceAndRetry { diagnostic } => {
                    eprintln!(
                        "[y901] 原生弹层 {focus_id} 获取键盘焦点暂时失败，保留表面重试：{diagnostic}"
                    );
                }
                NativePopupFocusSyncOutcome::DiscardSurfaceAndFallback { diagnostic } => {
                    return Err(format!(
                        "原生弹层 {focus_id} 获取键盘焦点出现永久错误：{diagnostic}"
                    ));
                }
            }
        }

        // 指针抓取只允许 pointer_owner 精确命中的原生层。非原生下层即使拥有
        // 树内 capture，也由主窗口输入路径处理，不能在这里抢 SetCapture。
        let pointer_id = if surface_capture_lost {
            None
        } else {
            desired
                .layers
                .iter()
                .find(|layer| layer.pointer_grabbed)
                .map(|layer| layer.id.as_str())
        };
        for target in &desired.layers {
            let entry = self
                .popup_surfaces
                .get_mut(&target.id)
                .ok_or_else(|| format!("抓取同步时缺少层 {}", target.id))?;
            let enabled = pointer_id == Some(target.id.as_str());
            let outcome = classify_native_popup_focus_sync(
                entry
                    .surface
                    .set_pointer_capture_enabled(self.hwnd, enabled),
            );
            entry.pointer_grabbed = entry.surface.pointer_grabbed_for_test();
            match outcome {
                NativePopupFocusSyncOutcome::Applied => {}
                NativePopupFocusSyncOutcome::RetainSurfaceAndRetry { diagnostic } => {
                    eprintln!(
                        "[y901] 原生弹层 {} 指针抓取暂时失败，保留表面重试：{diagnostic}",
                        target.id
                    );
                }
                NativePopupFocusSyncOutcome::DiscardSurfaceAndFallback { diagnostic } => {
                    return Err(format!(
                        "原生弹层 {} 指针抓取出现永久错误：{diagnostic}",
                        target.id
                    ));
                }
            }
        }

        if repaint {
            let layout_metrics: &dyn y901_ui::TextMetrics = if let Some(soft) = self.soft.as_ref() {
                soft
            } else if let Some(backend) = self.backend.as_ref() {
                backend
            } else {
                return Err("渲染原生弹层时缺少主窗口文本度量".to_string());
            };
            for target in &desired.layers {
                let entry = self
                    .popup_surfaces
                    .get_mut(&target.id)
                    .ok_or_else(|| format!("渲染时缺少层 {}", target.id))?;
                entry
                    .surface
                    .render(tree, layout_metrics)
                    .map_err(|err| format!("渲染原生弹层 {} 失败：{err}", target.id))?;
            }
        }

        // 所有平台操作成功后才提交 generation/rect，避免把半应用状态当事实。
        for target in &desired.layers {
            let entry = self
                .popup_surfaces
                .get_mut(&target.id)
                .ok_or_else(|| format!("提交表面状态时缺少层 {}", target.id))?;
            entry.generation = target.generation;
            entry.rect = target.rect;
        }

        // 已健康复用一帧的表面重新获得一次外部销毁重建信用；本次新建/重建
        // 的表面对应不同语义：全新层立即获得第一次外部丢失重建信用；外部
        // 丢失后的重建则必须等下一帧健康同步才恢复，防止每帧无限重建。
        for id in &desired_ids {
            if healthy_before.contains(id) || freshly_created.contains(id) {
                self.native_popup_rebuild_credits.insert(id.clone());
            }
        }

        if set_changed {
            tree.invalidate_all();
        }
        Ok(())
    }

    fn forget_ime_target_for_hwnd(&mut self, hwnd: HWND) {
        if self
            .last_ime_target
            .is_some_and(|(target, _, _)| target == hwnd)
            || self
                .last_ime_screen_target
                .is_some_and(|(target, _, _)| target == hwnd)
        {
            self.last_ime_target = None;
            self.last_ime_screen_target = None;
        }
    }

    /// 丢弃整张表面表及其应用快照，不触发重绘。
    ///
    /// 返回是否原本存在表面。诊断目标只要命中任一经销毁的 HWND 就清空，
    /// 防止系统复用句柄后把旧坐标误认成新表面。
    fn discard_native_popup_surfaces(&mut self) -> bool {
        let had_surface = !self.popup_surfaces.is_empty();
        let dropped_hwnds: Vec<HWND> = self
            .popup_surfaces
            .entries
            .iter()
            .map(NativePopupSurfaceEntry::hwnd)
            .collect();
        self.popup_surfaces.entries.clear();
        for hwnd in dropped_hwnds {
            self.forget_ime_target_for_hwnd(hwnd);
            crate::ime::tsf_destroy_source(self.hwnd as isize, hwnd as isize);
        }
        self.native_popup_rebuild_credits.clear();
        self.last_requested_native_popup_ids.clear();
        had_surface
    }

    /// 从原生表面切回窗口内 Overlay；只有确实移除表面时才补整窗重绘。
    fn clear_native_popup_surfaces(&mut self, tree: &mut UiTree) {
        let had_surface = self.discard_native_popup_surfaces();
        if had_surface {
            tree.invalidate_all();
        }
    }

    /// 原生表面不可用时退回窗口内 Overlay，保证 UI 仍可见、可交互。
    fn fallback_native_popups(&mut self, tree: &mut UiTree, err: String) {
        eprintln!("[y901] 原生弹层表面不可用，回退窗口内 Overlay：{err}");
        self.discard_native_popup_surfaces();
        tree.set_popup_hosting(PopupHosting::InWindow);
        tree.invalidate_all();
    }

    /// 回读当前后备缓冲（BGRA），供像素数学验证使用。
    ///
    /// 返回：`(pixels, width, height)`；未初始化或回读失败时 `None`。
    /// 说明：必须在 `render` 之后调用（且下一帧 `render` 之前）。
    pub fn read_back_pixels(&self) -> Option<(Vec<u8>, u32, u32)> {
        if let Some(soft) = self.soft.as_ref() {
            let (w, h) = (soft.width(), soft.height());
            return Some((soft.pixels().to_vec(), w, h));
        }
        // SAFETY: 已在拥有窗口的线程上，backend 已初始化。
        unsafe { self.backend.as_ref()?.read_back_pixels() }
    }

    /// 请求在下一帧 present 之前快照（回读像素）。
    ///
    /// 为什么不直接 `read_back_pixels`：`FLIP_DISCARD` 在 present 后内容未定义，
    /// 帧后读会得到全 0。
    pub fn request_snapshot(&mut self) {
        if self.soft.is_some() {
            return; // 纯 CPU：帧缓冲一直在内存里，随时可取
        }
        if let Some(b) = self.backend.as_mut() {
            b.request_snapshot();
        }
    }

    /// 取走上次快照的像素（BGRA）。
    pub fn take_snapshot(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        if let Some(soft) = self.soft.as_ref() {
            let (w, h) = (soft.width(), soft.height());
            return Some((soft.pixels().to_vec(), w, h));
        }
        self.backend.as_mut()?.take_snapshot()
    }

    /// 脏区列表的上限：超过就降级为整窗重绘。
    ///
    /// 取一个跨线程唤醒句柄（`Send + Sync`），交给后台线程在"有数据了"时调用。
    ///
    /// 返回：可 clone 的 [`WakeHandle`]。
    /// 用途：主循环空闲时阻塞等待，只有 Windows 消息能唤醒它；
    /// 网络/管道数据到达时必须显式 `wake()`，否则要等到下一次输入。
    pub fn wake_handle(&self) -> WakeHandle {
        WakeHandle {
            hwnd: if !self.is_live_own() {
                std::ptr::null_mut()
            } else {
                self.hwnd
            },
            lifecycle: Arc::clone(&self.lifecycle),
        }
    }

    /// 取走"系统要求重画"的请求（`WM_PAINT` 置位）。
    ///
    /// 返回：`true` = 窗口被遮挡/最小化后恢复，或 Windows 要求重画，
    /// 调用方应 `tree.invalidate_all()` 触发一次整窗重绘。
    /// 这是**一次性**标志，取走即清零。
    pub fn take_repaint_request(&self) -> bool {
        if self.lifecycle.destroyed.load(Ordering::SeqCst) {
            return false;
        }
        self.with_live_shared(false, |shared| {
            std::mem::replace(&mut shared.need_full_redraw, false)
        })
    }

    /// 重新布局（尺寸变化后调用）。
    pub fn resize(&mut self, tree: &mut UiTree) {
        if !self.is_live_own() {
            return;
        }
        let (w, h) = self.viewport;
        if w == 0 || h == 0 {
            // 最小化帧没有可渲染客户区；不更新 pending、不发起后端 resize。
            // 恢复时新的 WM_SIZE 会推进 viewport 并重新布局。
            return;
        }
        if let Some(soft) = self.soft.as_mut() {
            let rebuilt = soft.resize(w, h);
            tree.layout(Size::new(w as f32, h as f32), soft);
            if rebuilt {
                tree.invalidate_all();
            }
            return;
        }
        if let Some(backend) = self.backend.as_mut() {
            let target_rebuilt = unsafe {
                // SAFETY: backend 由本窗口创建，hwnd 仍有效；w/h 来自当前客户区。
                backend.try_resize(w, h)
            };
            match target_rebuilt {
                Ok(rebuilt) => {
                    self.pending_backend_resize = None;
                    tree.layout(Size::new(w as f32, h as f32), backend);
                    // **尺寸变了 = 自持 RT 被重建 = 内容全部丢失**。
                    // 必须整窗重绘：否则只有脏区被清画，其余保持未初始化
                    // → blit 出一片**纯黑**（alpha=0）。
                    if rebuilt {
                        tree.invalidate_all();
                    }
                }
                Err(err) => {
                    // 后端仍保留旧交换链/旧尺寸。先保留整窗脏区，下一帧在
                    // render 入口重试 resize；失败期间不得用新布局去上屏。
                    self.pending_backend_resize = Some((w, h));
                    tree.invalidate_all();
                    crate::window::request_full_redraw(self.hwnd);
                    let failures = self.soft_present_retry.consecutive_failures.max(1);
                    self.soft_present_retry.consecutive_failures = failures;
                    self.soft_present_retry.retry_at =
                        Some(Instant::now() + soft_present_retry_delay(failures));
                    eprintln!(
                        "[y901] 交换链 resize 失败（{w}x{h}）：{err}；保留旧布局与脏区，将重试"
                    );
                }
            }
        }
    }

    /// 在展示任何新布局前重试上次失败的交换链 resize。
    fn retry_pending_backend_resize(&mut self, tree: &mut UiTree) -> Result<(), RenderInnerError> {
        let Some((w, h)) = self.pending_backend_resize else {
            return Ok(());
        };
        if w == 0 || h == 0 {
            self.pending_backend_resize = None;
            return Ok(());
        }
        let Some(backend) = self.backend.as_mut() else {
            self.pending_backend_resize = None;
            return Ok(());
        };
        match unsafe {
            // SAFETY: backend 由本窗口创建，hwnd 仍有效；尺寸来自待处理的 WM_SIZE。
            backend.try_resize(w, h)
        } {
            Ok(_) => {
                self.pending_backend_resize = None;
                tree.layout(Size::new(w as f32, h as f32), backend);
                tree.invalidate_all();
                crate::window::request_full_redraw(self.hwnd);
            }
            Err(err) => {
                tree.invalidate_all();
                crate::window::request_full_redraw(self.hwnd);
                return Err(RenderInnerError::TransientPresent(format!(
                    "交换链 resize 仍失败（{w}x{h}）：{err}；已保留整窗脏区并继续重试"
                )));
            }
        }
        Ok(())
    }

    /// 测试专用：把客户区改成指定尺寸并重排（不走 WM_SIZE）。
    #[doc(hidden)]
    pub fn resize_to_for_test(&mut self, tree: &mut UiTree, w: u32, h: u32) {
        self.viewport = (w.max(1), h.max(1));
        self.resize(tree);
    }

    /// 设置系统光标。
    pub fn set_cursor(&self, cursor: Cursor) {
        let id = match cursor {
            Cursor::Text => IDC_IBEAM,
            Cursor::Pointer => IDC_HAND,
            Cursor::ResizeHorizontal => IDC_SIZEWE,
            Cursor::ResizeVertical => IDC_SIZENS,
            Cursor::Grab => IDC_SIZEALL,
            Cursor::Default => IDC_ARROW,
        };
        // SAFETY：`LoadCursorW` 的两个参数分别是 `null` 实例句柄与系统预定义光标 ID，
        // 都不涉及调用方内存；返回的句柄由系统持有，不需释放。
        // 违反后果：无（失败返回空句柄，下面已判空）；但若传自定义 ID 会得到空指针，光标变成默认箭头。
        unsafe {
            let handle = LoadCursorW(std::ptr::null_mut(), id);
            if !handle.is_null() {
                SetCursor(handle);
            }
        }
    }

    /// IME 候选窗定位。
    pub fn set_ime_position(&self, x: f32, y: f32) {
        if !self.is_live_own() {
            return;
        }
        if crate::ime::tsf_source_is_owned(self.hwnd as isize, self.hwnd as isize) {
            return;
        }
        // SAFETY：`set_composition_position` 只使用 `hwnd` 与两个坐标值，不持有指针；
        // `hwnd` 由本 `Window` 保证在 `self` 存活期间有效。
        // 违反后果：对已销毁的 HWND 设置 IME 位置会静默失败 —— 候选窗口出现在屏幕角落。
        unsafe {
            crate::ime::set_composition_position(self.hwnd, x, y);
        }
    }

    /// 提交一个已验证过身份/坐标空间的 IME 候选点，并记录诊断事实。
    ///
    /// `hwnd` 只会是主窗口或当前已应用的原生弹层；调用方负责校验 owner 与
    /// applied generation。这里再做一次存活检查，避免表面在同一帧内被销毁后
    /// 继续把候选点钉到失效 HWND。
    fn submit_ime_target(&mut self, hwnd: HWND, x: f32, y: f32) {
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            return;
        }
        if hwnd == self.hwnd && !self.is_live_own() {
            return;
        }
        if crate::ime::tsf_source_is_owned(self.hwnd as isize, hwnd as isize) {
            // TSF 已接管该来源：候选窗位置由 GetTextExt/GetScreenExt 提供，
            // 不能再让 IMM32 兼容层覆盖。
            return;
        }
        let (screen_x, screen_y) = unsafe { crate::ime::composition_screen_position(hwnd, x, y) };
        if self.last_ime_screen_target == Some((hwnd, screen_x, screen_y)) {
            return;
        }
        // SAFETY：`hwnd` 已确认存活；主窗口还有 lifecycle 身份校验，弹层则由
        // `popup_surface` 唯一持有。函数只读取两个坐标值，不持有裸指针。
        let applied = unsafe { crate::ime::try_set_composition_position(hwnd, x, y) };
        if let Some((applied_screen_x, applied_screen_y)) = applied {
            self.last_ime_target = Some((hwnd, x, y));
            self.last_ime_screen_target = Some((hwnd, applied_screen_x, applied_screen_y));
            self.ime_target_applications = self.ime_target_applications.wrapping_add(1);
        } else {
            // 不缓存失败坐标，并清掉旧缓存：下一帧同一 anchor 会再次提交。
            self.last_ime_target = None;
            self.last_ime_screen_target = None;
        }
    }

    /// 把当前焦点控件的只读文本存储快照与几何同步到 TSF。
    ///
    /// `begin_frame` 为真时推进 TSF 帧边界并广播 effect；事件边界传 `false`，
    /// 让已应用的替换在帧过期判定之前确认在途请求，但不在事件中途 flush。
    /// 树内焦点与 OS 焦点不一致时不猜测来源，直接解除本 owner 的 TSF 焦点。
    fn sync_tsf_for_tree(&mut self, tree: &mut UiTree, begin_frame: bool) {
        if !self.is_live_own() {
            return;
        }
        let popup_snapshot = native_popup_ime_snapshot(tree);
        let popup_entry = match (&popup_snapshot.plan, popup_snapshot.focus_owner.as_ref()) {
            (NativePopupSyncPlan::ShowStack(target), Some(PopupFocusOwner::Popup(id)))
                if target.layers.iter().any(|layer| &layer.id == id) =>
            {
                self.popup_surfaces.get(id)
            }
            _ => None,
        };
        let surface = popup_entry.map(|entry| PopupImeSurfaceFacts {
            id: entry.id(),
            generation: entry.generation,
            alive: entry.surface.identity_alive(),
            keyboard_focused: entry.keyboard_focused(),
            rect: entry.rect,
        });
        let route = plan_tsf_source_route(
            &popup_snapshot.plan,
            popup_snapshot.focus_owner.as_ref(),
            surface,
        );
        let (source_hwnd, popup_rect) = match route {
            TsfSourceRoute::Main => (self.hwnd, None),
            TsfSourceRoute::Popup { rect } => {
                let Some(entry) = popup_entry else {
                    crate::ime::tsf_deactivate_owner(self.hwnd as isize);
                    return;
                };
                (entry.hwnd(), Some(rect))
            }
            TsfSourceRoute::Deactivate => {
                crate::ime::tsf_deactivate_owner(self.hwnd as isize);
                return;
            }
        };
        let actual_focus = unsafe { GetFocus() };
        if actual_focus != source_hwnd {
            // 树内焦点与 OS 实际焦点处于过渡帧（例如弹层刚创建或正在关闭）：
            // 先解除 TSF 焦点，避免把新控件快照挂到旧窗口来源上。
            crate::ime::tsf_deactivate_owner(self.hwnd as isize);
            return;
        }
        let Some(epoch) = ensure_ime_source(self.hwnd, source_hwnd) else {
            return;
        };
        let capabilities = TextStoreCapabilities::READ_ONLY_SURROUNDING
            .with_delete_surrounding_text(true)
            .with_caret_rect(true);
        let focus_id = tree.focus().map(str::to_owned);
        let mut snapshot = tree.focused_ime_text_store_snapshot(capabilities);
        if let Some(selection) =
            crate::ime::tsf_take_pending_selection(self.hwnd as isize, source_hwnd as isize, epoch)
        {
            let matches_snapshot = selection.focus_id.as_deref() == focus_id.as_deref()
                && snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.revision() == selection.revision
                        && snapshot.is_editable()
                        && snapshot.capabilities().selection
                        && selection.anchor >= snapshot.window_start()
                        && selection.anchor <= snapshot.window_end()
                        && selection.focus >= snapshot.window_start()
                        && selection.focus <= snapshot.window_end()
                });
            if matches_snapshot {
                let _ = tree.dispatch(&y901_ui::UiEvent::SetTextSelection {
                    anchor: selection.anchor,
                    focus: selection.focus,
                });
                // 控件可能夹紧或吸附选区；回写 TSF 的必须是修改后的真实快照。
                snapshot = tree.focused_ime_text_store_snapshot(capabilities);
            }
        }
        let caret_rect = tree.focused_ime_caret_rect().and_then(|rect| {
            let local = match popup_rect {
                Some(popup_rect) => {
                    Rect::new(rect.x - popup_rect.x, rect.y - popup_rect.y, rect.w, rect.h)
                }
                None => rect,
            };
            crate::ime::tsf_caret_screen_rect(source_hwnd as isize, local)
        });
        let screen_ext = crate::ime::tsf_screen_rect_for_window(source_hwnd as isize);
        crate::ime::tsf_sync_document(crate::ime::TsfSync {
            owner: self.hwnd as isize,
            source: source_hwnd as isize,
            epoch,
            focus_id: focus_id.as_deref(),
            snapshot,
            caret_rect,
            screen_ext,
            begin_frame,
        });
    }

    /// 框架内部焦点变化时取消系统 IME 组合。
    ///
    /// 这条路径处理的是**同一个顶层 HWND** 内的控件切换。窗口级失焦仍走
    /// `WM_KILLFOCUS` + `clear_ime_owner_if_source`（并补发空 `Compose`），
    /// 两者不能互相替代。
    ///
    /// 不是每次控件切焦都需要 `SetFocus(NULL)`/恢复：按钮→按钮这类非文本切换
    /// 只需清框架状态并推进世代。只有旧焦点是文本类角色、取消前仍有组字，
    /// 或上一轮恢复失败（pending）时才做焦点环。
    fn cancel_ime_on_focus_change(&mut self, tree: &UiTree) {
        let focus = tree.focus();
        let same_focus = self.last_ime_focus.as_deref() == focus;
        if should_skip_ime_focus_change(same_focus, self.ime_focus_restore_pending) {
            return;
        }
        let Some(old_focus) = self.last_ime_focus.as_deref() else {
            // 首次观察焦点：没有“旧焦点”，只记录，不取消。
            self.last_ime_focus = focus.map(str::to_owned);
            return;
        };
        let old_focus_is_text = widget_is_ime_text(tree, old_focus);
        let ime_active = self.with_live_shared(false, |shared| shared.ime.active);
        let needs_cycle = needs_ime_focus_cycle(
            self.ime_focus_restore_pending,
            old_focus_is_text,
            ime_active,
        );
        let target = self.keyboard_focus_target();
        if focus != Some(old_focus) {
            crate::ime::tsf_prepare_focus_change(self.hwnd as isize, target as isize);
        }
        let restore = if needs_cycle {
            // SAFETY：目标 HWND 来自当前存活主窗口或已应用原生弹层，本函数在
            // 窗口自己的 UI 线程、after_event/after_frame 中调用。
            if !crate::ime::tsf_source_is_owned(self.hwnd as isize, target as isize) {
                let _accepted = unsafe { crate::ime::cancel_composition(target) };
            }
            // 微软拼音走 TSF 时，IMM32 兼容层的 CPS_CANCEL 只清组合串，自绘的
            // `SoPY_Comp` 候选窗仍会留在屏幕上。自定义控件共用同一个 HWND，系统
            // 看不到"控件级"焦点变化；这里做一次同线程的键盘焦点摘除/恢复，让
            // TSF 收到真实失焦并收起候选 UI，再把焦点还给当前 HWND。
            if self.ime_focus_restore_pending || unsafe { GetFocus() } == target {
                self.ime_focus_restore_pending = true;
                unsafe {
                    SetFocus(std::ptr::null_mut());
                }
                if unsafe { GetFocus() }.is_null() {
                    self.apply_keyboard_focus_target(target)
                } else {
                    Err("SetFocus(NULL) 后焦点仍未摘除".to_string())
                }
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        with_shared(self.hwnd, (), |shared| shared.ime.invalidate_focus());
        self.last_ime_target = None;
        self.last_ime_screen_target = None;
        match restore {
            Ok(()) => {
                self.ime_focus_restore_pending = false;
                self.last_ime_focus = focus.map(str::to_owned);
            }
            Err(err) => {
                eprintln!("[y901] IME 切焦后恢复键盘焦点失败（下一帧重试）：{err}");
            }
        }
    }

    /// 在原生弹层模式下消费 `NativePopupStack.ime_anchor`。
    ///
    /// 关键时序：runtime 是 `after_frame` → `render`，新弹层表面要到 render
    /// 才创建。若本帧候选 owner 是弹层但表面/id/generation/焦点尚未就绪，
    /// 必须保留 pending 且不得调用 Host（Host 会消费 pending），下一帧再提交。
    ///
    /// P1a 边界：只有 Main 或**当前原生表面**的 owner 会被提交。模态/下层
    /// Overlay popup 没有原生表面，owner 不是 Main 时只保留 pending，绝不把
    /// owner-local 坐标投影到主窗口；这类 owner 留待后续 Overlay IME 切片。
    fn apply_pending_ime_for_native_stack(
        &mut self,
        tree: &mut UiTree,
        host: &mut dyn y901_runtime::Host,
        dismissed: bool,
    ) {
        let snapshot = native_popup_ime_snapshot(tree);
        let requested: Vec<String> = match &snapshot.plan {
            NativePopupSyncPlan::ShowStack(target) => {
                target.layers.iter().map(|layer| layer.id.clone()).collect()
            }
            _ => Vec::new(),
        };
        let lost_native = self.last_requested_native_popup_ids.as_slice() != requested.as_slice();
        let transition = dismissed || lost_native;

        // 只有合法 ShowStack 中的顶部 id 才能命中表面表；FailClosed/Modal/
        // NoSurface 时即使旧表中还有对象，也绝不能把 owner-local 坐标投过去。
        let ime_popup_entry = match (&snapshot.plan, snapshot.ime_anchor.as_ref()) {
            (
                NativePopupSyncPlan::ShowStack(target),
                Some(PopupImeAnchor {
                    owner: PopupFocusOwner::Popup(id),
                    ..
                }),
            ) if target.layers.iter().any(|layer| &layer.id == id) => self.popup_surfaces.get(id),
            _ => None,
        };
        let applied = ime_popup_entry.map(|entry| AppliedNativePopupSurface {
            id: entry.id().to_string(),
            generation: entry.generation,
        });
        let surface_id = ime_popup_entry.map(|entry| entry.id());
        let surface_alive = ime_popup_entry.is_some_and(|entry| entry.surface.identity_alive());
        let keyboard_focused = ime_popup_entry.is_some_and(|entry| entry.keyboard_focused());

        let target = plan_popup_ime_target(
            snapshot.ime_anchor.as_ref(),
            snapshot.focus_owner.as_ref(),
            snapshot.generation,
            applied.as_ref(),
            surface_id,
            surface_alive,
            keyboard_focused,
        );

        match target {
            PopupImeTarget::Main { x, y } => {
                let _ = tree.take_pending_ime();
                self.submit_ime_target(self.hwnd, x, y);
            }
            PopupImeTarget::Popup { id, x, y } => {
                let hwnd = match self.popup_surfaces.get(&id) {
                    Some(entry) if entry.surface.identity_alive() => entry.hwnd(),
                    _ => {
                        // 计划和表面之间没有消息循环，不应发生；保留 pending。
                        self.last_requested_native_popup_ids = requested;
                        return;
                    }
                };
                let _ = tree.take_pending_ime();
                self.submit_ime_target(hwnd, x, y);
            }
            PopupImeTarget::WaitForSurface | PopupImeTarget::WaitForFocus => {
                // 保留 pending；尤其不能调用 Host，否则 pending 会被提前消费。
            }
            PopupImeTarget::Ignore => {
                if transition {
                    // 关闭/切换帧不调用 Host：缓存型 Host 会把旧坐标重新提交。
                    // 若最后一个可见浮层已经关闭，同帧主树新候选是安全的
                    //（经过 prune 后剩余 pending 只可能来自 Main），可直接提交。
                    let pending = tree.take_pending_ime();
                    if !has_visible_popups(tree) {
                        if let Some(pos) = pending {
                            self.submit_ime_target(self.hwnd, pos.x, pos.y);
                        }
                    }
                } else if let Some((x, y)) = host.ime_position(tree) {
                    // 非原生弹层或无候选点的稳定帧保留旧 Host 路径。
                    self.submit_ime_target(self.hwnd, x, y);
                }
            }
        }
        self.last_requested_native_popup_ids = requested;
    }

    /// 真正关闭窗口并销毁 HWND（兼容旧 API）。
    ///
    /// 与"用户点了标题栏 X"的区别（审计 #4）：
    /// - 点 X → `WM_CLOSE` → 只投递 [`y901_runtime::RawEvent::Close`]，**窗口仍然存在**。
    ///   Host 由 `on_close_request` 否决或批准；批准后由调用方（或 `Drop` 兜底）
    ///   在 `run_loop` 返回后销毁窗口。
    /// - 本方法 → `DestroyWindow`：立即销毁，随后 `WM_DESTROY` / `WM_NCDESTROY`
    ///   照常走清理（表项移除、置位共享 destroyed 标记）。
    ///
    /// 幂等且防复用：先查共享 destroyed 标记；已销毁时**连 `IsWindow` 都不调用**，
    /// 避免旧 `Window` 对象在 HWND 被系统复用后误销毁新窗口。
    ///
    /// 为什么不能也在 `WM_CLOSE` 里同步销毁：那样宿主"问你确定要退出吗"的对话框会
    /// 在窗口已经消失之后才弹出来 —— 也没法取消。
    pub fn close(&self) {
        if let Err(err) = self.try_close() {
            eprintln!("[y901] Window::close 失败：{err}");
        }
    }

    /// 可诊断版本的关闭：成功返回 `Ok(())`，系统明确报告窗口仍存活时返回
    /// `Err`；失败时生命周期与表项保持不变，允许调用方重试或走 Drop 兜底。
    ///
    /// 对已销毁的旧对象是幂等空操作。若 HWND 已被复用，只收口本对象的
    /// 生命周期，不会对复用后的 HWND 调用任何 raw Win32 销毁函数。
    pub fn try_close(&self) -> Result<(), String> {
        self.destroy_hwnd("Window::try_close").map(|_| ())
    }

    /// 销毁并收口生命周期；返回结果区分“已收口”和“身份已不属于本对象”。
    fn destroy_hwnd(&self, context: &str) -> Result<DestroyHwndOutcome, String> {
        // Keep the UIA bridge alive across `DestroyWindow`: a failed destroy
        // leaves the HWND alive and must not silently lose accessibility.
        // AccessKit's subclass proc marks the window destroyed synchronously
        // on `WM_NCDESTROY`, so shutting down after a successful destroy is a
        // no-op for its uninstall path.
        #[cfg(feature = "a11y")]
        {
            let bridge = self.a11y.borrow_mut().take();
            match destroy_window_hwnd(self.hwnd, &self.lifecycle, context) {
                Ok(outcome) => {
                    if let Some(bridge) = bridge {
                        // The HWND-identity fallback can finalize a handle that
                        // never delivered `WM_NCDESTROY` to our subclass. Guard
                        // the cleanup so it cannot panic after the destroy
                        // itself already succeeded.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                            bridge.shutdown();
                        }));
                    }
                    Ok(outcome)
                }
                Err(error) => {
                    if let Some(bridge) = bridge {
                        *self.a11y.borrow_mut() = Some(bridge);
                    }
                    Err(error)
                }
            }
        }
        #[cfg(not(feature = "a11y"))]
        {
            destroy_window_hwnd(self.hwnd, &self.lifecycle, context)
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // 弹层表面依赖主窗口句柄，必须先于主后端与 HWND 释放。
        self.discard_native_popup_surfaces();
        // 先释放后端（D3D11 设备 / 交换链 / COM 引用）。
        self.backend = None;
        // **兜底：异常路径下 HWND 可能还在**。
        //
        // 正常路径：Host 批准关闭 → `run_loop` 返回 → `Window` drop → `DestroyWindow`；
        // `WM_NCDESTROY` 之后 `IsWindow` 返回 0，**不会重复销毁**。
        // 异常路径：`run_loop` 返回 `Err`（比如渲染器初始化失败后提前返回）→ 窗口还活着，
        // 不销毁就会**泄漏 HWND + `WindowShared` 表项**（表项靠 `WM_NCDESTROY` 清）。
        //
        // 复用与 `close` 相同的身份校验/诊断路径。系统报告窗口仍存活时
        // 必须保留生命周期与表项，不能把失败伪装成已销毁。
        let outcome = self.destroy_hwnd("Window::drop");
        // **仅在模拟失败时打印**：正常路径下不应污染 stderr。
        // 这行是"兜底真的跑了”的唯一直接证据。
        if std::env::var_os("Y901_SIMULATE_RENDER_FAIL").is_some() {
            eprintln!("[diag] Drop 兜底 DestroyWindow 结果：{outcome:?}");
        }
        match outcome {
            Ok(DestroyHwndOutcome::Destroyed) => {}
            Ok(DestroyHwndOutcome::NotOwned) => {
                eprintln!(
                    "[y901] Window::drop 跳过销毁：HWND 身份已不属于本对象（hwnd=0x{:X}, generation={}）",
                    self.hwnd as isize, self.lifecycle.generation
                );
            }
            Err(err) => {
                eprintln!(
                    "[y901] Window::drop 兜底销毁失败（hwnd=0x{:X}, generation={}）：{err}",
                    self.hwnd as isize, self.lifecycle.generation
                );
            }
        }
    }
}

#[cfg(test)]
mod key_filter_tests {
    use super::{duplicate_char_for_vk, is_duplicate_char};

    /// Enter：WM_KEYDOWN(VK_RETURN) 紧接着的 WM_CHAR(0x0D) 必须被丢弃。
    #[test]
    fn enter_key_does_not_double_fire() {
        assert!(
            is_duplicate_char(0x0D, '\r'),
            "Enter 的 WM_CHAR(\\r) 是重复投递，必须丢弃"
        );
    }

    /// Tab：同上（0x09）。
    #[test]
    fn tab_key_does_not_double_fire() {
        assert!(is_duplicate_char(0x09, '\t'));
    }

    /// Backspace / Escape 同样只保留 WM_KEYDOWN 那一次。
    #[test]
    fn backspace_and_escape_do_not_double_fire() {
        assert!(is_duplicate_char(0x08, '\u{8}'));
        assert!(is_duplicate_char(0x1B, '\u{1b}'));
        assert!(
            is_duplicate_char(0x20, ' '),
            "空格的 WM_CHAR 已由 Key::Char(' ') 处理，必须丢弃"
        );
    }

    /// 可打印字符不受影响：字母键的 WM_CHAR 必须照常投递。
    #[test]
    fn printable_char_still_fires() {
        // 'A' = VK 0x41，WM_CHAR 给 'a'
        assert!(!is_duplicate_char(0x41, 'a'), "字母键的 WM_CHAR 不能被丢弃");
        // 没有前置 WM_KEYDOWN 时，任何字符都照常投递
        assert!(!is_duplicate_char(0, '\r'));
        // 键码与字符不匹配时不丢弃（例如按 Enter 但 WM_CHAR 是别的字符）
        assert!(!is_duplicate_char(0x0D, 'x'));
    }

    /// 映射表只覆盖会产生重复文本的键，其余返回 None。
    #[test]
    fn only_duplicate_char_keys_are_mapped() {
        assert_eq!(duplicate_char_for_vk(0x0D), Some('\r'));
        assert_eq!(duplicate_char_for_vk(0x09), Some('\t'));
        assert_eq!(duplicate_char_for_vk(0x20), Some(' '));
        assert_eq!(duplicate_char_for_vk(0x41), None);
    }
}

#[cfg(test)]
mod caption_tests {
    use super::{client_size_from_dip, Options, Window};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};

    #[test]
    fn window_caption_uses_options_title() {
        let options = Options::new("Y901 标题回归", 220, 140);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();

        // SAFETY: hwnd 来自仍然存活的 Window；查询只读窗口标题，不转移所有权。
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        assert!(len > 0, "WM_NCCREATE 默认处理丢失后标题长度应为 0");

        let mut buffer = vec![0u16; len as usize + 1];
        // SAFETY: buffer 容量足够，hwnd 生命周期由 window 保证。
        let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        assert_eq!(copied, len);
        assert_eq!(
            String::from_utf16_lossy(&buffer[..copied as usize]),
            options.title()
        );

        // 创建/显示后的客户区必须与 `Options` 的 DIP 尺寸和有效 scale 对齐；
        // `handle()` 与 `viewport()` 必须报告同一个物理客户区。
        let expected =
            client_size_from_dip(options.width(), options.height(), window.handle().scale());
        assert_eq!(
            window.viewport(),
            expected,
            "ShowWindow 后客户区必须回到 round(DIP × scale)"
        );
        assert_eq!(
            window.handle().size(),
            window.viewport(),
            "WindowHandle 尺寸必须与 viewport 一致"
        );
    }
}

#[cfg(test)]
mod repaint_request_tests {
    use super::{request_full_redraw, take_full_redraw, test_drop_shared, test_seed_shared};

    /// "整窗重绘请求是一次性"——现在按 `hwnd` 分桶，用伪造句柄验证，
    /// 不需要真 D3D 窗口。
    #[test]
    fn repaint_request_is_one_shot() {
        let fake = 0xDEAD_usize as isize;
        test_seed_shared(fake);
        let hwnd = fake as *mut core::ffi::c_void;

        let _ = take_full_redraw(hwnd);
        assert!(!take_full_redraw(hwnd), "初始应无请求");

        request_full_redraw(hwnd);
        assert!(take_full_redraw(hwnd), "置位后第一次取走必须为 true");
        assert!(!take_full_redraw(hwnd), "取走后再取必须为 false（一次性）");

        request_full_redraw(hwnd);
        request_full_redraw(hwnd);
        assert!(take_full_redraw(hwnd));
        assert!(!take_full_redraw(hwnd));

        test_drop_shared(fake);
    }
}

#[cfg(test)]
mod lifecycle_lookup_tests {
    use super::{
        cleanup_partial_window, destroy_window_hwnd, take_shared_if_lifecycle, with_own_shared,
        with_table, DestroyHwndOutcome, WakeHandle, WindowLifecycle, WindowShared,
        TEST_FAIL_NEXT_DESTROY,
    };
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    static DESTROY_INJECTION_LOCK: Mutex<()> = Mutex::new(());

    fn seed_shared(fake: isize, lifecycle: &Arc<WindowLifecycle>) {
        with_table(|map| {
            let mut shared = WindowShared::new();
            shared.lifecycle = Arc::clone(lifecycle);
            map.insert(fake, shared);
        });
    }

    fn table_lifecycle(fake: isize) -> Option<Arc<WindowLifecycle>> {
        with_table(|map| map.get(&fake).map(|shared| Arc::clone(&shared.lifecycle)))
    }

    fn drop_fake(fake: isize) {
        with_table(|map| {
            map.remove(&fake);
        });
    }

    /// HWND 复用后，旧对象的 Arc 生命周期不能命中新窗口的表项。
    #[test]
    fn hwnd_reuse_requires_matching_lifecycle() {
        let fake = 0x5A5A_usize as isize;
        let old = Arc::new(WindowLifecycle::new());
        let new = Arc::new(WindowLifecycle::new());
        seed_shared(fake, &new);
        let hwnd = fake as *mut core::ffi::c_void;

        assert_eq!(with_own_shared(hwnd, &old, 0usize, |_| 1), 0);
        assert_eq!(with_own_shared(hwnd, &new, 0usize, |_| 1), 1);
        assert!(
            take_shared_if_lifecycle(hwnd, &old).is_none(),
            "旧生命周期不得移除新窗口表项"
        );
        assert!(with_table(|map| map.contains_key(&fake)));
        assert!(
            take_shared_if_lifecycle(hwnd, &new).is_some(),
            "匹配生命周期才允许认领"
        );
        assert!(!with_table(|map| map.contains_key(&fake)));
    }

    /// WakeHandle 不能只凭裸 HWND 唤醒复用后的新窗口。
    #[test]
    fn wake_handle_rejects_reused_or_destroyed_window() {
        let fake = 0x5A5F_usize as isize;
        let old = Arc::new(WindowLifecycle::new());
        let new = Arc::new(WindowLifecycle::new());
        seed_shared(fake, &new);

        let wake = WakeHandle {
            hwnd: fake as *mut core::ffi::c_void,
            lifecycle: Arc::clone(&old),
        };
        assert!(
            !wake.owns_live_window(),
            "旧生命周期不得命中复用后的新窗口表项"
        );

        old.destroyed.store(true, Ordering::SeqCst);
        assert!(!wake.owns_live_window(), "已销毁窗口不得再被唤醒");

        drop_fake(fake);
    }

    /// 身份不匹配时 `destroy_window_hwnd` 不得触碰 HWND；只能把旧对象
    /// 标记为 destroyed，并保留新窗口的表项与生命周期。
    #[test]
    fn destroy_identity_mismatch_never_touches_reused_hwnd() {
        let fake = 0x5A5B_usize as isize;
        let old = Arc::new(WindowLifecycle::new());
        let new = Arc::new(WindowLifecycle::new());
        seed_shared(fake, &new);
        let hwnd = fake as *mut core::ffi::c_void;

        let outcome = destroy_window_hwnd(hwnd, &old, "identity mismatch test");
        assert_eq!(outcome, Ok(DestroyHwndOutcome::NotOwned));
        assert!(
            old.destroyed.load(Ordering::SeqCst),
            "旧对象必须收口，避免后续 close/drop 再尝试"
        );
        assert!(
            !new.destroyed.load(Ordering::SeqCst),
            "新窗口生命周期不得被旧对象污染"
        );
        let current = table_lifecycle(fake).expect("新窗口表项必须保留");
        assert!(Arc::ptr_eq(&current, &new));
        assert_eq!(with_own_shared(hwnd, &new, 0usize, |_| 1), 1);

        drop_fake(fake);
    }

    /// 建窗失败清理必须按生命周期认领；旧身份不能删除后来者的表项。
    #[test]
    fn pending_cleanup_requires_matching_lifecycle() {
        let fake = 0x5A5C_usize as isize;
        let old = Arc::new(WindowLifecycle::new());
        let new = Arc::new(WindowLifecycle::new());
        seed_shared(fake, &new);
        let hwnd = fake as *mut core::ffi::c_void;

        cleanup_partial_window(hwnd, &old);
        assert!(old.destroyed.load(Ordering::SeqCst));
        assert!(!new.destroyed.load(Ordering::SeqCst));
        let current = table_lifecycle(fake).expect("旧身份不得移除新表项");
        assert!(Arc::ptr_eq(&current, &new));

        cleanup_partial_window(hwnd, &new);
        assert!(new.destroyed.load(Ordering::SeqCst));
        assert!(
            !with_table(|map| map.contains_key(&fake)),
            "匹配身份才允许移除表项"
        );
    }

    /// DestroyWindow 失败时，生命周期与表项都必须保留，便于 retry / Drop。
    #[test]
    fn close_failure_preserves_lifecycle_and_table() {
        let _guard = DESTROY_INJECTION_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let fake = 0x5A5D_usize as isize;
        let lifecycle = Arc::new(WindowLifecycle::new());
        seed_shared(fake, &lifecycle);
        let hwnd = fake as *mut core::ffi::c_void;

        TEST_FAIL_NEXT_DESTROY.store(true, Ordering::SeqCst);
        let err = destroy_window_hwnd(hwnd, &lifecycle, "close failure test")
            .expect_err("注入的 DestroyWindow 失败必须返回 Err");
        assert!(err.contains("模拟 DestroyWindow 失败"));
        assert!(
            !lifecycle.destroyed.load(Ordering::SeqCst),
            "失败时不得把仍存活的窗口标记为已销毁"
        );
        let current = table_lifecycle(fake).expect("失败时表项必须保留");
        assert!(Arc::ptr_eq(&current, &lifecycle));
        assert!(
            !TEST_FAIL_NEXT_DESTROY.load(Ordering::SeqCst),
            "注入标志是一次性的，失败返回时已消费"
        );

        drop_fake(fake);
    }

    /// 表项缺失时不能裸调用 DestroyWindow，也不能伪报回收成功。
    #[test]
    fn missing_table_is_reported_without_raw_destroy() {
        let fake = 0x5A5E_usize as isize;
        let lifecycle = Arc::new(WindowLifecycle::new());
        let hwnd = fake as *mut core::ffi::c_void;

        let err = destroy_window_hwnd(hwnd, &lifecycle, "missing table test")
            .expect_err("表项缺失必须返回可诊断错误");
        assert!(err.contains("表项缺失"), "实得：{err}");
        assert!(err.contains("未调用 DestroyWindow"), "实得：{err}");
        assert!(
            lifecycle.destroyed.load(Ordering::SeqCst),
            "旧生命周期仍须收口，避免后续对象再尝试"
        );
        assert!(!with_table(|map| map.contains_key(&fake)));
    }
}

#[cfg(test)]
mod platform_lifecycle_tests {
    use super::PlatformLifecycleState;
    use y901_runtime::LifecycleEvent;

    #[test]
    fn active_axis_emits_only_on_transitions() {
        let mut state = PlatformLifecycleState::new();
        assert_eq!(state.set_active(true), None, "初始已激活，不重复上报");
        assert_eq!(state.set_active(false), Some(LifecycleEvent::Deactivated));
        assert_eq!(state.set_active(false), None, "重复失活必须去重");
        assert_eq!(state.set_active(true), Some(LifecycleEvent::Activated));
        assert_eq!(state.set_active(true), None, "重复激活必须去重");
    }

    #[test]
    fn suspended_axis_is_independent_from_active_axis() {
        let mut state = PlatformLifecycleState::new();
        assert_eq!(state.set_active(false), Some(LifecycleEvent::Deactivated));
        assert_eq!(state.set_suspended(true), Some(LifecycleEvent::Suspended));
        assert_eq!(state.set_suspended(true), None);
        assert_eq!(state.set_active(true), Some(LifecycleEvent::Activated));
        assert_eq!(state.set_suspended(false), Some(LifecycleEvent::Resumed));
        assert_eq!(state.set_suspended(false), None);
    }
}

#[cfg(test)]
mod char_filter_tests {
    use super::CharFilter;

    /// Enter：KEYDOWN(VK_RETURN) 后紧跟的 CHAR('\r') 必须被丢弃，只投递一次。
    #[test]
    fn enter_key_does_not_double_fire() {
        let mut f = CharFilter::default();
        f.on_key_down(0x0D);
        assert_eq!(f.on_char('\r'), None, "Enter 的 WM_CHAR 是重复投递");
    }

    /// Tab：同上（0x09）。终端里按 Tab 应只收到一次。
    #[test]
    fn tab_key_does_not_double_fire() {
        let mut f = CharFilter::default();
        f.on_key_down(0x09);
        assert_eq!(f.on_char('\t'), None);
    }

    /// Backspace / Escape 同样只保留 WM_KEYDOWN 那一次。
    #[test]
    fn backspace_and_escape_do_not_double_fire() {
        let mut f = CharFilter::default();
        f.on_key_down(0x08);
        assert_eq!(f.on_char('\u{8}'), None);

        let mut f = CharFilter::default();
        f.on_key_down(0x1B);
        assert_eq!(f.on_char('\u{1b}'), None);
    }

    /// 可打印字符不受影响。
    #[test]
    fn printable_char_still_fires() {
        let mut f = CharFilter::default();
        f.on_key_down(0x41); // 'A'
        assert_eq!(f.on_char('a'), Some('a'), "字母键的 WM_CHAR 必须投递");

        // 没有前置 KEYDOWN（例如 IME 直接送字符）
        let mut f = CharFilter::default();
        assert_eq!(f.on_char('中'), Some('中'));
    }

    /// 键码只对紧随其后的那一个字符生效（不能影响后续输入）。
    #[test]
    fn key_state_is_consumed_by_exactly_one_char() {
        let mut f = CharFilter::default();
        f.on_key_down(0x0D);
        assert_eq!(f.on_char('\r'), None);
        // 下一个字符与上一次按键无关，必须投递
        assert_eq!(f.on_char('\r'), Some('\r'));
    }

    /// 键码与字符不匹配时不丢弃。
    #[test]
    fn mismatched_key_and_char_still_delivers() {
        let mut f = CharFilter::default();
        f.on_key_down(0x0D); // 用户按的是 Enter
        assert_eq!(f.on_char('x'), Some('x'));
    }
}

#[cfg(test)]
mod wndproc_sequence_tests {
    use super::{handle_wm_msg, CharFilter, RawEvent, WM_CHAR, WM_KEYDOWN};
    use y901_ui::Modifiers;

    /// Enter：KEYDOWN(VK_RETURN) 产出 KeyDown，紧随的 CHAR(0x0D) 被丢掉。
    /// 这是 P0-3 的端到端断言（走与 wndproc 相同的纯函数）。
    #[test]
    fn enter_key_produces_exactly_one_event() {
        let mut f = CharFilter::default();
        let first = handle_wm_msg(WM_KEYDOWN, 0x0D, 0, Modifiers::default(), &mut f);
        let second = handle_wm_msg(WM_CHAR, 0x0D, 0, Modifiers::default(), &mut f);

        assert!(
            matches!(first, Some(RawEvent::KeyDown { .. })),
            "第一次应产出 KeyDown，实际 {first:?}"
        );
        assert!(
            second.is_none(),
            "紧随的 WM_CHAR(\\r) 必须被丢弃，实际 {second:?}"
        );
    }

    /// Tab：同上（0x09）。
    #[test]
    fn tab_key_produces_exactly_one_event() {
        let mut f = CharFilter::default();
        assert!(matches!(
            handle_wm_msg(WM_KEYDOWN, 0x09, 0, Modifiers::default(), &mut f),
            Some(RawEvent::KeyDown { .. })
        ));
        assert!(handle_wm_msg(WM_CHAR, 0x09, 0, Modifiers::default(), &mut f).is_none());
    }

    /// 可打印字符：KeyDown + Char 都投递（组件靠 Char 拿到实际字符）。
    #[test]
    fn printable_key_produces_keydown_and_char() {
        let mut f = CharFilter::default();
        assert!(matches!(
            handle_wm_msg(WM_KEYDOWN, 0x41, 0, Modifiers::default(), &mut f),
            Some(RawEvent::KeyDown { .. })
        ));
        assert!(matches!(
            handle_wm_msg(WM_CHAR, 0x61, 0, Modifiers::default(), &mut f),
            Some(RawEvent::Char { c: 'a' })
        ));
    }

    /// 与键盘无关的消息不产出事件。
    #[test]
    fn unrelated_message_yields_nothing() {
        let mut f = CharFilter::default();
        assert!(handle_wm_msg(0x000F, 0, 0, Modifiers::default(), &mut f).is_none());
        // WM_PAINT
    }

    /// 非法码点（代理区）不产出事件、也不 panic。
    #[test]
    fn invalid_codepoint_is_dropped() {
        let mut f = CharFilter::default();
        assert!(handle_wm_msg(WM_CHAR, 0xD800, 0, Modifiers::default(), &mut f).is_none());
    }

    /// 回归：非法/不完整代理项也必须消费前一条 `WM_KEYDOWN` 的去重状态。
    ///
    /// 触发条件：空格按下（`WM_KEYDOWN(' ')`）后收到非法 `WM_CHAR`，再收到
    /// 真正的空格 `WM_CHAR(' ')`。旧实现会在 `?` 处提前返回，留下
    /// `last_vk = VK_SPACE`，把下一次合法空格误判为重复并吞掉。
    #[test]
    fn invalid_wm_char_consumes_pending_key_state() {
        let mut f = CharFilter::default();
        assert!(matches!(
            handle_wm_msg(WM_KEYDOWN, 0x20, 0, Modifiers::default(), &mut f),
            Some(RawEvent::KeyDown { .. })
        ));
        assert!(
            handle_wm_msg(WM_CHAR, 0xD800, 0, Modifiers::default(), &mut f).is_none(),
            "高代理项单独到达时不得产出事件"
        );
        assert!(
            matches!(
                handle_wm_msg(WM_CHAR, 0x20, 0, Modifiers::default(), &mut f),
                Some(RawEvent::Char { c: ' ' })
            ),
            "非法 WM_CHAR 必须消费 last_vk，下一次合法空格仍要投递"
        );
    }

    /// 代理对策略：高代理缓存、低代理合并；孤立低代理丢弃。
    #[test]
    fn surrogate_pair_combines_to_scalar_value() {
        let mut f = CharFilter::default();
        assert!(handle_wm_msg(WM_CHAR, 0xD83D, 0, Modifiers::default(), &mut f).is_none());
        assert!(matches!(
            handle_wm_msg(WM_CHAR, 0xDE00, 0, Modifiers::default(), &mut f),
            Some(RawEvent::Char { c: '😀' })
        ));

        let mut f = CharFilter::default();
        assert!(
            handle_wm_msg(WM_CHAR, 0xDE00, 0, Modifiers::default(), &mut f).is_none(),
            "孤立低代理不是合法标量值"
        );
    }
}

#[cfg(test)]
mod dirty_plan_tests {
    use super::MAX_DIRTY_RECTS;
    use y901_ui::{DirtyRegion, Rect};

    /// 脏区碎片超过上限时必须退化成整窗重绘（返回 `None`）。
    #[test]
    fn too_many_dirty_rects_falls_back_to_full() {
        let mut d = DirtyRegion::default();
        for i in 0..(MAX_DIRTY_RECTS + 1) {
            // 彼此不相交、不包含（否则会被合并）
            d.add(Rect::new((i as f32) * 40.0, (i as f32) * 40.0, 10.0, 10.0));
        }
        // 上限已前移到 `DirtyRegion::add`：超过 16 块时直接 `full = true`。
        // 这比"先攒着、渲染时再退化"更彻底：攒的过程本身就是 O(n²)。
        assert!(d.is_full(), "碎片超过上限时应立即标记为整窗");
        assert!(
            super::plan_dirty_rects(&d).is_none(),
            "整窗脏区必须走整窗重绘路径"
        );
    }

    /// 等于上限时仍然走逐块路径（边界条件）。
    #[test]
    fn exactly_at_limit_still_partial() {
        let mut d = DirtyRegion::default();
        for i in 0..MAX_DIRTY_RECTS {
            d.add(Rect::new((i as f32) * 40.0, (i as f32) * 40.0, 10.0, 10.0));
        }
        let plan = super::plan_dirty_rects(&d).expect("等于上限时应走逐块");
        assert_eq!(plan.len(), MAX_DIRTY_RECTS);
    }

    /// `full` 状态返回 `None`（整窗）。
    #[test]
    fn full_region_returns_none() {
        let d = DirtyRegion::full();
        assert!(super::plan_dirty_rects(&d).is_none());
    }

    /// 空脏区返回 `None`（调用方会在 `Window::render` 里提前 return）。
    #[test]
    fn empty_region_returns_none() {
        let d = DirtyRegion::default();
        assert!(super::plan_dirty_rects(&d).is_none());
    }

    /// 真实重叠的脏区在 `DirtyRegion::add` 阶段就合并成并集，
    /// 因此后续提交计划里不可能出现彼此重叠的矩形。
    #[test]
    fn overlapping_dirty_rects_merge_before_submission_plan() {
        let mut d = DirtyRegion::default();
        d.add(Rect::new(10.0, 10.0, 40.0, 40.0));
        d.add(Rect::new(25.0, 20.0, 40.0, 40.0));

        assert!(!d.is_full(), "两块局部脏区的并集不应升级为整窗");
        assert_eq!(d.len(), 1, "真实重叠必须合并，否则实例流会被重复提交");

        let plan = super::plan_dirty_rects(&d).expect("合并后仍应走局部路径");
        assert_eq!(plan.len(), 1);
        let (left, top, right, bottom) = plan[0];
        assert!(
            left <= 10 && top <= 10 && right >= 65 && bottom >= 60,
            "合并后的脏区必须覆盖两块原矩形：{plan:?}"
        );
    }
}

#[cfg(feature = "desktop-debug")]
mod inspector_order_tests {
    /// Overlay 在 `tree.render` 之后无裁剪追加实例；局部帧升级整窗必须发生在
    /// 实例生成**之前**，否则升级前的局部实例流已按旧脏区裁剪完毕。
    #[test]
    fn overlay_full_frame_upgrade_happens_before_tree_render() {
        let src = include_str!("window.rs");
        let guard = src
            .find("if inspector_overlay.is_some()")
            .expect("Inspector overlay 整窗升级判断存在");
        let render = src
            .find("tree.render(backend);")
            .expect("D3D 主树渲染调用存在");
        assert!(
            guard < render,
            "Inspector overlay 的整窗升级必须放在 tree.render(backend) 之前"
        );
    }
}

// ============================ S1：四原语的 Win32 实现 ============================

impl y901_runtime::EventSource for Window {
    fn poll(&mut self, timeout_ms: u32) -> Vec<y901_runtime::RawEvent> {
        if !self.is_live_own() {
            self.lifecycle.destroyed.store(true, Ordering::SeqCst);
            self.forced_close = true;
            return vec![y901_runtime::RawEvent::Close];
        }
        if timeout_ms > 0 {
            let _ = self.wait_message(timeout_ms);
        }
        if !self.pump() {
            // 兼容旧 EventSource 调用方：保留原有关闭事件的观测语义，但
            // WM_QUIT / 本窗口已销毁都是不可否决的强制终止；`pump()` 已经
            // 置位 forced_close。先 drain 在遇到退出前已派发到队列的同轮事件，
            // 再追加 Close，避免旧路径丢输入或丢失终止状态。
            let mut events = self.drain_events();
            if !events
                .iter()
                .any(|event| matches!(event, y901_runtime::RawEvent::Close))
            {
                events.push(y901_runtime::RawEvent::Close);
            }
            return events;
        }
        self.drain_events()
    }

    fn waker(&self) -> std::sync::Arc<dyn y901_runtime::Waker> {
        struct W(crate::window::WakeHandle);
        impl y901_runtime::Waker for W {
            fn wake(&self) {
                self.0.wake();
            }
        }
        std::sync::Arc::new(W(self.wake_handle()))
    }
}

impl y901_runtime::Presenter for Window {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.require_live_own("调整窗口尺寸")?;
        self.viewport = (width.max(1), height.max(1));
        if let Some(soft) = self.soft.as_mut() {
            if soft.resize(width, height) {
                // 尺寸变了 = 帧缓冲被重建 → 整窗重绘（模块级函数）
                crate::window::request_full_redraw(self.hwnd);
            }
        }
        Ok(())
    }

    fn present(&mut self, pixels: &[u8], width: u32, height: u32) -> Result<(), String> {
        self.require_live_own("提交像素")?;
        let Some(soft) = self.soft.as_mut() else {
            return Err(
                "当前为 GPU（D3D11）后端：Presenter 只接受纯 CPU 像素（请用 --force-soft）"
                    .to_string(),
            );
        };
        let Some(expect) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return Err(format!("像素尺寸溢出：{width}x{height}x4"));
        };
        if pixels.len() != expect {
            return Err(format!(
                "像素长度 {} 与 {width}x{height}x4 = {expect} 不符",
                pixels.len()
            ));
        }
        soft.blit(pixels, width, height);
        if let Err(error) = gdi_present(self.hwnd, soft.pixels(), soft.width(), soft.height()) {
            crate::window::request_full_redraw(self.hwnd);
            return Err(format!("软件上屏失败：{error}；已请求整窗重绘"));
        }
        Ok(())
    }
}

/// 用 GDI `StretchDIBits` 把一帧 BGRA 像素贴到窗口客户区。
///
/// 为什么留在这里而不在 `y901-render`：这是 **Windows 的上屏手段**，
/// 渲染层只负责画像素（`SoftBackend::pixels()`），上屏归各平台。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GdiPresentError {
    /// DC 获取或单次 StretchDIBits 失败；下一帧重试可能恢复。
    Retryable(String),
    /// 尺寸、缓冲长度、范围等契约错误；重试不会修复。
    Fatal(String),
}

impl GdiPresentError {
    pub(crate) fn retryable(message: impl Into<String>) -> Self {
        Self::Retryable(message.into())
    }

    pub(crate) fn fatal(message: impl Into<String>) -> Self {
        Self::Fatal(message.into())
    }

    fn is_retryable(&self) -> bool {
        matches!(self, Self::Retryable(_))
    }

    fn message(&self) -> &str {
        match self {
            Self::Retryable(message) | Self::Fatal(message) => message,
        }
    }
}

impl std::fmt::Display for GdiPresentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

pub(crate) fn gdi_present(
    hwnd: HWND,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> Result<(), GdiPresentError> {
    let full = [(
        0,
        0,
        width.min(i32::MAX as u32) as i32,
        height.min(i32::MAX as u32) as i32,
    )];
    gdi_present_rects(hwnd, pixels, width, height, &full)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestGdiFailure {
    GetDc,
    Stretch,
    StretchSecond,
}

#[cfg(test)]
thread_local! {
    static TEST_GDI_FAILURE: std::cell::Cell<Option<TestGdiFailure>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn inject_test_gdi_failure(failure: TestGdiFailure) {
    TEST_GDI_FAILURE.with(|slot| slot.set(Some(failure)));
}

#[cfg(test)]
fn take_test_gdi_failure(failure: TestGdiFailure) -> bool {
    TEST_GDI_FAILURE.with(|slot| {
        if slot.get() == Some(failure) {
            slot.set(None);
            true
        } else {
            false
        }
    })
}

/// 只把指定设备像素矩形从 BGRA 帧缓冲贴到窗口。
///
/// 源矩形与目标矩形坐标一致：帧缓冲尺寸等于客户区，不做缩放。
/// 调用方传入的矩形应已裁剪；这里再裁剪一次，保证越界输入不会变成负宽高。
/// 返回 `Err` 表示 DC 获取或任一子块上屏失败；调用方必须保留脏区并重试。
pub(crate) fn gdi_present_rects(
    hwnd: HWND,
    pixels: &[u8],
    width: u32,
    height: u32,
    rects: &[(i32, i32, i32, i32)],
) -> Result<(), GdiPresentError> {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    // SAFETY: 在拥有窗口的线程上调用，hwnd 有效；DC 获取后立即释放。
    unsafe {
        let hdc = {
            #[cfg(test)]
            {
                if take_test_gdi_failure(TestGdiFailure::GetDc) {
                    std::ptr::null_mut()
                } else {
                    GetDC(hwnd)
                }
            }
            #[cfg(not(test))]
            {
                GetDC(hwnd)
            }
        };
        if hdc.is_null() {
            return Err(GdiPresentError::retryable("GetDC 失败：返回空 HDC"));
        }
        let result = gdi_present_rects_to_dc(hdc, pixels, width, height, rects);
        ReleaseDC(hwnd, hdc);
        result
    }
}

fn gdi_present_rects_to_dc(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    pixels: &[u8],
    width: u32,
    height: u32,
    rects: &[(i32, i32, i32, i32)],
) -> Result<(), GdiPresentError> {
    // 调用方必须传完整帧：每行 `width*4` 字节，总长严格等于 `width*height*4`。
    use windows_sys::Win32::Graphics::Gdi::{
        StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
    };
    if width == 0 || height == 0 {
        return Err(GdiPresentError::fatal(format!(
            "软件上屏尺寸非法：{width}x{height}（要求宽高均大于 0）"
        )));
    }
    let frame_stride = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| GdiPresentError::fatal(format!("软件上屏帧行宽溢出：width={width}")))?;
    let frame_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| GdiPresentError::fatal(format!("软件上屏帧长度溢出：{width}x{height}x4")))?;
    if pixels.len() != frame_len {
        return Err(GdiPresentError::fatal(format!(
            "软件上屏像素缓冲长度 {} 与 {width}x{height}x4={frame_len} 不符",
            pixels.len()
        )));
    }
    #[cfg(test)]
    let test_stretch_failure = TEST_GDI_FAILURE.with(|slot| {
        let failure = slot.get();
        if matches!(
            failure,
            Some(TestGdiFailure::Stretch | TestGdiFailure::StretchSecond)
        ) {
            slot.set(None);
            failure
        } else {
            None
        }
    });
    let mut packed = Vec::new();
    #[cfg(test)]
    let mut stretch_calls = 0u32;
    // SAFETY: `hdc` 由调用方保证有效；每个子 DIB 的源范围都会先做边界检查。
    unsafe {
        let clamped = clamp_dirty_rects(rects, (width, height));
        for (l, t, r, b) in clamped {
            let w = r - l;
            let h = b - t;
            let Some(byte_offset) = (t as usize)
                .checked_mul(width as usize)
                .and_then(|row| row.checked_mul(4))
                .and_then(|row| {
                    (l as usize)
                        .checked_mul(4)
                        .and_then(|col| row.checked_add(col))
                })
            else {
                return Err(GdiPresentError::fatal(format!(
                    "StretchDIBits 源偏移溢出：rect={l},{t},{w}x{h}"
                )));
            };
            let Some(row_bytes) = (w as usize).checked_mul(4) else {
                return Err(GdiPresentError::fatal(format!(
                    "StretchDIBits 矩形行宽溢出：rect={l},{t},{w}x{h}"
                )));
            };
            let Some(last_row_offset) = (h as usize)
                .checked_sub(1)
                .and_then(|rows| rows.checked_mul(frame_stride))
            else {
                return Err(GdiPresentError::fatal(format!(
                    "StretchDIBits 源长度溢出：rect={l},{t},{w}x{h}"
                )));
            };
            let Some(source_end) = byte_offset
                .checked_add(last_row_offset)
                .and_then(|end| end.checked_add(row_bytes))
            else {
                return Err(GdiPresentError::fatal(format!(
                    "StretchDIBits 源范围溢出：rect={l},{t},{w}x{h}"
                )));
            };
            if source_end > pixels.len() {
                return Err(GdiPresentError::fatal(format!(
                    "StretchDIBits 源范围越界：rect={l},{t},{w}x{h}，buffer={} bytes",
                    pixels.len()
                )));
            }
            // GDI 从 `biWidth` 推导源行步长；窄矩形直接切整帧缓冲并不连续，
            // 因此先按行打包成真正的 `w` 宽子 DIB。
            let full_width_rect = l == 0 && w as u32 == width;
            let source = if full_width_rect {
                pixels.as_ptr().add(byte_offset) as *const core::ffi::c_void
            } else {
                let Some(packed_len) = row_bytes.checked_mul(h as usize) else {
                    return Err(GdiPresentError::fatal(format!(
                        "StretchDIBits 子 DIB 长度溢出：rect={l},{t},{w}x{h}"
                    )));
                };
                packed.clear();
                if packed.try_reserve(packed_len).is_err() {
                    return Err(GdiPresentError::fatal(format!(
                        "StretchDIBits 子 DIB 分配失败：rect={l},{t},{w}x{h}"
                    )));
                }
                for row in 0..h as usize {
                    let start = byte_offset + row * frame_stride;
                    let end = start + row_bytes;
                    // `source_end` 已覆盖最后一行；中间行只会更小。
                    packed.extend_from_slice(&pixels[start..end]);
                }
                packed.as_ptr() as *const core::ffi::c_void
            };
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // 负高度 = 从上到下的子 DIB（与我们的行主序一致）
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            #[cfg(test)]
            let force_gdi_error = match test_stretch_failure {
                Some(TestGdiFailure::Stretch) => true,
                Some(TestGdiFailure::StretchSecond) => {
                    stretch_calls = stretch_calls.saturating_add(1);
                    stretch_calls == 2
                }
                _ => false,
            };
            #[cfg(not(test))]
            let force_gdi_error = false;
            let dib_ok = if force_gdi_error {
                windows_sys::Win32::Graphics::Gdi::GDI_ERROR
            } else {
                StretchDIBits(
                    hdc,
                    l,
                    t,
                    w,
                    h,
                    0,
                    0,
                    w,
                    h,
                    source,
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                )
            };
            if dib_ok == windows_sys::Win32::Graphics::Gdi::GDI_ERROR || dib_ok == 0 {
                return Err(GdiPresentError::retryable(format!(
                    "StretchDIBits 失败：GDI_ERROR/0（rect={l},{t},{w}x{h}）"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod present_sync_tests {
    use super::*;

    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn partial_gdi_blit_uses_top_down_source_rows() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel,
            ReleaseDC, SelectObject,
        };
        const W: usize = 6;
        const H: usize = 8;
        let pixel_color = |x: usize, y: usize| -> [u8; 4] {
            [
                (32 + y * 16 + x) as u8, // B
                (24 + y * 16 + x) as u8, // G
                (16 + y * 16 + x) as u8, // R
                255,
            ]
        };
        let mut pixels = vec![0u8; W * H * 4];
        for y in 0..H {
            for x in 0..W {
                let offset = (y * W + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&pixel_color(x, y));
            }
        }
        let expected_colorref = |x: usize, y: usize| -> u32 {
            let bgra = pixel_color(x, y);
            (bgra[2] as u32) | ((bgra[1] as u32) << 8) | ((bgra[0] as u32) << 16)
        };

        // SAFETY: 使用屏幕 DC 创建兼容内存 DC/位图；所有 GDI 对象在本测试内释放。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            assert!(!screen.is_null(), "GetDC(screen) 失败");
            let dc = CreateCompatibleDC(screen);
            assert!(!dc.is_null(), "CreateCompatibleDC 失败");
            let bitmap = CreateCompatibleBitmap(screen, W as i32, H as i32);
            assert!(!bitmap.is_null(), "CreateCompatibleBitmap 失败");
            let old = SelectObject(dc, bitmap);

            // 两个非对称案例：中间条带验证不能退回 `src_y = t`，贴底条带
            // 验证不能继续使用会变成 0 的全局 `height - b`。
            for rect in [(1, 1, 5, 4), (1, 5, 5, 8)] {
                gdi_present_rects_to_dc(dc, &pixels, W as u32, H as u32, &[rect])
                    .expect("局部 GDI 上屏");
                let (l, t, r, b) = rect;
                for y in t..b {
                    for x in l..r {
                        let actual = GetPixel(dc, x, y) & 0x00FF_FFFF;
                        let expected = expected_colorref(x as usize, y as usize);
                        assert_eq!(
                            actual,
                            expected,
                            "源坐标错误：目标 ({x},{y}) 应读到源 ({x},{y})，rect={rect:?}，实际 COLORREF=0x{actual:08x}"
                        );
                    }
                }
            }

            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    #[test]
    fn full_width_and_non_contiguous_rects_keep_outside_sentinels() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject,
            FillRect, GetDC, GetPixel, ReleaseDC, SelectObject,
        };
        const W: usize = 8;
        const H: usize = 8;
        const SENTINEL_COLORREF: u32 = 0x0033_2211;
        let pixel_color = |x: usize, y: usize| -> [u8; 4] {
            [
                (32 + y * 16 + x) as u8,
                (24 + y * 16 + x) as u8,
                (16 + y * 16 + x) as u8,
                255,
            ]
        };
        let expected_colorref = |x: usize, y: usize| -> u32 {
            let bgra = pixel_color(x, y);
            (bgra[2] as u32) | ((bgra[1] as u32) << 8) | ((bgra[0] as u32) << 16)
        };
        let mut pixels = vec![0u8; W * H * 4];
        for y in 0..H {
            for x in 0..W {
                let offset = (y * W + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&pixel_color(x, y));
            }
        }
        let rects = [
            (0, 1, W as i32, 3),
            (0, 5, W as i32, 8),
            (2, 3, 5, 5),
            (6, 3, 8, 5),
        ];
        let written_pixels: usize = rects
            .iter()
            .map(|&(l, t, r, b)| ((r - l) as usize) * ((b - t) as usize))
            .sum();
        let outside_pixels = W * H - written_pixels;
        eprintln!(
            "[win32-soft] 区域统计 written={written_pixels} outside_sentinel={outside_pixels}"
        );
        assert_eq!((written_pixels, outside_pixels), (50, 14));
        let in_rect = |x: i32, y: i32| {
            rects
                .iter()
                .any(|&(l, t, r, b)| x >= l && x < r && y >= t && y < b)
        };

        // SAFETY: 使用屏幕 DC 创建兼容内存 DC/位图；所有 GDI 对象在本测试内释放。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            assert!(!screen.is_null(), "GetDC(screen) 失败");
            let dc = CreateCompatibleDC(screen);
            assert!(!dc.is_null(), "CreateCompatibleDC 失败");
            let bitmap = CreateCompatibleBitmap(screen, W as i32, H as i32);
            assert!(!bitmap.is_null(), "CreateCompatibleBitmap 失败");
            let old = SelectObject(dc, bitmap);
            let brush = CreateSolidBrush(SENTINEL_COLORREF);
            assert!(!brush.is_null(), "CreateSolidBrush 失败");
            let fill_rect = RECT {
                left: 0,
                top: 0,
                right: W as i32,
                bottom: H as i32,
            };
            assert_ne!(FillRect(dc, &fill_rect, brush), 0, "FillRect 失败");
            DeleteObject(brush);

            gdi_present_rects_to_dc(dc, &pixels, W as u32, H as u32, &rects)
                .expect("全宽/非连续局部 GDI 上屏");

            for y in 0..H as i32 {
                for x in 0..W as i32 {
                    let actual = GetPixel(dc, x, y) & 0x00FF_FFFF;
                    let expected = if in_rect(x, y) {
                        expected_colorref(x as usize, y as usize)
                    } else {
                        SENTINEL_COLORREF
                    };
                    assert_eq!(
                        actual, expected,
                        "区域外哨兵或局部像素错误：({x},{y}) rects={rects:?}"
                    );
                }
            }

            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    #[test]
    fn half_frame_present_keeps_first_rect_and_full_retry_overwrites_it() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject,
            FillRect, GetDC, GetPixel, ReleaseDC, SelectObject,
        };
        const W: usize = 8;
        const H: usize = 8;
        const SENTINEL_COLORREF: u32 = 0x0033_2211;
        let rects = [(1, 1, 5, 4), (3, 5, 7, 8)];
        let pixel_color = |x: usize, y: usize| -> [u8; 4] {
            [
                (40 + y * 13 + x) as u8,
                (30 + y * 11 + x) as u8,
                (20 + y * 9 + x) as u8,
                255,
            ]
        };
        let expected_colorref = |x: usize, y: usize| -> u32 {
            let bgra = pixel_color(x, y);
            (bgra[2] as u32) | ((bgra[1] as u32) << 8) | ((bgra[0] as u32) << 16)
        };
        let mut pixels = vec![0u8; W * H * 4];
        for y in 0..H {
            for x in 0..W {
                let offset = (y * W + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&pixel_color(x, y));
            }
        }

        // SAFETY: 使用屏幕 DC 创建兼容内存 DC/位图；所有 GDI 对象在本测试内释放。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            assert!(!screen.is_null(), "GetDC(screen) 失败");
            let dc = CreateCompatibleDC(screen);
            assert!(!dc.is_null(), "CreateCompatibleDC 失败");
            let bitmap = CreateCompatibleBitmap(screen, W as i32, H as i32);
            assert!(!bitmap.is_null(), "CreateCompatibleBitmap 失败");
            let old = SelectObject(dc, bitmap);
            let brush = CreateSolidBrush(SENTINEL_COLORREF);
            assert!(!brush.is_null(), "CreateSolidBrush 失败");
            let fill_rect = RECT {
                left: 0,
                top: 0,
                right: W as i32,
                bottom: H as i32,
            };
            assert_ne!(FillRect(dc, &fill_rect, brush), 0, "FillRect 失败");
            DeleteObject(brush);

            inject_test_gdi_failure(TestGdiFailure::StretchSecond);
            let error = gdi_present_rects_to_dc(dc, &pixels, W as u32, H as u32, &rects)
                .expect_err("第二个子矩形必须失败");
            assert!(error.message().contains("GDI_ERROR"), "{error}");

            for y in 0..H as i32 {
                for x in 0..W as i32 {
                    let actual = GetPixel(dc, x, y) & 0x00FF_FFFF;
                    let in_first = (1..5).contains(&x) && (1..4).contains(&y);
                    let expected = if in_first {
                        expected_colorref(x as usize, y as usize)
                    } else {
                        SENTINEL_COLORREF
                    };
                    assert_eq!(
                        actual, expected,
                        "半帧失败后第一个子矩形应已上屏、其余区域保持哨兵：({x},{y})"
                    );
                }
            }

            gdi_present_rects_to_dc(
                dc,
                &pixels,
                W as u32,
                H as u32,
                &[(0, 0, W as i32, H as i32)],
            )
            .expect("整窗重试必须成功");
            for y in 0..H {
                for x in 0..W {
                    let actual = GetPixel(dc, x as i32, y as i32) & 0x00FF_FFFF;
                    assert_eq!(
                        actual,
                        expected_colorref(x, y),
                        "整窗重试必须覆盖已上屏的第一个子块：({x},{y})"
                    );
                }
            }

            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    #[test]
    fn gdi_blit_rejects_non_exact_frame_buffer_contract() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, GetDC, ReleaseDC};

        // SAFETY: 只创建内存 DC；契约错误在触碰任何像素/位图之前返回。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            assert!(!screen.is_null(), "GetDC(screen) 失败");
            let dc = CreateCompatibleDC(screen);
            assert!(!dc.is_null(), "CreateCompatibleDC 失败");

            let short = vec![0u8; 2 * 2 * 4 - 1];
            let error = gdi_present_rects_to_dc(dc, &short, 2, 2, &[(0, 0, 1, 1)])
                .expect_err("短缓冲必须拒绝");
            assert!(
                error.message().contains("像素缓冲长度"),
                "错误类型不对：{error}"
            );

            let extra = vec![0u8; 2 * 2 * 4 + 1];
            let error = gdi_present_rects_to_dc(dc, &extra, 2, 2, &[(0, 0, 1, 1)])
                .expect_err("超长缓冲也必须拒绝，不能猜 stride");
            assert!(
                error.message().contains("像素缓冲长度"),
                "错误类型不对：{error}"
            );

            let error = gdi_present_rects_to_dc(dc, &[], 0, 2, &[]).expect_err("零宽必须拒绝");
            assert!(
                error.message().contains("尺寸非法"),
                "错误类型不对：{error}"
            );

            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    #[test]
    fn soft_backend_partial_gdi_blit_matches_framebuffer_bytes() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use windows_sys::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
            ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };
        use y901_ui::{Color, Rect, RenderCtx, Size};

        const W: u32 = 6;
        const H: u32 = 8;
        let (cw, ch) = crate::backend::font::cell_metrics_for(15.0);
        let engine = crate::test_fonts::fixture_engine(crate::test_fonts::FixtureFace::Latin, 15.0)
            .expect("DejaVu Sans fixture TextEngine");
        let mut soft =
            y901_render::soft::SoftBackend::new_headless(W, H, Box::new(engine), Size::new(cw, ch))
                .expect("soft backend");
        soft.clear();
        for y in 0..H {
            for x in 0..W {
                let b = (32 + y * 16 + x) as f32 / 255.0;
                let g = (24 + y * 16 + x) as f32 / 255.0;
                let r = (16 + y * 16 + x) as f32 / 255.0;
                soft.fill_rect(
                    Rect::new(x as f32, y as f32, 1.0, 1.0),
                    Color::rgba(r, g, b, 1.0),
                );
            }
        }

        // SAFETY: 使用屏幕 DC 创建兼容内存 DC/位图；所有 GDI 对象在本测试内释放。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            assert!(!screen.is_null(), "GetDC(screen) 失败");
            let dc = CreateCompatibleDC(screen);
            assert!(!dc.is_null(), "CreateCompatibleDC 失败");
            let bitmap = CreateCompatibleBitmap(screen, W as i32, H as i32);
            assert!(!bitmap.is_null(), "CreateCompatibleBitmap 失败");
            let old = SelectObject(dc, bitmap);

            gdi_present_rects_to_dc(
                dc,
                soft.pixels(),
                soft.width(),
                soft.height(),
                &[(1, 1, 5, 4), (1, 5, 5, 8)],
            )
            .expect("SoftBackend 局部 GDI 上屏");
            SelectObject(dc, old);
            let mut readback = vec![0u8; W as usize * H as usize * 4];
            let mut read_bmi: BITMAPINFO = std::mem::zeroed();
            read_bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W as i32,
                biHeight: -(H as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                H,
                readback.as_mut_ptr() as *mut core::ffi::c_void,
                &mut read_bmi,
                DIB_RGB_COLORS,
            );
            assert_eq!(lines, H as i32, "GetDIBits 未读回完整位图");
            for (l, t, r, b) in [(1, 1, 5, 4), (1, 5, 5, 8)] {
                for y in t..b {
                    for x in l..r {
                        let offset = ((y as usize) * W as usize + x as usize) * 4;
                        let actual = &readback[offset..offset + 3];
                        let expected = &soft.pixels()[offset..offset + 3];
                        assert_eq!(
                            actual, expected,
                            "SoftBackend 与 GDI 局部上屏 BGR 不一致：({x},{y})"
                        );
                    }
                }
            }

            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    struct Scene {
        rect: y901_ui::Rect,
    }

    impl y901_ui::Widget for Scene {
        fn id(&self) -> &str {
            "scene"
        }
        fn measure(
            &mut self,
            _m: &dyn y901_ui::TextMetrics,
            c: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            c.constrain(y901_ui::Size::new(c.max.w, c.max.h))
        }
        fn arrange(
            &mut self,
            r: y901_ui::Rect,
            _m: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = r;
        }
        fn rect(&self) -> y901_ui::Rect {
            self.rect
        }
        fn event(
            &mut self,
            _c: &mut y901_ui::EventCtx,
            _e: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            y901_ui::EventResult::Ignored
        }
        fn render(&mut self, ctx: &mut dyn y901_ui::RenderCtx) {
            ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.05, 0.05, 0.07, 1.0));
        }
        fn semantics(&self) -> y901_ui::Semantics {
            y901_ui::Semantics::default()
        }
    }

    fn setup() -> Option<(Window, UiTree)> {
        let opts = y901_runtime::Options::new("sync assertions".to_string(), 320, 200);
        let mut window = match Window::create(&opts) {
            Ok(w) => w,
            Err(e) => {
                // **必须留痕**：只 `eprintln!` 的话，`cargo test` 默认捕获 stdout/stderr，
                // 门禁看不到这行，于是"没跑"会被当成"通过"（gate 会把 3 条用例算进
                // passed，而它们一个断言都没执行）。写在临时目录的标记文件里，
                // 门禁启动前删除、跑完数行数 —— 与 `tests/d3d_*.rs` 同一口径。
                note_gpu_skip(&format!("no D3D11 device ({e})"));
                return None;
            }
        };
        let mut tree = UiTree::new(Box::new(Scene {
            rect: y901_ui::Rect::ZERO,
        }));
        window.resize(&mut tree);
        tree.invalidate_all();
        window.render(&mut tree);
        Some((window, tree))
    }

    fn note_gpu_skip(reason: &str) {
        let path = std::env::temp_dir().join("y901-test-skips.txt");
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
        writeln!(f, "SKIP[GPU]: window sync assertions: {reason}")
            .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
        eprintln!("SKIP[GPU]: window sync assertions: {reason}");
    }

    /// 驱动一帧并只返回本次新增的 present sync 记录。
    ///
    /// CI 的虚拟 GPU 在首帧就可能设备丢失并安排 16ms 退避；退避未到期时
    /// `render_with_policy` 会按契约直接返回 `RetryScheduled`，**不会进入后端
    /// present**，此时 sync 日志为空。先等退避到期再驱动；若仍没有新记录，
    /// 说明当前环境没有可用的 D3D 呈现路径，按仓库约定记 SKIP[GPU]，
    /// 而不是把环境缺能力误报成 sync 参数回归。
    fn render_and_collect_sync(
        window: &mut Window,
        tree: &mut UiTree,
        sync_interval: u32,
    ) -> Option<Vec<u32>> {
        if let Some(after) = window.soft_present_retry.remaining() {
            std::thread::sleep(after + Duration::from_millis(1));
        }
        let before = window.take_present_sync_log().len();
        tree.invalidate_all();
        let outcome = window.render_with_policy(tree, sync_interval);
        let log = window.take_present_sync_log();
        if log.len() <= before {
            note_gpu_skip(&format!(
                "present not reached (sync={sync_interval}, outcome={outcome:?})"
            ));
            return None;
        }
        Some(log[before..].to_vec())
    }

    fn setup_forced_soft() -> (Window, UiTree) {
        let opts = y901_runtime::Options::new("soft present failure".to_string(), 96, 64);
        let mut window = Window::create_forced_soft(&opts).expect("forced-soft window");
        let mut tree = UiTree::new(Box::new(Scene {
            rect: y901_ui::Rect::ZERO,
        }));
        window.resize(&mut tree);
        tree.invalidate_all();
        (window, tree)
    }

    fn assert_window_dc_matches_soft(window: &Window, label: &str) {
        use windows_sys::Win32::Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
            GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
            DIB_RGB_COLORS, SRCCOPY,
        };

        let (expected, w, h) = window.read_back_pixels().expect("SoftBackend 帧缓冲");
        assert!(w > 0 && h > 0, "{label}：窗口尺寸非法");
        let len = w as usize * h as usize * 4;
        // SAFETY: 在拥有窗口的线程读取客户区；所有 GDI 对象在本函数内释放。
        unsafe {
            let screen = GetDC(window.hwnd());
            assert!(!screen.is_null(), "{label}：GetDC(hwnd) 失败");
            let dc = CreateCompatibleDC(screen);
            assert!(!dc.is_null(), "{label}：CreateCompatibleDC 失败");
            let bitmap = CreateCompatibleBitmap(screen, w as i32, h as i32);
            assert!(!bitmap.is_null(), "{label}：CreateCompatibleBitmap 失败");
            let old = SelectObject(dc, bitmap);
            assert_ne!(
                BitBlt(dc, 0, 0, w as i32, h as i32, screen, 0, 0, SRCCOPY),
                0,
                "{label}：BitBlt 失败"
            );
            let mut readback = vec![0u8; len];
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let lines = GetDIBits(
                dc,
                bitmap,
                0,
                h,
                readback.as_mut_ptr() as *mut core::ffi::c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            assert_eq!(lines, h as i32, "{label}：GetDIBits 未读回完整位图");
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(window.hwnd(), screen);

            for y in 0..h as usize {
                for x in 0..w as usize {
                    let offset = (y * w as usize + x) * 4;
                    assert_eq!(
                        &readback[offset..offset + 3],
                        &expected[offset..offset + 3],
                        "{label}：真实窗口 DC 与 SoftBackend BGR 不一致：({x},{y})"
                    );
                }
            }
        }
    }

    struct RetryRunHost {
        hwnd: HWND,
        idle_calls: u32,
        injected: bool,
        close_posted: bool,
    }

    impl y901_runtime::Host for RetryRunHost {
        fn idle(&mut self, tree: &mut UiTree) {
            self.idle_calls = self.idle_calls.saturating_add(1);
            if !self.injected {
                self.injected = true;
                inject_test_gdi_failure(TestGdiFailure::GetDc);
                return;
            }
            // 失败帧的脏区非空；成功重试后 render 会消费脏区，此时才请求关闭。
            if tree.dirty().is_empty() && !self.close_posted {
                self.close_posted = true;
                // SAFETY: hwnd 来自同线程、仍在 run_loop 生命周期内的测试窗口。
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        self.hwnd,
                        windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                        0,
                        0,
                    );
                }
            }
        }

        fn command(&mut self, _tree: &mut UiTree, _command: y901_ui::Command) -> bool {
            false
        }
    }

    #[test]
    fn soft_present_failure_is_retryable_and_retries_next_frame() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mut window, mut tree) = setup_forced_soft();
        let _ = window.take_repaint_request();
        assert!(!window.take_repaint_request(), "注入前不能残留重绘请求");

        inject_test_gdi_failure(TestGdiFailure::GetDc);
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("首次 GetDC 失败必须是可恢复结果，不能退出 runtime");
        let after = match outcome {
            y901_runtime::window::RenderOutcome::RetryScheduled { after } => after,
            other => panic!("GetDC 瞬时失败应调度重试，实际 {other:?}"),
        };
        assert!(after >= Duration::from_millis(16));
        assert!(
            tree.dirty().is_full(),
            "上屏失败后必须保留/恢复整窗脏区，实际 {:?}",
            tree.dirty()
        );
        assert!(
            window.take_repaint_request(),
            "失败后应同时置位窗口级整窗重绘请求"
        );
        assert_eq!(window.soft_present_retry.consecutive_failures, 1);
        assert_eq!(window.soft_present_retry.retries_scheduled, 1);

        std::thread::sleep(after + Duration::from_millis(1));
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("退避结束后应重试成功");
        assert_eq!(outcome, y901_runtime::window::RenderOutcome::Presented);
        assert!(tree.dirty().is_empty());
        assert_eq!(window.soft_present_retry.consecutive_failures, 0);
        assert_eq!(window.soft_present_retry.successful_retries, 1);
        assert_window_dc_matches_soft(&window, "GetDC 重试后");

        let _ = window.take_repaint_request();
        tree.invalidate_rect(y901_ui::Rect::new(4.0, 4.0, 20.0, 20.0));
        assert!(!tree.dirty().is_full(), "前提：局部脏区");
        assert!(!window.take_repaint_request(), "局部注入前请求必须为空");
        inject_test_gdi_failure(TestGdiFailure::Stretch);
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("StretchDIBits 首次失败必须是可恢复结果");
        let after = match outcome {
            y901_runtime::window::RenderOutcome::RetryScheduled { after } => after,
            other => panic!("局部 Stretch 失败应调度重试，实际 {other:?}"),
        };
        assert!(
            tree.dirty().is_full(),
            "局部上屏失败也必须升级为整窗重试，避免半帧旧内容"
        );
        assert!(window.take_repaint_request());

        std::thread::sleep(after + Duration::from_millis(1));
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("局部失败后的下一帧应重试成功");
        assert_eq!(outcome, y901_runtime::window::RenderOutcome::Presented);
        assert!(tree.dirty().is_empty());
        assert_window_dc_matches_soft(&window, "局部 Stretch 重试后");
    }

    #[test]
    fn backend_render_clean_skip_and_pending_retry_outcomes_are_explicit() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mut window, mut tree) = setup_forced_soft();

        // 首帧 dirty：Presented；随后 clean 且无 retry：Skipped。
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("首帧 dirty 必须成功");
        assert_eq!(outcome, y901_runtime::window::RenderOutcome::Presented);
        assert!(tree.dirty().is_empty());

        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("clean 帧必须成功");
        assert_eq!(
            outcome,
            y901_runtime::window::RenderOutcome::Skipped,
            "clean 且无 pending retry 时不得误报 Presented"
        );
        assert!(window.soft_present_retry.retry_at.is_none());
        assert_eq!(window.soft_present_retry.consecutive_failures, 0);

        // 制造 pending retry，然后在不改变 retry 状态的前提下清空树脏区。
        tree.invalidate_all();
        inject_test_gdi_failure(TestGdiFailure::GetDc);
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("首次 GetDC 失败必须是可恢复结果");
        assert!(matches!(
            outcome,
            y901_runtime::window::RenderOutcome::RetryScheduled { .. }
        ));
        assert!(tree.dirty().is_full());
        assert!(window.soft_present_retry.retry_at.is_some());
        {
            let soft = window.soft.as_mut().expect("forced-soft backend");
            tree.render(soft);
        }
        assert!(tree.dirty().is_empty(), "准备 clean + pending retry 边界");

        // 未到期：RetryScheduled 优先，且不能偷偷补脏。
        window.soft_present_retry.retry_at = Some(Instant::now() + Duration::from_secs(60));
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("未到期 retry 不是错误");
        assert!(matches!(
            outcome,
            y901_runtime::window::RenderOutcome::RetryScheduled { .. }
        ));
        assert!(
            tree.dirty().is_empty(),
            "未到期 retry 不得改变调用前 dirty 状态"
        );

        // 到期后即使树 clean，也必须主动整窗标脏并 Present 成功。
        window.soft_present_retry.retry_at = Some(Instant::now());
        let outcome = y901_runtime::window::WindowBackend::render(&mut window, &mut tree)
            .expect("到期 retry 必须成功");
        assert_eq!(
            outcome,
            y901_runtime::window::RenderOutcome::Presented,
            "pending retry 到期后 clean 树仍必须强制 Present"
        );
        assert!(tree.dirty().is_empty());
        assert!(window.soft_present_retry.retry_at.is_none());
        assert_eq!(window.soft_present_retry.successful_retries, 1);
    }

    #[test]
    fn soft_present_failures_become_fatal_at_the_explicit_threshold() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mut window, mut tree) = setup_forced_soft();
        for attempt in 1..=MAX_SOFT_PRESENT_RETRIES + 1 {
            inject_test_gdi_failure(TestGdiFailure::Stretch);
            let result = y901_runtime::window::WindowBackend::render(&mut window, &mut tree);
            if attempt <= MAX_SOFT_PRESENT_RETRIES {
                let after = match result.expect("阈值前的失败必须可恢复") {
                    y901_runtime::window::RenderOutcome::RetryScheduled { after } => after,
                    other => panic!("第 {attempt} 次失败应调度重试，实际 {other:?}"),
                };
                std::thread::sleep(after + Duration::from_millis(1));
            } else {
                let error = result.expect_err("超过阈值的连续失败必须致命");
                assert!(
                    error.contains("连续失败") && error.contains("GDI_ERROR"),
                    "致命错误必须保留阈值与 GDI 原因：{error}"
                );
            }
        }
        assert_eq!(
            window.soft_present_retry.consecutive_failures,
            MAX_SOFT_PRESENT_RETRIES + 1
        );
    }

    #[test]
    fn soft_present_retry_backoff_is_finite_and_exponential() {
        assert_eq!(
            [
                soft_present_retry_delay(1),
                soft_present_retry_delay(2),
                soft_present_retry_delay(3),
            ],
            [
                Duration::from_millis(16),
                Duration::from_millis(32),
                Duration::from_millis(64),
            ]
        );
        let retry = SoftPresentRetry {
            retry_at: Some(Instant::now() + Duration::from_millis(200)),
            ..SoftPresentRetry::default()
        };
        let cap = retry.wait_cap_ms().expect("退避期间必须有等待上限");
        assert!(
            (1..=200).contains(&cap),
            "等待上限必须有限且不超过剩余退避：{cap}ms"
        );
    }

    #[test]
    fn run_loop_does_not_exit_on_transient_present_failure() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mut window, mut tree) = setup_forced_soft();
        let _ = window.take_repaint_request();
        assert!(!window.take_repaint_request());
        let mut host = RetryRunHost {
            hwnd: window.hwnd(),
            idle_calls: 0,
            injected: false,
            close_posted: false,
        };

        y901_runtime::runtime::run_loop(&mut window, &mut tree, &mut host)
            .expect("瞬态上屏失败不得让 run_loop 退出");

        assert!(host.close_posted, "测试必须在成功重试后请求关闭");
        assert!(host.idle_calls >= 3);
        assert_eq!(window.soft_present_retry.successful_retries, 1);
        assert_eq!(window.soft_present_retry.retries_scheduled, 1);
        assert_eq!(window.soft_present_retry.repaint_requests_consumed, 1);
        assert!(
            !window.take_repaint_request(),
            "失败帧之后的整窗重绘请求必须已被 after_frame 消费"
        );
        assert_window_dc_matches_soft(&window, "run_loop 重试后");
    }

    #[test]
    fn render_passes_sync_1_to_present() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((mut window, mut tree)) = setup() else {
            return;
        };
        let Some(tail) = render_and_collect_sync(&mut window, &mut tree, 1) else {
            return;
        };
        assert_eq!(tail.last(), Some(&1), "render 应传 sync=1，实测 {tail:?}");
    }

    #[test]
    fn render_with_sync_0_passes_0() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((mut window, mut tree)) = setup() else {
            return;
        };
        let Some(tail) = render_and_collect_sync(&mut window, &mut tree, 0) else {
            return;
        };
        assert_eq!(
            tail.last(),
            Some(&0),
            "render_with_sync(0) 应传 0，实测 {tail:?}"
        );
    }

    #[test]
    fn render_with_sync_2_passes_2() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((mut window, mut tree)) = setup() else {
            return;
        };
        let Some(tail) = render_and_collect_sync(&mut window, &mut tree, 2) else {
            return;
        };
        assert_eq!(
            tail.last(),
            Some(&2),
            "render_with_sync(2) 应传 2，实测 {tail:?}"
        );
    }
}

#[cfg(test)]
mod device_rebuild_image_tests {
    use super::*;
    use y901_widgets::image::Image;

    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct Scene {
        rect: y901_ui::Rect,
        child: Option<Image>,
    }

    impl y901_ui::Widget for Scene {
        fn id(&self) -> &str {
            "scene"
        }
        fn measure(
            &mut self,
            _m: &dyn y901_ui::TextMetrics,
            c: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            c.constrain(y901_ui::Size::new(c.max.w, c.max.h))
        }
        fn arrange(
            &mut self,
            r: y901_ui::Rect,
            m: &dyn y901_ui::TextMetrics,
            cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = r;
            if let Some(child) = self.child.as_mut() {
                child.arrange(r, m, cache);
            }
        }
        fn rect(&self) -> y901_ui::Rect {
            self.rect
        }
        fn event(
            &mut self,
            _c: &mut y901_ui::EventCtx,
            _e: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            y901_ui::EventResult::Ignored
        }
        fn render(&mut self, ctx: &mut dyn y901_ui::RenderCtx) {
            if let Some(child) = self.child.as_mut() {
                child.render(ctx);
            }
        }
        fn semantics(&self) -> y901_ui::Semantics {
            y901_ui::Semantics::default()
        }
    }

    fn skip_no_d3d(reason: &str) {
        let path = std::env::temp_dir().join("y901-test-skips.txt");
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
        writeln!(f, "SKIP[GPU]: device rebuild image: {reason}")
            .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
        eprintln!("SKIP[GPU]: device rebuild image: {reason}");
    }

    fn snapshot_green_pixel(
        window: &mut Window,
        tree: &mut UiTree,
    ) -> Result<(u8, u8, u8), String> {
        tree.invalidate_all();
        window.request_snapshot();
        window
            .render_inner(tree, 1)
            .map_err(|error| error.to_string())?;
        let (pixels, w, h) = window
            .take_snapshot()
            .ok_or_else(|| "渲染成功但没有产生快照".to_string())?;
        let i = (((h / 2) * w + w / 2) * 4) as usize;
        Ok((pixels[i + 2], pixels[i + 1], pixels[i]))
    }

    fn d3d_device_removed(error: &str) -> bool {
        error.contains("0x887A0005") || error.contains("DXGI_ERROR_DEVICE_REMOVED")
    }

    /// 设备重建后，控件缓存的 `TextureId` 必须仍然有效，图片不能消失。
    ///
    /// 旧行为：`Gfx::rebuild` 清空 `images`，但 `Image` 只在首次渲染上传纹理，
    /// 之后一直复用缓存句柄 → 重建后 `draw_image` 找不到纹理，图片永久空白。
    #[test]
    fn image_survives_device_rebuild_with_same_texture_id() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options = y901_runtime::Options::new("device rebuild image".to_string(), 320, 200);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_no_d3d(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_no_d3d("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }
        let mut tree = UiTree::new(Box::new(Scene {
            rect: y901_ui::Rect::ZERO,
            child: Some(Image::from_rgba("green", 2, 2, &[0, 220, 0, 255].repeat(4))),
        }));
        window.resize(&mut tree);

        let before = match snapshot_green_pixel(&mut window, &mut tree) {
            Ok(pixel) => pixel,
            Err(error) if d3d_device_removed(&error) => {
                skip_no_d3d(&format!("D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("重建前快照失败：{error}"),
        };
        assert!(
            before.1 > 180 && before.0 < 40 && before.2 < 40,
            "重建前应看到绿色图片，实际 {before:?}"
        );
        let hwnd = window.hwnd();
        let (w, h) = window.viewport();
        let backend = window.backend.as_mut().expect("D3D11 后端");
        assert_eq!(backend.gfx.image_count(), 1, "应已上传一张图片纹理");

        unsafe { backend.gfx.rebuild(hwnd, w, h) }.expect("设备重建");
        assert_eq!(
            backend.gfx.image_count(),
            1,
            "设备重建后图片条目必须保留（同一 TextureId）"
        );

        let after = match snapshot_green_pixel(&mut window, &mut tree) {
            Ok(pixel) => pixel,
            Err(error) if d3d_device_removed(&error) => {
                skip_no_d3d(&format!("设备重建后 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("重建后快照失败：{error}"),
        };
        assert!(
            after.1 > 180 && after.0 < 40 && after.2 < 40,
            "设备重建后同一 Image 仍应画出绿色（旧实现的缓存 TextureId 会失效），实际 {after:?}"
        );
    }

    /// 共享纹理的设备重建语义：id、尺寸、CPU 阴影与引用计数都必须原样保留。
    #[test]
    fn shared_texture_refcount_and_content_survive_device_rebuild() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options =
            y901_runtime::Options::new("device rebuild shared image".to_string(), 160, 120);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_no_d3d(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_no_d3d("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }
        let hwnd = window.hwnd();
        let (w, h) = window.viewport();
        let backend = window.backend.as_mut().expect("D3D11 后端");
        let rgba = [7, 8, 9, 255].repeat(4);
        let id = unsafe { backend.gfx.upload_image(2, 2, &rgba) };
        assert!(id > 0, "上传应返回有效 id");
        backend.gfx.retain_image(id);
        assert_eq!(backend.gfx.image_refcount(id), Some(2));

        unsafe { backend.gfx.rebuild(hwnd, w, h) }.expect("设备重建");
        assert_eq!(backend.gfx.image_count(), 1);
        assert_eq!(
            backend.gfx.image_refcount(id),
            Some(2),
            "引用计数不能因设备重建被重置"
        );
        assert!(
            backend.gfx.image(id).is_some(),
            "重建后同一 TextureId 必须能取到 GPU 纹理"
        );
        assert_eq!(
            backend.gfx.image_cpu_bytes(id),
            Some(16),
            "CPU 阴影应保留完整 2×2 RGBA"
        );

        backend.gfx.release_image(id);
        assert_eq!(backend.gfx.image_refcount(id), Some(1));
        backend.gfx.release_image(id);
        assert_eq!(backend.gfx.image_count(), 0, "引用归零后应释放");
    }
}

#[cfg(test)]
mod multi_dirty_submit_tests {
    use super::*;

    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct PatchScene {
        rect: y901_ui::Rect,
        left: y901_ui::Color,
        right: y901_ui::Color,
        sentinel: y901_ui::Color,
        show_sentinel: bool,
        show_content: bool,
        extra_rects: usize,
    }

    impl PatchScene {
        fn new() -> Self {
            Self {
                rect: y901_ui::Rect::ZERO,
                left: y901_ui::Color::rgb(0.0, 0.0, 1.0),
                right: y901_ui::Color::rgb(1.0, 1.0, 0.0),
                sentinel: y901_ui::Color::rgb(0.0, 1.0, 0.0),
                show_sentinel: true,
                show_content: true,
                extra_rects: 0,
            }
        }

        fn left_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(10.0, 10.0, 30.0, 30.0)
        }

        fn right_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(110.0, 10.0, 30.0, 30.0)
        }

        fn sentinel_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(65.0, 45.0, 30.0, 30.0)
        }
    }

    impl y901_ui::Widget for PatchScene {
        fn id(&self) -> &str {
            "multi-dirty-scene"
        }

        fn measure(
            &mut self,
            _m: &dyn y901_ui::TextMetrics,
            c: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            c.constrain(y901_ui::Size::new(c.max.w, c.max.h))
        }

        fn arrange(
            &mut self,
            r: y901_ui::Rect,
            _m: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = r;
        }

        fn rect(&self) -> y901_ui::Rect {
            self.rect
        }

        fn event(
            &mut self,
            _c: &mut y901_ui::EventCtx,
            _e: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            y901_ui::EventResult::Ignored
        }

        fn render(&mut self, ctx: &mut dyn y901_ui::RenderCtx) {
            if self.show_content {
                ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.05, 0.05, 0.07, 1.0));
                if self.show_sentinel {
                    ctx.fill_rect(Self::sentinel_rect(), self.sentinel);
                }
                ctx.fill_rect(Self::left_rect(), self.left);
                ctx.fill_rect(Self::right_rect(), self.right);
            }
            for i in 0..self.extra_rects {
                let x = (i % 64) as f32;
                let y = ((i / 64) % 48) as f32;
                ctx.fill_rect(
                    y901_ui::Rect::new(x, y, 1.0, 1.0),
                    y901_ui::Color::rgb(0.1, 0.2, 0.3),
                );
            }
        }

        fn semantics(&self) -> y901_ui::Semantics {
            y901_ui::Semantics::default()
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }
    }

    struct ImagePatchScene {
        rect: y901_ui::Rect,
        pattern: Option<y901_ui::image::TextureId>,
        right: Option<y901_ui::image::TextureId>,
        accent: Option<y901_ui::image::TextureId>,
        accent_tint: y901_ui::Color,
        sentinel: y901_ui::Color,
    }

    impl ImagePatchScene {
        fn new() -> Self {
            Self {
                rect: y901_ui::Rect::ZERO,
                pattern: None,
                right: None,
                accent: None,
                accent_tint: y901_ui::Color::rgb(1.0, 1.0, 0.0),
                sentinel: y901_ui::Color::rgb(0.0, 1.0, 0.0),
            }
        }

        fn left_dirty() -> y901_ui::Rect {
            y901_ui::Rect::new(10.0, 10.0, 40.0, 40.0)
        }

        fn right_dirty() -> y901_ui::Rect {
            y901_ui::Rect::new(110.0, 10.0, 40.0, 40.0)
        }

        fn sentinel_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(65.0, 45.0, 30.0, 30.0)
        }

        fn pattern_rect() -> y901_ui::Rect {
            // 故意跨过左脏区右边界（x=50），验证局部帧是裁 UV 而不是重新 fit。
            y901_ui::Rect::new(20.0, 20.0, 60.0, 20.0)
        }

        fn accent_left_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(36.0, 16.0, 12.0, 12.0)
        }

        fn right_image_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(112.0, 12.0, 32.0, 32.0)
        }

        fn accent_right_rect() -> y901_ui::Rect {
            y901_ui::Rect::new(130.0, 28.0, 14.0, 14.0)
        }

        fn ensure_textures(&mut self, ctx: &mut dyn y901_ui::RenderCtx) {
            if self.pattern.is_none() {
                // 4×1：左半红、右半绿；跨越脏区时能区分“UV 裁剪”和“重新 fit”。
                let pixels = [
                    255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
                ];
                self.pattern = Some(ctx.upload_texture(4, 1, &pixels));
            }
            if self.right.is_none() {
                self.right = Some(ctx.upload_texture(2, 2, &[0, 255, 255, 255].repeat(4)));
            }
            if self.accent.is_none() {
                self.accent = Some(ctx.upload_texture(1, 1, &[255, 255, 255, 255]));
            }
        }
    }

    impl y901_ui::Widget for ImagePatchScene {
        fn id(&self) -> &str {
            "multi-dirty-image-scene"
        }

        fn measure(
            &mut self,
            _m: &dyn y901_ui::TextMetrics,
            c: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            c.constrain(y901_ui::Size::new(c.max.w, c.max.h))
        }

        fn arrange(
            &mut self,
            r: y901_ui::Rect,
            _m: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
            self.rect = r;
        }

        fn rect(&self) -> y901_ui::Rect {
            self.rect
        }

        fn event(
            &mut self,
            _c: &mut y901_ui::EventCtx,
            _e: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            y901_ui::EventResult::Ignored
        }

        fn render(&mut self, ctx: &mut dyn y901_ui::RenderCtx) {
            self.ensure_textures(ctx);
            ctx.fill_rect(self.rect, y901_ui::Color::rgba(0.05, 0.05, 0.07, 1.0));
            let fill = y901_ui::image::ImageStyle {
                fit: y901_ui::image::ImageFit::Fill,
                tint: None,
                clip: None,
            };
            if let Some(pattern) = self.pattern {
                ctx.draw_image(Self::pattern_rect(), pattern, fill);
            }
            if let Some(accent) = self.accent {
                ctx.draw_image(
                    Self::accent_left_rect(),
                    accent,
                    y901_ui::image::ImageStyle {
                        tint: Some(self.accent_tint),
                        ..fill
                    },
                );
            }
            if let Some(right) = self.right {
                ctx.draw_image(Self::right_image_rect(), right, fill);
            }
            if let Some(accent) = self.accent {
                ctx.draw_image(
                    Self::accent_right_rect(),
                    accent,
                    y901_ui::image::ImageStyle {
                        tint: Some(self.accent_tint),
                        ..fill
                    },
                );
            }
            ctx.fill_rect(Self::sentinel_rect(), self.sentinel);
        }

        fn semantics(&self) -> y901_ui::Semantics {
            y901_ui::Semantics::default()
        }

        fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
            Some(self)
        }
    }

    fn skip_gpu(reason: &str) {
        let path = std::env::temp_dir().join("y901-test-skips.txt");
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|err| panic!("无法打开测试跳过标记 {}：{err}", path.display()));
        writeln!(f, "SKIP[GPU]: multi dirty submit: {reason}")
            .unwrap_or_else(|err| panic!("无法写入测试跳过标记 {}：{err}", path.display()));
        eprintln!("SKIP[GPU]: multi dirty submit: {reason}");
    }

    fn device_removed(error: &str) -> bool {
        error.contains("0x887A0005") || error.contains("DXGI_ERROR_DEVICE_REMOVED")
    }

    fn render_snapshot(
        window: &mut Window,
        tree: &mut UiTree,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        window.request_snapshot();
        window
            .render_inner(tree, 0)
            .map_err(|error| error.to_string())?;
        window
            .take_snapshot()
            .ok_or_else(|| "渲染成功但没有产生快照".to_string())
    }

    fn rgba_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        [pixels[i + 2], pixels[i + 1], pixels[i], pixels[i + 3]]
    }

    fn assert_region_matches(
        a: &(Vec<u8>, u32, u32),
        b: &(Vec<u8>, u32, u32),
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    ) {
        assert_eq!(a.1, b.1, "对比帧宽度不一致");
        assert_eq!(a.2, b.2, "对比帧高度不一致");
        for y in y0..y1 {
            for x in x0..x1 {
                let pa = rgba_at(&a.0, a.1, x, y);
                let pb = rgba_at(&b.0, b.1, x, y);
                assert_eq!(
                    pa, pb,
                    "局部多脏区重绘与整窗重绘在 ({x},{y}) 不一致：{pa:?} vs {pb:?}"
                );
            }
        }
    }

    #[test]
    fn multi_dirty_submits_full_stream_once_and_preserves_clean_pixels() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options = y901_runtime::Options::new("multi dirty submit".to_string(), 160, 120);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_gpu(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_gpu("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }

        let mut tree = UiTree::new(Box::new(PatchScene::new()));
        window.resize(&mut tree);
        tree.invalidate_all();
        let baseline = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("基线快照失败：{error}"),
        };
        let baseline_sentinel = rgba_at(&baseline.0, baseline.1, 80, 60);
        assert!(
            baseline_sentinel[1] > 180 && baseline_sentinel[0] < 40 && baseline_sentinel[2] < 40,
            "基线哨兵像素应为绿色，实际 {baseline_sentinel:?}"
        );
        let (baseline_probe, baseline_pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(baseline_probe.dirty_rects, 1, "整窗帧按一块脏区统计");
        assert_eq!(
            baseline_probe.local_clear_draws, 0,
            "整窗清屏走 ClearRenderTargetView，不产生局部背景 quad"
        );
        assert_eq!(baseline_probe.ui_draw_calls, 1);
        assert_eq!(
            baseline_probe.ui_instances_submitted,
            baseline_pushed as u64
        );
        assert_eq!(baseline_probe.instance_buffer_updates, 1);

        {
            let scene = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<PatchScene>())
                .expect("根节点必须是 PatchScene");
            scene.left = y901_ui::Color::rgb(1.0, 0.0, 0.0);
            scene.right = y901_ui::Color::rgb(0.0, 1.0, 1.0);
            scene.show_sentinel = false;
        }
        tree.invalidate_rect(PatchScene::left_rect());
        tree.invalidate_rect(PatchScene::right_rect());
        assert!(!tree.dirty().is_full(), "前提：必须走局部多脏区路径");
        assert_eq!(tree.dirty().len(), 2, "前提：两个不相交脏区不得被合并");

        let partial = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("局部多脏区渲染时 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("局部多脏区帧失败：{error}"),
        };
        let (probe, pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(probe.dirty_rects, 2);
        assert_eq!(probe.local_clear_draws, 2, "每块局部脏区仍需各自清背景");
        assert_eq!(
            probe.instance_buffer_updates, 1,
            "实例流每帧只允许一次 Map/上传"
        );
        assert_eq!(
            probe.instance_upload_bytes,
            pushed as u64 * std::mem::size_of::<y901_runtime::gfx::GfxInstance>() as u64
        );
        assert_eq!(
            probe.ui_draw_calls, 1,
            "无图片批次时，多个脏区只能提交一次 UI DrawInstanced"
        );
        assert_eq!(
            probe.ui_instances_submitted, pushed as u64,
            "每个实例只能被提交一次；旧实现会按脏区数量重复提交整段实例流"
        );

        let partial_left = rgba_at(&partial.0, partial.1, 20, 20);
        let partial_right = rgba_at(&partial.0, partial.1, 120, 20);
        let partial_sentinel = rgba_at(&partial.0, partial.1, 80, 60);
        assert!(
            partial_left[0] > 180 && partial_left[1] < 40 && partial_left[2] < 40,
            "左脏区应更新为红色，实际 {partial_left:?}"
        );
        assert!(
            partial_right[1] > 180 && partial_right[2] > 180 && partial_right[0] < 40,
            "右脏区应更新为青色，实际 {partial_right:?}"
        );
        assert_eq!(
            partial_sentinel, baseline_sentinel,
            "脏区外的旧像素不得被清除或重绘"
        );

        tree.invalidate_all();
        let full = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("整窗对照帧的 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("整窗对照帧失败：{error}"),
        };
        let full_sentinel = rgba_at(&full.0, full.1, 80, 60);
        assert_ne!(
            full_sentinel, baseline_sentinel,
            "整窗重绘应清掉已停止绘制的哨兵，证明局部帧确实保留了脏区外像素"
        );
        // 最强等价性检查：同一份新内容，多脏区局部帧与整窗帧在脏区内部
        // 必须逐像素一致（覆盖清屏范围、实例裁剪和混合顺序）。
        assert_region_matches(&partial, &full, 11, 11, 39, 39);
        assert_region_matches(&partial, &full, 111, 11, 139, 39);

        // 单脏区路径不能因为多脏区优化而退化或改变提交语义。
        {
            let scene = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<PatchScene>())
                .expect("根节点必须是 PatchScene");
            scene.left = y901_ui::Color::rgb(1.0, 0.0, 1.0);
        }
        tree.invalidate_rect(PatchScene::left_rect());
        assert!(!tree.dirty().is_full());
        assert_eq!(tree.dirty().len(), 1, "前提：单脏区路径");
        let single = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("单脏区渲染时 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("单脏区帧失败：{error}"),
        };
        let (single_probe, single_pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(single_probe.dirty_rects, 1);
        assert_eq!(single_probe.local_clear_draws, 1);
        assert_eq!(single_probe.instance_buffer_updates, 1);
        assert_eq!(single_probe.ui_draw_calls, 1);
        assert_eq!(single_probe.ui_instances_submitted, single_pushed as u64);
        let single_left = rgba_at(&single.0, single.1, 20, 20);
        assert!(
            single_left[0] > 180 && single_left[1] < 40 && single_left[2] > 180,
            "左脏区应更新为品红，实际 {single_left:?}"
        );
        let single_right = rgba_at(&single.0, single.1, 120, 20);
        assert_eq!(
            single_right, partial_right,
            "单脏区帧不得改写未标脏的右侧区域"
        );
    }

    /// 多脏区 + 图片批次：验证图片在脏区内按 UV 裁剪（而不是重新 fit），
    /// 不同纹理批次不会串用纹理，绘制顺序、脏区外哨兵和整窗结果都一致。
    #[test]
    fn multi_dirty_image_batches_are_clipped_and_ordered() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options = y901_runtime::Options::new("multi dirty images".to_string(), 160, 120);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_gpu(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_gpu("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }

        let mut tree = UiTree::new(Box::new(ImagePatchScene::new()));
        window.resize(&mut tree);
        tree.invalidate_all();
        let baseline = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("图片基线帧的 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("图片基线帧失败：{error}"),
        };
        let (baseline_probe, baseline_pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(baseline_probe.dirty_rects, 1);
        assert_eq!(baseline_probe.instance_buffer_updates, 1);
        assert_eq!(
            baseline_probe.ui_instances_submitted,
            baseline_pushed as u64
        );
        assert_eq!(
            baseline_probe.image_draw_calls, 4,
            "基线应提交 4 个图片批次（pattern / 两个 accent / right）"
        );
        assert_eq!(baseline_probe.image_instances_submitted, 4);
        assert_eq!(
            baseline_probe.ui_draw_calls, 6,
            "两个图集 gap + 四个图片批次"
        );

        let pattern_left = rgba_at(&baseline.0, baseline.1, 27, 35);
        let pattern_right = rgba_at(&baseline.0, baseline.1, 70, 35);
        let accent_left = rgba_at(&baseline.0, baseline.1, 40, 22);
        let right_image = rgba_at(&baseline.0, baseline.1, 120, 20);
        let accent_right = rgba_at(&baseline.0, baseline.1, 135, 32);
        let baseline_sentinel = rgba_at(&baseline.0, baseline.1, 80, 60);
        assert!(
            pattern_left[0] > 180 && pattern_left[1] < 80 && pattern_left[2] < 80,
            "4×1 纹理左半应为红色，实际 {pattern_left:?}"
        );
        assert!(
            pattern_right[1] > 180 && pattern_right[0] < 80 && pattern_right[2] < 80,
            "4×1 纹理右半应为绿色，实际 {pattern_right:?}"
        );
        assert!(
            accent_left[0] > 180 && accent_left[1] > 180 && accent_left[2] < 80,
            "左侧 accent 应盖在 pattern 之上并显示黄色 tint，实际 {accent_left:?}"
        );
        assert!(
            right_image[1] > 180 && right_image[2] > 180 && right_image[0] < 80,
            "右侧批次应绑定青色纹理，实际 {right_image:?}"
        );
        assert!(
            accent_right[0] > 180 && accent_right[1] > 180 && accent_right[2] < 80,
            "右侧 accent 应盖在青色图之上，实际 {accent_right:?}"
        );
        assert!(
            baseline_sentinel[1] > 180 && baseline_sentinel[0] < 80 && baseline_sentinel[2] < 80,
            "基线哨兵应为绿色，实际 {baseline_sentinel:?}"
        );

        {
            let scene = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<ImagePatchScene>())
                .expect("根节点必须是 ImagePatchScene");
            scene.accent_tint = y901_ui::Color::rgb(1.0, 0.0, 1.0);
            scene.sentinel = y901_ui::Color::rgb(1.0, 0.5, 0.0);
        }
        tree.invalidate_rect(ImagePatchScene::left_dirty());
        tree.invalidate_rect(ImagePatchScene::right_dirty());
        assert!(!tree.dirty().is_full());
        assert_eq!(tree.dirty().len(), 2);
        let partial = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("图片多脏区帧的 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("图片多脏区帧失败：{error}"),
        };
        let (partial_probe, partial_pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(partial_probe.dirty_rects, 2);
        assert_eq!(partial_probe.local_clear_draws, 2);
        assert_eq!(partial_probe.instance_buffer_updates, 1);
        assert_eq!(partial_probe.ui_instances_submitted, partial_pushed as u64);
        assert_eq!(
            partial_probe.image_draw_calls, 4,
            "两脏区仍应各提交两个图片批次，且不能被整窗 scissor 合并成一次"
        );
        assert_eq!(partial_probe.image_instances_submitted, 4);
        assert_eq!(partial_probe.ui_draw_calls, 6);

        let partial_pattern = rgba_at(&partial.0, partial.1, 42, 35);
        assert!(
            partial_pattern[0] > 180 && partial_pattern[1] < 80 && partial_pattern[2] < 80,
            "跨脏区边界的 pattern 必须按 UV 裁剪：脏区内 x=42 应仍为红色；\
             若把目标矩形先裁再 fit，会错误显示为纹理右半的绿色。实际 {partial_pattern:?}"
        );
        let partial_accent = rgba_at(&partial.0, partial.1, 40, 22);
        assert!(
            partial_accent[0] > 180 && partial_accent[2] > 180 && partial_accent[1] < 80,
            "accent 批次必须晚于 pattern 绘制，实际 {partial_accent:?}"
        );
        let partial_right = rgba_at(&partial.0, partial.1, 120, 20);
        assert!(
            partial_right[1] > 180 && partial_right[2] > 180 && partial_right[0] < 80,
            "右侧图片批次必须绑定自己的青色纹理，实际 {partial_right:?}"
        );
        let partial_right_accent = rgba_at(&partial.0, partial.1, 135, 32);
        assert!(
            partial_right_accent[0] > 180
                && partial_right_accent[2] > 180
                && partial_right_accent[1] < 80,
            "右侧 accent 必须晚于青色图绘制，实际 {partial_right_accent:?}"
        );
        assert_eq!(
            rgba_at(&partial.0, partial.1, 80, 60),
            baseline_sentinel,
            "脏区外哨兵不得被图片批次改写"
        );
        assert_eq!(
            rgba_at(&partial.0, partial.1, 70, 35),
            pattern_right,
            "跨脏区边界的 pattern 右半在局部帧中应保留基线像素"
        );

        tree.invalidate_all();
        let full = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("图片整窗对照帧的 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("图片整窗对照帧失败：{error}"),
        };
        let full_sentinel = rgba_at(&full.0, full.1, 80, 60);
        assert!(
            full_sentinel[0] > 180 && full_sentinel[2] < 80,
            "整窗帧应显示新的橙色哨兵，实际 {full_sentinel:?}"
        );
        assert_ne!(full_sentinel, baseline_sentinel);

        assert_region_matches(&partial, &full, 11, 11, 49, 49);
        assert_region_matches(&partial, &full, 111, 11, 149, 49);
        // pattern 跨越左脏区边界：边界外的基线像素也应与整窗一致。
        assert_region_matches(&partial, &full, 52, 22, 78, 38);
    }

    /// 低层 API 的安全默认：未声明预裁剪的局部帧必须逐脏区 scissor 提交，
    /// 即使实例流没有按脏区裁剪也不能画到脏区外。这里强制 Window 走 fallback。
    #[test]
    fn safe_dirty_fallback_keeps_per_rect_scissor_semantics() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options = y901_runtime::Options::new("safe dirty fallback".to_string(), 160, 120);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_gpu(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_gpu("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }
        window.force_safe_dirty = true;

        let mut tree = UiTree::new(Box::new(PatchScene::new()));
        window.resize(&mut tree);
        tree.invalidate_all();
        let baseline = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("安全 fallback 基线帧的 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("安全 fallback 基线帧失败：{error}"),
        };
        let baseline_sentinel = rgba_at(&baseline.0, baseline.1, 80, 60);

        {
            let scene = tree
                .root_mut()
                .as_any_mut()
                .and_then(|any| any.downcast_mut::<PatchScene>())
                .expect("根节点必须是 PatchScene");
            scene.left = y901_ui::Color::rgb(1.0, 0.0, 0.0);
            scene.right = y901_ui::Color::rgb(0.0, 1.0, 1.0);
            scene.show_sentinel = false;
        }
        tree.invalidate_rect(PatchScene::left_rect());
        tree.invalidate_rect(PatchScene::right_rect());
        assert_eq!(tree.dirty().len(), 2);
        let partial = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("安全 fallback 局部帧的 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("安全 fallback 局部帧失败：{error}"),
        };
        let (probe, pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(probe.dirty_rects, 2);
        assert_eq!(probe.local_clear_draws, 2);
        assert_eq!(probe.instance_buffer_updates, 1);
        assert_eq!(
            probe.ui_draw_calls, 2,
            "安全 fallback 必须按脏区各提交一次整段实例流"
        );
        assert_eq!(
            probe.ui_instances_submitted,
            2 * pushed as u64,
            "fallback 的实例提交量应随脏区数线性增长，而不是合并提交"
        );
        let left = rgba_at(&partial.0, partial.1, 20, 20);
        let right = rgba_at(&partial.0, partial.1, 120, 20);
        assert!(
            left[0] > 180 && left[1] < 40 && left[2] < 40,
            "左侧应为红色：{left:?}"
        );
        assert!(
            right[1] > 180 && right[2] > 180 && right[0] < 40,
            "右侧应为青色：{right:?}"
        );
        assert_eq!(
            rgba_at(&partial.0, partial.1, 80, 60),
            baseline_sentinel,
            "逐脏区 scissor fallback 不得改写脏区外像素"
        );
    }

    /// 空实例流：仍要清屏并上屏，但不得上传实例缓冲，也不得提交零实例 Draw。
    #[test]
    fn empty_instance_stream_skips_upload_and_ui_draw() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options = y901_runtime::Options::new("empty instance stream".to_string(), 64, 48);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_gpu(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_gpu("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }

        let mut scene = PatchScene::new();
        scene.show_content = false;
        let mut tree = UiTree::new(Box::new(scene));
        window.resize(&mut tree);
        tree.invalidate_all();
        let frame = match render_snapshot(&mut window, &mut tree) {
            Ok(frame) => frame,
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("空帧渲染时 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("空帧渲染失败：{error}"),
        };
        let (probe, pushed) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (backend.gfx.last_submit_probe(), backend.instance_count())
        };
        assert_eq!(pushed, 0, "前提：该帧没有生成任何实例");
        assert_eq!(probe.dirty_rects, 1);
        assert_eq!(probe.local_clear_draws, 0, "整窗清屏不产生局部背景 quad");
        assert_eq!(probe.instance_buffer_updates, 0, "空实例流不得上传缓冲");
        assert_eq!(probe.instance_upload_bytes, 0);
        assert_eq!(probe.ui_draw_calls, 0, "空实例流不得提交 DrawInstanced");
        assert_eq!(probe.ui_instances_submitted, 0);

        let pixel = rgba_at(&frame.0, frame.1, 32, 24);
        assert!(
            pixel[0] <= 16 && pixel[1] <= 16 && pixel[2] <= 24 && pixel[3] >= 250,
            "空帧应为清屏色，实际 {pixel:?}"
        );
    }

    /// 大量实例：容量不足时必须扩容，但整帧仍然只上传一次、只提交一次。
    #[test]
    fn instance_capacity_expands_for_large_stream() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
        let options = y901_runtime::Options::new("large instance stream".to_string(), 64, 48);
        let mut window = match Window::create(&options) {
            Ok(w) => w,
            Err(err) => {
                skip_gpu(&format!("无法创建 D3D11 窗口：{err}"));
                return;
            }
        };
        if window.backend.is_none() {
            skip_gpu("窗口运行在软渲染模式（Y901_FORCE_SOFT）");
            return;
        }

        let extra = crate::backend::d3d11::INSTANCE_CAPACITY + 1;
        let mut scene = PatchScene::new();
        scene.show_content = false;
        scene.show_sentinel = false;
        scene.extra_rects = extra;
        let mut tree = UiTree::new(Box::new(scene));
        window.resize(&mut tree);
        tree.invalidate_all();
        match render_snapshot(&mut window, &mut tree) {
            Ok(_) => {}
            Err(error) if device_removed(&error) => {
                skip_gpu(&format!("大量实例渲染时 D3D 设备不可用：{error}"));
                return;
            }
            Err(error) => panic!("大量实例渲染失败：{error}"),
        }

        let (probe, pushed, capacity) = {
            let backend = window.backend.as_ref().expect("D3D11 后端");
            (
                backend.gfx.last_submit_probe(),
                backend.instance_count(),
                backend.gfx.instance_capacity(),
            )
        };
        assert_eq!(pushed, extra, "所有实例都必须进入本次提交");
        assert!(
            capacity > crate::backend::d3d11::INSTANCE_CAPACITY,
            "超过初始容量后必须扩容，实际容量 {capacity}"
        );
        assert!(capacity >= extra, "扩容容量必须装下全部实例");
        assert_eq!(probe.instance_buffer_updates, 1);
        assert_eq!(
            probe.instance_upload_bytes,
            extra as u64 * std::mem::size_of::<y901_runtime::gfx::GfxInstance>() as u64
        );
        assert_eq!(probe.ui_draw_calls, 1);
        assert_eq!(probe.ui_instances_submitted, extra as u64);
    }
}

// ---------------------------------------------------------------------------
// WindowBackend：把平台差异藏在这里
// ---------------------------------------------------------------------------

use y901_runtime::window::RenderOutcome;

impl Window {
    fn cap_wait_for_font_refresh(&self, wait_ms: u32) -> u32 {
        self.with_live_shared(None, |shared| shared.font_refresh.wait_cap(Instant::now()))
            .map_or(wait_ms, |remaining| wait_ms.min(ceil_wait_ms(remaining)))
    }

    fn keyboard_focus_target(&self) -> HWND {
        self.popup_surfaces
            .keyboard_focus_target()
            .unwrap_or(self.hwnd)
    }

    fn apply_keyboard_focus_target(&mut self, focus_target: HWND) -> Result<(), String> {
        unsafe {
            SetLastError(0);
        }
        let previous_focus = unsafe { SetFocus(focus_target) };
        if previous_focus.is_null() {
            let error = unsafe { GetLastError() };
            if error != 0 {
                return Err(format!(
                    "SetFocus 被系统拒绝（target=0x{:X}, GetLastError={error}）",
                    focus_target as isize
                ));
            }
        }
        let actual = unsafe { GetFocus() };
        if actual != focus_target {
            return Err(format!(
                "SetFocus 后焦点未落到目标（target=0x{:X}, actual=0x{:X}）",
                focus_target as isize, actual as isize
            ));
        }
        if focus_target == self.hwnd {
            let _ = bind_ime_owner(self.hwnd, self.hwnd);
        } else if crate::popup_surface::bind_popup_ime_source(focus_target, self.hwnd).is_none() {
            return Err(format!(
                "SetFocus 后原生弹层 IME 身份失效（target=0x{:X}）",
                focus_target as isize
            ));
        }
        Ok(())
    }

    /// 供无法取得 Windows 前台激活权限的集成测试复用生产焦点目标逻辑。
    ///
    /// 这不放宽 [`WindowBackend::request_focus`] 的前台校验；生产路径仍先要求
    /// `SetForegroundWindow` 成功。测试只跳过被系统策略拒绝的前台步骤，验证
    /// 当前弹层不会被主窗口抢走键盘焦点。
    #[doc(hidden)]
    pub fn request_keyboard_focus_for_test(&mut self) -> Result<(), String> {
        self.require_live_own("测试请求键盘焦点")?;
        self.apply_keyboard_focus_target(self.keyboard_focus_target())
    }
}

/// 聚焦前只恢复最小化窗口；最大化窗口必须保持最大化。
fn restore_window_for_focus(hwnd: HWND) {
    // SAFETY: 调用方在窗口自己的 UI 线程上传入仍由当前生命周期确认的 HWND。
    // IsIconic 只查询状态；仅当窗口确实最小化时才调用 ShowWindow。
    if unsafe { IsIconic(hwnd) } != 0 {
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
        }
    }
}

/// 把窗口切换到目标状态，并验证平台真实状态已经到达。
///
/// `ShowWindow` 的返回值只表示“调用前是否可见”，不能用来判断目标状态是否
/// 达成；这里用 `IsIconic` / `IsZoomed` 读取真实状态再验证。已处于目标状态
/// 时直接返回，避免重复的 `WM_SIZE` 与状态事件。Win32 的 `SW_RESTORE` 会
/// 激活窗口；程序化恢复与聚焦是两条独立契约，`request_focus` 仍单独负责
/// 前台请求。
fn apply_window_state(hwnd: HWND, state: WindowState) -> Result<(), String> {
    let current = if unsafe { IsIconic(hwnd) } != 0 {
        WindowState::Minimized
    } else if unsafe { IsZoomed(hwnd) } != 0 {
        WindowState::Maximized
    } else {
        WindowState::Normal
    };
    if current == state {
        return Ok(());
    }
    let command = match state {
        WindowState::Normal => SW_RESTORE,
        WindowState::Minimized => SW_MINIMIZE,
        WindowState::Maximized => SW_MAXIMIZE,
    };
    unsafe {
        ShowWindow(hwnd, command);
    }
    let actual = if unsafe { IsIconic(hwnd) } != 0 {
        WindowState::Minimized
    } else if unsafe { IsZoomed(hwnd) } != 0 {
        WindowState::Maximized
    } else {
        WindowState::Normal
    };
    if actual != state {
        return Err(format!(
            "ShowWindow 后窗口状态未达到目标（期望 {:?}，实际 {:?}，hwnd=0x{:X}）",
            state, actual, hwnd as isize
        ));
    }
    Ok(())
}

impl y901_runtime::window::WindowBackend for Window {
    fn request_focus(&mut self) -> Result<(), String> {
        self.require_live_own("请求窗口聚焦")?;
        // SAFETY: HWND 已由生命周期身份确认仍属于本对象；恢复动作只在窗口
        // 自己的 UI 线程上执行（run_loop 的会话控制路径）。
        restore_window_for_focus(self.hwnd);
        self.require_live_own("请求窗口聚焦")?;

        unsafe {
            SetLastError(0);
        }
        let foreground = unsafe { SetForegroundWindow(self.hwnd) };
        if foreground == 0 {
            let error = unsafe { GetLastError() };
            return Err(format!(
                "SetForegroundWindow 被系统拒绝（hwnd=0x{:X}, GetLastError={error}）",
                self.hwnd as isize
            ));
        }

        self.require_live_own("请求窗口聚焦")?;
        // 前台激活可能派发消息并改变原生表面；必须在恢复前台后重新解析输入
        // owner。可聚焦原生弹层存在时，Main 只是背景，不能把它从弹层手里抢走。
        let focus_target = self.keyboard_focus_target();
        self.apply_keyboard_focus_target(focus_target)
    }

    fn apply_window_attributes(&mut self, attributes: WindowAttributes) -> Result<(), String> {
        self.apply_window_attributes_impl(attributes)
    }

    fn set_fullscreen(&mut self, on: bool) -> Result<(), String> {
        Window::set_fullscreen(self, on)
    }

    fn set_window_state(&mut self, state: WindowState) -> Result<(), String> {
        self.require_live_own("切换窗口状态")?;
        apply_window_state(self.hwnd, state)?;
        self.require_live_own("切换窗口状态")?;
        Ok(())
    }

    fn debug_waker(&self) -> Option<std::sync::Arc<dyn y901_runtime::Waker>> {
        Some(<Self as y901_runtime::EventSource>::waker(self))
    }

    /// 先泵一次消息；没有事件且允许等待时，才真的睡一次。
    ///
    /// 这与旧循环的“事件 → 处理 → 空闲时 `wait_message`”等价：
    /// `run_loop` 在上一帧有工作时传 `wait_ms = 0`，因此不会在忙时睡眠。
    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        if !self.is_live_own() {
            self.lifecycle.destroyed.store(true, Ordering::SeqCst);
            self.forced_close = true;
            return Some(Vec::new());
        }
        // 全屏下的 Esc：`wndproc` 只能置标志，在这里（`&mut self`）执行切换。
        // 放在 `pump` 之前：切换应在本次事件交付前完成。
        let want_exit_fs = self.with_live_shared(false, |shared| {
            std::mem::replace(&mut shared.want_exit_fs, false)
        });
        if want_exit_fs && self.fullscreen {
            if let Err(e) = self.set_fullscreen(false) {
                eprintln!("[y901] 退出全屏失败：{e}");
            }
        }
        if !self.pump() {
            // `WM_QUIT` / 本窗口销毁可能与本轮普通消息一起到达；`pump()` 已置位
            // forced_close。
            // 即使窗口已不可恢复，已经派发到队列的输入/最终会话通知也必须
            // 交给 runtime 处理。
            return Some(self.drain_events());
        }
        let wait_ms = self
            .soft_present_retry
            .wait_cap_ms()
            .map_or(wait_ms, |retry_ms| wait_ms.min(retry_ms));
        let wait_ms = self.cap_wait_for_font_refresh(wait_ms);
        let mut evs = self.drain_events();
        for e in &evs {
            if let RawEvent::SetCursor { x, y } = e {
                self.pending_cursor = Some(y901_ui::Pos::new(*x, *y));
            }
        }
        if evs.is_empty() && wait_ms > 0 {
            let wait_ms = self.cap_wait_for_font_refresh(wait_ms);
            let _ = self.wait_message(wait_ms);
            if !self.pump() {
                return Some(self.drain_events());
            }
            evs = self.drain_events();
            for e in &evs {
                if let RawEvent::SetCursor { x, y } = e {
                    self.pending_cursor = Some(y901_ui::Pos::new(*x, *y));
                }
            }
        }
        Some(evs)
    }

    fn take_forced_close(&mut self) -> bool {
        std::mem::take(&mut self.forced_close)
    }

    fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    fn relayout(&mut self, tree: &mut UiTree) {
        self.resize(tree);
    }

    /// **脏区判定在这一层**：`render_inner` 见 `tree.dirty().is_empty()` 就直接返回。
    /// `run_loop` 不再查脏区，所以只有这一层判定。
    ///
    /// `had_dirty` 在调用**之前**取一次，仅用于回答“本帧动了没有”；
    /// 它不参与决策（决策仍在 `render_inner` 里）。
    /// 空闲时也把无障碍树推一次（见 trait 里 `refresh_a11y` 的说明）。
    fn refresh_a11y(&mut self, tree: &mut UiTree) {
        #[cfg(feature = "a11y")]
        if self.a11y.borrow().is_some() {
            self.pump_a11y(tree);
        }
        #[cfg(not(feature = "a11y"))]
        let _ = tree;
    }

    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        // **测试开关**：强制 render 失败，用于验证 `Window::Drop` 的**异常路径兜底**。
        //
        // 为何用 `OnceLock` 而不是每帧 `std::env::var_os`：`render` 是**每帧**调用的热路径，
        // 环境变量查找虽然很快，但"每帧都去问一次系统"是不必要的。
        // 只读一次、缓存一辈子。
        static SIMULATE_FAIL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let simulate =
            *SIMULATE_FAIL.get_or_init(|| std::env::var_os("Y901_SIMULATE_RENDER_FAIL").is_some());
        if simulate {
            return Err("模拟 render 失败（Y901_SIMULATE_RENDER_FAIL）".to_string());
        }

        // 瞬态上屏失败在 `render_with_policy` 内部转为 RetryScheduled；
        // 只有连续失败超过明确阈值或遇到不可恢复错误才返回 Err。
        self.render_with_policy(tree, 1)
    }

    fn set_theme(&mut self, theme: y901_ui::theme::Theme) -> Result<(), String> {
        Window::set_theme(self, theme)
    }

    fn take_system_theme_update(&mut self) -> Option<y901_ui::theme::Theme> {
        let mode = self.theme_mode?;
        if mode != y901_ui::theme::ThemeMode::System {
            return None;
        }
        let pending = self.with_live_shared(false, |shared| {
            std::mem::take(&mut shared.theme_change_pending)
        });
        if !pending {
            return None;
        }
        system_theme_update(Some(mode), crate::system_theme(), self.popup_theme)
    }

    fn suppress_system_theme_updates(&mut self) {
        self.theme_mode = None;
        self.with_live_shared((), |shared| {
            shared.theme_change_pending = false;
        });
    }

    fn set_font(&mut self, font: &y901_runtime::FontConfig) -> Result<(), String> {
        Window::set_font(self, font)
    }

    fn after_event(&mut self, tree: &mut UiTree) {
        if self.is_live_own() {
            self.cancel_ime_on_focus_change(tree);
            self.sync_tsf_for_tree(tree, false);
        }
    }

    fn ime_event_is_current(&self, epoch: u64) -> bool {
        // 先确认窗口身份；身份失效时不能把任何事件（包括 epoch == 0）当成有效。
        let live = self.is_live_own();
        let current_epoch = self.with_live_shared(0, |shared| shared.ime.epoch());
        ime_event_epoch_is_current(epoch, live, current_epoch)
    }

    /// 渲染前的平台收尾：IME 定位、字体请求、重绘请求、光标形状、**快照请求**。
    ///
    /// ⚠️ **副作用**：`host.take_snapshot_request()` 为真时会调 `tree.invalidate_all()`，
    /// 因为快照必须拿到一帧**完整**的像素。这个调用改变了 `tree` 的脏区状态，
    /// 所以它不能放在渲染之后。
    fn after_frame(&mut self, tree: &mut UiTree, host: &mut dyn y901_runtime::Host) {
        if !self.is_live_own() {
            return;
        }
        // after_frame 是正常 runtime 的帧边界。树级 Lost 必须先于平台 pending
        // 和 close_native_popups 收口：先释放 OS capture/ack epoch，控件才
        // 能收到恰好一次 pointer_capture_lost；随后关闭路径看到 capture
        // 已空，不会重复回调。
        let stack = tree.native_popup_stack();
        let _ = self.reconcile_native_popup_pointer_capture_loss(tree, stack.as_ref());
        // 平台收回捕获/应用失焦不能跨帧悬挂。必须先于关闭原生弹层消费：
        // 树内 capture 仍在时由这里调用控件的一次 `pointer_capture_lost`；
        // 若随后关闭弹层，关闭路径看到 capture 已清空，不会重复回调。
        if take_pointer_capture_lost(self.hwnd) && tree.notify_pointer_capture_lost() {
            // `pointer_capture_lost` 没有 EventCtx，控件无法自行标脏；
            // 拖拽高亮/游标可能已经改变，平台取消手势必须补一帧整窗重绘。
            tree.invalidate_all();
        }
        let dismiss_native_popups = self.with_live_shared(false, |shared| {
            std::mem::replace(&mut shared.dismiss_native_popups, false)
        });
        let dismissed = dismiss_native_popups && tree.close_native_popups() > 0;
        self.cancel_ime_on_focus_change(tree);
        if tree.popup_hosting() == PopupHosting::NativeWhenClipped {
            self.apply_pending_ime_for_native_stack(tree, host, dismissed);
        } else {
            // 非原生宿主没有 owner-local 坐标空间，保持旧 Host 路径。
            self.last_requested_native_popup_ids.clear();
            if let Some((x, y)) = host.ime_position(tree) {
                self.submit_ime_target(self.hwnd, x, y);
            }
        }
        self.sync_tsf_for_tree(tree, true);
        if let Some(font) = host.take_font_request() {
            match Window::set_font(self, &font) {
                Ok(()) => {
                    self.resize(tree);
                    tree.invalidate_all();
                }
                Err(err) => eprintln!("[y901] 切换字体失败: {err}"),
            }
        }
        if let Err(err) = self.consume_pending_font_change(tree, Instant::now()) {
            eprintln!("[y901] 系统字体变化后刷新失败: {err}");
        }
        // ---- **DPI 变化消费**（WM_DPICHANGED 写入的标记）----
        //
        // `take()` 后置 None → **只在真正变化的那一帧重建**，不会每帧重建。
        if let Err(err) = self.consume_pending_dpi(tree) {
            eprintln!("[y901] DPI 变化后重建字体失败: {err}");
        }
        if self.take_repaint_request() {
            if self.soft_present_retry.consecutive_failures > 0 {
                self.soft_present_retry.repaint_requests_consumed = self
                    .soft_present_retry
                    .repaint_requests_consumed
                    .saturating_add(1);
            }
            tree.invalidate_all();
        }
        if let Some(pos) = self.pending_cursor.take() {
            self.set_cursor(tree.cursor_at(pos));
        }
        if host.take_snapshot_request() {
            tree.invalidate_all();
            self.request_snapshot();
        }
        // ---- **无障碍树推送**（feature `a11y`）----
        //
        // 每帧推整棵树：`snapshot()` 本来就要遍历一次，而 AccessKit 的
        // `update_if_active` 在**没有 UIA 客户端时是空操作**，所以代价只有一次快照，
        // 换来的是永远不会出现"无障碍树与界面不一致"。
        #[cfg(feature = "a11y")]
        self.pump_a11y(tree);
    }

    fn after_present(&mut self, _tree: &mut UiTree, host: &mut dyn y901_runtime::Host) {
        if let Some((pixels, w, h)) = self.take_snapshot() {
            host.on_snapshot(&pixels, w, h);
        }
    }

    /// D3D11 与 `--force-soft` 两条路径都接入统计，但**种类不同**（能力表不同）。
    ///
    /// 为什么必须由窗口自报而不能让 runtime 猜：两条路径在同一个 `Window` 类型里
    ///（`soft` / `backend` 二选一，见结构体字段），runtime 无法区分；而种类决定
    /// 能力表（哪些阶段可测），能力表又是 `validate()` 拒绝伪造数据的依据。
    /// 返回 `None` 时 runtime **不会创建统计对象**，因此也不会有任何计时开销。
    fn render_stats_backend(&self) -> Option<y901_runtime::render_stats::BackendKind> {
        if self.backend.is_some() {
            Some(y901_runtime::render_stats::BackendKind::D3d11)
        } else if self.soft.is_some() {
            // `--force-soft`：纯 CPU 路径（能力表与 D3D11 不同，必须分开自报）。
            Some(y901_runtime::render_stats::BackendKind::Soft)
        } else {
            None
        }
    }

    /// 调试 probe 的按需统计：D3D11 与 forced-soft 两条路径各自设置覆盖位。
    ///
    /// 返回 `true` 只表示本窗口有一条活跃渲染路径可供采样；真正是否有
    /// 后端阶段数据仍由 `take_render_stats()` 的三态口径决定。
    fn set_forced_render_stats(&mut self, enabled: bool) -> bool {
        if let Some(backend) = self.backend.as_mut() {
            backend.set_stats_forced(enabled);
            return true;
        }
        if self.soft.is_some() {
            self.soft_stats.set_forced(enabled);
            return true;
        }
        false
    }

    /// 保存 runtime 产出的本帧 Inspector overlay；`None` 表示关闭。
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    fn set_inspector_overlay(
        &mut self,
        overlay: Option<y901_runtime::inspector::InspectorOverlay>,
    ) {
        self.inspector_overlay = overlay;
    }

    /// 取走后端本帧统计（取走语义；未接入/关闭统计时 `None`）。
    fn take_render_stats(&mut self) -> Option<y901_runtime::render_stats::RenderStats> {
        match self.backend.as_mut() {
            Some(b) => b.take_render_stats(),
            None => self.soft_stats.take(),
        }
    }
}

#[cfg(feature = "a11y")]
impl Window {
    const POPUP_A11Y_FALLBACK_LABEL: &'static str = "Popup";

    /// 推主窗口与所有原生弹层的无障碍树，并回派读屏器动作。
    ///
    /// `snapshot()` 只取一次。原生弹层先准备并推送自己的 surface-local 子树；
    /// **只有推送成功的 id** 才从主窗口树里移除。快照缺失、矩形非法、rebase
    /// 失败或推送失败时，弹层子树仍留在主树，作为读屏器降级路径。
    ///
    /// 动作回派使用各根**最近一次推送的** [`y901_a11y::NodeIdMap`]；焦点动作走
    /// `UiTree::set_focus`，其余动作交给 [`y901_a11y::route_action`] 转换成控件动作。
    ///
    /// 为什么必须用映射表而不是"前序遍历序号"：`NodeId` 现在是 Y901 节点 id 的
    /// **稳定哈希**（跨帧不变），而序号会随"删掉一行"整体前移 —— 读屏器的动作是
    /// **异步**到达的，按序号反查就会点到邻居身上（审计 #6 的原始症状）。
    /// 用表还有一个好处：**已删除节点**的动作查不到 → 显式丢弃，不会误路由。
    fn pump_a11y(&mut self, tree: &mut UiTree) {
        let active_popups: Vec<(String, u32, u32)> = self
            .popup_surfaces
            .entries
            .iter()
            .filter(|entry| entry.surface.a11y_active())
            .map(|entry| {
                let (width, height) = entry.surface.physical_size();
                (entry.id().to_string(), width, height)
            })
            .collect();
        if self.a11y.borrow().is_none() && active_popups.is_empty() {
            return;
        }

        // 每帧只快照一次：主窗口和所有弹层都从同一帧的语义树拆出，
        // 避免各自重走 Widget::semantics() 后得到不同 revision。
        let snapshot = tree.snapshot();

        // 先在快照上准备并提交独立根。`push_a11y` 成功后才把 id 记入
        // committed；若快照缺失、几何无效或推送失败，主树会保留该子树。
        let mut committed_popup_ids = Vec::new();
        for PreparedPopupA11y {
            id,
            update,
            node_ids,
        } in prepare_popup_a11y_updates(&snapshot, &active_popups)
        {
            let committed = self
                .popup_surfaces
                .get_mut(&id)
                .is_some_and(|entry| entry.surface.push_a11y(update, node_ids));
            if committed {
                committed_popup_ids.push(id);
            }
        }

        let (main_root, _) = y901_a11y::split_root_popup_subtrees(snapshot, &committed_popup_ids);

        let mut main_actions = Vec::new();
        if let Some(bridge) = self.a11y.borrow_mut().as_mut() {
            let (mut update, node_ids) = y901_a11y::to_tree_update_with_map(main_root);
            // 根节点（窗口）也要有名字：读屏器进入应用时先念它。
            // 名字来源就是窗口标题，固定且不拼接控件内容。
            y901_a11y::ensure_update_root_label(&mut update, &self.a11y_window_name);
            bridge.push(update);
            // 记住本帧映射：动作可能下一帧才到，但那时树已经变了，
            // 用最近一次推送的映射才是“用户看到的那棵树”。
            self.a11y_node_ids = node_ids;
            while let Some(request) = bridge.poll_action() {
                main_actions.push(request);
            }
        }
        for request in &main_actions {
            match y901_a11y::dispatch_action_request(tree, &self.a11y_node_ids, request) {
                y901_a11y::A11yActionOutcome::NodeGone => {
                    warn_stale_a11y_action("主窗口", request.target_node);
                }
                y901_a11y::A11yActionOutcome::Applied
                | y901_a11y::A11yActionOutcome::Ignored
                | y901_a11y::A11yActionOutcome::Unsupported => {}
            }
        }

        // UIA 回调可能来自其它线程；只有这里（窗口主线程）才应用动作。
        for entry in &mut self.popup_surfaces.entries {
            let actions = entry.surface.take_a11y_actions();
            if actions.is_empty() {
                continue;
            }
            let Some(map) = entry.surface.a11y_node_ids() else {
                continue;
            };
            for request in &actions {
                match y901_a11y::dispatch_action_request(tree, map, request) {
                    y901_a11y::A11yActionOutcome::NodeGone => {
                        warn_stale_a11y_action(entry.id(), request.target_node);
                    }
                    y901_a11y::A11yActionOutcome::Applied
                    | y901_a11y::A11yActionOutcome::Ignored
                    | y901_a11y::A11yActionOutcome::Unsupported => {}
                }
            }
        }
    }
}

#[cfg(feature = "a11y")]
struct PreparedPopupA11y {
    id: String,
    update: y901_a11y::accesskit::TreeUpdate,
    node_ids: y901_a11y::platform::NodeIdMap,
}

/// 从同一帧快照中为候选弹层准备 surface-local UIA 更新。
///
/// 这里只做事务式准备，不碰表面生命周期。调用方必须在 `push_a11y` 返回
/// `true` 后才把该 id 从主树过滤；任何一步失败都让调用方保留主树降级。
#[cfg(feature = "a11y")]
fn prepare_popup_a11y_updates(
    snapshot: &y901_ui::NodeInfo,
    candidates: &[(String, u32, u32)],
) -> Vec<PreparedPopupA11y> {
    candidates
        .iter()
        .filter_map(|(id, physical_width, physical_height)| {
            let Some(mut popup_root) = snapshot
                .children
                .iter()
                .find(|child| child.id == *id)
                .cloned()
            else {
                warn_missing_popup_a11y_snapshot(id);
                return None;
            };
            let origin = popup_root.rect;
            if !y901_a11y::rebase_subtree_to_surface_with_size(
                &mut popup_root,
                origin,
                *physical_width as f32,
                *physical_height as f32,
            ) {
                warn_invalid_popup_a11y_bounds(id);
                return None;
            }
            let (mut update, node_ids) = y901_a11y::to_tree_update_with_map(popup_root);
            y901_a11y::ensure_update_root_label(&mut update, Window::POPUP_A11Y_FALLBACK_LABEL);
            Some(PreparedPopupA11y {
                id: id.clone(),
                update,
                node_ids,
            })
        })
        .collect()
}

#[cfg(feature = "a11y")]
fn warn_stale_a11y_action(source: &str, node: y901_a11y::accesskit::NodeId) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "[y901] {source} 的无障碍动作指向已不存在的节点（AccessKit id {node:?}），已丢弃"
        );
    }
}

#[cfg(feature = "a11y")]
fn warn_missing_popup_a11y_snapshot(id: &str) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "[y901] 原生弹层 {id} 在本帧语义快照中缺失，已保留主窗口 UIA 降级路径；原生表面继续运行"
        );
    }
}

#[cfg(feature = "a11y")]
fn warn_invalid_popup_a11y_bounds(id: &str) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "[y901] 原生弹层 {id} 的无障碍边界不是有限 surface-local 坐标，已跳过本次 UIA 更新；原生表面继续运行"
        );
    }
}

#[cfg(all(test, feature = "a11y"))]
mod popup_a11y_fallback_tests {
    use super::{prepare_popup_a11y_updates, PreparedPopupA11y};
    use y901_ui::{NodeInfo, Rect, Role as UiRole, Semantics};

    fn node(id: &str, role: &'static str, rect: Rect) -> NodeInfo {
        NodeInfo {
            id: id.to_string(),
            role: UiRole(role),
            rect,
            focused: false,
            semantics: Semantics::default().exposed(true),
            active_descendant: None,
            children: Vec::new(),
        }
    }

    fn snapshot(popup_rect: Rect, item_rect: Rect) -> NodeInfo {
        let mut root = node("root", "window", Rect::new(0.0, 0.0, 640.0, 480.0));
        let mut menu = node("menu", "menu", popup_rect);
        menu.children
            .push(node("menu#item0", "menu_item", item_rect));
        root.children.push(menu);
        root
    }

    fn prepared_ids(prepared: &[PreparedPopupA11y]) -> Vec<String> {
        prepared.iter().map(|popup| popup.id.clone()).collect()
    }

    fn candidates(ids: &[&str]) -> Vec<(String, u32, u32)> {
        ids.iter().map(|id| ((*id).to_string(), 120, 40)).collect()
    }

    #[test]
    fn invalid_popup_origin_keeps_popup_in_main_tree() {
        let root = snapshot(
            Rect::new(f32::NAN, 200.0, 120.0, 40.0),
            Rect::new(310.0, 210.0, 100.0, 20.0),
        );
        let prepared = prepare_popup_a11y_updates(&root, &candidates(&["menu"]));
        assert!(prepared.is_empty(), "非有限 origin 不得生成独立弹层更新");

        let (main, popups) = y901_a11y::split_root_popup_subtrees(root, &prepared_ids(&prepared));
        assert!(popups.is_empty());
        assert!(main.find("menu").is_some(), "rebase 失败时弹层必须留在主树");
        assert!(main.find("menu#item0").is_some());
    }

    #[test]
    fn invalid_child_geometry_keeps_popup_in_main_tree() {
        let root = snapshot(
            Rect::new(300.0, 200.0, 120.0, 40.0),
            Rect::new(310.0, 210.0, f32::INFINITY, 20.0),
        );
        let prepared = prepare_popup_a11y_updates(&root, &candidates(&["menu"]));
        assert!(prepared.is_empty(), "子树任一非法坐标都不得发布独立弹层根");

        let (main, _) = y901_a11y::split_root_popup_subtrees(root, &prepared_ids(&prepared));
        assert!(main.find("menu").is_some());
        assert!(main.find("menu#item0").is_some());
    }

    #[test]
    fn prepared_popup_is_only_removed_after_successful_commit() {
        let root = snapshot(
            Rect::new(300.0, 200.0, 120.0, 40.0),
            Rect::new(310.0, 210.0, 100.0, 20.0),
        );
        let prepared = prepare_popup_a11y_updates(&root, &candidates(&["menu"]));
        assert_eq!(prepared.len(), 1);

        // 模拟 `push_a11y` 失败：没有 committed id，主树仍保留完整弹层子树。
        let (main, popups) = y901_a11y::split_root_popup_subtrees(root, &[]);
        assert!(popups.is_empty());
        assert!(main.find("menu").is_some());
        assert!(main.find("menu#item0").is_some());
    }

    #[test]
    fn committed_popup_is_removed_from_main_tree() {
        let root = snapshot(
            Rect::new(300.0, 200.0, 120.0, 40.0),
            Rect::new(310.0, 210.0, 100.0, 20.0),
        );
        let prepared = prepare_popup_a11y_updates(&root, &candidates(&["menu"]));
        assert_eq!(prepared.len(), 1);
        assert!(
            prepared[0].node_ids.accesskit_of("menu#item0").is_some(),
            "独立根更新必须包含弹层子项"
        );

        let (main, popups) = y901_a11y::split_root_popup_subtrees(root, &prepared_ids(&prepared));
        assert_eq!(popups.len(), 1);
        assert!(main.find("menu").is_none(), "已提交独立根的弹层不得重复");
        assert!(main.find("menu#item0").is_none());
    }

    #[test]
    fn popup_a11y_bounds_follow_physical_surface_scale() {
        let root = snapshot(
            Rect::new(300.0, 200.0, 120.0, 40.0),
            Rect::new(310.0, 210.0, 100.0, 20.0),
        );
        let prepared = prepare_popup_a11y_updates(&root, &[("menu".to_string(), 180, 60)]);
        assert_eq!(prepared.len(), 1);
        let target = prepared[0]
            .node_ids
            .accesskit_of("menu#item0")
            .expect("弹层子项的 AccessKit id");
        let bounds = prepared[0]
            .update
            .nodes
            .iter()
            .find(|(id, _)| *id == target)
            .and_then(|(_, node)| node.bounds())
            .expect("弹层子项 bounds");
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (15.0, 15.0, 165.0, 45.0),
            "独立表面 1.5x 物理尺寸必须同步缩放到 UIA bounds"
        );
    }
}

#[cfg(test)]
mod physical_font_size_tests {
    use super::physical_font_size;

    /// **回归**：DPI=100% 时逻辑字号即物理字号。
    #[test]
    fn scale_one_is_identity() {
        assert_eq!(physical_font_size(16.0, 1.0), 16.0);
    }

    /// **回归（本 bug 的核心）**：DPI=125%、逻辑 16 → 物理 **20**。
    ///
    /// 修复前：`after_frame` 里 `take_font_request` 分支把逻辑值直接交给 `set_font`
    /// → 用户在设置里改字号后，125% 下字号会从 20px 掉回 16px（**变小 20%**）。
    #[test]
    fn scale_125_grows_size() {
        assert_eq!(physical_font_size(16.0, 1.25), 20.0);
    }

    /// 极端缩放（200%）与下限 1px。
    #[test]
    fn scale_200_and_floor() {
        assert_eq!(physical_font_size(13.0, 2.0), 26.0);
        assert_eq!(physical_font_size(0.1, 1.25), 1.0, "物理字号不得小于 1px");
    }

    /// **双重缩放守卫**：DPI 从 1.0 变到 1.25 后，逻辑 16 必须只乘**一次**得 20。
    ///
    /// 若 `WM_DPICHANGED` 路径也自己乘一次（传物理值），而 `set_font` 内部又乘一次，
    /// 结果会是 `16 × 1.25 × 1.25 = 25` —— 这条断言就是那个 bug 的探测器。
    #[test]
    fn dpi_change_does_not_double_scale() {
        let logical = 16.0_f32;
        let new_scale = 1.25_f32;
        let physical = physical_font_size(logical, new_scale);
        assert_eq!(physical, 20.0, "只乘一次：16 × 1.25 = 20");
        assert_ne!(
            physical, 25.0,
            "16 × 1.25 × 1.25 = 25 说明发生了双重缩放（调用方与 set_font 各乘了一次）"
        );
    }
}
/// **DPI → 缩放比**的契约测试（纯函数，无需真实窗口）。
#[cfg(test)]
mod scale_from_dpi_tests {
    use super::scale_from_dpi;

    /// 100% 显示器：96 DPI → 1.0。
    #[test]
    fn dpi_96_is_scale_one() {
        assert_eq!(scale_from_dpi(96), 1.0);
    }

    /// 125% 显示器（120 DPI）→ 1.25 —— 本机实测值。
    #[test]
    fn dpi_120_is_scale_125() {
        assert_eq!(scale_from_dpi(120), 1.25);
    }

    /// 150% 显示器（144 DPI）→ 1.5。
    #[test]
    fn dpi_144_is_scale_150() {
        assert_eq!(scale_from_dpi(144), 1.5);
    }

    /// 防御：`GetDpiForWindow` 返回 0（失败）时归一，不会得到 0 倍缩放。
    #[test]
    fn dpi_zero_falls_back_to_one() {
        assert_eq!(scale_from_dpi(0), 1.0);
    }
}

#[cfg(test)]
mod system_theme_tests {
    use super::{
        setting_change_affects_appearance, system_theme_update, wndproc, Options, Window,
        WM_SETTINGCHANGE, WM_SYSCOLORCHANGE,
    };
    use y901_runtime::window::WindowBackend;
    use y901_ui::theme::{SystemTheme, Theme, ThemeMode};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn theme_update_is_gated_by_mode_and_deduplicated() {
        let dark = Theme::DARK;
        assert_eq!(
            system_theme_update(None, SystemTheme::LIGHT, dark),
            None,
            "未选择模式时不得自动切换主题"
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::Dark), SystemTheme::LIGHT, dark),
            None,
            "固定模式不得响应系统变化"
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::System), SystemTheme::DARK, dark),
            None,
            "系统快照与当前主题相同时不得重复 invalidate"
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::System), SystemTheme::LIGHT, dark),
            Some(Theme::LIGHT)
        );
        assert_eq!(
            system_theme_update(Some(ThemeMode::System), SystemTheme::HIGH_CONTRAST, dark),
            Some(Theme::HIGH_CONTRAST),
            "高对比必须优先于普通深浅色"
        );
    }

    #[test]
    fn setting_change_names_are_classified_conservatively() {
        let immersive = wide("ImmersiveColorSet");
        let high_contrast = wide("HighContrast");
        let mouse = wide("Mouse");
        assert!(unsafe { setting_change_affects_appearance(immersive.as_ptr() as isize) });
        assert!(unsafe { setting_change_affects_appearance(high_contrast.as_ptr() as isize) });
        assert!(
            !unsafe { setting_change_affects_appearance(mouse.as_ptr() as isize) },
            "无关系统设置不应触发注册表查询"
        );
        assert!(
            unsafe { setting_change_affects_appearance(0) },
            "lParam=0 表示未指明设置，必须保守检查"
        );
    }

    #[test]
    fn wm_setting_change_marks_pending_and_is_consumed_once() {
        let options = Options::new("theme follow", 320, 200).theme_mode(ThemeMode::System);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();

        let immersive = wide("ImmersiveColorSet");
        let _ = unsafe { wndproc(hwnd, WM_SETTINGCHANGE, 0, immersive.as_ptr() as isize) };
        assert!(
            window.with_live_shared(false, |shared| shared.theme_change_pending),
            "外观相关的 WM_SETTINGCHANGE 必须置位主题检查标记"
        );
        // 结果取决于测试机当前主题；这里只验证标记被恰好消费一次。
        let _ = window.take_system_theme_update();
        assert!(
            !window.with_live_shared(false, |shared| shared.theme_change_pending),
            "主题阶段必须取走标记，避免每帧重复查询"
        );

        let mouse = wide("Mouse");
        let _ = unsafe { wndproc(hwnd, WM_SETTINGCHANGE, 0, mouse.as_ptr() as isize) };
        assert!(
            !window.with_live_shared(false, |shared| shared.theme_change_pending),
            "无关设置不得触发主题检查"
        );

        let _ = unsafe { wndproc(hwnd, WM_SYSCOLORCHANGE, 0, 0) };
        assert!(
            window.with_live_shared(false, |shared| shared.theme_change_pending),
            "WM_SYSCOLORCHANGE 必须无条件触发主题检查"
        );
    }
}

/// ShowWindow 后的客户区重算（无需真窗口，直接验证 DPI 反算公式）。
#[cfg(test)]
mod show_window_dpi_tests {
    use super::{client_size_from_dip, outer_size_for_client};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
    use windows_sys::Win32::UI::WindowsAndMessaging::WS_OVERLAPPEDWINDOW;

    fn non_client_delta(dpi: u32) -> (i32, i32) {
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: 100,
            bottom: 100,
        };
        // SAFETY：纯计算，不接触窗口句柄。
        unsafe {
            AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, 0, 0, dpi);
        }
        (
            (frame.right - frame.left) - 100,
            (frame.bottom - frame.top) - 100,
        )
    }

    fn client_from_outer(outer: (i32, i32), dpi: u32) -> (i32, i32) {
        let (dx, dy) = non_client_delta(dpi);
        (outer.0 - dx, outer.1 - dy)
    }

    #[test]
    fn dip_client_size_uses_effective_scale() {
        assert_eq!(client_size_from_dip(800, 600, 1.0), (800, 600));
        assert_eq!(client_size_from_dip(800, 600, 1.25), (1000, 750));
        assert_eq!(client_size_from_dip(801, 601, 1.25), (1001, 751));
        assert_eq!(client_size_from_dip(0, 0, 1.25), (1, 1));
    }

    /// 回归：按系统 DPI 反算的外框落到 125% 显示器后客户区会偏小。
    /// 必须用窗口真实 DPI 再反算一次，才能让物理客户区 = round(DIP × scale)。
    #[test]
    fn stale_system_dpi_outer_is_corrected_with_window_dpi() {
        let desired = client_size_from_dip(800, 600, 1.25);
        let stale_outer = outer_size_for_client(desired.0, desired.1, 96);
        let stale_client = client_from_outer(stale_outer, 120);
        assert_ne!(
            stale_client,
            (desired.0 as i32, desired.1 as i32),
            "前置条件：96 DPI 外框在 120 DPI 下必须产生错误的客户区"
        );

        let corrected_outer = outer_size_for_client(desired.0, desired.1, 120);
        assert_eq!(
            client_from_outer(corrected_outer, 120),
            (1000, 750),
            "按窗口实际 DPI 反算后客户区必须精确回到 DIP 目标"
        );
    }

    #[test]
    fn same_dpi_outer_round_trips() {
        let desired = client_size_from_dip(640, 320, 1.5);
        let outer = outer_size_for_client(desired.0, desired.1, 144);
        assert_eq!(
            client_from_outer(outer, 144),
            (desired.0 as i32, desired.1 as i32)
        );
    }
}

#[cfg(test)]
mod window_attribute_tests {
    use super::{
        apply_minmax_info, apply_window_state, dip_coord_to_px, dip_size_to_px,
        fullscreen_failure_pending, inject_fullscreen_failure, inject_test_failure,
        minmax_tracking_sizes, move_window_checked, outer_size_for_client,
        outer_size_for_client_style, refresh_client_viewport, refresh_window_frame_checked,
        restore_window_for_focus, startup_position_px, style_with_resizable, take_full_redraw,
        test_failure_pending, window_style, Window, WindowAttributes, WindowSize,
        FULLSCREEN_FAIL_MONITOR, FULLSCREEN_FAIL_POSITION, TEST_FAIL_NEXT_POSITION_HWNDS,
        TEST_FAIL_NEXT_SIZE_HWNDS,
    };
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, IsIconic, IsZoomed, SendMessageW, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, GWL_STYLE, SIZE_MINIMIZED, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
        WM_DISPLAYCHANGE, WM_GETMINMAXINFO, WM_MOVE, WM_SIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MINMAXINFO, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU,
        WS_THICKFRAME, WS_VISIBLE,
    };
    use y901_runtime::window::WindowBackend as _;
    use y901_runtime::{LifecycleEvent, RawEvent, WindowEvent, WindowState};
    use y901_runtime::{Options, WindowPosition};

    fn client_size(hwnd: windows_sys::Win32::Foundation::HWND) -> (i32, i32) {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            assert_ne!(GetClientRect(hwnd, &mut rect), 0);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    fn outer_rect(hwnd: windows_sys::Win32::Foundation::HWND) -> (i32, i32, i32, i32) {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            assert_ne!(GetWindowRect(hwnd, &mut rect), 0);
        }
        (
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        )
    }

    fn query_minmax_info(hwnd: windows_sys::Win32::Foundation::HWND) -> MINMAXINFO {
        let mut info: MINMAXINFO = unsafe { std::mem::zeroed() };
        unsafe {
            SendMessageW(
                hwnd,
                WM_GETMINMAXINFO,
                0,
                &mut info as *mut MINMAXINFO as isize,
            );
        }
        info
    }

    #[test]
    fn resizable_style_only_touches_thickframe_and_maximizebox() {
        let base = WS_OVERLAPPEDWINDOW;
        let fixed = style_with_resizable(base, false);
        assert_eq!(fixed & WS_THICKFRAME, 0);
        assert_eq!(fixed & WS_MAXIMIZEBOX, 0);
        assert_eq!(
            fixed & (WS_MINIMIZEBOX | WS_SYSMENU),
            base & (WS_MINIMIZEBOX | WS_SYSMENU),
            "最小化/系统菜单不属于交互式缩放，不能被误删"
        );
        assert_eq!(style_with_resizable(fixed, true), base);
    }

    #[test]
    fn refresh_client_viewport_uses_current_style_metrics() {
        let options = Options::new("fixed viewport refresh", 320, 200).resizable(false);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        let desired = (520, 360);
        let dpi = (window.dpi_scale * 96.0).round().max(1.0) as u32;
        // 标准 WS_OVERLAPPEDWINDOW 与去掉 WS_THICKFRAME 的样式在某些 Windows
        // 主题下会得到相同的非客户区尺寸；使用有明确边框差异的 popup 样式，
        // 才能让回归真正依赖 `window_style(hwnd)` 的读取结果。
        let popup_style = WS_POPUP | WS_VISIBLE;
        unsafe {
            assert_ne!(
                SetWindowLongPtrW(hwnd, GWL_STYLE, popup_style as isize),
                0,
                "测试前置：切换窗口样式失败"
            );
            assert_ne!(
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                ),
                0,
                "测试前置：刷新窗口边框失败"
            );
        }
        let actual_style = window_style(hwnd);
        assert_eq!(
            actual_style & (WS_POPUP | WS_VISIBLE),
            popup_style,
            "测试前置：窗口样式必须已切换为 popup"
        );
        let popup_outer = outer_size_for_client_style(desired.0, desired.1, dpi, actual_style);
        let scalable_outer = outer_size_for_client(desired.0, desired.1, dpi);
        assert_ne!(
            popup_outer, scalable_outer,
            "前置条件：popup 样式的非客户区必须与 WS_OVERLAPPEDWINDOW 不同"
        );

        let actual =
            unsafe { refresh_client_viewport(hwnd, desired, dpi) }.expect("校准当前样式客户区");
        assert_eq!(
            actual, desired,
            "客户区校准必须使用窗口当前样式反算外框，不能回到固定的 WS_OVERLAPPEDWINDOW"
        );
    }

    #[test]
    fn startup_position_rebases_from_original_dip_on_final_dpi() {
        let position = WindowPosition::new(120, -80);
        let system_dpi_px = startup_position_px(position, 1.25).expect("系统 DPI 位置");
        let final_dpi_px = startup_position_px(position, 1.5).expect("最终 DPI 位置");
        assert_eq!(system_dpi_px, (150, -100));
        assert_eq!(final_dpi_px, (180, -120));

        let double_scaled = (
            dip_coord_to_px(system_dpi_px.0, 1.5).expect("x"),
            dip_coord_to_px(system_dpi_px.1, 1.5).expect("y"),
        );
        assert_eq!(double_scaled, (225, -150));
        assert_ne!(
            final_dpi_px, double_scaled,
            "最终位置必须从原始 DIP 重算，不能把创建期物理坐标再缩放一次"
        );
    }

    #[test]
    fn dip_conversion_rounds_and_rejects_overflow() {
        assert_eq!(dip_coord_to_px(-120, 1.25).unwrap(), -150);
        assert_eq!(dip_coord_to_px(121, 1.25).unwrap(), 151);
        assert!(dip_coord_to_px(i32::MAX, 2.0).is_err());
        assert_eq!(
            dip_size_to_px(WindowSize::new(801, 601), 1.25).unwrap(),
            (1001, 751)
        );
        assert!(dip_size_to_px(WindowSize::new(0, 10), 1.0).is_err());
        assert!(dip_size_to_px(WindowSize::new(u32::MAX, 10), 1.0).is_err());
    }

    #[test]
    fn minmax_hints_convert_client_limits_to_outer_tracking_sizes() {
        let attributes = WindowAttributes::new()
            .with_min_size(320, 200)
            .with_max_size(800, 600);
        let style = style_with_resizable(WS_OVERLAPPEDWINDOW, false);
        let (min, max) = minmax_tracking_sizes(attributes, 144, style);
        let expected_min = outer_size_for_client_style(480, 300, 144, style);
        let expected_max = outer_size_for_client_style(1200, 900, 144, style);
        assert_eq!(min, Some(expected_min));
        assert_eq!(max, Some(expected_max));
        assert!(expected_min.0 > 480 && expected_min.1 > 300);
    }

    #[test]
    fn minmax_info_updates_only_configured_tracking_fields() {
        let mut info: MINMAXINFO = unsafe { std::mem::zeroed() };
        info.ptMaxSize.x = 111;
        info.ptMaxPosition.y = 222;
        let attributes = WindowAttributes::new().with_min_size(300, 180);
        apply_minmax_info(&mut info, attributes, 96, WS_OVERLAPPEDWINDOW);
        let (expected, _) = minmax_tracking_sizes(attributes, 96, WS_OVERLAPPEDWINDOW);
        let expected = expected.expect("min tracking size");
        assert_eq!((info.ptMinTrackSize.x, info.ptMinTrackSize.y), expected);
        assert_eq!(info.ptMaxSize.x, 111, "未配置的默认字段必须保留");
        assert_eq!(info.ptMaxPosition.y, 222, "未配置的默认字段必须保留");
        assert_eq!((info.ptMaxTrackSize.x, info.ptMaxTrackSize.y), (0, 0));
    }

    #[test]
    fn max_size_caps_maximized_window_and_centers_it_in_work_area() {
        let mut info: MINMAXINFO = unsafe { std::mem::zeroed() };
        info.ptMaxSize.x = 1920;
        info.ptMaxSize.y = 1080;
        info.ptMaxPosition.x = -8;
        info.ptMaxPosition.y = -8;
        let attributes = WindowAttributes::new().with_max_size(800, 600);
        let style = WS_OVERLAPPEDWINDOW;
        apply_minmax_info(&mut info, attributes, 96, style);
        let expected = outer_size_for_client_style(800, 600, 96, style);
        assert_eq!((info.ptMaxTrackSize.x, info.ptMaxTrackSize.y), expected);
        assert_eq!((info.ptMaxSize.x, info.ptMaxSize.y), expected);
        assert_eq!(info.ptMaxPosition.x, -8 + (1920 - expected.0) / 2);
        assert_eq!(info.ptMaxPosition.y, -8 + (1080 - expected.1) / 2);
    }

    #[test]
    fn runtime_constraint_expansion_is_published_before_resize() {
        let options = Options::new("window attributes publish order", 300, 220)
            .min_size(280, 200)
            .max_size(320, 240)
            .resizable(false);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        let scale = window.dpi_scale;
        let old_shared = window.with_live_shared(WindowAttributes::default(), |shared| {
            shared.window_attributes
        });
        assert_eq!(old_shared.max_size(), Some(WindowSize::new(320, 240)));

        let update = WindowAttributes::new()
            .with_position(140, 120)
            .with_min_size(360, 280)
            .with_max_size(600, 480)
            .with_resizable(true);
        window
            .apply_window_attributes_impl(update)
            .expect("扩展 min/max 的运行期更新");

        let committed = window.window_attributes;
        assert_eq!(committed, old_shared.merged(update));
        assert_eq!(
            window.with_live_shared(WindowAttributes::default(), |shared| {
                shared.window_attributes
            }),
            committed,
            "平台调用期间 WM_GETMINMAXINFO 必须已经能读到 merged 约束"
        );

        let (client_w, client_h) = client_size(hwnd);
        let min = dip_size_to_px(WindowSize::new(360, 280), scale).expect("min");
        let max = dip_size_to_px(WindowSize::new(600, 480), scale).expect("max");
        assert!(
            client_w >= min.0 as i32 && client_h >= min.1 as i32,
            "扩大后的 min 必须真实到达，不能被旧 max 静默夹回：client={client_w}x{client_h}, min={min:?}"
        );
        assert!(
            client_w <= max.0 as i32 && client_h <= max.1 as i32,
            "扩大后的 max 必须保持一致：client={client_w}x{client_h}, max={max:?}"
        );

        let style = window_style(hwnd);
        let dpi = (scale * 96.0).round().max(1.0) as u32;
        let (expected_min, expected_max) = minmax_tracking_sizes(committed, dpi, style);
        let info = query_minmax_info(hwnd);
        let expected_min = expected_min.expect("min tracking size");
        let expected_max = expected_max.expect("max tracking size");
        assert_eq!((info.ptMinTrackSize.x, info.ptMinTrackSize.y), expected_min);
        assert_eq!((info.ptMaxTrackSize.x, info.ptMaxTrackSize.y), expected_max);

        let outer = outer_rect(hwnd);
        assert_eq!(
            (outer.0, outer.1),
            (
                (140.0 * scale).round() as i32,
                (120.0 * scale).round() as i32
            ),
            "运行期位置更新必须与约束更新一起提交"
        );
    }

    #[test]
    fn real_window_applies_style_position_and_size_limits() {
        let options = Options::new("window attributes", 200, 150)
            .position(180, 140)
            .min_size(300, 180)
            .max_size(900, 700)
            .resizable(false);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let scale = window.dpi_scale;
        assert_eq!(
            window_style(window.hwnd()) & (WS_THICKFRAME | WS_MAXIMIZEBOX),
            0,
            "启动期 resizable=false 必须直接建出不可缩放样式"
        );

        let mut client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            assert_ne!(GetClientRect(window.hwnd(), &mut client), 0);
        }
        let initial_client = (client.right - client.left, client.bottom - client.top);
        let initial_min = dip_size_to_px(WindowSize::new(300, 180), scale).expect("initial min");
        assert!(
            initial_client.0 >= initial_min.0 as i32 && initial_client.1 >= initial_min.1 as i32,
            "启动期客户区必须夹到 min_size：{initial_client:?} vs {initial_min:?}"
        );

        let mut outer = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            assert_ne!(GetWindowRect(window.hwnd(), &mut outer), 0);
        }
        assert_eq!(
            (outer.left, outer.top),
            (
                (180.0 * scale).round() as i32,
                (140.0 * scale).round() as i32
            ),
            "启动期位置必须按 DIP→物理像素应用"
        );

        window
            .apply_window_attributes_impl(
                WindowAttributes::new()
                    .with_position(260, 190)
                    .with_min_size(400, 300)
                    .with_max_size(1200, 900)
                    .with_resizable(true),
            )
            .expect("运行期属性更新");
        assert_ne!(
            window_style(window.hwnd()) & WS_THICKFRAME,
            0,
            "resizable=true 必须恢复可拖拽边框"
        );
        assert_ne!(
            window_style(window.hwnd()) & WS_MAXIMIZEBOX,
            0,
            "resizable=true 必须恢复最大化按钮"
        );

        client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            assert_ne!(GetClientRect(window.hwnd(), &mut client), 0);
            assert_ne!(GetWindowRect(window.hwnd(), &mut outer), 0);
        }
        let client_size = (client.right - client.left, client.bottom - client.top);
        let min = dip_size_to_px(WindowSize::new(400, 300), scale).expect("min");
        assert!(
            client_size.0 >= min.0 as i32 && client_size.1 >= min.1 as i32,
            "提高 min_size 后当前客户区必须立即被夹到约束内：{client_size:?} vs {min:?}"
        );
        assert_eq!(
            (outer.left, outer.top),
            (
                (260.0 * scale).round() as i32,
                (190.0 * scale).round() as i32
            ),
            "运行期位置必须按 DIP→物理像素应用"
        );

        window
            .apply_window_attributes_impl(WindowAttributes::new().with_resizable(false))
            .expect("关闭可缩放");
        assert_eq!(
            window_style(window.hwnd()) & (WS_THICKFRAME | WS_MAXIMIZEBOX),
            0
        );

        window
            .apply_window_attributes_impl(
                WindowAttributes::new()
                    .clear_position()
                    .clear_min_size()
                    .clear_max_size(),
            )
            .expect("显式清除窗口属性");
        assert_eq!(window.window_attributes.position(), None);
        assert_eq!(window.window_attributes.min_size(), None);
        assert_eq!(window.window_attributes.max_size(), None);
        assert_eq!(window.window_attributes.resizable(), Some(false));
        let shared = window.with_live_shared(WindowAttributes::default(), |shared| {
            shared.window_attributes
        });
        assert_eq!(shared.position(), None);
        assert_eq!(shared.min_size(), None);
        assert_eq!(shared.max_size(), None);
        assert_eq!(shared.resizable(), Some(false), "共享状态必须同步清除约束");
    }

    #[test]
    fn failed_runtime_update_rolls_back_platform_state_and_cache() {
        let options = Options::new("window attributes rollback", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let original_style = window_style(window.hwnd());
        let original_attributes = window.window_attributes;
        let original_shared_attributes = window
            .with_live_shared(WindowAttributes::default(), |shared| {
                shared.window_attributes
            });
        let original_outer = outer_rect(window.hwnd());
        inject_test_failure(&TEST_FAIL_NEXT_POSITION_HWNDS, window.hwnd());

        let error = window
            .apply_window_attributes_impl(
                WindowAttributes::new()
                    .with_position(60, 70)
                    .with_min_size(500, 400)
                    .with_resizable(false),
            )
            .expect_err("注入的位置更新失败必须返回 Err");
        assert!(error.contains("已回滚窗口属性"), "{error}");
        assert_eq!(
            window.window_attributes, original_attributes,
            "平台失败不得提交新缓存"
        );
        assert_eq!(
            window_style(window.hwnd()) & (WS_THICKFRAME | WS_MAXIMIZEBOX),
            original_style & (WS_THICKFRAME | WS_MAXIMIZEBOX),
            "样式必须回滚"
        );
        assert_eq!(
            window.with_live_shared(WindowAttributes::default(), |shared| {
                shared.window_attributes
            }),
            original_shared_attributes,
            "平台失败时共享缓存也必须先恢复到旧约束"
        );
        assert_eq!(outer_rect(window.hwnd()), original_outer, "外框必须回滚");
        assert!(
            !test_failure_pending(&TEST_FAIL_NEXT_POSITION_HWNDS, window.hwnd()),
            "失败注入必须恰好被消费一次"
        );
    }

    #[test]
    fn failed_size_application_rolls_back_style_position_and_cache() {
        let options = Options::new("window attributes size rollback", 320, 200).position(80, 90);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let original_style = window_style(window.hwnd());
        let original_attributes = window.window_attributes;
        let original_shared_attributes = window
            .with_live_shared(WindowAttributes::default(), |shared| {
                shared.window_attributes
            });
        let original_outer = outer_rect(window.hwnd());
        inject_test_failure(&TEST_FAIL_NEXT_SIZE_HWNDS, window.hwnd());

        let error = window
            .apply_window_attributes_impl(
                WindowAttributes::new()
                    .with_position(200, 160)
                    .with_min_size(600, 450)
                    .with_max_size(900, 700)
                    .with_resizable(false),
            )
            .expect_err("注入的尺寸更新失败必须返回 Err");
        assert!(error.contains("已回滚窗口属性"), "{error}");
        assert_eq!(
            window.with_live_shared(WindowAttributes::default(), |shared| {
                shared.window_attributes
            }),
            original_shared_attributes,
            "尺寸阶段失败后共享缓存必须恢复"
        );
        assert_eq!(window.window_attributes, original_attributes);
        assert_eq!(
            window_style(window.hwnd()) & (WS_THICKFRAME | WS_MAXIMIZEBOX),
            original_style & (WS_THICKFRAME | WS_MAXIMIZEBOX),
            "尺寸阶段失败后样式必须恢复"
        );
        assert_eq!(
            outer_rect(window.hwnd()),
            original_outer,
            "尺寸阶段失败后位置和尺寸必须恢复"
        );
        assert!(
            !test_failure_pending(&TEST_FAIL_NEXT_SIZE_HWNDS, window.hwnd()),
            "尺寸失败注入必须恰好被消费一次"
        );
    }

    #[test]
    fn focus_restore_preserves_maximized_window_and_restores_minimized_one() {
        let options = Options::new("focus restore", 320, 200);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();

        unsafe {
            ShowWindow(hwnd, SW_MAXIMIZE);
        }
        assert_ne!(unsafe { IsZoomed(hwnd) }, 0, "前置条件：窗口已最大化");
        restore_window_for_focus(hwnd);
        assert_ne!(
            unsafe { IsZoomed(hwnd) },
            0,
            "聚焦不得把最大化窗口恢复成普通窗口"
        );

        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_MINIMIZE);
        }
        assert_ne!(unsafe { IsIconic(hwnd) }, 0, "前置条件：窗口已最小化");
        restore_window_for_focus(hwnd);
        assert_eq!(unsafe { IsIconic(hwnd) }, 0, "聚焦仍必须恢复最小化窗口");
    }

    #[test]
    fn set_window_state_reaches_and_verifies_each_target() {
        let options = Options::new("programmatic window state", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();

        window
            .set_window_state(WindowState::Maximized)
            .expect("最大化必须成功");
        assert_ne!(unsafe { IsZoomed(hwnd) }, 0, "目标状态必须是最大化");
        assert_eq!(unsafe { IsIconic(hwnd) }, 0);

        window
            .set_window_state(WindowState::Normal)
            .expect("从最大化恢复必须成功");
        assert_eq!(unsafe { IsZoomed(hwnd) }, 0);
        assert_eq!(unsafe { IsIconic(hwnd) }, 0);

        window
            .set_window_state(WindowState::Minimized)
            .expect("最小化必须成功");
        assert_ne!(unsafe { IsIconic(hwnd) }, 0, "目标状态必须是最小化");

        window
            .set_window_state(WindowState::Normal)
            .expect("从最小化恢复必须成功");
        assert_eq!(unsafe { IsIconic(hwnd) }, 0);
        assert_eq!(unsafe { IsZoomed(hwnd) }, 0);

        // 与目标状态相同时必须是无副作用的成功操作。
        window
            .set_window_state(WindowState::Normal)
            .expect("重复设置同一状态必须成功");
        assert_eq!(unsafe { IsIconic(hwnd) }, 0);
        assert_eq!(unsafe { IsZoomed(hwnd) }, 0);
    }

    #[test]
    fn apply_window_state_restores_maximized_window_to_normal() {
        let options = Options::new("state helper", 320, 200);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        unsafe {
            ShowWindow(hwnd, SW_MAXIMIZE);
        }
        assert_ne!(unsafe { IsZoomed(hwnd) }, 0, "前置条件：窗口已最大化");
        apply_window_state(hwnd, WindowState::Normal).expect("恢复正常必须成功");
        assert_eq!(unsafe { IsZoomed(hwnd) }, 0);
        assert_eq!(unsafe { IsIconic(hwnd) }, 0);
    }

    #[test]
    fn display_change_queues_topology_notification_and_full_redraw() {
        let options = Options::new("display change", 320, 200);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        window.with_live_shared((), |shared| shared.queue.clear());
        let _ = take_full_redraw(hwnd);

        unsafe {
            SendMessageW(hwnd, WM_DISPLAYCHANGE, 0, 0);
        }

        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert_eq!(
            queued
                .iter()
                .filter(|event| matches!(
                    event,
                    RawEvent::Window {
                        event: WindowEvent::DisplayChanged
                    }
                ))
                .count(),
            1,
            "WM_DISPLAYCHANGE 必须恰好产生一条拓扑通知：{queued:?}"
        );
        assert!(
            take_full_redraw(hwnd),
            "拓扑变化后必须请求整窗重绘，避免继续使用旧工作区像素"
        );
    }

    #[test]
    fn minimized_zero_size_does_not_advance_viewport_or_pending_resize() {
        let options = Options::new("minimized zero size", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        let original_size = window.with_live_shared((0, 0), |shared| shared.size);
        let original_viewport = window.viewport;
        assert_ne!(original_size, (0, 0), "前置条件：窗口已有真实客户区");
        window.with_live_shared((), |shared| shared.queue.clear());

        unsafe {
            SendMessageW(hwnd, WM_SIZE, SIZE_MINIMIZED as usize, 0);
        }
        assert_eq!(
            window.with_live_shared((0, 0), |shared| shared.size),
            original_size,
            "最小化 WM_SIZE(0,0) 不得覆盖最近一次真实客户区"
        );
        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert!(
            !queued
                .iter()
                .any(|event| matches!(event, RawEvent::Resize { .. })),
            "最小化占位尺寸不得进入 Resize 事件队列：{queued:?}"
        );
        assert_eq!(
            queued
                .iter()
                .filter(|event| matches!(
                    event,
                    RawEvent::Lifecycle {
                        event: LifecycleEvent::Deactivated
                    }
                ))
                .count(),
            1,
            "最小化必须发出且只发出一次 Deactivated：{queued:?}"
        );
        assert!(window.pump(), "窗口应保持存活");
        assert_eq!(window.viewport, original_viewport, "pump 不得采用 0×0");
        assert_eq!(window.pending_backend_resize, None, "不得产生待重试 resize");
    }

    #[test]
    fn window_state_and_move_events_are_reported_once_per_transition() {
        let options = Options::new("window events", 320, 200);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        window.with_live_shared((), |shared| shared.queue.clear());

        // 同一个状态重复到达（拖动缩放期间 SIZE_RESTORED 会连续发送）
        // 不得放大成多条事件。
        let size_lparam = |w: u32, h: u32| ((h << 16) | w) as isize;
        unsafe {
            SendMessageW(hwnd, WM_SIZE, 0, size_lparam(320, 200));
            SendMessageW(hwnd, WM_SIZE, 0, size_lparam(330, 210));
        }
        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert_eq!(
            queued
                .iter()
                .filter(|event| matches!(
                    event,
                    RawEvent::Window {
                        event: WindowEvent::StateChanged(WindowState::Normal)
                    }
                ))
                .count(),
            0,
            "窗口创建后已是 Normal，重复 SIZE_RESTORED 不得再上报：{queued:?}"
        );

        unsafe {
            SendMessageW(hwnd, WM_SIZE, SIZE_MINIMIZED as usize, 0);
        }
        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert_eq!(
            queued
                .iter()
                .filter(|event| matches!(
                    event,
                    RawEvent::Window {
                        event: WindowEvent::StateChanged(WindowState::Minimized)
                    }
                ))
                .count(),
            1,
            "最小化必须恰好上报一次 StateChanged(Minimized)：{queued:?}"
        );
        assert!(
            !queued
                .iter()
                .any(|event| matches!(event, RawEvent::Resize { .. })),
            "0×0 占位尺寸仍不得产生 Resize：{queued:?}"
        );

        // 恢复：状态回到 Normal，并保留真实客户区尺寸。
        unsafe {
            SendMessageW(hwnd, WM_SIZE, 0, size_lparam(320, 200));
        }
        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert_eq!(
            queued
                .iter()
                .filter(|event| matches!(
                    event,
                    RawEvent::Window {
                        event: WindowEvent::StateChanged(WindowState::Normal)
                    }
                ))
                .count(),
            1,
            "恢复必须上报一次 StateChanged(Normal)：{queued:?}"
        );

        // 同一坐标重复 WM_MOVE 只上报一次；坐标变化才再上报。
        let lparam = |x: i16, y: i16| ((y as u16 as u32) << 16 | (x as u16 as u32)) as isize;
        unsafe {
            SendMessageW(hwnd, WM_MOVE, 0, lparam(40, 50));
            SendMessageW(hwnd, WM_MOVE, 0, lparam(40, 50));
        }
        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert_eq!(
            queued
                .iter()
                .filter(|event| matches!(
                    event,
                    RawEvent::Window {
                        event: WindowEvent::Moved { x: 40, y: 50 }
                    }
                ))
                .count(),
            1,
            "重复 WM_MOVE 必须去重：{queued:?}"
        );

        unsafe {
            SendMessageW(hwnd, WM_MOVE, 0, lparam(-7, 12));
        }
        let queued =
            window.with_live_shared(Vec::new(), |shared| std::mem::take(&mut shared.queue));
        assert!(
            queued.iter().any(|event| matches!(
                event,
                RawEvent::Window {
                    event: WindowEvent::Moved { x: -7, y: 12 }
                }
            )),
            "负坐标必须按有符号值解码：{queued:?}"
        );
    }

    #[test]
    fn failed_fullscreen_platform_call_rolls_back_style_rect_and_state() {
        let options = Options::new("fullscreen rollback", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        let original_style = window_style(hwnd);
        let original_outer = outer_rect(hwnd);

        inject_fullscreen_failure(hwnd, FULLSCREEN_FAIL_POSITION);
        let error = window
            .set_fullscreen(true)
            .expect_err("注入的 SetWindowPos 失败必须返回 Err");
        assert!(error.contains("已恢复原窗口状态"), "{error}");
        assert!(!window.fullscreen, "失败不得翻转 fullscreen 状态");
        assert!(
            !window.with_live_shared(true, |shared| shared.fullscreen),
            "失败不得翻转共享 fullscreen 状态"
        );
        assert_eq!(window_style(hwnd), original_style, "窗口样式必须回滚");
        assert_eq!(outer_rect(hwnd), original_outer, "窗口矩形必须回滚");
        assert!(
            !fullscreen_failure_pending(hwnd, FULLSCREEN_FAIL_POSITION),
            "失败注入必须恰好被消费一次"
        );
    }

    #[test]
    fn failed_fullscreen_monitor_query_rolls_back_style_rect_and_state() {
        let options = Options::new("fullscreen monitor rollback", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        let original_style = window_style(hwnd);
        let original_outer = outer_rect(hwnd);

        inject_fullscreen_failure(hwnd, FULLSCREEN_FAIL_MONITOR);
        let error = window
            .set_fullscreen(true)
            .expect_err("注入的显示器查询失败必须返回 Err");
        assert!(error.contains("已恢复原窗口状态"), "{error}");
        assert!(!window.fullscreen, "失败不得翻转 fullscreen 状态");
        assert_eq!(window_style(hwnd), original_style, "窗口样式必须回滚");
        assert_eq!(outer_rect(hwnd), original_outer, "窗口矩形必须回滚");
        assert!(
            !fullscreen_failure_pending(hwnd, FULLSCREEN_FAIL_MONITOR),
            "失败注入必须恰好被消费一次"
        );
    }

    #[test]
    fn win32_movement_helpers_return_real_call_failures() {
        let invalid = std::ptr::null_mut();
        assert!(
            move_window_checked(invalid, 0, 0, 1, 1).is_err(),
            "MoveWindow 对无效 HWND 的真实失败必须返回 Err"
        );
        assert!(
            refresh_window_frame_checked(invalid).is_err(),
            "SetWindowPos 对无效 HWND 的真实失败必须返回 Err"
        );
    }

    #[test]
    fn failed_fullscreen_exit_constraints_keep_fullscreen_state_and_retry() {
        let options = Options::new("fullscreen exit constraints", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        window.set_fullscreen(true).expect("进入全屏应成功");
        let hwnd = window.hwnd();
        let fullscreen_style = window_style(hwnd);
        let fullscreen_outer = outer_rect(hwnd);
        // 模拟“窗口逻辑属性已更新，但恢复出来的普通窗口矩形仍违反新约束”。
        // 不能同时写共享表：WM_GETMINMAXINFO 会在 MoveWindow 阶段提前夹住尺寸，
        // 让本用例根本走不到退出事务里的约束应用。
        window.window_attributes = WindowAttributes::new().with_min_size(600, 450);

        inject_test_failure(&TEST_FAIL_NEXT_SIZE_HWNDS, hwnd);
        let error = window
            .set_fullscreen(false)
            .expect_err("退出全屏时注入的约束失败必须返回 Err");
        assert!(error.contains("已恢复全屏状态"), "{error}");
        assert!(window.fullscreen, "约束失败后不得提交 fullscreen=false");
        assert!(
            window.with_live_shared(false, |shared| shared.fullscreen),
            "共享状态也不得先翻转"
        );
        assert_eq!(window_style(hwnd), fullscreen_style, "必须回滚到全屏样式");
        assert_eq!(outer_rect(hwnd), fullscreen_outer, "必须回滚到全屏矩形");
        assert!(
            !test_failure_pending(&TEST_FAIL_NEXT_SIZE_HWNDS, hwnd),
            "失败注入必须恰好消费一次"
        );

        window
            .set_fullscreen(false)
            .expect("注入移除后退出全屏应成功");
        assert!(!window.fullscreen);
        assert!(!window.with_live_shared(true, |shared| shared.fullscreen));
        let (client_w, client_h) = client_size(hwnd);
        assert!(
            client_w >= 600 && client_h >= 450,
            "退出成功后最小尺寸约束必须已应用，实际 {client_w}x{client_h}"
        );
    }
}

/// DPI 变更的事务边界：字体重建失败时不得留下“新 scale + 旧字体”的半状态。
#[cfg(test)]
mod apply_dpi_transaction_tests {
    use super::{
        inject_test_failure, physical_font_size, test_failure_pending, Options, Window,
        TEST_FAIL_NEXT_SET_FONT_HWNDS,
    };
    use y901_ui::layout::Flex;
    use y901_ui::UiTree;

    #[test]
    fn failed_font_rebuild_rolls_back_scale_font_and_backend() {
        let options = Options::new("apply_dpi rollback", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");

        let old_scale = window.dpi_scale;
        let old_backend_scale = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .dpi_scale();
        let old_font_size = window.popup_font.size();
        let old_engine = window.active_font_engine_name();
        let old_viewport = window.viewport();
        assert!(
            (old_backend_scale - old_scale).abs() < 1e-6,
            "前置条件：窗口与后端 scale 应一致"
        );

        inject_test_failure(&TEST_FAIL_NEXT_SET_FONT_HWNDS, window.hwnd());
        let new_scale = old_scale + 0.25;
        let error = window
            .apply_dpi(new_scale)
            .expect_err("注入 set_font 失败后 apply_dpi 必须返回 Err");
        assert!(
            error.contains("已回滚"),
            "错误必须明确说明已回滚，实际：{error}"
        );
        assert!(
            !test_failure_pending(&TEST_FAIL_NEXT_SET_FONT_HWNDS, window.hwnd()),
            "注入必须恰好被目标窗口消费一次"
        );

        assert_eq!(window.dpi_scale, old_scale, "窗口 scale 必须回滚");
        assert_eq!(window.handle().scale(), old_scale, "handle scale 必须一致");
        assert_eq!(
            window
                .soft
                .as_ref()
                .expect("forced-soft 必须有 soft 后端")
                .dpi_scale(),
            old_backend_scale,
            "后端 scale 必须回滚"
        );
        assert_eq!(window.popup_font.size(), old_font_size, "旧字体必须保留");
        assert_eq!(
            window.active_font_engine_name(),
            old_engine,
            "失败路径不得切换字体引擎"
        );
        assert_eq!(window.viewport(), old_viewport, "失败路径不得改客户区");

        // 同一个窗口在注入消费后必须能正常提交，证明回滚没有卡死重试状态。
        window
            .apply_dpi(new_scale)
            .expect("移除注入后 apply_dpi 应成功");
        assert_eq!(window.dpi_scale, new_scale);
        assert_eq!(window.handle().scale(), new_scale);
        assert_eq!(
            window
                .soft
                .as_ref()
                .expect("forced-soft 必须有 soft 后端")
                .dpi_scale(),
            new_scale
        );
        assert!(
            (window.popup_font.size() - physical_font_size(window.base_font_size, new_scale)).abs()
                < 1e-4,
            "提交后字体物理字号必须与窗口 scale 一致"
        );
        assert_eq!(window.viewport(), old_viewport);
    }

    #[test]
    fn failed_pending_dpi_is_retained_and_retried_next_frame() {
        let options = Options::new("pending dpi retry", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let mut tree = UiTree::new(Box::new(Flex::column("pending-dpi-root")));
        window.resize(&mut tree);
        let _ = window.take_repaint_request();

        let old_scale = window.dpi_scale;
        let target_dpi = 144;
        window.with_live_shared((), |shared| {
            shared.pending_dpi = Some(target_dpi);
        });
        inject_test_failure(&TEST_FAIL_NEXT_SET_FONT_HWNDS, window.hwnd());

        let error = window
            .consume_pending_dpi(&mut tree)
            .expect_err("注入字体失败后 pending DPI 必须保留");
        assert!(error.contains("pending DPI"), "{error}");
        assert!(
            !test_failure_pending(&TEST_FAIL_NEXT_SET_FONT_HWNDS, window.hwnd()),
            "失败注入必须恰好被消费一次"
        );
        assert_eq!(
            window.with_live_shared(None, |shared| shared.pending_dpi),
            Some(target_dpi),
            "失败后不得丢弃本次 DPI"
        );
        assert_eq!(window.dpi_scale, old_scale, "失败帧仍使用旧 scale");
        assert!(tree.dirty().is_full(), "失败后必须整窗重绘以触发重试");
        assert!(window.take_repaint_request(), "失败后必须请求下一帧");

        window
            .consume_pending_dpi(&mut tree)
            .expect("移除注入后应成功应用保留的 DPI");
        assert_eq!(
            window.with_live_shared(None, |shared| shared.pending_dpi),
            None,
            "成功后必须清掉 pending DPI"
        );
        assert!((window.dpi_scale - 1.5).abs() < 1e-6);
    }

    #[test]
    fn set_font_bumps_context_revision_once_and_scale_rebuild_preserves_it() {
        let options = Options::new("font revision", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let font = options.font_ref().cloned().unwrap_or_default();

        let before = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();
        window.set_font(&font).expect("运行期 set_font 应成功");
        let after_set = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();
        assert_eq!(
            after_set.get(),
            before.get() + 1,
            "一次生产 set_font 只能让 FontContextRevision 前进一次"
        );

        let new_scale = window.dpi_scale + 0.25;
        window.apply_dpi(new_scale).expect("DPI 重建应成功");
        let after_scale = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();
        assert_eq!(
            after_scale, after_set,
            "DPI/scale 重建不得递增 FontContextRevision"
        );
    }
}

#[cfg(test)]
mod font_refresh_tests {
    use super::{
        inject_test_failure, test_failure_pending, wndproc, FontRefreshState, Options, Window,
        FONT_REFRESH_DEBOUNCE, FONT_REFRESH_RETRY_BASE, TEST_FAIL_NEXT_SET_FONT_HWNDS,
        WM_FONTCHANGE,
    };
    use std::time::{Duration, Instant};
    use y901_ui::layout::Flex;
    use y901_ui::UiTree;

    #[test]
    fn font_refresh_state_debounces_coalesces_and_bounds_retries() {
        let base = Instant::now();
        let mut state = FontRefreshState::default();
        assert_eq!(state.wait_cap(base), None);

        state.note(base);
        assert_eq!(state.due_generation(base), None);
        assert_eq!(state.wait_cap(base), Some(FONT_REFRESH_DEBOUNCE));
        assert_eq!(
            state.due_generation(base + FONT_REFRESH_DEBOUNCE - Duration::from_millis(1)),
            None
        );

        state.note(base + Duration::from_millis(50));
        assert_eq!(
            state.due_generation(base + FONT_REFRESH_DEBOUNCE),
            None,
            "新到达的 WM_FONTCHANGE 必须重置去抖窗口"
        );
        let due_at = base + Duration::from_millis(50) + FONT_REFRESH_DEBOUNCE;
        let first = state.due_generation(due_at).expect("去抖窗口到期");

        state.note(due_at);
        assert!(
            !state.finish_success(first),
            "重建期间到达的新事件不得被旧尝试清掉"
        );
        let second = state
            .due_generation(due_at + FONT_REFRESH_DEBOUNCE)
            .expect("新事件仍须刷新");

        assert!(state.finish_failure(second, due_at));
        assert_eq!(
            state.wait_cap(due_at),
            Some(FONT_REFRESH_RETRY_BASE),
            "首次失败按基础退避重试"
        );
        let retry_at = due_at + FONT_REFRESH_RETRY_BASE;
        assert!(state.finish_failure(second, retry_at));
        assert_eq!(
            state.wait_cap(retry_at),
            Some(FONT_REFRESH_RETRY_BASE * 2),
            "第二次失败退避翻倍"
        );
        assert!(
            !state.finish_failure(second, retry_at + FONT_REFRESH_RETRY_BASE * 2),
            "达到尝试上限后停止自动重试"
        );
        assert_eq!(state.wait_cap(retry_at + FONT_REFRESH_RETRY_BASE * 2), None);
    }

    #[test]
    fn wm_font_change_marks_pending_without_pumping_window_messages() {
        let options = Options::new("font refresh message", 320, 200);
        let window = Window::create_forced_soft(&options).expect("forced-soft window");
        let hwnd = window.hwnd();
        let _ = unsafe { wndproc(hwnd, WM_FONTCHANGE, 0, 0) };
        assert!(
            window.with_live_shared(false, |shared| {
                shared.font_refresh.pending_generation.is_some()
            }),
            "WM_FONTCHANGE 必须登记待刷新，但不在 wndproc 里做重活"
        );
        assert!(
            window.cap_wait_for_font_refresh(1_000) <= 150,
            "空闲等待必须被字体刷新 deadline 截断"
        );
    }

    #[test]
    fn due_font_refresh_rebuilds_once_and_forces_full_relayout() {
        let options = Options::new("font refresh success", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let mut tree = UiTree::new(Box::new(Flex::column("font-refresh-root")));
        window.resize(&mut tree);
        let _ = window.take_repaint_request();

        let base = Instant::now();
        window.with_live_shared((), |shared| shared.font_refresh.note(base));
        let revision_before = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();

        let due = base + FONT_REFRESH_DEBOUNCE;
        assert!(!window
            .consume_pending_font_change(&mut tree, base)
            .expect("未到期不应执行刷新"));
        assert_eq!(
            window
                .soft
                .as_ref()
                .expect("forced-soft 必须有 soft 后端")
                .font_context()
                .revision(),
            revision_before
        );

        assert!(window
            .consume_pending_font_change(&mut tree, due)
            .expect("到期后刷新应成功"));
        assert!(tree.dirty().is_full(), "字体刷新后必须整窗重排重绘");
        let revision_after = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();
        assert_eq!(
            revision_after.get(),
            revision_before.get() + 1,
            "一次字体热刷新只能推进一次 FontContextRevision"
        );
        assert!(!window.with_live_shared(true, |shared| {
            shared.font_refresh.pending_generation.is_some()
        }));
        assert!(!window
            .consume_pending_font_change(&mut tree, due + Duration::from_secs(1))
            .expect("无新事件时不得重复刷新"));
        assert_eq!(
            window
                .soft
                .as_ref()
                .expect("forced-soft 必须有 soft 后端")
                .font_context()
                .revision(),
            revision_after
        );
    }

    #[test]
    fn failed_font_refresh_keeps_old_backend_and_retries_safely() {
        let options = Options::new("font refresh retry", 320, 200);
        let mut window = Window::create_forced_soft(&options).expect("forced-soft window");
        let mut tree = UiTree::new(Box::new(Flex::column("font-refresh-retry-root")));
        window.resize(&mut tree);
        let _ = window.take_repaint_request();
        let base = Instant::now();
        window.with_live_shared((), |shared| shared.font_refresh.note(base));
        let revision_before = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();
        let engine_before = window.active_font_engine_name();

        inject_test_failure(&TEST_FAIL_NEXT_SET_FONT_HWNDS, window.hwnd());
        let due = base + FONT_REFRESH_DEBOUNCE;
        let error = window
            .consume_pending_font_change(&mut tree, due)
            .expect_err("注入失败后必须返回明确错误");
        assert!(error.contains("保留旧字体"), "{error}");
        assert!(
            !test_failure_pending(&TEST_FAIL_NEXT_SET_FONT_HWNDS, window.hwnd()),
            "失败注入必须恰好被消费一次"
        );
        assert_eq!(window.active_font_engine_name(), engine_before);
        assert_eq!(
            window
                .soft
                .as_ref()
                .expect("forced-soft 必须有 soft 后端")
                .font_context()
                .revision(),
            revision_before,
            "失败路径不得推进 revision"
        );
        assert!(window.with_live_shared(true, |shared| {
            shared.font_refresh.pending_generation.is_some()
        }));
        assert!(tree.dirty().is_full());
        assert!(window.take_repaint_request());

        window
            .consume_pending_font_change(&mut tree, due + FONT_REFRESH_RETRY_BASE)
            .expect("退避到期后应自动重试成功");
        let revision_after = window
            .soft
            .as_ref()
            .expect("forced-soft 必须有 soft 后端")
            .font_context()
            .revision();
        assert_eq!(revision_after.get(), revision_before.get() + 1);
        assert!(!window.with_live_shared(true, |shared| {
            shared.font_refresh.pending_generation.is_some()
        }));
    }
}

#[cfg(test)]
mod dirty_stats_tests {
    use super::{backend_dirty_plan, clamp_dirty_rects, dirty_stats};

    #[test]
    fn full_frame_counts_one_rect_and_whole_viewport() {
        // 整窗重绘：块数记 1，面积记整窗（`damaged_pixels` 的口径是"覆盖像素数"）。
        assert_eq!(dirty_stats(None, true, (800, 600)), (1, 800 * 600));
        // 有列表但被判定为整窗（碎片升级）：同样按整窗算。
        let list = [(0, 0, 10, 10)];
        assert_eq!(dirty_stats(Some(&list), true, (800, 600)), (1, 800 * 600));
    }

    #[test]
    fn rect_list_counts_each_rect_area_without_de_duplication() {
        let list = [(0, 0, 10, 20), (5, 5, 15, 15)];
        // 10×20 + 10×10 = 300；重叠部分**不扣**（与 FrameCounters 文档一致）。
        assert_eq!(dirty_stats(Some(&list), false, (800, 600)), (2, 300));
    }

    #[test]
    fn degenerate_rects_contribute_zero_area_but_still_count() {
        let list = [(4, 4, 4, 4), (0, 0, 2, 2)];
        assert_eq!(dirty_stats(Some(&list), false, (10, 10)), (2, 4));
    }

    #[test]
    fn inverted_rect_does_not_underflow() {
        // 防御：右/下小于左/上时面积为 0，绝不能下溢成天文数字。
        let list = [(10, 10, 4, 4)];
        assert_eq!(dirty_stats(Some(&list), false, (10, 10)), (1, 0));
    }

    #[test]
    fn extreme_rect_coordinates_do_not_overflow_i32() {
        let list = [(i32::MIN, i32::MIN, i32::MAX, i32::MAX)];
        let expected = (u32::MAX as u64) * (u32::MAX as u64);
        assert_eq!(
            dirty_stats(Some(&list), false, (u32::MAX, u32::MAX)),
            (1, expected)
        );
    }

    #[test]
    fn area_sum_saturates_at_u64_max() {
        let list = [
            (i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            (i32::MIN, i32::MIN, i32::MAX, i32::MAX),
        ];
        assert_eq!(
            dirty_stats(Some(&list), false, (u32::MAX, u32::MAX)),
            (2, u64::MAX)
        );
    }

    #[test]
    fn full_frame_area_uses_u128_before_clamping() {
        let expected = (u32::MAX as u64) * (u32::MAX as u64);
        assert_eq!(dirty_stats(None, true, (u32::MAX, u32::MAX)), (1, expected));
    }

    #[test]
    fn empty_list_is_zero() {
        assert_eq!(dirty_stats(Some(&[]), false, (10, 10)), (0, 0));
    }

    #[test]
    fn d3d_plan_and_stats_consume_the_same_clamped_rects() {
        let raw = Some(vec![
            (-4, -3, 4, 5), // 负坐标：裁成 (0,0,4,5)
            (6, 6, 20, 20), // 超 viewport：裁成 (6,6,8,8)
            (2, 2, 2, 8),   // 零宽
            (0, 7, 5, 7),   // 零高
            (9, 9, 20, 20), // 完全在 viewport 外
            (0, 0, 3, 3),   // 正常局部块
        ]);
        let (bounds, stats) = backend_dirty_plan(raw, false, (8, 8));
        assert_eq!(
            bounds,
            Some(vec![(0, 0, 4, 5), (6, 6, 8, 8), (0, 0, 3, 3)]),
            "零宽/零高/完全裁掉的矩形不得进入 set_dirty_bounds"
        );
        assert_eq!(stats, (3, 20 + 4 + 9));
        assert_eq!(
            clamp_dirty_rects(
                &[(-4, -3, 4, 5), (6, 6, 20, 20), (2, 2, 2, 8), (0, 7, 5, 7)],
                (8, 8)
            ),
            vec![(0, 0, 4, 5), (6, 6, 8, 8)],
            "统计输入与实际 bounds 必须来自同一裁剪函数"
        );
    }

    #[test]
    fn d3d_plan_zero_viewport_and_full_path_are_consistent() {
        let raw = Some(vec![(0, 0, 10, 10)]);
        let (bounds, stats) = backend_dirty_plan(raw, false, (0, 0));
        assert_eq!(bounds, Some(Vec::new()));
        assert_eq!(stats, (0, 0), "零视口不能把裁掉的部分算成受损像素");

        let (bounds, stats) = backend_dirty_plan(None, true, (0, 0));
        assert_eq!(bounds, None);
        assert_eq!(stats, (1, 0));

        let (bounds, stats) = backend_dirty_plan(Some(vec![(0, 0, 3, 3)]), true, (8, 8));
        assert_eq!(bounds, None);
        assert_eq!(stats, (1, 64), "full 必须以整窗面积报告");
    }
}

#[cfg(test)]
mod native_popup_adapter_tests {
    use super::{
        classify_native_popup_focus_sync, native_layer_ids_from_stack, plan_external_loss_rebuild,
        plan_native_popup_stack, plan_popup_ime_target, plan_tsf_source_route,
        AppliedNativePopupSurface, ExternalLossAction, NativePopupFocusSyncOutcome,
        NativePopupStackTarget, NativePopupSyncPlan, PopupImeSurfaceFacts, PopupImeTarget,
        TsfSourceRoute,
    };
    use crate::popup_surface::PopupFocusSyncError;
    use y901_ui::{
        NativePopupLayer, NativePopupStack, PopupFocusOwner, PopupImeAnchor, PopupPointerOwner,
        Rect,
    };

    fn test_stack(generation: u64, modal_present: bool, ids: &[&str]) -> NativePopupStack {
        test_stack_with_native(generation, modal_present, ids, Some(0))
    }

    fn test_stack_with_native(
        generation: u64,
        modal_present: bool,
        ids: &[&str],
        native_start: Option<usize>,
    ) -> NativePopupStack {
        NativePopupStack {
            generation,
            layers: ids
                .iter()
                .enumerate()
                .map(|(index, id)| NativePopupLayer {
                    id: (*id).to_string(),
                    rect: Rect::new(20.0 + index as f32, 30.0, 120.0, 80.0),
                    anchor: Rect::new(40.0, 100.0, 20.0, 10.0),
                    z_index: index as u32,
                    modal: modal_present && index + 1 == ids.len(),
                    wants_focus: false,
                    native: !modal_present && native_start.is_some_and(|start| index >= start),
                })
                .collect(),
            focus_owner: PopupFocusOwner::Main,
            pointer_owner: PopupPointerOwner::Main,
            ime_anchor: None,
            modal_present,
        }
    }

    fn desired_stack(plan: NativePopupSyncPlan) -> NativePopupStackTarget {
        match plan {
            NativePopupSyncPlan::ShowStack(stack) => stack,
            other => panic!("expected ShowStack, got {other:?}"),
        }
    }

    #[test]
    fn stack_none_without_native_markers_keeps_overlay() {
        assert_eq!(
            plan_native_popup_stack(None, &[]),
            NativePopupSyncPlan::NoSurface
        );
    }

    #[test]
    fn stack_none_with_native_marker_fails_closed() {
        assert!(matches!(
            plan_native_popup_stack(None, &["top"]),
            NativePopupSyncPlan::FailClosed(_)
        ));
    }

    #[test]
    fn modal_stack_uses_overlay_without_forcing_in_window_hosting() {
        let stack = test_stack(9, true, &["base", "dialog"]);
        assert_eq!(
            plan_native_popup_stack(Some(&stack), &[]),
            NativePopupSyncPlan::ModalOverlay
        );
        assert!(matches!(
            plan_native_popup_stack(Some(&stack), &["dialog"]),
            NativePopupSyncPlan::FailClosed(_)
        ));
    }

    #[test]
    fn adapter_selects_only_the_native_suffix() {
        let stack = test_stack_with_native(11, false, &["bottom", "middle", "top"], Some(2));
        let target = desired_stack(plan_native_popup_stack(Some(&stack), &["top"]));
        assert_eq!(target.generation, 11);
        assert_eq!(target.layers.len(), 1);
        assert_eq!(target.layers[0].id, "top");
        assert_eq!(target.layers[0].rect, stack.layers[2].rect);
        assert!(!target.layers[0].keyboard_focused);
    }

    #[test]
    fn adapter_selects_a_multi_layer_native_suffix_bottom_to_top() {
        let stack = test_stack_with_native(12, false, &["overlay", "middle", "top"], Some(1));
        let target = desired_stack(plan_native_popup_stack(Some(&stack), &["middle", "top"]));
        assert_eq!(
            target
                .layers
                .iter()
                .map(|layer| layer.id.as_str())
                .collect::<Vec<_>>(),
            ["middle", "top"],
            "多原生层必须完整保留快照顺序，不能只托管栈顶"
        );
        assert_eq!(target.layers[1].rect, stack.layers[2].rect);
    }

    #[test]
    fn keyboard_and_pointer_only_track_the_exact_owner() {
        let mut stack = test_stack(13, false, &["bottom", "top"]);
        stack.focus_owner = PopupFocusOwner::Popup("top".into());
        stack.pointer_owner = PopupPointerOwner::Popup("bottom".into());
        let target = desired_stack(plan_native_popup_stack(Some(&stack), &["bottom", "top"]));
        assert!(target.layers[1].keyboard_focused);
        assert!(!target.layers[0].keyboard_focused);
        assert!(target.layers[0].pointer_grabbed);
        assert!(!target.layers[1].pointer_grabbed);

        stack.focus_owner = PopupFocusOwner::Main;
        stack.pointer_owner = PopupPointerOwner::Main;
        let target = desired_stack(plan_native_popup_stack(Some(&stack), &["bottom", "top"]));
        assert!(target.layers.iter().all(|layer| !layer.keyboard_focused));
        assert!(target.layers.iter().all(|layer| !layer.pointer_grabbed));
    }

    #[test]
    fn non_contiguous_native_suffix_fails_closed() {
        let mut stack = test_stack(14, false, &["bottom", "middle", "top"]);
        stack.layers[1].native = false;
        assert!(matches!(
            plan_native_popup_stack(Some(&stack), &["bottom", "top"]),
            NativePopupSyncPlan::FailClosed(_)
        ));
    }

    #[test]
    fn native_marker_below_top_fails_closed() {
        let stack = test_stack(13, false, &["bottom", "top"]);
        assert!(matches!(
            plan_native_popup_stack(Some(&stack), &["bottom"]),
            NativePopupSyncPlan::FailClosed(_)
        ));
    }

    #[test]
    fn stable_generation_reuses_the_same_plan() {
        let stack = test_stack_with_native(21, false, &["bottom", "top"], Some(1));
        let first = desired_stack(plan_native_popup_stack(Some(&stack), &["top"]));
        let second = desired_stack(plan_native_popup_stack(Some(&stack), &["top"]));
        assert_eq!(first, second, "unchanged queries must not perturb the plan");
    }

    #[test]
    fn geometry_generation_change_updates_rect_but_keeps_layer_identity() {
        let mut moved_stack = test_stack(22, false, &["bottom", "top"]);
        let moved_rect = Rect::new(77.0, 88.0, 140.0, 90.0);
        moved_stack.layers[1].rect = moved_rect;
        let moved = desired_stack(plan_native_popup_stack(
            Some(&moved_stack),
            &["bottom", "top"],
        ));
        assert_eq!(moved.generation, 22);
        assert_eq!(moved.layers[1].id, "top");
        assert_eq!(moved.layers[1].rect, moved_rect);
    }

    #[test]
    fn invalid_z_index_duplicate_id_or_owner_fails_closed() {
        let mut bad_z = test_stack(31, false, &["bottom", "top"]);
        bad_z.layers[1].z_index = 7;
        assert!(matches!(
            plan_native_popup_stack(Some(&bad_z), &["bottom", "top"]),
            NativePopupSyncPlan::FailClosed(_)
        ));

        let mut duplicate = test_stack(32, false, &["same", "same"]);
        duplicate.layers[1].id = "same".into();
        assert!(matches!(
            plan_native_popup_stack(Some(&duplicate), &["same", "same"]),
            NativePopupSyncPlan::FailClosed(_)
        ));

        let mut bad_focus = test_stack(33, false, &["top"]);
        bad_focus.focus_owner = PopupFocusOwner::Popup("missing".into());
        assert!(matches!(
            plan_native_popup_stack(Some(&bad_focus), &["top"]),
            NativePopupSyncPlan::FailClosed(_)
        ));
    }

    #[test]
    fn native_layer_selection_reads_the_stack_snapshot_only() {
        let mut stack = test_stack(32, false, &["bottom", "top"]);
        assert_eq!(
            native_layer_ids_from_stack(Some(&stack)),
            vec!["bottom", "top"],
            "默认测试栈两层都 native，适配器应原样读取 layers[].native"
        );
        stack.layers[0].native = false;
        assert_eq!(
            native_layer_ids_from_stack(Some(&stack)),
            vec!["top"],
            "native 事实源必须来自 NativePopupStack.layers，而不是二次读 layout"
        );
        assert!(native_layer_ids_from_stack(None).is_empty());
    }

    #[test]
    fn external_loss_rebuild_budget_is_one_shot() {
        assert_eq!(
            plan_external_loss_rebuild(false, false, true),
            ExternalLossAction::None,
            "没有旧表面时不是外部丢失"
        );
        assert_eq!(
            plan_external_loss_rebuild(true, true, true),
            ExternalLossAction::None,
            "健康表面不重建"
        );
        assert_eq!(
            plan_external_loss_rebuild(true, false, true),
            ExternalLossAction::RebuildOnce,
            "第一次外部丢失允许重建一次"
        );
        assert_eq!(
            plan_external_loss_rebuild(true, false, false),
            ExternalLossAction::Fallback,
            "重建后的表面再次丢失必须整栈回退"
        );
    }

    #[test]
    fn focus_failure_retains_surface_identity_and_retries_without_fallback() {
        let mut stack = test_stack(41, false, &["top"]);
        stack.focus_owner = PopupFocusOwner::Popup("top".into());
        let desired = desired_stack(plan_native_popup_stack(Some(&stack), &["top"]));
        assert!(desired.layers[0].keyboard_focused);

        assert_eq!(
            classify_native_popup_focus_sync(Err(PopupFocusSyncError::Transient(
                "injected SetFocus failure".into()
            ))),
            NativePopupFocusSyncOutcome::RetainSurfaceAndRetry {
                diagnostic: "injected SetFocus failure".into()
            },
            "焦点失败只能记录诊断并要求下次重试，不能请求 Overlay fallback"
        );
        assert_eq!(
            classify_native_popup_focus_sync(Ok(())),
            NativePopupFocusSyncOutcome::Applied
        );
        assert_eq!(
            classify_native_popup_focus_sync(Err(PopupFocusSyncError::Permanent(
                "owner/token mismatch".into()
            ))),
            NativePopupFocusSyncOutcome::DiscardSurfaceAndFallback {
                diagnostic: "owner/token mismatch".into()
            },
            "永久身份错误必须请求丢弃表面并回退，不能每帧保留重试"
        );
    }

    fn ime_anchor(owner: PopupFocusOwner, x: f32, y: f32) -> PopupImeAnchor {
        PopupImeAnchor {
            owner,
            rect: Rect::new(x, y, 0.0, 0.0),
        }
    }

    fn applied(id: &str, generation: u64) -> AppliedNativePopupSurface {
        AppliedNativePopupSurface {
            id: id.to_string(),
            generation,
        }
    }

    #[test]
    fn ime_main_owner_targets_main_window_with_client_coords() {
        let anchor = ime_anchor(PopupFocusOwner::Main, 12.0, 34.0);
        assert_eq!(
            plan_popup_ime_target(
                Some(&anchor),
                Some(&PopupFocusOwner::Main),
                Some(7),
                None,
                None,
                false,
                false,
            ),
            PopupImeTarget::Main { x: 12.0, y: 34.0 },
            "Main owner 不依赖原生表面，坐标原样交给主窗口"
        );
    }

    #[test]
    fn ime_popup_requires_matching_live_applied_and_focused_surface() {
        let owner = PopupFocusOwner::Popup("top".into());
        let anchor = ime_anchor(owner.clone(), 5.0, 9.0);
        let applied = applied("top", 41);
        assert_eq!(
            plan_popup_ime_target(
                Some(&anchor),
                Some(&owner),
                Some(41),
                Some(&applied),
                Some("top"),
                true,
                true,
            ),
            PopupImeTarget::Popup {
                id: "top".into(),
                x: 5.0,
                y: 9.0
            }
        );
    }

    #[test]
    fn ime_popup_waits_when_surface_is_missing_or_mismatched() {
        let owner = PopupFocusOwner::Popup("top".into());
        let anchor = ime_anchor(owner.clone(), 5.0, 9.0);
        let applied = applied("top", 41);
        for (surface_id, alive, snapshot) in [
            (None, false, None),
            (Some("top"), false, Some(&applied)),
            (Some("other"), true, Some(&applied)),
        ] {
            assert_eq!(
                plan_popup_ime_target(
                    Some(&anchor),
                    Some(&owner),
                    Some(41),
                    snapshot,
                    surface_id,
                    alive,
                    true,
                ),
                PopupImeTarget::WaitForSurface,
                "表面不存在/已死/id 不匹配时必须保留 pending"
            );
        }
    }

    #[test]
    fn ime_popup_waits_when_applied_generation_or_id_is_stale() {
        let owner = PopupFocusOwner::Popup("top".into());
        let anchor = ime_anchor(owner.clone(), 5.0, 9.0);
        for stale in [applied("top", 40), applied("other", 41)] {
            assert_eq!(
                plan_popup_ime_target(
                    Some(&anchor),
                    Some(&owner),
                    Some(41),
                    Some(&stale),
                    Some("top"),
                    true,
                    true,
                ),
                PopupImeTarget::WaitForSurface,
                "generation/id 失配说明表面尚未追上当前栈，不能复用旧坐标"
            );
        }
    }

    #[test]
    fn ime_popup_waits_for_keyboard_focus() {
        let owner = PopupFocusOwner::Popup("top".into());
        let anchor = ime_anchor(owner.clone(), 5.0, 9.0);
        let applied = applied("top", 41);
        assert_eq!(
            plan_popup_ime_target(
                Some(&anchor),
                Some(&owner),
                Some(41),
                Some(&applied),
                Some("top"),
                true,
                false,
            ),
            PopupImeTarget::WaitForFocus,
            "表面尚未获得键盘焦点时要等焦点落地，不能提前定位"
        );
    }

    #[test]
    fn ime_ignores_anchor_when_owner_or_anchor_is_absent() {
        let owner = PopupFocusOwner::Popup("top".into());
        let anchor = ime_anchor(owner.clone(), 5.0, 9.0);
        let applied = applied("top", 41);
        assert_eq!(
            plan_popup_ime_target(
                None,
                Some(&owner),
                Some(41),
                Some(&applied),
                Some("top"),
                true,
                true,
            ),
            PopupImeTarget::Ignore
        );
        assert_eq!(
            plan_popup_ime_target(
                Some(&anchor),
                Some(&PopupFocusOwner::Main),
                Some(41),
                Some(&applied),
                Some("top"),
                true,
                true,
            ),
            PopupImeTarget::Ignore,
            "候选 owner 与焦点 owner 不一致时不得定位"
        );
    }

    #[test]
    fn tsf_routes_main_when_no_popup_owns_focus() {
        assert_eq!(
            plan_tsf_source_route(&NativePopupSyncPlan::NoSurface, None, None),
            TsfSourceRoute::Main
        );
        assert_eq!(
            plan_tsf_source_route(
                &NativePopupSyncPlan::ModalOverlay,
                Some(&PopupFocusOwner::Main),
                None
            ),
            TsfSourceRoute::Main,
            "主窗口焦点在 Overlay/Modal 帧仍必须使用主 HWND"
        );
    }

    #[test]
    fn tsf_routes_popup_only_when_plan_surface_generation_and_focus_all_match() {
        let mut stack = test_stack_with_native(51, false, &["top"], Some(0));
        stack.focus_owner = PopupFocusOwner::Popup("top".into());
        let plan = plan_native_popup_stack(Some(&stack), &["top"]);
        let rect = stack.layers[0].rect;
        let facts = PopupImeSurfaceFacts {
            id: "top",
            generation: 51,
            alive: true,
            keyboard_focused: true,
            rect,
        };
        assert_eq!(
            plan_tsf_source_route(
                &plan,
                Some(&PopupFocusOwner::Popup("top".into())),
                Some(facts)
            ),
            TsfSourceRoute::Popup { rect }
        );
        assert_eq!(
            plan_tsf_source_route(&plan, Some(&PopupFocusOwner::Main), Some(facts)),
            TsfSourceRoute::Main,
            "焦点回到主窗口后不能继续把 surrounding text 绑在弹层"
        );
    }

    #[test]
    fn tsf_fails_closed_for_stale_missing_or_unfocused_popup_surfaces() {
        let mut stack = test_stack_with_native(61, false, &["top"], Some(0));
        stack.focus_owner = PopupFocusOwner::Popup("top".into());
        let plan = plan_native_popup_stack(Some(&stack), &["top"]);
        let rect = stack.layers[0].rect;
        let base = PopupImeSurfaceFacts {
            id: "top",
            generation: 61,
            alive: true,
            keyboard_focused: true,
            rect,
        };
        for facts in [
            None,
            Some(PopupImeSurfaceFacts {
                generation: 60,
                ..base
            }),
            Some(PopupImeSurfaceFacts {
                alive: false,
                ..base
            }),
            Some(PopupImeSurfaceFacts {
                keyboard_focused: false,
                ..base
            }),
            Some(PopupImeSurfaceFacts {
                id: "other",
                ..base
            }),
        ] {
            assert_eq!(
                plan_tsf_source_route(&plan, Some(&PopupFocusOwner::Popup("top".into())), facts),
                TsfSourceRoute::Deactivate
            );
        }
    }

    #[test]
    fn tsf_fails_closed_for_overlay_and_invalid_native_stacks() {
        let mut modal = test_stack(71, true, &["dialog"]);
        modal.focus_owner = PopupFocusOwner::Popup("dialog".into());
        assert_eq!(
            plan_tsf_source_route(
                &plan_native_popup_stack(Some(&modal), &[]),
                Some(&PopupFocusOwner::Popup("dialog".into())),
                None
            ),
            TsfSourceRoute::Deactivate,
            "Overlay popup 没有独立 HWND，不能把 owner-local 文档挂到主窗口"
        );
        assert_eq!(
            plan_tsf_source_route(
                &NativePopupSyncPlan::FailClosed("injected"),
                Some(&PopupFocusOwner::Main),
                None
            ),
            TsfSourceRoute::Deactivate
        );
    }
}

#[cfg(test)]
mod soft_font_engine_tests {
    use super::{forced_soft_engine_name, forced_soft_use_self};
    use y901_render::font::{FontEngine, GlyphCoverage};

    #[test]
    fn forced_soft_defaults_to_self_except_for_explicit_legacy() {
        assert!(forced_soft_use_self(None));
        assert!(forced_soft_use_self(Some("self")));
        assert!(forced_soft_use_self(Some("anything-else")));
        assert!(!forced_soft_use_self(Some("legacy")));
        assert_eq!(forced_soft_engine_name(None), "self");
        assert_eq!(forced_soft_engine_name(Some("legacy")), "legacy");
    }

    #[test]
    fn fixture_fallbacks_cover_complex_scripts_before_first_draw() {
        const SIZE: f32 = 16.0;
        let (cw, ch) = crate::backend::font::cell_metrics_for(SIZE);
        let cell = y901_ui::Size::new(cw, ch);

        let mut engine = y901_render::MyFontEngine::new(crate::test_fonts::latin(), SIZE, cell)
            .expect("主字体引擎");
        assert!(engine.push_fallback(crate::test_fonts::cjk()));
        assert!(engine.push_fallback(crate::test_fonts::emoji()));

        let fallback_only = [
            '中',        // CJK
            '\u{1F44D}', // emoji
        ]
        .into_iter()
        .find(|candidate| engine.glyph_coverage(*candidate) == GlyphCoverage::Missing);
        assert!(
            fallback_only.is_none(),
            "显式注册的 fixture 回退面必须覆盖 CJK 与 emoji"
        );
        for ch in ['中', '\u{1F44D}'] {
            assert!(
                engine.face_for(ch).is_some_and(|face| face > 0),
                "U+{:04X} 必须路由到回退字体面",
                ch as u32
            );
        }
    }
}

#[cfg(test)]
mod ime_focus_cycle_tests {
    use super::{
        clear_ime_owner_if_source, ime_event_epoch_is_current, needs_ime_focus_cycle,
        role_is_ime_text, should_skip_ime_focus_change, test_drop_shared, test_seed_shared,
        with_shared, RawEvent,
    };
    use y901_ui::Role;

    fn fake_hwnd(value: isize) -> *mut core::ffi::c_void {
        value as *mut core::ffi::c_void
    }

    #[test]
    fn skip_only_when_focus_is_unchanged_and_no_restore_is_pending() {
        assert!(should_skip_ime_focus_change(true, false));
        assert!(
            !should_skip_ime_focus_change(true, true),
            "pending 时必须重试，不能因焦点 id 相同而跳过"
        );
        assert!(!should_skip_ime_focus_change(false, false));
        assert!(!should_skip_ime_focus_change(false, true));
    }

    #[test]
    fn focus_cycle_is_needed_for_pending_text_or_active_composition() {
        assert!(needs_ime_focus_cycle(true, false, false));
        assert!(needs_ime_focus_cycle(false, true, false));
        assert!(needs_ime_focus_cycle(false, false, true));
        assert!(needs_ime_focus_cycle(true, true, true));
        assert!(
            !needs_ime_focus_cycle(false, false, false),
            "按钮→按钮等非文本切焦不得做 SetFocus(NULL) 焦点环"
        );
    }

    #[test]
    fn text_roles_are_the_ime_capable_ones() {
        for role in [
            Role::TEXT_INPUT,
            Role::NUMBER_INPUT,
            Role::COMBOBOX,
            Role::TABLE,
        ] {
            assert!(role_is_ime_text(role), "{role:?} 必须按文本类处理");
        }
        for role in [
            Role::BUTTON,
            Role::TEXT,
            Role::LIST_ITEM,
            Role::MENU_ITEM,
            Role::CHECKBOX,
        ] {
            assert!(!role_is_ime_text(role), "{role:?} 不应触发 IME 焦点环");
        }
    }

    #[test]
    fn dead_window_rejects_every_epoch_including_unversioned() {
        assert!(ime_event_epoch_is_current(0, true, 0));
        assert!(ime_event_epoch_is_current(7, true, 7));
        assert!(!ime_event_epoch_is_current(7, true, 6));
        assert!(
            !ime_event_epoch_is_current(0, false, 0),
            "窗口失效时 epoch==0 也不得放行"
        );
        assert!(!ime_event_epoch_is_current(7, false, 7));
    }

    #[test]
    fn window_focus_loss_clears_source_and_pushes_empty_compose() {
        let owner = fake_hwnd(0x701A_0001);
        test_seed_shared(owner as isize);
        let before = with_shared(owner, 0, |shared| {
            let epoch = shared.ime.bind_source(owner);
            shared.ime.composing.extend_from_slice(&[0x4E2D]);
            shared.ime.active = true;
            epoch
        });

        assert!(clear_ime_owner_if_source(owner, owner));

        let (epoch, queue) = with_shared(owner, (0, Vec::new()), |shared| {
            (shared.ime.epoch(), std::mem::take(&mut shared.queue))
        });
        assert!(epoch > before, "清除来源必须推进世代");
        assert!(
            with_shared(owner, false, |shared| shared.ime.source_hwnd().is_none()),
            "窗口级失焦必须清空事实源"
        );
        assert!(
            with_shared(owner, true, |shared| !shared.ime.is_composing()),
            "清除后不得仍处于组字态"
        );
        assert_eq!(queue.len(), 1, "组字态失焦应恰好补发一条空 Compose");
        match &queue[0] {
            RawEvent::ImePreedit {
                preedit,
                epoch: event_epoch,
            } => {
                assert!(
                    preedit.text().is_empty(),
                    "补发事件必须是空串，不能走 Text 提交"
                );
                assert!(!preedit.is_active(), "补发事件必须结束组合态");
                assert_eq!(*event_epoch, epoch, "必须携带清除后的新世代");
            }
            other => panic!("意外的补发事件：{other:?}"),
        }

        test_drop_shared(owner as isize);
    }

    #[test]
    fn window_focus_loss_without_composition_emits_nothing() {
        let owner = fake_hwnd(0x701A_0002);
        test_seed_shared(owner as isize);
        let before = with_shared(owner, 0, |shared| shared.ime.bind_source(owner));

        assert!(clear_ime_owner_if_source(owner, owner));

        let (epoch, queue) = with_shared(owner, (0, Vec::new()), |shared| {
            (shared.ime.epoch(), std::mem::take(&mut shared.queue))
        });
        assert!(epoch > before);
        assert!(
            queue.is_empty(),
            "无组字时不得为失焦制造额外的 Compose 重绘"
        );

        test_drop_shared(owner as isize);
    }

    #[test]
    fn stale_focus_loss_cannot_clear_new_ime_source() {
        let owner = fake_hwnd(0x701A_0003);
        let popup = fake_hwnd(0x701A_0004);
        test_seed_shared(owner as isize);
        let before = with_shared(owner, 0, |shared| {
            let epoch = shared.ime.bind_source(popup);
            shared.ime.composing.extend_from_slice(&[0x4E2D]);
            shared.ime.active = true;
            epoch
        });

        assert!(!clear_ime_owner_if_source(owner, owner));

        let (epoch, queue) = with_shared(owner, (0, Vec::new()), |shared| {
            (shared.ime.epoch(), std::mem::take(&mut shared.queue))
        });
        assert_eq!(epoch, before, "迟到的失焦不得推进当前来源世代");
        assert!(queue.is_empty(), "迟到的失焦不得投递空 Compose");
        assert_eq!(
            with_shared(owner, None, |shared| shared.ime.source_hwnd()),
            Some(popup)
        );

        test_drop_shared(owner as isize);
    }
}

#[cfg(test)]
mod wheel_lparam_tests {
    use super::mouse_wheel_screen_coords;

    fn pack(x: i16, y: i16) -> isize {
        (((y as u16 as u32) << 16) | (x as u16 as u32)) as isize
    }

    #[test]
    fn parses_positive_screen_coordinates() {
        assert_eq!(mouse_wheel_screen_coords(pack(100, 200)), (100, 200));
        assert_eq!(mouse_wheel_screen_coords(pack(0, 0)), (0, 0));
    }

    #[test]
    fn parses_negative_screen_coordinates_with_sign_extension() {
        assert_eq!(mouse_wheel_screen_coords(pack(-5, -300)), (-5, -300));
        assert_eq!(mouse_wheel_screen_coords(pack(-1, -1)), (-1, -1));
    }

    #[test]
    fn parses_extreme_signed_16_bit_coordinates() {
        assert_eq!(
            mouse_wheel_screen_coords(pack(i16::MIN, i16::MAX)),
            (i32::from(i16::MIN), i32::from(i16::MAX))
        );
        assert_eq!(
            mouse_wheel_screen_coords(pack(i16::MAX, i16::MIN)),
            (i32::from(i16::MAX), i32::from(i16::MIN))
        );
    }

    #[test]
    fn parses_negative_virtual_screen_coordinates_on_multi_monitor_layouts() {
        assert_eq!(mouse_wheel_screen_coords(pack(-1920, -120)), (-1920, -120));
        // 64 位 LPARAM 的高 32 位可能是符号扩展；解析只能看低 32 位。
        let sign_extended = pack(10, -20) as i32 as isize;
        assert_eq!(mouse_wheel_screen_coords(sign_extended), (10, -20));
    }
}
