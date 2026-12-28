//! 一个可用的 X11 窗口：把 [`crate::conn::Connection`] 包成 `EventSource` / `Presenter`。
//!
//! 它是 S3 “接入框架”的一半：事件与像素呈现都对外就只剩
//! `y901_runtime` 的两个 trait。另一半（`PlatformRuntime`）还需要一个**平台无关的软渲染器**，
//! 而它目前还在 `y901-backend-win32` 里（见报告的阻塞项）。

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
use std::cell::RefCell;
#[cfg(feature = "a11y")]
use std::collections::HashSet;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use y901_render::{soft::SoftBackend, GpuCanvas, GpuScene};
use y901_runtime::render_stats::{BackendKind, RenderStats, StageId};
use y901_runtime::window::{RenderOutcome, WindowBackend};
use y901_runtime::{
    EventSource, FontConfig, Host, LifecycleEvent, Presenter, RawEvent, Waker, WindowEvent,
    WindowState,
};
use y901_runtime::{WindowAttributes, WindowSize};
use y901_ui::theme::Theme;
use y901_ui::tree::{NativePopupLayer, NativePopupStack, MAX_NATIVE_POPUP_LAYERS};
use y901_ui::{
    Cursor, Key, Modifiers, MouseButton, PopupFocusOwner, PopupHosting, PopupImeAnchor,
    PopupPointerOwner, Pos, Rect, Size, TextStoreCapabilities, TextStoreDeleteRequest,
    TextStoreSnapshot, UiTree,
};

use crate::compose::{ComposeFeed, ComposeState};
use crate::conn::{Connection, ConnectionEvent};
use crate::encode::{
    encode_change_property, encode_configure_window, encode_create_gc, encode_create_window,
    encode_destroy_window, encode_map_window, ConfigureMask, CreateWindowArgs, GcMask, PropMode,
    ValueMask, WindowClass,
};
use crate::gpu::{X11GpuBackend, X11GpuInitError};
use crate::ime::{ImeClient, KeyOutcome};
use crate::popup_surface::{NativePopupSurface, NativePopupSurfaceIdentity, PopupInput, PopupPoll};

use crate::keys::{is_modifier_keysym, keysym_to_key, modifiers_from_state, Keymap};
use crate::xkb::XkbKeymap;
use crate::X11Event;

/// 焦点恢复是异步收口，不在事件热路径阻塞；失败后最多每 100ms 重试一次。
const POPUP_FOCUS_RESTORE_RETRY_MS: u64 = 100;

/// 一次连续 GPU 失败最多安排的退避重试次数。
///
/// 首次失败 + 3 次重试都允许恢复；第 4 次连续失败后保持 CPU 路径直到窗口重建，
/// 避免驱动持续故障时反复创建 EGL 上下文和刷日志。
const MAX_X11_GPU_RETRIES: u32 = 3;

/// 首次 GPU 重试退避 250ms；CPU 已保底上屏，无需按 60fps 帧预算紧急重试。
const X11_GPU_RETRY_BASE_MS: u64 = 250;

/// 本后端对控件声明的 surrounding-text 与删除能力；写回仍需请求令牌复核。
const X11_TEXT_INPUT_CAPABILITIES: TextStoreCapabilities =
    TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true);

fn x11_gpu_retry_delay(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(3);
    Duration::from_millis(X11_GPU_RETRY_BASE_MS << shift)
}

fn cap_wait_for_gpu_retry(wait_ms: u32, retry_cap_ms: Option<u32>) -> u32 {
    retry_cap_ms.map_or(wait_ms, |cap| wait_ms.min(cap))
}

/// 把 IME 候选锚点与控件级 caret 矩形统一成待投影的本地矩形。
///
/// 只有当锚点 `(x, y)` 恰好落在完整 caret 矩形底边（`ime_anchor()` 的既有
/// 契约位置）且矩形尺寸有限为正时才使用 caret 矩形；显式 pending 候选点、
/// 被宿主改写的坐标或缺少 caret 矩形的控件继续退回 1×1 锚点，避免改变既有
/// 弹窗定位。
fn ime_cursor_rect(x: f32, y: f32, caret: Option<Rect>) -> (f32, f32, f32, f32) {
    let Some(caret) = caret else {
        return (x, y, 1.0, 1.0);
    };
    if !caret.x.is_finite()
        || !caret.y.is_finite()
        || !caret.w.is_finite()
        || !caret.h.is_finite()
        || caret.w <= 0.0
        || caret.h <= 0.0
    {
        return (x, y, 1.0, 1.0);
    }
    let bottom = caret.y + caret.h;
    if (caret.x - x).abs() <= 0.5 && (bottom - y).abs() <= 0.5 {
        (caret.x, caret.y, caret.w, caret.h)
    } else {
        (x, y, 1.0, 1.0)
    }
}

/// 一次 GPU 失败后的恢复决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GpuRetryDecision {
    /// 已安排下一次重试。
    Scheduled { after: Duration, failures: u32 },
    /// 连续失败达到上限，停止重试并保持 CPU 路径。
    Exhausted { failures: u32 },
    /// 已永久禁用，不再记录失败或安排重试。
    Disabled,
}

/// X11 GPU 的有界退避状态机。
#[derive(Debug, Default)]
struct X11GpuRetryState {
    consecutive_failures: u32,
    retry_at: Option<Instant>,
    retries_scheduled: u64,
    successful_retries: u64,
    permanently_disabled: bool,
}

impl X11GpuRetryState {
    fn attempt_allowed(&self, now: Instant) -> bool {
        !self.permanently_disabled && self.retry_at.is_none_or(|deadline| deadline <= now)
    }

    fn pending_due(&self, now: Instant) -> bool {
        !self.permanently_disabled && self.retry_at.is_some_and(|deadline| deadline <= now)
    }

    fn wait_cap_ms(&self, now: Instant) -> Option<u32> {
        let remaining = self.retry_at?.saturating_duration_since(now);
        let millis = remaining
            .as_nanos()
            .saturating_add(999_999)
            .saturating_div(1_000_000);
        Some(millis.min(u32::MAX as u128) as u32)
    }

    fn record_failure(&mut self, now: Instant) -> GpuRetryDecision {
        if self.permanently_disabled {
            return GpuRetryDecision::Disabled;
        }
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures <= MAX_X11_GPU_RETRIES {
            let after = x11_gpu_retry_delay(self.consecutive_failures);
            self.retry_at = Some(now + after);
            self.retries_scheduled = self.retries_scheduled.saturating_add(1);
            GpuRetryDecision::Scheduled {
                after,
                failures: self.consecutive_failures,
            }
        } else {
            self.retry_at = None;
            self.permanently_disabled = true;
            GpuRetryDecision::Exhausted {
                failures: self.consecutive_failures,
            }
        }
    }

    fn note_success(&mut self) {
        if !self.permanently_disabled && self.consecutive_failures > 0 {
            self.successful_retries = self.successful_retries.saturating_add(1);
        }
        self.consecutive_failures = 0;
        self.retry_at = None;
    }

    fn disable(&mut self) {
        self.permanently_disabled = true;
        self.retry_at = None;
    }
}

/// 跨 GPU 后端实例保留的恢复与帧统计状态。
///
/// GPU 重建会产生新的 EGL/GLES 后端实例，因此累计帧数必须留在窗口层，不能
/// 直接读取新实例内部从零开始的计数器。
#[derive(Debug, Default)]
struct X11GpuRuntimeState {
    retry: X11GpuRetryState,
    frames_total: u64,
    last_instances: u32,
    last_batches: u32,
}

impl X11GpuRuntimeState {
    fn attempt_allowed(&self, now: Instant) -> bool {
        self.retry.attempt_allowed(now)
    }

    fn pending_retry_due(&self, now: Instant) -> bool {
        self.retry.pending_due(now)
    }

    fn wait_cap_ms(&self, now: Instant) -> Option<u32> {
        self.retry.wait_cap_ms(now)
    }

    fn record_failure(&mut self, now: Instant) -> GpuRetryDecision {
        self.retry.record_failure(now)
    }

    fn record_submit_success(&mut self, instances: u32, batches: u32) {
        self.frames_total = self.frames_total.saturating_add(1);
        self.last_instances = instances;
        self.last_batches = batches;
        self.retry.note_success();
    }

    fn disable(&mut self) {
        self.retry.disable();
    }
}

/// 窗口状态查询需要的原子（`WM_STATE` 与 EWMH 最大化标记）。
///
/// 全部在创建时 intern 一次：状态检查发生在帧边界，但拖动缩放期间
/// `ConfigureNotify` 很密集，热路径里再做同步往返不值得。
#[derive(Clone, Copy, Debug)]
struct WindowStateAtoms {
    /// ICCCM `WM_STATE`（1 = Normal，3 = Iconic）。
    wm_state: u32,
    /// EWMH `_NET_WM_STATE`（窗口管理器写入的状态原子列表）。
    net_wm_state: u32,
    /// `_NET_WM_STATE_MAXIMIZED_VERT`
    maximized_vert: u32,
    /// `_NET_WM_STATE_MAXIMIZED_HORZ`
    maximized_horz: u32,
}

impl WindowStateAtoms {
    fn intern(conn: &mut Connection) -> Option<Self> {
        Some(Self {
            wm_state: intern(conn, b"WM_STATE").ok()?,
            net_wm_state: intern(conn, b"_NET_WM_STATE").ok()?,
            maximized_vert: intern(conn, b"_NET_WM_STATE_MAXIMIZED_VERT").ok()?,
            maximized_horz: intern(conn, b"_NET_WM_STATE_MAXIMIZED_HORZ").ok()?,
        })
    }
}

/// 把激活状态变化翻译成生命周期事件；重复状态返回 `None`。
fn lifecycle_transition(active: &mut bool, next_active: bool) -> Option<RawEvent> {
    if *active == next_active {
        return None;
    }
    *active = next_active;
    Some(RawEvent::Lifecycle {
        event: if next_active {
            LifecycleEvent::Activated
        } else {
            LifecycleEvent::Deactivated
        },
    })
}

/// 把挂起状态变化翻译成生命周期事件；重复状态返回 `None`。
///
/// X11 没有跨桌面一致的“系统挂起”信号；后端把权威 `WM_STATE = Iconic`
///（窗口被最小化、对用户不可见）映射为 suspended，离开最小化时恢复。
/// 该轴与激活轴独立：最小化窗口必然失焦，但失焦不一定是挂起。
fn lifecycle_suspend_transition(suspended: &mut bool, next_suspended: bool) -> Option<RawEvent> {
    if *suspended == next_suspended {
        return None;
    }
    *suspended = next_suspended;
    Some(RawEvent::Lifecycle {
        event: if next_suspended {
            LifecycleEvent::Suspended
        } else {
            LifecycleEvent::Resumed
        },
    })
}

/// 原生弹层栈到后端表面计划的适配结果。
#[derive(Clone, Debug, PartialEq)]
enum NativePopupPlan {
    /// `UiTree` 没有可消费的栈（普通 Overlay、已关闭或失败闭合）。
    NoStack,
    /// 栈存在，但布局没有选中任何原生层；主窗口继续窗口内绘制。
    NoSurface { generation: u64 },
    /// 有打开中的模态层。整栈留在窗口内，但保留 `NativeWhenClipped`。
    Modal { generation: u64 },
    /// 需要平台托管的有序连续 native 后缀，从底到顶。
    Surfaces {
        generation: u64,
        layers: Vec<NativePopupLayer>,
    },
    /// 当前栈无法安全托管，必须整栈回退 Overlay。
    FailClosed { reason: &'static str },
}

/// 原生弹层 IME 路由目标。
///
/// `None` 表示树把 IME owner 指向了原生层，但该层没有可用 InputContext。
/// 此时宁可暂时关闭 IME，也不得把按键/文本事件串到主窗口上下文。
#[derive(Clone, Debug, PartialEq, Eq)]
enum ImeTarget {
    Main,
    Popup(String),
    Unavailable,
}

/// 判定 IME 事件是否属于当前焦点事实源的身份。
///
/// X11 的 IBus 连接没有明确的 XID 级 focus object；同一个 InputContext 会在
/// 多个控件之间复用。因此除了 owner（主窗口/哪个原生弹层）外，还要把框架
/// 焦点 id 纳入身份，才能在同一批事件中识别“焦点切换后的迟到 Commit”。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ImeFocusIdentity {
    focus: Option<String>,
    owner: PopupFocusOwner,
}

/// X11 IME 事件的单调世代。
///
/// 初始值为 1，避免 `RawEvent::Ime` 的 0（无版本）语义。身份第一次被观测时
/// 只建立基线，真正的焦点/owner 变化才推进世代。
#[derive(Debug)]
struct ImeEpochState {
    current: u64,
    observed: Option<ImeFocusIdentity>,
}

impl ImeEpochState {
    fn new() -> Self {
        Self {
            current: 1,
            observed: None,
        }
    }

    fn current(&self) -> u64 {
        self.current
    }

    fn advance(&mut self) -> u64 {
        self.current = self.current.wrapping_add(1).max(1);
        self.current
    }

    /// 观察一帧事件后的焦点身份；返回是否发生了真实变化。
    fn observe(&mut self, identity: ImeFocusIdentity) -> bool {
        match &self.observed {
            Some(previous) if previous == &identity => false,
            Some(_) => {
                self.observed = Some(identity);
                self.advance();
                true
            }
            None => {
                self.observed = Some(identity);
                false
            }
        }
    }

    fn accepts(&self, epoch: u64, terminated: bool) -> bool {
        !terminated && epoch == self.current
    }
}

/// `after_frame` 的帧边界观察：idle/动画/命令可能已改变聚焦控件，但没有
/// 新的平台事件可供 `after_event` 捕获。返回 `true` 表示身份已变化。
fn observe_ime_focus_after_frame(state: &mut ImeEpochState, identity: ImeFocusIdentity) -> bool {
    state.observe(identity)
}

/// 指针事件的物理来源。弹层来源带 generation，旧表面同号新表面不能复用路由。
#[derive(Clone, Debug, PartialEq, Eq)]
enum PointerEventSource {
    Main,
    Popup { id: String, generation: u64 },
}

/// 当前应接受的指针来源。
///
/// `Free` 表示没有活动捕获：主窗口与弹层都能发起新手势；各连接仍按 owner
/// 切换时建立的序列栅栏丢弃旧队列。`Lost` 时丢弃所有指针事件，等待收尾。
#[derive(Clone, Debug, PartialEq, Eq)]
enum PointerRoutingMode {
    Free,
    MainGesture,
    Popup { id: String, generation: u64 },
    Lost,
}

/// 延迟到帧边界的捕获丢失请求。
///
/// `source/source_epoch` 锁定请求所属的平台手势；`ui_epoch` 锁定树内那次
/// 失效捕获。消费时必须全部匹配，旧连接或旧快照的 Lost 不得清理新 owner。
#[derive(Clone, Debug)]
struct PointerCaptureLossRequest {
    owner: Option<PopupPointerOwner>,
    generation: Option<u64>,
    source: PointerRoutingMode,
    source_epoch: u64,
    ui_epoch: Option<u64>,
}

/// pending loss 的身份匹配规则，单独成纯函数以便在没有 X server 时回归。
fn pointer_capture_loss_matches(
    request: &PointerCaptureLossRequest,
    active_source: &PointerRoutingMode,
    active_source_epoch: u64,
    frame_pointer_owner: Option<&PopupPointerOwner>,
    frame_ui_epoch: Option<u64>,
) -> bool {
    if request.source_epoch != active_source_epoch || request.source != *active_source {
        return false;
    }
    if let Some(epoch) = request.ui_epoch {
        if frame_ui_epoch != Some(epoch) {
            return false;
        }
    }
    match (request.owner.as_ref(), active_source) {
        (None, _) => true,
        (Some(PopupPointerOwner::Main), PointerRoutingMode::MainGesture)
        | (Some(PopupPointerOwner::Main), PointerRoutingMode::Free) => true,
        (
            Some(PopupPointerOwner::Popup(expected)),
            PointerRoutingMode::Popup { id, generation },
        ) => expected == id && request.generation.is_none_or(|value| value == *generation),
        (Some(PopupPointerOwner::Lost), _) => {
            request.ui_epoch.is_some()
                || matches!(frame_pointer_owner, Some(PopupPointerOwner::Lost))
        }
        _ => false,
    }
}

/// 当前帧的原生弹层计划，以及 IME 归属校验所需的栈身份。
#[derive(Clone, Debug)]
struct NativePopupFrame {
    plan: NativePopupPlan,
    /// 完整可见栈（从底到顶）；`plan` 里只保留需要原生托管的连续后缀。
    ///
    /// IME owner 可能位于下层 Overlay，不能只从原生后缀里找它的几何。
    layers: Vec<NativePopupLayer>,
    generation: Option<u64>,
    focus_owner: Option<PopupFocusOwner>,
    pointer_owner: Option<PopupPointerOwner>,
    pointer_capture_loss_epoch: Option<u64>,
    ime_anchor: Option<PopupImeAnchor>,
    /// `ime_anchor.owner` 为 Popup 时，该层在主窗口客户区中的矩形。
    ///
    /// 候选点由树发布为 owner-local 坐标；这里保留同帧 layer 矩形用于换算，
    /// 不依赖当前原生表面是否恰好是栈顶，也不使用 `Host` 的缓存坐标。
    ime_owner_rect: Option<y901_ui::Rect>,
}

/// 单个已应用表面的表项。
///
/// 裸 XID 只用于协议调用；长期身份由 `surface.id + identity.token` 共同
/// 约束，旧 token 的 Drop/事件不得清理同号新表面。
struct PopupSurfaceEntry {
    /// AT-SPI adapter 必须先于表面释放：Adapter 的 Drop 负责让读屏器收到
    /// 根对象失效，之后再销毁 XID。字段顺序与自定义 Drop 都保留这个约束。
    #[cfg(feature = "a11y")]
    a11y: Option<crate::a11y::NativePopupA11y>,
    generation: u64,
    surface: NativePopupSurface,
    /// 本层独立 IBus InputContext；`None` 表示工厂未配置或创建失败。
    ime: Option<Box<dyn ImeClient>>,
}

impl PopupSurfaceEntry {
    fn id(&self) -> &str {
        self.surface.id()
    }

    fn identity(&self) -> NativePopupSurfaceIdentity {
        self.surface.identity()
    }
}

impl Drop for PopupSurfaceEntry {
    fn drop(&mut self) {
        // 先显式结束本层上下文，再让表面 Drop 收口 XID。失败不阻止回收，
        // 但绝不允许旧 InputContext 的 Commit/Preedit 继续存活。
        if let Some(mut ime) = self.ime.take() {
            ime.reset();
            ime.focus_out();
            let _ = ime.take_events();
        }
        // 显式先释放 adapter；即使将来字段顺序被调整，也不会反过来先
        // DestroyWindow 而让读屏器短暂持有已失效的 AT-SPI 根。
        #[cfg(feature = "a11y")]
        {
            let _ = self.a11y.take();
        }
    }
}

/// 仍在表内时先释放键盘/指针，再允许调用方移除身份。
///
/// 外部 DestroyNotify 已把表面标记为 invalidated，不能再向旧 XID 发请求；
/// 其余路径若释放失败，表面必须继续留在表里，由整栈回退/下一帧重试。
fn release_native_popup_entry(entry: &mut PopupSurfaceEntry, owner_wid: u32) -> Result<(), String> {
    if entry.surface.is_invalidated() {
        return Ok(());
    }
    let keyboard = entry
        .surface
        .set_keyboard_focused(false, owner_wid)
        .map_err(|error| format!("释放键盘失败：{error}"));
    let pointer = entry
        .surface
        .set_pointer_wanted(false)
        .map_err(|error| format!("释放指针失败：{error}"));
    combine_native_popup_input_release(keyboard, pointer)
}

/// 独立聚合键盘/指针清理结果：一个通道失败不能跳过另一个通道。
fn combine_native_popup_input_release(
    keyboard: Result<(), String>,
    pointer: Result<(), String>,
) -> Result<(), String> {
    match (keyboard, pointer) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(keyboard), Err(pointer)) => Err(format!("{keyboard}；{pointer}")),
    }
}

/// 一次焦点恢复尝试的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupFocusRestoreAction {
    /// 焦点已经是主窗口，或已属于外部应用；不需要也不允许抢回。
    ClearPending,
    /// 焦点落在 root/None，需要显式还给主窗口。
    RestoreMain,
    /// 查询失败；保留 pending，等待下一次帧边界重试。
    RetainPending,
}

/// 只依赖 GetInputFocus 结果的状态判断，便于无 X server 单测。
fn popup_focus_restore_action(
    queried_focus: Result<u32, String>,
    main_wid: u32,
    root_wid: u32,
) -> PopupFocusRestoreAction {
    match queried_focus {
        Err(_) => PopupFocusRestoreAction::RetainPending,
        Ok(focus) if focus == main_wid => PopupFocusRestoreAction::ClearPending,
        Ok(focus) if focus == 0 || focus == root_wid => PopupFocusRestoreAction::RestoreMain,
        Ok(_) => PopupFocusRestoreAction::ClearPending,
    }
}

/// SetInputFocus 成功后清除 pending；失败必须保留，等待跨帧重试。
fn popup_focus_restore_settled(result: Result<(), String>) -> PopupFocusRestoreAction {
    if result.is_ok() {
        PopupFocusRestoreAction::ClearPending
    } else {
        PopupFocusRestoreAction::RetainPending
    }
}

/// 主连接按键位图；滚轮/侧键不参与指针抓取的生命周期。
fn main_pointer_button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1 << 0,
        MouseButton::Middle => 1 << 1,
        MouseButton::Right => 1 << 2,
    }
}

/// 按 id 查找、按 z-order 保存的原生表面表。
#[derive(Default)]
struct PopupSurfaceTable {
    /// 从底到顶。
    entries: Vec<PopupSurfaceEntry>,
    /// 最近一次成功 sibling restack 的身份顺序。
    restacked_order: Vec<NativePopupSurfaceIdentity>,
}

impl PopupSurfaceTable {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn iter(&self) -> impl Iterator<Item = &PopupSurfaceEntry> {
        self.entries.iter()
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut PopupSurfaceEntry> {
        self.entries.iter_mut()
    }

    fn top(&self) -> Option<&PopupSurfaceEntry> {
        self.entries.last()
    }

    fn find(&self, id: &str) -> Option<&PopupSurfaceEntry> {
        self.entries.iter().find(|entry| entry.id() == id)
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut PopupSurfaceEntry> {
        self.entries.iter_mut().find(|entry| entry.id() == id)
    }

    fn contains_wid(&self, wid: u32) -> bool {
        self.entries.iter().any(|entry| entry.surface.wid() == wid)
    }

    /// 只有 id 和 token 同时匹配时才移除；旧事件不得碰新表面。
    fn take_identity(
        &mut self,
        id: &str,
        identity: NativePopupSurfaceIdentity,
    ) -> Option<PopupSurfaceEntry> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id() == id && entry.identity() == identity)?;
        let entry = self.entries.remove(index);
        self.restacked_order
            .retain(|candidate| *candidate != identity);
        Some(entry)
    }

    fn identities(&self) -> Vec<NativePopupSurfaceIdentity> {
        self.entries
            .iter()
            .map(PopupSurfaceEntry::identity)
            .collect()
    }

    fn order(&self) -> Vec<&str> {
        self.entries.iter().map(PopupSurfaceEntry::id).collect()
    }
}

/// 把 [`UiTree::native_popup_stack`] 适配为有序原生表面计划。
///
/// 后端只消费快照里的 `native` 标志，不再回读 `Popup::is_native()`。
/// `native` 必须形成从某层到栈顶的连续后缀；任何不连续、重复、非法
/// z_index 或超限都整栈失败闭合，不允许创建半原生栈。
fn select_native_popup_plan(stack: Option<NativePopupStack>) -> NativePopupPlan {
    let Some(stack) = stack else {
        return NativePopupPlan::NoStack;
    };
    if stack.modal_present {
        return NativePopupPlan::Modal {
            generation: stack.generation,
        };
    }
    if stack.layers.is_empty() {
        return NativePopupPlan::NoSurface {
            generation: stack.generation,
        };
    }
    if stack.layers.len() > MAX_NATIVE_POPUP_LAYERS {
        return NativePopupPlan::FailClosed {
            reason: "原生弹层数量超过后端上限",
        };
    }

    let mut first_native = None;
    let mut seen = std::collections::HashSet::new();
    for (index, layer) in stack.layers.iter().enumerate() {
        if layer.z_index != index as u32 {
            return NativePopupPlan::FailClosed {
                reason: "原生弹层 z_index 与栈下标不一致",
            };
        }
        if !seen.insert(layer.id.as_str()) {
            return NativePopupPlan::FailClosed {
                reason: "原生弹层栈出现重复 id",
            };
        }
        if layer.native {
            first_native.get_or_insert(index);
        } else if first_native.is_some() {
            return NativePopupPlan::FailClosed {
                reason: "原生弹层 native 标志不是连续后缀",
            };
        }
    }

    let Some(first_native) = first_native else {
        return NativePopupPlan::NoSurface {
            generation: stack.generation,
        };
    };
    NativePopupPlan::Surfaces {
        generation: stack.generation,
        layers: stack.layers[first_native..].to_vec(),
    }
}

/// 关闭/切换帧只接受 owner 与当前 focus 一致、且表面身份未过期的候选。
///
/// `Main` 候选使用主窗口客户区坐标，关闭最后一个原生表面时仍可安全提交。
/// `Popup` 候选必须指向当前已经应用的同一个原生表面；generation 不一致说明
/// 请求属于旧表面，不能把旧 owner-local 坐标重套到新表面。
fn transition_ime_anchor(
    anchor: Option<&PopupImeAnchor>,
    focus_owner: Option<&PopupFocusOwner>,
    generation: Option<u64>,
    applied_surface: Option<(&str, u64)>,
) -> Option<PopupImeAnchor> {
    let anchor = anchor?;
    if focus_owner? != &anchor.owner {
        return None;
    }
    match &anchor.owner {
        PopupFocusOwner::Main => Some(anchor.clone()),
        PopupFocusOwner::Popup(owner) => {
            let (surface_id, surface_generation) = applied_surface?;
            (surface_id == owner && Some(surface_generation) == generation).then(|| anchor.clone())
        }
    }
}

/// 从树读取栈快照，并把每个 layer 对齐到当前布局的 native 选择。
fn native_popup_frame_for(tree: &mut UiTree) -> NativePopupFrame {
    let stack = tree.native_popup_stack();
    let pointer_capture_loss_epoch = tree.pointer_capture_loss_epoch();
    let layers = stack
        .as_ref()
        .map(|stack| stack.layers.clone())
        .unwrap_or_default();
    let generation = stack.as_ref().map(|stack| stack.generation);
    let focus_owner = stack.as_ref().map(|stack| stack.focus_owner.clone());
    let pointer_owner = stack.as_ref().map(|stack| stack.pointer_owner.clone());
    let ime_anchor = stack.as_ref().and_then(|stack| stack.ime_anchor.clone());
    let ime_owner_rect = match (stack.as_ref(), ime_anchor.as_ref()) {
        (Some(stack), Some(anchor)) => match &anchor.owner {
            PopupFocusOwner::Main => None,
            PopupFocusOwner::Popup(id) => stack
                .layers
                .iter()
                .find(|layer| &layer.id == id)
                .map(|layer| layer.rect),
        },
        _ => None,
    };
    if stack.is_none()
        && tree.popup_hosting() == PopupHosting::NativeWhenClipped
        && tree
            .popups()
            .iter()
            .any(|popup| popup.widget().is_open() && !popup.rect().is_empty())
    {
        // `native_popup_stack` 会在超限/重复 id 等情况下失败闭合为 `None`。
        // 后端只能依据快照的 native 后缀判断原生层，不能再读
        // `Popup::is_native()` 二次推导。这里只要仍存在可见浮层，就把
        // `None` 视为快照失败并整栈回退，避免静默丢层。
        return NativePopupFrame {
            plan: NativePopupPlan::FailClosed {
                reason: "原生弹层栈失败闭合，但布局仍标记了原生层",
            },
            layers,
            generation,
            focus_owner,
            pointer_owner,
            pointer_capture_loss_epoch,
            ime_anchor,
            ime_owner_rect,
        };
    }
    let plan = select_native_popup_plan(stack);
    NativePopupFrame {
        plan,
        layers,
        generation,
        focus_owner,
        pointer_owner,
        pointer_capture_loss_epoch,
        ime_anchor,
        ime_owner_rect,
    }
}

/// 供 `after_event` 建立 IME 世代身份的快照。
///
/// `native_popup_stack` 的失败闭合（`None`）按主窗口处理；否则这里会把一个
/// 无法托管的弹层误判成 owner 变化，造成不必要的 Reset。真正的原生 owner
/// 只在树发布了合法栈时才会出现在快照里。
fn ime_focus_identity(tree: &mut UiTree) -> ImeFocusIdentity {
    let focus = tree.focus().map(str::to_owned);
    let owner = tree
        .native_popup_stack()
        .map(|stack| stack.focus_owner)
        .unwrap_or(PopupFocusOwner::Main);
    ImeFocusIdentity { focus, owner }
}

/// 已请求、但尚未被 `ConfigureNotify` 确认的客户区尺寸。
///
/// `floor_sequence` 是发出几何请求时的 X11 序列号。请求前排队的事件序列号
/// 一定早于它；只有序列号不早于该栅栏的 `ConfigureNotify` 才能证明服务器/WM
/// 已经处理过这次请求，即使最终尺寸被夹取或忽略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingClientSize {
    target: (u16, u16),
    floor_sequence: u16,
}

/// 记录一次**可能已部分下发**的属性更新失败。
///
/// X11 请求没有事务边界：属性写入和几何请求可能一前一后分别被服务器接受。
/// 失败后不能再假设旧属性仍完整、也不能继续基于旧尺寸做下一次夹取。这里保留
/// 最近一次**尝试**的快照，并明确标记其不确定性；若几何请求已尝试发出，则
/// pending 目标也切到这次请求，避免后续增量更新退回更旧的 `width/height`。
fn record_window_attribute_apply_failure(
    attributes: &mut WindowAttributes,
    attributes_unknown: &mut bool,
    owner_origin: &mut Option<(i16, i16)>,
    pending_client_size: &mut Option<PendingClientSize>,
    attempted_attributes: WindowAttributes,
    attempted_size: Option<((u16, u16), u16)>,
) {
    *attributes = attempted_attributes;
    *attributes_unknown = true;
    *owner_origin = None;
    if let Some((target, floor_sequence)) = attempted_size {
        *pending_client_size = Some(PendingClientSize {
            target,
            floor_sequence,
        });
    }
}

/// 一个已创建并显示的 X11 窗口。
pub struct X11Window {
    conn: Connection,
    /// 建 EGL 连接时复用的 X display 名称（与协议连接分开，互不影响）。
    display_name: String,
    /// 窗口 ID
    pub wid: u32,
    /// `CreateWindow` 使用的 visual id；EGL 配置必须与它匹配。
    visual: u32,
    /// 根窗口 ID（XDND 根坐标 → 客户区坐标换算用）。
    root: u32,
    /// GC ID
    gc: u32,
    width: u16,
    height: u16,
    /// 已经发给 X server、但尚未由 `ConfigureNotify` 确认的客户区尺寸。
    ///
    /// 连续属性更新必须基于这个尺寸夹取；直接读 `width/height` 会把刚请求的
    /// 新尺寸当成旧状态，例如先提高 min_size、立刻 clear_min_size 会把窗口
    /// 又改回更新前的大小。真实渲染/视口仍只使用已确认的 `width/height`。
    pending_client_size: Option<PendingClientSize>,
    depth: u8,
    keymap: Keymap,
    /// XKEYBOARD 可用时的多 group keymap；`None` 时回退 core `keymap`。
    xkb_keymap: Option<XkbKeymap>,
    /// `WM_PROTOCOLS` 原子：只有它承载的 ClientMessage 才允许触发关窗。
    wm_protocols: u32,
    /// `WM_DELETE_WINDOW` 原子。
    wm_delete_window: u32,
    /// 被 `wake()` 置位的标志（`poll` 的短轮询会检查它）
    woken: Arc<AtomicBool>,
    /// 不可否决的终止信号：主窗口被外部销毁或连接已不可恢复。
    ///
    /// 不能塞进 `RawEvent::Close`：那条路径会经过 `Host::on_close_request`，
    /// 允许应用否决一个已经不可能继续渲染的窗口。由
    /// [`WindowBackend::take_forced_close`] 一次性取走。
    forced_close: bool,
    /// 后端已经不可恢复地终止。
    ///
    /// 与 `forced_close` 分开：后者是交给 runtime 的**一次性通知位**，取走后
    /// 必须清零；终止态本身不能随取走而消失，否则后续属性更新/聚焦会再次
    /// 触碰已销毁的 XID 或断开的连接。
    terminated: bool,
    /// MIT-SHM：有则走共享内存，没有则回退到分块 PutImage
    shm: Option<ShmState>,
    /// 预创建的光标形状（`None` = 服务器没有 cursor 字体，保持默认）
    cursors: Option<Cursors>,
    /// 当前**请求**的光标形状（避免每帧重发请求）
    cursor_now: CursorShape,
    /// 主窗口实际应用成功的形状；资源不可用时为 `None`。
    cursor_applied: Option<CursorShape>,
    /// CPU 光栅器：清屏 + 整树绘制 + 上屏三段都在 [`X11Window::render_tree`] 里。
    soft: SoftBackend,
    /// 可选 EGL/GLES3 场景后端；失败或 `Y901_FORCE_SOFT` 时为 `None`。
    gpu: Option<X11GpuBackend>,
    /// 跨 GPU 后端重建保留的场景身份（实例、图片纹理 id、主题与视口）。
    ///
    /// `TextureId` 由控件树缓存，不能随 EGL/GLES3 资源重建而复位；
    /// 新后端会通过 `request_image_reupload_all()` 按原 id 恢复全部存活图片。
    gpu_scene: Option<GpuScene>,
    /// GPU 有界重试状态与跨后端重建保留的累计统计。
    gpu_runtime: X11GpuRuntimeState,
    /// GPU 初始化/提交失败原因（诊断用；CPU 回退仍然可用）。
    gpu_error: Option<String>,
    /// 上屏用的像素暂存（`Present` 要 `&mut self`，不能同时借用 `soft`）。
    frame: Vec<u8>,
    /// 当前帧的 Inspector overlay；仅桌面调试构建保存，主树渲染之后绘制。
    #[cfg(feature = "desktop-debug")]
    inspector_overlay: Option<y901_runtime::inspector::InspectorOverlay>,
    /// **分阶段统计收集器**（`Y901_RENDER_STATS` 开启且本帧有渲染时才有值）。
    ///
    /// 规则（开关、复用、取走语义、CPU 后端没有的量写 0）都在
    /// `render_stats::Collector` —— 三个软后端共用同一份实现。
    stats: y901_runtime::render_stats::Collector,
    /// 当前是否处于 fullscreen（状态机，避免重复发 EWMH）。
    fullscreen: bool,
    /// **输入法客户端**（IBus 或降级的 `NoIme`）。
    ///
    /// M1 阶段只持有连接（保证上下文不会随 D-Bus 连接销毁），
    /// 按键转发在 M2 接入 `wait_events`。
    ime: Box<dyn crate::ime::ImeClient>,
    /// 是否已经向 IME 声明过焦点（避免每个按键都发 `FocusIn`）。
    ime_focused: bool,
    /// 窗口当前是否处于前台活动状态。
    ///
    /// 与 `ime_focused` 分开：IME 焦点会因原生弹层内部转移、失焦清理等
    /// 原因变化，而生命周期只关心“本 owner 是否离开前台”。
    active: bool,
    /// 最近一次权威 `WM_STATE` 判定是否处于最小化挂起态。
    suspended: bool,
    /// 上一帧归一化后的应用内 IME 焦点 owner。
    ///
    /// IBus 公共协议没有 XID 级 focus object；这里只用于检测 owner 切换并在
    /// 同一 InputContext 上调用 Reset，避免旧控件组合态泄漏到新控件。
    last_ime_owner: Option<PopupFocusOwner>,
    /// 每个原生弹层独立的 InputContext 工厂（`None` = 旧单上下文兼容模式）。
    popup_ime_factory: Option<PopupImeFactory>,
    /// 是否启用按原生层隔离的 IME 路由。
    popup_ime_isolated: bool,
    /// 当前正在接收按键/候选/事件的上下文。
    active_ime_target: ImeTarget,
    /// IME 事件世代；焦点控件或 native owner 变化时推进。
    ime_epoch: ImeEpochState,
    /// 最近一次鼠标事件的位置；`after_frame` 据此向 `UiTree` 查询系统光标。
    ///
    /// 不在消费后清空：控件/布局可能在指针静止时变化，下一帧仍需重新判定光标。
    last_pointer: Option<Pos>,
    /// 主窗口在本次指针手势中是否持有 X11 `GrabPointer`。
    ///
    /// 从主窗口按下后，指针一旦离开客户区（包括进入原生弹层或窗口外），
    /// 普通窗口事件就会断流；主连接必须主动抓取。弹层 owner 接管时先释放
    /// 主抓取，再让对应表面抓取，避免两个连接争同一 active grab。
    main_pointer_grabbed: bool,
    /// 主连接当前按下的鼠标键位图（bit0=左、bit1=中、bit2=右）。
    ///
    /// 只有主连接收到的事件才更新它；弹层事件由树按同一 UiTree 派发，不能
    /// 反过来让主连接误以为自己该抓取全局指针。
    main_pointer_buttons: u8,
    /// 当前可接受的指针来源与 owner 切换代号。
    active_pointer_source: PointerRoutingMode,
    active_pointer_source_epoch: u64,
    /// 主连接旧 owner 队列的事件序列栅栏。
    main_pointer_source_floor: Option<u16>,
    /// 主 grab 失败后的退避与去重日志。
    main_pointer_grab_retry_at: Option<std::time::Instant>,
    main_pointer_grab_failures: u32,
    /// 已要求释放主 grab，但 Ungrab+Sync 尚未确认成功；用于跨帧重试。
    main_pointer_release_pending: bool,
    /// 服务器支持 XInput2 2.2+ 且主窗口已成功选择 TouchBegin/Update/End。
    xinput2_touch_enabled: bool,
    /// 主窗口的多触点生命周期状态机（触控使用非零独立 `PointerId`）。
    xinput2_touch: crate::xinput2::TouchTracker,
    /// 主连接轮询错误的聚合计数（首条/每 8 条日志）。
    main_poll_error_count: u64,
    /// 下一次允许打印主连接轮询错误的时间。
    next_main_poll_log_at: Option<std::time::Instant>,
    /// 平台已确认当前指针手势失去合法宿主（弹层销毁、外部失焦、owner 失效）。
    ///
    /// 在 `after_frame` 帧边界消费：先通知 UiTree 结束半完成手势，再释放所有
    /// 抓取。用单次布尔而不是逐事件清理，保证重复 Destroy/FocusOut 只收口一次。
    pointer_capture_lost_pending: Option<PointerCaptureLossRequest>,
    /// 弹层 owner 切换栅栏累计丢弃的旧指针事件数（只增诊断计数）。
    stale_popup_pointer_events: u64,
    /// `ConfigureNotify` 后需要主动查询一次指针位置，不能继续用旧客户区坐标。
    pointer_refresh_pending: bool,
    /// `ConfigureNotify`/映射状态变化后，帧边界需要复查窗口在根窗口中的位置。
    ///
    /// 客户区原点只能靠 `TranslateCoordinates` 得到（`ConfigureNotify.x/y` 是
    /// 相对父窗口的坐标，WM 重父化后不是屏幕坐标）。同步往返放在帧边界，
    /// 避免拖拽缩放时每个 `ConfigureNotify` 都阻塞事件线程。
    window_pos_check_pending: bool,
    /// `WM_STATE` / `_NET_WM_STATE` 变化后，帧边界需要复查最小化/最大化状态。
    window_state_check_pending: bool,
    /// 最近一次上报给应用的客户区左上角（根窗口坐标，物理像素）。
    reported_window_pos: Option<(i32, i32)>,
    /// 最近一次上报给应用的窗口状态；只在真实转换时入队。
    reported_window_state: WindowState,
    /// 帧边界产生的窗口事件，下一次 `wait_events` 先于平台事件交付。
    pending_window_events: Vec<RawEvent>,
    /// 缩放提交成功后待交付的 `ScaleChanged`；下一次 `wait_events` 排在最前。
    pending_scale_event: Option<f32>,
    /// 窗口状态查询原子；intern 失败时为 `None`，此时不上报状态（不伪造）。
    window_state_atoms: Option<WindowStateAtoms>,
    /// 原生弹层窗口最近一次收到的光标形状（诊断 / 真 X server 测试用）。
    popup_cursor_now: CursorShape,
    /// 原生弹层实际应用成功的形状；资源不可用或尚未应用时为 `None`。
    popup_cursor_applied: Option<CursorShape>,
    /// 上一帧 `UiTree` 请求的原生弹层 id 集合（从底到顶）。
    ///
    /// 用来识别"原生弹层打开/关闭/替换"这一帧：此时 `UiTree` 里可能还留着
    /// 弹层控件上报的 IME 候选点，不能把它当成主树的新坐标提交。
    last_native_popup_ids: Vec<String>,
    /// X11 核心协议不提供"这是自动重复"标志；用按下位图与最近释放时间识别。
    pressed_keys: [bool; 256],
    /// 最近一次**真实** KeyRelease（用于识别 X11 的 release+press 自动重复）。
    last_release: Option<(u8, std::time::Instant)>,
    /// dead key / `Multi_key` 的待完成序列；每个窗口独立。
    compose: ComposeState,
    /// 哪些物理键的 KeyPress 已被 Compose 消费，对应 KeyRelease 必须一并吞掉。
    compose_pressed: [bool; 256],
    /// **XDND（拖放）原子**（`None` = 服务器不肯 intern，拖放整体关闭）。
    xdnd_atoms: Option<XdndAtoms>,
    /// 当前这次拖放的中间状态（`None` = 没有拖放在进行）。
    xdnd_session: Option<crate::xdnd::Session>,
    /// 当前 XDND 会话的目标窗口：主窗口或某个原生弹层 XID。
    ///
    /// 回执里的目标窗口字段必须保持源端最初发送 Enter 的 XID；坐标仍统一
    /// 换算到主窗口客户区，由同一棵 `UiTree` 命中。
    xdnd_target_wid: u32,
    /// 下一个隐藏 requestor 窗口的 XID 偏移（每次 drop 递增轮换）。
    xdnd_next_requestor_offset: u32,
    /// **AT-SPI 无障碍桥**（feature `a11y`）。
    ///
    /// X11 下没有 HWND 这类句柄，AT-SPI 也不绑窗口，所以直接在 `create` 里建，
    /// 没有"必须在显示之前"的时序约束。
    #[cfg(feature = "a11y")]
    a11y: Option<y901_a11y::platform::unix_atspi::UnixAtspi>,
    /// **最近一次推给 AT-SPI 的 id 映射**（feature `a11y`）。
    ///
    /// `NodeId` 是 Y901 节点 id 的稳定哈希（跨帧不变），但"这个 id 还在不在树里"
    /// 只能靠最近一次推送的映射判断；按遍历序号反查会在删行后点到邻居。
    #[cfg(feature = "a11y")]
    a11y_node_ids: y901_a11y::platform::NodeIdMap,
    /// 上一次提交给主窗口 AT-SPI 根的屏幕 bounds（物理像素）。
    ///
    /// 窗口移动或缩放时才重发，避免每帧向 AT-SPI 广播同一矩形。
    #[cfg(feature = "a11y")]
    a11y_root_bounds: Option<y901_a11y::accesskit::Rect>,
    /// 全屏下按 Esc：`translate`（`&self`）置位，`wait_events`（`&mut self`）消费。
    ///
    /// **为何不用进程级 `static`**：`static` 它会让两个窗口共享同一个标志 ——
    /// A 窗口的 Esc 可能被 B 窗口的 `wait_events` 消费掉，A 反而退不出全屏。
    want_exit_fs: std::cell::Cell<bool>,
    /// 运行期缩放变化的**重建配方**（`None` = 不跟随，行为与旧版一致）。
    ///
    /// 为什么存一个闭包而不是"字体 + 主题"字段：重建软后端需要**应用级**信息
    /// （字体文件、字号、主题），那是 `runtime` 的选择，窗口层不该知道。
    /// 闭包由 `runtime` 在创建后注入，窗口只负责"何时重建"。
    rescale: Option<RescaleFactory>,
    /// 当前生效的缩放比（用于判断"是否真的变了"）。
    dpi_scale: f32,
    /// 主题模式；`Some(ThemeMode::System)` 时按 XSettings 轮询系统主题。
    ///
    /// 固定主题或未选择模式时为 `None`，`wait_events` 不会产生任何主题查询。
    theme_mode: Option<y901_ui::theme::ThemeMode>,
    /// 最近一次轮询检测到的系统主题更新，等待运行时取走。
    pending_theme_update: Option<Theme>,
    /// 上次检查 XSettings 主题的时间（与 DPI 轮询分开，互不依赖）。
    last_theme_check: std::time::Instant,
    /// 运行期缩放已替换 SoftBackend，但尚未清理 `UiTree` 的布局缓存。
    ///
    /// `refresh_scale_now` 在 X server 确认前拿不到 `UiTree`，因此只能先记账；
    /// 下一次 `relayout` 必须显式清空缓存，不能只依赖调用方或 cache key。
    layout_cache_invalidation_pending: bool,
    /// 最近一次运行期缩放在 X server 确认阶段失败的原因。
    ///
    /// 失败时本地继续使用旧缩放；下一次轮询会重试，因此这里保留诊断而不停止跟随。
    scale_error: Option<String>,
    /// 系统字体热刷新配方（`None` = 不探测，行为与旧版一致）。
    ///
    /// 仅在 Linux 由 runtime 注入；闭包自行负责签名比较，签名不变时返回
    /// `Ok(None)`，窗口不会重建软后端。
    font_refresh: Option<FontRefreshFactory>,
    /// 最近一次系统字体热刷新失败原因；恢复成功或检测到无变化后清空。
    font_refresh_error: Option<String>,
    /// 上次检查系统字体签名的时间（与 DPI/主题轮询分开，默认 1 次/秒）。
    last_font_check: std::time::Instant,
    /// 应用当前逻辑字体；运行期缩放、弹层与系统字体刷新都从这里读取。
    ///
    /// 只有 `set_font` 成功提交新软后端后才更新，因此失败时后续重建不会
    /// 被半途切到新字体。
    font_config: Rc<RefCell<FontConfig>>,
    /// 运行期切换字体的重建配方（`None` = 仅支持启动时固定字体）。
    font_change: Option<FontChangeFactory>,
    /// 配置请求已发出但连接无法确认结果；此时本地与服务器状态可能分叉。
    ///
    /// 置位后后端会请求强制关闭，绝不再用旧的本地尺寸继续渲染。
    state_uncertain: bool,
    /// 测试注入：只替换本次 ConfigureWindow 的目标 XID，回滚仍使用真实窗口。
    #[cfg(test)]
    scale_configure_wid_override: Option<u32>,
    /// 测试注入：绕过实时 XRandR 查询，验证多输出运行期缩放选择。
    #[cfg(test)]
    output_dpis_override: Option<Vec<crate::randr::OutputDpi>>,
    /// 当前累积窗口属性；运行期更新以增量合并。
    window_attributes: WindowAttributes,
    /// 最近一次属性更新可能只被 X server 部分接受，快照不能当作精确状态。
    ///
    /// 下一次更新会继续基于最近一次请求全量重写 `WM_NORMAL_HINTS`；该标记
    /// 只用于禁止把旧快照当成“已经确认”。成功完成一次属性应用后清除。
    window_attributes_unknown: bool,
    /// 用同一套字体/DPI 配方创建弹层软光栅器（由 runtime 注入）。
    soft_factory: Option<SoftFactory>,
    /// 当前原生弹层表面表，从底到顶。
    popup_surfaces: PopupSurfaceTable,
    /// 最近一次成功应用的原生弹层栈 generation。
    popup_applied_generation: Option<u64>,
    /// 最近一次成功应用的栈顶 id；兼容单表面诊断入口。
    popup_applied_id: Option<String>,
    /// 各表面被外部销毁后的同 generation 一次重建预算。
    ///
    /// 按 `(id, generation)` 记录；成功重建不清除，同一代再次被外部销毁
    /// 才整栈回退，避免无限“销毁→重建”。
    popup_external_retries: Vec<(String, u64)>,
    /// 成功创建原生表面窗口的累计次数（诊断 / 测试用）。
    popup_create_count: u64,
    /// 成功执行 sibling restack 的累计次数（诊断 / 测试用）。
    popup_restack_count: u64,
    /// 主窗口失焦后关闭原生弹层（由 `after_frame` 消费）。
    dismiss_native_popups: bool,
    /// 原生弹层 I/O 失败后，下一帧回退窗口内 Overlay。
    popup_failed: bool,
    /// 焦点 owner 表面已丢失；回退/关闭收口时若 X focus 变成 root/None，
    /// 需要显式还给主窗口，避免键盘永久无宿主。
    popup_focus_restore_pending: bool,
    /// pending 恢复失败后的下一次允许尝试时间，避免每帧同步往返。
    popup_focus_restore_retry_at: Option<std::time::Instant>,
    /// 主窗口客户区原点在根窗口中的坐标缓存（移动后置空，按需重查）。
    owner_origin: Option<(i16, i16)>,
    /// 上次检查桌面设置的时间（节流：1 次/秒足够，桌面改缩放不是逐帧事件）。
    last_dpi_check: std::time::Instant,
    /// 缩放刚变时**要忽略一次的旧尺寸**。
    ///
    /// 为什么需要：改缩放会先 `ConfigureWindow` 到新尺寸，但事件队列里可能还排着
    /// 一个**旧尺寸的 `ConfigureNotify`**（用户拖动/启动时 WM 发的）。若照它重排，
    /// 就会把刚按新缩放建好的缓冲 resize 回旧尺寸 —— 字号是新的、缓冲是旧的，画面错位。
    /// 这里记住旧尺寸并吞掉一次匹配的 `ConfigureNotify`（代价是"用户恰好把窗口拖回
    /// 这个尺寸"的一次事件被忽略，无害：下一次 Expose/Configure 会补上）。
    stale_configure: std::cell::Cell<Option<(u16, u16)>>,
    /// 下一次给 MIT-SHM 段用的资源 ID 偏移（基数 | 这个值）。
    ///
    /// 为什么不能一直复用 `0x10`：重建段时必须给**新的** XID（旧的可能还被服务端附着，
    /// 复用同一个 XID 会让服务端回 BadIDChoice）。安全区间是 `0x10..0x18`：
    /// `0x01` 是窗口、`0x02` 是 GC、`0x20` 是光标字体，互不冲突；8 个槽位循环使用，
    /// 而运行期改缩放是低频操作。
    shm_slot: u32,
}

impl Drop for X11Window {
    fn drop(&mut self) {
        // EGL surface 持有本窗口的 XID；必须先于协议连接关闭释放，
        // 否则 X server 已销毁窗口，Xlib/EGL 清理时可能触发 BadWindow。
        self.gpu.take();
    }
}

/// MIT-SHM 段可用的 XID 偏移区间（见 [`X11Window::shm_slot`]）。
const SHM_SLOT_FIRST: u32 = 0x10;
const SHM_SLOT_COUNT: u32 = 8;

/// XDND 用到的全部原子（启动时 intern 一次）。
///
/// 为什么一次全 intern：拖放事件在**热路径**上（每次拖入/移动都会来），
/// 事件处理里再 intern 会引入同步往返，把拖放做成卡顿源。
#[derive(Clone, Copy, Debug)]
struct XdndAtoms {
    /// 属性名：声明本窗口接受拖放（值 = 协议版本）。
    aware: u32,
    /// `XdndEnter`
    enter: u32,
    /// `XdndPosition`
    position: u32,
    /// `XdndStatus`
    status: u32,
    /// `XdndDrop`
    drop: u32,
    /// `XdndLeave`
    leave: u32,
    /// `XdndFinished`
    finished: u32,
    /// `XdndSelection`
    selection: u32,
    /// `XdndTypeList`
    type_list: u32,
    /// `text/uri-list`
    uri_list: u32,
    /// `XdndActionCopy`
    action_copy: u32,
    /// 我们读数据用的**自有属性名**（`Y901_XDND_DATA`），避免和别家撞车。
    data_prop: u32,
}

impl XdndAtoms {
    /// 逐个 intern；任何一个失败就整体放弃（返回 `None`）。
    ///
    /// 为什么"全有或全无"：半套原子里，事件类型比对会漏掉一些消息，
    /// 于是 `XdndEnter` 会被当成未知 `ClientMessage` 误判成关窗。
    fn intern(conn: &mut Connection) -> Option<Self> {
        use crate::xdnd::atom_name as n;
        Some(Self {
            aware: intern(conn, n::AWARE).ok()?,
            enter: intern(conn, n::ENTER).ok()?,
            position: intern(conn, n::POSITION).ok()?,
            status: intern(conn, n::STATUS).ok()?,
            drop: intern(conn, n::DROP).ok()?,
            leave: intern(conn, n::LEAVE).ok()?,
            finished: intern(conn, n::FINISHED).ok()?,
            selection: intern(conn, n::SELECTION).ok()?,
            type_list: intern(conn, n::TYPE_LIST).ok()?,
            uri_list: intern(conn, n::URI_LIST).ok()?,
            action_copy: intern(conn, n::ACTION_COPY).ok()?,
            data_prop: intern(conn, b"Y901_XDND_DATA").ok()?,
        })
    }

    /// 这个 `message_type` 是不是 XDND 消息（用来把拖放事件和 `WM_DELETE_WINDOW` 分开）。
    fn is_xdnd(self, message_type: u32) -> bool {
        [
            self.enter,
            self.position,
            self.status,
            self.drop,
            self.leave,
            self.finished,
        ]
        .contains(&message_type)
            && message_type != 0
    }
}

/// `handle_xdnd` 的处理结果。
enum XdndStep {
    /// 不是 XDND 事件：交回原来的 `map_event` 路径。
    NotMine,
    /// 是 XDND 事件且已经处理完毕（可能要发回执），不必再走 `map_event`。
    Consumed,
    /// 处理完并产生了一个框架事件（`FileDrop`）。
    Emit(RawEvent),
}

/// 解析 `ClientMessage` 的 XDND 目标窗口。
///
/// 只有当前主窗口或**仍存活**的原生弹层可以成为目标；已销毁弹层的迟到消息
/// 必须 fail closed，不能用主窗口身份替它回执或产生 drop。
fn resolve_xdnd_client_target(
    event_window: u32,
    format: u8,
    main_wid: u32,
    is_live_popup: impl FnOnce(u32) -> bool,
) -> Option<u32> {
    if format != 32 {
        return None;
    }
    if event_window == main_wid {
        Some(main_wid)
    } else {
        is_live_popup(event_window).then_some(event_window)
    }
}

/// 把 XDND Position 的根坐标换算结果放入主树坐标空间。
///
/// 主窗口目标沿用历史边界夹取；原生弹层可位于主窗口矩形之外，因此必须保留
/// 负坐标和越界坐标，否则弹层边缘会命中到错误控件。
fn xdnd_drop_position_for_target(
    target_wid: u32,
    main_wid: u32,
    main_size: (u16, u16),
    translated_x: i16,
    translated_y: i16,
) -> (f32, f32) {
    if target_wid == main_wid {
        (
            (translated_x as f32).clamp(0.0, (main_size.0.saturating_sub(1)) as f32),
            (translated_y as f32).clamp(0.0, (main_size.1.saturating_sub(1)) as f32),
        )
    } else {
        (translated_x as f32, translated_y as f32)
    }
}

/// X11 窗口可用的系统光标形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    /// 箭头（XC_left_ptr = 68）
    Default,
    /// I 型（XC_xterm = 152）—— 文本输入区
    Text,
    /// 手型（XC_hand2 = 60）—— 可点击元素
    Pointer,
    /// 左右拖拽（XC_sb_h_double_arrow = 108）—— 竖向分割条
    ResizeHorizontal,
    /// 上下拖拽（XC_sb_v_double_arrow = 116）—— 横向分割条
    ResizeVertical,
    /// 抓取/拖动（XC_fleur = 52）
    Grab,
}

/// 预先创建好的光标资源。
struct Cursors {
    /// cursor 字体 ID。
    ///
    /// 为什么暂不 CloseFont：字体在**连接关闭时由服务端自动回收**，
    /// 而光标在窗口关闭前一直要用它（提前关会让光标变成 X 默认）。
    /// 保留字段供将来"字体切换"时复用。
    // 诊断 API：字体 id 由 `XSetFont` 设置后保留，供 `TextItem` 排字使用
    #[allow(dead_code)]
    font: u32,
    /// 光标 ID，顺序与 [`CursorShape`] 的声明顺序一致。
    ids: [u32; 6],
}

/// 共享内存上屏所需的全部状态。
struct ShmState {
    /// 扩展主 opcode（服务器分配）
    major: u8,
    /// 客户端自己分配的 shmseg ID
    seg_id: u32,
    /// 内存段（Drop 时自动 shmdt + shmctl）
    seg: crate::shm::ShmSegment,
    /// 段对应的像素尺寸（不匹配时需要重建）
    w: u16,
    h: u16,
}

/// [`X11Window::create`] 的参数。
///
/// **为何用结构体而非位置参数**：加字段时所有调用点都会**编译失败**，
/// 不会漏改。之前用 6 个位置参数时，加 `fullscreen` 就漏改了
/// `tests/real_window.rs` 的一个调用点（而它在 `#[cfg(unix)]` 下，
/// Windows 编译机看不到）。
///
/// 生命周期：`display` 与 `title` 是借用的字符串，其余均为值（`soft` 为所有权）。
pub struct CreateArgs<'a> {
    /// 上屏用的 X display（如 `":99"`；空字符串 = 读 `DISPLAY`）。
    pub display: &'a str,
    /// 窗口宽度（像素）。
    pub width: u16,
    /// 窗口高度（像素）。
    pub height: u16,
    /// 窗口标题。
    pub title: &'a str,
    /// 光栅器（由调用方构造；字体/主题是应用级选择）。
    pub soft: SoftBackend,
    /// 是否以 borderless fullscreen 创建。
    pub fullscreen: bool,
}

/// "按新缩放重建软后端"的配方：输入缩放比，输出按新物理尺寸建好的光栅器。
///
/// 抽成别名有两个原因：字段可读（否则一长串 `Box<dyn FnMut(...)>`），
/// 且 clippy 的 `type_complexity` 阈值不再被这一个字段顶穿。
pub type RescaleFactory = Box<dyn FnMut(f32) -> Result<SoftBackend, String>>;

/// 按 `(像素宽, 像素高, DPI 缩放)` 创建软光栅器的配方。
///
/// 主窗口与原生弹层共用同一套字体、字号与主题；由 runtime 注入，窗口层不替
/// 应用决定字体。返回 `Err` 时原生弹层回退窗口内 Overlay，不影响主窗口。
pub type SoftFactory = Box<dyn FnMut(u32, u32, f32) -> Result<SoftBackend, String>>;

/// "系统字体变化后重建软后端"的配方：输入当前物理宽高、缩放与主题。
///
/// 返回 `Ok(None)` 表示字体环境未变化（窗口不重建）；`Ok(Some(soft))` 必须
/// 保持尺寸/缩放/主题与请求一致，窗口才原子替换；`Err` 时窗口保留旧后端，
/// 下一轮节流轮询继续重试。
pub(crate) type FontRefreshFactory =
    Box<dyn FnMut(u32, u32, f32, Theme) -> Result<Option<SoftBackend>, String>>;

/// 运行期切换字体时重建软后端的配方：输入物理尺寸、缩放、当前主题与**逻辑字体**。
///
/// 返回的新软后端必须保持尺寸、缩放与主题一致，窗口才会原子替换并提交
/// `font_config`；任何失败都保留旧字体、旧软后端与后续重建配方。
pub(crate) type FontChangeFactory =
    Box<dyn FnMut(u32, u32, f32, Theme, &y901_runtime::FontConfig) -> Result<SoftBackend, String>>;

/// 为每个原生弹层创建独立 IME 上下文的工厂。
///
/// runtime 安装后会为每个活动表面创建一份独立 InputContext；工厂返回
/// `Err` 只禁用该层 IME，不把该层的按键/文本回退到主窗口上下文。
/// 未安装工厂时保留 M1 的单上下文兼容行为（仅用于旧调用方）。
pub type PopupImeFactory = Box<dyn FnMut() -> Result<Box<dyn ImeClient>, String>>;

/// 选择 X11 的 DPI 缩放（物理 / 逻辑）。
///
/// **限制**：X11 setup 提供的是 screen-wide 像素与毫米尺寸；真正的每显示器几何/DPI
/// 需要 XRandR（见 [`crate::randr`]）。当前只解析第一块屏（screen 0）。桌面缩放可以从三处读：
/// **XSettings**（`Xft/DPI`、`Gdk/WindowScalingFactor`，活的设置服务）、
/// 根窗口 Xresource `Xft.dpi`（会话启动时的静态快照）与 XRandR 输出的物理 DPI。
/// 都没有时退回整屏毫米估算。无任何配置时坏/缺失 EDID 尺寸仍可能导致偏差，
/// 因此真实桌面可用显式环境变量覆盖。
///
/// 优先级（高 → 低）：
/// 1. `Y901_X11_SCALE`：直接指定缩放（如 `1.5`），clamp 到 `1.0..=4.0`；
/// 2. `Y901_DPI`：指定物理 DPI（如 `144`），换算 `dpi / 96` 后吸附档位；
/// 3. XSettings：`max(Xft/DPI ÷ 96, Gdk/WindowScalingFactor)`（见
///    [`XSettingsValues::scale`]），**不吸附**；
/// 4. Xresource `Xft.dpi`（由 [`read_xft_dpi`] 读取），**不吸附**；仅接受 `72..=384`；
/// 5. **单一** XRandR 活动输出的物理 DPI（见
///    [`dpi_scale_with_xsettings_and_outputs`]；多输出时跳过，避免猜错屏）；
/// 6. `info` 的毫米尺寸估算（**吸附到 1.0 / ≥1.25 的 0.25 档位**）；
/// 7. 兜底 `1.0`。
///
/// 为什么 XSettings 排在 `Xft.dpi` 前面：XSettings 由设置管理器实时维护
/// （GNOME/KDE 改缩放会立即更新），而 `RESOURCE_MANAGER` 是 `xrdb` 在会话启动时
/// 载入的副本，改了缩放常常还是旧值。
///
/// 为什么毫米估算要吸附、而上面两处不吸附：
/// - Xvfb / 部分驱动报的 mm 只是近似（实测 1280×800 报 325mm ≈ 100 DPI），
///   连续值会得到 1.04 这种"半吊子缩放"，把像素哈希与既有截图全部扰动；
/// - 桌面惯例（GNOME/KDE 的缩放档位）就是 1.0 / 1.25 / 1.5 / 2.0；
/// - XSettings / `Xft.dpi` 已经是用户明确写下的缩放意图，再吸附会改写它。
///
/// **运行期变化**：桌面改缩放后，窗口会在下一秒的 `wait_events` 里发现
/// （见 [`X11Window::refresh_scale_now`]）并重建光栅器 + 调整客户区；不注入
/// 重建配方时窗口不查设置，行为与旧版一致。
///
/// 注意：这是**平台层的策略**，`UiTree` 只消费 `metrics.scale()`，不关心 DPI 从哪来。
pub fn dpi_scale(info: &crate::conn::ServerInfo, xft_dpi: Option<f32>) -> f32 {
    dpi_scale_with_xsettings(info, None, xft_dpi)
}

/// 同 [`dpi_scale`]，但把 XSettings（桌面设置服务）也纳入优先级。
///
/// 完整优先级（高 → 低）：环境变量 → **XSettings** → `Xft.dpi` → 屏幕毫米估算 → 1.0。
/// XSettings 与 `Xft.dpi` 都**不吸附** 0.25 档：它们是"用户/桌面写下的意图"。
/// 为什么 XSettings 排在 `Xft.dpi` 前面：XSettings 是活的设置服务（GNOME/KDE 改缩放
/// 会更新它），而 `RESOURCE_MANAGER` 是会话启动时 `xrdb` 载入的静态副本，常常过期。
pub fn dpi_scale_with_xsettings(
    info: &crate::conn::ServerInfo,
    xsettings: Option<XSettingsValues>,
    xft_dpi: Option<f32>,
) -> f32 {
    dpi_scale_with_xsettings_and_outputs(info, xsettings, xft_dpi, None)
}

/// 同 [`dpi_scale_with_xsettings`]，但把 XRandR 的输出物理 DPI 纳入**毫米估算之前**。
///
/// ## 为什么无窗口位置时只对"单个活动输出"生效
///
/// X11 没有"每窗口 DPI"的概念；全局缩放只能在建窗前确定一次，而此时还不知道窗口
/// 会落在哪块屏。多显示器 DPI 不同时，任一全局选择都会让另一块屏的字号偏。
/// 因此本函数只在 **恰好一个** XRandR 输出可用时用它（此时它等价于更精确的屏幕毫米
/// 估算），多输出时**保持原来的整屏毫米估算**。运行期已经知道主窗口根坐标时改走
/// `dpi_scale_with_output_origin`，按包含窗口原点的输出选择 DPI。
///
/// 优先级（高 → 低）：环境变量 → XSettings → `Xft.dpi` → **单一 XRandR 输出物理 DPI**
/// → 屏幕毫米估算 → 1.0。前三级不吸附；后两级吸附到 1.0 / ≥1.25 的 0.25 档位。
pub fn dpi_scale_with_xsettings_and_outputs(
    info: &crate::conn::ServerInfo,
    xsettings: Option<XSettingsValues>,
    xft_dpi: Option<f32>,
    outputs: Option<&[crate::randr::OutputDpi]>,
) -> f32 {
    dpi_scale_with_output_origin(info, xsettings, xft_dpi, outputs, None)
}

/// 运行期已知窗口根坐标时的缩放选择。
///
/// 单输出仍直接使用该输出；多输出时用 [`crate::randr::dpi_at`] 选择包含窗口
/// 客户区左上角的输出。窗口原点不会因本函数随后发起的 `ConfigureWindow` 尺寸调整
/// 而改变，因此不会在显示器边界附近因“放大后中心跨屏”产生缩放振荡。
fn dpi_scale_with_output_origin(
    info: &crate::conn::ServerInfo,
    xsettings: Option<XSettingsValues>,
    xft_dpi: Option<f32>,
    outputs: Option<&[crate::randr::OutputDpi]>,
    window_origin: Option<(i16, i16)>,
) -> f32 {
    if let Ok(raw) = std::env::var("Y901_X11_SCALE") {
        if let Ok(v) = raw.trim().parse::<f32>() {
            if v.is_finite() && v > 0.0 {
                return v.clamp(1.0, 4.0);
            }
        }
    }
    if let Ok(raw) = std::env::var("Y901_DPI") {
        if let Ok(v) = raw.trim().parse::<f32>() {
            if v.is_finite() && v > 0.0 {
                return snap_scale(v / 96.0);
            }
        }
    }
    if let Some(scale) = xsettings.and_then(|x| x.scale()) {
        return scale;
    }
    if let Some(dpi) = xft_dpi.filter(|dpi| dpi.is_finite() && (72.0..=384.0).contains(dpi)) {
        return (dpi / 96.0).clamp(1.0, 4.0);
    }
    if let Some(scale) = randr_output_scale(outputs, window_origin) {
        return scale;
    }
    if info.width_mm == 0 {
        return 1.0;
    }
    let dpi = info.width as f32 * 25.4 / info.width_mm as f32;
    snap_scale(dpi / 96.0)
}

/// 单个输出直接采用；多输出且已知窗口原点时选择覆盖该原点的输出。
fn randr_output_scale(
    outputs: Option<&[crate::randr::OutputDpi]>,
    window_origin: Option<(i16, i16)>,
) -> Option<f32> {
    let outputs = outputs?;
    let dpi_x = match window_origin {
        Some((x, y)) => crate::randr::dpi_at(outputs, x as i32, y as i32)?.0,
        None => match outputs {
            [output] => output.dpi_x,
            _ => return None,
        },
    };
    (dpi_x.is_finite() && dpi_x > 0.0).then(|| snap_scale(dpi_x / 96.0))
}

/// 从根窗口 `RESOURCE_MANAGER` 属性中读取 Xresources 的最后一个 `Xft.dpi` 数值。
pub fn xft_dpi_from_resource_manager(data: &[u8]) -> Option<f32> {
    let text = std::str::from_utf8(data).ok()?;
    text.lines().filter_map(parse_xft_dpi_line).next_back()
}

fn parse_xft_dpi_line(line: &str) -> Option<f32> {
    let (key, value) = line.split_once(':')?;
    if key.trim() != "Xft.dpi" {
        return None;
    }
    let value = value.trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let dpi = value.parse::<f32>().ok()?;
    (dpi.is_finite() && (72.0..=384.0).contains(&dpi)).then_some(dpi)
}

/// 查询可选的根窗口 `Xft.dpi`。属性缺失、类型不符或协议错误均回退到毫米估算。
pub fn read_xft_dpi(conn: &mut crate::conn::Connection, root: u32) -> Option<f32> {
    const STRING: u32 = 31; // X11 core atom STRING
    conn.send(&crate::encode_intern_atom(b"RESOURCE_MANAGER", false))
        .ok()?;
    conn.flush().ok()?;
    let property = conn.read_reply_u32().ok()?;
    // 用 **get_property_all**：`RESOURCE_MANAGER` 的大小由桌面环境决定，
    // 4096 单位（16 KiB）在某些机器上会截断，旧实现会**静默**返回半截给解析器。
    let (format, data) = conn
        .get_property_all(root, property, STRING, false, 1 << 20)
        .ok()?;
    (format == 8)
        .then(|| xft_dpi_from_resource_manager(&data))
        .flatten()
}

/// XSettings 里与缩放/交互偏好相关的原始值（整数语义由 [`parse_xsettings`] 负责换算）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XSettingsValues {
    /// `Xft/DPI`，单位是 **DPI**（协议里存的是 `dpi × 1024`，这里已除回）。
    pub xft_dpi: Option<f32>,
    /// `Gdk/WindowScalingFactor`（GNOME 的整数缩放档：1 / 2 / 3）。
    pub scaling_factor: Option<f32>,
    /// `Net/DoubleClickTime`（毫秒；0 或异常值视为未配置）。
    pub double_click_time_ms: Option<u32>,
    /// `Gtk/ThemeName` / `Net/ThemeName` 是否表示深色主题。
    ///
    /// XSettings 没有标准的布尔“深色模式”键，桌面通常通过主题名表达
    /// （`Adwaita:dark`、`Adwaita-dark`、`BreezeDark` 等）。这里在解析时
    /// 就归一成布尔值，避免把主题名字符串带进长期状态。
    pub theme_dark: Option<bool>,
    /// 主题名是否表示高对比主题（`HighContrast` / `High-Contrast`）。
    pub theme_high_contrast: Option<bool>,
}

impl XSettingsValues {
    /// 折算成缩放比（`max(Xft/DPI ÷ 96, Gdk/WindowScalingFactor)`，clamp 到 `1.0..=4.0`）。
    ///
    /// 为什么取 **max** 而不是"DPI 优先"：GNOME 在 200% 时同时给
    /// `Gdk/WindowScalingFactor = 2` 与 `Xft/DPI = 192`，两者一致；
    /// 但有些桌面只更新其中一个（例如 KDE 只改 DPI），取 max 才不会把用户
    /// 明确要的 2 倍缩放读成 1 倍。两个值都无效时返回 `None`（交给下一级来源）。
    pub fn scale(&self) -> Option<f32> {
        let by_dpi = self
            .xft_dpi
            .filter(|d| d.is_finite() && (72.0..=384.0).contains(d))
            .map(|d| d / 96.0);
        let by_factor = self
            .scaling_factor
            .filter(|s| s.is_finite() && (1.0..=4.0).contains(s));
        match (by_dpi, by_factor) {
            (Some(a), Some(b)) => Some(a.max(b)).map(|s| s.clamp(1.0, 4.0)),
            (Some(a), None) => Some(a.clamp(1.0, 4.0)),
            (None, Some(b)) => Some(b.clamp(1.0, 4.0)),
            (None, None) => None,
        }
    }

    /// 双击判定间隔；`0` 与异常大值回退为 `None`。
    pub fn double_click_window(&self) -> Option<Duration> {
        self.double_click_time_ms
            .filter(|ms| (1..=10_000).contains(ms))
            .map(|ms| Duration::from_millis(ms as u64))
    }

    /// 把 XSettings 主题名折算成系统主题；没有主题键时返回 `None`。
    pub fn system_theme(&self) -> Option<y901_ui::theme::SystemTheme> {
        if self.theme_dark.is_none() && self.theme_high_contrast.is_none() {
            return None;
        }
        Some(y901_ui::theme::SystemTheme {
            dark: self.theme_dark.unwrap_or(false),
            high_contrast: self.theme_high_contrast.unwrap_or(false),
        })
    }
}

/// 解析 XSettings 的 `_XSETTINGS_SETTINGS` 二进制块（freedesktop 规范）。
///
/// 布局（**小端序**，即首字节 `byte_order == 0`）：
/// ```text
/// 0     : byte-order (0 = LSB)
/// 1..3  : unused
/// 4-7   : SERIAL
/// 8-11  : N_SETTINGS
/// 12..  : N 个条目，每个：
///           u8  type (0=Integer, 1=String, 2=Color)
///           u8  unused
///           u16 name_len
///           name[name_len] (补齐到 4)
///           u32 last_change_serial
///           value: Integer → u32；String → u32 len + bytes(pad4)；Color → 4×u16
/// ```
///
/// 返回 `None` 表示"整块不可解析"（字节序不对 / 截断 / 头部不完整）。
/// 单个条目的类型不认识时**跳过该条目**而不是整块失败 —— 桌面可能加新键，
/// 我们只消费缩放与双击时间相关的已知键。
pub fn parse_xsettings(data: &[u8]) -> Option<XSettingsValues> {
    if data.len() < 12 {
        return None;
    }
    // 大端序客户端在本地路线不会出现（x86_64/aarch64 均小端），直接不认。
    if data[0] != 0 {
        return None;
    }
    let rd_u32 = |off: usize| -> Option<u32> {
        data.get(off..off + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let n = rd_u32(8)? as usize;
    let mut out = XSettingsValues {
        xft_dpi: None,
        scaling_factor: None,
        double_click_time_ms: None,
        theme_dark: None,
        theme_high_contrast: None,
    };
    let mut off = 12usize;
    for _ in 0..n {
        let kind = *data.get(off)?;
        let name_len = u16::from_le_bytes([*data.get(off + 2)?, *data.get(off + 3)?]) as usize;
        off += 4;
        let name = data.get(off..off + name_len)?;
        off += pad4_len(name_len);
        off += 4; // last_change_serial
        let value_start = off;
        // 先推进 `off`，再解析值：任何类型都必须正确吃掉自己的字节，
        // 否则后面所有条目都会错位（这比"读错一个键"更危险）。
        match kind {
            0 => off += 4,
            1 => {
                let len = rd_u32(off)? as usize;
                off += 4 + pad4_len(len);
            }
            2 => off += 8,
            // 未知类型：块长度未知，无法安全跳过 → 整个块作废。
            _ => return None,
        }
        if off > data.len() {
            return None;
        }
        match name {
            b"Xft/DPI" if kind == 0 => {
                let raw = rd_u32(value_start)?;
                if raw > 0 {
                    out.xft_dpi = Some(raw as f32 / 1024.0);
                }
            }
            b"Gdk/WindowScalingFactor" if kind == 0 => {
                out.scaling_factor = Some(rd_u32(value_start)? as f32);
            }
            b"Net/DoubleClickTime" if kind == 0 => {
                out.double_click_time_ms = Some(rd_u32(value_start)?);
            }
            b"Gtk/ThemeName" | b"Net/ThemeName" if kind == 1 => {
                let len = rd_u32(value_start)? as usize;
                let start = value_start + 4;
                if let Some(bytes) = data.get(start..start + len) {
                    if let Ok(value_name) = std::str::from_utf8(bytes) {
                        let normalized = value_name.to_ascii_lowercase();
                        let dark = normalized.contains("dark");
                        let high_contrast = normalized.contains("highcontrast")
                            || normalized.contains("high-contrast");
                        // `Gtk/ThemeName` 是 GTK 应用的主设置；同一块里若同时
                        // 出现 `Net/ThemeName`，优先保留 Gtk 键的解释。
                        let prefer_gtk = name == b"Gtk/ThemeName";
                        if prefer_gtk || out.theme_dark.is_none() {
                            out.theme_dark = Some(dark);
                            out.theme_high_contrast = Some(high_contrast);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// 向上取整到 4 的倍数（X11 的对齐单位）。
fn pad4_len(n: usize) -> usize {
    n.div_ceil(4) * 4
}

// ICCCM `XSizeHints.flags`。
const X_HINT_US_POSITION: u32 = 1 << 0;
const X_HINT_PPOSITION: u32 = 1 << 2;
const X_HINT_PMIN_SIZE: u32 = 1 << 4;
const X_HINT_PMAX_SIZE: u32 = 1 << 5;

/// `_NET_MOVERESIZE_WINDOW` 的 x/y 标志与 source indication。
const NET_MOVERESIZE_STATIC_GRAVITY: u32 = 10;
const NET_MOVERESIZE_X: u32 = 1 << 8;
const NET_MOVERESIZE_Y: u32 = 1 << 9;
const NET_MOVERESIZE_WIDTH: u32 = 1 << 10;
const NET_MOVERESIZE_HEIGHT: u32 = 1 << 11;
const NET_MOVERESIZE_SOURCE_APPLICATION: u32 = 1 << 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PositionTransport {
    NetMoveResizeWindow,
    ConfigureWindow,
}

fn select_position_transport(net_wm_supported: bool) -> PositionTransport {
    if net_wm_supported {
        PositionTransport::NetMoveResizeWindow
    } else {
        PositionTransport::ConfigureWindow
    }
}

/// 编码 `_NET_MOVERESIZE_WINDOW` 的 data[5]。
///
/// EWMH 允许把位置和尺寸放在同一条 ClientMessage 中；有 WM 时不要再额外发
/// 一条 ConfigureWindow，否则 move 与 resize 会被 WM/服务器分别调度，属性
/// 更新在观察者看来就不是一个几何动作。无 WM 的回退仍由调用方合并成一条
/// ConfigureWindow。
fn net_moveresize_data(position: Option<(i16, i16)>, size: Option<(u32, u32)>) -> [u32; 5] {
    let mut flags = NET_MOVERESIZE_STATIC_GRAVITY | NET_MOVERESIZE_SOURCE_APPLICATION;
    let (mut x, mut y, mut width, mut height) = (0u32, 0u32, 0u32, 0u32);
    if let Some((position_x, position_y)) = position {
        flags |= NET_MOVERESIZE_X | NET_MOVERESIZE_Y;
        x = position_x as i32 as u32;
        y = position_y as i32 as u32;
    }
    if let Some((size_width, size_height)) = size {
        flags |= NET_MOVERESIZE_WIDTH | NET_MOVERESIZE_HEIGHT;
        width = size_width;
        height = size_height;
    }
    [flags, x, y, width, height]
}

fn supported_atom(data: &[u8], atom: u32) -> bool {
    data.chunks_exact(4)
        .any(|entry| u32::from_le_bytes(entry.try_into().expect("4-byte chunk")) == atom)
}

fn x11_dip_coord(value: i32, scale: f32) -> Result<i32, String> {
    let physical = (value as f64 * scale as f64).round();
    if !physical.is_finite() || physical < i32::MIN as f64 || physical > i32::MAX as f64 {
        return Err(format!(
            "窗口坐标 {value} DIP 在 scale={scale} 下超出 X11 像素范围"
        ));
    }
    Ok(physical as i32)
}

fn x11_position_i16(
    position: y901_runtime::WindowPosition,
    scale: f32,
) -> Result<(i16, i16), String> {
    let x = x11_dip_coord(position.x(), scale)?;
    let y = x11_dip_coord(position.y(), scale)?;
    Ok((
        i16::try_from(x).map_err(|_| format!("窗口 x={x} 超出 X11 i16 坐标范围"))?,
        i16::try_from(y).map_err(|_| format!("窗口 y={y} 超出 X11 i16 坐标范围"))?,
    ))
}

/// DIP 客户区尺寸 → X11 CARD16 物理尺寸；溢出直接报错，绝不静默 clamp。
pub(crate) fn x11_dip_size(size: WindowSize, scale: f32) -> Result<(u16, u16), String> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(format!(
            "窗口尺寸 {}x{} DIP 的缩放比 {scale} 非法（必须是有限正数）",
            size.width(),
            size.height()
        ));
    }
    let width = (size.width() as f64 * scale as f64).round();
    let height = (size.height() as f64 * scale as f64).round();
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err(format!(
            "窗口尺寸 {}x{} DIP 在 scale={scale} 下换算出的物理尺寸非法",
            size.width(),
            size.height()
        ));
    }
    if width > u16::MAX as f64 || height > u16::MAX as f64 {
        return Err(format!(
            "窗口尺寸 {}x{} DIP 在 scale={scale} 下换算为 {width:.0}x{height:.0} 像素，\
             超过 X11 窗口尺寸上限 {}x{}（u16::MAX）；请减小 DIP 尺寸或缩放比",
            size.width(),
            size.height(),
            u16::MAX,
            u16::MAX
        ));
    }
    Ok((width as u16, height as u16))
}

fn constrained_client_size(
    attributes: WindowAttributes,
    current_w: u32,
    current_h: u32,
    scale: f32,
) -> Result<(u16, u16), String> {
    let min = attributes
        .min_size()
        .map(|size| x11_dip_size(size, scale))
        .transpose()?;
    let max = attributes
        .max_size()
        .map(|size| x11_dip_size(size, scale))
        .transpose()?;
    let mut width = if current_w == 0 {
        1
    } else {
        u16::try_from(current_w).map_err(|_| {
            format!(
                "当前窗口宽度 {current_w} 像素超过 X11 窗口尺寸上限 {}（u16::MAX）",
                u16::MAX
            )
        })?
    };
    let mut height = if current_h == 0 {
        1
    } else {
        u16::try_from(current_h).map_err(|_| {
            format!(
                "当前窗口高度 {current_h} 像素超过 X11 窗口尺寸上限 {}（u16::MAX）",
                u16::MAX
            )
        })?
    };
    if let Some((min_w, min_h)) = min {
        width = width.max(min_w);
        height = height.max(min_h);
    }
    if let Some((max_w, max_h)) = max {
        width = width.min(max_w);
        height = height.min(max_h);
    }
    Ok((width, height))
}

fn scaled_physical_size(current: (u16, u16), ratio: f32) -> Result<(u16, u16), String> {
    if !ratio.is_finite() || ratio <= 0.0 {
        return Err(format!("缩放后尺寸的缩放比 {ratio} 非法（必须是有限正数）"));
    }
    let width = (current.0 as f64 * ratio as f64).round();
    let height = (current.1 as f64 * ratio as f64).round();
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err(format!(
            "缩放后的窗口物理尺寸非法：{}x{} × {ratio}",
            current.0, current.1
        ));
    }
    if width > u16::MAX as f64 || height > u16::MAX as f64 {
        return Err(format!(
            "缩放后的窗口物理尺寸 {width:.0}x{height:.0} 超过 X11 上限 {}x{}（u16::MAX）",
            u16::MAX,
            u16::MAX
        ));
    }
    Ok((width as u16, height as u16))
}

/// 只把本事务发出的 ConfigureWindow/ChangeProperty 错误归因给缩放提交。
///
/// `sync()` 返回的是“本轮 GetInputFocus 回复之前的所有错误”，其中可能包含
/// 更早请求的异步错误；这些旧错误必须走普通轮询错误路径，不能回滚缩放。
fn partition_scale_sync_errors(
    errors: Vec<crate::conn::X11Error>,
    floor_sequence: u16,
) -> (Vec<crate::conn::X11Error>, Vec<crate::conn::X11Error>) {
    errors.into_iter().partition(|error| {
        crate::decode::sequence_at_or_after(error.sequence, floor_sequence)
            && matches!(
                error.major_opcode,
                crate::opcode::CONFIGURE_WINDOW | crate::opcode::CHANGE_PROPERTY
            )
    })
}

fn net_wm_supports(conn: &mut Connection, root: u32, atom: u32) -> bool {
    let Ok(supported) = intern(conn, b"_NET_SUPPORTED") else {
        return false;
    };
    match conn.get_property_all(root, supported, 0, false, 1 << 20) {
        Ok((32, data)) => supported_atom(&data, atom),
        _ => false,
    }
}

/// 构造 ICCCM `WM_NORMAL_HINTS` / `WM_SIZE_HINTS` 的 18×CARD32 负载。
fn x11_size_hints_payload(
    attributes: WindowAttributes,
    current_w: u32,
    current_h: u32,
    scale: f32,
) -> Result<Vec<u8>, String> {
    if current_w > u16::MAX as u32 || current_h > u16::MAX as u32 {
        return Err(format!(
            "窗口当前尺寸 {current_w}x{current_h} 像素超过 X11 窗口尺寸上限 {}（u16::MAX）",
            u16::MAX
        ));
    }
    let mut flags = 0u32;
    let mut x = 0i32;
    let mut y = 0i32;
    let mut min = (0u16, 0u16);
    let mut max = (0u16, 0u16);

    if let Some(position) = attributes.position() {
        flags |= X_HINT_US_POSITION | X_HINT_PPOSITION;
        x = x11_dip_coord(position.x(), scale)?;
        y = x11_dip_coord(position.y(), scale)?;
    }

    if attributes.resizable() == Some(false) {
        // ICCCM 没有独立的 resizable 标志；固定当前客户区即可阻止用户缩放。
        min = (current_w.max(1) as u16, current_h.max(1) as u16);
        max = min;
        flags |= X_HINT_PMIN_SIZE | X_HINT_PMAX_SIZE;
    } else {
        if let Some(size) = attributes.min_size() {
            min = x11_dip_size(size, scale)?;
            flags |= X_HINT_PMIN_SIZE;
        }
        if let Some(size) = attributes.max_size() {
            max = x11_dip_size(size, scale)?;
            flags |= X_HINT_PMAX_SIZE;
        }
    }

    let fields = [
        flags as i32,
        x,
        y,
        current_w.min(i32::MAX as u32) as i32,
        current_h.min(i32::MAX as u32) as i32,
        min.0 as i32,
        min.1 as i32,
        max.0 as i32,
        max.1 as i32,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    let mut out = Vec::with_capacity(fields.len() * 4);
    for field in fields {
        out.extend_from_slice(&field.to_le_bytes());
    }
    Ok(out)
}

fn encode_x11_size_hints(
    conn: &mut Connection,
    wid: u32,
    attributes: WindowAttributes,
    current_w: u32,
    current_h: u32,
    scale: f32,
) -> Result<Option<Vec<u8>>, String> {
    if attributes.is_empty() {
        return Ok(None);
    }
    let property = intern(conn, b"WM_NORMAL_HINTS")?;
    let type_atom = intern(conn, b"WM_SIZE_HINTS")?;
    let payload = x11_size_hints_payload(attributes, current_w, current_h, scale)?;
    Ok(Some(encode_change_property(
        wid,
        property,
        type_atom,
        32,
        PropMode::Replace,
        &payload,
    )))
}

fn send_x11_size_hints(
    conn: &mut Connection,
    wid: u32,
    attributes: WindowAttributes,
    current_w: u32,
    current_h: u32,
    scale: f32,
) -> Result<(), String> {
    if let Some(packet) = encode_x11_size_hints(conn, wid, attributes, current_w, current_h, scale)?
    {
        conn.send(&packet)?;
    }
    Ok(())
}

fn x11_startup_position(attributes: WindowAttributes, scale: f32) -> Result<(i16, i16), String> {
    let Some(position) = attributes.position() else {
        return Ok((0, 0));
    };
    x11_position_i16(position, scale)
}

/// 读桌面设置服务（XSettings）里的缩放与双击时间键。
///
/// 协议路径：`_XSETTINGS_S<screen>` 这个 selection 的 owner 就是设置管理器窗口，
/// 键值二进制块在它的 `_XSETTINGS_SETTINGS` 属性上。
/// 没有设置管理器（裸 Xvfb / 精简 WM）时 owner 为 0 → 返回 `None`，不是错误。
pub fn read_xsettings(conn: &mut crate::conn::Connection, screen: u32) -> Option<XSettingsValues> {
    let selection = intern(conn, format!("_XSETTINGS_S{screen}").as_bytes()).ok()?;
    let owner = conn.get_selection_owner(selection).ok()?;
    if owner == 0 {
        return None;
    }
    let prop = intern(conn, b"_XSETTINGS_SETTINGS").ok()?;
    // XSettings 块通常只有几百字节，但**没有协议上界**：用 all 版本避免截断。
    let (format, data) = conn
        .get_property_all(owner, prop, prop, false, 1 << 20)
        .ok()?;
    if format != 8 {
        return None;
    }
    parse_xsettings(&data)
}

/// 缩放吸附：`< 1.2` → 1.0；否则最近的 0.25，上限 4.0。
fn snap_scale(raw: f32) -> f32 {
    if !raw.is_finite() || raw < 1.2 {
        return 1.0;
    }
    ((raw * 4.0).round() / 4.0).clamp(1.0, 4.0)
}

impl X11Window {
    /// 连接、建窗、建 GC、显示。
    ///
    /// `soft` 由调用方准备好（字体/主题是应用级选择，窗口不替它决定）。
    /// 失败：任一步服务器报错都会把错误原文带回来（而不是吞掉）。
    /// # 调用点（改动签名时同步更新）
    ///
    /// - `crates/y901-backend-x11/src/runtime.rs`
    /// - `crates/y901-backend-x11/tests/real_window.rs`
    ///
    /// 为何写在这里：本函数在 `#[cfg(unix)]` 下，Windows 编译机**看不到**调用点，
    /// 改签名时极容易漏改测试里的那一处（已发生一次）。
    pub fn create(args: CreateArgs<'_>) -> Result<Self, String> {
        Self::create_with_attributes(args, WindowAttributes::default(), 1.0)
    }

    /// 建窗时同时应用启动期属性。
    ///
    /// `scale` 来自 runtime 的 DPI 探测；属性中的 DIP 会在映射窗口**之前**
    /// 转成 X11 像素并写入 `WM_NORMAL_HINTS`，让窗口管理器首次布局就使用
    /// 正确的位置/尺寸约束。
    pub fn create_with_attributes(
        args: CreateArgs<'_>,
        window_attributes: WindowAttributes,
        scale: f32,
    ) -> Result<Self, String> {
        window_attributes.validate()?;
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let CreateArgs {
            display,
            width,
            height,
            title,
            soft,
            fullscreen,
        } = args;
        let mut conn = Connection::connect(display)?;
        let info = conn.info().clone();

        // 同时设置传统 WM_NAME 与 EWMH 的 _NET_WM_NAME / _NET_WM_ICON_NAME。
        // ICCCM 规定 WM_NAME 使用 STRING；现代窗口管理器优先消费 UTF8_STRING
        // 的 _NET_WM_NAME，避免旧 WM 把 UTF-8 当成 Latin-1 显示。
        let name_atom = intern(&mut conn, b"WM_NAME")?;
        let net_wm_name_atom = intern(&mut conn, b"_NET_WM_NAME")?;
        let net_wm_icon_name_atom = intern(&mut conn, b"_NET_WM_ICON_NAME")?;
        let string_atom = intern(&mut conn, b"STRING")?;
        let utf8_atom = intern(&mut conn, b"UTF8_STRING")?;
        let base = info.resource_id_base;
        let wid = base | 0x01;
        let gc = base | 0x02;
        let (create_x, create_y) = x11_startup_position(window_attributes, scale)?;

        const VALUES: &[(ValueMask, u32)] = &[
            (ValueMask::BackPixel, 0x0000_0000),
            // ExposureMask(1<<15=0x8000) | KeyPress(1) | KeyRelease(2) | ButtonPress(4)
            // | ButtonRelease(8) | PointerMotion(64) | StructureNotify(1<<17=0x20000)
            // | FocusChangeMask(1<<21=0x200000) | PropertyChangeMask(1<<22=0x400000)
            // 没有 FocusChangeMask 时 `FocusIn/Out` 永远不会到达，IME 上下文
            // 与 AT-SPI 的窗口焦点状态只能靠第一个按键猜测。
            // PropertyChangeMask 用于观察 `WM_STATE` / `_NET_WM_STATE`
            // （最小化/最大化状态），只在本窗口上订阅。
            (ValueMask::EventMask, 0x0062_804F),
        ];
        conn.send(&encode_create_window(&CreateWindowArgs {
            wid,
            parent: info.root,
            x: create_x,
            y: create_y,
            width,
            height,
            border_width: 0,
            class: WindowClass::InputOutput,
            visual: info.root_visual,
            values: VALUES,
        }))?;
        conn.send(&encode_change_title(wid, name_atom, string_atom, title))?;
        conn.send(&encode_change_title(
            wid,
            net_wm_name_atom,
            utf8_atom,
            title,
        ))?;
        conn.send(&encode_change_title(
            wid,
            net_wm_icon_name_atom,
            utf8_atom,
            title,
        ))?;
        send_x11_size_hints(
            &mut conn,
            wid,
            window_attributes,
            width as u32,
            height as u32,
            scale,
        )?;
        // **注册 `WM_PROTOCOLS = [WM_DELETE_WINDOW]`**。
        //
        // 为何必需：不注册时，用户点窗口的 × 之后，WM（如 metacity）
        // 不会发 `WM_DELETE_WINDOW` ClientMessage，而是直接 **`XKillClient`** 把客户端杀掉 ——
        // 于是我们只能从 socket EOF 得知，走"兜底退出"而不是干净路径。
        // 注册之后才是 WM 发 ClientMessage → `RawEvent::Close`（见 `map_event` 的 ClientMessage 分支）。
        //
        // **必须在 `MapWindow` 之前设置**：WM 在管理（reparent）窗口时就会读取 `WM_PROTOCOLS`，
        // 映射后才设就晚了 —— 那时 WM 仍会走 `XKillClient`。
        let (wm_protocols, wm_delete_window) = {
            let wm_protocols = intern(&mut conn, b"WM_PROTOCOLS")?;
            let wm_delete_window = intern(&mut conn, b"WM_DELETE_WINDOW")?;
            // 预定义原子 `ATOM = 4`（X11 协议附录 B）：`WM_PROTOCOLS` 的类型就是 ATOM 数组。
            const ATOM_ATOM: u32 = 4;
            conn.send(&crate::encode_change_property(
                wid,
                wm_protocols,
                ATOM_ATOM,
                32,
                crate::encode::PropMode::Replace,
                &wm_delete_window.to_le_bytes(),
            ))?;
            conn.flush()?;
            (wm_protocols, wm_delete_window)
        };

        // 窗口状态查询原子在创建期一次性 intern；失败只是不上报状态，
        // 不影响建窗（无窗口管理器时 `WM_STATE` 本来就不会被写入）。
        let window_state_atoms = WindowStateAtoms::intern(&mut conn);

        // **XDND 声明必须在 MapWindow 之前**：拖放源会在窗口刚出现时读取
        // `XdndAware`，映射后才设置会让第一次拖放被误判为不支持。请求在
        // 同一连接上按序处理，因此先 flush 属性再发 MapWindow 即可建立顺序。
        let xdnd_atoms = XdndAtoms::intern(&mut conn);
        if let Some(atoms) = xdnd_atoms {
            let version = crate::xdnd::XDND_VERSION;
            // 属性类型是 ATOM(4)、format 32，值 = 协议版本（规范 §XdndAware）。
            let bytes = version.to_le_bytes();
            if let Err(e) = conn.send(&crate::encode::encode_change_property(
                wid,
                atoms.aware,
                4, // ATOM
                32,
                crate::encode::PropMode::Replace,
                &bytes,
            )) {
                eprintln!("[y901] X11 拖放声明失败（XdndAware 写不进去）：{e}");
            }
            conn.flush()?;
        }

        conn.send(&encode_map_window(wid))?;

        // SPIKE: `Y901_FULLSCREEN=1` 时走 EWMH 全屏。
        // 必须在 Map 之后发：窗口还未映射时部分 WM 会忽略该消息。
        let fullscreen = fullscreen || std::env::var_os("Y901_FULLSCREEN").is_some();
        if fullscreen {
            // best-effort：全屏请求失败（无 WM、属性不受支持、协议序列异常）
            // 不应阻止窗口启动 —— 用户至少能看到一个普通窗口。
            if let Err(e) = fullscreen_atoms(&mut conn, wid, info.root, true) {
                eprintln!("[y901] EWMH fullscreen 请求失败（无 WM 或协议时序问题）：{e}");
            }
        }
        conn.flush()?;
        let errs = conn.sync()?;
        if !errs.is_empty() {
            return Err(format!("建窗失败：{errs:?}"));
        }

        // GC：GXcopy + plane-mask 全 1 + 关掉 GraphicsExpose
        const GC_VALUES: &[(GcMask, u32)] = &[
            (GcMask::Function, 3),
            (GcMask::PlaneMask, 0xFFFF_FFFF),
            (GcMask::GraphicsExposures, 0),
        ];
        conn.send(&encode_create_gc(gc, wid, GC_VALUES))?;
        conn.flush()?;
        let errs = conn.sync()?;
        if !errs.is_empty() {
            return Err(format!("CreateGC 失败：{errs:?}"));
        }

        // 键盘映射表（一次拿全，后面就不用再问服务器）
        let count = info
            .max_keycode
            .saturating_sub(info.min_keycode)
            .saturating_add(1);
        let keymap = conn.get_keyboard_mapping(info.min_keycode, count)?;
        let xkb_keymap = match conn.get_xkb_keymap() {
            Ok(map) => map,
            Err(error) => {
                eprintln!("[y901] XKB 键盘映射查询失败（回退 core mapping）：{error}");
                None
            }
        };

        // MIT-SHM 探测：支持就用，不支持（或失败）静默回退
        let shm = match try_enable_shm(&mut conn, base | 0x10, width, height, info.root_depth) {
            Ok(Some(state)) => {
                eprintln!(
                    "[y901] MIT-SHM 已启用（{}x{}，共享内存 {}字节）",
                    width,
                    height,
                    state.seg.size()
                );
                Some(state)
            }
            Ok(None) => {
                eprintln!("[y901] 服务器不支持 MIT-SHM，回退到分块 PutImage");
                None
            }
            Err(e) => {
                eprintln!("[y901] MIT-SHM 启用失败（{e}），回退到分块 PutImage");
                None
            }
        };

        // 光标：用服务器内置 "cursor" 字体的字形创建（零图片资源）
        let cursors = match create_cursors(&mut conn, base) {
            Ok(c) => {
                eprintln!("[y901] 光标形状已就绪：箭头 / I 型 / 手型");
                Some(c)
            }
            Err(e) => {
                eprintln!("[y901] 光标创建失败（{e}），使用默认箭头");
                None
            }
        };
        let cursor_applied = cursors.as_ref().map(|_| CursorShape::Default);

        // XInput2 触控是可选增强：服务器不支持或协商失败时保留传统核心指针路径，
        // 绝不让触控选择失败阻止窗口创建。
        let xinput2_touch_enabled = match conn.enable_xinput2_touch(wid) {
            Ok(enabled) => enabled,
            Err(error) => {
                eprintln!("[y901] XInput2 触控选择失败（继续核心指针路径）：{error}");
                false
            }
        };

        Ok(Self {
            conn,
            display_name: display.to_string(),
            wid,
            visual: info.root_visual,
            root: info.root,
            gc,
            width,
            height,
            pending_client_size: None,
            depth: info.root_depth,
            keymap,
            xkb_keymap,
            wm_protocols,
            wm_delete_window,
            woken: Arc::new(AtomicBool::new(false)),
            forced_close: false,
            terminated: false,
            shm,
            cursors,
            cursor_now: CursorShape::Default,
            cursor_applied,
            soft,
            gpu: None,
            gpu_scene: None,
            gpu_runtime: X11GpuRuntimeState::default(),
            gpu_error: None,
            frame: Vec::new(),
            #[cfg(feature = "desktop-debug")]
            inspector_overlay: None,
            stats: y901_runtime::render_stats::Collector::new(BackendKind::X11),
            fullscreen,
            want_exit_fs: std::cell::Cell::new(false),
            rescale: None,
            dpi_scale: scale,
            theme_mode: None,
            pending_theme_update: None,
            last_theme_check: std::time::Instant::now(),
            layout_cache_invalidation_pending: false,
            scale_error: None,
            font_refresh: None,
            font_refresh_error: None,
            last_font_check: std::time::Instant::now(),
            font_config: Rc::new(RefCell::new(FontConfig::default())),
            font_change: None,
            state_uncertain: false,
            #[cfg(test)]
            scale_configure_wid_override: None,
            #[cfg(test)]
            output_dpis_override: None,
            window_attributes,
            window_attributes_unknown: false,
            soft_factory: None,
            popup_surfaces: PopupSurfaceTable::default(),
            popup_applied_generation: None,
            popup_applied_id: None,
            popup_external_retries: Vec::new(),
            popup_create_count: 0,
            popup_restack_count: 0,
            dismiss_native_popups: false,
            popup_failed: false,
            popup_focus_restore_pending: false,
            popup_focus_restore_retry_at: None,
            owner_origin: None,
            last_dpi_check: std::time::Instant::now(),
            stale_configure: std::cell::Cell::new(None),
            // `create` 已经用掉 `SHM_SLOT_FIRST`，下一个槽位留给"改缩放后的重建"。
            shm_slot: SHM_SLOT_FIRST + 1,
            ime: Box::new(crate::ime::NoIme),
            ime_focused: false,
            active: true,
            suspended: false,
            last_ime_owner: None,
            popup_ime_factory: None,
            popup_ime_isolated: false,
            active_ime_target: ImeTarget::Main,
            ime_epoch: ImeEpochState::new(),
            last_pointer: None,
            main_pointer_grabbed: false,
            main_pointer_buttons: 0,
            active_pointer_source: PointerRoutingMode::Free,
            active_pointer_source_epoch: 0,
            main_pointer_source_floor: None,
            main_pointer_grab_retry_at: None,
            main_pointer_grab_failures: 0,
            main_pointer_release_pending: false,
            xinput2_touch_enabled,
            xinput2_touch: crate::xinput2::TouchTracker::default(),
            main_poll_error_count: 0,
            next_main_poll_log_at: None,
            pointer_capture_lost_pending: None,
            stale_popup_pointer_events: 0,
            pointer_refresh_pending: false,
            window_pos_check_pending: false,
            window_state_check_pending: false,
            reported_window_pos: None,
            reported_window_state: WindowState::Normal,
            pending_window_events: Vec::new(),
            pending_scale_event: None,
            window_state_atoms,
            popup_cursor_now: CursorShape::Default,
            popup_cursor_applied: None,
            last_native_popup_ids: Vec::new(),
            pressed_keys: [false; 256],
            last_release: None,
            compose: ComposeState::new(),
            compose_pressed: [false; 256],
            xdnd_atoms,
            xdnd_session: None,
            xdnd_target_wid: wid,
            xdnd_next_requestor_offset: crate::xdnd::XDND_REQUESTOR_OFFSET_START,
            #[cfg(feature = "a11y")]
            a11y: Some(y901_a11y::platform::unix_atspi::UnixAtspi::new()),
            #[cfg(feature = "a11y")]
            a11y_node_ids: y901_a11y::platform::NodeIdMap::default(),
            #[cfg(feature = "a11y")]
            a11y_root_bounds: None,
        })
    }

    /// 注入"运行期缩放重建配方"，并记录启动时的缩放比。
    ///
    /// 由 `runtime` 在创建窗口后调用：闭包捕获字体路径/字号/主题/逻辑尺寸，
    /// 收到新的缩放比时返回一份**按新物理尺寸**建好的 [`SoftBackend`]。
    ///
    /// 不注入时窗口完全不查桌面设置（行为与旧版一致），
    /// 这也是 `real_window` 等底层测试的默认状态。
    pub fn set_rescale_factory(&mut self, dpi_scale: f32, factory: RescaleFactory) {
        self.dpi_scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        self.rescale = Some(factory);
    }

    /// 注入主窗口 / 原生弹层共用的软光栅器配方。
    ///
    /// 不注入时 `UiTree` 即使请求 `PopupHosting::NativeWhenClipped`，窗口也会回退
    /// 到窗口内 Overlay（保证测试替身和旧调用点行为不变）。
    pub fn set_soft_factory(&mut self, factory: SoftFactory) {
        self.soft_factory = Some(factory);
    }

    /// 注入系统字体变化后的重建配方（Linux P2.3）。
    ///
    /// 由 `runtime` 在创建窗口后调用；未注入时 `wait_events` 完全不探测系统
    /// 字体（默认零开销）。注入后按 `Y901_X11_FONT_POLL_MS`（默认 1000ms）
    /// 节流检查；闭包返回 `Ok(None)` 表示签名未变，窗口不重建。
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn set_font_refresh_factory(&mut self, factory: FontRefreshFactory) {
        self.font_refresh = Some(factory);
        self.font_refresh_error = None;
        // 注入时字体目录刚刚扫描过；推迟一个轮询周期再检查。
        self.last_font_check = std::time::Instant::now();
    }

    /// 安装当前逻辑字体并返回共享状态；runtime 的缩放/弹层/热刷新配方读取它。
    ///
    /// 在安装这些配方之前调用一次。返回值由调用方闭包持有，使运行期
    /// `set_font` 成功后所有重建路径自动使用新字体。
    pub(crate) fn install_font_config(&mut self, font: FontConfig) -> Rc<RefCell<FontConfig>> {
        *self.font_config.borrow_mut() = font;
        Rc::clone(&self.font_config)
    }

    /// 注入运行期切换字体的重建配方（Linux 与测试共享）。
    pub(crate) fn set_font_change_factory(&mut self, factory: FontChangeFactory) {
        self.font_change = Some(factory);
    }

    /// 设置主题模式；`Some(ThemeMode::System)` 启用 XSettings 主题轮询。
    ///
    /// 由 runtime 在创建窗口后调用。启动主题已由 runtime 解析并注入
    /// `SoftBackend`，这里只负责记录是否继续跟随桌面设置。
    pub(crate) fn set_theme_mode(&mut self, mode: Option<y901_ui::theme::ThemeMode>) {
        self.theme_mode = mode;
        self.pending_theme_update = None;
        // 启动解析刚刚发生过；推迟一个轮询周期，避免立刻重复查询。
        self.last_theme_check = std::time::Instant::now();
    }

    /// 重新读取 XSettings 主题名并与当前主题比较。
    ///
    /// 只有 `ThemeMode::System` 窗口会走到这里（调用方负责节流）。返回
    /// `Some(theme)` 表示需要切换；相同则返回 `None`，避免无意义的重绘。
    fn refresh_theme_now(&mut self) -> Option<Theme> {
        let xsettings = read_xsettings(&mut self.conn, 0);
        let observed = crate::system_theme_with_xsettings(xsettings);
        let desired = Theme::resolve(y901_ui::theme::ThemeMode::System, observed);
        (desired != *self.soft.theme()).then_some(desired)
    }

    /// 当前原生弹层窗口 ID（诊断 / 真 X server 测试用）。
    pub fn native_popup_wid_for_test(&self) -> Option<u32> {
        self.native_popup_wid_for_id_for_test(self.native_popup_id_for_test()?)
    }

    /// 当前原生表面的进程内唯一 token（诊断 / 测试用）。
    #[doc(hidden)]
    pub fn native_popup_token_for_test(&self) -> Option<u64> {
        self.native_popup_token_for_id_for_test(self.native_popup_id_for_test()?)
    }

    /// 当前原生弹层 id（诊断 / 真 X server 测试用）。
    ///
    /// XID 属于单个客户端连接；旧表面销毁、新表面建连后服务器可能复用同一
    /// 数值。判断“表面是否被替换”应优先比较本 id，而不是只比较 WID。
    #[doc(hidden)]
    pub fn native_popup_id_for_test(&self) -> Option<&str> {
        self.popup_surfaces.top().map(PopupSurfaceEntry::id)
    }

    /// 当前原生表面数量（诊断 / 真 X server 测试用）。
    #[doc(hidden)]
    pub fn native_popup_count_for_test(&self) -> usize {
        self.popup_surfaces.len()
    }

    /// 当前原生表面持有的 AT-SPI adapter 数量（诊断/真 X server 测试用）。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_adapter_count_for_test(&self) -> usize {
        self.popup_surfaces
            .iter()
            .filter(|entry| entry.a11y.is_some())
            .count()
    }

    /// 指定原生表面最近一次 AT-SPI 根 id（诊断/测试用）。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_root_id_for_test(&self, id: &str) -> Option<&str> {
        self.popup_surfaces
            .find(id)
            .and_then(|entry| entry.a11y.as_ref())
            .and_then(|adapter| adapter.last_root_id())
    }

    /// 指定原生表面最近一次推给 AT-SPI 的子树节点数（诊断/测试用）。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_node_count_for_test(&self, id: &str) -> Option<usize> {
        self.popup_surfaces
            .find(id)
            .and_then(|entry| entry.a11y.as_ref())
            .map(|adapter| adapter.last_node_count())
    }

    /// 指定原生表面最近一次 AT-SPI 根屏幕矩形（诊断/测试用）。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_bounds_for_test(&self, id: &str) -> Option<y901_ui::Rect> {
        self.popup_surfaces
            .find(id)
            .and_then(|entry| entry.a11y.as_ref())
            .and_then(|adapter| adapter.last_screen_rect())
    }

    /// 指定原生表面最近一次 AT-SPI window focused 状态（诊断/测试用）。
    #[cfg(feature = "a11y")]
    #[doc(hidden)]
    pub fn native_popup_a11y_focused_for_test(&self, id: &str) -> Option<bool> {
        self.popup_surfaces
            .find(id)
            .and_then(|entry| entry.a11y.as_ref())
            .and_then(|adapter| adapter.last_focused_state())
    }

    /// 当前原生表面 id 顺序，从底到顶。
    #[doc(hidden)]
    pub fn native_popup_order_for_test(&self) -> Vec<String> {
        self.popup_surfaces
            .order()
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    /// 指定层级的原生窗口 ID。
    #[doc(hidden)]
    pub fn native_popup_wid_for_id_for_test(&self, id: &str) -> Option<u32> {
        self.popup_surfaces
            .find(id)
            .map(|entry| entry.surface.wid())
    }

    /// 指定层级的表面 token。
    #[doc(hidden)]
    pub fn native_popup_token_for_id_for_test(&self, id: &str) -> Option<u64> {
        self.popup_surfaces
            .find(id)
            .map(|entry| entry.identity().token.get())
    }

    /// 指定层级的原生矩形。
    #[doc(hidden)]
    pub fn native_popup_rect_for_id_for_test(&self, id: &str) -> Option<y901_ui::Rect> {
        self.popup_surfaces
            .find(id)
            .map(|entry| entry.surface.rect())
    }

    /// 指定层级是否持有键盘抓取。
    #[doc(hidden)]
    pub fn native_popup_keyboard_grabbed_for_id_for_test(&self, id: &str) -> bool {
        self.popup_surfaces
            .find(id)
            .is_some_and(|entry| entry.surface.keyboard_grabbed())
    }

    /// 指定层级是否被树要求持有键盘焦点。
    #[doc(hidden)]
    pub fn native_popup_keyboard_wanted_for_id_for_test(&self, id: &str) -> bool {
        self.popup_surfaces
            .find(id)
            .is_some_and(|entry| entry.surface.keyboard_wanted_for_test())
    }

    /// 指定层级是否持有指针抓取。
    #[doc(hidden)]
    pub fn native_popup_pointer_grabbed_for_id_for_test(&self, id: &str) -> bool {
        self.popup_surfaces
            .find(id)
            .is_some_and(|entry| entry.surface.pointer_grabbed())
    }

    /// 指定层级是否被树要求持有指针抓取。
    #[doc(hidden)]
    pub fn native_popup_pointer_wanted_for_id_for_test(&self, id: &str) -> bool {
        self.popup_surfaces
            .find(id)
            .is_some_and(|entry| entry.surface.pointer_wanted_for_test())
    }

    /// 指定层级的 `SetInputFocus` 次数。
    #[doc(hidden)]
    pub fn native_popup_keyboard_focus_requests_for_id_for_test(&self, id: &str) -> Option<u64> {
        self.popup_surfaces
            .find(id)
            .map(|entry| entry.surface.keyboard_focus_requests_for_test())
    }

    /// 指定层级的 `GrabKeyboard` 尝试次数。
    #[doc(hidden)]
    pub fn native_popup_keyboard_grab_attempts_for_id_for_test(&self, id: &str) -> Option<u64> {
        self.popup_surfaces
            .find(id)
            .map(|entry| entry.surface.keyboard_grab_attempts_for_test())
    }

    /// 当前窗口生命周期内成功创建原生弹层窗口的次数（诊断 / 测试用）。
    #[doc(hidden)]
    pub fn native_popup_create_count_for_test(&self) -> u64 {
        self.popup_create_count
    }

    /// 成功 sibling restack 的累计次数（诊断 / 测试用）。
    #[doc(hidden)]
    pub fn native_popup_restack_count_for_test(&self) -> u64 {
        self.popup_restack_count
    }

    /// 当前原生弹层在客户区中的矩形（诊断 / 测试用）。
    pub fn native_popup_rect_for_test(&self) -> Option<y901_ui::Rect> {
        self.native_popup_rect_for_id_for_test(self.native_popup_id_for_test()?)
    }

    /// 原生弹层当前软后端的字体度量：
    /// `(cell_w, cell_h, text_size_px, dpi_scale)`。
    #[doc(hidden)]
    pub fn native_popup_font_metrics_for_test(&self) -> Option<(f32, f32, f32, f32)> {
        self.popup_surfaces
            .top()
            .map(|entry| entry.surface.font_metrics_for_test())
    }

    /// 当前原生弹层是否持有指针抓取（诊断 / 真 X server 测试用）。
    pub fn native_popup_pointer_grabbed_for_test(&self) -> bool {
        self.popup_surfaces
            .top()
            .is_some_and(|entry| entry.surface.pointer_grabbed())
    }

    /// 主窗口当前是否持有跨客户区指针抓取（诊断 / 真 X server 测试用）。
    #[doc(hidden)]
    pub fn main_pointer_grabbed_for_test(&self) -> bool {
        self.main_pointer_grabbed
    }

    /// 注入一条主窗口指针事件，供无法穿透外部 grab 的 Xvfb 回归驱动状态机。
    #[doc(hidden)]
    pub fn inject_main_pointer_event_for_test(&mut self, raw: RawEvent) {
        self.note_main_pointer_event(&raw);
        self.remember_pointer(&raw);
    }

    /// 待消费的捕获丢失请求 `(owner, generation)`；诊断 / 真 X server 测试用。
    #[doc(hidden)]
    pub fn pending_pointer_capture_loss_for_test(&self) -> Option<(&'static str, Option<u64>)> {
        self.pointer_capture_lost_pending.as_ref().map(|request| {
            let owner = match request.owner.as_ref() {
                Some(PopupPointerOwner::Main) => "main",
                Some(PopupPointerOwner::Popup(_)) => "popup",
                Some(PopupPointerOwner::Lost) => "lost",
                None => "none",
            };
            (owner, request.generation)
        })
    }

    /// 累计被弹层 owner 切换栅栏丢弃的旧指针事件数（诊断 / 真 X server 测试用）。
    #[doc(hidden)]
    pub fn stale_popup_pointer_events_for_test(&self) -> u64 {
        self.stale_popup_pointer_events
    }

    /// 当前原生弹层是否持有键盘抓取（诊断 / 真 X server 测试用）。
    pub fn native_popup_keyboard_grabbed_for_test(&self) -> bool {
        self.popup_surfaces
            .top()
            .is_some_and(|entry| entry.surface.keyboard_grabbed())
    }

    /// 当前原生弹层是否被树要求持有键盘焦点（诊断 / 真 X server 测试用）。
    #[doc(hidden)]
    pub fn native_popup_keyboard_wanted_for_test(&self) -> bool {
        self.popup_surfaces
            .top()
            .is_some_and(|entry| entry.surface.keyboard_wanted_for_test())
    }

    /// 当前原生表面实际发出的 `SetInputFocus` 次数（诊断 / 测试用）。
    #[doc(hidden)]
    pub fn native_popup_keyboard_focus_requests_for_test(&self) -> Option<u64> {
        self.popup_surfaces
            .top()
            .map(|entry| entry.surface.keyboard_focus_requests_for_test())
    }

    /// 当前原生表面实际发出的 `GrabKeyboard` 次数（诊断 / 测试用）。
    #[doc(hidden)]
    pub fn native_popup_keyboard_grab_attempts_for_test(&self) -> Option<u64> {
        self.popup_surfaces
            .top()
            .map(|entry| entry.surface.keyboard_grab_attempts_for_test())
    }

    /// 同步 `UiTree` 的原生弹层栈。
    fn sync_native_popup(&mut self, tree: &mut UiTree, frame: &NativePopupFrame, repaint: bool) {
        match &frame.plan {
            NativePopupPlan::NoStack => {
                let changed = !self.popup_surfaces.is_empty()
                    || self.popup_applied_generation.is_some()
                    || self.popup_applied_id.is_some();
                if !changed {
                    return;
                }
                let had_surface = !self.popup_surfaces.is_empty();
                self.drop_all_native_popup_surfaces();
                self.popup_applied_generation = None;
                self.popup_applied_id = None;
                if had_surface {
                    tree.invalidate_all();
                }
            }
            NativePopupPlan::NoSurface { generation } => {
                self.apply_no_native_popup_surface(tree, *generation, false);
            }
            NativePopupPlan::Modal { generation } => {
                self.apply_no_native_popup_surface(tree, *generation, true);
            }
            NativePopupPlan::FailClosed { reason } => {
                self.fallback_native_popups(tree, reason.to_string());
            }
            NativePopupPlan::Surfaces { generation, layers } => {
                self.sync_native_popup_surfaces(tree, frame, *generation, layers, repaint);
            }
        }
    }

    /// 没有任何原生表面的稳定状态：记录 generation，必要时销毁旧表面。
    fn apply_no_native_popup_surface(&mut self, tree: &mut UiTree, generation: u64, modal: bool) {
        let already_applied = self.popup_surfaces.is_empty()
            && self.popup_applied_generation == Some(generation)
            && self.popup_applied_id.is_none();
        if already_applied {
            return;
        }
        let had_surface = !self.popup_surfaces.is_empty();
        self.drop_all_native_popup_surfaces();
        self.popup_applied_generation = Some(generation);
        self.popup_applied_id = None;
        if had_surface || modal {
            tree.invalidate_all();
        }
    }

    /// 创建单个表面；失败由调用方负责整栈回退。
    fn create_native_popup_entry(
        &mut self,
        id: &str,
        rect: y901_ui::Rect,
        origin: (i16, i16),
    ) -> Result<PopupSurfaceEntry, String> {
        let w = rect.w.round().clamp(1.0, u16::MAX as f32) as u32;
        let h = rect.h.round().clamp(1.0, u16::MAX as f32) as u32;
        let mut soft = match self.soft_factory.as_mut() {
            Some(factory) => factory(w, h, self.dpi_scale)?,
            None => {
                return Err("X11 后端未注入软光栅器配方（set_soft_factory）".to_string());
            }
        };
        // 工厂捕获的是启动时的主题；运行期可能已跟随系统切换。新建表面必须
        // 使用当前主题，否则同一个弹层栈会出现两套配色。
        soft.set_theme(*self.soft.theme())?;
        let surface = NativePopupSurface::open(
            &self.display_name,
            id.to_string(),
            rect,
            origin,
            soft,
            self.xdnd_atoms.map(|atoms| atoms.aware),
        )?;
        let ime = match self.popup_ime_factory.as_mut() {
            Some(factory) => match factory() {
                Ok(ime) => Some(ime),
                Err(error) => {
                    eprintln!("[y901] X11 原生弹层独立 IME 创建失败（{id}）：{error}");
                    None
                }
            },
            None => None,
        };
        let popup_wid = surface.wid();
        let applied = match self.apply_cursor_to(popup_wid, self.cursor_now) {
            Ok(applied) => applied,
            Err(error) => {
                eprintln!("[y901] X11 设置原生弹层光标失败：{error}");
                false
            }
        };
        self.popup_cursor_now = self.cursor_now;
        self.popup_cursor_applied = applied.then_some(self.cursor_now);
        self.popup_create_count = self.popup_create_count.saturating_add(1);
        Ok(PopupSurfaceEntry {
            #[cfg(feature = "a11y")]
            a11y: Some(crate::a11y::NativePopupA11y::new()),
            generation: 0,
            surface,
            ime,
        })
    }

    /// 维护有序 native 连续后缀。任何结构/创建/几何/渲染失败都整栈回退。
    fn sync_native_popup_surfaces(
        &mut self,
        tree: &mut UiTree,
        frame: &NativePopupFrame,
        generation: u64,
        layers: &[NativePopupLayer],
        repaint: bool,
    ) {
        let same_shape = self.popup_applied_generation == Some(generation)
            && self.popup_surfaces.len() == layers.len()
            && self
                .popup_surfaces
                .entries
                .iter()
                .zip(layers)
                .all(|(entry, layer)| {
                    entry.id() == layer.id
                        && entry.generation == generation
                        && entry.surface.rect() == layer.rect
                });
        if same_shape {
            // `generation` 只覆盖树内可见栈的变化，不包含主窗口在根窗口中的
            // 原点。用户拖动/缩放主窗口时，栈快照可以完全不变，但每个原生
            // 表面都必须跟随 owner 重新定位。`set_rect` 幂等且只发
            // ConfigureWindow，不会隐式 restack。
            let origin = match self.current_owner_origin() {
                Ok(origin) => origin,
                Err(error) => {
                    self.fallback_native_popups(tree, error);
                    return;
                }
            };
            for (entry, layer) in self.popup_surfaces.entries.iter_mut().zip(layers) {
                if let Err(error) = entry.surface.set_rect(origin, layer.rect) {
                    self.fallback_native_popups(tree, error);
                    return;
                }
            }
            self.apply_native_popup_input_ownership(frame);
            if repaint
                || self
                    .popup_surfaces
                    .iter()
                    .any(|entry| entry.surface.needs_repaint())
            {
                if let Err(error) = self.render_native_popup_surfaces(tree, true) {
                    self.fallback_native_popups(tree, error);
                }
            }
            return;
        }

        let origin = match self.current_owner_origin() {
            Ok(origin) => origin,
            Err(error) => {
                self.fallback_native_popups(tree, error);
                return;
            }
        };

        // 不在新计划里的表面先留在身份表里完成可重试的键盘/指针释放。
        // 任一步失败都保留整表并回退 Overlay；下一帧的 Drop 收口仍能重试，
        // 而不是先移除唯一身份后只打印一条无法重试的错误。
        let mut release_error = None;
        for entry in self.popup_surfaces.entries.iter_mut().rev() {
            if layers.iter().any(|layer| layer.id == entry.id()) {
                continue;
            }
            if let Err(error) = release_native_popup_entry(entry, self.wid) {
                release_error = Some(format!("释放关闭中的原生弹层 {} 失败：{error}", entry.id()));
                break;
            }
        }
        if let Some(error) = release_error {
            self.fallback_native_popups(tree, error);
            return;
        }

        let mut old = std::mem::take(&mut self.popup_surfaces.entries);
        let mut ordered = Vec::with_capacity(layers.len());
        let mut created = false;
        for layer in layers {
            if let Some(index) = old.iter().position(|entry| entry.id() == layer.id) {
                ordered.push(old.remove(index));
                continue;
            }
            match self.create_native_popup_entry(&layer.id, layer.rect, origin) {
                Ok(entry) => {
                    ordered.push(entry);
                    created = true;
                }
                Err(error) => {
                    // 把已创建和旧表面都交回表，再统一销毁，绝不保留半原生栈。
                    self.popup_surfaces.entries = ordered;
                    self.popup_surfaces.entries.append(&mut old);
                    self.popup_surfaces.restacked_order.clear();
                    self.fallback_native_popups(tree, error);
                    return;
                }
            }
        }
        self.popup_surfaces.entries = ordered;

        // 这些表面已在表内完成焦点/抓取释放；现在只释放 GC/XID。
        for entry in old.into_iter().rev() {
            drop(entry);
        }

        for (entry, layer) in self.popup_surfaces.entries.iter_mut().zip(layers) {
            if let Err(error) = entry.surface.set_rect(origin, layer.rect) {
                self.fallback_native_popups(tree, error);
                return;
            }
        }

        let desired_order = self.popup_surfaces.identities();
        if desired_order != self.popup_surfaces.restacked_order {
            let mut sibling = None;
            for entry in &mut self.popup_surfaces.entries {
                if let Err(error) = entry.surface.stack_above(sibling) {
                    self.fallback_native_popups(tree, error);
                    return;
                }
                sibling = Some(entry.surface.wid());
            }
            self.popup_surfaces.restacked_order = desired_order;
            self.popup_restack_count = self.popup_restack_count.saturating_add(1);
        }

        if let Err(error) = self.render_native_popup_surfaces(tree, repaint || created) {
            self.fallback_native_popups(tree, error);
            return;
        }

        self.apply_native_popup_input_ownership(frame);
        for entry in &mut self.popup_surfaces.entries {
            entry.generation = generation;
        }
        self.popup_applied_generation = Some(generation);
        self.popup_applied_id = layers.last().map(|layer| layer.id.clone());
        // 保留同一代已经用过的外部销毁重建预算；只有栈进入新 generation
        // 才丢弃旧记录。成功重建不清预算，否则同一表面可被无限“销毁→重建”。
        self.popup_external_retries
            .retain(|(_, retry_generation)| *retry_generation == generation);
    }

    fn render_native_popup_surfaces(
        &mut self,
        tree: &mut UiTree,
        force: bool,
    ) -> Result<(), String> {
        for entry in &mut self.popup_surfaces.entries {
            if force || entry.surface.needs_repaint() {
                entry.surface.render(tree, &self.soft)?;
            }
        }
        Ok(())
    }

    /// 只让 `focus_owner` 表面取得键盘焦点/grab，只让 `pointer_owner` 表面
    /// 取得指针抓取；Main/Lost 时全部释放。
    fn apply_native_popup_input_ownership(&mut self, frame: &NativePopupFrame) {
        self.reconcile_pointer_source(frame);
        let focus_id = match frame.focus_owner.as_ref() {
            Some(PopupFocusOwner::Popup(id)) => Some(id.as_str()),
            _ => None,
        };
        let pointer_id = match frame.pointer_owner.as_ref() {
            Some(PopupPointerOwner::Popup(id)) => Some(id.as_str()),
            _ => None,
        };

        // Popup 接管或 owner 已失效时，主连接的 active grab 必须先释放；
        // 否则独立表面永远拿不到同一支指针。
        if !matches!(frame.pointer_owner, Some(PopupPointerOwner::Main))
            && self.release_main_pointer_grab_checked("native popup pointer owner")
        {
            self.main_pointer_buttons = 0;
        }

        let mut pointer_release_succeeded = !self.main_pointer_grabbed;
        for entry in &mut self.popup_surfaces.entries {
            if Some(entry.id()) != focus_id {
                if let Err(error) = entry.surface.set_keyboard_focused(false, self.wid) {
                    eprintln!("[y901] X11 释放非焦点弹层键盘失败：{error}");
                }
            }
            if Some(entry.id()) != pointer_id {
                if let Err(error) = entry.surface.set_pointer_wanted(false) {
                    eprintln!("[y901] X11 释放非 owner 弹层指针失败：{error}");
                    pointer_release_succeeded = false;
                }
            }
        }
        let mut focus_applied = false;
        if let Some(id) = focus_id {
            if let Some(entry) = self.popup_surfaces.find_mut(id) {
                match entry.surface.set_keyboard_focused(true, self.wid) {
                    Ok(()) => focus_applied = true,
                    Err(error) => {
                        eprintln!("[y901] X11 同步原生弹层键盘焦点失败：{error}");
                    }
                }
            }
        }
        if let Some(id) = pointer_id {
            // 旧 owner 的 Ungrab+Sync 未确认时绝不尝试新 Grab；否则只会收到
            // AlreadyGrabbed，甚至让两个连接的状态机同时错位。下一帧继续
            // 先重试旧 owner 释放，成功后才启用新 owner。
            if pointer_release_succeeded {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Err(error) = entry.surface.set_pointer_wanted(true) {
                        eprintln!("[y901] X11 同步原生弹层指针抓取失败：{error}");
                    }
                }
            }
        } else if matches!(frame.pointer_owner, Some(PopupPointerOwner::Main)) {
            // 主连接按键仍按下时保持主抓取；普通无手势帧不应占住全局指针。
            self.ensure_main_pointer_grab();
        }
        if matches!(frame.pointer_owner, Some(PopupPointerOwner::Lost))
            && (self.main_pointer_grabbed
                || self.main_pointer_buttons != 0
                || self
                    .popup_surfaces
                    .iter()
                    .any(|entry| entry.surface.pointer_wanted_for_test()))
        {
            self.request_pointer_capture_lost_from_frame(frame);
        }
        if focus_id.is_none() {
            // 树已把焦点收回主窗口；若旧 owner 被外部销毁后 X focus 留在
            // root/None，这里补做一次显式归还。
            self.restore_main_focus_after_native_popup_loss();
        } else if focus_applied {
            self.clear_popup_focus_restore();
        }
        // 先完成 X input focus 迁移，再切 IME 上下文；稳定帧在目标相同时
        // 完全无动作，不会每帧重复 FocusOut/FocusIn。
        self.sync_ime_target_for_frame(frame);
    }

    /// 按 id + `(wid, token)` 注销单个表面；不匹配时不触碰新表面。
    fn retire_native_popup_surface(
        &mut self,
        id: &str,
        identity: NativePopupSurfaceIdentity,
        external_destroyed: bool,
    ) -> bool {
        let owner_wid = self.wid;
        let cleanup = if external_destroyed {
            Ok(())
        } else {
            self.popup_surfaces
                .entries
                .iter_mut()
                .find(|entry| entry.id() == id && entry.identity() == identity)
                .map_or_else(
                    || Err("原生弹层身份已变化".to_string()),
                    |entry| release_native_popup_entry(entry, owner_wid),
                )
        };
        if let Err(error) = cleanup {
            // 保留身份表，下一次 render 先走整栈回退；不能先 take 掉唯一定位信息。
            eprintln!("[y901] X11 原生弹层注销前释放输入失败，保留表面重试：{error}");
            self.popup_failed = true;
            return true;
        }
        let Some(entry) = self.popup_surfaces.take_identity(id, identity) else {
            return false;
        };
        self.cancel_xdnd_for_target(identity.wid);
        if external_destroyed {
            let generation = entry.generation;
            let already_retried =
                self.popup_external_retries
                    .iter()
                    .any(|(retry_id, retry_generation)| {
                        retry_id == id && *retry_generation == generation
                    });
            if already_retried {
                eprintln!("[y901] X11 原生弹层再次被外部销毁，整栈回退：{id}");
                self.popup_failed = true;
            } else {
                self.popup_external_retries
                    .push((id.to_string(), generation));
            }
        } else {
            self.popup_applied_generation = None;
        }
        drop(entry);
        if matches!(&self.active_ime_target, ImeTarget::Popup(active) if active == id) {
            // 活动上下文已随表面 Drop。先进入 Unavailable，等下一帧按树 owner
            // 决定恢复主窗口还是重建后的弹层，不能直接把旧事件交给主上下文。
            self.active_ime_target = ImeTarget::Unavailable;
            self.reset_compose_pending();
            // 表面身份已经失效。即使同一轮 X11 poll 已经把旧上下文的 Commit
            // 放进输出队列，runtime 也必须按新世代把它丢掉。
            self.ime_epoch.advance();
        }
        self.popup_applied_id = self
            .popup_surfaces
            .top()
            .map(|entry| entry.id().to_string());
        true
    }

    /// 焦点 owner 丢失后，若 X focus 已落成 root/None/旧弹层，显式还给主窗口。
    ///
    /// PointerRoot、其它窗口或外部应用焦点一律不碰，避免把用户正在使用的
    /// 应用焦点抢回本窗口。查询/设置失败保留 pending，由帧边界按短退避重试。
    fn restore_main_focus_after_native_popup_loss(&mut self) {
        if !self.popup_focus_restore_pending {
            return;
        }
        if self
            .popup_focus_restore_retry_at
            .is_some_and(|retry_at| std::time::Instant::now() < retry_at)
        {
            return;
        }

        let query = self.conn.get_input_focus();
        let queried_focus = match &query {
            Ok(state) => Ok(state.focus),
            Err(error) => Err(error.clone()),
        };
        match popup_focus_restore_action(queried_focus, self.wid, self.root) {
            PopupFocusRestoreAction::ClearPending => self.clear_popup_focus_restore(),
            PopupFocusRestoreAction::RestoreMain => {
                let result = self.conn.set_input_focus(self.wid);
                if let Err(error) = &result {
                    eprintln!("[y901] X11 原生弹层丢失后恢复主窗口焦点失败：{error}");
                }
                match popup_focus_restore_settled(result) {
                    PopupFocusRestoreAction::ClearPending => self.clear_popup_focus_restore(),
                    PopupFocusRestoreAction::RetainPending => {
                        self.defer_popup_focus_restore_retry();
                    }
                    PopupFocusRestoreAction::RestoreMain => {
                        unreachable!("SetInputFocus 不返回恢复动作")
                    }
                }
            }
            PopupFocusRestoreAction::RetainPending => {
                if let Err(error) = &query {
                    eprintln!("[y901] X11 原生弹层丢失后查询焦点失败：{error}");
                }
                self.defer_popup_focus_restore_retry();
            }
        }
    }

    fn request_popup_focus_restore(&mut self) {
        self.popup_focus_restore_pending = true;
        self.popup_focus_restore_retry_at = None;
    }

    fn clear_popup_focus_restore(&mut self) {
        self.popup_focus_restore_pending = false;
        self.popup_focus_restore_retry_at = None;
    }

    fn defer_popup_focus_restore_retry(&mut self) {
        self.popup_focus_restore_retry_at = Some(
            std::time::Instant::now()
                + std::time::Duration::from_millis(POPUP_FOCUS_RESTORE_RETRY_MS),
        );
    }

    /// 关闭顺序固定为顶到底：键盘 grab → 指针 grab → GC → XID → token 注销。
    fn drop_all_native_popup_surfaces(&mut self) {
        if self
            .popup_surfaces
            .entries
            .iter()
            .any(|entry| entry.surface.keyboard_cleanup_needed())
        {
            self.request_popup_focus_restore();
        }
        let owner_wid = self.wid;
        for entry in self.popup_surfaces.entries.iter_mut().rev() {
            if let Err(error) = release_native_popup_entry(entry, owner_wid) {
                // 已决定整栈回退/关闭；保留诊断后仍然必须回收，避免半原生栈。
                eprintln!(
                    "[y901] X11 原生弹层最终销毁前释放输入失败（{}）：{error}",
                    entry.id()
                );
            }
        }
        let popup_wids: Vec<u32> = self
            .popup_surfaces
            .entries
            .iter()
            .map(|entry| entry.surface.wid())
            .collect();
        for wid in popup_wids {
            self.cancel_xdnd_for_target(wid);
        }
        let entries = std::mem::take(&mut self.popup_surfaces.entries);
        self.popup_surfaces.restacked_order.clear();
        self.popup_external_retries.clear();
        for entry in entries.into_iter().rev() {
            drop(entry);
        }
        if self.popup_ime_isolated {
            // 所有独立上下文已经 drop；若应用仍持有焦点，恢复主窗口上下文。
            self.set_active_ime_target(ImeTarget::Main);
        }
        self.reset_compose_pending();
        self.last_native_popup_ids.clear();
        self.popup_cursor_now = CursorShape::Default;
        self.popup_cursor_applied = None;
        self.restore_main_focus_after_native_popup_loss();
    }

    /// 原生表面不可用时回退窗口内 Overlay，保证 UI 仍可见、可交互。
    fn fallback_native_popups(&mut self, tree: &mut UiTree, error: String) {
        eprintln!("[y901] X11 原生弹层不可用，回退窗口内 Overlay：{error}");
        let pointer_active = self.popup_surfaces.iter().any(|entry| {
            entry.surface.pointer_wanted_for_test() || entry.surface.pointer_grabbed()
        });
        self.drop_all_native_popup_surfaces();
        if pointer_active {
            self.request_pointer_capture_lost();
        }
        self.popup_applied_generation = None;
        self.popup_applied_id = None;
        tree.set_popup_hosting(PopupHosting::InWindow);
        tree.invalidate_all();
    }

    /// 主窗口客户区原点在根窗口中的坐标；移动/缩放事件会把缓存置空。
    fn current_owner_origin(&mut self) -> Result<(i16, i16), String> {
        if let Some(origin) = self.owner_origin {
            return Ok(origin);
        }
        let origin = self.conn.translate_coordinates(self.wid, self.root, 0, 0)?;
        self.owner_origin = Some(origin);
        Ok(origin)
    }

    /// 读取 `WM_STATE` 与 `_NET_WM_STATE`，把窗口状态变化转成 [`WindowEvent`]。
    ///
    /// 为什么需要主动查询：X11 没有"窗口被最小化"的专用事件，`UnmapNotify`
    /// 也可能是被其它客户端取消映射；ICCCM 的 `WM_STATE` 才是权威来源。
    /// 最大化是 EWMH 概念，由窗口管理器写入 `_NET_WM_STATE`。
    ///
    /// 查询失败时不改变已上报状态，也不伪造事件。
    fn refresh_window_state(&mut self) {
        let Some(atoms) = self.window_state_atoms else {
            return;
        };
        let wm_state = match self
            .conn
            .get_property_all(self.wid, atoms.wm_state, 0, false, 64)
        {
            Ok((_, data)) if data.len() >= 4 => {
                Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
            }
            // 没有 WM_STATE（无窗口管理器或属性尚未写入）时仍然可以读 EWMH。
            Ok(_) => None,
            Err(error) => {
                eprintln!("[y901] X11 读取 WM_STATE 失败：{error}");
                return;
            }
        };
        let state = if wm_state == Some(3) {
            WindowState::Minimized
        } else {
            match self.read_net_wm_state(atoms) {
                Some(list) => crate::decode::window_state_from_properties(
                    wm_state,
                    &list,
                    atoms.maximized_vert,
                    atoms.maximized_horz,
                ),
                // 读取 EWMH 失败：保留已上报状态，不把"查询失败"当成 Normal。
                None => return,
            }
        };
        if state != self.reported_window_state {
            self.reported_window_state = state;
            self.pending_window_event(WindowEvent::StateChanged(state));
            if let Some(event) =
                lifecycle_suspend_transition(&mut self.suspended, state == WindowState::Minimized)
            {
                self.pending_window_events.push(event);
            }
        }
    }

    /// 读取 `_NET_WM_STATE` 原子列表；读取失败或类型不符返回 `None`。
    fn read_net_wm_state(&mut self, atoms: WindowStateAtoms) -> Option<Vec<u32>> {
        let data = match self
            .conn
            .get_property_all(self.wid, atoms.net_wm_state, 0, false, 1 << 14)
        {
            Ok((32, data)) => data,
            Ok(_) => return Some(Vec::new()),
            Err(error) => {
                eprintln!("[y901] X11 读取 _NET_WM_STATE 失败：{error}");
                return None;
            }
        };
        Some(
            data.chunks_exact(4)
                .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .collect(),
        )
    }

    /// 查询客户区左上角的根窗口坐标，变化时产生 [`WindowEvent::Moved`]。
    fn refresh_window_position(&mut self) {
        let origin = match self.conn.translate_coordinates(self.wid, self.root, 0, 0) {
            Ok(origin) => origin,
            Err(error) => {
                eprintln!("[y901] X11 查询窗口位置失败：{error}");
                return;
            }
        };
        let pos = (origin.0 as i32, origin.1 as i32);
        self.owner_origin = Some(origin);
        if self.reported_window_pos != Some(pos) {
            self.reported_window_pos = Some(pos);
            self.pending_window_event(WindowEvent::Moved { x: pos.0, y: pos.1 });
        }
    }

    /// 记录一条窗口事件；下一次 `wait_events` 先于平台事件交付。
    fn pending_window_event(&mut self, event: WindowEvent) {
        self.pending_window_events.push(RawEvent::Window { event });
    }

    /// 主窗口失焦后查询 X input focus 是否仍属于本窗口或本窗口的原生弹层。
    ///
    /// 弹层用独立连接设置焦点，因此主窗口只看到自己的 FocusOut；必须做一次
    /// `GetInputFocus` 才能区分“焦点进入本弹层”和“切到其他应用/根窗口”。
    fn input_focus_stays_in_window_checked(&mut self) -> Result<bool, String> {
        Ok(self.input_focus_target_checked()?.is_some())
    }

    /// 查询当前 X input focus 对应的 IME 上下文来源。
    ///
    /// `None` 表示焦点已经离开本窗口；`Some(Main/Popup)` 用于区分一次
    /// FocusOut 是真正离开该上下文，还是 grab/瞬态焦点回弹造成的旧事件。
    fn input_focus_target_checked(&mut self) -> Result<Option<ImeTarget>, String> {
        let state = self.conn.get_input_focus()?;
        if state.focus == self.wid {
            return Ok(Some(ImeTarget::Main));
        }
        Ok(self
            .popup_surfaces
            .iter()
            .find(|entry| entry.surface.wid() == state.focus)
            .map(|entry| ImeTarget::Popup(entry.id().to_string())))
    }

    /// 向窗口管理器发送 EWMH `_NET_ACTIVE_WINDOW`，并同步检出协议错误。
    fn request_net_active_window(&mut self) -> Result<(), String> {
        let atom = intern(&mut self.conn, b"_NET_ACTIVE_WINDOW")?;
        let event = crate::encode::encode_net_active_window_event(self.wid, atom);
        // SubstructureRedirectMask = 1<<20, SubstructureNotifyMask = 1<<19
        self.conn.send(&crate::encode::encode_send_event(
            self.root,
            (1 << 20) | (1 << 19),
            &event,
        ))?;
        self.conn.flush()?;
        let errors = self.conn.sync()?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("EWMH _NET_ACTIVE_WINDOW 发送失败：{errors:?}"))
        }
    }

    /// 判断本帧的 IME anchor 是否可以安全提交。
    ///
    /// - owner 必须与 `focus_owner` 一致；
    /// - owner 是原生层时必须已有对应表面；表面已被外部销毁时等待下一帧；
    /// - owner 是下层 Overlay 时仍可用同帧 layer 矩形换算，不要求它出现在
    ///   原生后缀中。
    fn ime_anchor_ready(&self, frame: &NativePopupFrame, anchor: &PopupImeAnchor) -> bool {
        let Some(focus_owner) = frame.focus_owner.as_ref() else {
            return false;
        };
        if focus_owner != &anchor.owner {
            return false;
        }
        match &anchor.owner {
            PopupFocusOwner::Main => transition_ime_anchor(
                Some(anchor),
                frame.focus_owner.as_ref(),
                frame.generation,
                None,
            )
            .is_some(),
            PopupFocusOwner::Popup(id) => {
                let Some(layer) = frame.layers.iter().find(|layer| &layer.id == id) else {
                    return false;
                };
                if !layer.native {
                    return true;
                }
                let Some(entry) = self.popup_surfaces.find(id) else {
                    return false;
                };
                // 同一快照的 generation 必须与表面登记一致；若只是 IME anchor
                // 让 generation 前进，表面仍在表内，按同帧 owner-local 坐标
                // 提交是安全的——屏幕位置统一由当前主窗口 origin 换算，
                // 不依赖表面要到 render 才更新的缓存 pos。
                if frame.generation == Some(entry.generation) {
                    transition_ime_anchor(
                        Some(anchor),
                        frame.focus_owner.as_ref(),
                        frame.generation,
                        Some((id.as_str(), entry.generation)),
                    )
                    .is_some()
                } else {
                    true
                }
            }
        }
    }

    /// 确认焦点离开主窗口与当前原生弹层后，走既有 `after_frame` 消控通路。
    ///
    /// 这里只置一次性标记，不直接改树或销毁表面；`after_frame` 会调用
    /// `UiTree::close_native_popups()`，随后渲染阶段统一释放焦点、抓取和 XID。
    /// 重复 FocusOut/外部失焦必须幂等。
    fn request_native_popup_dismiss_on_external_focus_loss(&mut self, out: &mut Vec<RawEvent>) {
        let was_ime_focused = self.ime_focused;
        if was_ime_focused {
            self.focus_out_active_ime();
            self.ime_focused = false;
        }
        // 窗口级失焦后，旧上下文的已排队文本不能再插入。
        self.ime_epoch.advance();
        // 只在真正发生 IME 失焦的那一次投递：本函数在“焦点不在窗口内”
        // 的每一轮轮询都会被调用，无条件投递会让控件每帧重绘。
        // 窗口失焦不经过控件级 `Focus(false)`，IBus 的 Reset 也只清自己
        // 的预编辑串；必须显式给一条空 `Compose` 才能清掉控件 preedit。
        if was_ime_focused {
            out.push(RawEvent::ImePreedit {
                preedit: y901_ui::Composition::empty(),
                epoch: self.ime_epoch.current(),
            });
        }
        // 外部失焦收不到 KeyRelease，清掉按下位与 Compose 待定序列，避免
        // 回来后首次按键被误判 repeat，或死键序列跨窗口泄漏。
        self.reset_key_input_state();
        out.extend(self.xinput2_touch.cancel_all());
        self.request_pointer_capture_lost();
        self.dismiss_native_popups = true;
        if let Some(event) = lifecycle_transition(&mut self.active, false) {
            out.push(event);
        }
    }

    /// 当前生效的缩放比（诊断/测试用）。
    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    /// 最近一次运行期缩放更新失败原因；成功或检测到无需更新后清空。
    #[doc(hidden)]
    pub fn last_scale_error(&self) -> Option<&str> {
        self.scale_error.as_deref()
    }

    /// 配置请求结果是否已无法确认（测试/诊断用）。
    #[doc(hidden)]
    pub fn state_uncertain_for_test(&self) -> bool {
        self.state_uncertain
    }

    /// 最近一次属性更新是否可能只被 X server 部分接受（诊断/测试用）。
    #[doc(hidden)]
    pub fn window_attributes_unknown_for_test(&self) -> bool {
        self.window_attributes_unknown
    }

    /// 应用一次窗口属性增量。
    pub fn apply_window_attributes_runtime(
        &mut self,
        update: WindowAttributes,
    ) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法更新属性".to_string());
        }
        update.validate()?;
        let merged = self.window_attributes.merged(update);
        merged.validate()?;

        // 连续更新在 X server 回 ConfigureNotify 之前发生时，必须以最近一次
        // **已请求**的尺寸为基准，而不是仍停在旧值的 width/height。
        let current = self
            .pending_client_size
            .map(|pending| pending.target)
            .unwrap_or((self.width, self.height));
        let (target_w, target_h) =
            constrained_client_size(merged, current.0 as u32, current.1 as u32, self.dpi_scale)?;
        let target = (target_w, target_h);
        let size_changed = target != current;
        let payload =
            x11_size_hints_payload(merged, target_w as u32, target_h as u32, self.dpi_scale)?;
        let position = if update.position().is_some() {
            merged
                .position()
                .map(|position| x11_position_i16(position, self.dpi_scale))
                .transpose()?
        } else {
            None
        };

        // 先完成所有可失败的 atom/属性换算，再发出任何会改变窗口状态的请求。
        // X11 没有多请求事务；但它至少不能出现“已经移动窗口后才发现参数非法”。
        let property = intern(&mut self.conn, b"WM_NORMAL_HINTS")?;
        let type_atom = intern(&mut self.conn, b"WM_SIZE_HINTS")?;
        let mut net_request = None;
        if let Some((x, y)) = position {
            if let Ok(atom) = intern(&mut self.conn, b"_NET_MOVERESIZE_WINDOW") {
                if select_position_transport(net_wm_supports(&mut self.conn, self.root, atom))
                    == PositionTransport::NetMoveResizeWindow
                {
                    // 有 WM 时把 move+resize 合并为一条 EWMH 消息，避免位置和
                    // 尺寸被两个独立请求分别调度。无 WM 时下面的 ConfigureWindow
                    // 同样会把所有变更字段放进同一条 core 请求。
                    let size = size_changed.then_some((target_w as u32, target_h as u32));
                    let event = crate::encode::client_message_event(
                        self.wid,
                        atom,
                        net_moveresize_data(Some((x, y)), size),
                    );
                    net_request = Some(crate::encode::encode_send_event(
                        self.root,
                        (1 << 20) | (1 << 19),
                        &event,
                    ));
                }
            }
        }

        let property_request = encode_change_property(
            self.wid,
            property,
            type_atom,
            32,
            PropMode::Replace,
            &payload,
        );
        // EWMH 成功接管几何时不再发 ConfigureWindow；否则把位置和尺寸合并成
        // 一条 core 请求。这样两种传输路径下都不会把 move 和 resize 拆开。
        let configure = if net_request.is_none() {
            let mut configure = Vec::new();
            if let Some((x, y)) = position {
                configure.push((ConfigureMask::X, x as i32 as u32));
                configure.push((ConfigureMask::Y, y as i32 as u32));
            }
            if size_changed {
                configure.push((ConfigureMask::Width, target_w as u32));
                configure.push((ConfigureMask::Height, target_h as u32));
            }
            (!configure.is_empty()).then(|| encode_configure_window(self.wid, &configure))
        } else {
            None
        };

        // 从第一批写入开始，X11 就可能已经部分接受；先丢原点缓存。即使随后
        // send/flush/sync 失败，后续浮层坐标也不会继续用可能已移动的旧原点。
        self.owner_origin = None;
        let mut geometry_sequence = None;
        let apply_result = (|| -> Result<(), String> {
            self.conn.send(&property_request)?;
            if let Some(request) = net_request.as_deref().or(configure.as_deref()) {
                self.conn.send(request)?;
                geometry_sequence = Some(self.conn.sequence());
            }
            self.conn.flush()?;
            let errors = self.conn.sync()?;
            if errors.is_empty() {
                Ok(())
            } else {
                Err(format!("{errors:?}"))
            }
        })();

        match apply_result {
            Ok(()) => {
                self.window_attributes = merged;
                self.window_attributes_unknown = false;
                if size_changed {
                    self.pending_client_size = Some(PendingClientSize {
                        target,
                        floor_sequence: geometry_sequence
                            .expect("size_changed implies a geometry request"),
                    });
                }
                Ok(())
            }
            Err(error) => {
                let attempted_size = size_changed.then(|| {
                    // 几何请求写失败时没有递增序列号；使用下一个序列号作为保守
                    // 栅栏，避免请求前排队的事件被误当成“已处理本次请求”。
                    let floor_sequence =
                        geometry_sequence.unwrap_or_else(|| self.conn.sequence().wrapping_add(1));
                    (target, floor_sequence)
                });
                record_window_attribute_apply_failure(
                    &mut self.window_attributes,
                    &mut self.window_attributes_unknown,
                    &mut self.owner_origin,
                    &mut self.pending_client_size,
                    merged,
                    attempted_size,
                );
                Err(format!(
                    "应用 X11 窗口属性失败：{error}\
                     （X11 请求非事务性，可能已部分应用；本地快照已标记为不确定）"
                ))
            }
        }
    }

    /// 检查桌面设置是否改了缩放；改了就地重建。
    ///
    /// 返回 `Some((w, h))` 表示**窗口客户区已按新缩放调整**，调用方应据此重排
    /// （`wait_events` 会把它并成一个 `RawEvent::Resize`）。
    ///
    /// 更新顺序是：先在局部构造新软后端；随后发送 `ConfigureWindow` 并用
    /// `sync()` 确认 X server 接受；只有两步都成功后才提交本地尺寸/缩放。
    /// 失败时保留旧软后端、旧尺寸和旧缩放，不产生 `Resize`，并恢复重建工厂
    /// 供下一轮轮询重试。
    ///
    /// 为什么是"轮询"而不是 `PropertyNotify`：XSettings 的键值在别人窗口的属性上，
    /// 要订阅它的变化得给陌生窗口选 `PropertyChangeMask` 并新增 `PropertyNotify`
    /// 解码；轮询一次/秒的成本是两个小请求（InternAtom + GetProperty），
    /// 比这条链路的维护成本低得多，也不会因为漏事件而永久停在旧缩放。
    pub fn refresh_scale_now(&mut self) -> Option<(u16, u16)> {
        // 先把闭包**取出来**：否则 `self.rescale` 的可变借用会与 `self.conn` 冲突。
        let mut factory = self.rescale.take()?;
        self.scale_error = None;
        let info = self.conn.info().clone();
        let xsettings = read_xsettings(&mut self.conn, 0);
        let xft_dpi = read_xft_dpi(&mut self.conn, info.root);
        // 与启动路径保持同一优先级：XRandR 活动输出的物理 DPI 要在屏幕毫米
        // 估算之前参与；多输出时再用主窗口原点选出所在输出，避免猜屏。
        let outputs = {
            #[cfg(test)]
            {
                self.output_dpis_override
                    .clone()
                    .unwrap_or_else(|| self.conn.active_output_dpis().unwrap_or_default())
            }
            #[cfg(not(test))]
            {
                self.conn.active_output_dpis().unwrap_or_default()
            }
        };
        let window_origin = if outputs.len() > 1 {
            self.current_owner_origin().ok()
        } else {
            None
        };
        let new_scale =
            dpi_scale_with_output_origin(&info, xsettings, xft_dpi, Some(&outputs), window_origin);
        if (new_scale - self.dpi_scale).abs() <= 0.01 {
            self.rescale = Some(factory);
            return None;
        }
        // 保持**逻辑尺寸**不变：物理 = round(旧物理 × 新缩放 / 旧缩放)。
        let old_scale = self.dpi_scale;
        let (old_w, old_h) = (self.width, self.height);
        let ratio = new_scale / old_scale;
        let (nw, nh) = match scaled_physical_size((old_w, old_h), ratio) {
            Ok(size) => size,
            Err(error) => {
                return self
                    .fail_scale_update(factory, format!("缩放变化后的窗口尺寸不可用：{error}"));
            }
        };
        let old_hints = match encode_x11_size_hints(
            &mut self.conn,
            self.wid,
            self.window_attributes,
            old_w as u32,
            old_h as u32,
            old_scale,
        ) {
            Ok(packet) => packet,
            Err(error) => {
                return self
                    .fail_scale_update(factory, format!("缩放前校验窗口尺寸约束失败：{error}"));
            }
        };
        let new_hints = match encode_x11_size_hints(
            &mut self.conn,
            self.wid,
            self.window_attributes,
            nw as u32,
            nh as u32,
            new_scale,
        ) {
            Ok(packet) => packet,
            Err(error) => {
                return self
                    .fail_scale_update(factory, format!("缩放后窗口尺寸约束不可用：{error}"));
            }
        };
        let soft = match factory(new_scale) {
            Ok(soft) => soft,
            Err(error) => {
                return self
                    .fail_scale_update(factory, format!("缩放变化后重建光栅器失败：{error}"));
            }
        };
        if soft.width() != nw as u32 || soft.height() != nh as u32 {
            let error = format!(
                "缩放工厂返回的缓冲尺寸 {}x{} 与目标客户区 {nw}x{nh} 不一致",
                soft.width(),
                soft.height()
            );
            drop(soft);
            return self.fail_scale_update(factory, error);
        }

        #[cfg(test)]
        let configure_wid = self.scale_configure_wid_override.take().unwrap_or(self.wid);
        #[cfg(not(test))]
        let configure_wid = self.wid;
        let pkt = crate::encode::encode_configure_window(
            configure_wid,
            &[
                (crate::encode::ConfigureMask::Width, nw as u32),
                (crate::encode::ConfigureMask::Height, nh as u32),
            ],
        );
        let floor_sequence = self.conn.sequence().wrapping_add(1);
        // 先更新 WM_NORMAL_HINTS，再发 ConfigureWindow：窗口管理器会按
        // ConfigureRequest 到达时的当前约束判断请求。若反过来，固定尺寸或
        // 旧 max_size 会把这次缩放后的尺寸先夹回旧值，后面的提示更新也不会
        // 自动补一次 resize。
        if let Some(hints) = new_hints.as_deref() {
            if let Err(error) = self.conn.send(hints) {
                return self.fail_scale_update_uncertain(
                    factory,
                    format!("缩放后发送窗口尺寸约束失败，连接状态不确定：{error}"),
                );
            }
        }
        if let Err(error) = self.conn.send(&pkt) {
            return self.fail_scale_update_uncertain(
                factory,
                format!("缩放后发送窗口尺寸请求失败，连接状态不确定：{error}"),
            );
        }
        if let Err(error) = self.conn.flush() {
            return self.fail_scale_update_uncertain(
                factory,
                format!("缩放请求 flush 失败，连接状态不确定：{error}"),
            );
        }
        let sync_errors = match self.conn.sync() {
            Ok(errors) => errors,
            Err(error) => {
                return self.fail_scale_update_uncertain(
                    factory,
                    format!("缩放后无法确认 X server 最新窗口状态：{error}"),
                );
            }
        };
        let (transaction_errors, unrelated_errors) =
            partition_scale_sync_errors(sync_errors, floor_sequence);
        self.note_main_poll_errors(&unrelated_errors);
        if !transaction_errors.is_empty() {
            let mut error =
                format!("缩放后 X server 拒绝窗口尺寸/约束请求：{transaction_errors:?}");
            if let Err(rollback_error) =
                self.rollback_scale_configure(old_w, old_h, old_hints.as_deref())
            {
                error.push_str("；回滚旧尺寸失败：");
                error.push_str(&rollback_error);
                return self.fail_scale_update_uncertain(factory, error);
            }
            return self.fail_scale_update(factory, error);
        }

        // X server 已确认 ConfigureWindow；从这里开始才提交本地状态。
        // 重建配方捕获的是启动主题；先恢复当前主题再提交，避免一次 DPI
        // 变化把已跟随系统的配色悄悄退回启动值。
        let current_theme = *self.soft.theme();
        self.soft = soft;
        if let Err(error) = self.soft.set_theme(current_theme) {
            eprintln!("[y901] X11 缩放重建后恢复主题失败：{error}");
        }
        self.dpi_scale = new_scale;
        // 缩放已提交（字体引擎与软后端都按新 scale 重建），此时才对外声明。
        self.pending_scale_event = Some(new_scale);
        // 新 SoftBackend 拥有新的 FontContext；即使旧缓存使用 legacy revision，
        // 也不能在本路径上冒误命中风险。真正的 UiTree 清理推迟到 relayout。
        self.layout_cache_invalidation_pending = true;
        // 已有弹层用的是旧缩放下的字体引擎；必须先销毁，让 render 阶段
        // 用新 dpi_scale 重新走 soft_factory。只 resize 缓冲会让字号/度量错位。
        self.drop_all_native_popup_surfaces();
        self.popup_applied_generation = None;
        self.popup_applied_id = None;
        self.pointer_refresh_pending = true;
        if let Some(gpu) = self.gpu.as_mut() {
            // 新字体引擎的图集内容与旧纹理无关；主题/视口也按新配方同步。
            gpu.mark_font_rebuilt();
        }
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.set_theme(*self.soft.theme());
            scene.set_viewport(nw as u32, nh as u32);
        }
        // 尺寸变了 → 旧共享内存段与新缓冲不匹配。**先让服务端 detach 再丢弃**，
        // 然后立刻按新尺寸建一段新的：否则后面每一帧都退化成分块 PutImage
        // （画面正确，但改一次缩放就永久丢掉 SHM 快路径，白白慢了）。
        self.rebuild_shm(nw, nh);
        // 记住旧尺寸：接下来可能还会收到**旧尺寸**的 ConfigureNotify，必须忽略一次。
        self.stale_configure.set(Some((old_w, old_h)));
        // 缩放比例变化后，旧的“已请求尺寸”属于旧物理 pixel 口径。
        self.pending_client_size = None;
        self.width = nw;
        self.height = nh;
        self.rescale = Some(factory);
        eprintln!("[y901] X11 缩放变化：{old_scale:.2} → {new_scale:.2}，客户区 → {nw}x{nh}");
        Some((nw, nh))
    }

    fn fail_scale_update(&mut self, factory: RescaleFactory, error: String) -> Option<(u16, u16)> {
        self.scale_error = Some(error.clone());
        // 失败后仍保留工厂：下一次 DPI 轮询继续尝试，而不是永久停在旧缩放。
        self.rescale = Some(factory);
        eprintln!(
            "[y901] X11 缩放更新失败：{error}（保持 {:.2} 与旧缓冲）",
            self.dpi_scale
        );
        None
    }

    fn fail_scale_update_uncertain(
        &mut self,
        factory: RescaleFactory,
        error: String,
    ) -> Option<(u16, u16)> {
        self.scale_error = Some(error.clone());
        self.rescale = Some(factory);
        self.mark_state_uncertain(&error);
        None
    }

    /// 检查系统字体签名是否变化；变化时原子替换软后端。
    ///
    /// 返回 `Some((w, h))` 表示已替换为按新字体建好的软后端，且需要按当前
    /// 客户区强制重排/重绘（`wait_events` 会合成一个同尺寸 `Resize`）。
    /// 尺寸、缩放、窗口属性与主题均保持不变；任何失败都保留旧软后端、旧字体
    /// 上下文与旧主题，并恢复工厂供下一轮节流轮询重试。
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn refresh_fonts_now(&mut self) -> Option<(u16, u16)> {
        let mut factory = self.font_refresh.take()?;
        let width = self.soft.width();
        let height = self.soft.height();
        let theme = *self.soft.theme();
        let scale = self.dpi_scale;
        let soft = match factory(width, height, scale, theme) {
            Ok(Some(soft)) => soft,
            Ok(None) => {
                self.font_refresh = Some(factory);
                self.font_refresh_error = None;
                return None;
            }
            Err(error) => {
                self.font_refresh = Some(factory);
                self.record_font_refresh_failure(format!("重建软后端失败：{error}"));
                return None;
            }
        };
        if let Err(error) =
            Self::validate_rebuilt_soft(&soft, width, height, scale, theme, "字体热刷新工厂")
        {
            self.font_refresh = Some(factory);
            self.record_font_refresh_failure(error);
            return None;
        }
        self.install_replaced_soft(soft, theme);
        self.font_refresh = Some(factory);
        self.font_refresh_error = None;
        eprintln!(
            "[y901] X11 系统字体已热刷新：保持 {width}x{height}（scale={scale:.2}），将整树重排重绘"
        );
        Some((self.width, self.height))
    }

    /// 校验运行期重建出的软后端仍与当前视口、缩放和主题一致。
    fn validate_rebuilt_soft(
        soft: &SoftBackend,
        width: u32,
        height: u32,
        scale: f32,
        theme: Theme,
        factory_name: &str,
    ) -> Result<(), String> {
        if soft.width() != width || soft.height() != height {
            return Err(format!(
                "{factory_name}返回的缓冲尺寸 {}x{} 与当前缓冲 {width}x{height} 不一致",
                soft.width(),
                soft.height()
            ));
        }
        if *soft.theme() != theme {
            return Err(format!("{factory_name}未保留当前主题"));
        }
        if !soft.dpi_scale().is_finite() || (soft.dpi_scale() - scale).abs() > 0.01 {
            return Err(format!(
                "{factory_name}返回的缩放 {} 与当前缩放 {scale} 不一致",
                soft.dpi_scale()
            ));
        }
        Ok(())
    }

    /// 提交已校验的新软后端，并同步图集、布局缓存与原生弹层生命周期。
    fn install_replaced_soft(&mut self, soft: SoftBackend, theme: Theme) {
        let width = soft.width();
        let height = soft.height();
        // 尺寸/缩放/窗口属性均未变化；只有软后端（及其字体上下文/图集）被替换。
        self.soft = soft;
        // 新字体度量可能改变折行与控件尺寸：下一次 relayout 必须清空布局缓存，
        // 按当前视口完整重排并整树失效。
        self.layout_cache_invalidation_pending = true;
        // 原生弹层持有旧字体引擎；销毁后由下一次渲染按新字体配方重建。
        self.drop_all_native_popup_surfaces();
        self.popup_applied_generation = None;
        self.popup_applied_id = None;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.mark_font_rebuilt();
        }
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.set_theme(theme);
            scene.set_viewport(width, height);
        }
    }

    /// 原子切换逻辑字体：失败时保留旧字体、旧软后端与后续重建配方。
    fn set_font_inner(&mut self, font: &FontConfig) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法切换字体".to_string());
        }
        if font.family().trim().is_empty() {
            return Err("字体族名不能为空".to_string());
        }
        if !font.size().is_finite() || font.size() <= 0.0 {
            return Err(format!("字体字号必须为有限正数，实际为 {}", font.size()));
        }
        let mut factory = self
            .font_change
            .take()
            .ok_or_else(|| "X11 后端未注入字体切换配方".to_string())?;
        let width = self.soft.width();
        let height = self.soft.height();
        let theme = *self.soft.theme();
        let scale = self.dpi_scale;
        let soft = match factory(width, height, scale, theme, font) {
            Ok(soft) => soft,
            Err(error) => {
                self.font_change = Some(factory);
                return Err(format!("重建字体软后端失败：{error}"));
            }
        };
        if let Err(error) =
            Self::validate_rebuilt_soft(&soft, width, height, scale, theme, "字体切换工厂")
        {
            self.font_change = Some(factory);
            return Err(error);
        }
        self.install_replaced_soft(soft, theme);
        *self.font_config.borrow_mut() = font.clone();
        self.font_change = Some(factory);
        self.font_refresh_error = None;
        eprintln!(
            "[y901] X11 字体已切换：family={} size={}（保持 {width}x{height}，scale={scale:.2}）",
            font.family(),
            font.size()
        );
        Ok(())
    }

    /// 记录热刷新失败，并对重复失败去重日志（仍保留诊断并允许下一轮重试）。
    fn record_font_refresh_failure(&mut self, error: String) {
        let is_new = self.font_refresh_error.as_deref() != Some(error.as_str());
        if is_new {
            eprintln!("[y901] X11 系统字体热刷新失败：{error}（保持旧字体与旧缓冲）");
        }
        self.font_refresh_error = Some(error);
    }

    /// 请求可能已部分到达服务器、又无法同步确认时，禁止继续使用本地旧状态。
    fn mark_state_uncertain(&mut self, error: &str) {
        self.state_uncertain = true;
        self.forced_close = true;
        self.terminated = true;
        eprintln!("[y901] X11 窗口状态不确定：{error}（已请求安全关闭）");
    }

    /// `ConfigureWindow` 已发出但同步阶段发现 X11 错误时，尽力把客户区恢复到旧尺寸。
    ///
    /// 本地状态始终保持在旧口径；这里只降低“服务器实际尺寸已变但本地未提交”的窗口期。
    fn rollback_scale_configure(
        &mut self,
        old_w: u16,
        old_h: u16,
        old_hints: Option<&[u8]>,
    ) -> Result<(), String> {
        let packet = crate::encode::encode_configure_window(
            self.wid,
            &[
                (crate::encode::ConfigureMask::Width, old_w as u32),
                (crate::encode::ConfigureMask::Height, old_h as u32),
            ],
        );
        let floor_sequence = self.conn.sequence().wrapping_add(1);
        // 回滚也必须先恢复旧约束：否则当前仍生效的新 min/max（尤其固定尺寸）
        // 会先把旧尺寸的 ConfigureWindow 夹回去。
        if let Some(hints) = old_hints {
            self.conn.send(hints)?;
        }
        self.conn.send(&packet)?;
        self.conn.flush()?;
        let errors = self.conn.sync()?;
        let (transaction_errors, unrelated_errors) =
            partition_scale_sync_errors(errors, floor_sequence);
        self.note_main_poll_errors(&unrelated_errors);
        if transaction_errors.is_empty() {
            Ok(())
        } else {
            Err(format!("X server 返回 {transaction_errors:?}"))
        }
    }

    /// 按新尺寸重建 MIT-SHM 段；失败就静默回退到分块 PutImage（不影响正确性）。
    ///
    /// 两步都必要：
    /// 1. 先发 `ShmDetach` 让**服务端**放开旧段 —— 只 drop 本地 `ShmSegment`
    ///    （shmdt + IPC_RMID）会让段在服务端还附着时"标记删除"，直到连接关闭才真正回收；
    /// 2. 用**新的 XID**（`shm_slot` 轮转）建新段，避免与仍被附着的旧 XID 撞车。
    fn rebuild_shm(&mut self, w: u16, h: u16) {
        if let Some(old) = self.shm.take() {
            if let Err(e) = self
                .conn
                .send(&crate::encode::encode_shm_detach(old.major, old.seg_id))
                .and_then(|()| self.conn.flush())
            {
                eprintln!("[y901] 缩放后 ShmDetach 失败：{e}（旧段靠连接关闭回收）");
            } else if let Ok(errs) = self.conn.sync() {
                if !errs.is_empty() {
                    eprintln!("[y901] 缩放后 ShmDetach 报错：{errs:?}");
                }
            }
            drop(old);
        }
        let base = self.conn.info().resource_id_base;
        let slot = SHM_SLOT_FIRST + (self.shm_slot - SHM_SLOT_FIRST) % SHM_SLOT_COUNT;
        self.shm_slot = SHM_SLOT_FIRST + (slot - SHM_SLOT_FIRST + 1) % SHM_SLOT_COUNT;
        match try_enable_shm(&mut self.conn, base | slot, w, h, self.depth) {
            Ok(Some(state)) => self.shm = Some(state),
            Ok(None) => {
                // 服务器不支持 / Y901_NO_SHM：保持 None，present 走 PutImage。
            }
            Err(e) => eprintln!("[y901] 缩放后重建 SHM 段失败：{e}（回退 PutImage）"),
        }
    }

    /// 当前是否在用 MIT-SHM 快路径（诊断 / 测试用）。
    pub fn shm_active(&self) -> bool {
        self.shm.is_some()
    }

    /// 光栅器尺寸与窗口客户区对齐（启动后由 [`WindowBackend::relayout`] 调用）。
    /// **装上输入法客户端**（IBus 连接成功时由 runtime 调用）。
    ///
    /// 传 `NoIme` 即关闭 IME，与没有 IME 的行为完全一致。
    pub fn set_ime(&mut self, ime: Box<dyn crate::ime::ImeClient>) {
        if self.ime_focused {
            self.focus_out_active_ime();
        }
        self.reset_compose_pending();
        self.ime = ime;
        self.ime_focused = false;
        self.last_ime_owner = None;
        self.active_ime_target = ImeTarget::Main;
        self.ime_epoch.advance();
        // 窗口可能在 IME 安装前就已经获得 FocusIn（WM 自动聚焦，或运行时热替换
        // IME）。此后不会凭空再收到一次 FocusIn；若当前 X input focus 仍属于本
        // 窗口/其原生弹层，必须立刻补一次 focus_in，否则 IME 会一直以为失焦。
        if self.input_focus_stays_in_window_checked().unwrap_or(false) {
            self.focus_in_active_ime();
            self.ime_focused = true;
        }
    }

    /// 安装原生弹层独立 IME 上下文工厂。
    ///
    /// 安装后每个新建原生表面拥有自己的 InputContext；焦点/按键/候选和
    /// Commit/Preedit 只走当前 owner。未安装时保留旧单上下文行为，供
    /// 不涉及 IME 的测试替身使用。
    pub fn set_popup_ime_factory(&mut self, factory: PopupImeFactory) {
        self.popup_ime_factory = Some(factory);
        self.popup_ime_isolated = true;
    }

    /// 当前输入法客户端是否真的可用。
    pub fn ime_available(&self) -> bool {
        self.ime.available()
    }

    /// 当前窗口是否已向 IME 声明键盘焦点（诊断/测试用）。
    pub fn ime_focused(&self) -> bool {
        self.ime_focused
    }

    /// 当前原生表面持有的独立 IME 上下文数量（诊断/测试用）。
    #[doc(hidden)]
    pub fn native_popup_ime_context_count_for_test(&self) -> usize {
        self.popup_surfaces
            .iter()
            .filter(|entry| entry.ime.is_some())
            .count()
    }

    /// 指定原生层是否有可用的独立 IME 上下文（诊断/测试用）。
    #[doc(hidden)]
    pub fn native_popup_ime_available_for_id_for_test(&self, id: &str) -> bool {
        self.popup_surfaces
            .find(id)
            .is_some_and(|entry| entry.ime.is_some())
    }

    /// 当前帧应使用的 IME 上下文。
    ///
    /// 非隔离兼容模式始终使用主上下文；隔离模式下，只有 `focus_owner`
    /// 对应的原生层存在独立上下文时才路由到它。下层 Overlay 仍由主窗口
    /// 绘制，因此继续使用主上下文。owner 指向原生层但上下文缺失时返回
    /// `Unavailable`，不能把输入串给主窗口。
    fn ime_target_for_frame(&self, frame: &NativePopupFrame) -> ImeTarget {
        if !self.popup_ime_isolated {
            return ImeTarget::Main;
        }
        let Some(owner) = frame.focus_owner.as_ref() else {
            return ImeTarget::Main;
        };
        match owner {
            PopupFocusOwner::Main => ImeTarget::Main,
            PopupFocusOwner::Popup(id) => {
                let Some(layer) = frame.layers.iter().find(|layer| &layer.id == id) else {
                    return ImeTarget::Unavailable;
                };
                if !layer.native {
                    return ImeTarget::Main;
                }
                self.popup_surfaces
                    .find(id)
                    .filter(|entry| {
                        entry.ime.is_some() && entry.surface.keyboard_focus_registered()
                    })
                    .map_or(ImeTarget::Unavailable, |_| ImeTarget::Popup(id.clone()))
            }
        }
    }

    /// 丢弃指定上下文的已排队事件；用于 owner 切换时阻断旧 Commit/Preedit。
    fn discard_ime_target_events(&mut self, target: &ImeTarget) {
        match target {
            ImeTarget::Main => {
                let _ = self.ime.take_events();
            }
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        let _ = ime.take_events();
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    fn focus_out_active_ime(&mut self) {
        let target = self.active_ime_target.clone();
        match &target {
            ImeTarget::Main => {
                self.ime.reset();
                self.ime.focus_out();
                let _ = self.ime.take_events();
            }
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        ime.reset();
                        ime.focus_out();
                        let _ = ime.take_events();
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    fn focus_in_active_ime(&mut self) {
        let target = self.active_ime_target.clone();
        self.discard_ime_target_events(&target);
        match &target {
            ImeTarget::Main => {
                self.ime.focus_in();
            }
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        ime.focus_in();
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    /// 同一 InputContext 内的控件焦点变化：取消旧组字并丢掉已排队文本，
    /// 但不发送 FocusOut/FocusIn。窗口级焦点由 Focus 事件路径单独管理。
    fn reset_ime_after_focus_change(&mut self) {
        let target = self.active_ime_target.clone();
        self.reset_ime_target_after_focus_change(&target);
    }

    /// 焦点事件只允许清理**事件来源**的上下文。
    ///
    /// 原生弹层在 render 阶段可能已经切换了 `active_ime_target`，而主连接或
    /// 旧弹层连接中的 FocusOut 仍会在下一次 poll 才被读到。若此时按当前
    /// target 清理，就会把新 owner 刚到达的 Commit/Preedit 一并丢掉。
    fn reset_ime_source_after_focus_change(&mut self, source: &ImeTarget) {
        let target = if self.popup_ime_isolated {
            source.clone()
        } else {
            ImeTarget::Main
        };
        self.reset_ime_target_after_focus_change(&target);
    }

    fn reset_ime_target_after_focus_change(&mut self, target: &ImeTarget) {
        // 控件/窗口焦点变化放弃未完成的 dead key 序列；保留物理键的 release
        // 抑制状态，避免按住 dead key 时产生没有 KeyDown 的孤立 KeyUp。
        self.reset_compose_pending();
        self.discard_ime_target_events(target);
        match target {
            ImeTarget::Main => self.ime.reset(),
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        ime.reset();
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    /// owner 切换是单点状态机：旧上下文先 FocusOut，新上下文先清旧队列再
    /// FocusIn。稳定帧完全无操作，避免重复 Reset/Focus。
    fn set_active_ime_target(&mut self, target: ImeTarget) {
        if !self.popup_ime_isolated {
            self.active_ime_target = ImeTarget::Main;
            return;
        }
        if target == self.active_ime_target {
            return;
        }
        if self.ime_focused {
            self.focus_out_active_ime();
        }
        self.active_ime_target = target;
        self.reset_compose_pending();
        // 新旧 owner 的事件绝不能共享世代，尤其是旧弹层上下文在 Drop 前已经
        // 投递到 channel 的 Commit/Preedit。
        self.ime_epoch.advance();
        if self.ime_focused {
            self.focus_in_active_ime();
        }
    }

    fn sync_ime_target_for_frame(&mut self, frame: &NativePopupFrame) {
        let target = self.ime_target_for_frame(frame);
        self.set_active_ime_target(target);
    }

    /// 只把当前 owner 的已到达事件并入主事件流。
    ///
    /// 非隔离兼容模式沿用 M1 单上下文；隔离模式下非活动上下文的事件
    /// 保留在各自队列中，切回时先丢弃，绝不跨层提交。
    fn push_active_ime_events(&mut self, out: &mut Vec<RawEvent>) {
        let epoch = self.ime_epoch.current();
        if !self.popup_ime_isolated {
            push_ime_events(&mut self.ime, out, epoch);
            return;
        }
        match &self.active_ime_target {
            ImeTarget::Main => push_ime_events(&mut self.ime, out, epoch),
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        push_ime_events(ime, out, epoch);
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    fn set_ime_cursor_on_target(&mut self, target: &ImeTarget, x: i32, y: i32, w: i32, h: i32) {
        match target {
            ImeTarget::Main => self.ime.set_cursor_location(x, y, w, h),
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        ime.set_cursor_location(x, y, w, h);
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    fn set_ime_surrounding_on_target(
        &mut self,
        target: &ImeTarget,
        snapshot: Option<&TextStoreSnapshot>,
    ) {
        match target {
            ImeTarget::Main => self.ime.set_surrounding_text(snapshot),
            ImeTarget::Popup(id) => {
                if let Some(entry) = self.popup_surfaces.find_mut(id) {
                    if let Some(ime) = entry.ime.as_mut() {
                        ime.set_surrounding_text(snapshot);
                    }
                }
            }
            ImeTarget::Unavailable => {}
        }
    }

    /// 只读光栅器（命令行工具 / 测试用）。
    pub fn soft(&self) -> &SoftBackend {
        &self.soft
    }

    /// 可变光栅器（启动时按真实字体/主题建树后 `tree.layout` 需要它）。
    pub fn soft_mut(&mut self) -> &mut SoftBackend {
        &mut self.soft
    }

    /// 首帧懒初始化 EGL/GLES3；瞬态失败按有界退避重试，永久禁用配置直接回退 CPU。
    fn ensure_gpu(&mut self) -> bool {
        if self.gpu.is_some() {
            return true;
        }
        let now = Instant::now();
        if !self.gpu_runtime.attempt_allowed(now) {
            return false;
        }
        if std::env::var_os("Y901_FORCE_SOFT").is_some() {
            eprintln!("[y901] X11 GPU 已禁用（Y901_FORCE_SOFT）");
            self.gpu_runtime.disable();
            self.gpu_error = Some("Y901_FORCE_SOFT".to_string());
            return false;
        }
        let theme = *self.soft.theme();
        let (width, height) = (self.soft.width(), self.soft.height());
        match X11GpuBackend::new(&self.display_name, self.wid, self.visual, width, height) {
            Ok(gpu) => {
                let scene = self.gpu_scene.get_or_insert_with(|| {
                    let mut scene = GpuScene::new(Some(theme));
                    scene.set_viewport(width, height);
                    scene
                });
                scene.set_theme(theme);
                scene.set_viewport(width, height);
                // 新 EGL 上下文没有任何旧 GL 纹理；保留 scene 里的 TextureId，
                // 下一帧 finish 会把全部存活图片加入上传列表。
                scene.request_image_reupload_all();
                eprintln!(
                    "[y901] X11 GPU 已启用：EGL {} / {} / GLSL {} / {}（{}）",
                    gpu.egl_version(),
                    gpu.gl_version(),
                    gpu.glsl_version(),
                    gpu.gl_renderer(),
                    gpu.gl_vendor()
                );
                self.gpu = Some(gpu);
                true
            }
            Err(X11GpuInitError::Permanent(error)) => {
                eprintln!("[y901] X11 GPU 已永久禁用（{error}），使用 SoftBackend + MIT-SHM");
                self.gpu_runtime.disable();
                self.gpu_error = Some(error);
                false
            }
            Err(X11GpuInitError::Transient(error)) => {
                self.record_gpu_failure("初始化", error);
                false
            }
        }
    }

    fn record_gpu_failure(&mut self, stage: &str, error: String) {
        // 只丢弃设备侧资源；`gpu_scene` 是跨重建的稳定身份，必须保留。
        self.gpu = None;
        let decision = self.gpu_runtime.record_failure(Instant::now());
        match decision {
            GpuRetryDecision::Scheduled { after, failures } => {
                eprintln!(
                    "[y901] X11 GPU {stage}失败（第 {failures}/{} 次：{error}），{after:?} 后重试；本帧回退 SoftBackend",
                    MAX_X11_GPU_RETRIES + 1
                );
            }
            GpuRetryDecision::Exhausted { failures } => {
                eprintln!(
                    "[y901] X11 GPU {stage}连续失败 {failures} 次（{error}），停止 GPU 重试并保持 SoftBackend"
                );
            }
            GpuRetryDecision::Disabled => {
                eprintln!("[y901] X11 GPU {stage}失败（{error}），当前固定使用 SoftBackend");
            }
        }
        self.gpu_error = Some(error);
    }

    /// 当前是否正在使用 EGL/GLES3 实例化场景（诊断/测试用）。
    pub fn gpu_active(&self) -> bool {
        self.gpu.is_some()
    }

    /// GPU 初始化/运行失败原因；`Y901_FORCE_SOFT` 也会记录在这里。
    pub fn gpu_error(&self) -> Option<&str> {
        self.gpu_error.as_deref()
    }

    /// EGL 版本号（GPU 活跃时）。
    pub fn gpu_egl_version(&self) -> Option<&str> {
        self.gpu.as_ref().map(X11GpuBackend::egl_version)
    }

    /// GLES 版本号（GPU 活跃时）。
    pub fn gpu_gl_version(&self) -> Option<&str> {
        self.gpu.as_ref().map(X11GpuBackend::gl_version)
    }

    /// GLSL 版本号（GPU 活跃时）。
    pub fn gpu_glsl_version(&self) -> Option<&str> {
        self.gpu.as_ref().map(X11GpuBackend::glsl_version)
    }

    /// GL vendor（GPU 活跃时）。
    pub fn gpu_vendor(&self) -> Option<&str> {
        self.gpu.as_ref().map(X11GpuBackend::gl_vendor)
    }

    /// GL renderer（GPU 活跃时）。
    pub fn gpu_renderer(&self) -> Option<&str> {
        self.gpu.as_ref().map(X11GpuBackend::gl_renderer)
    }

    /// 已成功提交的 GPU 场景帧数。
    pub fn gpu_frames(&self) -> u64 {
        self.gpu_runtime.frames_total
    }

    /// 最近成功帧推进的实例数。
    pub fn gpu_instances(&self) -> u32 {
        self.gpu_runtime.last_instances
    }

    /// 最近成功帧的批次数。
    pub fn gpu_batches(&self) -> u32 {
        self.gpu_runtime.last_batches
    }

    // ---- 分阶段统计（A 阶段：X11）----
    //
    // 规则都在 `render_stats::Collector`（三个软后端共用）：这里只保留两行入口，
    // 免得"关闭时不读时钟""取走语义""CPU 后端没有的量写 0"各写一遍。

    /// 渲染一帧并提交 —— 先清屏，再画树，最后推送。
    ///
    /// 为何还要自己查**脏区**：`run_loop` 不再查 `tree.dirty()`，
    /// 它只看返回的 `RenderOutcome`；而"该不该跳过"的判定留在这个函数里。
    /// 两条渲染路径都必须有这个守卫，否则空帧也会推一帧 PutImage。
    pub fn render_tree(&mut self, tree: &mut UiTree) -> Result<(), String> {
        let gpu_retry_due =
            self.gpu.is_none() && self.gpu_runtime.pending_retry_due(Instant::now());
        self.render_tree_inner(tree, gpu_retry_due)
    }

    fn render_tree_inner(&mut self, tree: &mut UiTree, gpu_retry_due: bool) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法渲染".to_string());
        }
        // 帧边界**先**建立：先统计（本帧是否有渲染由后面的 early-return 决定）。
        self.stats.begin_frame();
        if self.popup_failed {
            self.popup_failed = false;
            self.fallback_native_popups(tree, "原生弹层事件读取失败".to_string());
        }
        // 直接调用 render_tree（测试/既有 API）也必须消费 UI epoch；该收尾
        // 不依赖可见弹层或 `pointer_owner=Lost`，并可能 invalidate_all。
        // 因此必须在读取 dirty 形状之前完成。
        let mut popup_frame = native_popup_frame_for(tree);
        self.reconcile_pointer_capture_loss(tree, &mut popup_frame);
        // 退避到期时即使没有新的用户事件，也要主动重建脏区并尝试恢复 GPU；
        // CPU 已上屏的帧保持不变，失败时本帧继续用 CPU 重绘。
        if gpu_retry_due {
            tree.invalidate_all();
        }
        // 除上面的 GPU 重试主动整窗标脏外，本帧脏区形状要在后续渲染路径
        // `invalidate_all()` 之前取 —— 之后就只剩"全窗"了。
        //
        // `is_full()` 时 `rects()` 是空的（full 是一个**标志**，不是覆盖全窗的矩形），
        // 所以这里按"隐式一个整窗矩形"计 1，否则计数器会在每帧都报 0 虚报"没脏"。
        let dirty_rects = if tree.dirty().is_full() {
            1
        } else {
            tree.dirty().rects().len() as u32
        };
        self.reconcile_pointer_source(&popup_frame);
        let popup_pending = !self.popup_surfaces.is_empty()
            || matches!(popup_frame.plan, NativePopupPlan::Surfaces { .. });
        let popup_repaint = self
            .popup_surfaces
            .iter()
            .any(|entry| entry.surface.needs_repaint());
        if tree.dirty().is_empty() {
            // 画面没变，但读屏器可能刚连上来或发了动作：无障碍这一侧照常推进。
            self.stats.mark_skipped();
            if popup_pending {
                // 主窗口不重绘，但原生弹层可能刚开、刚移动或被 Expose。
                self.sync_native_popup(tree, &popup_frame, popup_repaint);
            }
            #[cfg(feature = "a11y")]
            {
                // `sync_native_popup` 可能刚销毁/重建表面；无障碍必须消费
                // 同步后的同帧结构，而不是旧的只读预快照。
                let a11y_frame = native_popup_frame_for(tree);
                self.pump_a11y(tree, &a11y_frame);
            }
            return Ok(());
        }
        if self.ensure_gpu() {
            match self.render_gpu_frame(tree, dirty_rects) {
                Ok(()) => {
                    self.sync_native_popup(tree, &popup_frame, true);
                    #[cfg(feature = "a11y")]
                    {
                        let a11y_frame = native_popup_frame_for(tree);
                        self.pump_a11y(tree, &a11y_frame);
                    }
                    return Ok(());
                }
                Err(error) => {
                    // GPU 场景失败：本帧已经消费了树脏区与字形帧号，不能按旧脏区
                    // 局部重绘。丢弃 GPU 后端、整窗 CPU 重画并同帧上屏。
                    self.record_gpu_failure("提交", error);
                    self.stats.discard();
                    tree.invalidate_all();
                }
            }
        }

        let result = self.render_cpu_frame(tree, dirty_rects);
        if result.is_ok() {
            self.sync_native_popup(tree, &popup_frame, true);
        }
        #[cfg(feature = "a11y")]
        {
            let a11y_frame = native_popup_frame_for(tree);
            self.pump_a11y(tree, &a11y_frame);
        }
        result
    }

    /// EGL/GLES3 场景路径：录制实例 → 上传图集/图片 → GPU 绘制并交换。
    ///
    /// 成功时由本函数交付统计；失败时不交付半截统计，交由 `render_tree`
    /// 丢弃并走同帧 CPU 回退。
    fn render_gpu_frame(&mut self, tree: &mut UiTree, dirty_rects: u32) -> Result<(), String> {
        let scene = self
            .gpu_scene
            .as_mut()
            .ok_or_else(|| "没有可用的 X11 GPU 场景".to_string())?;
        let mut gpu = self
            .gpu
            .take()
            .ok_or_else(|| "没有可用的 X11 GPU 后端".to_string())?;
        let (w, h) = (self.soft.width(), self.soft.height());
        scene.set_viewport(w, h);

        let t_prepare = self.stats.mark();
        tree.invalidate_all();
        self.stats.record(StageId::RenderPrepare, t_prepare);
        self.stats.set_dirty(dirty_rects, w as u64 * h as u64);

        let t_command = self.stats.mark();
        #[cfg(feature = "desktop-debug")]
        let inspector_overlay = self.inspector_overlay.clone();
        {
            let mut canvas = GpuCanvas::new(&mut self.soft, scene);
            tree.render(&mut canvas);
            // 必须画在主树之后、提交之前，保证 Inspector 位于业务内容之上。
            #[cfg(feature = "desktop-debug")]
            if let Some(overlay) = inspector_overlay.as_ref() {
                y901_runtime::inspector::paint(&mut canvas, overlay);
            }
        }
        self.stats.record(StageId::CommandGen, t_command);

        let meta = scene.finish(self.soft.font_engine_mut());
        let pushed = meta.instance_count.min(u32::MAX as usize) as u32;
        let (atlas, atlas_size) = self.soft.font_atlas();
        let clear = scene.clear_color();
        let times = gpu.submit(scene, atlas, atlas_size, &meta, clear)?;

        self.stats.record_elapsed(StageId::Upload, times.upload);
        self.stats
            .record_elapsed(StageId::BackendSubmit, times.submit);
        self.stats
            .record_elapsed(StageId::PresentBlocking, times.present);
        self.stats
            .finish_gpu(times.atlas_bytes, pushed, times.instances, times.batches);
        self.gpu_runtime
            .record_submit_success(times.instances, times.batches);
        self.gpu_error = None;
        self.gpu = Some(gpu);
        Ok(())
    }

    fn resize_gpu_surface(&mut self, width: u32, height: u32) {
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.set_viewport(width, height);
        }
        let result = self
            .gpu
            .as_mut()
            .map(|gpu| gpu.resize_surface(width, height));
        if let Some(Err(error)) = result {
            self.record_gpu_failure("surface resize", error);
        }
    }

    /// CPU 整窗路径（无 GPU、强制软渲染或 GPU 失败后的回退）。
    fn render_cpu_frame(&mut self, tree: &mut UiTree, dirty_rects: u32) -> Result<(), String> {
        let t_prepare = self.stats.mark();
        tree.invalidate_all();
        self.soft.clear();
        self.stats.record(StageId::RenderPrepare, t_prepare);
        let t_raster = self.stats.mark();
        tree.render(&mut self.soft);
        // 先叠加 Inspector，再拷贝像素上屏；不得影响上面的 dirty/skip 判定。
        #[cfg(feature = "desktop-debug")]
        if let Some(overlay) = self.inspector_overlay.clone() {
            y901_runtime::inspector::paint(&mut self.soft, &overlay);
        }
        self.stats.record(StageId::CpuRaster, t_raster);
        // Present 需要 `&mut self`，而像素在 `self.soft` 里：先拷到暂存再上屏。
        let (w, h) = (self.soft.width(), self.soft.height());
        let t_copy = self.stats.mark();
        self.frame.clear();
        self.frame.extend_from_slice(self.soft.pixels());
        self.stats.record(StageId::PixelCopy, t_copy);
        // X11 是"整窗重绘"：脏矩形只是输入信息，真正重绘的像素是整块客户区。
        self.stats.set_dirty(dirty_rects, w as u64 * h as u64);
        let frame = std::mem::take(&mut self.frame);
        // CPU 路径的 `upload` = SHM 写入 + ShmPutImage/PutImage 请求 + flush。
        let t_upload = self.stats.mark();
        let result = self.present(&frame, w, h);
        self.stats.record(StageId::Upload, t_upload);
        if result.is_ok() {
            self.stats.finish();
        } else {
            // 失败帧**不交付**统计（与 D3D11 的 `present` 一致）：否则上层会把一次
            // 没上屏的帧当成"有数据的一帧"去统计，均值随即失真。
            self.stats.discard();
        }
        self.frame = frame;
        result
    }

    /// **推无障碍树 + 回派读屏器动作**（feature `a11y`）。
    ///
    /// 为什么每帧全推：`snapshot()` 本来就要遍历整棵树，而 AccessKit 的
    /// `update_if_active` 在**没有读屏器连接时是空操作**，所以代价只有一次快照；
    /// 换来的是永远不会出现"无障碍树与画面不一致"。
    #[cfg(feature = "a11y")]
    fn pump_a11y(&mut self, tree: &mut UiTree, frame: &NativePopupFrame) {
        let snapshot = tree.snapshot();
        let popup_snapshots: Vec<Option<y901_ui::NodeInfo>> = self
            .popup_surfaces
            .iter()
            .map(|entry| crate::a11y::native_popup_snapshot(&snapshot, entry.id()))
            .collect();
        let popup_focus_registered = match frame.focus_owner.as_ref() {
            Some(PopupFocusOwner::Popup(id)) => self
                .popup_surfaces
                .find(id)
                .is_some_and(|entry| entry.surface.keyboard_focus_registered()),
            _ => false,
        };

        // 先同步每个独立根，再用**本帧真正可承载**的 id 过滤主树。
        // snapshot 缺失、rebase 失败或 AT-SPI adapter 未激活时必须 fail open：
        // 弹层留在主树，不能同时从两个根消失。
        let mut native_ids = HashSet::new();
        let mut popup_requests = Vec::new();
        for (entry, popup_root) in self.popup_surfaces.entries.iter_mut().zip(popup_snapshots) {
            let popup_id = entry.id().to_string();
            let focused = crate::a11y::popup_window_focused(
                frame.focus_owner.as_ref(),
                &popup_id,
                entry.surface.keyboard_focus_registered(),
            );
            if let Some(adapter) = entry.a11y.as_mut() {
                if adapter.synchronize(popup_root, entry.surface.screen_rect(), focused) {
                    native_ids.insert(popup_id);
                }
                for request in adapter.poll_actions() {
                    popup_requests.push((adapter.y901_of(request.target_node), request));
                }
            }
        }

        let main_root = crate::a11y::main_snapshot_without_native_popups(snapshot, &native_ids);
        let main_focused = crate::a11y::main_window_focused(
            self.ime_focused,
            frame.focus_owner.as_ref(),
            popup_focus_registered,
        );

        let mut main_requests = Vec::new();
        let main_bounds = self.current_owner_origin().ok().map(|origin| {
            crate::a11y::main_window_accesskit_bounds(origin, self.width, self.height)
        });
        let bounds_changed = main_bounds.is_some() && main_bounds != self.a11y_root_bounds;
        if let Some(bridge) = self.a11y.as_mut() {
            if bounds_changed {
                let bounds = main_bounds.expect("bounds_changed implies Some");
                bridge.set_root_window_bounds(bounds, bounds);
            }
            bridge.set_window_focused(main_focused);
            let (update, node_ids) = y901_a11y::to_tree_update_with_map(main_root);
            bridge.push(update);
            while let Some(request) = bridge.poll_action() {
                main_requests.push(request);
            }
            // 动作是**异步**到达的（AT-SPI 走 D-Bus）；用本 adapter 最近一次
            // 推送的映射反查，不能拿另一个表面的 NodeIdMap 猜。
            self.a11y_node_ids = node_ids;
        }
        if bounds_changed {
            self.a11y_root_bounds = main_bounds;
        }
        crate::a11y::dispatch_a11y_requests(tree, &self.a11y_node_ids, main_requests);

        // 每个原生表面各有一个 adapter 和一份 NodeIdMap；动作统一回派到
        // 同一棵 UiTree。a11y 失败不影响表面生命周期。
        for (id, request) in popup_requests {
            crate::a11y::dispatch_one_a11y_request(tree, id, request);
        }
    }

    /// 窗口尺寸（逻辑像素）。
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// 键盘映射表（验收用）。
    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// 因 `MappingNotify` 重新向服务器拉取完整键盘映射。
    ///
    /// 桌面切换布局时 XKB 的 `MapNotify` / `NewKeyboardNotify` 已在连接层
    /// 归一化为 `MappingNotify`；`get_xkb_keymap` 会重新订阅事件并拉取完整
    /// client map。
    ///
    /// 失败时保留旧表并记一条诊断；不会 panic，也不让事件循环中断。
    fn reload_keymap(&mut self) {
        self.reset_compose_pending();
        let info = self.conn.info().clone();
        let count = info
            .max_keycode
            .saturating_sub(info.min_keycode)
            .saturating_add(1);
        match self.conn.get_keyboard_mapping(info.min_keycode, count) {
            Ok(keymap) => {
                self.keymap = keymap;
                self.xkb_keymap = match self.conn.get_xkb_keymap() {
                    Ok(map) => map,
                    Err(error) => {
                        eprintln!("[y901] XKB 键盘映射刷新失败（回退 core mapping）：{error}");
                        None
                    }
                };
            }
            Err(error) => eprintln!("[y901] X11 刷新键盘映射失败：{error}"),
        }
    }

    /// 按当前可用的映射表解析 keysym。
    ///
    /// XKB map 覆盖该 keycode 时以 XKB 为准：即使它返回 NoSymbol 也不能再回退
    /// core 表，否则会在 AltGr/group 组合下复活一个本应无输出的键。只有 XKB
    /// 不存在或 keycode 超出其覆盖范围时，才使用 core mapping。
    fn keysym_for_state(&self, keycode: u8, state: u16) -> Option<u32> {
        if let Some(xkb) = &self.xkb_keymap {
            if xkb.contains_keycode(keycode) {
                return xkb.keysym_for_state(keycode, state);
            }
        }
        self.keymap.keysym_for_state(keycode, state)
    }

    /// 把 X11 事件翻译成平台无关事件；不关心的返回 `None`。
    /// `ConfigureNotify` 的决策（纯函数，便于无显示环境单测）。
    ///
    /// 返回：`(是否消费掉 stale 标记, 要发给上层的新尺寸)`。
    ///
    /// 三种"不产生事件"的情况：
    /// 1. 尺寸 == `stale`（缩放刚变时队列里的旧尺寸）→ 消费标记、丢弃；
    /// 2. 尺寸 == 当前缓存（WM 拖动时的重复事件）→ 丢弃，避免反复全量重排；
    /// 3. 宽或高为 0（极小化）→ 丢弃，避免把缓冲缩成 0。
    #[allow(clippy::type_complexity)]
    fn configure_decision(
        current: (u16, u16),
        stale: Option<(u16, u16)>,
        incoming: (u16, u16),
    ) -> (bool, Option<(u16, u16)>) {
        if stale == Some(incoming) {
            return (true, None);
        }
        if incoming.0 == 0 || incoming.1 == 0 {
            return (false, None);
        }
        if incoming == current {
            return (false, None);
        }
        (false, Some(incoming))
    }

    /// 更新属性请求发出后，`ConfigureNotify` 对 pending 目标尺寸的确认。
    ///
    /// 请求前排队的事件序列号早于 `floor_sequence`，不能拿来覆盖最近一次
    /// 请求；序列号不早于栅栏的事件则说明服务器/WM 已经处理过这次请求，
    /// 即使最终尺寸被夹取或忽略，也应接受真实尺寸并把 pending 清掉。0 尺寸
    /// 仍然忽略（极小化不能把帧缓冲缩成 0）。
    fn pending_client_size_after_configure(
        pending: Option<PendingClientSize>,
        incoming: (u16, u16),
        sequence: u16,
    ) -> Option<PendingClientSize> {
        let pending = pending?;
        if incoming.0 == 0 || incoming.1 == 0 {
            return Some(pending);
        }
        if incoming == pending.target {
            return None;
        }
        if crate::decode::sequence_at_or_after(sequence, pending.floor_sequence) {
            return None;
        }
        Some(pending)
    }

    fn send_xdnd_finished(&mut self, target_wid: u32, source: u32, version: u32, success: bool) {
        let Some(atoms) = self.xdnd_atoms else {
            return;
        };
        let Some(ev_bytes) = crate::xdnd::encode_finished_for_version(
            atoms.finished,
            source,
            target_wid,
            version,
            success,
            atoms.action_copy,
        ) else {
            return;
        };
        if let Err(error) = self
            .conn
            .send(&crate::encode::encode_send_event(source, 0, &ev_bytes))
            .and_then(|()| self.conn.flush())
        {
            eprintln!("[y901] X11 XDND 完成回执发送失败：{error}");
        }
    }

    fn destroy_xdnd_requestor(&mut self, requestor: u32) {
        if requestor == 0 {
            return;
        }
        if let Err(error) = self
            .conn
            .send(&encode_destroy_window(requestor))
            .and_then(|()| self.conn.flush())
        {
            eprintln!("[y901] X11 XDND 临时 requestor 销毁失败：{error}");
        }
    }

    fn fail_xdnd_drop(
        &mut self,
        target_wid: u32,
        source: u32,
        version: u32,
        requestor: Option<u32>,
    ) {
        self.xdnd_session = None;
        self.xdnd_target_wid = self.wid;
        if let Some(requestor) = requestor {
            self.destroy_xdnd_requestor(requestor);
        }
        self.send_xdnd_finished(target_wid, source, version, false);
    }

    /// 目标表面销毁/关闭时取消仍属于它的 XDND 会话。
    ///
    /// 只有已经发起 `ConvertSelection` 的 drop 才回 `XdndFinished(false)`；
    /// 尚在 hover 阶段的拖入直接清会话，不伪造一次从未发生的 drop。
    fn cancel_xdnd_for_target(&mut self, target_wid: u32) {
        if self.xdnd_target_wid != target_wid {
            return;
        }
        let Some(session) = self.xdnd_session.take() else {
            self.xdnd_target_wid = self.wid;
            return;
        };
        self.xdnd_target_wid = self.wid;
        if let Some(pending) = session.pending_drop() {
            self.destroy_xdnd_requestor(pending.requestor);
            self.send_xdnd_finished(target_wid, session.source(), session.version(), false);
        }
    }

    /// 清理超时的拖入会话与迟迟不返回的 `SelectionNotify`。
    fn expire_xdnd(&mut self, now: Instant) {
        let outcome = self
            .xdnd_session
            .as_mut()
            .map(|session| session.expire(now));
        match outcome {
            Some(crate::xdnd::ExpireOutcome::PendingDropExpired(request)) => {
                self.xdnd_session = None;
                let target_wid = self.xdnd_target_wid;
                self.xdnd_target_wid = self.wid;
                self.destroy_xdnd_requestor(request.requestor);
                self.send_xdnd_finished(target_wid, request.source, request.version, false);
            }
            Some(crate::xdnd::ExpireOutcome::SessionExpired) => {
                self.xdnd_session = None;
                self.xdnd_target_wid = self.wid;
            }
            _ => {}
        }
    }

    fn next_xdnd_requestor(&mut self) -> u32 {
        let info = self.conn.info();
        let base = info.resource_id_base;
        let mask = info.resource_id_mask;
        crate::xdnd::next_requestor_window_id(base, mask, &mut self.xdnd_next_requestor_offset)
    }

    fn create_xdnd_requestor(&mut self, requestor: u32) -> Result<(), String> {
        self.conn.send(&encode_create_window(&CreateWindowArgs {
            wid: requestor,
            parent: self.root,
            x: -10,
            y: -10,
            width: 1,
            height: 1,
            border_width: 0,
            class: WindowClass::InputOnly,
            visual: 0,
            values: &[(ValueMask::EventMask, 0)],
        }))
    }

    /// **处理 XDND 拖放事件**（见 [`crate::xdnd`] 的模块文档：四步握手）。
    ///
    /// 什么时候返回 `Consumed`：只回执、不产生框架事件（Enter/Position/Drop）；
    /// 什么时候 `Emit`：数据到手（`SelectionNotify` → 属性 → `FileDrop`）。
    ///
    /// **失败不当错误**：协议里任何一步失败都只意味着"这次拖放没成"，
    /// 记一条回执给源（`XdndFinished(success=false)`），窗口继续正常工作。
    fn handle_xdnd(&mut self, ev: &X11Event) -> XdndStep {
        let Some(atoms) = self.xdnd_atoms else {
            return XdndStep::NotMine;
        };
        let target_wid = match ev {
            X11Event::ClientMessage { window, format, .. } => {
                match resolve_xdnd_client_target(*window, *format, self.wid, |wid| {
                    self.popup_surfaces.contains_wid(wid)
                }) {
                    Some(target) => target,
                    None => return XdndStep::NotMine,
                }
            }
            X11Event::SelectionNotify { selection, .. } if *selection == atoms.selection => {
                self.xdnd_target_wid
            }
            _ => return XdndStep::NotMine,
        };
        match ev {
            // ---- ① 拖入：记下来源与格式 ----
            X11Event::ClientMessage {
                message_type, data, ..
            } if *message_type == atoms.enter => {
                let info = crate::xdnd::parse_enter(*data);
                // 规范 §Protecting against malfunctioning programs：源版本高于
                // 目标支持版本时应忽略该源。
                if info.version > crate::xdnd::XDND_VERSION || info.source == 0 {
                    return XdndStep::Consumed;
                }
                // 格式列表：多于 3 种时在源的 `XdndTypeList` 属性里（规范 §XdndEnter）。
                let types: Vec<u32> = if info.has_type_list {
                    match self.conn.get_property_all(
                        info.source,
                        atoms.type_list,
                        4, // ATOM
                        false,
                        256 * 4,
                    ) {
                        Ok((_, bytes)) => bytes
                            .chunks_exact(4)
                            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                            .collect(),
                        // 读不到格式列表 = 我们无法判断，只能拒绝（不做猜测）。
                        Err(_) => Vec::new(),
                    }
                } else {
                    crate::xdnd::inline_types(*data)
                };
                let accept = crate::xdnd::supports_uri_list(&types, atoms.uri_list);
                if let Some(previous) = self.xdnd_session.take() {
                    let previous_target = self.xdnd_target_wid;
                    if let Some(pending) = previous.pending_drop() {
                        self.destroy_xdnd_requestor(pending.requestor);
                        self.send_xdnd_finished(
                            previous_target,
                            previous.source(),
                            previous.version(),
                            false,
                        );
                    }
                }
                self.xdnd_session = Some(crate::xdnd::Session::new(info, accept, Instant::now()));
                self.xdnd_target_wid = target_wid;
                XdndStep::Consumed
            }

            // ---- ② 指针位置：回执"接受/拒绝"，源据此决定是否显示可放下光标 ----
            X11Event::ClientMessage {
                message_type, data, ..
            } if *message_type == atoms.position => {
                let info = crate::xdnd::parse_position(*data);
                if self.xdnd_session.is_none() || self.xdnd_target_wid != target_wid {
                    return XdndStep::Consumed;
                }
                let Some(session) = self.xdnd_session.as_mut() else {
                    return XdndStep::Consumed;
                };
                let accepted = match session.position(info, Instant::now(), atoms.action_copy) {
                    crate::xdnd::PositionResponse::Ignore => return XdndStep::Consumed,
                    crate::xdnd::PositionResponse::Respond { accepted } => accepted,
                };
                // `data[2]` 高 16 位 = 根窗口 x，低 16 位 = 根窗口 y。
                // 拖放源抓着指针，目标收不到 MotionNotify；必须用协议往返换算，
                // 不能继续依赖 `last_motion`（它通常停在拖入前的旧位置）。
                if let Ok((x, y)) =
                    self.conn
                        .translate_coordinates(self.root, self.wid, info.root.0, info.root.1)
                {
                    let drop_pos = xdnd_drop_position_for_target(
                        target_wid,
                        self.wid,
                        (self.width, self.height),
                        x,
                        y,
                    );
                    if let Some(current) = self.xdnd_session.as_mut() {
                        current.set_drop_pos(drop_pos);
                    }
                }
                // 不提供占位矩形（空矩形）：只影响源的视觉，不影响正确性；
                // 始终请求后续 position，以便用户切换修饰键改变 action。
                let ev_bytes = crate::xdnd::encode_status_with_action(
                    atoms.status,
                    info.source,
                    target_wid,
                    accepted,
                    true,
                    None,
                    if accepted { atoms.action_copy } else { 0 },
                );
                // 发回给源；失败只记日志 —— 拖放本就没成，不该打断事件循环。
                let _ =
                    self.conn
                        .send(&crate::encode::encode_send_event(info.source, 0, &ev_bytes));
                let _ = self.conn.flush();
                XdndStep::Consumed
            }

            // ---- 拖出窗口 / 取消：清掉状态，绝不当作关窗 ----
            X11Event::ClientMessage {
                message_type, data, ..
            } if *message_type == atoms.leave => {
                if self.xdnd_target_wid == target_wid
                    && self
                        .xdnd_session
                        .is_some_and(|session| session.source() == data[0])
                {
                    if let Some(session) = self.xdnd_session.take() {
                        self.xdnd_target_wid = self.wid;
                        if let Some(pending) = session.pending_drop() {
                            self.destroy_xdnd_requestor(pending.requestor);
                            self.send_xdnd_finished(
                                target_wid,
                                session.source(),
                                session.version(),
                                false,
                            );
                        }
                    }
                }
                XdndStep::Consumed
            }

            // ---- ③ 放下：向源请求数据（ConvertSelection）----
            X11Event::ClientMessage {
                message_type, data, ..
            } if *message_type == atoms.drop => {
                if self.xdnd_session.is_none() || self.xdnd_target_wid != target_wid {
                    return XdndStep::Consumed;
                }
                let source = data[0];
                let time = data[2];
                let now = Instant::now();
                let decision = self
                    .xdnd_session
                    .as_mut()
                    .map(|session| session.prepare_drop(source, time, now))
                    .unwrap_or(crate::xdnd::DropDecision::Ignore);
                match decision {
                    crate::xdnd::DropDecision::Ignore => XdndStep::Consumed,
                    crate::xdnd::DropDecision::Fail { source, version } => {
                        self.fail_xdnd_drop(target_wid, source, version, None);
                        XdndStep::Consumed
                    }
                    crate::xdnd::DropDecision::Request {
                        source,
                        version,
                        time,
                    } => {
                        // 源必须拥有 XdndSelection；owner 不匹配说明源已消失或
                        // 消息伪造，不能向错误窗口请求数据。
                        match self.conn.get_selection_owner(atoms.selection) {
                            Ok(owner) if owner == source => {}
                            Ok(owner) => {
                                eprintln!(
                                    "[y901] X11 XDND selection owner {owner:#x} 与源 {source:#x} 不一致"
                                );
                                self.fail_xdnd_drop(target_wid, source, version, None);
                                return XdndStep::Consumed;
                            }
                            Err(error) => {
                                eprintln!("[y901] X11 XDND 查询 selection owner 失败：{error}");
                                self.fail_xdnd_drop(target_wid, source, version, None);
                                return XdndStep::Consumed;
                            }
                        }
                        let requestor = self.next_xdnd_requestor();
                        if let Err(error) = self.create_xdnd_requestor(requestor) {
                            eprintln!("[y901] X11 XDND 创建临时 requestor 失败：{error}");
                            self.fail_xdnd_drop(target_wid, source, version, None);
                            return XdndStep::Consumed;
                        }
                        let sent = self
                            .conn
                            .send(&crate::encode::encode_convert_selection(
                                requestor,
                                atoms.selection,
                                atoms.uri_list,
                                atoms.data_prop,
                                time,
                            ))
                            .and_then(|()| self.conn.flush());
                        if let Err(error) = sent {
                            eprintln!("[y901] X11 XDND ConvertSelection 发送失败：{error}");
                            self.fail_xdnd_drop(target_wid, source, version, Some(requestor));
                            return XdndStep::Consumed;
                        }
                        let started = self.xdnd_session.as_mut().is_some_and(|session| {
                            session.start_drop(source, requestor, time, now)
                        });
                        if !started {
                            self.fail_xdnd_drop(target_wid, source, version, Some(requestor));
                        }
                        XdndStep::Consumed
                    }
                }
            }

            // ---- ④ 数据已就绪：读属性 → 解析 → 产生 FileDrop ----
            X11Event::SelectionNotify {
                requestor,
                selection,
                target,
                property,
                ..
            } if *selection == atoms.selection => {
                let Some(session) = self.xdnd_session else {
                    return XdndStep::Consumed;
                };
                let Some(pending) = session.pending_drop() else {
                    return XdndStep::Consumed;
                };
                if *requestor != pending.requestor
                    || *target != atoms.uri_list
                    || (*property != 0 && *property != atoms.data_prop)
                {
                    return XdndStep::Consumed;
                }
                // requestor 唯一标识本次请求；仍用 selection owner 二次确认
                // 回执来自当前源，避免伪造/残留事件结束会话。
                match self.conn.get_selection_owner(atoms.selection) {
                    Ok(owner) if owner == session.source() => {}
                    Ok(owner) => {
                        eprintln!(
                            "[y901] X11 XDND 回执 owner {owner:#x} 与源 {:#x} 不一致",
                            session.source()
                        );
                        self.fail_xdnd_drop(
                            target_wid,
                            session.source(),
                            session.version(),
                            Some(pending.requestor),
                        );
                        return XdndStep::Consumed;
                    }
                    Err(error) => {
                        eprintln!("[y901] X11 XDND 回执查询 selection owner 失败：{error}");
                        self.fail_xdnd_drop(
                            target_wid,
                            session.source(),
                            session.version(),
                            Some(pending.requestor),
                        );
                        return XdndStep::Consumed;
                    }
                }
                let Some(mut session) = self.xdnd_session.take() else {
                    return XdndStep::Consumed;
                };
                self.xdnd_target_wid = self.wid;
                let Some(pending) = session.take_pending_drop() else {
                    return XdndStep::Consumed;
                };
                // `property == 0` = 源拒绝或转换失败（规范允许）。
                let paths = if *property == 0 {
                    Vec::new()
                } else {
                    match self.conn.get_property_all(
                        pending.requestor,
                        atoms.data_prop,
                        atoms.uri_list,
                        true, // 读完即删：避免下次拖放的旧数据混进来
                        64 * 1024,
                    ) {
                        Ok((_, bytes)) => crate::xdnd::parse_uri_list(&bytes),
                        Err(e) => {
                            eprintln!("[y901] X11 拖放读属性失败：{e}");
                            Vec::new()
                        }
                    }
                };
                let ok = !paths.is_empty();
                self.send_xdnd_finished(target_wid, session.source(), session.version(), ok);
                self.destroy_xdnd_requestor(pending.requestor);
                if !ok {
                    return XdndStep::Consumed;
                }
                let (x, y) = session.drop_pos();
                XdndStep::Emit(RawEvent::FileDrop {
                    paths: paths.into_iter().map(std::path::PathBuf::from).collect(),
                    files: Vec::new(),
                    x,
                    y,
                })
            }

            _ => XdndStep::NotMine,
        }
    }

    /// 记录 KeyPress，并判定它是否是自动重复。
    ///
    /// X11 的两种重复模型都要覆盖：服务器持续发 KeyPress（按下位仍为 true），
    /// 或合成 KeyRelease+KeyPress（同一键 10ms 内重新按下）。
    fn note_key_press(&mut self, keycode: u8) -> bool {
        const REPEAT_GAP_MS: u64 = 10;
        let now = std::time::Instant::now();
        let was_down = self.pressed_keys[keycode as usize];
        let quick_repress = self.last_release.take().is_some_and(|(released, at)| {
            released == keycode
                && now.duration_since(at) <= std::time::Duration::from_millis(REPEAT_GAP_MS)
        });
        self.pressed_keys[keycode as usize] = true;
        was_down || quick_repress
    }

    /// 记录 KeyRelease。只有此前真的按下过才留下"快速重按"时间戳，
    /// 避免 IME 吞掉 KeyPress 后把下一次真实按下误判为重复。
    fn note_key_release(&mut self, keycode: u8) {
        let was_down = std::mem::replace(&mut self.pressed_keys[keycode as usize], false);
        self.last_release = if was_down {
            Some((keycode, std::time::Instant::now()))
        } else {
            None
        };
    }

    /// 真正失焦后收口全部键盘状态。
    ///
    /// 外部失焦收不到 KeyRelease，必须同时清掉按下位与 Compose 的释放抑制表，
    /// 否则回来后第一次按键会被当成 repeat，或被误吞一次 KeyUp。
    fn reset_key_input_state(&mut self) {
        self.pressed_keys.fill(false);
        self.last_release = None;
        self.compose.reset();
        self.compose_pressed.fill(false);
    }

    /// 只取消未完成的 Compose 序列，保留物理按键的 release 抑制状态。
    ///
    /// 用于 IME owner 切换、MappingNotify 等“焦点/映射变了但按键可能仍按着”
    /// 的路径：后续 KeyRelease 仍必须吞掉，不能制造没有 KeyDown 的 KeyUp。
    fn reset_compose_pending(&mut self) {
        self.compose.reset();
    }

    /// IME 消费按键后，取消 Compose 待定序列并收口被抑制的 release。
    fn note_ime_consumed_key(&mut self, keycode: u8, pressed: bool) {
        self.compose.reset();
        if !pressed && std::mem::take(&mut self.compose_pressed[keycode as usize]) {
            self.note_key_release(keycode);
        }
    }

    /// 主窗口按键交给主上下文过滤。
    fn filter_ime_key(&mut self, keycode: u8, state: u16, pressed: bool) -> bool {
        self.filter_ime_key_at(None, keycode, state, pressed)
    }

    /// 原生弹层按键只允许交给该层自己的上下文。
    fn filter_ime_key_for_popup(
        &mut self,
        id: &str,
        keycode: u8,
        state: u16,
        pressed: bool,
    ) -> bool {
        self.filter_ime_key_at(Some(id), keycode, state, pressed)
    }

    /// 把按键交给当前 owner 的 IME 过滤；返回 `true` 表示已被消费。
    ///
    /// 隔离模式下主窗口事件不能借用弹层上下文，弹层事件也不能借用主上下文：
    /// owner 不匹配时直接放行为普通按键。未安装弹层工厂时保留 M1 的单
    /// 上下文兼容路径。
    fn filter_ime_key_at(
        &mut self,
        popup: Option<&str>,
        keycode: u8,
        state: u16,
        pressed: bool,
    ) -> bool {
        let Some(ks) = self.keysym_for_state(keycode, state) else {
            return false;
        };
        let keyval = crate::keys::ibus_keyval(ks);
        let ibus_state = crate::keys::ibus_state_for_event(state, pressed);
        if !self.popup_ime_isolated {
            if !self.ime_focused {
                self.ime.focus_in();
                self.ime_focused = true;
            }
            return self
                .ime
                .filter_key(keyval, keycode as u32, ibus_state, pressed)
                == KeyOutcome::Consumed;
        }

        let allowed = match (popup, &self.active_ime_target) {
            (None, ImeTarget::Main) => true,
            (Some(id), ImeTarget::Popup(active)) => id == active,
            _ => false,
        };
        if !allowed {
            return false;
        }
        if !self.ime_focused {
            self.focus_in_active_ime();
            self.ime_focused = true;
        }
        let outcome = match popup {
            None => self
                .ime
                .filter_key(keyval, keycode as u32, ibus_state, pressed),
            Some(id) => self
                .popup_surfaces
                .find_mut(id)
                .and_then(|entry| entry.ime.as_mut())
                .map_or(KeyOutcome::Forward, |ime| {
                    ime.filter_key(keyval, keycode as u32, ibus_state, pressed)
                }),
        };
        outcome == KeyOutcome::Consumed
    }

    /// 处理一个 keycode/state，并把零到多条框架事件追加到 `out`。
    ///
    /// 顺序固定为 **IME → Compose → 普通按键**：poll 已先做 IME 过滤，
    /// 这里先尝试 dead key / `Multi_key` 序列，未命中才走普通映射。
    /// Compose 提交的每个 Unicode scalar 是一条 `RawEvent::Char`。
    ///
    /// `allow_fullscreen_escape` 只对主窗口为真；弹层里的 Esc 应交给控件
    /// （关菜单），不能触发全屏退出。Compose 组字中的 Esc 先取消序列并被
    /// 吞掉，不能顺带退出全屏。
    fn handle_key_event(
        &mut self,
        pressed: bool,
        keycode: u8,
        state: u16,
        allow_fullscreen_escape: bool,
        out: &mut Vec<RawEvent>,
    ) {
        if !pressed && std::mem::take(&mut self.compose_pressed[keycode as usize]) {
            self.note_key_release(keycode);
            return;
        }
        let Some(ks) = self.keysym_for_state(keycode, state) else {
            return;
        };
        if pressed {
            // 修饰键不参与序列；组字期间按下/松开 Shift 等既不能取消序列，
            // 也不能生成普通 KeyDown/KeyUp。
            if is_modifier_keysym(ks) {
                return;
            }
            if self.compose.is_composing() || self.compose.starts_with(ks) {
                let repeat = self.note_key_press(keycode);
                self.compose_pressed[keycode as usize] = true;
                // 长按重复的 dead key 不能重复喂入前缀（否则第二次按下会把
                // 已开始的序列当成不匹配而取消）。
                if !repeat {
                    match self.compose.feed(ks) {
                        ComposeFeed::Consumed => {}
                        ComposeFeed::Commit(text) => {
                            out.extend(text.chars().map(|c| RawEvent::Char { c }));
                        }
                        ComposeFeed::Ignored => {
                            // starts_with/is_composing 已排除该分支；保留显式
                            // 处理，避免未来改动时静默吞键。
                            debug_assert!(false, "Compose feed ignored after acceptance");
                        }
                    }
                }
                return;
            }
            let Some(key) = keysym_to_key(ks) else {
                return;
            };
            let repeat = self.note_key_press(keycode);
            // borderless fullscreen 没有标题栏与关闭按钮，必须给用户一条出路。
            // 只在主窗口且全屏下生效；普通窗口/弹层里的 Esc 仍是普通按键。
            if allow_fullscreen_escape && self.fullscreen && key == Key::Escape {
                self.want_exit_fs.set(true);
                return;
            }
            out.push(RawEvent::KeyDown {
                key,
                mods: modifiers_from_state(state),
                repeat,
            });
        } else {
            let Some(key) = keysym_to_key(ks) else {
                return;
            };
            self.note_key_release(keycode);
            out.push(RawEvent::KeyUp {
                key,
                mods: modifiers_from_state(state),
            });
        }
    }

    /// 把一条已解码的 XI2 触控事件归一化为统一 `RawEvent::Pointer*`。
    ///
    /// 只接受发往本主窗口且未被来源栅栏判定为过期的触控序列。坐标是相对
    /// 事件窗口的 FP1616；重复 Begin、未配对 Update/End 与非有限坐标由
    /// [`crate::xinput2::TouchTracker`] fail closed。
    fn translate_xinput2_touch(
        &mut self,
        touch: &crate::xinput2::Xi2TouchEvent,
    ) -> Option<RawEvent> {
        if !self.xinput2_touch_enabled
            || touch.event != self.wid
            || !self.main_pointer_event_is_current(touch.sequence, false)
        {
            return None;
        }
        let key = crate::xinput2::TouchKey {
            device_id: touch.device_id,
            source_id: touch.source_id,
            touch_id: touch.touch_id,
        };
        let x = crate::xinput2::fp1616_to_f32(touch.event_x);
        let y = crate::xinput2::fp1616_to_f32(touch.event_y);
        let mods = crate::xinput2::modifiers_from_effective(touch.mods_effective);
        match touch.kind {
            crate::xinput2::Xi2TouchKind::Begin => self.xinput2_touch.begin(key, x, y, mods),
            crate::xinput2::Xi2TouchKind::Update => self.xinput2_touch.update(key, x, y),
            crate::xinput2::Xi2TouchKind::End => self.xinput2_touch.end(key, x, y, mods),
        }
    }

    fn map_event(&mut self, ev: &X11Event) -> Option<RawEvent> {
        Some(match ev {
            // Expose 只告诉你"哪块需要重绘"，不是尺寸变化。
            // 对外没有"局部重绘"事件，所以这里发一个当前窗口尺寸的 Resize 作为"该画一帧"的信号。
            X11Event::Expose { .. } => RawEvent::Resize {
                w: self.width as u32,
                h: self.height as u32,
            },
            X11Event::ConfigureNotify {
                sequence,
                width,
                height,
                ..
            } => {
                // **先失效原点缓存，再判断尺寸**：WM 拖动窗口时 ConfigureNotify
                // 往往只改 x/y、尺寸不变；`configure_decision` 会提前返回 None，
                // 若把清理放在后面，原生弹层/IME 会继续用旧根坐标。
                self.owner_origin = None;
                // 不能把任意 ConfigureNotify 都当成最近一次尺寸请求的确认：
                // 请求发出前排队的旧尺寸事件可能在两次连续属性更新之间到达。
                // 序列号过栅栏后，无论目标、夹取还是忽略，都以真实尺寸收口。
                self.pending_client_size = Self::pending_client_size_after_configure(
                    self.pending_client_size,
                    (*width, *height),
                    *sequence,
                );
                // 指针不会因窗口移动自动产生 MotionNotify。这里只标脏，
                // after_frame 再发 QueryPointer，避免在事件热路径里做同步往返。
                self.pointer_refresh_pending = true;
                // 客户区原点同样需要复查（x/y 是相对父窗口的坐标，WM 重父化后
                // 不等于屏幕坐标）；同样推迟到帧边界。
                self.window_pos_check_pending = true;
                // 缩放刚变时，事件队列里可能还排着**旧尺寸**的 ConfigureNotify：
                // 若照它重排，会把刚按新缩放建好的缓冲 resize 回去（字号新、缓冲旧 → 错位）。
                // 代价：用户恰好把窗口拖回这个尺寸的那一次事件被吞掉（下一次 Expose 会补）。
                let (consume_stale, decided) = Self::configure_decision(
                    (self.width, self.height),
                    self.stale_configure.get(),
                    (*width, *height),
                );
                if consume_stale {
                    self.stale_configure.set(None);
                }
                let (w, h) = decided?;
                // **尺寸必须在这里落库**：`map_event` 原来是 `&self`，于是
                // `ConfigureNotify` 只对外发了个 `Resize` 事件，窗口自己的
                // `width/height` 永远停在旧值 —— `relayout` 按旧尺寸重排、
                // `present` 按旧尺寸截断（新区域永远画不出来）。改成 `&mut self`
                // 就是为了这一行。
                self.width = w;
                self.height = h;
                RawEvent::Resize {
                    w: w as u32,
                    h: h as u32,
                }
            }
            // 键盘在 poll 中先经 IME，再交给 `handle_key_event`（Compose 可能
            // 一次提交多个字符，不能压成单个 `Option<RawEvent>`）。这里保留
            // 显式分支，防止未来误把按键落进通用映射。
            X11Event::Key { .. } => return None,
            X11Event::Button {
                pressed,
                button,
                event_x,
                event_y,
                state,
                ..
            } => {
                let (x, y) = (*event_x as f32, *event_y as f32);
                let mouse_button = match *button {
                    1 => MouseButton::Left,
                    2 => MouseButton::Middle,
                    3 => MouseButton::Right,
                    _ => {
                        // 4/5 是滚轮，6/7 横向滚轮，8/9 侧键：
                        // 只有 4/5 的 press 产生 Wheel，release 与其它按钮都丢弃。
                        // 旧实现把 4/5 release 当 Left MouseUp、把 8/9 当 Left，
                        // 一次滚轮会顺带结束拖拽。
                        if *pressed && (*button == 4 || *button == 5) {
                            return Some(RawEvent::Wheel {
                                x,
                                y,
                                delta: if *button == 4 { 120.0 } else { -120.0 },
                                mods: modifiers_from_state(*state),
                            });
                        }
                        return None;
                    }
                };
                if *pressed {
                    RawEvent::MouseDown {
                        x,
                        y,
                        button: mouse_button,
                        mods: modifiers_from_state(*state),
                    }
                } else {
                    RawEvent::MouseUp {
                        x,
                        y,
                        button: mouse_button,
                        mods: modifiers_from_state(*state),
                    }
                }
            }
            X11Event::Motion {
                event_x, event_y, ..
            } => RawEvent::MouseMove {
                x: *event_x as f32,
                y: *event_y as f32,
            },
            X11Event::Focus { .. } => return None,
            // 映射状态与 `_NET_WM_STATE` 都可能改变最小化/最大化：
            // 统一在帧边界查询权威属性，不在事件热路径猜测。
            X11Event::Unmapped { .. } | X11Event::Mapped { .. } => {
                self.window_state_check_pending = true;
                return None;
            }
            X11Event::Property { atom, .. } => {
                if let Some(atoms) = self.window_state_atoms {
                    if *atom == atoms.wm_state || *atom == atoms.net_wm_state {
                        self.window_state_check_pending = true;
                    }
                }
                return None;
            }
            X11Event::Destroy { .. } => {
                // 外部销毁（窗口管理器强杀、其它客户端 DestroyWindow）后，
                // 连接通常仍在，但窗口已经不能渲染，也没有合法的关闭按钮语义。
                // 这是不可否决终止，不能走 Close -> on_close_request。
                if !self.forced_close {
                    eprintln!("[y901] X11 主窗口已被外部销毁，标记 forced close");
                    self.forced_close = true;
                }
                self.terminated = true;
                return None;
            }
            X11Event::ClientMessage {
                message_type, data, ..
            } => {
                // **XDND 消息必须先排除**：拖放的 `XdndEnter` 也是 ClientMessage，
                // 若沿用"任何 ClientMessage 都当关窗"的旧判据，拖一个文件进来
                // 就会把窗口关掉。XDND 的后续处理在 `poll` 的 `handle_xdnd` 里。
                if let Some(atoms) = self.xdnd_atoms {
                    if atoms.is_xdnd(*message_type) {
                        return None;
                    }
                }
                // **只有 WM_PROTOCOLS + WM_DELETE_WINDOW 才是关窗**。
                // 其它 ClientMessage（XdndLeave、托盘/桌面通知等）一律忽略。
                if *message_type == self.wm_protocols && data[0] == self.wm_delete_window {
                    RawEvent::Close
                } else {
                    return None;
                }
            }
            _ => return None,
        })
    }
}

/// 框架光标 → X11 光标。
fn cursor_shape(cursor: Cursor) -> CursorShape {
    match cursor {
        Cursor::Default => CursorShape::Default,
        Cursor::Text => CursorShape::Text,
        Cursor::Pointer => CursorShape::Pointer,
        Cursor::ResizeHorizontal => CursorShape::ResizeHorizontal,
        Cursor::ResizeVertical => CursorShape::ResizeVertical,
        Cursor::Grab => CursorShape::Grab,
    }
}

impl X11Window {
    /// 切换窗口光标形状。
    ///
    /// 输入：形状枚举。副作用：向服务器发一个 `ChangeWindowAttributes`。
    /// 失败：`Err` 当服务器不接受（如无 cursor 字体）。
    ///
    /// 为什么要幂等：`poll` 每帧都会告知"鼠标在哪"，如果每帧都发一次请求，
    /// 就是白白浪费带宽与服务端 CPU。
    pub fn set_cursor(&mut self, shape: CursorShape) -> Result<(), String> {
        if self.cursor_now == shape
            && (self.cursor_applied == Some(shape) || self.cursors.is_none())
        {
            return Ok(());
        }
        let applied = self.apply_cursor_to(self.wid, shape)?;
        self.cursor_now = shape;
        self.cursor_applied = applied.then_some(shape);
        Ok(())
    }

    /// 对任意窗口设置同一客户端的光标资源。
    ///
    /// 原生弹层是独立 X 顶层窗口，系统光标按窗口属性生效；只改主窗口会让
    /// 指针静止在弹层上时仍显示弹层自己的默认光标。
    fn apply_cursor_to(&mut self, target: u32, shape: CursorShape) -> Result<bool, String> {
        let Some(cursors) = self.cursors.as_ref() else {
            return Ok(false);
        };
        let idx = match shape {
            CursorShape::Default => 0,
            CursorShape::Text => 1,
            CursorShape::Pointer => 2,
            CursorShape::ResizeHorizontal => 3,
            CursorShape::ResizeVertical => 4,
            CursorShape::Grab => 5,
        };
        let cid = cursors.ids[idx];
        // ChangeWindowAttributes(window, value-mask=Cursor(1<<14), value-list=cid)
        let mut out = Vec::with_capacity(16);
        out.push(crate::opcode::CHANGE_WINDOW_ATTRIBUTES);
        out.push(0);
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&target.to_le_bytes());
        out.extend_from_slice(&(1u32 << 14).to_le_bytes());
        out.extend_from_slice(&cid.to_le_bytes());
        self.conn.send(&out)?;
        self.conn.flush()?;
        Ok(true)
    }

    /// 把当前光标形状同步到原生弹层窗口。
    fn set_popup_cursor(&mut self, shape: CursorShape) -> Result<(), String> {
        let wids: Vec<u32> = self
            .popup_surfaces
            .iter()
            .map(|entry| entry.surface.wid())
            .collect();
        if wids.is_empty() {
            return Ok(());
        }
        let mut applied = true;
        for wid in wids {
            applied &= self.apply_cursor_to(wid, shape)?;
        }
        self.popup_cursor_now = shape;
        self.popup_cursor_applied = applied.then_some(shape);
        Ok(())
    }

    /// 当前**请求**的主窗口光标形状（诊断 / 真 X server 测试用）。
    ///
    /// 注意：资源创建失败时它仍会随请求变化；实际生效值请读
    /// [`Self::cursor_applied_shape_for_test`]。
    #[doc(hidden)]
    pub fn cursor_shape_for_test(&self) -> CursorShape {
        self.cursor_now
    }

    /// 主窗口实际成功应用的光标形状；`None` 表示 cursor 资源不可用。
    #[doc(hidden)]
    pub fn cursor_applied_shape_for_test(&self) -> Option<CursorShape> {
        self.cursor_applied
    }

    /// 当前**请求**的原生弹层系统光标形状（诊断 / 真 X server 测试用）。
    #[doc(hidden)]
    pub fn native_popup_cursor_shape_for_test(&self) -> Option<CursorShape> {
        (!self.popup_surfaces.is_empty()).then_some(self.popup_cursor_now)
    }

    /// 原生弹层实际成功应用的光标形状；`None` 表示未应用或资源不可用。
    #[doc(hidden)]
    pub fn native_popup_cursor_applied_shape_for_test(&self) -> Option<CursorShape> {
        (!self.popup_surfaces.is_empty())
            .then_some(self.popup_cursor_applied)
            .flatten()
    }

    /// 模拟 cursor 资源创建失败，验证诊断不会把“请求值”当成“已应用”。
    #[doc(hidden)]
    pub fn drop_cursor_resources_for_test(&mut self) {
        self.cursors = None;
        self.cursor_applied = None;
        self.popup_cursor_applied = None;
    }

    /// 同步主连接并返回服务器错误（真 X server 测试用）。
    #[doc(hidden)]
    pub fn sync_errors_for_test(&mut self) -> Result<Vec<crate::conn::X11Error>, String> {
        self.conn.flush()?;
        self.conn.sync()
    }

    /// 把最近一次鼠标事件的位置留给 `after_frame` 查询控件光标。
    fn remember_pointer(&mut self, raw: &RawEvent) {
        let pos = match raw {
            RawEvent::MouseMove { x, y }
            | RawEvent::MouseDown { x, y, .. }
            | RawEvent::MouseUp { x, y, .. }
            | RawEvent::Wheel { x, y, .. } => Some(Pos::new(*x, *y)),
            _ => None,
        };
        if let Some(pos) = pos {
            self.last_pointer = Some(pos);
        }
    }

    /// 主连接收到指针按键后维护 active `GrabPointer`。
    ///
    /// 抓取失败不当作协议错误：焦点仍在，窗口内事件照常；帧边界按退避重试。
    /// 成功后后续 Motion/Release 即使离开主窗口也会回到本连接，再由主树按
    /// 客户区坐标派发。
    fn note_main_pointer_event(&mut self, raw: &RawEvent) {
        self.note_pointer_gesture_boundary(raw);
        match raw {
            RawEvent::MouseDown { button, .. } => {
                self.main_pointer_release_pending = false;
                self.main_pointer_buttons |= main_pointer_button_bit(*button);
                self.ensure_main_pointer_grab();
            }
            RawEvent::MouseUp { button, .. } => {
                self.main_pointer_buttons &= !main_pointer_button_bit(*button);
                if self.main_pointer_buttons == 0 {
                    self.main_pointer_release_pending = true;
                    self.main_pointer_grab_failures = 0;
                    self.main_pointer_grab_retry_at = None;
                }
            }
            _ => {}
        }
    }

    /// 指针事件来源进入新手势/结束旧手势时推进 epoch。
    ///
    /// owner mode 不变也可能开始新手势（例如同层连续两次按下）；pending
    /// Lost 必须带这个 epoch，旧清理不能命中新按下。
    fn note_pointer_gesture_boundary(&mut self, raw: &RawEvent) {
        if matches!(raw, RawEvent::MouseDown { .. } | RawEvent::MouseUp { .. }) {
            self.active_pointer_source_epoch = self.active_pointer_source_epoch.wrapping_add(1);
        }
    }

    /// 弹层事件只允许清除主连接遗留的按键位，不得据此启动主抓取。
    ///
    /// owner 从 Main 程序化切到 Popup 时，物理 Release 会由弹层的 grab
    /// 收到而不是主连接；若不清掉旧位，下一次 owner 回 Main 会误抓全局指针。
    fn note_popup_pointer_event(&mut self, raw: &RawEvent) {
        self.note_pointer_gesture_boundary(raw);
        if let RawEvent::MouseUp { button, .. } = raw {
            self.main_pointer_buttons &= !main_pointer_button_bit(*button);
            if self.main_pointer_buttons == 0 {
                self.main_pointer_release_pending = true;
                self.main_pointer_grab_failures = 0;
                self.main_pointer_grab_retry_at = None;
            }
        }
    }

    fn ensure_main_pointer_grab(&mut self) {
        if self.main_pointer_grabbed
            || self.main_pointer_buttons == 0
            || self.main_pointer_release_pending
        {
            return;
        }
        let now = std::time::Instant::now();
        if self
            .main_pointer_grab_retry_at
            .is_some_and(|retry_at| now < retry_at)
        {
            return;
        }
        // 外部 grab 期间物理 Up 可能根本到不了本连接，残留的按键位会让
        // after_frame 在冲突解除后抓取一个实际已松开的指针。只在失败重试
        // 路径做一次 QueryPointer 对账，避免每次按下都多一个同步往返。
        if self.main_pointer_grab_failures > 0 && !self.reconcile_main_pointer_buttons_with_server()
        {
            return;
        }
        match self.conn.grab_pointer(self.wid) {
            Ok(crate::conn::PointerGrabStatus::Success) => {
                if self.main_pointer_grab_failures > 0 {
                    eprintln!("[y901] X11 主窗口在抓取冲突解除后恢复 GrabPointer");
                }
                self.main_pointer_grabbed = true;
                self.main_pointer_grab_failures = 0;
                self.main_pointer_grab_retry_at = None;
            }
            Ok(status) => {
                self.defer_main_pointer_grab(&format!("{status:?}"));
            }
            Err(error) => {
                self.defer_main_pointer_grab(&error);
            }
        }
    }

    /// 用服务器当前的按钮掩码校正本地 `main_pointer_buttons`。
    ///
    /// 返回 `true` 表示仍有左/中/右键按下（或查询失败需保守重试），
    /// `false` 表示已确认全部松开并清掉本地手势。
    fn reconcile_main_pointer_buttons_with_server(&mut self) -> bool {
        const X_BUTTON1_3_MASK: u16 = (1 << 8) | (1 << 9) | (1 << 10);
        match self.conn.query_pointer(self.wid) {
            Ok(pointer) if pointer.mask & X_BUTTON1_3_MASK == 0 => {
                self.main_pointer_buttons = 0;
                self.main_pointer_release_pending = false;
                self.main_pointer_grab_failures = 0;
                self.main_pointer_grab_retry_at = None;
                false
            }
            Ok(_) => true,
            Err(error) => {
                eprintln!("[y901] X11 查询指针按钮状态失败，暂不恢复主抓取：{error}");
                self.defer_main_pointer_grab("QueryPointer failed");
                false
            }
        }
    }

    fn defer_main_pointer_grab(&mut self, reason: &str) {
        self.main_pointer_grab_failures = self.main_pointer_grab_failures.saturating_add(1);
        let shift = (self.main_pointer_grab_failures - 1).min(5);
        let delay = std::time::Duration::from_millis(20u64 << shift)
            .min(std::time::Duration::from_millis(500));
        self.main_pointer_grab_retry_at = Some(std::time::Instant::now() + delay);
        if self.main_pointer_grab_failures == 1 || self.main_pointer_grab_failures.is_multiple_of(8)
        {
            eprintln!(
                "[y901] X11 主窗口未取得指针抓取（{reason}），{}ms 后重试",
                delay.as_millis()
            );
        }
    }

    /// owner 切离主窗口前同步释放：Ungrab + Sync 同时建立旧事件序列栅栏。
    ///
    /// 返回 `true` 表示本地已确认没有主窗口 grab，可以安全让新 owner 抓取。
    /// 同步失败时保留 `main_pointer_grabbed` 并进入同一退避，绝不本地先清。
    fn release_main_pointer_grab_checked(&mut self, reason: &str) -> bool {
        if !self.main_pointer_grabbed {
            self.main_pointer_release_pending = false;
            return true;
        }
        self.main_pointer_release_pending = true;
        if self
            .main_pointer_grab_retry_at
            .is_some_and(|retry_at| std::time::Instant::now() < retry_at)
        {
            return false;
        }
        let ungrab = self.conn.ungrab_pointer();
        let sync = if ungrab.is_ok() {
            self.conn.sync()
        } else {
            Err("UngrabPointer 请求发送失败，跳过同步屏障".to_string())
        };
        self.main_pointer_source_floor = Some(self.conn.sequence());
        match (ungrab, sync) {
            (Ok(()), Ok(errors)) if errors.is_empty() => {
                self.main_pointer_grabbed = false;
                self.main_pointer_release_pending = false;
                self.main_pointer_grab_failures = 0;
                self.main_pointer_grab_retry_at = None;
                true
            }
            (Ok(()), Ok(errors)) => {
                self.note_main_poll_errors(&errors);
                eprintln!("[y901] X11 主窗口切离前同步释放抓取报错（{reason}）：{errors:?}");
                self.defer_main_pointer_grab_release(reason);
                false
            }
            (ungrab, sync) => {
                eprintln!(
                    "[y901] X11 主窗口切离前释放抓取失败（{reason}）：ungrab={ungrab:?}, sync={sync:?}"
                );
                self.defer_main_pointer_grab_release(reason);
                false
            }
        }
    }

    /// 主 grab 已发出 Ungrab 但同步屏障失败时的退避。
    ///
    /// 本地 `main_pointer_grabbed` 保持为真，避免新 owner 立刻 GrabPointer
    /// 撞上服务器尚未处理完的旧 grab。
    fn defer_main_pointer_grab_release(&mut self, reason: &str) {
        self.main_pointer_grab_failures = self.main_pointer_grab_failures.saturating_add(1);
        let shift = (self.main_pointer_grab_failures - 1).min(5);
        let delay = std::time::Duration::from_millis(20u64 << shift)
            .min(std::time::Duration::from_millis(500));
        self.main_pointer_grab_retry_at = Some(std::time::Instant::now() + delay);
        if self.main_pointer_grab_failures == 1 || self.main_pointer_grab_failures.is_multiple_of(8)
        {
            eprintln!(
                "[y901] X11 主窗口指针释放未完成（{reason}），{}ms 后重试",
                delay.as_millis()
            );
        }
    }

    fn fence_main_pointer_source(&mut self) {
        match self.conn.sync() {
            Ok(errors) if errors.is_empty() => {}
            Ok(errors) => {
                self.note_main_poll_errors(&errors);
                eprintln!("[y901] X11 主连接 owner 切换同步报错：{errors:?}");
            }
            Err(error) => {
                eprintln!("[y901] X11 主连接 owner 切换同步失败：{error}");
            }
        }
        self.main_pointer_source_floor = Some(self.conn.sequence());
    }

    fn note_main_poll_errors(&mut self, errors: &[crate::conn::X11Error]) {
        if errors.is_empty() {
            return;
        }
        let before = self.main_poll_error_count;
        self.main_poll_error_count = self
            .main_poll_error_count
            .saturating_add(errors.len() as u64);
        let now = std::time::Instant::now();
        if self
            .next_main_poll_log_at
            .is_none_or(|next_log_at| now >= next_log_at)
            || before == 0
        {
            self.next_main_poll_log_at = Some(now + std::time::Duration::from_secs(1));
            eprintln!(
                "[y901] X11 主连接轮询收到 {} 个错误（累计 {}）：{:?}",
                errors.len(),
                self.main_poll_error_count,
                errors
            );
        }
    }

    fn pointer_routing_mode_for_frame(&self, frame: &NativePopupFrame) -> PointerRoutingMode {
        match frame.pointer_owner.as_ref() {
            Some(PopupPointerOwner::Lost) => PointerRoutingMode::Lost,
            Some(PopupPointerOwner::Popup(id)) => PointerRoutingMode::Popup {
                id: id.clone(),
                generation: frame.generation.unwrap_or(0),
            },
            Some(PopupPointerOwner::Main) | None if self.main_pointer_buttons != 0 => {
                PointerRoutingMode::MainGesture
            }
            _ => PointerRoutingMode::Free,
        }
    }

    /// owner 变化时切来源并给旧连接建序列栅栏；主→弹层先同步解除主 grab。
    fn reconcile_pointer_source(&mut self, frame: &NativePopupFrame) {
        let next = self.pointer_routing_mode_for_frame(frame);
        if next == self.active_pointer_source {
            return;
        }
        let previous = std::mem::replace(&mut self.active_pointer_source, next.clone());
        self.active_pointer_source_epoch = self.active_pointer_source_epoch.wrapping_add(1);
        if matches!(
            next,
            PointerRoutingMode::Popup { .. } | PointerRoutingMode::Lost
        ) {
            let cancelled = self.xinput2_touch.cancel_all();
            if !cancelled.is_empty() {
                self.pending_window_events.extend(cancelled);
            }
        }

        match previous {
            PointerRoutingMode::MainGesture => {
                if matches!(
                    next,
                    PointerRoutingMode::Popup { .. } | PointerRoutingMode::Lost
                ) {
                    if self.release_main_pointer_grab_checked("pointer owner takeover") {
                        self.main_pointer_buttons = 0;
                    }
                } else {
                    self.fence_main_pointer_source();
                }
            }
            PointerRoutingMode::Popup { id, generation } => {
                if self
                    .popup_surfaces
                    .find(&id)
                    .is_some_and(|entry| entry.generation == generation)
                {
                    if let Some(entry) = self.popup_surfaces.find_mut(&id) {
                        if let Err(error) = entry.surface.fence_pointer_source_events() {
                            eprintln!("[y901] X11 弹层 {id} 指针来源切换同步失败：{error}");
                        }
                    }
                }
            }
            PointerRoutingMode::Free | PointerRoutingMode::Lost => {}
        }
    }

    fn pointer_source_is_current(&self, source: &PointerEventSource) -> bool {
        match &self.active_pointer_source {
            PointerRoutingMode::Free => true,
            PointerRoutingMode::MainGesture => matches!(source, PointerEventSource::Main),
            PointerRoutingMode::Popup { id, generation } => matches!(
                source,
                PointerEventSource::Popup {
                    id: current_id,
                    generation: current_generation,
                } if current_id == id && current_generation == generation
            ),
            PointerRoutingMode::Lost => false,
        }
    }

    fn main_pointer_event_is_current(&self, sequence: u16, synthetic: bool) -> bool {
        let fresh = synthetic
            || self
                .main_pointer_source_floor
                .is_none_or(|floor| crate::decode::sequence_at_or_after(sequence, floor));
        fresh && self.pointer_source_is_current(&PointerEventSource::Main)
    }

    fn popup_pointer_event_is_current(
        &self,
        id: &str,
        generation: u64,
        _sequence: u16,
        _synthetic: bool,
    ) -> bool {
        // 序列栅栏在弹层自己的连接上执行；主连接这里只校验 owner 身份。
        self.pointer_source_is_current(&PointerEventSource::Popup {
            id: id.to_string(),
            generation,
        })
    }

    fn is_pointer_raw(raw: &RawEvent) -> bool {
        matches!(
            raw,
            RawEvent::MouseDown { .. }
                | RawEvent::MouseUp { .. }
                | RawEvent::MouseMove { .. }
                | RawEvent::Wheel { .. }
        )
    }

    /// 记录一次平台侧捕获丢失；真正的树清理在 `after_frame` 统一执行。
    fn request_pointer_capture_lost(&mut self) {
        let owner = match &self.active_pointer_source {
            PointerRoutingMode::Popup { id, .. } => Some(PopupPointerOwner::Popup(id.clone())),
            PointerRoutingMode::MainGesture | PointerRoutingMode::Free => {
                Some(PopupPointerOwner::Main)
            }
            PointerRoutingMode::Lost => Some(PopupPointerOwner::Lost),
        };
        let generation = match &self.active_pointer_source {
            PointerRoutingMode::Popup { generation, .. } => Some(*generation),
            _ => None,
        };
        self.request_pointer_capture_lost_with_ui(owner, generation, None);
    }

    /// 记录树快照发布的 Lost；UI epoch 锁定具体那次失效 capture。
    ///
    /// UI epoch 独立于弹层栈：InWindow、没有可见层或栈失败闭合时，
    /// `NativePopupFrame.pointer_owner` 可能是 `None`，但 epoch 仍必须消费。
    /// 只要存在 epoch，owner 就固定为 `Lost`，不再从弹层 `pointer_owner` 推导。
    fn request_pointer_capture_lost_from_frame(&mut self, frame: &NativePopupFrame) {
        let ui_epoch = frame.pointer_capture_loss_epoch;
        let (owner, generation) = if ui_epoch.is_some() {
            (Some(PopupPointerOwner::Lost), None)
        } else {
            (frame.pointer_owner.clone(), frame.generation)
        };
        self.request_pointer_capture_lost_with_ui(owner, generation, ui_epoch);
    }

    fn request_pointer_capture_lost_for(
        &mut self,
        owner: Option<PopupPointerOwner>,
        generation: Option<u64>,
    ) {
        self.request_pointer_capture_lost_with_ui(owner, generation, None);
    }

    fn request_pointer_capture_lost_with_ui(
        &mut self,
        owner: Option<PopupPointerOwner>,
        generation: Option<u64>,
        ui_epoch: Option<u64>,
    ) {
        let source = self.active_pointer_source.clone();
        let source_epoch = self.active_pointer_source_epoch;
        if let Some(pending) = self.pointer_capture_lost_pending.as_mut() {
            if pending.source_epoch == source_epoch && pending.source == source {
                // 同一手势里平台 Destroy 先到、UI Lost 后到：补上更精确的
                // UI epoch，而不是丢掉后到的树内确认身份。
                if pending.ui_epoch.is_none() && ui_epoch.is_some() {
                    pending.owner = owner;
                    pending.generation = generation;
                    pending.ui_epoch = ui_epoch;
                }
                return;
            }
        }
        self.pointer_capture_lost_pending = Some(PointerCaptureLossRequest {
            owner,
            generation,
            source,
            source_epoch,
            ui_epoch,
        });
    }

    /// pending 是否仍属于当前手势和当前树快照。
    fn pointer_capture_loss_is_current(
        &self,
        request: &PointerCaptureLossRequest,
        frame: &NativePopupFrame,
    ) -> bool {
        pointer_capture_loss_matches(
            request,
            &self.active_pointer_source,
            self.active_pointer_source_epoch,
            frame.pointer_owner.as_ref(),
            frame.pointer_capture_loss_epoch,
        )
    }

    /// 半完成手势收尾：摘平台抓取，再通知仍存活的捕获目标一次。
    ///
    /// 不合成 MouseUp。UiTree 会清 capture/pointer_button/dismiss_guard 与
    /// hover；下一普通 MouseDown 是全新手势边界。
    fn consume_pointer_capture_lost(
        &mut self,
        tree: &mut UiTree,
        frame: &NativePopupFrame,
    ) -> bool {
        let Some(request) = self.pointer_capture_lost_pending.take() else {
            return false;
        };
        if !self.pointer_capture_loss_is_current(&request, frame) {
            // 旧 owner/旧 epoch 的清理迟到时只做幂等丢弃：不碰当前树 capture、
            // 不碰新 owner 的 grab，也不合成任何事件。
            eprintln!(
                "[y901] X11 忽略过期指针捕获丢失（owner={:?}, generation={:?}, ui_epoch={:?}, source_epoch={}）",
                request.owner,
                request.generation,
                request.ui_epoch,
                request.source_epoch
            );
            return false;
        }
        self.active_pointer_source = PointerRoutingMode::Lost;
        self.active_pointer_source_epoch = self.active_pointer_source_epoch.wrapping_add(1);
        let cancelled = self.xinput2_touch.cancel_all();
        if !cancelled.is_empty() {
            self.pending_window_events.extend(cancelled);
        }
        if self.release_main_pointer_grab_checked("pointer capture lost") {
            self.main_pointer_buttons = 0;
        }
        for entry in self.popup_surfaces.entries.iter_mut().rev() {
            if let Err(error) = entry.surface.set_pointer_wanted(false) {
                eprintln!(
                    "[y901] X11 捕获丢失后释放弹层 {} 指针失败：{error}",
                    entry.id()
                );
            }
        }
        let had_capture = match request.ui_epoch {
            Some(epoch) => tree.acknowledge_pointer_capture_lost(epoch),
            None => tree.notify_pointer_capture_lost(),
        };
        if had_capture {
            tree.invalidate_all();
        }
        self.pointer_refresh_pending = true;
        true
    }

    /// 帧边界统一的捕获丢失收尾入口。
    ///
    /// UI epoch 可以来自无弹层、InWindow 或栈失败闭合的帧；是否创建 pending
    /// 绝不能只看 `pointer_owner == Lost`。平台侧 Lost 仍保留原路径。消费时先
    /// 释放主/弹层 grab，再按 epoch（或旧平台路径）结束 UiTree 手势。
    fn reconcile_pointer_capture_loss(
        &mut self,
        tree: &mut UiTree,
        frame: &mut NativePopupFrame,
    ) -> bool {
        let ui_loss = frame.pointer_capture_loss_epoch.is_some();
        let platform_lost = matches!(frame.pointer_owner, Some(PopupPointerOwner::Lost));
        let pending_platform_loss = self.pointer_capture_lost_pending.is_some();
        if !ui_loss && !platform_lost && !pending_platform_loss {
            return false;
        }
        if ui_loss || platform_lost {
            self.request_pointer_capture_lost_from_frame(frame);
        }
        let consumed = self.consume_pointer_capture_lost(tree, frame);
        if consumed {
            *frame = native_popup_frame_for(tree);
        }
        consumed
    }

    /// 窗口移动/缩放后重新询问服务器指针位置。
    ///
    /// `QueryPointer` 直接返回 `win_x/win_y`，无需再做一次
    /// `TranslateCoordinates`；指针在窗口外时清空缓存，避免旧位置继续驱动光标。
    fn refresh_pointer_from_server(&mut self) {
        self.pointer_refresh_pending = false;
        match self.conn.query_pointer(self.wid) {
            Ok(pointer) if pointer.same_screen => {
                let x = pointer.win_x as i32;
                let y = pointer.win_y as i32;
                let inside = x >= 0 && y >= 0 && x < self.width as i32 && y < self.height as i32;
                self.last_pointer = inside.then(|| Pos::new(x as f32, y as f32));
            }
            Ok(_) => {
                self.last_pointer = None;
            }
            Err(error) => {
                eprintln!("[y901] X11 QueryPointer 失败：{error}");
            }
        }
    }

    /// 把客户区坐标里的 IME 候选点/完整 caret 矩形换算成根窗口坐标后交给 IBus。
    ///
    /// `caret` 仅在主窗口 owner 且锚点与 caret 底边一致时替换为完整矩形；
    /// 原生弹层 owner 继续使用 1×1 锚点，避免混用主树坐标与 owner-local 坐标。
    fn set_ime_position(&mut self, x: f32, y: f32, caret: Option<Rect>, target: &ImeTarget) {
        match self.current_owner_origin() {
            Ok((origin_x, origin_y)) => {
                let caret = matches!(target, ImeTarget::Main).then_some(caret).flatten();
                let (local_x, local_y, width, height) = ime_cursor_rect(x, y, caret);
                let screen_x = origin_x as i32 + local_x.round() as i32;
                let screen_y = origin_y as i32 + local_y.round() as i32;
                let width = (width.round().max(1.0)) as i32;
                let height = (height.round().max(1.0)) as i32;
                self.set_ime_cursor_on_target(target, screen_x, screen_y, width, height);
            }
            Err(error) => {
                eprintln!("[y901] X11 IME 候选窗坐标换算失败：{error}");
            }
        }
    }

    /// 把栈发布的 owner-local IME 候选换算成根窗口坐标。
    ///
    /// 单 IBus context 不变；这里只解析候选点实际所属的宿主表面。
    fn set_ime_anchor_position(
        &mut self,
        anchor: &PopupImeAnchor,
        owner_rect: Option<y901_ui::Rect>,
        target: &ImeTarget,
    ) {
        // 候选点始终从**当前主窗口客户区原点 + 同帧 layer 矩形**换算。
        // 表面自己的 pos 只在 render 的 set_rect 中更新；runtime 的
        // after_frame 早于 render，主窗口刚移动时用 surface.root_pos 会把
        // 候选窗永久钉在旧屏幕位置（pending 随后已被消费）。
        let origin = match self.current_owner_origin() {
            Ok(origin) => origin,
            Err(error) => {
                eprintln!("[y901] X11 IME 候选窗坐标换算失败：{error}");
                return;
            }
        };
        let (x, y) = match &anchor.owner {
            PopupFocusOwner::Main => (anchor.rect.x, anchor.rect.y),
            PopupFocusOwner::Popup(owner) => {
                let Some(owner_rect) = owner_rect else {
                    eprintln!("[y901] X11 IME 候选所属 owner 已不在当前栈中：{owner}");
                    return;
                };
                (owner_rect.x + anchor.rect.x, owner_rect.y + anchor.rect.y)
            }
        };
        let (screen_x, screen_y) = (
            origin.0 as i32 + x.round() as i32,
            origin.1 as i32 + y.round() as i32,
        );
        self.set_ime_cursor_on_target(target, screen_x, screen_y, 1, 1);
    }
}

impl EventSource for X11Window {
    fn poll(&mut self, timeout_ms: u32) -> Vec<RawEvent> {
        // 兼容旧 EventSource 调用方：终止态一旦建立，不再碰连接，
        // 也不重复产出任何普通事件。调用方仍需通过
        // `WindowBackend::take_forced_close` 读取并消费该状态。
        if self.terminated {
            return Vec::new();
        }
        // 为什么用"短轮询 + 标志：没有 `poll(2)` 就无法同时等 socket 与自管管道；
        // 这里用 8ms 超时反复读，CPU 代价极小（空循环 125 次/秒）。
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
        let mut out = Vec::new();
        loop {
            let slice = if timeout_ms == 0 { 0 } else { 8 };
            match self.conn.poll_input_events(slice) {
                Ok((events, errors)) => {
                    self.note_main_poll_errors(&errors);
                    for connection_event in &events {
                        let e = match connection_event {
                            ConnectionEvent::Touch(touch) => {
                                if let Some(raw) = self.translate_xinput2_touch(touch) {
                                    out.push(raw);
                                }
                                continue;
                            }
                            ConnectionEvent::Core(event) => event,
                        };
                        if let X11Event::Unmapped { window, .. } = e {
                            if *window == self.wid {
                                out.extend(self.xinput2_touch.cancel_all());
                            }
                        }
                        // 桌面切换键盘布局 / xmodmap 改映射时刷新表；旧 keymap
                        // 会把后续按键译成错误字符或功能键。XKB 映射通知已在
                        // 连接层归一化为 `MappingNotify`，这里统一处理。
                        if let X11Event::MappingNotify { .. } = e {
                            self.reload_keymap();
                            continue;
                        }
                        // 窗口焦点变化不映射成框架事件，但必须驱动 IME 与 AT-SPI：
                        // FocusOut 让 IBus 结束/放弃未完成组字；`ime_focused` 同时
                        // 是 `pump_a11y` 的窗口焦点状态。
                        if let X11Event::Focus { focused, .. } = e {
                            if *focused {
                                if let Some(event) = lifecycle_transition(&mut self.active, true) {
                                    out.push(event);
                                }
                                if !self.ime_focused {
                                    self.focus_in_active_ime();
                                    self.ime_focused = true;
                                    // 重新获得窗口焦点时，旧焦点期间的排队事件
                                    // 不能在新焦点建立后补交。
                                    self.ime_epoch.advance();
                                }
                            } else {
                                let focus_target = self.input_focus_target_checked();
                                // 焦点进入本窗口的弹层时不关闭弹层，也不结束 IME
                                // 组字；只有焦点真的去了外部窗口/根窗口才按原策略
                                // 关闭原生弹层。
                                match focus_target {
                                    Ok(Some(target)) => {
                                        // 主窗口 -> 本窗口原生弹层：旧主上下文的
                                        // 已排队 Commit/Preedit 必须失效。真正的
                                        // owner 切换会在 after_frame 的
                                        // set_active_ime_target 中完成。
                                        if target != ImeTarget::Main {
                                            self.reset_ime_source_after_focus_change(
                                                &ImeTarget::Main,
                                            );
                                            self.ime_epoch.advance();
                                        }
                                        // 失焦期间收不到 KeyRelease（Alt-Tab、
                                        // 原生弹层关闭等），即使只是内部转移，
                                        // 也要清掉按下位与未完成的 Compose 序列。
                                        self.reset_key_input_state();
                                        if let Some(event) =
                                            lifecycle_transition(&mut self.active, true)
                                        {
                                            out.push(event);
                                        }
                                    }
                                    Ok(None) => {
                                        self.request_native_popup_dismiss_on_external_focus_loss(
                                            &mut out,
                                        );
                                    }
                                    Err(error) => {
                                        eprintln!("[y901] X11 查询 input focus 失败：{error}");
                                        self.request_native_popup_dismiss_on_external_focus_loss(
                                            &mut out,
                                        );
                                    }
                                }
                            }
                            continue;
                        }
                        // **拖放先于通用映射**：XDND 的 Enter/Position/Drop 都是
                        // `ClientMessage`，交给 `map_event` 会被误判（历史上
                        // "任何 ClientMessage 都当关窗"就是这么写的）。
                        match self.handle_xdnd(e) {
                            XdndStep::NotMine => {}
                            XdndStep::Consumed => continue,
                            XdndStep::Emit(raw) => {
                                out.push(raw);
                                continue;
                            }
                        }
                        // **输入法优先**：组字中的字母、空格选词都应被 IBus 吃掉，
                        // 不能变成 `KeyDown` 去触发快捷键或插入英文。
                        if let X11Event::Key {
                            pressed,
                            keycode,
                            state,
                            ..
                        } = e
                        {
                            if self.filter_ime_key(*keycode, *state, *pressed) {
                                self.note_ime_consumed_key(*keycode, *pressed);
                                continue;
                            }
                            self.handle_key_event(*pressed, *keycode, *state, true, &mut out);
                            continue;
                        }
                        let pointer_meta = match e {
                            X11Event::Button {
                                sequence,
                                synthetic,
                                ..
                            }
                            | X11Event::Motion {
                                sequence,
                                synthetic,
                                ..
                            } => Some((*sequence, *synthetic)),
                            _ => None,
                        };
                        if let Some(raw) = self.map_event(e) {
                            if Self::is_pointer_raw(&raw)
                                && pointer_meta.is_some_and(|(sequence, synthetic)| {
                                    !self.main_pointer_event_is_current(sequence, synthetic)
                                })
                            {
                                continue;
                            }
                            self.note_main_pointer_event(&raw);
                            self.remember_pointer(&raw);
                            out.push(raw);
                        }
                    }
                    if self.forced_close {
                        // 同批已解码的普通事件照常交付；但不要继续轮询、IME 或弹层，
                        // 更不能在超时循环里把已经不可恢复的窗口伪装成“暂时没事件”。
                        out.extend(self.xinput2_touch.cancel_all());
                        return out;
                    }
                    // 原生弹层是独立连接：主连接空闲时也必须轮询**整张表**，
                    // 否则下层弹层的事件会在栈顶表面存在时永远进不了主树。
                    // 先复制 id，避免持有表项借用后还要调用会修改表的注销逻辑。
                    let popup_ids: Vec<String> = self
                        .popup_surfaces
                        .iter()
                        .map(|entry| entry.id().to_string())
                        .collect();
                    let mut popup_focus_out = false;
                    let mut popup_active_focus_out_ids = Vec::new();
                    let mut popup_pointer_lost: Option<(String, u64)> = None;
                    let mut popup_unmapped: Option<(String, u64)> = None;
                    let mut popup_client_messages = Vec::new();
                    let owner_origin = match self.current_owner_origin() {
                        Ok(origin) => Some(origin),
                        Err(error) => {
                            eprintln!(
                                "[y901] X11 弹层事件根坐标查询失败，丢弃本轮真实指针事件：{error}"
                            );
                            None
                        }
                    };
                    for popup_id in popup_ids {
                        let Some(entry) = self.popup_surfaces.find_mut(&popup_id) else {
                            continue;
                        };
                        let popup_generation = entry.generation;
                        let pointer_active_before = entry.surface.pointer_wanted_for_test()
                            || entry.surface.pointer_grabbed();
                        match entry.surface.poll(owner_origin) {
                            Ok(poll) => {
                                let PopupPoll {
                                    inputs,
                                    stale_dropped,
                                    destroyed,
                                    unmapped,
                                    focus_out,
                                    keyboard_active_before,
                                    client_messages,
                                } = poll;
                                popup_client_messages.extend(client_messages);
                                self.stale_popup_pointer_events = self
                                    .stale_popup_pointer_events
                                    .saturating_add(stale_dropped as u64);
                                for input in inputs {
                                    match input {
                                        PopupInput::Raw(raw) => {
                                            if Self::is_pointer_raw(&raw)
                                                && !self.popup_pointer_event_is_current(
                                                    &popup_id,
                                                    popup_generation,
                                                    0,
                                                    false,
                                                )
                                            {
                                                continue;
                                            }
                                            self.note_popup_pointer_event(&raw);
                                            self.remember_pointer(&raw);
                                            out.push(raw);
                                        }
                                        PopupInput::Key {
                                            pressed,
                                            keycode,
                                            state,
                                        } => {
                                            if self.filter_ime_key_for_popup(
                                                &popup_id, keycode, state, pressed,
                                            ) {
                                                self.note_ime_consumed_key(keycode, pressed);
                                                continue;
                                            }
                                            self.handle_key_event(
                                                pressed, keycode, state, false, &mut out,
                                            );
                                        }
                                    }
                                }
                                popup_focus_out |= focus_out;
                                if focus_out && keyboard_active_before {
                                    popup_active_focus_out_ids.push(popup_id.clone());
                                }
                                if let Some(identity) = destroyed {
                                    if pointer_active_before {
                                        popup_pointer_lost =
                                            Some((popup_id.clone(), popup_generation));
                                    }
                                    if keyboard_active_before {
                                        self.request_popup_focus_restore();
                                    }
                                    if self.retire_native_popup_surface(&popup_id, identity, true) {
                                        // 外部销毁只让该表面失效；下一帧按同一快照
                                        // 重建一次，不把整栈永久降级为 Overlay。
                                        self.popup_applied_generation = None;
                                        self.popup_applied_id = self
                                            .popup_surfaces
                                            .top()
                                            .map(|entry| entry.id().to_string());
                                        if self.popup_failed {
                                            eprintln!(
                                                "[y901] X11 原生弹层同代重建预算已用完，下一帧整栈回退（id={popup_id}, wid=0x{:X}, token={}）",
                                                identity.wid,
                                                identity.token.get()
                                            );
                                        } else {
                                            eprintln!(
                                                "[y901] X11 原生弹层被外部销毁，下一帧重建（id={popup_id}, wid=0x{:X}, token={}）",
                                                identity.wid,
                                                identity.token.get()
                                            );
                                        }
                                    } else {
                                        eprintln!(
                                            "[y901] 忽略过期原生弹层 DestroyNotify（id={popup_id}）"
                                        );
                                    }
                                }
                                if let Some(identity) = unmapped {
                                    // 外部取消映射让原生窗口不可见；不尝试偷偷重映射，
                                    // 由下一帧整栈回退 Overlay，保证主窗口不漏层。
                                    if pointer_active_before {
                                        popup_pointer_lost =
                                            Some((popup_id.clone(), popup_generation));
                                    }
                                    if keyboard_active_before {
                                        self.request_popup_focus_restore();
                                    }
                                    popup_unmapped = Some((popup_id.clone(), popup_generation));
                                    if self.retire_native_popup_surface(&popup_id, identity, false)
                                    {
                                        self.popup_failed = true;
                                    }
                                    eprintln!(
                                        "[y901] X11 原生弹层窗口被外部 Unmap，整栈回退 Overlay（id={popup_id}, wid=0x{:X}, token={}）",
                                        identity.wid,
                                        identity.token.get()
                                    );
                                }
                            }
                            Err(failure) => {
                                if pointer_active_before {
                                    popup_pointer_lost = Some((popup_id.clone(), popup_generation));
                                }
                                eprintln!(
                                    "[y901] X11 原生弹层事件读取失败（id={popup_id}, wid=0x{:X}, token={}）：{}",
                                    failure.identity.wid,
                                    failure.identity.token.get(),
                                    failure.error
                                );
                                if self.retire_native_popup_surface(
                                    &popup_id,
                                    failure.identity,
                                    false,
                                ) {
                                    self.popup_applied_generation = None;
                                    self.popup_applied_id = self
                                        .popup_surfaces
                                        .top()
                                        .map(|entry| entry.id().to_string());
                                    self.popup_failed = true;
                                }
                            }
                        }
                    }
                    for message in popup_client_messages {
                        if let XdndStep::Emit(raw) = self.handle_xdnd(&message) {
                            out.push(raw);
                        }
                    }
                    if let Some((popup_id, generation)) = popup_pointer_lost {
                        self.request_pointer_capture_lost_for(
                            Some(PopupPointerOwner::Popup(popup_id)),
                            Some(generation),
                        );
                    }
                    if popup_unmapped.is_some() {
                        self.popup_applied_generation = None;
                        self.popup_applied_id = None;
                    }
                    if popup_focus_out {
                        // 任一 popup 先失焦后，主连接复核焦点去向。
                        // FocusOut -> Main/本窗口内任一 popup 属于内部转移；
                        // root、PointerRoot、None 或其它窗口才是外部失焦。
                        match self.input_focus_target_checked() {
                            Ok(Some(target)) => {
                                // 弹层间或 Popup -> Main 的内部切换同样要让旧
                                // 上下文的迟到 Commit/Preedit 失效；只能清理实际
                                // 发出 FocusOut、且最终没有重新获得焦点的上下文。
                                // GrabKeyboard/瞬态焦点回弹也可能产生 FocusOut，
                                // 最终焦点仍在该层时不能误清它的已排队文本。
                                let mut reset_any = false;
                                for id in &popup_active_focus_out_ids {
                                    let source = ImeTarget::Popup(id.clone());
                                    if target != source {
                                        self.reset_ime_source_after_focus_change(&source);
                                        reset_any = true;
                                    }
                                }
                                if reset_any {
                                    self.ime_epoch.advance();
                                }
                                if let Some(event) = lifecycle_transition(&mut self.active, true) {
                                    out.push(event);
                                }
                            }
                            Ok(None) => {
                                self.request_native_popup_dismiss_on_external_focus_loss(&mut out);
                            }
                            Err(error) => {
                                eprintln!("[y901] X11 查询 input focus 失败：{error}");
                                self.request_native_popup_dismiss_on_external_focus_loss(&mut out);
                            }
                        }
                    }
                    // 拖放等待 SelectionNotify 有独立期限；每片 8ms 轮询后检查，
                    // 避免源崩溃后状态和临时 requestor 永久残留。
                    self.expire_xdnd(Instant::now());
                    // IME 事件必须最后并入：本批主窗口/原生弹层的焦点切换
                    // 已经先写进 `out`，runtime 会逐条 after_event 推进 epoch，
                    // 再把这里携带旧 epoch 的 Commit/Preedit 丢掉。若提前 drain，
                    // 弹层 FocusOut 会排在旧 Commit 之后，世代栅栏无法生效。
                    self.push_active_ime_events(&mut out);
                    if !out.is_empty() || timeout_ms == 0 || std::time::Instant::now() >= deadline {
                        return out;
                    }
                    if self.woken.swap(false, Ordering::SeqCst) {
                        self.push_active_ime_events(&mut out);
                        return out;
                    }
                }
                // **错误不能当“没有事件”，也不能一律当“断线”。**
                //
                // `poll_events` 内部已过滤 `WouldBlock`/`TimedOut`（返回空事件）
                // 并对 `Interrupted` 重试，所以能到这里的 `Err` 分两类：
                //
                // 1. **连接已不可用**（EOF / 真实读错 / 不完整包）→ 标记 forced close；
                // 2. **配置失败**（`set_nonblocking` / `set_read_timeout` 报错，如 EINVAL）→ **不是断线**，
                //    它是我们自己写错的信号；把它当断线会让所有窗口在首帧后集体关闭（已发生）。
                Err(e) => {
                    let msg = e.to_string();
                    if msg.starts_with("set_") {
                        // 配置错误：只报一次，不退出。
                        // 留在这里是为了让 bug 可见（否则又回到"静默空转"）。
                        eprintln!("[y901] X11 轮询配置错误（非断线）：{msg}");
                    } else if !self.terminated {
                        eprintln!(
                            "[y901] X11 连接已不可用：{msg}（标记 forced close，不询问 Host）"
                        );
                        self.forced_close = true;
                        self.terminated = true;
                        out.extend(self.xinput2_touch.cancel_all());
                    }
                    return out;
                }
            }
        }
    }

    fn waker(&self) -> Arc<dyn Waker> {
        struct W(Arc<AtomicBool>);
        impl Waker for W {
            fn wake(&self) {
                // 只置位，不打断系统调用：`poll` 最多 8ms 后就会看到它
                self.0.store(true, Ordering::SeqCst);
            }
        }
        Arc::new(W(self.woken.clone()))
    }
}

/// 把 IME 客户端里已到达的事件转成 `RawEvent`（**非阻塞**）。
///
/// - `Preedit` → `RawEvent::ImePreedit`（只画不插入，带可选光标）
/// - `Commit`  → `RawEvent::Ime { composition: false }`（正式插入）
///
/// 为何放在这里而不在 `map_event`：IME 事件不来自 X11 事件序列，
/// 而来自 IBus 信号线程，它们只能在“每轮轮询结尾”统一并入。
fn push_ime_events(ime: &mut Box<dyn crate::ime::ImeClient>, out: &mut Vec<RawEvent>, epoch: u64) {
    for ev in ime.take_events() {
        match ev {
            crate::ime::ImeEvent::Preedit {
                text,
                cursor,
                attributes,
            } => {
                let mut preedit = y901_ui::Composition::empty();
                preedit.set_with_metadata(text, None, cursor, attributes, []);
                out.push(RawEvent::ImePreedit { preedit, epoch });
            }
            crate::ime::ImeEvent::Commit(text) => out.push(RawEvent::Ime {
                text,
                composition: false,
                epoch,
            }),
            crate::ime::ImeEvent::DeleteSurroundingText {
                snapshot,
                offset_chars,
                count_chars,
            } => {
                if let Some(request) =
                    TextStoreDeleteRequest::from_ibus(&snapshot, epoch, offset_chars, count_chars)
                {
                    out.push(RawEvent::ImeDelete { request });
                }
            }
        }
    }
}

impl Presenter for X11Window {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法调整尺寸".to_string());
        }
        let width =
            u16::try_from(width).map_err(|_| format!("X11 呈现宽度 {width} 超过 u16::MAX"))?;
        let height =
            u16::try_from(height).map_err(|_| format!("X11 呈现高度 {height} 超过 u16::MAX"))?;
        if width == 0 || height == 0 {
            return Err(format!("X11 呈现尺寸不能为 0：请求 {width}x{height}"));
        }
        if width == self.width && height == self.height {
            return Ok(());
        }

        let (old_w, old_h) = (self.width, self.height);
        let old_hints = encode_x11_size_hints(
            &mut self.conn,
            self.wid,
            self.window_attributes,
            old_w as u32,
            old_h as u32,
            self.dpi_scale,
        )
        .map_err(|error| format!("校验旧窗口尺寸约束失败：{error}"))?;
        let new_hints = encode_x11_size_hints(
            &mut self.conn,
            self.wid,
            self.window_attributes,
            width as u32,
            height as u32,
            self.dpi_scale,
        )
        .map_err(|error| format!("校验新窗口尺寸约束失败：{error}"))?;
        let packet = crate::encode::encode_configure_window(
            self.wid,
            &[
                (crate::encode::ConfigureMask::Width, width as u32),
                (crate::encode::ConfigureMask::Height, height as u32),
            ],
        );
        let floor_sequence = self.conn.sequence().wrapping_add(1);
        // 与 DPI 更新同一顺序：先让服务器更新约束，再请求几何。固定尺寸窗口
        // 若先发 ConfigureWindow，会被旧 min=max 夹回原大小。
        if let Some(hints) = new_hints.as_deref() {
            if let Err(error) = self.conn.send(hints) {
                let error = format!("发送窗口尺寸约束失败，连接状态不确定：{error}");
                self.mark_state_uncertain(&error);
                return Err(error);
            }
        }
        if let Err(error) = self.conn.send(&packet) {
            let error = format!("发送窗口尺寸请求失败，连接状态不确定：{error}");
            self.mark_state_uncertain(&error);
            return Err(error);
        }
        if let Err(error) = self.conn.flush() {
            let error = format!("窗口尺寸请求 flush 失败，连接状态不确定：{error}");
            self.mark_state_uncertain(&error);
            return Err(error);
        }
        let sync_errors = match self.conn.sync() {
            Ok(errors) => errors,
            Err(error) => {
                let error = format!("无法确认 X server 最新窗口状态：{error}");
                self.mark_state_uncertain(&error);
                return Err(error);
            }
        };
        let (transaction_errors, unrelated_errors) =
            partition_scale_sync_errors(sync_errors, floor_sequence);
        self.note_main_poll_errors(&unrelated_errors);
        if !transaction_errors.is_empty() {
            let mut error = format!("X server 拒绝窗口尺寸/约束请求：{transaction_errors:?}");
            if let Err(rollback_error) =
                self.rollback_scale_configure(old_w, old_h, old_hints.as_deref())
            {
                error.push_str("；回滚旧尺寸失败：");
                error.push_str(&rollback_error);
                self.mark_state_uncertain(&error);
            }
            return Err(error);
        }

        if !self.soft.resize(width as u32, height as u32) {
            let mut error =
                format!("X server 已调整到 {width}x{height}，但软后端拒绝重建同尺寸缓冲");
            if let Err(rollback_error) =
                self.rollback_scale_configure(old_w, old_h, old_hints.as_deref())
            {
                error.push_str("；回滚旧尺寸失败：");
                error.push_str(&rollback_error);
                self.mark_state_uncertain(&error);
            }
            return Err(error);
        }

        self.rebuild_shm(width, height);
        self.owner_origin = None;
        self.pointer_refresh_pending = true;
        self.stale_configure.set(Some((old_w, old_h)));
        self.pending_client_size = None;
        self.width = width;
        self.height = height;
        self.resize_gpu_surface(width as u32, height as u32);
        Ok(())
    }

    fn present(&mut self, pixels: &[u8], width: u32, height: u32) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法上屏".to_string());
        }
        if width != self.width as u32 || height != self.height as u32 {
            return Err(format!(
                "X11 present 尺寸 {width}x{height} 与当前客户区 {}x{} 不一致，拒绝静默裁剪",
                self.width, self.height
            ));
        }
        let w = width as u16;
        let h = height as u16;

        // 优先走共享内存：一次 memcpy + 一个 40 字节请求
        if let Some(state) = self.shm.as_mut() {
            if state.w == w && state.h == h {
                let need = w as usize * h as usize * 4;
                if pixels.len() >= need {
                    state.seg.write(&pixels[..need])?;
                    self.conn.send(&crate::encode::encode_shm_put_image(
                        state.major,
                        &crate::encode::ShmPutImageArgs {
                            drawable: self.wid,
                            gc: self.gc,
                            total_width: w,
                            total_height: h,
                            src_x: 0,
                            src_y: 0,
                            src_width: w,
                            src_height: h,
                            dst_x: 0,
                            dst_y: 0,
                            depth: self.depth,
                            // false：不要求完成事件（我们不做阻塞等待，
                            // 下一帧的 ShmPutImage 会自然排在后面）
                            send_event: false,
                            shmseg: state.seg_id,
                            offset: 0,
                        },
                    ))?;
                    self.conn.flush()?;
                    return Ok(());
                }
            }
        }

        self.conn
            .put_image_bgra(self.wid, self.gc, w, h, pixels, self.depth)?;
        Ok(())
    }
}

impl WindowBackend for X11Window {
    fn debug_waker(&self) -> Option<Arc<dyn Waker>> {
        Some(<Self as EventSource>::waker(self))
    }

    fn after_event(&mut self, tree: &mut UiTree) {
        if self.terminated || self.forced_close {
            return;
        }
        let identity = ime_focus_identity(tree);
        if self.ime_epoch.observe(identity) {
            // 事件已经被 runtime 派发，旧组合必须在这里取消；同一批事件尾部的
            // IME Commit 会在分发前按旧 epoch 被拒绝。
            self.reset_ime_after_focus_change();
        }
    }

    fn ime_event_is_current(&self, epoch: u64) -> bool {
        // epoch 0 仍由 runtime 当作“无版本后端”处理；X11 现在总会写入非零
        // 世代，只有窗口身份仍存活且世代完全一致才接受。
        self.ime_epoch
            .accepts(epoch, self.terminated || self.forced_close)
    }

    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    fn set_inspector_overlay(
        &mut self,
        overlay: Option<y901_runtime::inspector::InspectorOverlay>,
    ) {
        self.inspector_overlay = overlay;
    }

    fn request_focus(&mut self) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法请求聚焦".to_string());
        }

        let ewmh = self.request_net_active_window();
        if ewmh.is_ok() {
            // `SendEvent` 只保证请求进了 WM 的事件队列；给 WM 一个很短的
            // 调度窗口，再以真实 input focus 判断它是否接受。
            std::thread::sleep(std::time::Duration::from_millis(10));
            if self.input_focus_stays_in_window_checked()? {
                return Ok(());
            }
        }

        let fallback = self.conn.set_input_focus(self.wid);
        if fallback.is_ok() && self.input_focus_stays_in_window_checked()? {
            return Ok(());
        }

        let mut error = String::from("聚焦请求未生效");
        match ewmh {
            Ok(()) => error.push_str("：窗口管理器未激活窗口"),
            Err(ewmh_error) => {
                error.push_str("：EWMH _NET_ACTIVE_WINDOW 失败（");
                error.push_str(&ewmh_error);
                error.push('）');
            }
        }
        if let Err(fallback_error) = fallback {
            error.push_str("；SetInputFocus 回退失败（");
            error.push_str(&fallback_error);
            error.push('）');
        } else {
            error.push_str("；SetInputFocus 回退后焦点仍不在本窗口");
        }
        Err(error)
    }

    fn apply_window_attributes(&mut self, attributes: WindowAttributes) -> Result<(), String> {
        self.apply_window_attributes_runtime(attributes)
    }

    /// 语义：可阻塞至多 `wait_ms`；可否决关闭走 `RawEvent::Close`，
    /// 不可恢复终止通过 [`Self::take_forced_close`] 单独交付。
    fn wait_events(&mut self, wait_ms: u32) -> Option<Vec<RawEvent>> {
        if self.terminated {
            return Some(Vec::new());
        }
        // 帧边界产生的窗口事件先交付：它们来自上一帧的缩放提交/位置复查，
        // 必须早于本轮输入，否则应用会先按旧 DPI 处理输入。
        let mut early = std::mem::take(&mut self.pending_window_events);
        if let Some(scale) = self.pending_scale_event.take() {
            early.insert(
                0,
                RawEvent::Window {
                    event: WindowEvent::ScaleChanged(scale),
                },
            );
        }
        // 原生弹层在独立连接上；主窗口空闲等待时也必须按短切片轮询它，
        // 否则菜单 hover / 点击最多要等满 idle_wait（默认 100ms）。
        let mut wait_ms = if !self.popup_surfaces.is_empty() {
            wait_ms.min(8)
        } else {
            wait_ms
        };
        // 已有帧边界事件时不再等待：这些事件属于上一帧，必须立即交付；
        // 否则没有平台事件时会白白多等一个 idle timeout。
        if !early.is_empty() {
            wait_ms = 0;
        }
        // GPU 退避到期必须打断空闲等待；CPU 已上屏，不需要返回 `RetryScheduled`，
        // 但事件循环也不能睡过下一次恢复尝试。
        wait_ms = cap_wait_for_gpu_retry(wait_ms, self.gpu_runtime.wait_cap_ms(Instant::now()));
        // 全屏下的 Esc：`translate`（`&self`）只能置标志，在这里（`&mut self`）执行切换。
        if self.want_exit_fs.replace(false) && self.fullscreen {
            if let Err(e) = self.set_fullscreen(false) {
                eprintln!("[y901] 退出全屏失败：{e}");
            }
        }
        // **运行期缩放检查**：只在注入过重建配方时才有成本（默认零开销）。
        // 节流 1 秒：桌面改缩放是低频操作，而这里是每帧入口。
        let mut resized = None;
        if self.rescale.is_some() {
            let interval = std::env::var("Y901_X11_DPI_POLL_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(1000);
            if self.last_dpi_check.elapsed().as_millis() as u64 >= interval {
                self.last_dpi_check = std::time::Instant::now();
                resized = self.refresh_scale_now();
            }
        }
        // **运行期主题跟随**：只在显式选择 `ThemeMode::System` 时有成本。
        // XSettings 的值在设置管理器窗口的属性上，轮询比给陌生窗口选
        // PropertyChangeMask 更简单可靠；默认 1 秒一次与 DPI 轮询同量级。
        if self.theme_mode == Some(y901_ui::theme::ThemeMode::System) {
            let interval = std::env::var("Y901_X11_THEME_POLL_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(1000);
            if self.last_theme_check.elapsed().as_millis() as u64 >= interval {
                self.last_theme_check = std::time::Instant::now();
                if let Some(theme) = self.refresh_theme_now() {
                    self.pending_theme_update = Some(theme);
                }
            }
        }
        // **系统字体热刷新（Linux）**：与 DPI/主题共用节流轮询；签名不变时
        // 闭包直接返回 `Ok(None)`，不重建软后端。默认 1 秒一次，可用
        // `Y901_X11_FONT_POLL_MS` 覆盖（测试/诊断用）。
        let mut fonts_refreshed = None;
        if self.font_refresh.is_some() {
            let interval = std::env::var("Y901_X11_FONT_POLL_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(1000);
            if self.last_font_check.elapsed().as_millis() as u64 >= interval {
                self.last_font_check = std::time::Instant::now();
                fonts_refreshed = self.refresh_fonts_now();
            }
        }
        let mut raws = self.poll(wait_ms);
        if !early.is_empty() {
            early.extend(raws);
            raws = early;
        }
        if let Some((w, h)) = resized {
            // 合成一个 Resize：`run_loop` 只认事件，重排/全量失效都由它统一处理。
            raws.push(RawEvent::Resize {
                w: w as u32,
                h: h as u32,
            });
        }
        if let Some((w, h)) = fonts_refreshed {
            // 字体刷新不改变窗口尺寸/缩放，但必须让 run_loop 走 relayout
            //（清布局缓存 + 按新度量完整重排 + 整树失效）；同尺寸 Resize 是
            // 现有后端统一的重排触发信号。若本轮缩放刷新已发出同一尺寸，
            // 不重复合成事件。
            if resized != Some((w, h)) {
                raws.push(RawEvent::Resize {
                    w: w as u32,
                    h: h as u32,
                });
            }
        }
        Some(raws)
    }

    fn take_forced_close(&mut self) -> bool {
        // 只取走一次性通知位；`terminated` 是后端内部的终止态，必须保留，
        // 这样 runtime 消费通知后，迟到的属性更新/聚焦不会再次触碰死窗口。
        std::mem::take(&mut self.forced_close)
    }

    fn viewport(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    /// 语义：先把光栅器尺寸对齐窗口，再按新视口整树重排并全量失效。
    fn relayout(&mut self, tree: &mut UiTree) {
        if self.terminated {
            return;
        }
        let (w, h) = self.size();
        // 尺寸变化可能伴随客户区原点变化；下一次同步弹层时重查。
        self.owner_origin = None;
        // 软缓冲（帧缓冲）必须与窗口同尺寸：`present` 按 `soft.pixels()` 的
        // 长度上传，缓冲小于窗口就只会画出左上角。
        self.soft.resize(w as u32, h as u32);
        self.resize_gpu_surface(w as u32, h as u32);
        // MIT-SHM 段是**按尺寸**建的：尺寸一变，旧段就不能再用（`present` 会因
        // `state.w != w` 掉到分块 PutImage 的慢路径）。这里重建一次，保住快路径。
        // 为什么不在 `present` 里就地重建：`present` 拿不到"这是新尺寸第一次上屏"
        // 的信息，逐帧重建段会反复 mmap/attach。`relayout` 每次真正 resize 只调一次。
        if let Some(state) = self.shm.as_ref() {
            if state.w != w || state.h != h {
                self.rebuild_shm(w, h);
            }
        }
        if std::mem::take(&mut self.layout_cache_invalidation_pending) {
            tree.clear_layout_cache();
        }
        tree.layout(Size::new(w as f32, h as f32), &self.soft);
        tree.invalidate_all();
    }

    /// 脏区判定在 `render_tree` 内部（本层是唯一判定点）。
    fn render(&mut self, tree: &mut UiTree) -> Result<RenderOutcome, String> {
        // GPU 重试到期时即使树本来 clean，也会主动整窗标脏并重新提交。
        // 这里只生成 outcome；实际 skip 与 Present 在 `render_tree_inner` 内。
        let gpu_retry_due =
            self.gpu.is_none() && self.gpu_runtime.pending_retry_due(Instant::now());
        let had_dirty = gpu_retry_due || !tree.dirty().is_empty();
        self.render_tree_inner(tree, gpu_retry_due)?;
        Ok(if had_dirty {
            RenderOutcome::Presented
        } else {
            RenderOutcome::Skipped
        })
    }

    /// 运行时切换全屏（EWMH）。
    ///
    /// 只发 ClientMessage，边框/几何由 WM 恢复。无 WM 时消息被忽略（不报错）。
    fn set_fullscreen(&mut self, on: bool) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法切换全屏".to_string());
        }
        if self.fullscreen == on {
            return Ok(()); // 状态机：不重复发
        }
        let root = self.conn.info().root;
        fullscreen_atoms(&mut self.conn, self.wid, root, on)?;
        self.fullscreen = on;
        Ok(())
    }

    /// 程序化窗口状态切换（EWMH 最大化 / ICCCM 最小化 / Map 恢复）。
    ///
    /// 后台协议只负责“请求”：真正的状态转换由窗口管理器实施，随后由
    /// `Self::refresh_window_state` 读取 `WM_STATE` / `_NET_WM_STATE` 并上报
    /// [`WindowEvent::StateChanged`]。这里不伪造事件；无 WM 时请求被忽略。
    fn set_window_state(&mut self, state: WindowState) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法切换窗口状态".to_string());
        }
        request_window_state(&mut self.conn, self.wid, self.root, state)
    }

    fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        if self.terminated {
            return Err("窗口已终止，无法切换主题".to_string());
        }
        self.soft.set_theme(theme)?;
        for entry in self.popup_surfaces.iter_mut() {
            entry.surface.set_theme(theme)?;
        }
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.set_theme(theme);
        }
        Ok(())
    }

    fn take_system_theme_update(&mut self) -> Option<Theme> {
        if self.theme_mode != Some(y901_ui::theme::ThemeMode::System) {
            return None;
        }
        self.pending_theme_update.take()
    }

    fn suppress_system_theme_updates(&mut self) {
        self.theme_mode = None;
        self.pending_theme_update = None;
    }

    /// 渲染前消费平台待办：关闭失焦的原生弹层、定位 IME、更新系统光标。
    fn after_frame(&mut self, tree: &mut UiTree, host: &mut dyn Host) {
        if self.terminated {
            return;
        }
        if let Some(font) = host.take_font_request() {
            match self.set_font_inner(&font) {
                Ok(()) => self.relayout(tree),
                Err(error) => eprintln!("[y901] X11 切换字体失败：{error}"),
            }
        }
        // 平台丢失/owner 切换时旧 grab 的 Ungrab+Sync 可能暂时失败。保持
        // main_pointer_grabbed 与按键位，不跨帧遗忘；确认成功后才清状态。
        if self.main_pointer_release_pending
            && self.release_main_pointer_grab_checked("deferred pointer release")
        {
            self.main_pointer_buttons = 0;
        }
        let mut frame = native_popup_frame_for(tree);
        // 必须早于 close_native_popups：捕获目标还在树/浮层里时才能收到
        // pointer_capture_lost；随后关闭路径看到 capture 已空即可幂等收尾。
        self.reconcile_pointer_capture_loss(tree, &mut frame);
        let dismissed = if std::mem::take(&mut self.dismiss_native_popups) {
            tree.close_native_popups()
        } else {
            0
        };
        if dismissed > 0 {
            // 关闭会改变可见栈；Lost 已在关闭前收口，这里只刷新供 render 用的
            // 同帧快照。
            frame = native_popup_frame_for(tree);
        }
        // 命令、idle、动画和本帧的 dismiss 都可能改变控件焦点而不产生新的
        // 平台事件；after_event 看不到这种变化，必须在帧边界再观察一次。
        let ime_identity_changed =
            observe_ime_focus_after_frame(&mut self.ime_epoch, ime_focus_identity(tree));
        if ime_identity_changed {
            self.reset_ime_after_focus_change();
        }
        self.reconcile_pointer_source(&frame);
        // 无弹层或弹层已把指针交还主窗口时，外部冲突解除后不能等到下一次
        // MouseDown 才恢复抓取；帧边界沿用同一退避重试。
        if matches!(frame.pointer_owner, Some(PopupPointerOwner::Main) | None)
            && self.main_pointer_buttons != 0
            && !self.main_pointer_grabbed
            && !self.main_pointer_release_pending
        {
            self.ensure_main_pointer_grab();
        }

        let current_ime_owner = frame.focus_owner.clone().unwrap_or(PopupFocusOwner::Main);
        let ime_owner_changed = match &self.last_ime_owner {
            Some(previous) => previous != &current_ime_owner,
            // 第一次观测到的 owner 即使已经是 Popup，也隐含从 Main 切换而来。
            None => current_ime_owner != PopupFocusOwner::Main,
        };
        let ime_target = self.ime_target_for_frame(&frame);
        let epoch_before_target_sync = self.ime_epoch.current();
        if self.popup_ime_isolated {
            self.sync_ime_target_for_frame(&frame);
        }
        if ime_owner_changed
            && !ime_identity_changed
            && self.ime_epoch.current() == epoch_before_target_sync
        {
            // owner 变化但没有改变实际 InputContext（单上下文兼容模式，或
            // owner 仍映射到 Main）时，仍要取消旧控件组合态并推进世代。
            // 隔离模式下若 target 已切换，set_active_ime_target 已完成
            // Reset/FocusOut 和世代推进，不再重复清理新上下文。
            self.reset_ime_after_focus_change();
            self.ime_epoch.advance();
        }
        self.last_ime_owner = Some(current_ime_owner);
        let requested_ids: Vec<String> = match &frame.plan {
            NativePopupPlan::Surfaces { layers, .. } => {
                layers.iter().map(|layer| layer.id.clone()).collect()
            }
            NativePopupPlan::NoStack
            | NativePopupPlan::NoSurface { .. }
            | NativePopupPlan::Modal { .. }
            | NativePopupPlan::FailClosed { .. } => Vec::new(),
        };
        let lost_native = self.last_native_popup_ids != requested_ids;

        // 新原生表面要到 render 阶段才真正建窗。先不要提交 IME：若建窗失败，
        // render 会回退 Overlay 并请求下一帧重排；过渡帧不能把“自然位置”的
        // 候选先钉出去，回退确认后由控件在下一次输入时按夹取后的矩形重报。
        let awaiting_surface = requested_ids
            .iter()
            .any(|id| self.popup_surfaces.find(id).is_none());

        if dismissed > 0 || lost_native {
            // 关闭/切换帧不使用坐标猜测，也不调用 Host：旧坐标一旦被缓存型
            // Host 返回就会复活。只消费本帧栈快照里的 owner 身份；下层
            // Overlay owner 使用 layer 几何，原生 owner 必须已存在对应表面。
            //
            // 新表面要到 render 才创建。此时 pending 必须留在树里，下一帧
            // 表面与 generation 提交后再消费；提前 take 会让候选点永久丢失。
            if !awaiting_surface {
                let pending = tree.take_pending_ime();
                if let Some(anchor) = frame.ime_anchor.as_ref() {
                    if self.ime_anchor_ready(&frame, anchor) {
                        self.set_ime_anchor_position(anchor, frame.ime_owner_rect, &ime_target);
                    }
                } else if let Some(pos) = pending {
                    if frame.focus_owner.is_none()
                        && tree.popup_hosting() == PopupHosting::NativeWhenClipped
                        && !tree
                            .popups()
                            .iter()
                            .any(|popup| popup.widget().is_open() && !popup.rect().is_empty())
                    {
                        // 最后一个可见浮层已关闭时树不再发布栈/anchor；此时任何仍存活的
                        // popup owner 都已被 prune 或 close 清理，剩余 pending 只可能是
                        // 同帧主树新候选。
                        self.set_ime_position(pos.x, pos.y, None, &ime_target);
                    }
                }
            }
        } else if !awaiting_surface {
            if let Some(anchor) = frame.ime_anchor.as_ref() {
                if self.ime_anchor_ready(&frame, anchor) {
                    self.set_ime_anchor_position(anchor, frame.ime_owner_rect, &ime_target);
                }
                // 候选点是瞬时请求。后端尝试消费后必须清掉 pending，避免
                // 下一帧把旧点再次套到新几何上。
                let _ = tree.take_pending_ime();
            } else if let Some((x, y)) = host.ime_position(tree) {
                let caret = tree.focused_ime_caret_rect();
                self.set_ime_position(x, y, caret, &ime_target);
            }
        }

        // surrounding-text 与候选窗定位同属帧边界投影。活动组合态、密码/禁用态
        // 与非文本控件的快照为 `None`，平台层据此清理旧文本；过渡帧（等待新原生
        // 表面创建）不提交，避免把旧 owner 的上下文提前钉到新上下文。
        if !awaiting_surface && self.ime_focused && !matches!(ime_target, ImeTarget::Unavailable) {
            let snapshot = tree.focused_ime_text_store_snapshot(X11_TEXT_INPUT_CAPABILITIES);
            self.set_ime_surrounding_on_target(&ime_target, snapshot.as_ref());
        }

        if self.pointer_refresh_pending {
            self.refresh_pointer_from_server();
        }

        if let Some(pos) = self.last_pointer {
            let shape = cursor_shape(tree.cursor_at(pos));
            if let Err(error) = self.set_cursor(shape) {
                eprintln!("[y901] X11 设置系统光标失败：{error}");
            }
            let popup_needs_apply = self.popup_cursor_now != shape
                || (self.cursors.is_some() && self.popup_cursor_applied != Some(shape));
            if !self.popup_surfaces.is_empty() && popup_needs_apply {
                if let Err(error) = self.set_popup_cursor(shape) {
                    eprintln!("[y901] X11 设置原生弹层光标失败：{error}");
                }
            }
        }
        self.last_native_popup_ids = requested_ids;
        // 帧边界统一给 pending 一次机会；失败时 retry_at 保证不会每帧做同步往返。
        self.restore_main_focus_after_native_popup_loss();
        // 窗口几何/状态查询放在最后：前面的关闭、焦点与 IME 收口可能已经
        // 改变窗口属性；这里只读、失败不改变已上报状态。
        if std::mem::take(&mut self.window_pos_check_pending) {
            self.refresh_window_position();
        }
        if std::mem::take(&mut self.window_state_check_pending) {
            self.refresh_window_state();
        }
    }

    /// 本后端的分阶段统计种类（X11 = CPU + MIT-SHM 或 EGL/GLES3）。
    fn render_stats_backend(&self) -> Option<BackendKind> {
        Some(BackendKind::X11)
    }

    /// 调试 probe 的按需统计：覆盖 `Collector` 的当前窗口采样位。
    fn set_forced_render_stats(&mut self, enabled: bool) -> bool {
        self.stats.set_forced(enabled);
        true
    }

    /// 取走本帧统计（**取走语义**：第二次调用必为 `None`）。
    fn take_render_stats(&mut self) -> Option<RenderStats> {
        self.stats.take()
    }

    /// 运行期切换字体；成功后弹层在下一帧按新字体配方重建，调用方需重排。
    fn set_font(&mut self, font: &FontConfig) -> Result<(), String> {
        self.set_font_inner(font)
    }
}

/// 内部原子化（取回原子 ID）。
fn intern(conn: &mut Connection, name: &[u8]) -> Result<u32, String> {
    conn.send(&crate::encode_intern_atom(name, false))?;
    conn.flush()?;
    // InternAtom 的响应必须单独读：`sync()` 会丢弃非当前序列的响应
    conn.read_reply_u32()
}

/// 编码 `ChangeProperty`（窗口标题属性；类型由调用方按 ICCCM/EWMH 指定）。
fn encode_change_title(wid: u32, name_atom: u32, type_atom: u32, title: &str) -> Vec<u8> {
    crate::encode_change_property(
        wid,
        name_atom,
        type_atom,
        8,
        crate::PropMode::Replace,
        title.as_bytes(),
    )
}

/// `Key` 的调试名（报告与测试用）。
pub fn key_name(k: Key) -> String {
    match k {
        Key::Char(c) => format!("Char({c:?})"),
        Key::Enter => "Enter".into(),
        Key::Escape => "Escape".into(),
        Key::Backspace => "Backspace".into(),
        Key::Tab => "Tab".into(),
        Key::Delete => "Delete".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "PageUp".into(),
        Key::PageDown => "PageDown".into(),
        Key::Function(n) => format!("F{n}"),
        Key::Unknown => "Unknown".into(),
    }
}

/// 修饰键展示（测试用）。
pub fn mods_name(m: &Modifiers) -> String {
    format!(
        "{}{}{}",
        if m.shift { "Shift+" } else { "" },
        if m.ctrl { "Ctrl+" } else { "" },
        if m.alt { "Alt+" } else { "" }
    )
}

/// 尝试启用 MIT-SHM：探测扩展 → 查版本 → 建段 → 挂载。
///
/// 返回：`Ok(None)` = 服务器不支持（正常情况，调用方应回退）；
/// `Err` = 支持但启用过程出错（同样回退，但要打日志）。
fn try_enable_shm(
    conn: &mut Connection,
    seg_id: u32,
    width: u16,
    height: u16,
    _depth: u8,
) -> Result<Option<ShmState>, String> {
    // 强制回退开关：用于验证"没有 SHM 时画面也对"以及性能对比
    if std::env::var_os("Y901_NO_SHM").is_some() {
        return Ok(None);
    }
    let Some(major) = conn.query_extension(b"MIT-SHM")? else {
        return Ok(None);
    };
    let (vmajor, vminor) = conn.shm_query_version(major)?;
    if vmajor == 0 && vminor == 0 {
        return Ok(None);
    }
    let bytes = width as usize * height as usize * 4;
    let seg = crate::shm::ShmSegment::new(bytes)?;
    let shmid = seg.id() as u32;
    conn.send(&crate::encode::encode_shm_attach(
        major, seg_id, shmid, false,
    ))?;
    conn.flush()?;
    let errs = conn.sync()?;
    if !errs.is_empty() {
        return Err(format!("ShmAttach 报错：{errs:?}"));
    }
    Ok(Some(ShmState {
        major,
        seg_id,
        seg,
        w: width,
        h: height,
    }))
}

/// 用服务器内置 `"cursor"` 字体的字形创建全部光标。
///
/// 字形号来自 X11 的 `cursorfont.h`：`XC_left_ptr` = 68、`XC_xterm` = 152、
/// `XC_hand2` = 60、`XC_sb_h_double_arrow` = 108、`XC_sb_v_double_arrow` = 116、
/// `XC_fleur` = 52。
fn create_cursors(conn: &mut Connection, base: u32) -> Result<Cursors, String> {
    let font = base | 0x20;
    conn.send(&crate::encode::encode_open_font(font, b"cursor"))?;
    conn.flush()?;
    let errs = conn.sync()?;
    if !errs.is_empty() {
        return Err(format!("OpenFont(cursor) 报错：{errs:?}"));
    }
    const SHAPES: [(u16, u32); 6] = [
        (68, 0x21),
        (152, 0x22),
        (60, 0x23),
        (108, 0x24),
        (116, 0x25),
        (52, 0x26),
    ];
    let mut ids = [0u32; 6];
    for (i, (ch, off)) in SHAPES.iter().enumerate() {
        let cid = base | off;
        conn.send(&crate::encode::encode_create_glyph_cursor(
            cid,
            font,
            *ch,
            font,
            *ch,
            (0, 0, 0),
            (0xFFFF, 0xFFFF, 0xFFFF),
        ))?;
        ids[i] = cid;
    }
    conn.flush()?;
    let errs = conn.sync()?;
    if !errs.is_empty() {
        return Err(format!("CreateGlyphCursor 报错：{errs:?}"));
    }
    Ok(Cursors { font, ids })
}

/// 发 EWMH 全屏消息（`_NET_WM_STATE` + `_NET_WM_STATE_FULLSCREEN`）。
///
/// 依据 freedesktop EWMH §7.6：发一个 `ClientMessage` 到 root，
/// `data[0] = 1`（`_NET_WM_STATE_ADD`）、`data[1]` 为要新增的属性 atom。
/// 事件掩码用 `SubstructureRedirect | SubstructureNotify`（EWMH 规定的发送对象是 root）。
///
/// **注意**：若没有 WM（如 Xvfb），本消息会被忽略，窗口不会真的全屏 ——
/// 这是 EWMH 的设计（全屏由 WM 实施），不是实现缺陷。
fn fullscreen_atoms(conn: &mut Connection, wid: u32, root: u32, add: bool) -> Result<(), String> {
    let state_atom = intern(conn, b"_NET_WM_STATE")?;
    let fs_atom = intern(conn, b"_NET_WM_STATE_FULLSCREEN")?;
    // data[0]: 1 = _NET_WM_STATE_ADD，0 = _NET_WM_STATE_REMOVE（EWMH §7.6）
    let action = if add { 1 } else { 0 };
    let ev = crate::encode::client_message_event(wid, state_atom, [action, fs_atom, 0, 0, 0]);
    // SubstructureRedirectMask = 1<<20, SubstructureNotifyMask = 1<<19
    conn.send(&crate::encode::encode_send_event(
        root,
        (1 << 20) | (1 << 19),
        &ev,
    ))?;
    Ok(())
}

/// 程序化窗口状态请求的协议计划。
///
/// 与 X server 解耦，便于离线单测：`request_window_state` 只负责按计划发请求，
/// 真正的状态转换由窗口管理器完成，随后由 [`X11Window::refresh_window_state`]
/// 读取 `WM_STATE` / `_NET_WM_STATE` 上报 `StateChanged`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowStatePlan {
    /// `Some(true)` = EWMH `_NET_WM_STATE_ADD`（双轴最大化）；
    /// `Some(false)` = `_NET_WM_STATE_REMOVE`；`None` = 不改 EWMH 状态。
    maximize_pair: Option<bool>,
    /// 发送 ICCCM `WM_CHANGE_STATE` + `IconicState`（请求最小化）。
    iconic: bool,
    /// 发送 `MapWindow`：ICCCM 允许客户端用 map 请求取消最小化。
    map: bool,
}

/// 目标状态 → 协议请求计划（纯函数）。
///
/// 为什么 `Normal` 也要发 `MapWindow`：最小化中的窗口必须先被 map 才能由
/// 客户端恢复；对已映射窗口这是无副作用的空操作。
fn plan_window_state(state: WindowState) -> WindowStatePlan {
    match state {
        WindowState::Normal => WindowStatePlan {
            maximize_pair: Some(false),
            iconic: false,
            map: true,
        },
        WindowState::Minimized => WindowStatePlan {
            maximize_pair: None,
            iconic: true,
            map: false,
        },
        WindowState::Maximized => WindowStatePlan {
            maximize_pair: Some(true),
            iconic: false,
            map: true,
        },
    }
}

/// 按计划发送窗口状态请求；无 WM 时 EWMH/ICCCM 消息会被忽略（不报错）。
///
/// 顺序：先 `MapWindow`（若需要）取消最小化，再发 EWMH 最大化/恢复，
/// 最后发 ICCCM 最小化。反序会让 WM 在 iconic 窗口上丢弃状态变更。
fn request_window_state(
    conn: &mut Connection,
    wid: u32,
    root: u32,
    state: WindowState,
) -> Result<(), String> {
    let plan = plan_window_state(state);
    // SubstructureRedirectMask = 1<<20, SubstructureNotifyMask = 1<<19
    const ROOT_MASK: u32 = (1 << 20) | (1 << 19);
    if plan.map {
        conn.send(&crate::encode_map_window(wid))?;
    }
    if let Some(add) = plan.maximize_pair {
        let state_atom = intern(conn, b"_NET_WM_STATE")?;
        let vert = intern(conn, b"_NET_WM_STATE_MAXIMIZED_VERT")?;
        let horz = intern(conn, b"_NET_WM_STATE_MAXIMIZED_HORZ")?;
        // data[0]: 1 = _NET_WM_STATE_ADD，0 = _NET_WM_STATE_REMOVE（EWMH §7.6）
        let action = if add { 1 } else { 0 };
        let ev = crate::encode::client_message_event(wid, state_atom, [action, vert, horz, 0, 0]);
        conn.send(&crate::encode::encode_send_event(root, ROOT_MASK, &ev))?;
    }
    if plan.iconic {
        let change_state = intern(conn, b"WM_CHANGE_STATE")?;
        // ICCCM §4.1.4：WM_CHANGE_STATE 的 data[0] 使用 IconicState(3)。
        let ev = crate::encode::client_message_event(wid, change_state, [3, 0, 0, 0, 0]);
        conn.send(&crate::encode::encode_send_event(root, ROOT_MASK, &ev))?;
    }
    conn.flush()?;
    let errors = conn.sync()?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("窗口状态请求发送失败：{errors:?}"))
    }
}

#[cfg(test)]
mod window_state_plan_tests {
    use super::{plan_window_state, WindowStatePlan};
    use y901_runtime::WindowState;

    #[test]
    fn maximize_maps_then_adds_both_ewmh_axes() {
        assert_eq!(
            plan_window_state(WindowState::Maximized),
            WindowStatePlan {
                maximize_pair: Some(true),
                iconic: false,
                map: true,
            }
        );
    }

    #[test]
    fn minimize_only_sends_icccm_iconic_request() {
        assert_eq!(
            plan_window_state(WindowState::Minimized),
            WindowStatePlan {
                maximize_pair: None,
                iconic: true,
                map: false,
            },
            "最小化不得同时发送恢复/最大化请求"
        );
    }

    #[test]
    fn normal_maps_and_removes_both_ewmh_axes() {
        assert_eq!(
            plan_window_state(WindowState::Normal),
            WindowStatePlan {
                maximize_pair: Some(false),
                iconic: false,
                map: true,
            }
        );
    }
}

/// XInput2 触控在窗口层的协商、翻译与取消路径。
#[cfg(all(test, target_os = "linux"))]
mod xinput2_window_tests {
    use super::{CreateArgs, PointerRoutingMode, X11Window};
    use crate::conn::Connection;
    use crate::encode::encode_send_event;
    use crate::xinput2::{encode_query_version, Xi2TouchEvent, Xi2TouchKind};
    use std::time::{Duration, Instant};
    use y901_runtime::{EventSource, RawEvent};
    use y901_ui::{Modifiers, MouseButton, PointerId, PointerKind, Size};

    fn require_display(test_name: &str) -> Option<String> {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => Some(display),
            _ => {
                if std::env::var_os("CI").is_some() {
                    panic!("{test_name} 需要 DISPLAY；CI 必须运行在 Xvfb 下");
                }
                eprintln!("[x11-test] 跳过 {test_name}：没有 DISPLAY");
                None
            }
        }
    }

    fn touch_window(display: &str) -> X11Window {
        let (cell_w, cell_h) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cell_w, cell_h);
        let engine = y901_render::MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell)
            .expect("字形引擎");
        let soft = y901_render::soft::SoftBackend::new(240, 160, Box::new(engine), cell, None)
            .expect("软光栅器");
        X11Window::create(CreateArgs {
            display,
            width: 240,
            height: 160,
            title: "xinput2 touch test",
            soft,
            fullscreen: false,
        })
        .expect("建窗")
    }

    /// 构造一条发往 `event` 窗口的 XI2 触控事件；默认 master/slave 设备固定为 5/7。
    fn touch(
        kind: Xi2TouchKind,
        sequence: u16,
        touch_id: u32,
        event: u32,
        event_x: i32,
        event_y: i32,
        mods_effective: u32,
    ) -> Xi2TouchEvent {
        Xi2TouchEvent {
            kind,
            sequence,
            device_id: 5,
            source_id: 7,
            touch_id,
            event,
            event_x,
            event_y,
            mods_effective,
        }
    }

    fn drain_window(window: &mut X11Window) {
        for _ in 0..16 {
            if window.poll(10).is_empty() {
                break;
            }
        }
    }

    #[test]
    fn window_xinput2_negotiation_matches_server_version() {
        let Some(display) = require_display("window_xinput2_negotiation_matches_server_version")
        else {
            return;
        };
        let window = touch_window(&display);
        let mut probe = Connection::connect(&display).expect("探测连接");
        let expected = match probe
            .query_extension(b"XInputExtension")
            .expect("QueryExtension")
        {
            None => false,
            Some(opcode) => {
                probe
                    .send(&encode_query_version(opcode, 2, 2))
                    .expect("发送 XIQueryVersion");
                probe.flush().expect("flush XIQueryVersion");
                let raw = probe.read_reply_u32().expect("读取 XIQueryVersion 响应");
                let major = (raw & 0xFFFF) as u16;
                let minor = (raw >> 16) as u16;
                (major, minor) >= (2, 2)
            }
        };
        assert_eq!(
            window.xinput2_touch_enabled, expected,
            "主窗口的触控启用状态必须与服务器实际协商的 XInput 版本一致"
        );
    }

    #[test]
    fn touch_translation_emits_exact_pointer_lifecycle() {
        let Some(display) = require_display("touch_translation_emits_exact_pointer_lifecycle")
        else {
            return;
        };
        let mut window = touch_window(&display);
        window.xinput2_touch_enabled = true;
        let wid = window.wid;

        let down = touch(Xi2TouchKind::Begin, 12, 0x101, wid, 65_536, -16_384, 0x0D);
        assert_eq!(
            window.translate_xinput2_touch(&down),
            Some(RawEvent::PointerDown {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 1.0,
                y: -0.25,
                button: MouseButton::Left,
                mods: Modifiers {
                    shift: true,
                    ctrl: true,
                    alt: true,
                },
            })
        );

        let moved = touch(Xi2TouchKind::Update, 13, 0x101, wid, 131_072, 32_768, 0);
        assert_eq!(
            window.translate_xinput2_touch(&moved),
            Some(RawEvent::PointerMove {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 2.0,
                y: 0.5,
            })
        );

        let up = touch(Xi2TouchKind::End, 14, 0x101, wid, 0, 0, 0);
        assert_eq!(
            window.translate_xinput2_touch(&up),
            Some(RawEvent::PointerUp {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 0.0,
                y: 0.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            })
        );

        assert_eq!(
            window.translate_xinput2_touch(&up),
            None,
            "结束后的重复 End 必须被状态机拒绝"
        );
        assert_eq!(
            window.translate_xinput2_touch(&moved),
            None,
            "结束后的 Update 必须被拒绝"
        );
        assert!(window.xinput2_touch.is_empty());
    }

    #[test]
    fn touch_translation_rejects_disabled_wrong_window_lost_owner_and_stale_sequence() {
        let Some(display) = require_display(
            "touch_translation_rejects_disabled_wrong_window_lost_owner_and_stale_sequence",
        ) else {
            return;
        };
        let mut window = touch_window(&display);
        let wid = window.wid;
        let begin = touch(Xi2TouchKind::Begin, 20, 0x202, wid, 0, 0, 0);

        window.xinput2_touch_enabled = false;
        assert_eq!(
            window.translate_xinput2_touch(&begin),
            None,
            "未启用触控时必须拒绝"
        );
        window.xinput2_touch_enabled = true;

        let wrong_window = touch(Xi2TouchKind::Begin, 21, 0x202, wid.wrapping_add(1), 0, 0, 0);
        assert_eq!(
            window.translate_xinput2_touch(&wrong_window),
            None,
            "发往其他窗口的触控必须拒绝"
        );
        assert!(window.xinput2_touch.is_empty());

        window.active_pointer_source = PointerRoutingMode::Lost;
        assert_eq!(
            window.translate_xinput2_touch(&begin),
            None,
            "owner Lost 期间必须拒绝"
        );
        window.active_pointer_source = PointerRoutingMode::Free;

        window.main_pointer_source_floor = Some(100);
        let stale = touch(Xi2TouchKind::Begin, 99, 0x202, wid, 0, 0, 0);
        assert_eq!(
            window.translate_xinput2_touch(&stale),
            None,
            "早于来源栅栏的序列必须丢弃"
        );
        let current = touch(Xi2TouchKind::Begin, 100, 0x202, wid, 0, 0, 0);
        assert!(
            window.translate_xinput2_touch(&current).is_some(),
            "序列等于栅栏时仍须接受"
        );
        assert!(!window.xinput2_touch.is_empty());
        let _ = window.xinput2_touch.cancel_all();
    }

    #[test]
    fn multiple_touches_receive_distinct_pointer_ids() {
        let Some(display) = require_display("multiple_touches_receive_distinct_pointer_ids") else {
            return;
        };
        let mut window = touch_window(&display);
        window.xinput2_touch_enabled = true;
        let wid = window.wid;

        let first = touch(Xi2TouchKind::Begin, 1, 10, wid, 65_536, 0, 0);
        let second = touch(Xi2TouchKind::Begin, 2, 11, wid, 131_072, 0, 0);
        let mut other_source = touch(Xi2TouchKind::Begin, 3, 10, wid, 196_608, 0, 0);
        other_source.source_id = 8;

        assert!(matches!(
            window.translate_xinput2_touch(&first),
            Some(RawEvent::PointerDown { pointer, .. }) if pointer == PointerId::new(1)
        ));
        assert!(matches!(
            window.translate_xinput2_touch(&second),
            Some(RawEvent::PointerDown { pointer, .. }) if pointer == PointerId::new(2)
        ));
        assert!(matches!(
            window.translate_xinput2_touch(&other_source),
            Some(RawEvent::PointerDown { pointer, .. }) if pointer == PointerId::new(3)
        ));

        assert_eq!(
            window.xinput2_touch.cancel_all(),
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(1),
                    kind: PointerKind::Touch,
                    x: 1.0,
                    y: 0.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 2.0,
                    y: 0.0,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(3),
                    kind: PointerKind::Touch,
                    x: 3.0,
                    y: 0.0,
                },
            ],
            "不同 touch id 与不同 slave source 都必须分配独立 PointerId"
        );
        assert!(window.xinput2_touch.is_empty());
    }

    #[test]
    fn external_focus_loss_cancels_active_touches_once() {
        let Some(display) = require_display("external_focus_loss_cancels_active_touches_once")
        else {
            return;
        };
        let mut window = touch_window(&display);
        window.xinput2_touch_enabled = true;
        let wid = window.wid;
        let first = touch(Xi2TouchKind::Begin, 1, 0x11, wid, 65_536, 32_768, 0);
        let second = touch(Xi2TouchKind::Begin, 2, 0x12, wid, 131_072, -32_768, 0);
        let update = touch(Xi2TouchKind::Update, 3, 0x12, wid, 98_304, 0, 0);
        assert!(window.translate_xinput2_touch(&first).is_some());
        assert!(window.translate_xinput2_touch(&second).is_some());
        assert!(window.translate_xinput2_touch(&update).is_some());

        let mut out = Vec::new();
        window.request_native_popup_dismiss_on_external_focus_loss(&mut out);
        let cancels: Vec<RawEvent> = out
            .into_iter()
            .filter(|event| matches!(event, RawEvent::PointerCancel { .. }))
            .collect();
        assert_eq!(
            cancels,
            vec![
                RawEvent::PointerCancel {
                    pointer: PointerId::new(1),
                    kind: PointerKind::Touch,
                    x: 1.0,
                    y: 0.5,
                },
                RawEvent::PointerCancel {
                    pointer: PointerId::new(2),
                    kind: PointerKind::Touch,
                    x: 1.5,
                    y: 0.0,
                },
            ],
            "失焦必须按稳定 PointerId 顺序取消所有活动触点并保留最后已知位置"
        );
        assert!(window.xinput2_touch.is_empty());

        let mut repeat = Vec::new();
        window.request_native_popup_dismiss_on_external_focus_loss(&mut repeat);
        assert!(
            repeat
                .iter()
                .all(|event| !matches!(event, RawEvent::PointerCancel { .. })),
            "重复失焦不得重复合成取消事件：{repeat:?}"
        );
    }

    #[test]
    fn unmapped_event_cancels_active_touch_through_window_poll() {
        let Some(display) =
            require_display("unmapped_event_cancels_active_touch_through_window_poll")
        else {
            return;
        };
        let mut window = touch_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("注入连接");
        drain_window(&mut window);

        window.xinput2_touch_enabled = true;
        assert!(window
            .translate_xinput2_touch(&touch(
                Xi2TouchKind::Begin,
                1,
                0x21,
                wid,
                196_608,
                131_072,
                0,
            ))
            .is_some());

        let mut unmapped = [0u8; 32];
        unmapped[0] = crate::event_code::UNMAP_NOTIFY;
        unmapped[4..8].copy_from_slice(&wid.to_le_bytes());
        unmapped[8..12].copy_from_slice(&wid.to_le_bytes());
        injector
            .send(&encode_send_event(wid, 0, &unmapped))
            .expect("发送 UnmapNotify");
        injector.flush().expect("flush UnmapNotify");
        let errors = injector.sync().expect("同步注入");
        assert!(
            errors.is_empty(),
            "注入 UnmapNotify 不应产生 X 错误：{errors:?}"
        );

        let deadline = Instant::now() + Duration::from_millis(500);
        let mut events = Vec::new();
        while Instant::now() < deadline {
            let remaining = (deadline - Instant::now()).as_millis().clamp(1, 50) as u32;
            events.extend(window.poll(remaining));
            if events
                .iter()
                .any(|event| matches!(event, RawEvent::PointerCancel { .. }))
            {
                break;
            }
        }
        let cancels: Vec<&RawEvent> = events
            .iter()
            .filter(|event| matches!(event, RawEvent::PointerCancel { .. }))
            .collect();
        assert_eq!(
            cancels,
            vec![&RawEvent::PointerCancel {
                pointer: PointerId::new(1),
                kind: PointerKind::Touch,
                x: 3.0,
                y: 2.0,
            }],
            "目标主窗口收到 UnmapNotify 时必须取消活动触点"
        );
        assert!(window.xinput2_touch.is_empty());
    }
}

#[cfg(test)]
mod gpu_retry_tests {
    use super::{
        cap_wait_for_gpu_retry, x11_gpu_retry_delay, GpuRetryDecision, X11GpuRuntimeState,
        MAX_X11_GPU_RETRIES,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn gpu_retry_backoff_is_finite_and_exponential() {
        assert_eq!(x11_gpu_retry_delay(0), Duration::from_millis(250));
        assert_eq!(
            [
                x11_gpu_retry_delay(1),
                x11_gpu_retry_delay(2),
                x11_gpu_retry_delay(3),
            ],
            [
                Duration::from_millis(250),
                Duration::from_millis(500),
                Duration::from_millis(1_000),
            ]
        );
        assert_eq!(x11_gpu_retry_delay(4), Duration::from_millis(2_000));
        assert_eq!(
            x11_gpu_retry_delay(u32::MAX),
            Duration::from_millis(2_000),
            "退避必须封顶，不能随失败次数无限增长或溢出"
        );
    }

    #[test]
    fn gpu_retry_schedules_bounded_attempts_then_disables() {
        let t0 = Instant::now();
        let mut state = X11GpuRuntimeState::default();
        assert!(state.attempt_allowed(t0));
        assert!(!state.pending_retry_due(t0));
        assert_eq!(state.wait_cap_ms(t0), None);

        assert_eq!(
            state.record_failure(t0),
            GpuRetryDecision::Scheduled {
                after: Duration::from_millis(250),
                failures: 1,
            }
        );
        assert_eq!(state.retry.retries_scheduled, 1);
        assert!(!state.attempt_allowed(t0));
        assert!(!state.attempt_allowed(t0 + Duration::from_millis(249)));
        assert!(!state.pending_retry_due(t0 + Duration::from_millis(249)));
        assert!(state.attempt_allowed(t0 + Duration::from_millis(250)));
        assert!(state.pending_retry_due(t0 + Duration::from_millis(250)));

        let t1 = t0 + Duration::from_millis(250);
        assert_eq!(
            state.record_failure(t1),
            GpuRetryDecision::Scheduled {
                after: Duration::from_millis(500),
                failures: 2,
            }
        );
        let t2 = t1 + Duration::from_millis(500);
        assert_eq!(
            state.record_failure(t2),
            GpuRetryDecision::Scheduled {
                after: Duration::from_millis(1_000),
                failures: 3,
            }
        );
        let t3 = t2 + Duration::from_millis(1_000);
        assert_eq!(
            state.record_failure(t3),
            GpuRetryDecision::Exhausted { failures: 4 },
            "首次失败 + 3 次重试后，第 4 次连续失败必须停止重试"
        );
        assert!(state.retry.permanently_disabled);
        assert_eq!(state.retry.consecutive_failures, 4);
        assert_eq!(state.retry.retries_scheduled, MAX_X11_GPU_RETRIES as u64);
        assert!(!state.attempt_allowed(t3 + Duration::from_secs(1)));
        assert!(!state.pending_retry_due(t3 + Duration::from_secs(1)));
        assert_eq!(state.wait_cap_ms(t3), None);
        assert_eq!(state.record_failure(t3), GpuRetryDecision::Disabled);
    }

    #[test]
    fn gpu_retry_success_resets_failures_and_preserves_frame_totals() {
        let t0 = Instant::now();
        let mut state = X11GpuRuntimeState::default();
        state.record_submit_success(12, 3);
        assert_eq!(state.frames_total, 1);
        assert_eq!(state.last_instances, 12);
        assert_eq!(state.last_batches, 3);
        assert_eq!(state.retry.successful_retries, 0);

        assert_eq!(
            state.record_failure(t0),
            GpuRetryDecision::Scheduled {
                after: Duration::from_millis(250),
                failures: 1,
            }
        );
        assert_eq!(
            state.frames_total, 1,
            "GPU 失败只能丢弃后端，不能抹掉之前已成功提交的累计帧数"
        );
        assert_eq!(
            state.retry.consecutive_failures, 1,
            "仅创建新后端、尚未成功提交帧时不能清零失败计数"
        );

        state.record_submit_success(7, 2);
        assert_eq!(state.frames_total, 2, "重建后的成功帧必须继续累加");
        assert_eq!(state.last_instances, 7);
        assert_eq!(state.last_batches, 2);
        assert_eq!(state.retry.consecutive_failures, 0);
        assert_eq!(state.retry.successful_retries, 1);
        assert_eq!(state.retry.retries_scheduled, 1);
        assert!(state.attempt_allowed(t0 + Duration::from_secs(1)));
        assert!(!state.pending_retry_due(t0 + Duration::from_secs(1)));

        state.record_submit_success(5, 1);
        assert_eq!(state.frames_total, 3);
        assert_eq!(state.retry.successful_retries, 1);
        assert_eq!(
            state.record_failure(t0 + Duration::from_secs(1)),
            GpuRetryDecision::Scheduled {
                after: Duration::from_millis(250),
                failures: 1,
            },
            "成功提交后再次故障应获得新的完整重试预算"
        );
    }

    #[test]
    fn permanent_gpu_disable_never_schedules_retry() {
        let t0 = Instant::now();
        let mut state = X11GpuRuntimeState::default();
        state.record_submit_success(2, 1);
        state.disable();

        assert!(!state.attempt_allowed(t0));
        assert!(!state.pending_retry_due(t0));
        assert_eq!(state.wait_cap_ms(t0), None);
        assert_eq!(state.record_failure(t0), GpuRetryDecision::Disabled);
        assert_eq!(state.frames_total, 1);
        assert_eq!(state.last_instances, 2);
        assert_eq!(state.last_batches, 1);
        assert_eq!(state.retry.retries_scheduled, 0);
    }

    #[test]
    fn gpu_retry_wait_cap_is_finite_and_rounds_up_to_millis() {
        let t0 = Instant::now();
        let mut state = X11GpuRuntimeState::default();
        state.record_failure(t0);

        let cap = state.wait_cap_ms(t0);
        assert_eq!(cap, Some(250));
        assert_eq!(cap_wait_for_gpu_retry(100, cap), 100);
        assert_eq!(cap_wait_for_gpu_retry(1_000, cap), 250);
        assert_eq!(cap_wait_for_gpu_retry(100, Some(0)), 0);
        assert_eq!(cap_wait_for_gpu_retry(100, None), 100);
        assert_eq!(state.wait_cap_ms(t0 + Duration::from_millis(249)), Some(1));
        assert_eq!(state.wait_cap_ms(t0 + Duration::from_millis(250)), Some(0));
    }
}

#[cfg(test)]
mod ime_cursor_rect_tests {
    use super::ime_cursor_rect;
    use y901_ui::Rect;

    #[test]
    fn ime_cursor_rect_uses_full_caret_only_when_anchor_matches_bottom_left() {
        assert_eq!(
            ime_cursor_rect(24.0, 20.0, None),
            (24.0, 20.0, 1.0, 1.0),
            "缺少 caret 矩形时保持 1×1 锚点"
        );
        assert_eq!(
            ime_cursor_rect(24.0, 20.0, Some(Rect::new(24.0, 4.0, 2.0, 16.0))),
            (24.0, 4.0, 2.0, 16.0),
            "锚点落在 caret 底边时投影完整矩形"
        );
        assert_eq!(
            ime_cursor_rect(24.0, 20.0, Some(Rect::new(24.4, 4.0, 2.0, 15.6))),
            (24.4, 4.0, 2.0, 15.6),
            "亚像素舍入误差不得丢失完整矩形"
        );
        assert_eq!(
            ime_cursor_rect(30.0, 20.0, Some(Rect::new(24.0, 4.0, 2.0, 16.0))),
            (30.0, 20.0, 1.0, 1.0),
            "宿主改写的锚点与 caret x 不一致时退回 1×1"
        );
        assert_eq!(
            ime_cursor_rect(24.0, 12.0, Some(Rect::new(24.0, 4.0, 2.0, 16.0))),
            (24.0, 12.0, 1.0, 1.0),
            "锚点不在 caret 底边时退回 1×1"
        );
    }

    #[test]
    fn ime_cursor_rect_rejects_non_finite_or_non_positive_caret_geometry() {
        let cases = [
            Rect::new(f32::NAN, 4.0, 2.0, 16.0),
            Rect::new(24.0, f32::INFINITY, 2.0, 16.0),
            Rect::new(24.0, 4.0, 0.0, 16.0),
            Rect::new(24.0, 4.0, 2.0, -1.0),
        ];
        for caret in cases {
            assert_eq!(
                ime_cursor_rect(24.0, 20.0, Some(caret)),
                (24.0, 20.0, 1.0, 1.0),
                "非法 caret 几何必须退回 1×1：{caret:?}"
            );
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::{lifecycle_suspend_transition, lifecycle_transition};
    use y901_runtime::{LifecycleEvent, RawEvent};

    #[test]
    fn active_transitions_are_deduplicated_and_keep_both_axes_independent() {
        let mut active = true;
        assert_eq!(
            lifecycle_transition(&mut active, true),
            None,
            "初始 active 不重复上报"
        );
        assert_eq!(
            lifecycle_transition(&mut active, false),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Deactivated
            })
        );
        assert_eq!(lifecycle_transition(&mut active, false), None);
        assert_eq!(
            lifecycle_transition(&mut active, true),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Activated
            })
        );
        assert_eq!(lifecycle_transition(&mut active, true), None);
    }

    #[test]
    fn suspend_transitions_are_deduplicated_and_independent_of_active() {
        let mut active = true;
        let mut suspended = false;
        assert_eq!(
            lifecycle_suspend_transition(&mut suspended, false),
            None,
            "初始未挂起不重复上报"
        );
        assert_eq!(
            lifecycle_suspend_transition(&mut suspended, true),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Suspended
            })
        );
        assert_eq!(lifecycle_suspend_transition(&mut suspended, true), None);
        assert_eq!(
            lifecycle_transition(&mut active, false),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Deactivated
            })
        );
        assert_eq!(
            lifecycle_suspend_transition(&mut suspended, false),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Resumed
            })
        );
        assert_eq!(lifecycle_suspend_transition(&mut suspended, false), None);
        assert_eq!(
            lifecycle_transition(&mut active, true),
            Some(RawEvent::Lifecycle {
                event: LifecycleEvent::Activated
            })
        );
    }
}

#[cfg(test)]
mod dpi_scale_tests {
    use super::{dpi_scale, snap_scale, xft_dpi_from_resource_manager};
    use crate::conn::ServerInfo;

    fn screen(width_mm: u16) -> ServerInfo {
        ServerInfo {
            width: 1280,
            height: 800,
            width_mm,
            height_mm: 0,
            ..ServerInfo::default()
        }
    }

    /// 环境变量会覆盖推断；测试环境里若用户设了它们，跳过这条断言（不算失败）。
    fn env_clean() -> bool {
        std::env::var_os("Y901_X11_SCALE").is_none() && std::env::var_os("Y901_DPI").is_none()
    }

    #[test]
    fn snapping_uses_desktop_scale_steps() {
        assert_eq!(snap_scale(1.0), 1.0);
        assert_eq!(snap_scale(1.04), 1.0); // Xvfb 默认 ≈100 DPI：不能被当成 1.25
        assert_eq!(snap_scale(1.19), 1.0);
        assert_eq!(snap_scale(1.2), 1.25);
        assert_eq!(snap_scale(1.5), 1.5);
        assert_eq!(snap_scale(1.66), 1.75);
        assert_eq!(snap_scale(2.0), 2.0);
        assert_eq!(snap_scale(9.0), 4.0); // 上限，防奇异 EDID
        assert_eq!(snap_scale(f32::NAN), 1.0);
    }

    #[test]
    fn screen_mm_drives_dpi_scale() {
        if !env_clean() {
            eprintln!("[dpi-test] 跳过：Y901_X11_SCALE / Y901_DPI 已设置");
            return;
        }
        // 1280px / 325mm ≈ 100 DPI → 1.0
        assert_eq!(dpi_scale(&screen(325), None), 1.0);
        // 1280px / 217mm ≈ 150 DPI → 1.5
        assert_eq!(dpi_scale(&screen(217), None), 1.5);
        // 1280px / 169mm ≈ 192 DPI → 2.0
        assert_eq!(dpi_scale(&screen(169), None), 2.0);
        // mm 缺失：不猜，按 1.0
        assert_eq!(dpi_scale(&screen(0), None), 1.0);
    }

    #[test]
    fn parses_xft_dpi_from_resource_manager() {
        assert_eq!(
            xft_dpi_from_resource_manager(b"Xft.dpi: 144\n"),
            Some(144.0)
        );
        assert_eq!(
            xft_dpi_from_resource_manager(b"! comment\nXft.dpi : 110.5 \n"),
            Some(110.5)
        );
        assert_eq!(xft_dpi_from_resource_manager(b"Xft.dpi: bad\n"), None);
        assert_eq!(xft_dpi_from_resource_manager(b"Xft.dpi: 600\n"), None);
        assert_eq!(
            xft_dpi_from_resource_manager(b"Xft.dpi: 96\nXft.dpi: 144\n"),
            Some(144.0)
        );
        assert_eq!(xft_dpi_from_resource_manager(b"! no dpi\n"), None);
        assert_eq!(xft_dpi_from_resource_manager(b"\xff"), None);
    }

    #[test]
    fn xft_dpi_precedes_screen_mm_and_retains_fractional_scale() {
        if !env_clean() {
            eprintln!("[dpi-test] 跳过：Y901_X11_SCALE / Y901_DPI 已设置");
            return;
        }
        assert!((dpi_scale(&screen(325), Some(110.0)) - 110.0 / 96.0).abs() < 0.0001);
        assert_eq!(dpi_scale(&screen(325), Some(144.0)), 1.5);
        assert_eq!(dpi_scale(&screen(217), Some(40.0)), 1.5); // 无效 hint 回退 mm
    }

    // ---------------- XSettings ----------------

    use super::{dpi_scale_with_xsettings, parse_xsettings, Duration, XSettingsValues};

    /// 拼一个 XSettings 整数条目（名字补齐到 4；值 4 字节）。
    fn int_entry(name: &str, value: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.push(0u8); // type = Integer
        v.push(0); // unused
        v.extend_from_slice(&(name.len() as u16).to_le_bytes());
        v.extend_from_slice(name.as_bytes());
        v.resize(4 + name.len().div_ceil(4) * 4, 0);
        v.extend_from_slice(&0u32.to_le_bytes()); // last_change_serial
        v.extend_from_slice(&value.to_le_bytes());
        v
    }

    /// 拼一个 XSettings 字符串条目（用于验证"跳过未知键"时**偏移不错位**）。
    fn string_entry(name: &str, value: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.push(1u8); // type = String
        v.push(0);
        v.extend_from_slice(&(name.len() as u16).to_le_bytes());
        v.extend_from_slice(name.as_bytes());
        v.resize(4 + name.len().div_ceil(4) * 4, 0);
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&(value.len() as u32).to_le_bytes());
        v.extend_from_slice(value.as_bytes());
        v.resize(v.len() + (4 - value.len() % 4) % 4, 0);
        v
    }

    /// 拼整个 `_XSETTINGS_SETTINGS` 块。
    fn blob(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![0u8; 12]; // byte-order(0) + unused(3) + serial + n
        v[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for e in entries {
            v.extend_from_slice(e);
        }
        v
    }

    #[test]
    fn parses_xsettings_dpi_and_scaling_factor() {
        // 192 DPI = 192×1024；同时给 Gdk 因子 2（GNOME 200% 的典型组合）
        let data = blob(&[
            string_entry("Net/ThemeName", "Adwaita"),
            int_entry("Xft/DPI", 192 * 1024),
            int_entry("Gdk/WindowScalingFactor", 2),
            int_entry("Net/DoubleClickTime", 500),
            int_entry("Gtk/FontName", 0),
        ]);
        let v = parse_xsettings(&data).expect("应能解析");
        assert_eq!(v.xft_dpi, Some(192.0));
        assert_eq!(v.scaling_factor, Some(2.0));
        assert_eq!(v.double_click_time_ms, Some(500));
        assert_eq!(v.double_click_window(), Some(Duration::from_millis(500)));
        assert_eq!(v.scale(), Some(2.0));
        assert_eq!(v.theme_dark, Some(false), "普通 Adwaita 主题必须归一为浅色");
        assert_eq!(v.theme_high_contrast, Some(false));
        assert_eq!(v.system_theme(), Some(y901_ui::theme::SystemTheme::LIGHT));
    }

    #[test]
    fn xsettings_theme_names_fold_to_dark_and_high_contrast() {
        let dark = parse_xsettings(&blob(&[string_entry("Gtk/ThemeName", "Adwaita:dark")]))
            .expect("dark theme blob");
        assert_eq!(dark.theme_dark, Some(true));
        assert_eq!(dark.theme_high_contrast, Some(false));
        assert_eq!(dark.system_theme(), Some(y901_ui::theme::SystemTheme::DARK));

        let contrast = parse_xsettings(&blob(&[string_entry(
            "Gtk/ThemeName",
            "HighContrastInverse",
        )]))
        .expect("high contrast blob");
        assert_eq!(contrast.theme_high_contrast, Some(true));
        assert!(contrast.system_theme().expect("theme").high_contrast);

        let net = parse_xsettings(&blob(&[string_entry("Net/ThemeName", "BreezeDark")]))
            .expect("net theme blob");
        assert_eq!(
            net.theme_dark,
            Some(true),
            "未知桌面主题名也要按 dark 子串保守识别"
        );
    }

    #[test]
    fn xsettings_double_click_time_ignores_zero_and_absurd_values() {
        let zero =
            parse_xsettings(&blob(&[int_entry("Net/DoubleClickTime", 0)])).expect("应能解析零值");
        assert_eq!(zero.double_click_window(), None);

        let absurd = parse_xsettings(&blob(&[int_entry("Net/DoubleClickTime", 10_001)]))
            .expect("应能解析异常大值");
        assert_eq!(absurd.double_click_window(), None);
    }

    /// 字符串条目的长度补齐若算错，后面所有键都会错位 —— 这条专门盯着它。
    #[test]
    fn string_entries_advance_by_padded_length() {
        for len in 1..=9usize {
            let val = "x".repeat(len);
            let data = blob(&[
                string_entry("A", &val),
                int_entry("Gdk/WindowScalingFactor", 3),
            ]);
            let v = parse_xsettings(&data).unwrap_or_else(|| panic!("len={len} 应能解析"));
            assert_eq!(
                v.scaling_factor,
                Some(3.0),
                "字符串长度 {len} 时后续条目错位"
            );
        }
    }

    #[test]
    fn malformed_xsettings_is_rejected() {
        assert_eq!(parse_xsettings(&[]), None, "空块");
        assert_eq!(parse_xsettings(&[0; 11]), None, "头部不足 12 字节");
        // 字节序标记为 1（大端）→ 不支持
        let mut big = blob(&[int_entry("Xft/DPI", 96 * 1024)]);
        big[0] = 1;
        assert_eq!(parse_xsettings(&big), None);
        // n_settings 声称有 5 条但只有 1 条
        let mut short = blob(&[int_entry("Xft/DPI", 96 * 1024)]);
        short[8..12].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(
            parse_xsettings(&short),
            None,
            "截断必须整块失败，不能返回半截结果"
        );
        // 未知类型：块长度未知，无法安全跳过
        let mut unknown = blob(&[int_entry("Xft/DPI", 96 * 1024)]);
        unknown[12] = 7;
        assert_eq!(parse_xsettings(&unknown), None);
    }

    #[test]
    fn xsettings_scale_takes_max_and_ignores_garbage() {
        let only_dpi = XSettingsValues {
            xft_dpi: Some(144.0),
            scaling_factor: None,
            double_click_time_ms: None,
            theme_dark: None,
            theme_high_contrast: None,
        };
        assert_eq!(only_dpi.scale(), Some(1.5));
        let only_factor = XSettingsValues {
            xft_dpi: None,
            scaling_factor: Some(2.0),
            double_click_time_ms: None,
            theme_dark: None,
            theme_high_contrast: None,
        };
        assert_eq!(only_factor.scale(), Some(2.0));
        // 两者冲突时取 max：桌面只更新了一个值时不会把 2 倍读成 1 倍
        let conflict = XSettingsValues {
            xft_dpi: Some(96.0),
            scaling_factor: Some(2.0),
            double_click_time_ms: None,
            theme_dark: None,
            theme_high_contrast: None,
        };
        assert_eq!(conflict.scale(), Some(2.0));
        // 越界/NaN 全部忽略
        let garbage = XSettingsValues {
            xft_dpi: Some(f32::NAN),
            scaling_factor: Some(99.0),
            double_click_time_ms: None,
            theme_dark: None,
            theme_high_contrast: None,
        };
        assert_eq!(garbage.scale(), None);
    }

    #[test]
    fn xsettings_precedes_xft_and_mm_but_env_wins() {
        if !env_clean() {
            eprintln!("[dpi-test] 跳过：Y901_X11_SCALE / Y901_DPI 已设置");
            return;
        }
        let xs = XSettingsValues {
            xft_dpi: Some(192.0),
            scaling_factor: None,
            double_click_time_ms: None,
            theme_dark: None,
            theme_high_contrast: None,
        };
        // XSettings(2.0) > Xft.dpi(1.5) > mm(1.0)
        assert_eq!(
            dpi_scale_with_xsettings(&screen(325), Some(xs), Some(144.0)),
            2.0
        );
        // 没有 XSettings 就退回 Xft.dpi
        assert_eq!(
            dpi_scale_with_xsettings(&screen(325), None, Some(144.0)),
            1.5
        );
        // 两者都没有 → mm 估算
        assert_eq!(dpi_scale_with_xsettings(&screen(217), None, None), 1.5);
    }

    #[test]
    fn single_randr_output_refines_mm_estimate_but_multi_output_does_not_guess() {
        if !env_clean() {
            eprintln!("[dpi-test] 跳过：Y901_X11_SCALE / Y901_DPI 已设置");
            return;
        }
        use super::dpi_scale_with_xsettings_and_outputs;
        use crate::randr::OutputDpi;
        let laptop = OutputDpi {
            output: 1,
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            dpi_x: 144.0,
            dpi_y: 144.0,
        };
        // 325mm 的整屏毫米估算本来得到 1.0；单个活动输出 144 DPI 修正为 1.5。
        assert_eq!(
            dpi_scale_with_xsettings_and_outputs(&screen(325), None, None, Some(&[laptop])),
            1.5
        );
        // Xft.dpi 是用户明确意图，仍然优先于 RandR。
        assert_eq!(
            dpi_scale_with_xsettings_and_outputs(&screen(325), None, Some(192.0), Some(&[laptop])),
            2.0
        );
        // 多输出（例如笔记本 144 DPI + 外接 96 DPI）不猜屏：回退到整屏毫米估算。
        let external = OutputDpi {
            output: 2,
            x: 2560,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_x: 96.0,
            dpi_y: 96.0,
        };
        assert_eq!(
            dpi_scale_with_xsettings_and_outputs(
                &screen(217),
                None,
                None,
                Some(&[laptop, external])
            ),
            1.5
        );
        // 空输出列表（无 XRandR / 老服务器）= 与旧行为完全一致。
        assert_eq!(
            dpi_scale_with_xsettings_and_outputs(&screen(325), None, None, Some(&[])),
            1.0
        );
        // NaN DPI 被忽略，不污染缩放。
        let broken = OutputDpi {
            dpi_x: f32::NAN,
            ..laptop
        };
        assert_eq!(
            dpi_scale_with_xsettings_and_outputs(&screen(325), None, None, Some(&[broken])),
            1.0
        );
    }

    #[test]
    fn window_origin_selects_multi_output_randr_scale_without_guessing() {
        if !env_clean() {
            eprintln!("[dpi-test] 跳过：Y901_X11_SCALE / Y901_DPI 已设置");
            return;
        }
        use super::dpi_scale_with_output_origin;
        use crate::randr::{dpi_at, OutputDpi};
        let laptop = OutputDpi {
            output: 1,
            x: -1280,
            y: 0,
            width: 1280,
            height: 800,
            dpi_x: 144.0,
            dpi_y: 144.0,
        };
        let external = OutputDpi {
            output: 2,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_x: 120.0,
            dpi_y: 120.0,
        };
        let outputs = [laptop, external];

        // 没有窗口位置时仍不猜屏，多输出保持整屏毫米估算。
        assert_eq!(
            dpi_scale_with_output_origin(&screen(217), None, None, Some(&outputs), None),
            1.5
        );
        // 含负坐标与半开区间：左上角/右下边界归属必须精确，不能重复命中两块屏。
        assert_eq!(
            dpi_scale_with_output_origin(
                &screen(325),
                None,
                None,
                Some(&outputs),
                Some((-1280, 0))
            ),
            1.5
        );
        assert_eq!(
            dpi_scale_with_output_origin(&screen(325), None, None, Some(&outputs), Some((-1, 799))),
            1.5
        );
        assert_eq!(
            dpi_scale_with_output_origin(&screen(325), None, None, Some(&outputs), Some((0, 0))),
            1.25
        );
        assert_eq!(
            dpi_scale_with_output_origin(
                &screen(325),
                None,
                None,
                Some(&outputs),
                Some((1919, 1079))
            ),
            1.25
        );
        // 不在任何输出内时必须回到整屏毫米估算，而不是猜最近屏。
        assert_eq!(
            dpi_scale_with_output_origin(&screen(325), None, None, Some(&outputs), Some((1920, 0))),
            1.0
        );

        // 重叠记录中坏 DPI 被跳过，后续合法输出仍可命中。
        let broken = OutputDpi {
            output: 3,
            x: -1280,
            y: 0,
            width: 3200,
            height: 1080,
            dpi_x: f32::NAN,
            dpi_y: f32::NAN,
        };
        assert_eq!(dpi_at(&[broken, external], 10, 10), Some((120.0, 120.0)));
        assert_eq!(
            dpi_scale_with_output_origin(
                &screen(325),
                None,
                None,
                Some(&[broken, external]),
                Some((10, 10))
            ),
            1.25
        );

        // 明确的全局缩放意图仍优先于按输出物理 DPI 推断。
        assert_eq!(
            dpi_scale_with_output_origin(
                &screen(325),
                None,
                Some(144.0),
                Some(&outputs),
                Some((10, 10))
            ),
            1.5
        );
        let xsettings = XSettingsValues {
            xft_dpi: Some(192.0),
            scaling_factor: None,
            double_click_time_ms: None,
            theme_dark: None,
            theme_high_contrast: None,
        };
        assert_eq!(
            dpi_scale_with_output_origin(
                &screen(325),
                Some(xsettings),
                Some(144.0),
                Some(&outputs),
                Some((10, 10))
            ),
            2.0
        );
    }
}

/// `ConfigureNotify` 决策的纯函数测试（**不需要 X server**）。
///
/// 这些用例覆盖了 resize 语义里最容易出错、又最难在真机上稳定复现的三种情况：
/// 过期尺寸、重复尺寸、0 尺寸。
#[cfg(test)]
mod configure_decision_tests {
    use super::{PendingClientSize, X11Window};

    #[test]
    fn new_size_produces_resize_event() {
        assert_eq!(
            X11Window::configure_decision((320, 200), None, (400, 300)),
            (false, Some((400, 300)))
        );
    }

    #[test]
    fn duplicate_size_is_deduped() {
        // WM 拖动时会连发多个同尺寸 ConfigureNotify：必须吞掉，否则每帧全量重排。
        assert_eq!(
            X11Window::configure_decision((400, 300), None, (400, 300)),
            (false, None)
        );
    }

    #[test]
    fn stale_size_is_consumed_and_ignored() {
        // 缩放刚变时队列里残留的"旧尺寸"事件：消费标记 + 不发事件。
        assert_eq!(
            X11Window::configure_decision((400, 300), Some((320, 200)), (320, 200)),
            (true, None)
        );
    }

    #[test]
    fn stale_marker_only_matches_once() {
        // 第一次匹配被消费；第二次同尺寸就属于"真的被拖回这个尺寸"→ 必须发事件。
        let (consumed, ev) =
            X11Window::configure_decision((400, 300), Some((320, 200)), (320, 200));
        assert!(consumed);
        assert!(ev.is_none());
        // 消费后 stale=None，当前尺寸仍是 400x300 → 320x200 是真实变化。
        assert_eq!(
            X11Window::configure_decision((400, 300), None, (320, 200)),
            (false, Some((320, 200)))
        );
    }

    #[test]
    fn zero_size_is_ignored() {
        // 极小化时 X 报 0×0：不能把帧缓冲缩成 0（否则后续 present 会除零/空上传）。
        assert_eq!(
            X11Window::configure_decision((320, 200), None, (0, 0)),
            (false, None)
        );
        assert_eq!(
            X11Window::configure_decision((320, 200), None, (0, 200)),
            (false, None)
        );
        assert_eq!(
            X11Window::configure_decision((320, 200), None, (320, 0)),
            (false, None)
        );
    }

    #[test]
    fn pending_size_survives_pre_request_configure_notify() {
        let pending = PendingClientSize {
            target: (480, 300),
            floor_sequence: 10,
        };
        // 第一次属性更新请求 480×300 后，事件队列里仍可能排着请求前的
        // 320×200。它的序列号早于栅栏，不能让下一次更新重新以旧尺寸为基准。
        assert_eq!(
            X11Window::pending_client_size_after_configure(Some(pending), (320, 200), 9),
            Some(pending)
        );
        // 极小化产生的 0 尺寸即使晚于请求也不能覆盖目标。
        assert_eq!(
            X11Window::pending_client_size_after_configure(Some(pending), (0, 0), 12),
            Some(pending)
        );
    }

    #[test]
    fn pending_size_clears_on_post_request_clamped_size() {
        let pending = PendingClientSize {
            target: (480, 300),
            floor_sequence: 10,
        };
        // WM 把 480×300 夹到 400×300，但事件序列号已过栅栏：必须接受
        // 真实尺寸，不能让 pending 永久停在不可达的目标上。
        assert_eq!(
            X11Window::pending_client_size_after_configure(Some(pending), (400, 300), 10),
            None
        );
        // WM 完全忽略尺寸请求时，请求后的同尺寸事件同样结束 pending。
        assert_eq!(
            X11Window::pending_client_size_after_configure(Some(pending), (320, 200), 11),
            None
        );
    }

    #[test]
    fn pending_size_clears_on_target() {
        let pending = PendingClientSize {
            target: (480, 300),
            floor_sequence: 10,
        };
        assert_eq!(
            X11Window::pending_client_size_after_configure(Some(pending), (480, 300), 10),
            None
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod runtime_scale_update_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    const BASE_W: u16 = 240;
    const BASE_H: u16 = 160;
    /// `RESOURCE_MANAGER`/`Xft.dpi` 属于整个根窗口（进程间共享）；
    /// 多个用例并行读取/改写时会互相看到对方的临时值，必须串行化。
    static ROOT_RESOURCE_LOCK: Mutex<()> = Mutex::new(());

    /// 需要真实 X server 的测试入口。
    ///
    /// 本机开发没有 DISPLAY 时允许跳过；CI 环境必须由 Xvfb 提供 DISPLAY，
    /// 缺失时直接失败，避免把"整个 X11 运行时测试没跑"伪装成绿色。
    fn require_display(test_name: &str) -> Option<String> {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => Some(display),
            _ => {
                if std::env::var_os("CI").is_some() {
                    panic!("{test_name} 需要 DISPLAY；CI 必须运行在 Xvfb 下");
                }
                eprintln!("[x11-test] 跳过 {test_name}：没有 DISPLAY");
                None
            }
        }
    }

    fn soft_for(width: u16, height: u16, size: f32) -> SoftBackend {
        let (cw, ch) = y901_render::cell_metrics_for(size);
        let cell = Size::new(cw, ch);
        let engine = y901_render::MyFontEngine::new(crate::test_fonts::latin(), size, cell)
            .expect("字形引擎");
        SoftBackend::new(width as u32, height as u32, Box::new(engine), cell, None)
            .expect("软光栅器")
    }

    fn create_window(display: &str, title: &str) -> X11Window {
        X11Window::create(CreateArgs {
            display,
            width: BASE_W,
            height: BASE_H,
            title,
            soft: soft_for(BASE_W, BASE_H, 15.0),
            fullscreen: false,
        })
        .expect("建窗")
    }

    fn intern_atom(conn: &mut Connection, name: &[u8]) -> u32 {
        conn.send(&crate::encode_intern_atom(name, false))
            .expect("发送 InternAtom");
        conn.flush().expect("flush InternAtom");
        conn.read_reply_u32().expect("读取 InternAtom 响应")
    }

    fn set_root_resource(conn: &mut Connection, root: u32, atom: u32, value: &[u8]) {
        conn.send(&crate::encode_change_property(
            root,
            atom,
            31,
            8,
            crate::encode::PropMode::Replace,
            value,
        ))
        .expect("发送 RESOURCE_MANAGER");
        conn.flush().expect("flush RESOURCE_MANAGER");
        let errors = conn.sync().expect("同步 RESOURCE_MANAGER");
        assert!(errors.is_empty(), "设置根属性失败：{errors:?}");
    }

    /// ConfigureWindow 在 `sync()` 阶段失败时，必须保留旧软后端/尺寸/缩放；
    /// 工厂也要恢复，下一轮 DPI 轮询才能继续重试。
    #[test]
    fn configure_failure_keeps_state_and_retries_factory() {
        if std::env::var_os("Y901_X11_SCALE").is_some() || std::env::var_os("Y901_DPI").is_some() {
            eprintln!("[scale-test] 跳过：显式缩放环境变量已设置");
            return;
        }
        let Some(display) = require_display("configure_failure_keeps_state_and_retries_factory")
        else {
            return;
        };
        let _root_resource = ROOT_RESOURCE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        let mut window = create_window(&display, "scale rollback");
        let mut root_conn = Connection::connect(&display).expect("连接根窗口");
        let info = root_conn.info().clone();
        let property = intern_atom(&mut root_conn, b"RESOURCE_MANAGER");
        let backup = root_conn
            .get_property(info.root, property, 31, 0, 1 << 14, false)
            .ok()
            .map(|(_, data)| data);

        let factory_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factory_calls);
        window.set_rescale_factory(
            1.0,
            Box::new(move |scale| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(soft_for(
                    (BASE_W as f32 * scale).round() as u16,
                    (BASE_H as f32 * scale).round() as u16,
                    15.0 * scale,
                ))
            }),
        );

        // 只让本次 ConfigureWindow 指向本客户端 ID 空间内未分配的 XID：
        // 服务器会返回真实 BadWindow，而回滚仍能发往真实窗口。
        window.scale_configure_wid_override = Some(window.conn.info().resource_id_base | 0x3f);
        set_root_resource(&mut root_conn, info.root, property, b"Xft.dpi: 144\n");

        assert_eq!(window.refresh_scale_now(), None);
        assert_eq!(window.size(), (BASE_W, BASE_H));
        assert!((window.dpi_scale() - 1.0).abs() < 0.001);
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (BASE_W as u32, BASE_H as u32)
        );
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert!(
            window.last_scale_error().is_some(),
            "失败必须留下可查询诊断"
        );

        // 改到另一个缩放并走 wait_events：工厂恢复后这次应成功提交，
        // 同时验证失败路径没有吞掉第二次 Resize。
        set_root_resource(&mut root_conn, info.root, property, b"Xft.dpi: 192\n");
        window.last_dpi_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let events = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            2,
            "失败后必须恢复 rescale 工厂并允许下一轮重试"
        );
        assert!(
            events
                .iter()
                .any(|event| { matches!(event, RawEvent::Resize { w: 480, h: 320 }) }),
            "重试成功后应合成 480x320 的 Resize：{events:?}"
        );
        assert_eq!(window.size(), (480, 320));
        assert_eq!((window.soft().width(), window.soft().height()), (480, 320));

        set_root_resource(
            &mut root_conn,
            info.root,
            property,
            backup.as_deref().unwrap_or(b""),
        );
        window
            .present(&vec![0u8; 480 * 320 * 4], 480, 320)
            .expect("重试成功后真实窗口仍可上屏");
    }

    #[test]
    fn successful_scale_rebuild_defers_layout_cache_invalidation_until_relayout() {
        if std::env::var_os("Y901_X11_SCALE").is_some() || std::env::var_os("Y901_DPI").is_some() {
            eprintln!("[scale-test] 跳过：显式缩放环境变量已设置");
            return;
        }
        let Some(display) = require_display(
            "successful_scale_rebuild_defers_layout_cache_invalidation_until_relayout",
        ) else {
            return;
        };
        let _root_resource = ROOT_RESOURCE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        let mut window = create_window(&display, "scale cache invalidation");
        let mut root_conn = Connection::connect(&display).expect("连接根窗口");
        let info = root_conn.info().clone();
        let property = intern_atom(&mut root_conn, b"RESOURCE_MANAGER");
        let backup = root_conn
            .get_property(info.root, property, 31, 0, 1 << 14, false)
            .ok()
            .map(|(_, data)| data);

        let mut tree = UiTree::new(Box::new(y901_ui::layout::Flex::column("scale-cache-root")));
        window.relayout(&mut tree);
        let before_rebuild = tree.layout_stats();
        assert!(
            !before_rebuild.skipped && before_rebuild.measured > 0,
            "替换前必须先建立旧 Backend 下的布局缓存：{before_rebuild:?}"
        );
        assert_eq!(
            (tree.root().rect().w, tree.root().rect().h),
            (BASE_W as f32, BASE_H as f32),
            "替换前的布局必须使用旧视口"
        );

        window.set_rescale_factory(
            1.0,
            Box::new(move |scale| {
                Ok(soft_for(
                    (BASE_W as f32 * scale).round() as u16,
                    (BASE_H as f32 * scale).round() as u16,
                    15.0 * scale,
                ))
            }),
        );
        set_root_resource(&mut root_conn, info.root, property, b"Xft.dpi: 144\n");
        assert_eq!(window.refresh_scale_now(), Some((360, 240)));
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (360, 240),
            "缩放刷新必须实际替换为新的 SoftBackend"
        );
        assert!(
            window.layout_cache_invalidation_pending,
            "成功替换 SoftBackend 后必须记账，等待 UiTree 可用时清理布局缓存"
        );

        window.relayout(&mut tree);
        assert!(
            !window.layout_cache_invalidation_pending,
            "relayout 必须消费一次性缓存失效标志"
        );
        let after_rebuild = tree.layout_stats();
        assert!(
            !after_rebuild.skipped && after_rebuild.measured > 0,
            "替换后的首次 relayout 必须重新计算布局：{after_rebuild:?}"
        );
        assert_eq!(
            (tree.root().rect().w, tree.root().rect().h),
            (360.0, 240.0),
            "替换后的布局必须使用新视口"
        );

        window.relayout(&mut tree);
        assert!(
            tree.layout_stats().skipped,
            "一次性失效消费后，相同视口再次 relayout 应命中新缓存"
        );

        set_root_resource(
            &mut root_conn,
            info.root,
            property,
            backup.as_deref().unwrap_or(b""),
        );
    }

    #[test]
    fn window_move_across_outputs_recomputes_runtime_scale() {
        if std::env::var_os("Y901_X11_SCALE").is_some() || std::env::var_os("Y901_DPI").is_some() {
            eprintln!("[scale-test] 跳过：显式缩放环境变量已设置");
            return;
        }
        let Some(display) = require_display("window_move_across_outputs_recomputes_runtime_scale")
        else {
            return;
        };
        let _root_resource = ROOT_RESOURCE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        let mut window = create_window(&display, "multi-output scale");
        let origin = window.current_owner_origin().expect("读取窗口根坐标");
        let mut root_conn = Connection::connect(&display).expect("连接根窗口");
        let info = root_conn.info().clone();
        let property = intern_atom(&mut root_conn, b"RESOURCE_MANAGER");
        let backup = root_conn
            .get_property(info.root, property, 31, 0, 1 << 14, false)
            .ok()
            .map(|(_, data)| data);
        set_root_resource(&mut root_conn, info.root, property, b"");

        use crate::randr::OutputDpi;
        let laptop = OutputDpi {
            output: 1,
            x: origin.0,
            y: origin.1,
            width: 400,
            height: 400,
            dpi_x: 144.0,
            dpi_y: 144.0,
        };
        let external = OutputDpi {
            output: 2,
            x: origin.0.saturating_add(400),
            y: origin.1,
            width: 800,
            height: 400,
            dpi_x: 96.0,
            dpi_y: 96.0,
        };
        window.output_dpis_override = Some(vec![laptop, external]);
        window.set_rescale_factory(
            1.0,
            Box::new(|scale| {
                Ok(soft_for(
                    (BASE_W as f32 * scale).round() as u16,
                    (BASE_H as f32 * scale).round() as u16,
                    15.0 * scale,
                ))
            }),
        );

        assert_eq!(
            window.refresh_scale_now(),
            Some((360, 240)),
            "窗口位于 144 DPI 输出时必须按 1.5 倍重建"
        );
        assert!((window.dpi_scale() - 1.5).abs() < 0.001);
        assert_eq!((window.soft().width(), window.soft().height()), (360, 240));

        let moved_x = origin.0.saturating_add(600);
        window
            .conn
            .send(&crate::encode::encode_configure_window(
                window.wid,
                &[
                    (crate::encode::ConfigureMask::X, moved_x as i32 as u32),
                    (crate::encode::ConfigureMask::Y, origin.1 as i32 as u32),
                ],
            ))
            .expect("发送移动窗口请求");
        window.conn.flush().expect("flush 移动窗口");
        let errors = window.conn.sync().expect("同步移动窗口");
        assert!(errors.is_empty(), "移动窗口失败：{errors:?}");
        window.refresh_window_position();
        let moved = window.owner_origin.expect("移动后根坐标");
        assert!(
            external.contains(moved.0 as i32, moved.1 as i32),
            "窗口移动后应落在第二块输出内：origin={moved:?}"
        );

        assert_eq!(
            window.refresh_scale_now(),
            Some((BASE_W, BASE_H)),
            "跨到 96 DPI 输出后必须回到 1.0 倍"
        );
        assert!((window.dpi_scale() - 1.0).abs() < 0.001);
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (BASE_W as u32, BASE_H as u32)
        );

        set_root_resource(
            &mut root_conn,
            info.root,
            property,
            backup.as_deref().unwrap_or(b""),
        );
    }

    #[test]
    fn scale_sync_errors_are_partitioned_by_request_sequence_and_opcode() {
        let older = crate::conn::X11Error {
            code: 3,
            sequence: 10,
            bad_value: 1,
            minor_opcode: 0,
            major_opcode: crate::opcode::CONFIGURE_WINDOW,
        };
        let configure = crate::conn::X11Error {
            sequence: 11,
            ..older
        };
        let hints = crate::conn::X11Error {
            sequence: 12,
            major_opcode: crate::opcode::CHANGE_PROPERTY,
            ..older
        };
        let focus = crate::conn::X11Error {
            sequence: 13,
            major_opcode: 43,
            ..older
        };
        let (transaction, unrelated) =
            partition_scale_sync_errors(vec![older, configure, hints, focus], 11);
        assert_eq!(transaction, vec![configure, hints]);
        assert_eq!(unrelated, vec![older, focus]);
    }

    #[test]
    fn size_hint_conversion_failure_aborts_before_configure() {
        if std::env::var_os("Y901_X11_SCALE").is_some() || std::env::var_os("Y901_DPI").is_some() {
            eprintln!("[scale-test] 跳过：显式缩放环境变量已设置");
            return;
        }
        let Some(display) = require_display("size_hint_conversion_failure_aborts_before_configure")
        else {
            return;
        };
        let _root_resource = ROOT_RESOURCE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        let mut window = create_window(&display, "scale hints");
        let mut root_conn = Connection::connect(&display).expect("连接根窗口");
        let info = root_conn.info().clone();
        let property = intern_atom(&mut root_conn, b"RESOURCE_MANAGER");
        let backup = root_conn
            .get_property(info.root, property, 31, 0, 1 << 14, false)
            .ok()
            .map(|(_, data)| data);
        window.window_attributes = WindowAttributes::new().with_max_size(40_000, 10_000);

        let factory_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factory_calls);
        window.set_rescale_factory(
            1.0,
            Box::new(move |scale| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(soft_for(
                    (BASE_W as f32 * scale).round() as u16,
                    (BASE_H as f32 * scale).round() as u16,
                    15.0 * scale,
                ))
            }),
        );

        set_root_resource(&mut root_conn, info.root, property, b"Xft.dpi: 192\n");
        assert_eq!(window.refresh_scale_now(), None);
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            0,
            "尺寸约束换算失败必须在构造新软后端/发送 ConfigureWindow 之前发生"
        );
        assert_eq!(window.size(), (BASE_W, BASE_H));
        assert!((window.dpi_scale() - 1.0).abs() < 0.001);
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (BASE_W as u32, BASE_H as u32)
        );
        assert!(
            window
                .last_scale_error()
                .is_some_and(|error| error.contains("尺寸约束")),
            "应保留尺寸约束失败诊断：{:?}",
            window.last_scale_error()
        );

        set_root_resource(
            &mut root_conn,
            info.root,
            property,
            backup.as_deref().unwrap_or(b""),
        );
    }

    #[test]
    fn uncertain_state_requests_forced_close() {
        let Some(display) = require_display("uncertain_state_requests_forced_close") else {
            return;
        };
        let mut window = create_window(&display, "uncertain state");
        window.mark_state_uncertain("测试注入");
        assert!(window.state_uncertain_for_test());
        assert!(window.terminated);
        assert!(window.take_forced_close());
    }

    struct RefreshFontFixtures {
        paths: Vec<std::path::PathBuf>,
    }

    impl RefreshFontFixtures {
        fn new() -> Self {
            static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
            let seq = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let base = std::env::temp_dir();
            let mut paths = Vec::new();
            for (label, bytes) in [
                ("latin", crate::test_fonts::latin()),
                ("cjk", crate::test_fonts::cjk()),
            ] {
                let path = base.join(format!(
                    "y901-x11-font-refresh-{}-{}-{}.ttf",
                    std::process::id(),
                    seq,
                    label
                ));
                std::fs::write(&path, bytes).expect("write refresh font fixture");
                paths.push(path);
            }
            Self { paths }
        }
    }

    impl Drop for RefreshFontFixtures {
        fn drop(&mut self) {
            for path in &self.paths {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// 用真实 fixture 字节构建带有主字体 + CJK fallback 的软后端；
    /// 与 runtime 的 `build_soft` 走同一条 FontContext/FontCatalog/engine 链。
    fn catalog_soft_with_new_face(
        width: u32,
        height: u32,
        scale: f32,
        theme: Theme,
        paths: &[std::path::PathBuf],
    ) -> Result<SoftBackend, String> {
        use y901_render::backend_font::FontContext;
        use y901_ui::{FontFallback, FontFamily, FontPolicy, FontStyle, FontWeight};

        let policy =
            FontPolicy::with_fallback(FontFallback::new([FontFamily::new("Noto Sans SC")]));
        let context = FontContext::with_policy(policy).map_err(|error| error.to_string())?;
        let mut locator = crate::font_locator::LinuxFontLocator::new();
        let faces = vec![
            crate::font_locator::DiscoveredFace {
                path: paths[0].clone(),
                face_index: 0,
                family: "DejaVu Sans".to_string(),
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
            crate::font_locator::DiscoveredFace {
                path: paths[1].clone(),
                face_index: 0,
                family: "Noto Sans SC".to_string(),
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
        ];
        let selected = [
            FontFamily::new("DejaVu Sans"),
            FontFamily::new("Noto Sans SC"),
        ];
        locator
            .refresh_selected_from_faces(&faces, &selected, &context)
            .map_err(|error| error.to_string())?;
        let (cw, ch) = y901_render::cell_metrics_for(15.0 * scale);
        let cell = Size::new(cw, ch);
        let engine = y901_render::MyFontEngine::from_font_context(
            &context,
            &FontFamily::new("DejaVu Sans"),
            FontWeight::NORMAL,
            FontStyle::Normal,
            15.0 * scale,
            cell,
        )?;
        let mut soft = SoftBackend::new_with_font_context(
            width,
            height,
            Box::new(engine),
            cell,
            Some(theme),
            context,
        )?;
        soft.set_dpi_scale(scale);
        Ok(soft)
    }

    /// 按指定逻辑字体族与物理字号构造软后端（测试运行期字体切换）。
    fn catalog_soft_for_family(
        width: u32,
        height: u32,
        scale: f32,
        theme: Theme,
        paths: &[std::path::PathBuf],
        family: &str,
        physical_size: f32,
    ) -> Result<SoftBackend, String> {
        use y901_render::backend_font::FontContext;
        use y901_ui::{FontFallback, FontFamily, FontPolicy, FontStyle, FontWeight};

        let requested = FontFamily::new(family);
        let fallback = FontFamily::new(if family == "Noto Sans SC" {
            "DejaVu Sans"
        } else {
            "Noto Sans SC"
        });
        let policy = FontPolicy::with_fallback(FontFallback::new([fallback.clone()]));
        let context = FontContext::with_policy(policy).map_err(|error| error.to_string())?;
        let mut locator = crate::font_locator::LinuxFontLocator::new();
        let faces = vec![
            crate::font_locator::DiscoveredFace {
                path: paths[0].clone(),
                face_index: 0,
                family: "DejaVu Sans".to_string(),
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
            crate::font_locator::DiscoveredFace {
                path: paths[1].clone(),
                face_index: 0,
                family: "Noto Sans SC".to_string(),
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
        ];
        let selected = [requested.clone(), fallback];
        locator
            .refresh_selected_from_faces(&faces, &selected, &context)
            .map_err(|error| error.to_string())?;
        let (cw, ch) = y901_render::cell_metrics_for(physical_size);
        let cell = Size::new(cw, ch);
        let engine = y901_render::MyFontEngine::from_font_context(
            &context,
            &requested,
            FontWeight::NORMAL,
            FontStyle::Normal,
            physical_size,
            cell,
        )?;
        let mut soft = SoftBackend::new_with_font_context(
            width,
            height,
            Box::new(engine),
            cell,
            Some(theme),
            context,
        )?;
        soft.set_dpi_scale(scale);
        Ok(soft)
    }

    #[test]
    fn font_refresh_rebuilds_backend_and_preserves_size_scale_theme() {
        let Some(display) =
            require_display("font_refresh_rebuilds_backend_and_preserves_size_scale_theme")
        else {
            return;
        };
        let mut window = create_window(&display, "font refresh");
        window.set_rescale_factory(
            1.5,
            Box::new(|_| Err("rescale disabled in test".to_string())),
        );
        window.last_dpi_check = std::time::Instant::now() + std::time::Duration::from_secs(60);
        window.soft_mut().set_dpi_scale(1.5);
        window.set_theme(Theme::LIGHT).expect("切换到浅色主题");

        let old_identity = window.soft().font_context().identity();
        let old_catalog = window.soft().font_context().catalog();
        assert_eq!(*window.soft().theme(), Theme::LIGHT);
        assert_eq!(window.soft().font_engine().face_for('中'), None);

        let fixtures = RefreshFontFixtures::new();
        let fixture_paths = fixtures.paths.clone();
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factory_calls);
        window.set_font_refresh_factory(Box::new(move |width, height, scale, theme| {
            calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!((width, height), (BASE_W as u32, BASE_H as u32));
            assert!((scale - 1.5).abs() < 0.001, "factory scale: {scale}");
            assert_eq!(theme, Theme::LIGHT);
            catalog_soft_with_new_face(width, height, scale, theme, &fixture_paths).map(Some)
        }));

        let mut tree = UiTree::new(Box::new(y901_ui::layout::Flex::column("font-refresh-root")));
        window.relayout(&mut tree);
        assert!(
            !tree.layout_stats().skipped && tree.layout_stats().measured > 0,
            "替换前必须建立旧字体的布局缓存"
        );

        window.last_font_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let events = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert!(
            events.iter().any(|event| matches!(
                event,
                RawEvent::Resize { w, h } if *w == BASE_W as u32 && *h == BASE_H as u32
            )),
            "字体热刷新必须合成同尺寸 Resize 以驱动重排：{events:?}"
        );
        assert_eq!(window.size(), (BASE_W, BASE_H), "客户区尺寸必须保持");
        assert!((window.dpi_scale() - 1.5).abs() < 0.001, "缩放必须保持");
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (BASE_W as u32, BASE_H as u32)
        );
        assert!((window.soft().dpi_scale() - 1.5).abs() < 0.001);
        assert_eq!(*window.soft().theme(), Theme::LIGHT, "主题必须保持");

        let new_identity = window.soft().font_context().identity();
        assert_ne!(new_identity, old_identity, "字体刷新必须替换字体上下文");
        let new_catalog = window.soft().font_context().catalog();
        assert!(!Arc::ptr_eq(&old_catalog, &new_catalog));
        assert_eq!(
            new_catalog.len(),
            2,
            "新 catalog 必须包含新安装的 fallback face"
        );
        assert!(new_catalog
            .resolve(
                &y901_ui::FontFamily::new("Noto Sans SC"),
                y901_ui::FontWeight::NORMAL,
                y901_ui::FontStyle::Normal,
            )
            .is_some());
        assert_eq!(
            window.soft().font_engine().font_context_identity(),
            Some(new_identity)
        );
        assert_eq!(
            window.soft().font_engine().face_for('中'),
            Some(1),
            "新引擎的 fallback face 链必须包含 CJK"
        );
        assert!(
            window.layout_cache_invalidation_pending,
            "替换后必须等待 relayout 清理布局缓存"
        );

        window.relayout(&mut tree);
        assert!(!window.layout_cache_invalidation_pending);
        let after = tree.layout_stats();
        assert!(
            !after.skipped && after.measured > 0,
            "字体刷新后的首次 relayout 必须完整重排：{after:?}"
        );
        assert!(tree.dirty().is_full(), "字体刷新必须触发整树重绘");
        assert_eq!(tree.root().rect().w, BASE_W as f32);
        assert_eq!(tree.root().rect().h, BASE_H as f32);
    }

    #[test]
    fn font_refresh_skips_unchanged_and_retries_after_failure_without_half_apply() {
        let Some(display) = require_display(
            "font_refresh_skips_unchanged_and_retries_after_failure_without_half_apply",
        ) else {
            return;
        };
        let mut window = create_window(&display, "font refresh failure");
        let fixtures = RefreshFontFixtures::new();
        let fixture_paths = fixtures.paths.clone();
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factory_calls);
        window.set_font_refresh_factory(Box::new(move |width, height, scale, theme| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            match call {
                0 => Ok(None),
                1 => Err("font scan failed".to_string()),
                _ => catalog_soft_with_new_face(width, height, scale, theme, &fixture_paths)
                    .map(Some),
            }
        }));

        let old_identity = window.soft().font_context().identity();
        let old_catalog = window.soft().font_context().catalog();
        let old_revision = window.soft().font_context().revision();

        // 1. 签名未变：工厂返回 None，旧后端保持不变。
        window.last_font_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let _ = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(window.soft().font_context().identity(), old_identity);
        assert_eq!(window.soft().font_context().revision(), old_revision);
        assert!(Arc::ptr_eq(
            &old_catalog,
            &window.soft().font_context().catalog()
        ));
        assert!(!window.layout_cache_invalidation_pending);
        assert!(window.font_refresh_error.is_none());

        // 2. 重建失败：保留旧软后端/字体上下文并记录诊断，下一轮仍可重试。
        window.last_font_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let _ = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 2);
        assert_eq!(window.soft().font_context().identity(), old_identity);
        assert_eq!(window.soft().font_context().revision(), old_revision);
        assert!(
            Arc::ptr_eq(&old_catalog, &window.soft().font_context().catalog()),
            "失败路径不得替换旧 catalog"
        );
        assert!(!window.layout_cache_invalidation_pending);
        assert!(window
            .font_refresh_error
            .as_deref()
            .is_some_and(|error| error.contains("font scan failed")));
        assert_eq!(window.size(), (BASE_W, BASE_H));
        assert!((window.dpi_scale() - 1.0).abs() < 0.001);

        // 3. 重试成功：提交新软后端并清空错误；旧尺寸/缩放保持。
        window.last_font_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let events = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 3);
        assert_ne!(window.soft().font_context().identity(), old_identity);
        assert!(window.font_refresh_error.is_none());
        assert!(window.layout_cache_invalidation_pending);
        assert_eq!(window.size(), (BASE_W, BASE_H));
        assert!((window.dpi_scale() - 1.0).abs() < 0.001);
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (BASE_W as u32, BASE_H as u32)
        );
        assert_eq!(window.soft().font_engine().face_for('中'), Some(1));
        assert!(
            events.iter().any(|event| matches!(
                event,
                RawEvent::Resize { w, h } if *w == BASE_W as u32 && *h == BASE_H as u32
            )),
            "重试成功后必须驱动同尺寸重排：{events:?}"
        );
    }

    #[test]
    fn font_refresh_rejects_mismatched_scale_without_replacing_backend() {
        let Some(display) = require_display("font_refresh_rejects_mismatched_scale") else {
            return;
        };
        let mut window = create_window(&display, "font refresh mismatch");
        let fixtures = RefreshFontFixtures::new();
        let fixture_paths = fixtures.paths.clone();
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factory_calls);
        window.set_font_refresh_factory(Box::new(move |width, height, scale, theme| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let mut soft = catalog_soft_with_new_face(width, height, scale, theme, &fixture_paths)?;
            if call == 0 {
                soft.set_dpi_scale(scale + 0.25);
            }
            Ok(Some(soft))
        }));

        let old_identity = window.soft().font_context().identity();
        let old_catalog = window.soft().font_context().catalog();
        let old_scale = window.dpi_scale();

        window.last_font_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let _ = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            window.soft().font_context().identity(),
            old_identity,
            "缩放不一致时必须保留旧字体上下文"
        );
        assert!(
            Arc::ptr_eq(&old_catalog, &window.soft().font_context().catalog()),
            "缩放不一致时必须保留旧 catalog"
        );
        assert!(!window.layout_cache_invalidation_pending);
        assert!(
            window
                .font_refresh_error
                .as_deref()
                .is_some_and(|error| error.contains("缩放")),
            "必须记录缩放不一致诊断：{:?}",
            window.font_refresh_error
        );
        assert!((window.dpi_scale() - old_scale).abs() < 0.001);
        assert!((window.soft().dpi_scale() - old_scale).abs() < 0.001);

        window.last_font_check = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let events = window.wait_events(0).expect("窗口应仍存活");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 2);
        assert_ne!(window.soft().font_context().identity(), old_identity);
        assert!(window.font_refresh_error.is_none());
        assert!(window.layout_cache_invalidation_pending);
        assert!((window.soft().dpi_scale() - old_scale).abs() < 0.001);
        assert!(
            events.iter().any(|event| matches!(
                event,
                RawEvent::Resize { w, h } if *w == BASE_W as u32 && *h == BASE_H as u32
            )),
            "修正缩放后的重试成功必须驱动同尺寸重排：{events:?}"
        );
    }

    #[test]
    fn set_font_rebuilds_shared_state_and_rejects_failure_atomically() {
        let Some(display) = require_display("set_font_rebuilds_shared_state") else {
            return;
        };
        let mut window = create_window(&display, "font switch");
        let initial_font = FontConfig::new("DejaVu Sans", 15.0);
        let font_state = window.install_font_config(initial_font.clone());
        let fixtures = RefreshFontFixtures::new();
        let fixture_paths = fixtures.paths.clone();
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factory_calls);
        window.set_font_change_factory(Box::new(move |width, height, scale, theme, font| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                return Err("injected font switch failure".to_string());
            }
            let mut soft = catalog_soft_for_family(
                width,
                height,
                scale,
                theme,
                &fixture_paths,
                font.family(),
                (font.size() * scale).max(1.0),
            )?;
            if call == 1 {
                soft.set_dpi_scale(scale + 0.25);
            }
            Ok(soft)
        }));

        let old_identity = window.soft().font_context().identity();
        let old_catalog = window.soft().font_context().catalog();
        let old_cell = window.soft().cell_size();
        let old_size = window.size();
        let old_scale = window.dpi_scale();
        let old_theme = *window.soft().theme();

        for invalid in [
            FontConfig::new("", 15.0),
            FontConfig::new("DejaVu Sans", 0.0),
            FontConfig::new("DejaVu Sans", f32::NAN),
        ] {
            let error = WindowBackend::set_font(&mut window, &invalid)
                .expect_err("非法字体配置必须 fail closed");
            assert!(error.contains("字体"), "错误应说明字体配置：{error}");
        }
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            0,
            "输入校验失败不得调用重建配方"
        );

        let target = FontConfig::new("Noto Sans SC", 21.0);
        let error =
            WindowBackend::set_font(&mut window, &target).expect_err("工厂失败必须返回 Err");
        assert!(error.contains("injected font switch failure"));
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        assert_eq!(window.soft().font_context().identity(), old_identity);
        assert!(Arc::ptr_eq(
            &old_catalog,
            &window.soft().font_context().catalog()
        ));
        assert_eq!(window.soft().cell_size(), old_cell);
        assert_eq!(window.size(), old_size);
        assert_eq!(*window.soft().theme(), old_theme);
        assert_eq!(font_state.borrow().family(), initial_font.family());
        assert_eq!(font_state.borrow().size(), initial_font.size());
        assert!(!window.layout_cache_invalidation_pending);

        let error = WindowBackend::set_font(&mut window, &target).expect_err("缩放不一致必须拒绝");
        assert!(error.contains("缩放"), "应报告缩放不一致：{error}");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 2);
        assert_eq!(window.soft().font_context().identity(), old_identity);
        assert!(Arc::ptr_eq(
            &old_catalog,
            &window.soft().font_context().catalog()
        ));
        assert_eq!(font_state.borrow().family(), initial_font.family());
        assert!(!window.layout_cache_invalidation_pending);

        WindowBackend::set_font(&mut window, &target).expect("合法字体切换应成功");
        assert_eq!(factory_calls.load(Ordering::SeqCst), 3);
        assert_eq!(font_state.borrow().family(), target.family());
        assert_eq!(font_state.borrow().size(), target.size());
        assert_ne!(window.soft().font_context().identity(), old_identity);
        assert_eq!(
            window.soft().font_engine().font_context_identity(),
            Some(window.soft().font_context().identity())
        );
        let (cw, ch) = y901_render::cell_metrics_for(target.size() * old_scale);
        assert_eq!(window.soft().cell_size(), Size::new(cw, ch));
        assert_ne!(window.soft().cell_size(), old_cell);
        assert_eq!(window.size(), old_size);
        assert!((window.dpi_scale() - old_scale).abs() < 0.001);
        assert_eq!(*window.soft().theme(), old_theme);
        assert!(window.layout_cache_invalidation_pending);
    }

    struct FontRequestHost {
        request: Option<FontConfig>,
    }

    impl Host for FontRequestHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: y901_ui::Command) -> bool {
            false
        }

        fn take_font_request(&mut self) -> Option<FontConfig> {
            self.request.take()
        }
    }

    #[test]
    fn font_request_at_after_frame_relayouts_with_new_font() {
        let Some(display) = require_display("font_request_at_after_frame") else {
            return;
        };
        let mut window = create_window(&display, "font request");
        window.install_font_config(FontConfig::new("DejaVu Sans", 15.0));
        let fixtures = RefreshFontFixtures::new();
        let fixture_paths = fixtures.paths.clone();
        window.set_font_change_factory(Box::new(move |width, height, scale, theme, font| {
            catalog_soft_for_family(
                width,
                height,
                scale,
                theme,
                &fixture_paths,
                font.family(),
                (font.size() * scale).max(1.0),
            )
        }));

        let mut tree = UiTree::new(Box::new(y901_ui::layout::Flex::column("font-request-root")));
        window.relayout(&mut tree);
        assert!(!window.layout_cache_invalidation_pending);
        let old_identity = window.soft().font_context().identity();
        let old_cell = window.soft().cell_size();
        let mut host = FontRequestHost {
            request: Some(FontConfig::new("Noto Sans SC", 22.0)),
        };
        WindowBackend::after_frame(&mut window, &mut tree, &mut host);

        assert!(host.request.is_none(), "after_frame 必须消费字体请求");
        assert_ne!(window.soft().font_context().identity(), old_identity);
        assert_ne!(window.soft().cell_size(), old_cell);
        assert!(!window.layout_cache_invalidation_pending);
        assert!(tree.dirty().is_full(), "字体切换后必须整树重绘");
        let stats = tree.layout_stats();
        assert!(
            !stats.skipped && stats.measured > 0,
            "after_frame 消费字体请求后必须立即完整重排：{stats:?}"
        );
        assert_eq!(window.size(), (BASE_W, BASE_H));
        assert_eq!(
            (window.soft().width(), window.soft().height()),
            (BASE_W as u32, BASE_H as u32)
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod gpu_retry_window_tests {
    use super::{CreateArgs, X11Window};
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};
    use y901_render::{cell_metrics_for, MyFontEngine};
    use y901_runtime::window::{RenderOutcome, WindowBackend};
    use y901_ui::layout::Flex;
    use y901_ui::{Size, UiTree};

    static FORCE_SOFT_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// 本测试只验证窗口层到期重绘，不初始化真实 EGL；在 WSL Mesa D3D12 上
    /// 创建/销毁上下文会触发已知的退出阶段崩溃，因此强制 CPU 路径并恢复环境。
    struct ForceSoftGuard {
        previous: Option<OsString>,
        _lock: MutexGuard<'static, ()>,
    }

    impl ForceSoftGuard {
        fn enable() -> Self {
            let lock = FORCE_SOFT_ENV_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let previous = std::env::var_os("Y901_FORCE_SOFT");
            std::env::set_var("Y901_FORCE_SOFT", "1");
            Self {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for ForceSoftGuard {
        fn drop(&mut self) {
            match self.previous.as_ref() {
                Some(value) => std::env::set_var("Y901_FORCE_SOFT", value),
                None => std::env::remove_var("Y901_FORCE_SOFT"),
            }
        }
    }

    fn require_display(test_name: &str) -> Option<String> {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => Some(display),
            _ => {
                if std::env::var_os("CI").is_some() {
                    panic!("{test_name} 需要 DISPLAY；CI 必须运行在 Xvfb 下");
                }
                eprintln!("[x11-test] 跳过 {test_name}：没有 DISPLAY");
                None
            }
        }
    }

    #[test]
    fn due_gpu_retry_forces_frame_when_tree_is_clean() {
        let _force_soft = ForceSoftGuard::enable();
        let Some(display) = require_display("due_gpu_retry_forces_frame_when_tree_is_clean") else {
            return;
        };
        let (cell_w, cell_h) = cell_metrics_for(15.0);
        let cell = Size::new(cell_w, cell_h);
        let engine = MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell).expect("字形引擎");
        let mut window = X11Window::create(CreateArgs {
            display: &display,
            width: 240,
            height: 160,
            title: "gpu retry due",
            soft: y901_render::soft::SoftBackend::new(240, 160, Box::new(engine), cell, None)
                .expect("软光栅器"),
            fullscreen: false,
        })
        .expect("建窗");

        let mut tree = UiTree::new(Box::new(Flex::column("gpu-retry-root")));
        window.relayout(&mut tree);
        tree.render(window.soft_mut());
        assert!(tree.dirty().is_empty(), "前提：先消费掉布局产生的脏区");

        let not_due = Instant::now() + Duration::from_secs(60);
        window.gpu = None;
        window.gpu_runtime.retry.consecutive_failures = 1;
        window.gpu_runtime.retry.retry_at = Some(not_due);
        window.gpu_runtime.retry.permanently_disabled = false;

        let outcome =
            WindowBackend::render(&mut window, &mut tree).expect("未到期重试不得阻塞或报错");
        assert_eq!(
            outcome,
            RenderOutcome::Skipped,
            "退避未到期且树 clean 时应跳过，不得提前重建 GPU"
        );
        assert_eq!(window.gpu_runtime.retry.retry_at, Some(not_due));
        assert!(!window.gpu_active());
        assert!(tree.dirty().is_empty());

        window.gpu_runtime.retry.retry_at = Some(Instant::now());
        let outcome = WindowBackend::render(&mut window, &mut tree)
            .expect("到期重试即使 GPU 再次失败也必须由 CPU 保底");
        assert_eq!(outcome, RenderOutcome::Presented);
        assert!(
            tree.dirty().is_empty(),
            "到期重试的整窗标脏必须被最终渲染消费"
        );
        assert!(
            !window.gpu_runtime.pending_retry_due(Instant::now()),
            "本次尝试后不能仍停留在旧的到期状态"
        );
        assert!(!window.gpu_active());
        assert_eq!(window.gpu_error(), Some("Y901_FORCE_SOFT"));
    }
}

#[cfg(test)]
mod ime_epoch_tests {
    use super::{observe_ime_focus_after_frame, ImeEpochState, ImeFocusIdentity};
    use y901_runtime::RawEvent;
    use y901_ui::PopupFocusOwner;

    fn identity(focus: &str, owner: PopupFocusOwner) -> ImeFocusIdentity {
        ImeFocusIdentity {
            focus: Some(focus.to_string()),
            owner,
        }
    }

    fn accepted_text(events: &[RawEvent], state: &ImeEpochState) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| {
                let RawEvent::Ime { text, epoch, .. } = event else {
                    return None;
                };
                state.accepts(*epoch, false).then(|| text.clone())
            })
            .collect()
    }

    #[test]
    fn same_batch_focus_switch_discards_old_commit() {
        let mut state = ImeEpochState::new();
        let old = identity("first", PopupFocusOwner::Main);
        assert!(!state.observe(old), "首次观测只建立基线");
        let old_epoch = state.current();

        assert!(state.observe(identity("second", PopupFocusOwner::Main)));
        let new_epoch = state.current();
        assert!(new_epoch > old_epoch);

        let events = [
            RawEvent::Ime {
                text: "stale".to_string(),
                composition: false,
                epoch: old_epoch,
            },
            RawEvent::Ime {
                text: "current".to_string(),
                composition: false,
                epoch: new_epoch,
            },
        ];
        assert_eq!(
            accepted_text(&events, &state),
            vec!["current".to_string()],
            "焦点切换前排队的 Commit 必须在分发前被拒绝"
        );
    }

    #[test]
    fn popup_owner_change_advances_epoch_even_with_same_focus_id() {
        let mut state = ImeEpochState::new();
        let main = identity("editor", PopupFocusOwner::Main);
        assert!(!state.observe(main));
        let main_epoch = state.current();

        let popup = identity("editor", PopupFocusOwner::Popup("native-menu".to_string()));
        assert!(state.observe(popup.clone()));
        let popup_epoch = state.current();
        assert!(popup_epoch > main_epoch);
        assert!(!state.accepts(main_epoch, false));
        assert!(state.accepts(popup_epoch, false));

        assert!(state.observe(identity("editor", PopupFocusOwner::Main)));
        let back_to_main = state.current();
        assert!(back_to_main > popup_epoch);
        assert!(!state.accepts(popup_epoch, false));
        assert!(state.accepts(back_to_main, false));
    }

    #[test]
    fn terminated_window_rejects_even_current_epoch() {
        let mut state = ImeEpochState::new();
        state.observe(identity("editor", PopupFocusOwner::Main));
        let epoch = state.current();
        assert!(state.accepts(epoch, false));
        assert!(
            !state.accepts(epoch, true),
            "已失效窗口不能接受任何 IME 文本"
        );
    }

    #[test]
    fn idle_focus_change_between_frames_invalidates_old_epoch() {
        let mut state = ImeEpochState::new();
        assert!(!observe_ime_focus_after_frame(
            &mut state,
            identity("editor", PopupFocusOwner::Main)
        ));
        let old_epoch = state.current();

        assert!(observe_ime_focus_after_frame(
            &mut state,
            identity("search", PopupFocusOwner::Main)
        ));
        let new_epoch = state.current();

        assert!(new_epoch > old_epoch);
        assert!(
            !state.accepts(old_epoch, false),
            "idle/动画/命令改变焦点后，下一轮旧 Commit 必须按旧 epoch 丢弃"
        );
        assert!(state.accepts(new_epoch, false));
    }
}

#[cfg(test)]
mod window_attribute_tests {
    use super::{
        constrained_client_size, net_moveresize_data, record_window_attribute_apply_failure,
        scaled_physical_size, select_position_transport, supported_atom, x11_dip_size,
        x11_position_i16, x11_size_hints_payload, PendingClientSize, PositionTransport,
        X_HINT_PMAX_SIZE, X_HINT_PMIN_SIZE, X_HINT_PPOSITION, X_HINT_US_POSITION,
    };
    use y901_runtime::{WindowAttributes, WindowPosition, WindowSize};

    fn hint_word(payload: &[u8], index: usize) -> i32 {
        i32::from_le_bytes(
            payload[index * 4..index * 4 + 4]
                .try_into()
                .expect("CARD32"),
        )
    }

    #[test]
    fn runtime_position_rejects_i16_overflow_and_accepts_negative_coordinates() {
        assert_eq!(
            x11_position_i16(WindowPosition::new(-120, 80), 1.25).unwrap(),
            (-150, 100)
        );
        let error = x11_position_i16(WindowPosition::new(40_000, 0), 1.0)
            .expect_err("超出 i16 的位置必须在发请求前失败");
        assert!(error.contains("i16"), "{error}");
    }

    #[test]
    fn physical_size_overflow_is_rejected_instead_of_clamped() {
        assert_eq!(
            x11_dip_size(WindowSize::new(u16::MAX as u32, 1), 1.0).unwrap(),
            (u16::MAX, 1),
            "恰好 65535 必须允许"
        );
        let error = x11_dip_size(WindowSize::new(u16::MAX as u32 + 1, 1), 1.0)
            .expect_err("65536 像素必须失败，不能静默 clamp");
        assert!(error.contains("DIP"), "{error}");
        assert!(error.contains("65535") || error.contains("u16"), "{error}");

        let scaled =
            x11_dip_size(WindowSize::new(32_768, 100), 2.0).expect_err("缩放后 65536 像素必须失败");
        assert!(scaled.contains("65536"), "{scaled}");

        let current = constrained_client_size(WindowAttributes::new(), u16::MAX as u32 + 1, 1, 1.0)
            .expect_err("当前尺寸溢出必须在发请求前失败");
        assert!(current.contains("u16"), "{current}");

        let hints = x11_size_hints_payload(
            WindowAttributes::new().with_max_size(70_000, 100),
            320,
            200,
            1.0,
        )
        .expect_err("属性中的超限 DIP 尺寸必须在上屏前失败");
        assert!(hints.contains("DIP"), "{hints}");

        assert_eq!(scaled_physical_size((320, 200), 2.0).unwrap(), (640, 400));
        let scaled = scaled_physical_size((32_768, 200), 2.0)
            .expect_err("运行时缩放后的物理尺寸同样不能 clip 到 u16::MAX");
        assert!(
            scaled.contains("65536") && scaled.contains("u16"),
            "{scaled}"
        );
    }

    #[test]
    fn partial_attribute_failure_discards_the_previous_snapshot() {
        let previous = WindowAttributes::new().with_min_size(320, 200);
        let attempted = previous.merged(WindowAttributes::new().with_min_size(480, 300));
        let mut attributes = previous;
        let mut unknown = false;
        let mut owner_origin = Some((12, -8));
        let mut pending = Some(PendingClientSize {
            target: (320, 200),
            floor_sequence: 7,
        });

        record_window_attribute_apply_failure(
            &mut attributes,
            &mut unknown,
            &mut owner_origin,
            &mut pending,
            attempted,
            Some(((480, 300), 42)),
        );

        assert_eq!(attributes, attempted, "不能继续把旧属性当已确认状态");
        assert!(unknown, "部分失败后必须明确标记快照不确定");
        assert_eq!(owner_origin, None, "部分移动后不得复用旧窗口原点");
        assert_eq!(
            pending,
            Some(PendingClientSize {
                target: (480, 300),
                floor_sequence: 42,
            }),
            "后续几何夹取应基于最近一次尝试，而不是旧尺寸"
        );
    }

    #[test]
    fn partial_attribute_failure_without_geometry_keeps_existing_pending() {
        let previous = WindowAttributes::new().with_min_size(320, 200);
        let mut attributes = previous;
        let mut unknown = false;
        let mut owner_origin = Some((3, 4));
        let mut pending = Some(PendingClientSize {
            target: (480, 300),
            floor_sequence: 11,
        });

        record_window_attribute_apply_failure(
            &mut attributes,
            &mut unknown,
            &mut owner_origin,
            &mut pending,
            previous.merged(WindowAttributes::new().with_position(20, 30)),
            None,
        );

        assert!(unknown);
        assert_eq!(owner_origin, None);
        assert_eq!(
            pending,
            Some(PendingClientSize {
                target: (480, 300),
                floor_sequence: 11,
            }),
            "未尝试几何更新时不得清掉已有的 pending 目标"
        );
    }

    #[test]
    fn position_transport_prefers_ewmh_and_has_configure_fallback() {
        assert_eq!(
            select_position_transport(true),
            PositionTransport::NetMoveResizeWindow
        );
        assert_eq!(
            select_position_transport(false),
            PositionTransport::ConfigureWindow
        );
        let data = net_moveresize_data(Some((-7, 9)), Some((640, 480)));
        assert_eq!(
            data[0],
            10 | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12)
        );
        assert_eq!(data[1] as i32, -7);
        assert_eq!(data[2], 9);
        assert_eq!(data[3], 640);
        assert_eq!(data[4], 480);
        let position_only = net_moveresize_data(Some((-7, 9)), None);
        assert_eq!(position_only[0], 10 | (1 << 8) | (1 << 9) | (1 << 12));
        assert_eq!(&position_only[3..], &[0, 0]);
        assert!(supported_atom(&[1, 0, 0, 0, 42, 0, 0, 0], 42));
        assert!(!supported_atom(&[1, 0, 0, 0], 42));
    }

    #[test]
    fn non_resizable_clamps_to_limits_before_freezing_current_size() {
        let attributes = WindowAttributes::new()
            .with_min_size(320, 200)
            .with_max_size(640, 480)
            .with_resizable(false);
        let target = constrained_client_size(attributes, 200, 100, 1.0).unwrap();
        assert_eq!(target, (320, 200));
        let payload =
            x11_size_hints_payload(attributes, target.0 as u32, target.1 as u32, 1.0).unwrap();
        let flags = hint_word(&payload, 0) as u32;
        assert_eq!(flags & (X_HINT_PMIN_SIZE | X_HINT_PMAX_SIZE), 0x30);
        assert_eq!(hint_word(&payload, 5), 320);
        assert_eq!(hint_word(&payload, 6), 200);
        assert_eq!(hint_word(&payload, 7), 320);
        assert_eq!(hint_word(&payload, 8), 200);
    }

    #[test]
    fn explicit_clear_removes_position_and_size_hints() {
        let attributes = WindowAttributes::new()
            .with_position(10, 20)
            .with_min_size(320, 200)
            .with_max_size(640, 480)
            .merged(
                WindowAttributes::new()
                    .clear_position()
                    .clear_min_size()
                    .clear_max_size(),
            );
        let payload = x11_size_hints_payload(attributes, 400, 300, 1.0).unwrap();
        let flags = hint_word(&payload, 0) as u32;
        assert_eq!(
            flags & (X_HINT_US_POSITION | X_HINT_PPOSITION | X_HINT_PMIN_SIZE | X_HINT_PMAX_SIZE),
            0,
            "清除后重写 WM_NORMAL_HINTS 必须真正移除旧约束"
        );
    }
}

/// 原生弹层栈到后端表面表的纯适配测试。
///
/// 这些用例不连接 X server，锁定连续 native 后缀、模态整栈回退、结构
/// 失败闭合和 generation 透传语义。
#[cfg(test)]
mod native_popup_plan_tests {
    use super::{select_native_popup_plan, transition_ime_anchor, NativePopupPlan};
    use y901_ui::tree::MAX_NATIVE_POPUP_LAYERS;
    use y901_ui::{
        NativePopupLayer, NativePopupStack, PopupFocusOwner, PopupImeAnchor, PopupPointerOwner,
        Rect,
    };

    fn layer_with_native(id: &str, z_index: u32, native: bool) -> NativePopupLayer {
        NativePopupLayer {
            id: id.to_string(),
            rect: Rect::new(10.0 + z_index as f32, 20.0 + z_index as f32, 120.0, 80.0),
            anchor: Rect::new(8.0, 18.0, 20.0, 10.0),
            z_index,
            modal: false,
            wants_focus: false,
            native,
        }
    }

    fn layer(id: &str, z_index: u32) -> NativePopupLayer {
        layer_with_native(id, z_index, false)
    }

    fn native_layer(id: &str, z_index: u32) -> NativePopupLayer {
        layer_with_native(id, z_index, true)
    }

    fn stack(generation: u64, layers: Vec<NativePopupLayer>) -> NativePopupStack {
        NativePopupStack {
            generation,
            layers,
            focus_owner: PopupFocusOwner::Main,
            pointer_owner: PopupPointerOwner::Main,
            ime_anchor: None,
            modal_present: false,
        }
    }

    #[test]
    fn absent_stack_is_noop() {
        assert_eq!(select_native_popup_plan(None), NativePopupPlan::NoStack);
    }

    #[test]
    fn modal_takes_priority_over_a_native_top() {
        let mut stack = stack(7, vec![layer("base", 0), native_layer("dialog", 1)]);
        stack.modal_present = true;

        assert_eq!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::Modal { generation: 7 }
        );
    }

    #[test]
    fn contiguous_native_suffix_becomes_all_surfaces() {
        let stack = stack(11, vec![layer("a", 0), layer("b", 1), native_layer("c", 2)]);
        let expected = stack.layers[2..].to_vec();

        assert_eq!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::Surfaces {
                generation: 11,
                layers: expected,
            },
        );
    }

    #[test]
    fn multi_layer_native_suffix_is_ordered_from_bottom_to_top() {
        let stack = stack(
            12,
            vec![
                layer("base", 0),
                native_layer("b", 1),
                native_layer("top", 2),
            ],
        );
        let expected = stack.layers[1..].to_vec();

        match select_native_popup_plan(Some(stack)) {
            NativePopupPlan::Surfaces { layers, .. } => {
                assert_eq!(
                    layers
                        .iter()
                        .map(|layer| layer.id.as_str())
                        .collect::<Vec<_>>(),
                    ["b", "top"]
                );
                assert_eq!(
                    layers.iter().map(|layer| layer.z_index).collect::<Vec<_>>(),
                    [1, 2]
                );
                assert_eq!(layers, expected);
            }
            plan => panic!("expected multi-layer surfaces, got {plan:?}"),
        }
    }

    #[test]
    fn stack_without_a_native_layer_keeps_its_generation() {
        let stack = stack(13, vec![layer("a", 0), layer("b", 1)]);

        assert_eq!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::NoSurface { generation: 13 }
        );
    }

    #[test]
    fn non_contiguous_native_suffix_fails_closed() {
        let stack = stack(17, vec![native_layer("a", 0), layer("b", 1)]);

        assert!(matches!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::FailClosed { .. }
        ));
    }

    #[test]
    fn duplicate_popup_id_fails_closed() {
        let stack = stack(18, vec![native_layer("same", 0), native_layer("same", 1)]);

        assert!(matches!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::FailClosed { .. }
        ));
    }

    #[test]
    fn more_than_the_maximum_number_of_layers_fails_closed() {
        let layers = (0..=MAX_NATIVE_POPUP_LAYERS)
            .map(|index| native_layer(&format!("p{index}"), index as u32))
            .collect();
        let stack = stack(20, layers);

        assert!(matches!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::FailClosed { .. }
        ));
    }

    #[test]
    fn multi_layer_native_suffix_is_supported() {
        let stack = stack(19, vec![native_layer("a", 0), native_layer("b", 1)]);

        assert_eq!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::Surfaces {
                generation: 19,
                layers: vec![native_layer("a", 0), native_layer("b", 1)],
            }
        );
    }

    #[test]
    fn invalid_z_index_fails_closed() {
        let mut layers = vec![layer("a", 0), native_layer("b", 1)];
        layers[1].z_index = 7;
        let stack = stack(23, layers);

        assert!(matches!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::FailClosed { .. }
        ));
    }

    #[test]
    fn empty_diagnostic_stack_has_no_surface() {
        let stack = stack(29, Vec::new());

        assert_eq!(
            select_native_popup_plan(Some(stack)),
            NativePopupPlan::NoSurface { generation: 29 }
        );
    }

    #[test]
    fn unchanged_selection_preserves_generation() {
        let first = stack(31, vec![native_layer("menu", 0)]);
        let second = first.clone();
        let select = |candidate| select_native_popup_plan(Some(candidate));

        assert_eq!(select(first), select(second));
    }

    fn ime_anchor(owner: PopupFocusOwner) -> PopupImeAnchor {
        PopupImeAnchor {
            owner,
            rect: Rect::new(4.0, 6.0, 0.0, 0.0),
        }
    }

    #[test]
    fn transition_ime_requires_matching_focus_owner_and_surface_generation() {
        let popup = PopupFocusOwner::Popup("top".to_string());
        let matching = ime_anchor(popup.clone());
        assert!(
            transition_ime_anchor(Some(&matching), Some(&popup), Some(41), Some(("top", 41)))
                .is_some()
        );
        assert!(
            transition_ime_anchor(Some(&matching), Some(&popup), Some(42), Some(("top", 41)))
                .is_none(),
            "旧 generation 的弹层候选不得重套到当前表面"
        );
        assert!(
            transition_ime_anchor(
                Some(&matching),
                Some(&PopupFocusOwner::Main),
                Some(41),
                Some(("top", 41))
            )
            .is_none(),
            "owner 与 focus_owner 不一致时必须丢弃"
        );

        let main = ime_anchor(PopupFocusOwner::Main);
        assert!(
            transition_ime_anchor(Some(&main), Some(&PopupFocusOwner::Main), Some(43), None)
                .is_some(),
            "同帧 Main 新候选不依赖旧原生表面"
        );
    }
}

#[cfg(test)]
mod xdnd_target_tests {
    use super::{resolve_xdnd_client_target, xdnd_drop_position_for_target};

    #[test]
    fn client_message_target_accepts_main_and_live_popups_only() {
        assert_eq!(
            resolve_xdnd_client_target(0x100, 32, 0x100, |_| false),
            Some(0x100),
            "主窗口始终是合法目标"
        );
        assert_eq!(
            resolve_xdnd_client_target(0x200, 32, 0x100, |wid| wid == 0x200),
            Some(0x200),
            "仍存活的原生弹层是合法目标"
        );
        assert_eq!(
            resolve_xdnd_client_target(0x200, 32, 0x100, |_| false),
            None,
            "已销毁弹层的迟到消息必须 fail closed"
        );
        assert_eq!(
            resolve_xdnd_client_target(0x200, 8, 0x100, |_| true),
            None,
            "非 32 位 ClientMessage 不得进入 XDND 状态机"
        );
    }

    #[test]
    fn drop_position_clamps_main_but_preserves_popup_overflow() {
        assert_eq!(
            xdnd_drop_position_for_target(0x100, 0x100, (320, 200), -12, 320),
            (0.0, 199.0),
            "主窗口目标保留历史边界夹取语义"
        );
        assert_eq!(
            xdnd_drop_position_for_target(0x200, 0x100, (320, 200), -12, 320),
            (-12.0, 320.0),
            "原生弹层可位于主窗口外，不能把其坐标夹回主窗口"
        );
    }
}

#[cfg(test)]
mod popup_focus_restore_tests {
    use super::{
        combine_native_popup_input_release, popup_focus_restore_action,
        popup_focus_restore_settled, PopupFocusRestoreAction,
    };

    const MAIN: u32 = 0x4000_0001;
    const ROOT: u32 = 0x4000_0002;
    const EXTERNAL: u32 = 0x4000_0003;

    #[test]
    fn query_failure_retains_pending_for_cross_frame_retry() {
        assert_eq!(
            popup_focus_restore_action(Err("注入：GetInputFocus 失败".to_string()), MAIN, ROOT),
            PopupFocusRestoreAction::RetainPending
        );
    }

    #[test]
    fn main_or_external_focus_clears_without_stealing() {
        assert_eq!(
            popup_focus_restore_action(Ok(MAIN), MAIN, ROOT),
            PopupFocusRestoreAction::ClearPending
        );
        assert_eq!(
            popup_focus_restore_action(Ok(EXTERNAL), MAIN, ROOT),
            PopupFocusRestoreAction::ClearPending
        );
    }

    #[test]
    fn root_or_none_requests_main_focus() {
        for focus in [0, ROOT] {
            assert_eq!(
                popup_focus_restore_action(Ok(focus), MAIN, ROOT),
                PopupFocusRestoreAction::RestoreMain,
                "focus=0x{focus:X} 必须显式恢复主窗口"
            );
        }
    }

    #[test]
    fn set_failure_retains_pending_and_success_clears_it() {
        assert_eq!(
            popup_focus_restore_settled(Err("注入：SetInputFocus 失败".to_string())),
            PopupFocusRestoreAction::RetainPending
        );
        assert_eq!(
            popup_focus_restore_settled(Ok(())),
            PopupFocusRestoreAction::ClearPending
        );
    }

    #[test]
    fn keyboard_release_error_does_not_hide_pointer_error() {
        let error = combine_native_popup_input_release(
            Err("键盘失败".to_string()),
            Err("指针失败".to_string()),
        )
        .expect_err("两个通道都失败时必须返回错误");
        assert!(error.contains("键盘失败"));
        assert!(error.contains("指针失败"));
    }
}

#[cfg(test)]
mod pointer_capture_loss_tests {
    use super::{pointer_capture_loss_matches, PointerCaptureLossRequest, PointerRoutingMode};
    use y901_ui::PopupPointerOwner;

    fn request(
        owner: PopupPointerOwner,
        generation: u64,
        source: PointerRoutingMode,
        source_epoch: u64,
        ui_epoch: Option<u64>,
    ) -> PointerCaptureLossRequest {
        PointerCaptureLossRequest {
            owner: Some(owner),
            generation: Some(generation),
            source,
            source_epoch,
            ui_epoch,
        }
    }

    #[test]
    fn old_source_epoch_never_clears_new_gesture() {
        let source = PointerRoutingMode::Popup {
            id: "popup".to_string(),
            generation: 7,
        };
        let pending = request(
            PopupPointerOwner::Popup("popup".to_string()),
            7,
            source.clone(),
            41,
            None,
        );
        assert!(pointer_capture_loss_matches(
            &pending,
            &source,
            41,
            Some(&PopupPointerOwner::Popup("popup".to_string())),
            None,
        ));
        assert!(
            !pointer_capture_loss_matches(
                &pending,
                &source,
                42,
                Some(&PopupPointerOwner::Popup("popup".to_string())),
                None,
            ),
            "new gesture epoch must reject the stale loss"
        );
    }

    #[test]
    fn stale_ui_epoch_or_new_valid_capture_is_rejected() {
        let source = PointerRoutingMode::Popup {
            id: "popup".to_string(),
            generation: 7,
        };
        let pending = request(PopupPointerOwner::Lost, 7, source.clone(), 9, Some(3));
        assert!(
            !pointer_capture_loss_matches(
                &pending,
                &source,
                9,
                Some(&PopupPointerOwner::Popup("popup".to_string())),
                None,
            ),
            "a valid new capture must not be cleared by an old UI loss"
        );
        assert!(
            !pointer_capture_loss_matches(
                &pending,
                &source,
                9,
                Some(&PopupPointerOwner::Lost),
                Some(4),
            ),
            "a newer UI loss epoch must not match the old request"
        );
        assert!(pointer_capture_loss_matches(
            &pending,
            &source,
            9,
            Some(&PopupPointerOwner::Lost),
            Some(3),
        ));
    }

    #[test]
    fn ui_loss_epoch_is_independent_of_native_popup_owner() {
        let source = PointerRoutingMode::MainGesture;
        let pending = request(PopupPointerOwner::Lost, 7, source.clone(), 9, Some(3));
        assert!(
            pointer_capture_loss_matches(&pending, &source, 9, None, Some(3)),
            "UI epoch must be consumed even when no native popup layer/owner exists"
        );
        assert!(
            !pointer_capture_loss_matches(&pending, &source, 9, None, None),
            "a UI loss without its exact epoch must not clear the tree"
        );
        assert!(
            !pointer_capture_loss_matches(&pending, &source, 9, None, Some(4)),
            "a newer UI epoch must not match an older request"
        );
    }

    #[test]
    fn owner_switch_invalidates_pending_popup_loss() {
        let source = PointerRoutingMode::Popup {
            id: "popup-a".to_string(),
            generation: 7,
        };
        let pending = request(
            PopupPointerOwner::Popup("popup-a".to_string()),
            7,
            source,
            5,
            None,
        );
        let now_main = PointerRoutingMode::MainGesture;
        assert!(!pointer_capture_loss_matches(
            &pending,
            &now_main,
            6,
            Some(&PopupPointerOwner::Main),
            None,
        ));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod compose_key_tests {
    use super::{CreateArgs, X11Window};
    use crate::compose::ComposeState;
    use crate::conn::Connection;
    use crate::encode::{encode_send_event, synth_key_event};
    use crate::ime::{ImeClient, ImeEvent, KeyOutcome};
    use crate::keys::Keymap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use y901_runtime::{EventSource, RawEvent};
    use y901_ui::{Key, Modifiers, Size};

    const KC_DEAD_ACUTE: u8 = 8;
    const KC_E: u8 = 9;
    const KC_X: u8 = 10;
    const KC_O: u8 = 11;
    const KC_C: u8 = 12;
    const KC_ESCAPE: u8 = 13;
    const KC_SHIFT: u8 = 14;
    const KC_SPACE: u8 = 15;
    const KC_MULTI: u8 = 16;
    const KC_A: u8 = 17;
    const KC_B: u8 = 18;

    const TEST_COMPOSE: &str = r#"
<dead_acute> <e> : "é"
<dead_acute> <E> : "É"
<dead_acute> <space> : "'"
<Multi_key> <o> <c> : "©"
<Multi_key> <a> : "A"
<Multi_key> <a> <b> : "AB"
"#;

    fn require_display(test_name: &str) -> Option<String> {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => Some(display),
            _ => {
                if std::env::var_os("CI").is_some() {
                    panic!("{test_name} 需要 DISPLAY；CI 必须运行在 Xvfb 下");
                }
                eprintln!("[x11-test] 跳过 {test_name}：没有 DISPLAY");
                None
            }
        }
    }

    fn test_keymap() -> Keymap {
        let rows: [[u32; 4]; 11] = [
            [0xFE51, 0xFE51, 0, 0], // dead_acute
            [0x65, 0x45, 0, 0],     // e / E
            [0x78, 0x58, 0, 0],     // x / X
            [0x6F, 0x4F, 0, 0],     // o / O
            [0x63, 0x43, 0, 0],     // c / C
            [0xFF1B, 0xFF1B, 0, 0], // Escape
            [0xFFE1, 0xFFE1, 0, 0], // Shift_L
            [0x20, 0x20, 0, 0],     // space
            [0xFF20, 0xFF20, 0, 0], // Multi_key
            [0x61, 0x41, 0, 0],     // a / A
            [0x62, 0x42, 0, 0],     // b / B
        ];
        let mut keysyms = Vec::with_capacity(rows.len() * 4);
        for row in rows {
            keysyms.extend_from_slice(&row);
        }
        Keymap {
            first_keycode: KC_DEAD_ACUTE,
            keysyms_per_keycode: 4,
            keysyms,
        }
    }

    fn compose_window(display: &str) -> X11Window {
        let (cell_w, cell_h) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cell_w, cell_h);
        let engine = y901_render::MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell)
            .expect("字形引擎");
        let soft = y901_render::soft::SoftBackend::new(240, 160, Box::new(engine), cell, None)
            .expect("软光栅器");
        let mut window = X11Window::create(CreateArgs {
            display,
            width: 240,
            height: 160,
            title: "compose key test",
            soft,
            fullscreen: false,
        })
        .expect("建窗");
        window.keymap = test_keymap();
        window.xkb_keymap = None;
        window.compose = ComposeState::from_test_source(TEST_COMPOSE);
        window.compose_pressed.fill(false);
        window
    }

    fn send_key(injector: &mut Connection, wid: u32, keycode: u8, state: u16, pressed: bool) {
        let event = synth_key_event(wid, keycode, state, 5, 5, pressed);
        injector
            .send(&encode_send_event(wid, 0, &event))
            .expect("发送合成按键");
    }

    fn tap(injector: &mut Connection, wid: u32, keycode: u8, state: u16) {
        send_key(injector, wid, keycode, state, true);
        send_key(injector, wid, keycode, state, false);
    }

    fn sync_injector(injector: &mut Connection) {
        injector.flush().expect("flush 合成按键");
        let errors = injector.sync().expect("同步合成按键");
        assert!(errors.is_empty(), "合成按键产生 X 错误：{errors:?}");
    }

    fn drain_window(window: &mut X11Window) {
        for _ in 0..16 {
            let batch = window.poll(10);
            if batch.is_empty() {
                break;
            }
        }
    }

    fn pump(window: &mut X11Window, duration: Duration) -> Vec<RawEvent> {
        let deadline = Instant::now() + duration;
        let mut out = Vec::new();
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = (deadline - now).as_millis().clamp(1, 25) as u32;
            out.extend(window.poll(remaining));
        }
        out
    }

    fn key_events(events: &[RawEvent]) -> Vec<RawEvent> {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    RawEvent::Char { .. } | RawEvent::KeyDown { .. } | RawEvent::KeyUp { .. }
                )
            })
            .cloned()
            .collect()
    }

    struct GateIme {
        consume: Arc<AtomicBool>,
    }

    impl ImeClient for GateIme {
        fn available(&self) -> bool {
            true
        }

        fn filter_key(
            &mut self,
            _keyval: u32,
            _keycode: u32,
            _state: u32,
            _pressed: bool,
        ) -> KeyOutcome {
            if self.consume.load(Ordering::SeqCst) {
                KeyOutcome::Consumed
            } else {
                KeyOutcome::Forward
            }
        }

        fn set_cursor_location(&mut self, _x: i32, _y: i32, _w: i32, _h: i32) {}

        fn focus_in(&mut self) {}

        fn focus_out(&mut self) {}

        fn take_events(&mut self) -> Vec<ImeEvent> {
            Vec::new()
        }
    }

    #[test]
    fn compose_dead_acute_e_emits_only_committed_character() {
        let Some(display) = require_display("compose_dead_acute_e_emits_only_committed_character")
        else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        tap(&mut injector, wid, KC_DEAD_ACUTE, 0);
        tap(&mut injector, wid, KC_E, 0);
        sync_injector(&mut injector);

        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(
            events,
            vec![RawEvent::Char { c: 'é' }],
            "dead_acute + e 只提交一个字符，且死键/目标键都不产生 KeyDown/KeyUp"
        );
        assert!(!window.compose.is_composing());
        assert!(
            window.compose_pressed.iter().all(|pressed| !pressed),
            "释放后 Compose 抑制表必须清空"
        );
    }

    #[test]
    fn compose_shift_selects_uppercase_and_modifier_does_not_cancel() {
        let Some(display) =
            require_display("compose_shift_selects_uppercase_and_modifier_does_not_cancel")
        else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        tap(&mut injector, wid, KC_DEAD_ACUTE, 0);
        send_key(&mut injector, wid, KC_SHIFT, 0, true);
        tap(&mut injector, wid, KC_E, 0x01);
        send_key(&mut injector, wid, KC_SHIFT, 0x01, false);
        sync_injector(&mut injector);

        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(events, vec![RawEvent::Char { c: 'É' }]);
        assert!(!window.compose.is_composing());
    }

    #[test]
    fn compose_invalid_key_cancels_and_consumes_then_normal_key_works() {
        let Some(display) =
            require_display("compose_invalid_key_cancels_and_consumes_then_normal_key_works")
        else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        tap(&mut injector, wid, KC_DEAD_ACUTE, 0);
        tap(&mut injector, wid, KC_X, 0);
        sync_injector(&mut injector);

        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert!(events.is_empty(), "死键序列失配时触发键被吞掉，不产生文本");
        assert!(!window.compose.is_composing());

        tap(&mut injector, wid, KC_E, 0);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(
            events,
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('e'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('e'),
                    mods: Modifiers::default(),
                },
            ],
            "序列取消后必须恢复正常映射，不能残留死键状态"
        );
    }

    #[test]
    fn compose_escape_cancels_without_exiting_fullscreen() {
        let Some(display) = require_display("compose_escape_cancels_without_exiting_fullscreen")
        else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        window.fullscreen = true;
        drain_window(&mut window);

        tap(&mut injector, wid, KC_DEAD_ACUTE, 0);
        tap(&mut injector, wid, KC_ESCAPE, 0);
        sync_injector(&mut injector);

        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert!(events.is_empty(), "组字中的 Escape 取消序列并被吞掉");
        assert!(!window.compose.is_composing());
        assert!(
            !window.want_exit_fs.get(),
            "组字中的 Escape 不得触发全屏退出"
        );

        tap(&mut injector, wid, KC_ESCAPE, 0);
        sync_injector(&mut injector);
        let _ = pump(&mut window, Duration::from_millis(80));
        assert!(
            window.want_exit_fs.get(),
            "空闲状态下的 Escape 仍保留全屏退出行为"
        );
    }

    #[test]
    fn compose_multi_key_waits_for_longest_prefix_and_commits_multiple_scalars() {
        let Some(display) = require_display(
            "compose_multi_key_waits_for_longest_prefix_and_commits_multiple_scalars",
        ) else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        tap(&mut injector, wid, KC_MULTI, 0);
        tap(&mut injector, wid, KC_O, 0);
        tap(&mut injector, wid, KC_C, 0);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(events, vec![RawEvent::Char { c: '©' }]);

        tap(&mut injector, wid, KC_MULTI, 0);
        tap(&mut injector, wid, KC_A, 0);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert!(
            events.is_empty(),
            "<Multi_key><a> 是更长序列的前缀时必须继续等待"
        );
        assert!(window.compose.is_composing());

        tap(&mut injector, wid, KC_B, 0);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(
            events,
            vec![RawEvent::Char { c: 'A' }, RawEvent::Char { c: 'B' }],
            "多 scalar 结果按顺序拆成连续 Char 事件"
        );
        assert!(!window.compose.is_composing());
    }

    #[test]
    fn compose_auto_repeat_does_not_duplicate_prefix() {
        let Some(display) = require_display("compose_auto_repeat_does_not_duplicate_prefix") else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        send_key(&mut injector, wid, KC_DEAD_ACUTE, 0, true);
        send_key(&mut injector, wid, KC_DEAD_ACUTE, 0, true);
        tap(&mut injector, wid, KC_E, 0);
        send_key(&mut injector, wid, KC_DEAD_ACUTE, 0, false);
        sync_injector(&mut injector);

        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(
            events,
            vec![RawEvent::Char { c: 'é' }],
            "重复的 dead_acute KeyPress 不得把已开始的前缀再次喂入而取消"
        );
    }

    #[test]
    fn compose_space_uses_dead_key_standalone_result() {
        let Some(display) = require_display("compose_space_uses_dead_key_standalone_result") else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        tap(&mut injector, wid, KC_DEAD_ACUTE, 0);
        tap(&mut injector, wid, KC_SPACE, 0);
        sync_injector(&mut injector);

        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(events, vec![RawEvent::Char { c: '\'' }]);
    }

    #[test]
    fn ime_consumed_key_cancels_pending_compose_and_wins_over_it() {
        let Some(display) =
            require_display("ime_consumed_key_cancels_pending_compose_and_wins_over_it")
        else {
            return;
        };
        let mut window = compose_window(&display);
        let wid = window.wid;
        let mut injector = Connection::connect(&display).expect("连接注入端");
        drain_window(&mut window);

        let consume = Arc::new(AtomicBool::new(false));
        window.set_ime(Box::new(GateIme {
            consume: Arc::clone(&consume),
        }));

        send_key(&mut injector, wid, KC_DEAD_ACUTE, 0, true);
        sync_injector(&mut injector);
        let _ = pump(&mut window, Duration::from_millis(80));
        assert!(window.compose.is_composing());
        assert!(window.compose_pressed[KC_DEAD_ACUTE as usize]);

        consume.store(true, Ordering::SeqCst);
        send_key(&mut injector, wid, KC_DEAD_ACUTE, 0, false);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert!(events.is_empty());
        assert!(!window.compose.is_composing());
        assert!(
            !window.compose_pressed[KC_DEAD_ACUTE as usize],
            "IME 吞掉释放时也必须清掉 Compose 抑制位"
        );

        tap(&mut injector, wid, KC_E, 0);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert!(
            events.is_empty(),
            "IME 消费期间按键不得进入 Compose 或普通映射"
        );

        consume.store(false, Ordering::SeqCst);
        tap(&mut injector, wid, KC_E, 0);
        sync_injector(&mut injector);
        let events = key_events(&pump(&mut window, Duration::from_millis(80)));
        assert_eq!(
            events,
            vec![
                RawEvent::KeyDown {
                    key: Key::Char('e'),
                    mods: Modifiers::default(),
                    repeat: false,
                },
                RawEvent::KeyUp {
                    key: Key::Char('e'),
                    mods: Modifiers::default(),
                },
            ],
            "IME 取消后的死键序列不得残留"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod xkb_group_tests {
    use super::{CreateArgs, X11Window};
    use crate::keys::Keymap;
    use crate::xkb::parse_get_map_reply;
    use crate::xkb::test_support::{build_reply, push_key, push_type};
    use y901_render::soft::SoftBackend;
    use y901_runtime::RawEvent;
    use y901_ui::{Key, Modifiers, Size};

    const KC_A: u8 = 38;
    const KC_B: u8 = 39;
    const GROUP1: u16 = 1 << 13;

    fn require_display(test_name: &str) -> Option<String> {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => Some(display),
            _ => {
                if std::env::var_os("CI").is_some() {
                    panic!("{test_name} 需要 DISPLAY；CI 必须运行在 Xvfb 下");
                }
                eprintln!("[x11-test] 跳过 {test_name}：没有 DISPLAY");
                None
            }
        }
    }

    fn xkb_keymap() -> crate::xkb::XkbKeymap {
        let mut payload = Vec::new();
        // type 0：单级无修饰（供未使用槽位引用）。
        push_type(&mut payload, 0, 1, &[], false);
        // type 1：group0 两级字母键，Shift / Lock 选 level 1。
        push_type(
            &mut payload,
            0x03,
            2,
            &[(true, 0x01, 1), (true, 0x02, 1)],
            false,
        );
        // type 2：group1 四级键，Mod5（AltGr）切换到扩展级。
        // Shift+Lock（0x03）不匹配任何 entry 时必须回落到 level 0。
        push_type(
            &mut payload,
            0x83,
            4,
            &[
                (true, 0x00, 0),
                (true, 0x01, 1),
                (true, 0x02, 1),
                (true, 0x80, 2),
                (true, 0x81, 3),
                (true, 0x82, 3),
            ],
            false,
        );
        push_key(
            &mut payload,
            [1, 2, 0, 0],
            0x02,
            4,
            &[0x61, 0x41, 0, 0, 0x71, 0x51, 0x40, 0x0100_03A9],
        );
        push_key(
            &mut payload,
            [1, 2, 0, 0],
            0x02,
            4,
            &[0x62, 0x42, 0, 0, 0, 0, 0, 0],
        );
        let (head, extra) = build_reply(KC_A, KC_B, 3, 2, 16, &payload);
        parse_get_map_reply(&head, &extra).expect("测试 XKB map 必须合法")
    }

    fn core_keymap() -> Keymap {
        let mut keysyms = Vec::new();
        for row in [[0x61u32, 0x41, 0, 0], [0x62, 0x42, 0, 0]] {
            keysyms.extend_from_slice(&row);
        }
        Keymap {
            first_keycode: KC_A,
            keysyms_per_keycode: 4,
            keysyms,
        }
    }

    fn test_window(display: &str) -> X11Window {
        let (cell_w, cell_h) = y901_render::cell_metrics_for(15.0);
        let cell = Size::new(cell_w, cell_h);
        let engine = y901_render::MyFontEngine::new(crate::test_fonts::latin(), 15.0, cell)
            .expect("字形引擎");
        let soft = SoftBackend::new(240, 160, Box::new(engine), cell, None).expect("软光栅器");
        let mut window = X11Window::create(CreateArgs {
            display,
            width: 240,
            height: 160,
            title: "xkb group test",
            soft,
            fullscreen: false,
        })
        .expect("建窗");
        window.keymap = core_keymap();
        window.xkb_keymap = Some(xkb_keymap());
        window
    }

    fn assert_tap(window: &mut X11Window, keycode: u8, state: u16, expected: Key, shift: bool) {
        let mods = Modifiers {
            shift,
            ..Modifiers::default()
        };
        // 清掉上一次“快速重按”判定与按下位，让每次 tap 独立于调用时序。
        window.reset_key_input_state();
        let mut out = Vec::new();
        window.handle_key_event(true, keycode, state, false, &mut out);
        assert_eq!(
            out,
            vec![RawEvent::KeyDown {
                key: expected,
                mods,
                repeat: false,
            }],
            "state={state:#06x} 按下"
        );
        out.clear();
        window.handle_key_event(false, keycode, state, false, &mut out);
        assert_eq!(
            out,
            vec![RawEvent::KeyUp {
                key: expected,
                mods,
            }],
            "state={state:#06x} 松开"
        );
    }

    #[test]
    fn xkb_group_one_selects_symbols_and_modifiers() {
        let Some(display) = require_display("xkb_group_one_selects_symbols_and_modifiers") else {
            return;
        };
        let mut window = test_window(&display);

        // group1 level 0/1：Shift 选 level 1；Lock 也选 level 1。
        assert_tap(&mut window, KC_A, GROUP1, Key::Char('q'), false);
        assert_tap(&mut window, KC_A, GROUP1 | 0x01, Key::Char('Q'), true);
        assert_tap(&mut window, KC_A, GROUP1 | 0x02, Key::Char('Q'), false);
        // Shift+Lock 无匹配 entry，回落 level 0；物理 Shift 仍在 state 中。
        assert_tap(&mut window, KC_A, GROUP1 | 0x03, Key::Char('q'), true);
        // AltGr（Mod5）与 Shift+AltGr 取扩展级。
        assert_tap(&mut window, KC_A, GROUP1 | 0x80, Key::Char('@'), false);
        assert_tap(&mut window, KC_A, GROUP1 | 0x81, Key::Char('Ω'), true);
        // group 3 越界：groupInfo=0x02 按 wrap 回到 group1，绝不能退回 core 的 'a'。
        assert_tap(&mut window, KC_A, 3 << 13, Key::Char('q'), false);
        // group0 / Shift 仍使用 XKB 的 a/A。
        assert_tap(&mut window, KC_A, 0, Key::Char('a'), false);
        assert_tap(&mut window, KC_A, 0x01, Key::Char('A'), true);
    }

    #[test]
    fn xkb_covered_key_with_no_symbol_does_not_fall_back_to_core() {
        let Some(display) =
            require_display("xkb_covered_key_with_no_symbol_does_not_fall_back_to_core")
        else {
            return;
        };
        let mut window = test_window(&display);

        // kc39 在 XKB group1 覆盖 8 个 NoSymbol；若错误地回退 core，会得到 'b'。
        for pressed in [true, false] {
            let mut out = Vec::new();
            window.handle_key_event(pressed, KC_B, GROUP1, false, &mut out);
            assert!(
                out.is_empty(),
                "XKB 覆盖的 NoSymbol 键不得回退 core（pressed={pressed}）"
            );
        }
        // group0 的 XKB 条目仍然有 'b'。
        assert_tap(&mut window, KC_B, 0, Key::Char('b'), false);
    }
}

#[cfg(test)]
mod ime_delete_tests {
    use super::{push_ime_events, X11_TEXT_INPUT_CAPABILITIES};
    use crate::ime::{ImeClient, ImeEvent, KeyOutcome};
    use y901_runtime::RawEvent;
    use y901_ui::{
        CompositionAttributeRange, DocumentSelection, TextStoreCapabilities, TextStoreRevision,
        TextStoreSnapshot,
    };

    struct ScriptedIme {
        events: Vec<ImeEvent>,
    }

    impl ImeClient for ScriptedIme {
        fn available(&self) -> bool {
            true
        }

        fn filter_key(
            &mut self,
            _keyval: u32,
            _keycode: u32,
            _state: u32,
            _pressed: bool,
        ) -> KeyOutcome {
            KeyOutcome::Forward
        }

        fn set_cursor_location(&mut self, _x: i32, _y: i32, _w: i32, _h: i32) {}

        fn focus_in(&mut self) {}

        fn focus_out(&mut self) {}

        fn take_events(&mut self) -> Vec<ImeEvent> {
            std::mem::take(&mut self.events)
        }
    }

    fn snapshot() -> TextStoreSnapshot {
        TextStoreSnapshot::capture(
            TextStoreRevision::new(9),
            "a你b",
            0..5,
            DocumentSelection::new(4, 4),
            true,
            false,
            TextStoreCapabilities::READ_ONLY_SURROUNDING.with_delete_surrounding_text(true),
        )
        .expect("测试快照必须合法")
    }

    #[test]
    fn x11_capabilities_include_delete_for_controls() {
        const {
            assert!(X11_TEXT_INPUT_CAPABILITIES.surrounding_text);
            assert!(X11_TEXT_INPUT_CAPABILITIES.delete_surrounding_text);
        }
    }

    #[test]
    fn push_ime_events_converts_ibus_delete_with_epoch_and_range() {
        let mut ime: Box<dyn ImeClient> = Box::new(ScriptedIme {
            events: vec![
                ImeEvent::Preedit {
                    text: "ni".to_string(),
                    cursor: Some(2),
                    attributes: Vec::<CompositionAttributeRange>::new(),
                },
                ImeEvent::DeleteSurroundingText {
                    snapshot: snapshot(),
                    offset_chars: -1,
                    count_chars: 1,
                },
                ImeEvent::Commit("好".to_string()),
            ],
        });
        let mut out = Vec::new();

        push_ime_events(&mut ime, &mut out, 77);

        assert_eq!(out.len(), 3);
        assert!(matches!(
            &out[0],
            RawEvent::ImePreedit { preedit, epoch: 77 }
                if preedit.text() == "ni"
        ));
        match &out[1] {
            RawEvent::ImeDelete { request } => {
                assert_eq!(request.revision(), TextStoreRevision::new(9));
                assert_eq!(request.epoch(), 77);
                assert_eq!(request.range(), 1..4, "删除光标前一个“你”字");
            }
            other => panic!("应生成 ImeDelete，实际：{other:?}"),
        }
        assert!(matches!(
            &out[2],
            RawEvent::Ime {
                text,
                composition: false,
                epoch: 77
            } if text == "好"
        ));
    }

    #[test]
    fn push_ime_events_drops_invalid_ibus_delete_ranges() {
        let mut ime: Box<dyn ImeClient> = Box::new(ScriptedIme {
            events: vec![
                ImeEvent::DeleteSurroundingText {
                    snapshot: snapshot(),
                    offset_chars: -99,
                    count_chars: 1,
                },
                ImeEvent::DeleteSurroundingText {
                    snapshot: snapshot(),
                    offset_chars: 0,
                    count_chars: 0,
                },
            ],
        });
        let mut out = Vec::new();

        push_ime_events(&mut ime, &mut out, 3);

        assert!(out.is_empty(), "非法或零长度 IBus 删除必须 fail closed");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod xdnd_native_popup_tests {
    use super::*;
    use crate::encode::{client_message_event, encode_send_event, encode_set_selection_owner};
    use crate::event_code;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const PAYLOAD: &[u8] = b"file:///tmp/y901-xdnd-popup.txt\r\n";
    const EXPECTED_PATH: &str = "/tmp/y901-xdnd-popup.txt";

    static XDND_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn require_display(test_name: &str) -> Option<String> {
        match std::env::var("DISPLAY") {
            Ok(display) if !display.is_empty() => Some(display),
            _ => {
                if std::env::var_os("CI").is_some() {
                    panic!("{test_name} 需要 DISPLAY；CI 必须运行在 Xvfb 下");
                }
                eprintln!("[x11-test] 跳过 {test_name}：没有 DISPLAY");
                None
            }
        }
    }

    fn soft_for(width: u16, height: u16) -> SoftBackend {
        let size = 15.0;
        let (cw, ch) = y901_render::cell_metrics_for(size);
        let cell = Size::new(cw, ch);
        let engine = y901_render::MyFontEngine::new(crate::test_fonts::latin(), size, cell)
            .expect("字形引擎");
        SoftBackend::new(width as u32, height as u32, Box::new(engine), cell, None)
            .expect("软光栅器")
    }

    fn create_window(display: &str) -> X11Window {
        X11Window::create(CreateArgs {
            display,
            width: 320,
            height: 240,
            title: "xdnd native popup",
            soft: soft_for(320, 240),
            fullscreen: false,
        })
        .expect("建窗")
    }

    fn create_source_window(conn: &mut Connection) -> u32 {
        let info = conn.info().clone();
        let wid = info.resource_id_base | 0x01;
        conn.send(&encode_create_window(&CreateWindowArgs {
            wid,
            parent: info.root,
            x: -10,
            y: -10,
            width: 1,
            height: 1,
            border_width: 0,
            class: WindowClass::InputOutput,
            visual: info.root_visual,
            values: &[(ValueMask::EventMask, 0)],
        }))
        .expect("发送源窗口 CreateWindow");
        conn.send(&encode_map_window(wid))
            .expect("发送源窗口 MapWindow");
        conn.flush().expect("flush 源窗口");
        let errors = conn.sync().expect("同步源窗口");
        assert!(errors.is_empty(), "源窗口创建失败：{errors:?}");
        wid
    }

    fn le32(packet: &[u8; 32], offset: usize) -> u32 {
        u32::from_le_bytes(
            packet[offset..offset + 4]
                .try_into()
                .expect("ClientMessage 字段必须为 4 字节"),
        )
    }

    fn pack_root(x: i32, y: i32) -> u32 {
        let x: i16 = x.try_into().expect("根坐标 x 必须可表示为 i16");
        let y: i16 = y.try_into().expect("根坐标 y 必须可表示为 i16");
        ((x as u16 as u32) << 16) | (y as u16 as u32)
    }

    fn send_client_message(
        conn: &mut Connection,
        target_wid: u32,
        message_type: u32,
        data: [u32; 5],
    ) {
        let event = client_message_event(target_wid, message_type, data);
        conn.send(&encode_send_event(target_wid, 0, &event))
            .expect("发送 XDND ClientMessage");
        conn.flush().expect("flush XDND ClientMessage");
    }

    fn remaining_ms(deadline: Instant, label: &str) -> u32 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "{label} 超时");
        remaining.as_millis().clamp(1, u32::MAX as u128) as u32
    }

    fn wait_for_client_message(
        conn: &mut Connection,
        expected_message_type: u32,
        timeout_ms: u64,
        label: &str,
    ) -> [u32; 5] {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let packet = conn
                .try_next_packet(remaining_ms(deadline, label))
                .expect("读取 X11 包")
                .expect("XDND 超时前应收到包");
            assert_ne!(packet[0], 0, "{label}: 收到 X11 错误包");
            if packet[0] & 0x7F == event_code::CLIENT_MESSAGE
                && le32(&packet, 8) == expected_message_type
            {
                return [
                    le32(&packet, 12),
                    le32(&packet, 16),
                    le32(&packet, 20),
                    le32(&packet, 24),
                    le32(&packet, 28),
                ];
            }
        }
    }

    fn wait_for_selection_request(conn: &mut Connection, timeout_ms: u64) -> (u32, u32, u32, u32) {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let packet = conn
                .try_next_packet(remaining_ms(deadline, "等待 SelectionRequest"))
                .expect("读取 X11 包")
                .expect("SelectionRequest 超时前应收到包");
            assert_ne!(packet[0], 0, "等待 SelectionRequest 时收到 X11 错误包");
            if packet[0] & 0x7F == event_code::SELECTION_REQUEST {
                return (
                    le32(&packet, 12),
                    le32(&packet, 16),
                    le32(&packet, 20),
                    le32(&packet, 24),
                );
            }
        }
    }

    fn send_selection_notify(
        conn: &mut Connection,
        requestor: u32,
        selection: u32,
        target: u32,
        property: u32,
    ) {
        let mut event = [0u8; 32];
        event[0] = event_code::SELECTION_NOTIFY;
        event[8..12].copy_from_slice(&requestor.to_le_bytes());
        event[12..16].copy_from_slice(&selection.to_le_bytes());
        event[16..20].copy_from_slice(&target.to_le_bytes());
        event[20..24].copy_from_slice(&property.to_le_bytes());
        conn.send(&encode_send_event(requestor, 0, &event))
            .expect("发送 SelectionNotify");
        conn.flush().expect("flush SelectionNotify");
    }

    struct XdndHarness {
        window: X11Window,
        source: Connection,
        source_wid: u32,
        popup_wid: u32,
        atoms: XdndAtoms,
        rect: Rect,
        owner_origin: (i16, i16),
    }

    fn setup_harness(display: &str) -> XdndHarness {
        let mut window = create_window(display);
        let _ = window.poll(50);
        let atoms = window.xdnd_atoms.expect("Xvfb 应能 intern XDND 原子");
        let mut source = Connection::connect(display).expect("连接拖放源");
        let source_wid = create_source_window(&mut source);
        source
            .send(&encode_set_selection_owner(source_wid, atoms.selection, 0))
            .expect("声明 XdndSelection owner");
        source.flush().expect("flush selection owner");
        assert_eq!(
            source
                .get_selection_owner(atoms.selection)
                .expect("查询 selection owner"),
            source_wid
        );

        let owner_origin = window.current_owner_origin().expect("查询主窗口原点");
        let rect = Rect::new(-24.0, 36.0, 120.0, 80.0);
        let popup = NativePopupSurface::open(
            display,
            "xdnd-popup".to_string(),
            rect,
            owner_origin,
            soft_for(120, 80),
            Some(atoms.aware),
        )
        .expect("创建 XDND 原生弹层");
        let popup_wid = popup.wid();

        let (format, aware_bytes) = source
            .get_property(popup_wid, atoms.aware, 4, 0, 1, false)
            .expect("读取弹层 XdndAware");
        assert_eq!(format, 32, "XdndAware 必须是 format=32");
        assert_eq!(
            aware_bytes,
            crate::xdnd::XDND_VERSION.to_le_bytes(),
            "XdndAware 类型过滤为 ATOM、值必须等于协议版本"
        );

        window.popup_surfaces.entries.push(PopupSurfaceEntry {
            #[cfg(feature = "a11y")]
            a11y: None,
            generation: 0,
            surface: popup,
            ime: None,
        });

        XdndHarness {
            window,
            source,
            source_wid,
            popup_wid,
            atoms,
            rect,
            owner_origin,
        }
    }

    fn enter_popup(h: &mut XdndHarness, time: u32) {
        send_client_message(
            &mut h.source,
            h.popup_wid,
            h.atoms.enter,
            [
                h.source_wid,
                crate::xdnd::XDND_VERSION << 24,
                h.atoms.uri_list,
                0,
                0,
            ],
        );
        let _ = h.window.poll(80);

        let root_x = h.owner_origin.0 as i32 + h.rect.x.round() as i32 + 15;
        let root_y = h.owner_origin.1 as i32 + h.rect.y.round() as i32 + 9;
        send_client_message(
            &mut h.source,
            h.popup_wid,
            h.atoms.position,
            [
                h.source_wid,
                0,
                pack_root(root_x, root_y),
                time,
                h.atoms.action_copy,
            ],
        );
        let _ = h.window.poll(80);

        let status =
            wait_for_client_message(&mut h.source, h.atoms.status, 2_000, "等待弹层 XdndStatus");
        assert_eq!(
            status[0], h.popup_wid,
            "XdndStatus 的目标字段必须是源最初发送 Enter 的弹层 XID"
        );
        assert_eq!(status[1] & 1, 1, "Position 应被接受");
        assert_eq!(status[4], h.atoms.action_copy, "接受时应回填 copy action");
    }

    fn begin_drop(h: &mut XdndHarness, time: u32) {
        send_client_message(
            &mut h.source,
            h.popup_wid,
            h.atoms.drop,
            [h.source_wid, 0, time, 0, 0],
        );
        let _ = h.window.poll(80);
    }

    fn poll_for_file_drop(window: &mut X11Window, timeout_ms: u64) -> RawEvent {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let remaining = remaining_ms(deadline, "等待 XDND FileDrop");
            let events = window.poll(remaining.min(50));
            if let Some(drop) = events
                .into_iter()
                .find(|event| matches!(event, RawEvent::FileDrop { .. }))
            {
                return drop;
            }
        }
    }

    #[test]
    fn xdnd_popup_target_drop_returns_popup_aware_and_owner_tree_coordinates() {
        let Some(display) = require_display("xdnd_popup_target_drop") else {
            return;
        };
        let _serial = XDND_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut h = setup_harness(&display);
        let time = 0x1234;
        enter_popup(&mut h, time);

        begin_drop(&mut h, time);
        let (requestor, selection, target, property) =
            wait_for_selection_request(&mut h.source, 2_000);
        assert_eq!(selection, h.atoms.selection);
        assert_eq!(target, h.atoms.uri_list);
        h.source
            .send(&encode_change_property(
                requestor,
                property,
                h.atoms.uri_list,
                8,
                PropMode::Replace,
                PAYLOAD,
            ))
            .expect("写入拖放 URI 属性");
        h.source.flush().expect("flush 拖放 URI 属性");
        send_selection_notify(&mut h.source, requestor, selection, target, property);

        let drop = poll_for_file_drop(&mut h.window, 2_000);
        match drop {
            RawEvent::FileDrop { paths, files, x, y } => {
                assert_eq!(paths, vec![PathBuf::from(EXPECTED_PATH)]);
                assert!(files.is_empty());
                assert_eq!(
                    (x, y),
                    (h.rect.x + 15.0, h.rect.y + 9.0),
                    "弹层目标必须保留主树坐标中的负/越界值"
                );
            }
            other => panic!("应产生 FileDrop，实际：{other:?}"),
        }

        let finished = wait_for_client_message(
            &mut h.source,
            h.atoms.finished,
            2_000,
            "等待弹层 XdndFinished",
        );
        assert_eq!(
            finished[0], h.popup_wid,
            "XdndFinished 的目标字段必须保持弹层 XID"
        );
        assert_eq!(finished[1] & 1, 1, "成功拖放应回 success");
        assert_eq!(finished[2], h.atoms.action_copy);
    }

    #[test]
    fn destroying_popup_during_pending_drop_fails_closed_with_popup_target() {
        let Some(display) = require_display("xdnd_popup_destroy_cancels_pending_drop") else {
            return;
        };
        let _serial = XDND_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut h = setup_harness(&display);
        let time = 0x2234;
        enter_popup(&mut h, time);
        begin_drop(&mut h, time);
        let _ = wait_for_selection_request(&mut h.source, 2_000);

        let mut probe = Connection::connect(&display).expect("连接弹层销毁端");
        probe
            .send(&encode_destroy_window(h.popup_wid))
            .expect("销毁弹层窗口");
        probe.flush().expect("flush DestroyWindow");
        let errors = probe.sync().expect("同步弹层销毁");
        assert!(errors.is_empty(), "DestroyWindow 失败：{errors:?}");

        let events = h.window.poll(120);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, RawEvent::FileDrop { .. })),
            "弹层销毁后的 pending drop 不得产生 FileDrop"
        );
        assert!(
            h.window.popup_surfaces.is_empty(),
            "外部 DestroyNotify 后表面身份必须注销"
        );

        let finished = wait_for_client_message(
            &mut h.source,
            h.atoms.finished,
            2_000,
            "等待销毁取消的 XdndFinished",
        );
        assert_eq!(finished[0], h.popup_wid, "取消回执仍必须携带原弹层目标 XID");
        assert_eq!(finished[1] & 1, 0, "取消必须回 success=false");
        assert_eq!(finished[2], 0, "失败回执的 action 必须为 None");
    }
}
