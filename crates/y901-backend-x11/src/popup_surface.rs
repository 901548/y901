//! X11 原生弹层表面。
//!
//! Win32 的对应实现位于 `y901-backend-win32/src/popup_surface.rs`；这里只解决
//! **窗口宿主**问题，控件、焦点、命中与语义仍然只有主窗口 `UiTree` 这一份。
//!
//! 首版故意保持克制：
//! - 只服务 `UiTree::native_popup_stack().layers.last()` 的**一个**最上层非模态浮层；
//! - 使用独立的 `override-redirect` 顶层窗口，不参与窗口管理器；
//! - 使用独立连接与软光栅器，避免与主窗口的 MIT-SHM / GPU 生命周期纠缠；
//! - 鼠标坐标换算回主窗口客户区后，走与主窗口相同的事件队列。
//!
//! `GrabPointer` 让窗口内外鼠标事件回灌主树。键盘焦点与 grab 由
//! `NativePopupStack.focus_owner` 按需启用：只有树把焦点交给该弹层时才
//! `SetInputFocus` + `GrabKeyboard`，否则保持主窗口焦点。按键仍交回主窗口，
//! 复用同一张 keymap、IME 过滤与重复键判定。启用 `a11y` feature 时，每个
//! 原生表面还会拥有独立的 AT-SPI 根（见 `crate::a11y`）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use y901_render::soft::SoftBackend;
use y901_runtime::RawEvent;
use y901_ui::theme::Theme;
use y901_ui::{MouseButton, Rect, RenderCtx, UiTree};

use crate::conn::{Connection, PointerGrabStatus};
use crate::encode::{
    encode_change_property, encode_configure_window, encode_create_gc, encode_create_window,
    encode_destroy_window, encode_free_gc, encode_map_window, ConfigureMask, CreateWindowArgs,
    GcMask, PropMode, StackMode, ValueMask, WindowClass,
};
use crate::keys::modifiers_from_state;

/// `CreateWindow` 的属性。
///
/// `EventMask`：
/// - `ButtonPressMask` (1 << 2)
/// - `ButtonReleaseMask` (1 << 3)
/// - `PointerMotionMask` (1 << 6)
/// - `ExposureMask` (1 << 15)
/// - `StructureNotifyMask` (1 << 17)
/// - `FocusChangeMask` (1 << 21)
///
/// 键盘抓取后按键会送到弹层，因此需要 `KeyPressMask` / `KeyReleaseMask`；
/// `FocusChangeMask` 只用于报告弹层自身的 FocusOut，最终是否外部失焦仍由
/// 主连接 `GetInputFocus` 校验，不能用弹层焦点事件反推树内 owner。
const FOCUS_CHANGE_MASK: u32 = 1 << 21;

const POPUP_VALUES: &[(ValueMask, u32)] = &[
    (ValueMask::BackPixel, 0x0000_0000),
    (ValueMask::OverrideRedirect, 1),
    (ValueMask::EventMask, 0x0002_804F | FOCUS_CHANGE_MASK),
];

const GC_VALUES: &[(GcMask, u32)] = &[
    (GcMask::Function, 3), // GXcopy
    (GcMask::PlaneMask, 0xFFFF_FFFF),
    (GcMask::GraphicsExposures, 0),
];

/// 抓取冲突后的首次重试间隔。
const GRAB_RETRY_MIN_MS: u64 = 100;
/// 抓取重试的最大退避间隔。
const GRAB_RETRY_MAX_MS: u64 = 2_000;

/// 进程内唯一的原生表面 token。
///
/// XID/HWND 在资源释放后可能被服务器或系统复用；长期身份与清理条件必须同时
/// 校验句柄和 token，不能只凭裸 XID 删除登记。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NativePopupSurfaceToken(u64);

impl NativePopupSurfaceToken {
    pub(crate) fn next() -> Self {
        static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed))
    }

    /// 测试/诊断使用的原始 token 值。
    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

/// 一个具体原生表面的稳定身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativePopupSurfaceIdentity {
    pub(crate) wid: u32,
    pub(crate) token: NativePopupSurfaceToken,
}

/// 弹层连接本轮轮询结果。
pub(crate) struct PopupPoll {
    /// 在观察到 DestroyNotify 之前已经解出的输入事件。
    pub(crate) inputs: Vec<PopupInput>,
    /// 被 owner 切换序列栅栏丢弃的旧指针事件数（诊断 / 真 X server 测试用）。
    pub(crate) stale_dropped: usize,
    /// 外部销毁事件携带的、经过 XID 校验的表面身份。
    pub(crate) destroyed: Option<NativePopupSurfaceIdentity>,
    /// 外部取消映射事件携带的、经过 XID 校验的表面身份。
    pub(crate) unmapped: Option<NativePopupSurfaceIdentity>,
    /// 弹层自身观察到 FocusOut。调用方必须用主连接 `GetInputFocus`
    /// 区分主窗口/本弹层内部转移与真正的外部失焦。
    pub(crate) focus_out: bool,
    /// 本轮事件处理前本表面是否仍承担键盘焦点/登记。
    ///
    /// 外部 DestroyNotify 会清空表面自己的焦点状态；调用方仍需要据此判断
    /// 被销毁的是否是焦点 owner，以便整栈回退时显式恢复主窗口焦点。
    pub(crate) keyboard_active_before: bool,
    /// 本连接收到的 `ClientMessage`，交由 owner 的 XDND 路由器判断并回复。
    ///
    /// 弹层窗口在独立 X 连接上，源端把 `XdndEnter`/`Position`/`Drop` 发到
    /// 弹层 XID 时只能从这里回到主连接统一处理，避免复制协议状态机。
    pub(crate) client_messages: Vec<crate::X11Event>,
}

/// 弹层连接不可继续使用。
pub(crate) struct PopupPollError {
    pub(crate) identity: NativePopupSurfaceIdentity,
    pub(crate) error: String,
}

fn dimension(value: f32) -> u16 {
    if value.is_nan() {
        return 1;
    }
    value.round().clamp(1.0, u16::MAX as f32) as u16
}

fn clamp_i16(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// 真实输入优先用事件根坐标换回主窗口客户区；SendEvent 合成事件没有可信
/// 根坐标，保留旧的本地坐标路径供测试/工具注入。
fn popup_owner_coords(
    owner_origin: Option<(i16, i16)>,
    fallback_rect: Rect,
    event_x: i16,
    event_y: i16,
    root_x: i16,
    root_y: i16,
    synthetic: bool,
) -> Option<(f32, f32)> {
    if synthetic {
        Some((
            fallback_rect.x + event_x as f32,
            fallback_rect.y + event_y as f32,
        ))
    } else {
        // 真实事件只有服务器根坐标可信。主窗口原点查询失败时必须丢弃事件，
        // 不能退回 (0,0) 把坐标投到错误控件。
        owner_origin.map(|origin| {
            (
                (root_x as i32 - origin.0 as i32) as f32,
                (root_y as i32 - origin.1 as i32) as f32,
            )
        })
    }
}

/// 把一个 `X11Event` 的按键号翻译成框架鼠标键。
fn mouse_button(button: u8) -> Option<MouseButton> {
    match button {
        1 => Some(MouseButton::Left),
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Right),
        _ => None,
    }
}

/// 弹层连接产出的输入：指针事件已经换算成主窗口坐标，按键保留原始
/// keycode/state，交由主窗口统一做 keymap、IME 与 repeat 处理。
pub(crate) enum PopupInput {
    Raw(RawEvent),
    Key {
        pressed: bool,
        keycode: u8,
        state: u16,
    },
}

/// 单个抓取通道的退避状态。
struct GrabBackoff {
    grabbed: bool,
    /// 取得抓取时的表面身份。释放前必须与当前表面身份完全一致。
    registration: Option<NativePopupSurfaceIdentity>,
    retry_at: Option<Instant>,
    delay: Duration,
    failures: u32,
}

impl GrabBackoff {
    fn new() -> Self {
        Self {
            grabbed: false,
            registration: None,
            retry_at: None,
            delay: Duration::from_millis(GRAB_RETRY_MIN_MS),
            failures: 0,
        }
    }

    fn due(&self) -> bool {
        !self.grabbed
            && self
                .retry_at
                .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// 返回是否是从失败状态恢复。
    fn succeeded(&mut self, identity: NativePopupSurfaceIdentity) -> bool {
        let recovered = self.failures > 0;
        self.grabbed = true;
        self.registration = Some(identity);
        self.retry_at = None;
        self.delay = Duration::from_millis(GRAB_RETRY_MIN_MS);
        self.failures = 0;
        recovered
    }

    fn failed(&mut self, kind: &str, reason: &str) {
        self.grabbed = false;
        self.registration = None;
        self.failures = self.failures.saturating_add(1);
        let delay = self.delay;
        // 冲突可能长期存在；只记录第一次和每 8 次，避免每 2s 刷屏。
        if self.failures == 1 || self.failures.is_multiple_of(8) {
            eprintln!(
                "[y901] X11 原生弹层未取得{kind}抓取（{reason}），{}ms 后重试",
                delay.as_millis()
            );
        }
        self.retry_at = Some(Instant::now() + delay);
        self.delay = delay
            .saturating_mul(2)
            .min(Duration::from_millis(GRAB_RETRY_MAX_MS));
    }

    /// 停止重试并清空退避状态。
    fn reset(&mut self) {
        self.grabbed = false;
        self.registration = None;
        self.retry_at = None;
        self.delay = Duration::from_millis(GRAB_RETRY_MIN_MS);
        self.failures = 0;
    }

    /// 只在 Ungrab 成功后清除本地抓取登记；失败时保留身份供下一帧/Drop 重试。
    fn finish_ungrab(&mut self, result: Result<(), String>) -> Result<(), String> {
        match result {
            Ok(()) => {
                self.reset();
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn registered_for(&self, identity: NativePopupSurfaceIdentity) -> bool {
        self.grabbed && self.registration == Some(identity)
    }
}

/// 原生弹层窗口。
pub(crate) struct NativePopupSurface {
    conn: Connection,
    identity: NativePopupSurfaceIdentity,
    wid: u32,
    gc: u32,
    depth: u8,
    soft: SoftBackend,
    id: String,
    /// 主窗口客户区坐标（不是根窗口坐标）。
    rect: Rect,
    /// 弹层窗口在根窗口中的左上角。
    pos: (i16, i16),
    /// 收到 Expose 或尺寸变化后，下一帧需要重画。
    needs_repaint: bool,
    /// 指针抓取。抓取失败不阻止弹层显示，只退化为普通窗口事件。
    pointer: GrabBackoff,
    /// 当前 `NativePopupStack.pointer_owner` 是否指向本表面。
    pointer_wanted: bool,
    /// owner 离开本表面时建立的序列栅栏；更早的已排队指针事件必须丢弃。
    pointer_source_floor: Option<u16>,
    /// 键盘抓取。失败时按键留在主窗口，弹层仍可显示。
    keyboard: GrabBackoff,
    /// 当前 `UiTree` 是否希望本弹层拥有键盘焦点。
    keyboard_wanted: bool,
    /// 失去键盘焦点时恢复到的 owner 窗口。
    keyboard_owner_wid: u32,
    /// 当前 input focus 登记；只有 token 与本表面一致时才允许释放。
    keyboard_focus_registration: Option<NativePopupSurfaceIdentity>,
    /// 已收到外部 DestroyNotify；此后 Drop 不得再对该 XID 发任何请求。
    invalidated: bool,
    /// 已消费过外部 UnmapNotify；同一表面只产生一次生命周期事件。
    unmapped_reported: bool,
    /// 实际发出的 `SetInputFocus` 次数（诊断/测试用）。
    keyboard_focus_requests: u64,
    /// 实际发出的 `GrabKeyboard` 次数（诊断/测试用）。
    keyboard_grab_attempts: u64,
    /// 事件轮询返回的 X 错误计数，用于首条/周期日志去重。
    poll_error_count: u64,
    /// 下一次允许打印轮询错误的时间；避免坏窗口在高频帧里刷屏。
    next_poll_log_at: Option<Instant>,
}

impl NativePopupSurface {
    /// 创建并映射一个 override-redirect 弹层窗口。
    ///
    /// `owner_origin` 是主窗口客户区左上角在根窗口中的坐标；`soft` 必须已经
    /// 按 `rect.w/rect.h` 建好（调用方用同一个字体/DPI 配方创建）。
    pub(crate) fn open(
        display: &str,
        id: String,
        rect: Rect,
        owner_origin: (i16, i16),
        soft: SoftBackend,
        xdnd_aware_atom: Option<u32>,
    ) -> Result<Self, String> {
        let mut conn = Connection::connect(display)?;
        let info = conn.info().clone();
        let wid = info.resource_id_base | 0x01;
        let gc = info.resource_id_base | 0x02;
        let w = dimension(rect.w);
        let h = dimension(rect.h);
        let pos = (
            clamp_i16(owner_origin.0 as i32 + rect.x.round() as i32),
            clamp_i16(owner_origin.1 as i32 + rect.y.round() as i32),
        );

        let created = (|| -> Result<(), String> {
            conn.send(&encode_create_window(&CreateWindowArgs {
                wid,
                parent: info.root,
                x: pos.0,
                y: pos.1,
                width: w,
                height: h,
                border_width: 0,
                class: WindowClass::InputOutput,
                visual: info.root_visual,
                values: POPUP_VALUES,
            }))?;
            conn.send(&encode_create_gc(gc, wid, GC_VALUES))?;
            if let Some(aware) = xdnd_aware_atom {
                // 必须在 MapWindow 前声明：拖放源在指针进入时读取属性，
                // 映射后再写会让第一次拖放落空。
                conn.send(&encode_change_property(
                    wid,
                    aware,
                    4, // ATOM
                    32,
                    PropMode::Replace,
                    &crate::xdnd::XDND_VERSION.to_le_bytes(),
                ))?;
            }
            conn.send(&encode_map_window(wid))?;
            conn.flush()?;
            let errors = conn.sync()?;
            if !errors.is_empty() {
                return Err(format!("X11 原生弹层建窗失败：{errors:?}"));
            }
            Ok(())
        })();
        created?;

        let identity = NativePopupSurfaceIdentity {
            wid,
            token: NativePopupSurfaceToken::next(),
        };
        let surface = Self {
            conn,
            identity,
            wid,
            gc,
            depth: info.root_depth,
            soft,
            id,
            rect,
            pos,
            needs_repaint: true,
            pointer: GrabBackoff::new(),
            pointer_wanted: false,
            pointer_source_floor: None,
            keyboard: GrabBackoff::new(),
            keyboard_wanted: false,
            keyboard_owner_wid: 0,
            keyboard_focus_registration: None,
            invalidated: false,
            unmapped_reported: false,
            keyboard_focus_requests: 0,
            keyboard_grab_attempts: 0,
            poll_error_count: 0,
            next_poll_log_at: None,
        };
        Ok(surface)
    }

    /// 尝试取得指针抓取；失败时只安排退避重试，不销毁表面。
    fn try_grab_pointer(&mut self) {
        if !self.pointer_wanted {
            return;
        }
        let identity = self.identity;
        match self.conn.grab_pointer(self.wid) {
            Ok(PointerGrabStatus::Success) => {
                if self.pointer.succeeded(identity) {
                    eprintln!("[y901] X11 原生弹层在抓取冲突解除后重新取得指针");
                }
            }
            Ok(status) => self.pointer.failed("指针", &format!("{status:?}")),
            Err(error) => self.pointer.failed("指针", &error),
        }
    }

    /// 尝试取得键盘抓取；失败时只安排退避重试，按键继续由主窗口处理。
    fn try_grab_keyboard(&mut self) {
        if !self.keyboard_wanted {
            return;
        }
        let identity = self.identity;
        self.keyboard_grab_attempts = self.keyboard_grab_attempts.saturating_add(1);
        match self.conn.grab_keyboard(self.wid) {
            Ok(PointerGrabStatus::Success) => {
                if self.keyboard.succeeded(identity) {
                    eprintln!("[y901] X11 原生弹层在抓取冲突解除后重新取得键盘");
                }
            }
            Ok(status) => self.keyboard.failed("键盘", &format!("{status:?}")),
            Err(error) => self.keyboard.failed("键盘", &error),
        }
    }

    /// 幂等同步弹层键盘焦点。
    ///
    /// `focused=true` 时把 X input focus 交给本弹层并尝试 `GrabKeyboard`；
    /// `focused=false` 时只有当前焦点仍在本弹层才还给 `owner_wid`，随后解抓取。
    /// 抓取冲突只进入既有退避，不影响表面显示。
    pub(crate) fn set_keyboard_focused(
        &mut self,
        focused: bool,
        owner_wid: u32,
    ) -> Result<(), String> {
        if self.invalidated {
            return Err("X11 原生弹层已失效，拒绝更新键盘焦点".to_string());
        }
        let identity = self.identity;
        if focused {
            let unchanged = self.keyboard_wanted
                && self.keyboard_owner_wid == owner_wid
                && self.keyboard_focus_registration == Some(identity);
            if unchanged {
                return Ok(());
            }
            self.keyboard_wanted = true;
            self.keyboard_owner_wid = owner_wid;
            self.conn.set_input_focus(self.wid)?;
            self.keyboard_focus_requests = self.keyboard_focus_requests.saturating_add(1);
            self.keyboard_focus_registration = Some(identity);
            self.try_grab_keyboard();
            return Ok(());
        }

        let unchanged = !self.keyboard_wanted
            && self.keyboard_owner_wid == owner_wid
            && !self.keyboard.grabbed
            && self.keyboard_focus_registration.is_none();
        if unchanged {
            return Ok(());
        }

        self.keyboard_wanted = false;
        self.keyboard_owner_wid = owner_wid;
        let focus_registered = self.keyboard_focus_registration == Some(identity);
        let keyboard_registered = self.keyboard.registered_for(identity);
        let mut first_error = None;
        let mut focus_restore_pending = false;
        if focus_registered || keyboard_registered {
            match self.conn.get_input_focus() {
                Ok(state) if state.focus == self.wid => {
                    if let Err(error) = self.conn.set_input_focus(owner_wid) {
                        first_error = Some(error);
                        focus_restore_pending = true;
                    } else {
                        self.keyboard_focus_requests =
                            self.keyboard_focus_requests.saturating_add(1);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    first_error = Some(format!("查询弹层键盘焦点失败：{error}"));
                    focus_restore_pending = focus_registered;
                }
            }
        }
        self.keyboard_focus_registration = focus_restore_pending.then_some(identity);
        if keyboard_registered {
            if let Err(error) = self.keyboard.finish_ungrab(self.conn.ungrab_keyboard()) {
                first_error.get_or_insert_with(|| format!("释放弹层键盘抓取失败：{error}"));
            }
        } else {
            self.keyboard.reset();
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn identity(&self) -> NativePopupSurfaceIdentity {
        self.identity
    }

    pub(crate) fn is_invalidated(&self) -> bool {
        self.invalidated
    }

    pub(crate) fn wid(&self) -> u32 {
        self.wid
    }

    /// 幂等同步本表面是否应持有指针抓取。
    ///
    /// 只有 `NativePopupStack.pointer_owner` 命中的表面才允许抓取。释放时
    /// 必须同时校验当前表面 token；外部 DestroyNotify 后不得再对旧 XID 发请求。
    pub(crate) fn set_pointer_wanted(&mut self, wanted: bool) -> Result<(), String> {
        if self.invalidated {
            self.pointer_wanted = false;
            return Ok(());
        }
        if wanted {
            if self.pointer_wanted {
                return Ok(());
            }
            self.pointer_wanted = true;
            self.try_grab_pointer();
            return Ok(());
        }

        let was_wanted = self.pointer_wanted;
        self.pointer_wanted = false;
        let identity = self.identity;
        if !was_wanted && !self.pointer.registered_for(identity) {
            return Ok(());
        }
        let registered = self.pointer.registered_for(identity);
        if registered {
            // 先发 Ungrab 再 Sync；只有同步屏障确认服务端没有错误后，才清掉
            // 本地 grabbed 登记。失败时保留 grabbed，下一次同函数重试。
            let result = self.ungrab_pointer_checked();
            self.pointer.finish_ungrab(result)?;
        } else {
            self.pointer.reset();
        }
        Ok(())
    }

    /// `UngrabPointer` 的同步完成语义。
    ///
    /// X11 的抓取释放请求没有响应；仅 flush 不能证明旧 owner 已释放。这里
    /// 紧接一次同步屏障并检查错误包，供新 owner 在成功后才尝试 GrabPointer。
    fn ungrab_pointer_checked(&mut self) -> Result<(), String> {
        let ungrab = self.conn.ungrab_pointer();
        let sync = match &ungrab {
            Ok(()) => self.conn.sync(),
            Err(_) => Err("UngrabPointer 请求发送失败，跳过同步屏障".to_string()),
        };
        self.pointer_source_floor = Some(self.conn.sequence());
        match (ungrab, sync) {
            (Ok(()), Ok(errors)) if errors.is_empty() => Ok(()),
            (Ok(()), Ok(errors)) => {
                self.note_poll_errors(&errors);
                Err(format!("X11 原生弹层 UngrabPointer 同步报错：{errors:?}"))
            }
            (Ok(()), Err(error)) => Err(format!("X11 原生弹层 UngrabPointer 同步失败：{error}")),
            (Err(error), _) => Err(format!("X11 原生弹层 UngrabPointer 失败：{error}")),
        }
    }

    /// 把本窗口显式放到 `sibling` 之上；`None` 表示抬到父窗口栈顶。
    ///
    /// 这是跨连接窗口也能使用的 X11 sibling restack。调用方只在快照层序
    /// 变化时调用，几何更新绝不能隐式改变 z-order。
    pub(crate) fn stack_above(&mut self, sibling: Option<u32>) -> Result<(), String> {
        if self.invalidated {
            return Err("X11 原生弹层已失效，拒绝调整 z-order".to_string());
        }
        let mut values = Vec::with_capacity(2);
        if let Some(sibling) = sibling {
            values.push((ConfigureMask::Sibling, sibling));
        }
        values.push((ConfigureMask::StackMode, StackMode::Above.as_u32()));
        self.conn
            .send(&encode_configure_window(self.wid, &values))?;
        self.conn.flush()?;
        let errors = self.conn.sync()?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("X11 原生弹层 restack 报错：{errors:?}"))
        }
    }

    /// 外部 DestroyNotify 收口：标记失效并清空所有本地登记。
    ///
    /// 返回 `false` 表示事件中的 XID 不属于本表面，调用方不得据此清理其它表面。
    fn mark_external_destroy(&mut self, event: u32, window: u32) -> bool {
        if event != self.wid || window != self.wid {
            return false;
        }
        self.invalidated = true;
        self.keyboard.reset();
        self.pointer.reset();
        self.pointer_wanted = false;
        self.keyboard_focus_registration = None;
        self.keyboard_wanted = false;
        true
    }

    /// 外部 UnmapNotify 收口：窗口在被取消映射时会由服务器释放 active grab。
    ///
    /// 同一个表面只报告一次，并立即清空本地 eager 状态。后端选择整栈回退，
    /// 因此这里不尝试偷偷重新 Map；可见性恢复由主窗口 Overlay 接管。
    fn mark_external_unmap(&mut self, event: u32, window: u32) -> bool {
        if event != self.wid || window != self.wid || self.unmapped_reported {
            return false;
        }
        self.unmapped_reported = true;
        self.pointer_wanted = false;
        self.pointer.reset();
        self.keyboard_wanted = false;
        self.keyboard.reset();
        self.keyboard_focus_registration = None;
        true
    }

    pub(crate) fn rect(&self) -> Rect {
        self.rect
    }

    /// 当前弹层窗口在根窗口中的屏幕矩形。
    ///
    /// AT-SPI 的根窗口 bounds 用这个矩形；它必须使用窗口实际位置与
    /// 光栅器尺寸，而不是主窗口客户区中的逻辑浮层矩形。
    #[cfg(feature = "a11y")]
    pub(crate) fn screen_rect(&self) -> Rect {
        surface_screen_rect(self.pos, self.rect)
    }

    /// 当前弹层软后端的字体度量（诊断/测试用）：
    /// `(cell_w, cell_h, text_size_px, dpi_scale)`。
    pub(crate) fn font_metrics_for_test(&self) -> (f32, f32, f32, f32) {
        let cell = self.soft.cell_size();
        (
            cell.w,
            cell.h,
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
        )
    }

    pub(crate) fn needs_repaint(&self) -> bool {
        self.needs_repaint
    }

    pub(crate) fn pointer_grabbed(&self) -> bool {
        self.pointer.grabbed
    }

    /// 在 owner 切换离开本表面时推进序列栅栏。
    ///
    /// `sync` 会把已排队事件搬进连接的 pending 队列，但不会丢掉；之后
    /// `poll` 按事件序列过滤，确保旧 owner 的 Motion/Release 不能串入新
    /// 手势。同步失败仍设置栅栏，宁可丢一帧指针事件也不串手势。
    pub(crate) fn fence_pointer_source_events(&mut self) -> Result<(), String> {
        if self.invalidated {
            return Ok(());
        }
        let errors = self.conn.sync()?;
        self.pointer_source_floor = Some(self.conn.sequence());
        if errors.is_empty() {
            Ok(())
        } else {
            self.note_poll_errors(&errors);
            Err(format!("X11 原生弹层 owner 切换同步报错：{errors:?}"))
        }
    }

    fn pointer_event_is_fresh(&self, sequence: u16, synthetic: bool) -> bool {
        // SendEvent 是测试/工具注入，不携带可信服务器序列；生产真实输入走
        // 非 synthetic 路径，必须过栅栏。
        synthetic
            || self
                .pointer_source_floor
                .is_none_or(|floor| crate::decode::sequence_at_or_after(sequence, floor))
    }

    fn note_poll_errors(&mut self, errors: &[crate::conn::X11Error]) {
        if errors.is_empty() {
            return;
        }
        self.poll_error_count = self.poll_error_count.saturating_add(errors.len() as u64);
        let now = Instant::now();
        if self
            .next_poll_log_at
            .is_none_or(|next_log_at| now >= next_log_at)
        {
            self.next_poll_log_at = Some(now + Duration::from_secs(1));
            eprintln!(
                "[y901] X11 原生弹层轮询收到 {} 个错误（累计 {}）：{:?}",
                errors.len(),
                self.poll_error_count,
                errors
            );
        }
    }

    /// 当前树是否要求本弹层持有指针抓取（诊断/测试用）。
    pub(crate) fn pointer_wanted_for_test(&self) -> bool {
        self.pointer_wanted
    }

    pub(crate) fn keyboard_grabbed(&self) -> bool {
        self.keyboard.grabbed
    }

    /// 当前树是否要求本弹层拥有键盘焦点（诊断/测试用）。
    pub(crate) fn keyboard_wanted_for_test(&self) -> bool {
        self.keyboard_wanted
    }

    /// 本表面是否已经成功登记 X input focus。
    ///
    /// AT-SPI 的 window focused 不能只看树里的 `focus_owner`：如果
    /// `SetInputFocus` 失败，表面仍可能显示，但读屏器与 IME 都不应把它
    /// 当作实际焦点窗口。
    pub(crate) fn keyboard_focus_registered(&self) -> bool {
        self.keyboard_wanted && self.keyboard_focus_registration == Some(self.identity)
    }

    /// 销毁前是否还有键盘焦点/抓取需要清理。
    pub(crate) fn keyboard_cleanup_needed(&self) -> bool {
        self.keyboard_wanted
            || self.keyboard_focus_registration.is_some()
            || self.keyboard.registered_for(self.identity)
    }

    /// 实际发出的 `SetInputFocus` 次数（诊断/测试用）。
    pub(crate) fn keyboard_focus_requests_for_test(&self) -> u64 {
        self.keyboard_focus_requests
    }

    /// 实际发出的 `GrabKeyboard` 次数（诊断/测试用）。
    pub(crate) fn keyboard_grab_attempts_for_test(&self) -> u64 {
        self.keyboard_grab_attempts
    }

    /// 主题切换后只影响本表面后续绘制。
    pub(crate) fn set_theme(&mut self, theme: Theme) -> Result<(), String> {
        self.soft.set_theme(theme)?;
        self.needs_repaint = true;
        Ok(())
    }

    /// 跟随主窗口中的浮层矩形移动/调整尺寸。
    pub(crate) fn set_rect(&mut self, owner_origin: (i16, i16), rect: Rect) -> Result<(), String> {
        let w = dimension(rect.w);
        let h = dimension(rect.h);
        let pos = (
            clamp_i16(owner_origin.0 as i32 + rect.x.round() as i32),
            clamp_i16(owner_origin.1 as i32 + rect.y.round() as i32),
        );
        let size_changed = (w, h) != (self.soft.width() as u16, self.soft.height() as u16);
        if !size_changed && pos == self.pos && rect == self.rect {
            return Ok(());
        }

        if size_changed && !self.soft.resize(w as u32, h as u32) {
            return Err(format!("原生弹层软缓冲无法调整到 {w}x{h}"));
        }
        let mut values = Vec::with_capacity(4);
        if pos != self.pos {
            values.push((ConfigureMask::X, pos.0 as u32));
            values.push((ConfigureMask::Y, pos.1 as u32));
        }
        if size_changed {
            values.push((ConfigureMask::Width, w as u32));
            values.push((ConfigureMask::Height, h as u32));
        }
        if !values.is_empty() {
            self.conn
                .send(&encode_configure_window(self.wid, &values))?;
            self.conn.flush()?;
        }
        self.pos = pos;
        self.rect = rect;
        self.needs_repaint = true;
        Ok(())
    }

    /// 把弹层内部渲染到独立表面并上屏，随后恢复主窗口度量布局。
    pub(crate) fn render(
        &mut self,
        tree: &mut UiTree,
        layout_metrics: &dyn y901_ui::TextMetrics,
    ) -> Result<(), String> {
        let (w, h) = (self.soft.width(), self.soft.height());
        self.soft.begin_frame();
        self.soft.clear();
        if !tree.render_native_popup_with_metrics(&self.id, &mut self.soft, layout_metrics) {
            return Err(format!("原生弹层不可渲染：{}", self.id));
        }
        self.conn.put_image_bgra(
            self.wid,
            self.gc,
            w as u16,
            h as u16,
            self.soft.pixels(),
            self.depth,
        )?;
        self.conn.flush()?;
        self.needs_repaint = false;
        Ok(())
    }

    /// 非阻塞读取弹层窗口事件并换算回主窗口客户区坐标。
    pub(crate) fn poll(
        &mut self,
        owner_origin: Option<(i16, i16)>,
    ) -> Result<PopupPoll, PopupPollError> {
        let identity = self.identity;
        let keyboard_active_before = self.keyboard_cleanup_needed();
        if self.invalidated {
            return Ok(PopupPoll {
                inputs: Vec::new(),
                stale_dropped: 0,
                destroyed: Some(identity),
                unmapped: None,
                focus_out: false,
                keyboard_active_before,
                client_messages: Vec::new(),
            });
        }
        if self.pointer_wanted && self.pointer.due() {
            self.try_grab_pointer();
        }
        if self.keyboard_wanted && self.keyboard.due() {
            self.try_grab_keyboard();
        }
        let (events, errors) = self
            .conn
            .poll_events(0)
            .map_err(|error| PopupPollError { identity, error })?;
        self.note_poll_errors(&errors);
        let mut out = Vec::new();
        let mut stale_dropped = 0usize;
        let mut focus_out = false;
        let mut unmapped_identity = None;
        let mut client_messages = Vec::new();
        for event in events {
            match event {
                crate::X11Event::Expose { .. } => self.needs_repaint = true,
                crate::X11Event::Motion {
                    event_x,
                    event_y,
                    root_x,
                    root_y,
                    sequence,
                    synthetic,
                    ..
                } => {
                    if !self.pointer_event_is_fresh(sequence, synthetic) {
                        stale_dropped = stale_dropped.saturating_add(1);
                        continue;
                    }
                    let Some((x, y)) = popup_owner_coords(
                        owner_origin,
                        self.rect,
                        event_x,
                        event_y,
                        root_x,
                        root_y,
                        synthetic,
                    ) else {
                        // 主窗口根坐标查询失败：真实指针事件 fail-closed。
                        continue;
                    };
                    out.push(PopupInput::Raw(RawEvent::MouseMove { x, y }));
                }
                crate::X11Event::Button {
                    pressed,
                    button,
                    event_x,
                    event_y,
                    root_x,
                    root_y,
                    sequence,
                    synthetic,
                    state,
                    ..
                } => {
                    if !self.pointer_event_is_fresh(sequence, synthetic) {
                        stale_dropped = stale_dropped.saturating_add(1);
                        continue;
                    }
                    let Some((x, y)) = popup_owner_coords(
                        owner_origin,
                        self.rect,
                        event_x,
                        event_y,
                        root_x,
                        root_y,
                        synthetic,
                    ) else {
                        continue;
                    };
                    if pressed && (button == 4 || button == 5) {
                        out.push(PopupInput::Raw(RawEvent::Wheel {
                            x,
                            y,
                            delta: if button == 4 { 120.0 } else { -120.0 },
                            mods: modifiers_from_state(state),
                        }));
                    } else if let Some(button) = mouse_button(button) {
                        out.push(PopupInput::Raw(if pressed {
                            RawEvent::MouseDown {
                                x,
                                y,
                                button,
                                mods: modifiers_from_state(state),
                            }
                        } else {
                            RawEvent::MouseUp {
                                x,
                                y,
                                button,
                                mods: modifiers_from_state(state),
                            }
                        }));
                    }
                }
                crate::X11Event::Key {
                    pressed,
                    keycode,
                    state,
                    ..
                } => out.push(PopupInput::Key {
                    pressed,
                    keycode,
                    state,
                }),
                crate::X11Event::ConfigureNotify { .. } => {}
                crate::X11Event::Focus { focused: false, .. } => focus_out = true,
                crate::X11Event::Focus { focused: true, .. } => {}
                crate::X11Event::Destroy { event, window } => {
                    if self.mark_external_destroy(event, window) {
                        return Ok(PopupPoll {
                            inputs: out,
                            stale_dropped,
                            destroyed: Some(identity),
                            unmapped: None,
                            focus_out: false,
                            keyboard_active_before,
                            client_messages,
                        });
                    }
                }
                crate::X11Event::Unmapped { event, window } => {
                    if self.mark_external_unmap(event, window) {
                        // DestroyWindow 同时产生 UnmapNotify 和 DestroyNotify，
                        // 而 Unmap 通常先到。这里先记录、继续扫同一批事件；
                        // 若后面有 Destroy，则以销毁重建路径优先。
                        unmapped_identity = Some(identity);
                    }
                }
                crate::X11Event::ClientMessage {
                    window,
                    message_type,
                    format,
                    data,
                } => client_messages.push(crate::X11Event::ClientMessage {
                    window,
                    message_type,
                    format,
                    data,
                }),
                _ => {}
            }
        }
        Ok(PopupPoll {
            inputs: out,
            stale_dropped,
            destroyed: None,
            unmapped: unmapped_identity,
            focus_out,
            keyboard_active_before,
            client_messages,
        })
    }
}

/// Compose the root-window position with the surface size.
///
/// Keeping this independent from the window object makes the AT-SPI bounds
/// calculation testable without a live X server.
#[cfg(feature = "a11y")]
pub(crate) fn surface_screen_rect(pos: (i16, i16), rect: Rect) -> Rect {
    Rect::new(
        pos.0 as f32,
        pos.1 as f32,
        dimension(rect.w) as f32,
        dimension(rect.h) as f32,
    )
}

impl Drop for NativePopupSurface {
    fn drop(&mut self) {
        // 外部 DestroyNotify 已确认窗口失效时，旧 token 不得再向该 XID 发请求。
        // 连接关闭会由服务器统一回收 GC、抓取与残留资源。
        if self.invalidated {
            return;
        }
        let identity = self.identity;
        // 连接关闭时服务端也会回收；显式释放能让 Xvfb 测试更早看到资源消失，
        // 同时也避免依赖“连接关闭顺序”这种隐式行为。
        if self.keyboard.registered_for(identity) {
            let _ = self.conn.send(&crate::encode::encode_ungrab_keyboard(0));
            self.keyboard.reset();
        }
        if self.pointer.registered_for(identity) {
            let _ = self.conn.send(&crate::encode::encode_ungrab_pointer(0));
            self.pointer.reset();
        }
        let _ = self.conn.send(&encode_free_gc(self.gc));
        let _ = self.conn.send(&encode_destroy_window(self.wid));
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimension_clamps_to_protocol_range() {
        assert_eq!(dimension(0.0), 1);
        assert_eq!(dimension(f32::NAN), 1);
        assert_eq!(dimension(12.4), 12);
        assert_eq!(dimension(f32::INFINITY), u16::MAX);
    }

    #[test]
    fn popup_point_maps_back_to_owner_coordinates() {
        let rect = Rect::new(240.0, 150.0, 120.0, 80.0);
        assert_eq!(
            (rect.x + 10.0, rect.y + 12.0),
            (250.0, 162.0),
            "弹层局部坐标必须加上浮层在客户区中的原点"
        );
    }

    #[test]
    fn real_popup_pointer_requires_owner_origin() {
        let rect = Rect::new(240.0, 150.0, 120.0, 80.0);
        assert_eq!(
            popup_owner_coords(Some((100, 50)), rect, 7, 9, 347, 209, false),
            Some((247.0, 159.0)),
            "真实根坐标必须减去主窗口客户区原点"
        );
        assert_eq!(
            popup_owner_coords(None, rect, 7, 9, 347, 209, false),
            None,
            "根坐标查询失败时必须 fail-closed，不能退回 (0,0)"
        );
        assert_eq!(
            popup_owner_coords(None, rect, 7, 9, 0, 0, true),
            Some((247.0, 159.0)),
            "仅测试合成事件保留局部坐标兼容路径"
        );
    }

    #[cfg(feature = "a11y")]
    #[test]
    fn atspi_screen_rect_uses_window_origin_and_surface_size() {
        assert_eq!(
            surface_screen_rect((320, 180), Rect::new(12.0, 8.0, 100.4, 40.6)),
            Rect::new(320.0, 180.0, 100.0, 41.0)
        );
    }

    #[test]
    fn surface_tokens_are_process_unique() {
        let first = NativePopupSurfaceToken::next();
        let second = NativePopupSurfaceToken::next();
        assert_ne!(first, second);
        assert!(second.get() > first.get());

        let same_xid_old = NativePopupSurfaceIdentity {
            wid: 0x1200_0001,
            token: first,
        };
        let same_xid_new = NativePopupSurfaceIdentity {
            wid: 0x1200_0001,
            token: second,
        };
        assert_ne!(same_xid_old, same_xid_new);
    }

    #[test]
    fn grab_registration_is_scoped_to_the_surface_token() {
        let old = NativePopupSurfaceIdentity {
            wid: 0x1200_0010,
            token: NativePopupSurfaceToken::next(),
        };
        let new = NativePopupSurfaceIdentity {
            wid: old.wid,
            token: NativePopupSurfaceToken::next(),
        };
        let mut keyboard = GrabBackoff::new();

        keyboard.succeeded(new);
        assert!(
            !keyboard.registered_for(old),
            "同 XID 的旧 token 不得释放新表面的抓取"
        );
        assert!(keyboard.registered_for(new));

        keyboard.reset();
        assert!(!keyboard.registered_for(new));
        assert!(!keyboard.grabbed);
    }

    #[test]
    fn ungrab_failure_keeps_grab_registration_for_retry() {
        let identity = NativePopupSurfaceIdentity {
            wid: 0x1200_0020,
            token: NativePopupSurfaceToken::next(),
        };
        let mut grab = GrabBackoff::new();
        grab.succeeded(identity);

        assert!(grab
            .finish_ungrab(Err("注入：UngrabKeyboard 失败".to_string()))
            .is_err());
        assert!(
            grab.registered_for(identity),
            "Ungrab 失败后必须保留登记，下一帧/Drop 才能重试"
        );
        assert!(grab.grabbed);

        grab.finish_ungrab(Ok(()))
            .expect("第二次 Ungrab 成功必须收口");
        assert!(!grab.registered_for(identity));
        assert!(!grab.grabbed);
    }

    #[test]
    fn popup_window_selects_focus_change_events() {
        let event_mask = POPUP_VALUES
            .iter()
            .find_map(|(mask, value)| (*mask == ValueMask::EventMask).then_some(*value))
            .expect("popup event mask");
        assert_ne!(
            event_mask & FOCUS_CHANGE_MASK,
            0,
            "没有 FocusChangeMask 就无法检测弹层自身的外部失焦"
        );
    }
}
