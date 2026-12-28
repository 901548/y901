//! 应用会话与运行期多窗口管理。
//!
//! 这一层只定义**平台无关**的窗口身份、请求与生命周期协调：
//! 后端负责真正建窗和跑帧循环，应用只通过 [`crate::session::SessionHandle`] 请求开窗、
//! 关窗、聚焦或退出。平台句柄（`HWND` / `XID` / canvas）不会出现在这里。
//!
//! 与会话相关的错误、窗口 id 和事件队列都属于**应用会话**，不是单个
//! `Host` 的私有状态；多个窗口可以共享同一个 [`crate::session::SessionHandle`]。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

use y901_ui::UiTree;

use crate::{Host, Options, Waker, WindowAttributes, WindowState};

/// 应用会话内的稳定窗口身份。
///
/// 数值单调递增、会话内不复用。它不是线程下标，也不暴露 `HWND` / `XID`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(u64);

impl WindowId {
    /// 从原始值构造；`0` 保留给“无窗口”，返回 `None`。
    pub const fn from_raw(raw: u64) -> Option<Self> {
        if raw == 0 {
            None
        } else {
            Some(Self(raw))
        }
    }

    /// 原始值，仅供日志/持久化；组件不应依赖它做窗口路由。
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WindowId({})", self.0)
    }
}

/// 会话句柄操作失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionError {
    /// 会话已经退出，请求通道关闭。
    Closed,
    /// 窗口 id 不可用（例如 `WindowId` 已耗尽）。
    InvalidWindow(WindowId),
    /// 当前后端没有运行期窗口管理能力。
    Unsupported,
    /// 窗口属性组合非法；请求没有入队。
    InvalidWindowAttributes(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("窗口会话已结束"),
            Self::InvalidWindow(id) => write!(f, "无效窗口 id：{id}"),
            Self::Unsupported => f.write_str("当前后端不支持运行期多窗口会话"),
            Self::InvalidWindowAttributes(error) => write!(f, "窗口属性非法：{error}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// 应用可以提交的窗口生命周期请求。
///
/// 通常不必直接构造：用 [`SessionHandle`] 的 `open` / `close` / `focus` /
/// `quit` 方法。保留公开枚举是为了日志、测试和后续路由层复用。
#[derive(Clone, Debug)]
pub enum WindowRequest {
    /// 打开一个新窗口；`id` 必须由会话分配且尚未使用。
    Open {
        /// 新窗口身份。
        id: WindowId,
        /// 平台窗口参数。
        options: Box<Options>,
    },
    /// 请求关闭指定窗口；由目标窗口的 `Host::on_close_request` 最终裁决。
    Close(WindowId),
    /// 请求把指定窗口带到前台。
    Focus(WindowId),
    /// 请求把指定窗口切换到普通、最小化或最大化状态。
    ///
    /// [`WindowState::Normal`] 表示从最小化/最大化恢复。成功只表示请求
    /// 已入队；平台失败通过 [`SessionEvent::WindowStateFailed`] 报告。
    SetState {
        /// 目标窗口身份。
        id: WindowId,
        /// 目标窗口状态。
        state: WindowState,
    },
    /// 增量更新指定窗口的平台属性。
    Update {
        /// 目标窗口身份。
        id: WindowId,
        /// 本次要覆盖的属性；`None` 字段保持当前值。
        attributes: WindowAttributes,
        /// 会话内部更新令牌；平台回调必须原样回传。
        #[doc(hidden)]
        token: u64,
    },
    /// 请求关闭所有窗口并结束会话。
    Quit,
}

/// 会话生命周期事件（诊断与应用协调用）。
///
/// 事件进入 [`SessionHandle`] 共享队列；应用应只在一个协调点 `drain_events`，
/// 多个窗口同时消费会让彼此漏掉事件。队列有上限，满了丢弃最旧事件；
/// 累计丢弃数量通过 [`SessionHandle::dropped_events`] 查询。
#[derive(Clone, Debug)]
pub enum SessionEvent {
    /// 会话已经结束；所有窗口线程 join 完成后恰好记录一次。
    Ended {
        /// `None` 表示正常结束；`Some` 与 `run_with_spawner` 返回的错误文本一致。
        error: Option<String>,
    },
    /// Host 否决了一次窗口关闭请求。
    ///
    /// 若被否决的 Close 属于本会话当前世代的一次 `quit`，协调器会**先**
    /// 记录本事件，再解除 quit 锁存。因此等待本事件后调用
    /// [`SessionHandle::open`] 可以开新窗口，且对应的 [`SessionEvent::Opened`]
    /// 一定排在本事件之后。普通 Close 或旧 quit Close 的否决不会解除当前
    /// quit，也不会授权新的 `Opened`。
    ///
    /// 事件只携带窗口身份，不携带 quit 世代；在重叠 quit 场景下，旧 quit
    /// 的否决仍会产生本事件，但不会清除较新的 quit 锁存。需要严格关联请求
    /// 的调用方应把 `quit` 与后续 `open` 串行化，或等待一次新的 `quit` 后
    /// 再以 `Ended`/窗口状态判断结果。
    CloseVetoed {
        /// 否决关闭请求的窗口身份。
        id: WindowId,
    },
    /// 后端已接受并启动了一个窗口线程。
    Opened {
        /// 窗口身份。
        id: WindowId,
    },
    /// 只表示 [`SessionHandle::open`] 在创建平台窗口或启动窗口线程前失败。
    OpenFailed {
        /// 窗口身份。
        id: WindowId,
        /// 平台错误。
        error: String,
    },
    /// 窗口线程已经结束。
    Closed {
        /// 窗口身份。
        id: WindowId,
        /// `None` 表示正常关闭；`Some` 表示平台/宿主错误。
        error: Option<String>,
    },
    /// 关闭请求没有送达目标窗口。
    ///
    /// 包括窗口不存在/已经关闭，或窗口线程的控制接收端已断开。该事件只表示
    /// 请求没有送达；窗口仍存活时，Host 对已送达请求的否决通过
    /// [`SessionEvent::CloseVetoed`] 报告。
    CloseFailed {
        /// 窗口身份。
        id: WindowId,
        /// 失败原因。
        error: String,
    },
    /// 聚焦请求没有送达目标窗口。
    FocusFailed {
        /// 窗口身份。
        id: WindowId,
        /// 失败原因。既包括控制动作没有送达窗口线程，也包括窗口线程调用
        /// 平台聚焦 API 后返回的错误。
        error: String,
    },
    /// 窗口属性更新没有送达，或平台应用失败。
    WindowUpdateFailed {
        /// 窗口身份。
        id: WindowId,
        /// 失败原因。
        error: String,
    },
    /// 窗口状态切换没有送达，或平台应用失败。
    WindowStateFailed {
        /// 窗口身份。
        id: WindowId,
        /// 未成功应用的目标状态。
        state: WindowState,
        /// 失败原因。
        error: String,
    },
}

struct SessionGate {
    open_accepting: bool,
    closed: bool,
}

#[derive(Clone, Copy, Debug)]
struct PendingWindowUpdate {
    token: u64,
    attributes: WindowAttributes,
    applied: bool,
}

/// 单个窗口已确认的属性快照，以及尚未收到平台结果的增量更新。
#[derive(Clone, Debug)]
struct WindowAttributeSnapshot {
    /// 已由窗口线程确认应用成功的属性。失败回调只回退到这里。
    confirmed: WindowAttributes,
    /// 按会话请求顺序保存的未确认更新。
    pending: VecDeque<PendingWindowUpdate>,
}

impl WindowAttributeSnapshot {
    fn new(confirmed: WindowAttributes) -> Self {
        Self {
            confirmed,
            pending: VecDeque::new(),
        }
    }

    fn projected(&self) -> WindowAttributes {
        self.pending.iter().fold(self.confirmed, |current, update| {
            current.merged(update.attributes)
        })
    }

    fn confirm(&mut self, token: u64) {
        let Some(update) = self.pending.iter_mut().find(|update| update.token == token) else {
            return;
        };
        update.applied = true;
        self.promote_applied_prefix();
    }

    fn reject(&mut self, token: u64) {
        let Some(index) = self.pending.iter().position(|update| update.token == token) else {
            return;
        };
        self.pending.remove(index);
        self.promote_applied_prefix();
    }

    fn promote_applied_prefix(&mut self) {
        while self.pending.front().is_some_and(|update| update.applied) {
            let update = self
                .pending
                .pop_front()
                .expect("front checked immediately above");
            self.confirmed = self.confirmed.merged(update.attributes);
        }
    }
}

/// 会话句柄：可克隆，窗口 `Host` 与后台线程都可以保存它。
#[derive(Clone)]
pub struct SessionHandle {
    tx: Sender<SessionMessage>,
    next_id: Arc<AtomicU64>,
    next_update_token: Arc<AtomicU64>,
    events: Arc<Mutex<VecDeque<SessionEvent>>>,
    gate: Arc<Mutex<SessionGate>>,
    dropped_events: Arc<AtomicU64>,
    attributes_by_window: Arc<Mutex<HashMap<WindowId, WindowAttributeSnapshot>>>,
}

impl SessionHandle {
    fn new(tx: Sender<SessionMessage>) -> Self {
        Self::with_next_id(tx, Arc::new(AtomicU64::new(1)))
    }

    fn with_next_id(tx: Sender<SessionMessage>, next_id: Arc<AtomicU64>) -> Self {
        Self {
            tx,
            next_id,
            next_update_token: Arc::new(AtomicU64::new(1)),
            events: Arc::new(Mutex::new(VecDeque::new())),
            gate: Arc::new(Mutex::new(SessionGate {
                open_accepting: true,
                closed: false,
            })),
            dropped_events: Arc::new(AtomicU64::new(0)),
            attributes_by_window: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 打开一个窗口并立即返回它的稳定 id。
    ///
    /// 会话最终结束或临时 open gate 关闭后返回 [`SessionError::Closed`]；
    /// 临时 gate 只影响新窗口，`close` / `focus` / `quit` 仍可提交；
    /// 成功返回只表示请求已可靠入队，后续结果由 [`SessionEvent::Opened`] /
    /// [`SessionEvent::OpenFailed`] 观察。
    pub fn open(&self, options: Options) -> Result<WindowId, SessionError> {
        self.ensure_open_gate()?;
        let attributes = options.window_attributes();
        attributes
            .validate()
            .map_err(SessionError::InvalidWindowAttributes)?;
        let id = self.allocate_id()?;
        self.remember_window_attributes(id, attributes);
        if let Err(error) = self.send_open(WindowRequest::Open {
            id,
            options: Box::new(options),
        }) {
            self.forget_window_attributes(id);
            return Err(error);
        }
        Ok(id)
    }

    /// 请求关闭窗口。
    ///
    /// 成功只表示请求已入队。窗口不存在、已经关闭或控制接收端掉线时，
    /// 通过 [`SessionEvent::CloseFailed`] 异步报告。目标窗口仍可通过
    /// `Host::on_close_request` 否决；重复调用不额外报错，但可能重复产生
    /// 关闭请求/宿主决策，不是完整幂等。
    pub fn close(&self, id: WindowId) -> Result<(), SessionError> {
        self.send_control(WindowRequest::Close(id))
    }

    /// 请求把窗口带到前台。
    pub fn focus(&self, id: WindowId) -> Result<(), SessionError> {
        self.send_control(WindowRequest::Focus(id))
    }

    /// 请求把窗口切换到指定状态。
    ///
    /// [`WindowState::Normal`] 表示恢复；非法/未知状态由平台后端拒绝。
    /// 成功只表示请求已入队；窗口不存在、控制接收端已关闭或平台不支持时，
    /// 通过 [`SessionEvent::WindowStateFailed`] 异步报告。
    pub fn set_window_state(&self, id: WindowId, state: WindowState) -> Result<(), SessionError> {
        self.send_control(WindowRequest::SetState { id, state })
    }

    /// 增量更新指定窗口的位置、尺寸约束或可缩放性。
    ///
    /// 非法组合会**同步**返回 [`SessionError::InvalidWindowAttributes`]。成功
    /// 返回只表示请求已入队；平台应用失败通过
    /// [`SessionEvent::WindowUpdateFailed`] 报告。
    pub fn update_window(
        &self,
        id: WindowId,
        attributes: WindowAttributes,
    ) -> Result<(), SessionError> {
        self.ensure_control_open()?;
        // 这里只验证“已确认状态 + 所有尚未确认更新”的投影，并把本次更新记为
        // pending；confirmed 必须等窗口线程回报成功后才会推进。
        attributes
            .validate()
            .map_err(SessionError::InvalidWindowAttributes)?;
        let mut snapshots = self
            .attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let token = self.next_update_token.fetch_add(1, Ordering::SeqCst);
        if let Some(snapshot) = snapshots.get_mut(&id) {
            let merged = snapshot.projected().merged(attributes);
            merged
                .validate()
                .map_err(SessionError::InvalidWindowAttributes)?;
            snapshot.pending.push_back(PendingWindowUpdate {
                token,
                attributes,
                applied: false,
            });
        }
        // 持有快照锁直到请求入队，保证 pending 顺序与协调器看到的消息顺序一致。
        // 窗口线程的 success/failure 回调会等锁，不会在 pending 登记前抢跑。
        let sent = self.send_control(WindowRequest::Update {
            id,
            attributes,
            token,
        });
        if sent.is_err() {
            if let Some(snapshot) = snapshots.get_mut(&id) {
                snapshot.reject(token);
            }
        }
        sent
    }

    /// 请求结束整个会话。
    ///
    /// 这是“向所有窗口发送关闭请求”，不是强制终止；窗口仍可否决。
    /// 任一窗口否决本次 quit 都会使该次 quit 失效：协调器记录一次
    /// [`SessionEvent::CloseVetoed`] 后允许后续 [`SessionHandle::open`] 开新
    /// 窗口。没有被否决的 quit 会保持锁存，后续 open 只得到
    /// [`SessionEvent::OpenFailed`]。
    pub fn quit(&self) -> Result<(), SessionError> {
        self.send_control(WindowRequest::Quit)
    }

    /// 取走共享事件队列中的事件。
    pub fn drain_events(&self) -> Vec<SessionEvent> {
        let mut queue = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.drain(..).collect()
    }

    /// 返回因事件队列达到 256 条上限而被淘汰的最旧事件累计数量。
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::SeqCst)
    }

    fn send_open(&self, request: WindowRequest) -> Result<(), SessionError> {
        self.send_checked(request, true)
    }

    fn send_control(&self, request: WindowRequest) -> Result<(), SessionError> {
        self.send_checked(request, false)
    }

    fn ensure_open_gate(&self) -> Result<(), SessionError> {
        let gate = self
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if gate.closed || !gate.open_accepting {
            return Err(SessionError::Closed);
        }
        Ok(())
    }

    fn ensure_control_open(&self) -> Result<(), SessionError> {
        let gate = self
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if gate.closed {
            return Err(SessionError::Closed);
        }
        Ok(())
    }

    fn send_checked(
        &self,
        request: WindowRequest,
        require_open_gate: bool,
    ) -> Result<(), SessionError> {
        // gate 检查和入队必须在同一把锁内完成。否则最后一个窗口退出时，
        // 调用方可能先看到 open gate 仍为 true，随后协调器关闭 gate、结束
        // 会话，最后这次 send 才落进无人消费的队列：`open()` 返回 Ok(id)，
        // 却永远不会有 Opened/OpenFailed，破坏“成功只是可靠入队”的契约。
        let gate = self
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if gate.closed || (require_open_gate && !gate.open_accepting) {
            return Err(SessionError::Closed);
        }
        self.tx
            .send(SessionMessage::Request(Box::new(request)))
            .map_err(|_| SessionError::Closed)
    }

    fn remember_window_attributes(&self, id: WindowId, attributes: WindowAttributes) {
        self.attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, WindowAttributeSnapshot::new(attributes));
    }

    fn remember_window_attributes_if_absent(&self, id: WindowId, attributes: WindowAttributes) {
        self.attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(id)
            .or_insert_with(|| WindowAttributeSnapshot::new(attributes));
    }

    fn confirm_window_update(&self, id: WindowId, token: u64) {
        let mut snapshots = self
            .attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(snapshot) = snapshots.get_mut(&id) {
            snapshot.confirm(token);
        }
    }

    fn reject_window_update(&self, id: WindowId, token: u64) {
        let mut snapshots = self
            .attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(snapshot) = snapshots.get_mut(&id) {
            snapshot.reject(token);
        }
    }

    fn forget_window_attributes(&self, id: WindowId) {
        self.attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
    }

    fn clear_window_attributes(&self) {
        self.attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn set_accepting(&self, value: bool) {
        let mut gate = self
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !gate.closed {
            gate.open_accepting = value;
        }
    }

    fn mark_closed(&self) {
        let mut gate = self
            .gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        gate.open_accepting = false;
        gate.closed = true;
    }

    fn allocate_id(&self) -> Result<WindowId, SessionError> {
        // `fetch_update` 在分配最后一个 u64 id 后把计数器留在 0 作为耗尽哨兵，
        // 后续调用永久返回 InvalidWindow，不会回绕复用 1..。
        let raw = self
            .next_id
            .fetch_update(
                Ordering::SeqCst,
                Ordering::SeqCst,
                |current| match current {
                    0 => None,
                    u64::MAX => Some(0),
                    id => Some(id + 1),
                },
            )
            .map_err(|exhausted| SessionError::InvalidWindow(WindowId(exhausted)))?;
        WindowId::from_raw(raw).ok_or(SessionError::InvalidWindow(WindowId(raw)))
    }

    fn record(&self, event: SessionEvent) {
        const MAX_EVENTS: usize = 256;
        let mut queue = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.len() >= MAX_EVENTS && queue.pop_front().is_some() {
            self.dropped_events.fetch_add(1, Ordering::SeqCst);
        }
        queue.push_back(event);
    }
}

impl fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionHandle(<session>)")
    }
}

/// 会话窗口工厂：每个窗口线程内调用一次。
///
/// `Host` / `UiTree` 都不是 `Send`，所以必须在目标窗口线程里创建。工厂收到
/// 稳定的 `WindowId`、窗口参数与会话句柄；它不应保存平台窗口句柄。
pub type SessionWindowFactory =
    Box<dyn FnMut(WindowId, Options, SessionHandle) -> (Box<dyn Host>, UiTree) + Send>;

/// 可失败会话窗口工厂：与 [`SessionWindowFactory`] 相同，但允许在建窗前返回错误。
///
/// 工厂返回的 `Err(error)` 会作为该窗口线程的错误收尾：会话不会创建半初始化
/// 的 Host/UiTree，错误进入 `SessionEvent::Closed { error }` 与会话最终返回值，
/// 而不是通过 panic 传播。
pub type TrySessionWindowFactory = Box<
    dyn FnMut(WindowId, Options, SessionHandle) -> Result<(Box<dyn Host>, UiTree), String> + Send,
>;

/// 窗口控制动作：由会话协调器送到目标窗口线程。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControlAction {
    /// 注入一次可否决的关闭请求。
    Close,
    /// 请求平台把窗口带到前台。
    Focus,
    /// 请求平台切换窗口状态。
    SetState(WindowState),
    /// 应用一次窗口属性增量；`token` 必须在成功/失败回调中原样回传。
    ApplyWindowAttributes {
        /// 本次增量更新。
        attributes: WindowAttributes,
        /// 会话内部更新令牌。
        #[doc(hidden)]
        token: u64,
    },
    /// 不可否决的会话内部终止动作。
    ///
    /// 窗口循环收到后必须直接执行终止收尾并正常退出。该动作不调用
    /// [`Host::on_close_request`]，不是平台 OS 会话结束事件，也不会产生
    /// [`SessionEvent::CloseVetoed`]。
    Abort,
}

/// 一次 Close 请求的内部身份。
///
/// 普通关闭请求使用 0；非 0 值表示该 Close 由对应世代的 `quit` 发起。
/// 该 token 随控制动作送到窗口线程，Host 否决时再带回会话协调器，避免
/// 普通 Close 或旧 quit Close 的否决误伤当前 quit。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CloseToken(u64);

impl CloseToken {
    const fn ordinary() -> Self {
        Self(0)
    }

    fn quit(generation: u64) -> Self {
        debug_assert_ne!(generation, 0);
        Self(generation)
    }

    fn quit_generation(self) -> Option<u64> {
        (self.0 != 0).then_some(self.0)
    }
}

/// 运行循环每轮拉取窗口控制动作的接口。
///
/// 只有后端会话路径会实现/传入它；普通 `run_loop` 不产生额外开销。
pub trait WindowControlSource {
    /// 取走一个待执行动作；没有时返回 `None`。
    fn poll_control(&mut self) -> Option<WindowControlAction>;

    /// 取走一个动作及其 Close 身份；默认实现回退到 [`Self::poll_control`]。
    ///
    /// 会话接收器会为 `Close` 附带 token。运行循环必须把本帧实际送去
    /// Host 裁决的 token 传给 [`Self::record_close_vetoed_with_tokens`]，
    /// 否则否决无法关联到具体 Close。
    #[doc(hidden)]
    fn poll_control_with_token(&mut self) -> Option<(WindowControlAction, Option<CloseToken>)> {
        self.poll_control().map(|action| (action, None))
    }

    /// 记录后端聚焦失败；默认实现忽略。
    ///
    /// 只有会话接收器会把错误回写成 [`SessionEvent::FocusFailed`]；测试或
    /// 自定义控制源可以保持无操作。
    fn record_focus_failure(&mut self, _error: String) {}

    /// 记录后端窗口状态切换失败；默认实现忽略。
    ///
    /// 只有会话接收器会把错误回写成
    /// [`SessionEvent::WindowStateFailed`]；测试或自定义控制源可以保持无操作。
    fn record_window_state_failure(&mut self, _state: WindowState, _error: String) {}

    /// 记录不带 token 的属性更新失败事件；默认实现忽略。
    ///
    /// 该入口只用于兼容/诊断，不会回退 pending 快照。运行循环必须使用
    /// [`Self::record_window_update_failure_with_token`]。
    fn record_window_update_failure(&mut self, _error: String) {}

    /// 记录窗口属性更新成功；默认实现忽略。
    ///
    /// `token` 来自 [`WindowControlAction::ApplyWindowAttributes`]，会话层据此
    /// 推进该窗口的已确认属性快照。
    fn record_window_update_success(&mut self, _token: u64) {}

    /// 记录带 token 的属性更新失败；默认转发到无 token 版本。
    ///
    /// 会话接收器会同时回退对应 pending 更新并记录
    /// [`SessionEvent::WindowUpdateFailed`]。
    fn record_window_update_failure_with_token(&mut self, _token: u64, error: String) {
        self.record_window_update_failure(error);
    }

    /// 记录一次 Host 否决的关闭请求；默认实现忽略。
    fn record_close_vetoed(&mut self) {}

    /// 记录一次已入队但没有执行的关闭请求；默认实现忽略。
    ///
    /// 会话接收器会把它回写成 [`SessionEvent::CloseFailed`]，避免控制端
    /// 在窗口线程退出或会话被中止时永远等不到关闭结果。
    fn record_close_failure(&mut self, _error: String) {}

    /// 记录一次 Host 否决，并携带本轮实际被裁决的 Close token。
    ///
    /// 默认实现转发到 [`Self::record_close_vetoed`]，保持旧控制源兼容。
    /// 会话接收器会据此区分普通 Close 与 quit Close：普通 Close 的否决
    /// 不会清除 quit 锁存，旧 quit 的否决也不会清除新 quit。
    fn record_close_vetoed_with_tokens(&mut self, _tokens: &[CloseToken]) {
        self.record_close_vetoed();
    }
}

struct ControlShared {
    waker: Mutex<Option<Arc<dyn Waker>>>,
    accepting: Mutex<bool>,
    /// 与控制通道中的 Close 动作一一对应；普通 Close 为 0，quit Close 带世代。
    close_tokens: Mutex<VecDeque<CloseToken>>,
}

impl ControlShared {
    fn wake(&self) {
        let waker = self
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// 协调器持有的控制发送端。
pub(crate) struct WindowControlSender {
    tx: Sender<WindowControlAction>,
    shared: Arc<ControlShared>,
}

impl WindowControlSender {
    fn pair(id: WindowId, session: SessionHandle) -> (Self, WindowControlReceiver) {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(ControlShared {
            waker: Mutex::new(None),
            accepting: Mutex::new(true),
            close_tokens: Mutex::new(VecDeque::new()),
        });
        (
            Self {
                tx,
                shared: Arc::clone(&shared),
            },
            WindowControlReceiver {
                rx,
                shared,
                id,
                session,
            },
        )
    }

    fn send(&self, action: WindowControlAction) -> bool {
        let close_token =
            matches!(action, WindowControlAction::Close).then_some(CloseToken::ordinary());
        self.send_with_token(action, close_token)
    }

    fn send_with_token(
        &self,
        action: WindowControlAction,
        close_token: Option<CloseToken>,
    ) -> bool {
        let accepting = self
            .shared
            .accepting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*accepting {
            return false;
        }
        if let Some(token) = close_token {
            self.shared
                .close_tokens
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push_back(token);
        }
        let sent = self.tx.send(action).is_ok();
        if !sent && close_token.is_some() {
            self.shared
                .close_tokens
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pop_back();
        }
        drop(accepting);
        self.shared.wake();
        sent
    }

    /// 发送由 `quit` 发起的 Close，并给这个 Close 打上世代号。
    ///
    /// token 与控制动作同批入队，Host 后续的否决只会作用于这个具体 Close。
    fn send_quit_close(&self, generation: u64) -> bool {
        self.send_with_token(
            WindowControlAction::Close,
            Some(CloseToken::quit(generation)),
        )
    }
}

/// 目标窗口线程持有的控制接收端。
///
/// 丢弃时会排空尚未消费的控制动作；其中已送达但不会再执行的
/// [`WindowControlAction::ApplyWindowAttributes`] 会回退 pending 并记录
/// [`SessionEvent::WindowUpdateFailed`]，避免调用方等待一个永远不会到来的结果。
pub struct WindowControlReceiver {
    rx: Receiver<WindowControlAction>,
    shared: Arc<ControlShared>,
    id: WindowId,
    session: SessionHandle,
}

impl WindowControlReceiver {
    /// 注册窗口唤醒器；协调器发送 Close/Focus 后会调用它打断阻塞等待。
    pub fn set_waker(&self, waker: Arc<dyn Waker>) {
        *self
            .shared
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(waker);
    }

    fn take_close_token(&self) -> Option<CloseToken> {
        self.shared
            .close_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
    }

    /// 阻塞接收控制动作，并取出与该 Close 绑定的 token。
    #[cfg(test)]
    fn recv_control_with_token(
        &mut self,
    ) -> Result<(WindowControlAction, Option<CloseToken>), mpsc::RecvError> {
        let action = self.rx.recv()?;
        let token = if matches!(action, WindowControlAction::Close) {
            self.take_close_token()
        } else {
            None
        };
        Ok((action, token))
    }
}

impl Drop for WindowControlReceiver {
    fn drop(&mut self) {
        // 窗口可能在消费控制队列前退出（例如平台强制关闭或循环提前返回）。
        // 先关闭接收端的接受闸门，再排空队列。否则发送方可能在最后一次
        // `try_recv` 返回 Empty 之后成功入队，随后消息随 Receiver 一起丢失，
        // 调用方既收不到成功也收不到失败。
        let mut accepting = self
            .shared
            .accepting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *accepting = false;
        let mut undelivered = Vec::new();
        while let Ok(action) = self.rx.try_recv() {
            undelivered.push(action);
        }
        self.shared
            .close_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        drop(accepting);

        // 已送到控制接收端、但还没执行完的控制动作不能被静默丢掉。
        for action in undelivered {
            match action {
                WindowControlAction::ApplyWindowAttributes { token, .. } => {
                    self.session.reject_window_update(self.id, token);
                    self.session.record(SessionEvent::WindowUpdateFailed {
                        id: self.id,
                        error: "窗口线程已退出，属性更新未应用".to_string(),
                    });
                }
                WindowControlAction::Focus => self.session.record(SessionEvent::FocusFailed {
                    id: self.id,
                    error: "窗口线程已退出，聚焦请求未执行".to_string(),
                }),
                WindowControlAction::SetState(state) => {
                    self.session.record(SessionEvent::WindowStateFailed {
                        id: self.id,
                        state,
                        error: "窗口线程已退出，状态切换请求未执行".to_string(),
                    });
                }
                WindowControlAction::Close => {
                    self.session.record(SessionEvent::CloseFailed {
                        id: self.id,
                        error: "窗口线程已退出，关闭请求未执行".to_string(),
                    });
                }
                WindowControlAction::Abort => {}
            }
        }
    }
}

impl WindowControlSource for WindowControlReceiver {
    fn poll_control(&mut self) -> Option<WindowControlAction> {
        self.poll_control_with_token().map(|(action, _)| action)
    }

    fn poll_control_with_token(&mut self) -> Option<(WindowControlAction, Option<CloseToken>)> {
        let action = self.rx.try_recv().ok()?;
        let token = if matches!(action, WindowControlAction::Close) {
            self.take_close_token()
        } else {
            None
        };
        Some((action, token))
    }

    fn record_focus_failure(&mut self, error: String) {
        self.session
            .record(SessionEvent::FocusFailed { id: self.id, error });
    }

    fn record_window_state_failure(&mut self, state: WindowState, error: String) {
        self.session.record(SessionEvent::WindowStateFailed {
            id: self.id,
            state,
            error,
        });
    }

    fn record_window_update_failure(&mut self, error: String) {
        self.session
            .record(SessionEvent::WindowUpdateFailed { id: self.id, error });
    }

    fn record_window_update_success(&mut self, token: u64) {
        self.session.confirm_window_update(self.id, token);
    }

    fn record_window_update_failure_with_token(&mut self, token: u64, error: String) {
        self.session.reject_window_update(self.id, token);
        self.record_window_update_failure(error);
    }

    fn record_close_failure(&mut self, error: String) {
        self.session
            .record(SessionEvent::CloseFailed { id: self.id, error });
    }

    fn record_close_vetoed(&mut self) {
        self.record_close_vetoed_with_tokens(&[]);
    }

    fn record_close_vetoed_with_tokens(&mut self, tokens: &[CloseToken]) {
        let generations: Vec<u64> = tokens
            .iter()
            .filter_map(|token| token.quit_generation())
            .collect();
        if generations.is_empty() {
            self.session
                .record(SessionEvent::CloseVetoed { id: self.id });
        } else if self
            .session
            .tx
            .send(SessionMessage::CloseVetoed {
                id: self.id,
                generations,
            })
            .is_err()
        {
            // 协调器已退出时仍保留可诊断的公开事件；正常路径由协调器在
            // 清除 quitting 之前记录，保证 CloseVetoed 先于随后授权的 Opened。
            self.session
                .record(SessionEvent::CloseVetoed { id: self.id });
        }
    }
}

/// 后端实现：把会话请求真正变成一个平台窗口线程。
///
/// `on_exit` 必须在线程结束（包括 panic）时恰好调用一次；协调器依赖它
/// 判断最后一个窗口是否退出。
pub trait SessionSpawner {
    /// 启动一个窗口线程。
    fn spawn_session_window(
        &mut self,
        id: WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<SessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String>;

    /// 启动一个窗口线程，并允许窗口工厂返回初始化错误。
    ///
    /// 默认实现把可失败工厂适配成旧 [`SessionWindowFactory`] 后调用
    /// [`SessionSpawner::spawn_session_window`]：工厂的 `Err` 会以 panic 传出，
    /// 再由旧 spawner 的窗口线程收口逻辑转成错误。Win32、X11 与 Wayland 后端
    /// 覆写本方法，直接以 `Result` 处理工厂错误，不触发 panic。
    fn spawn_session_window_try(
        &mut self,
        id: WindowId,
        options: Options,
        session: SessionHandle,
        make: Arc<Mutex<TrySessionWindowFactory>>,
        control: WindowControlReceiver,
        on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
        let legacy: SessionWindowFactory = Box::new(move |id, options, session| {
            let result = {
                let mut guard = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                guard(id, options, session)
            };
            match result {
                Ok((host, tree)) => (host, tree),
                Err(error) => panic!("{error}"),
            }
        });
        self.spawn_session_window(
            id,
            options,
            session,
            Arc::new(Mutex::new(legacy)),
            control,
            on_exit,
        )
    }
}

enum SessionMessage {
    Request(Box<WindowRequest>),
    Exited {
        id: WindowId,
        result: Result<(), String>,
    },
    /// 窗口否决了带世代号的 Close。协调器先记录公开 `CloseVetoed`，再检查
    /// 当前 quit 世代；普通 Close 的 token 不会出现在这里。
    CloseVetoed {
        id: WindowId,
        generations: Vec<u64>,
    },
}

fn join_window_thread(thread: std::thread::JoinHandle<Result<(), String>>) -> Result<(), String> {
    match thread.join() {
        Ok(result) => result,
        Err(payload) => Err(format!(
            "窗口线程 panic：{}",
            panic_payload_message(payload)
        )),
    }
}

struct Coordinator<'a, S: SessionSpawner> {
    spawner: &'a mut S,
    make: Arc<Mutex<TrySessionWindowFactory>>,
    tx: Sender<SessionMessage>,
    handle: SessionHandle,
    live: HashMap<WindowId, WindowControlSender>,
    threads: HashMap<WindowId, std::thread::JoinHandle<Result<(), String>>>,
    errors: Vec<String>,
    quitting: bool,
    /// 最近一次 quit 的世代号。0 表示从未发起过 quit；非 0 的迟到的
    /// CloseVetoed 只有在与当前世代相等时才会撤销 quitting。
    quit_generation: u64,
}

impl<S: SessionSpawner> Coordinator<'_, S> {
    fn alloc_id(&self) -> Result<WindowId, String> {
        self.handle.allocate_id().map_err(|error| error.to_string())
    }

    fn spawn(&mut self, id: WindowId, options: Options) {
        if self.quitting {
            self.handle.forget_window_attributes(id);
            self.handle.record(SessionEvent::OpenFailed {
                id,
                error: "会话正在退出".to_string(),
            });
            return;
        }
        let attributes = options.window_attributes();
        // `SessionHandle::open` 已在请求入队前写入初始快照。协调器开始处理 Open
        // 之前，调用方可能已经提交过 update_window；这里不能再用启动参数覆盖
        // 更新的快照，否则下一次增量校验会基于过期约束。
        self.handle
            .remember_window_attributes_if_absent(id, attributes);
        let (control_tx, control_rx) = WindowControlSender::pair(id, self.handle.clone());
        let exit_tx = self.tx.clone();
        let on_exit: Box<dyn FnOnce(Result<(), String>) + Send> = Box::new(move |result| {
            let _ = exit_tx.send(SessionMessage::Exited { id, result });
        });
        match self.spawner.spawn_session_window_try(
            id,
            options,
            self.handle.clone(),
            Arc::clone(&self.make),
            control_rx,
            on_exit,
        ) {
            Ok(thread) => {
                self.live.insert(id, control_tx);
                self.threads.insert(id, thread);
                self.handle.set_accepting(true);
                self.handle.record(SessionEvent::Opened { id });
            }
            Err(error) => {
                self.handle.forget_window_attributes(id);
                self.errors.push(format!("窗口 {id}: {error}"));
                self.handle.record(SessionEvent::OpenFailed { id, error });
            }
        }
    }

    fn request(&mut self, request: WindowRequest) {
        match request {
            WindowRequest::Open { id, options } => self.spawn(id, *options),
            WindowRequest::Close(id) => {
                if let Some(control) = self.live.get(&id) {
                    if !control.send(WindowControlAction::Close) {
                        self.handle.record(SessionEvent::CloseFailed {
                            id,
                            error: "窗口控制通道已关闭".to_string(),
                        });
                    }
                } else {
                    self.handle.record(SessionEvent::CloseFailed {
                        id,
                        error: "窗口不存在或已经关闭".to_string(),
                    });
                }
            }
            WindowRequest::Focus(id) => match self.live.get(&id) {
                Some(control) => {
                    if !control.send(WindowControlAction::Focus) {
                        self.handle.record(SessionEvent::FocusFailed {
                            id,
                            error: "窗口控制通道已关闭".to_string(),
                        });
                    }
                }
                None => self.handle.record(SessionEvent::FocusFailed {
                    id,
                    error: "窗口不存在或已经关闭".to_string(),
                }),
            },
            WindowRequest::SetState { id, state } => match self.live.get(&id) {
                Some(control) => {
                    if !control.send(WindowControlAction::SetState(state)) {
                        self.handle.record(SessionEvent::WindowStateFailed {
                            id,
                            state,
                            error: "窗口控制通道已关闭".to_string(),
                        });
                    }
                }
                None => self.handle.record(SessionEvent::WindowStateFailed {
                    id,
                    state,
                    error: "窗口不存在或已经关闭".to_string(),
                }),
            },
            WindowRequest::Update {
                id,
                attributes,
                token,
            } => match self.live.get(&id) {
                Some(control) => {
                    if !control
                        .send(WindowControlAction::ApplyWindowAttributes { attributes, token })
                    {
                        self.handle.reject_window_update(id, token);
                        self.handle.record(SessionEvent::WindowUpdateFailed {
                            id,
                            error: "窗口控制通道已关闭".to_string(),
                        });
                    }
                }
                None => {
                    self.handle.reject_window_update(id, token);
                    self.handle.record(SessionEvent::WindowUpdateFailed {
                        id,
                        error: "窗口不存在或已经关闭".to_string(),
                    });
                }
            },
            WindowRequest::Quit => {
                self.quitting = true;
                self.quit_generation = self.quit_generation.wrapping_add(1);
                if self.quit_generation == 0 {
                    self.quit_generation = 1;
                }
                let generation = self.quit_generation;
                for (&id, control) in &self.live {
                    if !control.send_quit_close(generation) {
                        self.handle.record(SessionEvent::CloseFailed {
                            id,
                            error: "窗口控制通道已关闭".to_string(),
                        });
                    }
                }
            }
        }
    }

    fn close_vetoed(&mut self, id: WindowId, generations: Vec<u64>) {
        // 公开事件必须先于任何由此否决授权的 Opened 记录。协调器单线程：
        // 先入事件，再清 quitting，随后收到的 Open 一定排在本处理之后。
        self.handle.record(SessionEvent::CloseVetoed { id });
        if generations
            .iter()
            .any(|&generation| generation != 0 && generation == self.quit_generation)
        {
            self.quitting = false;
        }
    }

    fn drain_pending(&mut self, rx: &Receiver<SessionMessage>) {
        loop {
            match rx.try_recv() {
                Ok(SessionMessage::Request(request)) => self.request(*request),
                Ok(SessionMessage::Exited { id, result }) => self.exited(id, result),
                Ok(SessionMessage::CloseVetoed { id, generations }) => {
                    self.close_vetoed(id, generations)
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn exited(&mut self, id: WindowId, result: Result<(), String>) {
        if self.live.remove(&id).is_none() {
            return;
        }
        self.handle.forget_window_attributes(id);
        let joined = self.threads.remove(&id).map(join_window_thread);
        let result = match (result, joined) {
            (Err(error), _) => Err(error),
            (Ok(()), Some(join_result)) => join_result,
            (Ok(()), None) => Ok(()),
        };
        if let Err(error) = &result {
            self.errors.push(format!("窗口 {id}: {error}"));
        }
        self.handle.record(SessionEvent::Closed {
            id,
            error: result.err(),
        });
    }

    fn finish(mut self) -> Result<(), String> {
        self.handle.mark_closed();
        // 正常路径下 live 已为空；若协调器在消息通道异常时直接进入 finish，
        // 或仍有未退出线程，必须先发不可否决的 Abort，否则 join 会无限等待。
        for control in self.live.values() {
            let _ = control.send(WindowControlAction::Abort);
        }
        self.live.clear();
        for (id, thread) in std::mem::take(&mut self.threads) {
            let result = join_window_thread(thread);
            if let Err(error) = &result {
                self.errors.push(format!("窗口 {id}: {error}"));
            }
            self.handle.record(SessionEvent::Closed {
                id,
                error: result.err(),
            });
        }
        self.handle.clear_window_attributes();
        let result = if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self.errors.join("; "))
        };
        self.handle.record(SessionEvent::Ended {
            error: result.as_ref().err().cloned(),
        });
        result
    }
}

fn panic_payload_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "非字符串 panic payload".to_string()
    }
}

/// 用给定后端 spawner 运行一次应用会话，并暴露刚创建好的会话句柄。
///
/// `initial` 处理完后调用一次 `on_ready`，即使 `initial` 为空也进入会话循环。
/// 回调内只能同步提交请求，禁止等待 [`SessionEvent::Opened`] /
/// [`SessionEvent::OpenFailed`]：协调器此时阻塞在回调里，等待事件会自锁。
/// 回调可同步调用 [`SessionHandle::open`] 从空会话开始开窗；回调返回后若仍无
/// 窗口请求，会话会关闭 open gate、排空已排队请求并立即正常结束。异步 open
/// 不提供保活保证；需要外部线程开窗时，回调必须先提交一个同步请求。
fn try_session_factory(mut make: SessionWindowFactory) -> TrySessionWindowFactory {
    Box::new(move |id, options, session| Ok(make(id, options, session)))
}

pub(crate) fn run_with_spawner_with_handle<S, F>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: SessionWindowFactory,
    on_ready: F,
) -> Result<(), String>
where
    S: SessionSpawner,
    F: FnOnce(SessionHandle),
{
    run_with_spawner_with_handle_try(spawner, initial, try_session_factory(make), on_ready)
}

/// 用给定后端 spawner 运行一次应用会话，并接受可失败窗口工厂。
///
/// 除窗口工厂签名外，`initial` 与 `on_ready` 的语义与
/// [`run_with_spawner_with_handle`] 完全一致。空 `initial` 仍会调用
/// `on_ready` 并进入会话循环，便于启动协调器主动开窗。
pub(crate) fn run_with_spawner_with_handle_try<S, F>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: TrySessionWindowFactory,
    on_ready: F,
) -> Result<(), String>
where
    S: SessionSpawner,
    F: FnOnce(SessionHandle),
{
    let (tx, rx) = mpsc::channel();
    let handle = SessionHandle::new(tx.clone());
    let mut coordinator = Coordinator {
        spawner,
        make: Arc::new(Mutex::new(make)),
        tx,
        handle,
        live: HashMap::new(),
        threads: HashMap::new(),
        errors: Vec::new(),
        quitting: false,
        quit_generation: 0,
    };

    for options in initial {
        match coordinator.alloc_id() {
            Ok(id) => coordinator.spawn(id, options),
            Err(error) => coordinator.errors.push(error),
        }
    }
    let ready_handle = coordinator.handle.clone();
    if let Err(payload) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_ready(ready_handle)))
    {
        coordinator.errors.push(format!(
            "on_ready panic: {}",
            panic_payload_message(payload)
        ));
        coordinator.quitting = true;
        coordinator.handle.set_accepting(false);
        for control in coordinator.live.values() {
            let _ = control.send(WindowControlAction::Abort);
        }
    }
    if coordinator.live.is_empty() {
        coordinator.handle.set_accepting(false);
        coordinator.drain_pending(&rx);
        if coordinator.live.is_empty() {
            coordinator.quitting = true;
            coordinator.handle.mark_closed();
            coordinator.drain_pending(&rx);
            return coordinator.finish();
        }
        coordinator.handle.set_accepting(true);
    }

    loop {
        match rx.recv() {
            Ok(SessionMessage::Request(request)) => coordinator.request(*request),
            Ok(SessionMessage::Exited { id, result }) => coordinator.exited(id, result),
            Ok(SessionMessage::CloseVetoed { id, generations }) => {
                coordinator.close_vetoed(id, generations)
            }
            Err(_) => {
                coordinator
                    .errors
                    .push("窗口会话消息通道意外关闭".to_string());
                break;
            }
        }
        if coordinator.live.is_empty() {
            // 最后一个窗口退出前可能已经排队了 Open；先清空队列再决定是否结束。
            coordinator.handle.set_accepting(false);
            coordinator.drain_pending(&rx);
            if coordinator.live.is_empty() {
                // gate 关闭后仍可能有 close/focus/update 控制请求在途。先禁止
                // 新的窗口请求，再做最后一次 drain，把这些请求回写成明确失败，
                // 而不是让调用方拿到一个永远不会完成的 Ok。
                coordinator.quitting = true;
                coordinator.handle.mark_closed();
                coordinator.drain_pending(&rx);
                break;
            }
            coordinator.handle.set_accepting(true);
        }
    }
    coordinator.finish()
}

/// 用给定后端 spawner 运行一次应用会话。
///
/// 空 `initial` 保持旧行为：直接返回 `Ok(())`，不创建会话句柄。需要从空窗口
/// 开始、在 `on_ready` 中主动开窗的调用方应使用内部
/// `run_with_spawner_with_handle`。
pub fn run_with_spawner<S: SessionSpawner>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: SessionWindowFactory,
) -> Result<(), String> {
    if initial.is_empty() {
        return Ok(());
    }
    run_with_spawner_with_handle(spawner, initial, make, |_| {})
}

/// 用给定后端 spawner 运行一次应用会话，并接受可失败窗口工厂。
///
/// 空 `initial` 与 [`run_with_spawner`] 保持相同兼容行为：直接返回 `Ok(())`，
/// 不创建会话句柄。需要从空窗口开始主动开窗时使用
/// [`PlatformRuntime::try_run_session_with_handle`](crate::PlatformRuntime::try_run_session_with_handle)。
pub fn run_with_spawner_try<S: SessionSpawner>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: TrySessionWindowFactory,
) -> Result<(), String> {
    if initial.is_empty() {
        return Ok(());
    }
    run_with_spawner_with_handle_try(spawner, initial, make, |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;
    use std::sync::atomic::AtomicBool;
    use y901_ui::{Command, UiTree, Widget};

    struct NoopHost;

    impl Host for NoopHost {
        fn idle(&mut self, _tree: &mut UiTree) {}

        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    struct NoopWidget;

    impl Widget for NoopWidget {
        fn id(&self) -> &str {
            "root"
        }

        fn measure(
            &mut self,
            _m: &dyn y901_ui::TextMetrics,
            c: y901_ui::Constraints,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) -> y901_ui::Size {
            c.constrain(y901_ui::Size::new(10.0, 10.0))
        }

        fn arrange(
            &mut self,
            _rect: y901_ui::Rect,
            _m: &dyn y901_ui::TextMetrics,
            _cache: &mut y901_ui::layout::LayoutCache,
        ) {
        }

        fn rect(&self) -> y901_ui::Rect {
            y901_ui::Rect::ZERO
        }

        fn event(
            &mut self,
            _c: &mut y901_ui::EventCtx,
            _e: &y901_ui::UiEvent,
        ) -> y901_ui::EventResult {
            y901_ui::EventResult::Ignored
        }

        fn children(&self) -> &[Box<dyn Widget>] {
            &[]
        }

        fn render(&mut self, _ctx: &mut dyn y901_ui::RenderCtx) {}

        fn semantics(&self) -> y901_ui::Semantics {
            y901_ui::Semantics::default()
        }
    }

    struct FakeSpawner {
        sessions: Sender<SessionHandle>,
    }

    impl SessionSpawner for FakeSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            mut control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let tx = self.sessions.clone();
            Ok(std::thread::spawn(move || {
                let _ = tx.send(session);
                loop {
                    match control.recv_control_with_token() {
                        Ok((WindowControlAction::Close, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Ok((
                            WindowControlAction::Focus
                            | WindowControlAction::SetState(_)
                            | WindowControlAction::ApplyWindowAttributes { .. },
                            _,
                        )) => {}
                        Ok((WindowControlAction::Abort, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }))
        }
    }

    /// 模拟始终否决 Close 的 Host：只有不可否决的 Abort 能让窗口退出。
    struct VetoingCloseSpawner {
        sessions: Sender<SessionHandle>,
    }

    impl SessionSpawner for VetoingCloseSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            mut control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let tx = self.sessions.clone();
            Ok(std::thread::spawn(move || {
                let _ = tx.send(session);
                loop {
                    match control.recv_control_with_token() {
                        Ok((
                            WindowControlAction::Close
                            | WindowControlAction::Focus
                            | WindowControlAction::SetState(_)
                            | WindowControlAction::ApplyWindowAttributes { .. },
                            _,
                        )) => {}
                        Ok((WindowControlAction::Abort, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }))
        }
    }

    /// 第一次收到 Close 时否决并保持存活，之后按正常 Host 批准关闭。
    struct VetoOnceSpawner {
        sessions: Sender<SessionHandle>,
        vetoed: Arc<AtomicBool>,
    }

    impl SessionSpawner for VetoOnceSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            mut control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let tx = self.sessions.clone();
            let vetoed = Arc::clone(&self.vetoed);
            Ok(std::thread::spawn(move || {
                let _ = tx.send(session);
                loop {
                    match control.recv_control_with_token() {
                        Ok((WindowControlAction::Close, token)) => {
                            if !vetoed.swap(true, Ordering::SeqCst) {
                                if let Some(token) = token {
                                    control.record_close_vetoed_with_tokens(&[token]);
                                } else {
                                    control.record_close_vetoed();
                                }
                                continue;
                            }
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Ok((
                            WindowControlAction::Focus
                            | WindowControlAction::SetState(_)
                            | WindowControlAction::ApplyWindowAttributes { .. },
                            _,
                        )) => {}
                        Ok((WindowControlAction::Abort, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }))
        }
    }

    /// 测试用 spawner：把控制接收端交给测试线程，窗口线程本身立即结束。
    ///
    /// 该测试替身不调用 `on_exit`，以便测试精确控制 Exited/CloseVetoed 的
    /// 处理顺序；真实 spawner 仍必须遵守“线程结束恰好一次 on_exit”契约。
    struct CapturingSpawner {
        controls: Sender<WindowControlReceiver>,
    }

    impl SessionSpawner for CapturingSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            _session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            control: WindowControlReceiver,
            _on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let _ = self.controls.send(control);
            Ok(std::thread::spawn(|| Ok(())))
        }
    }

    struct ErrorExitSpawner {
        sessions: Sender<SessionHandle>,
        error: String,
    }

    impl SessionSpawner for ErrorExitSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            mut control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let tx = self.sessions.clone();
            let error = self.error.clone();
            Ok(std::thread::spawn(move || {
                let _ = tx.send(session);
                loop {
                    match control.recv_control_with_token() {
                        Ok((WindowControlAction::Close, _)) => {
                            on_exit(Err(error.clone()));
                            return Err(error);
                        }
                        Ok((
                            WindowControlAction::Focus
                            | WindowControlAction::SetState(_)
                            | WindowControlAction::ApplyWindowAttributes { .. },
                            _,
                        )) => {}
                        Ok((WindowControlAction::Abort, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }))
        }
    }

    struct BlockingFirstSpawner {
        sessions: Sender<SessionHandle>,
        entered: Sender<()>,
        release: Receiver<()>,
        blocked_once: bool,
    }

    impl SessionSpawner for BlockingFirstSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            mut control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            if !self.blocked_once {
                self.blocked_once = true;
                self.entered.send(()).expect("通知测试进入 drain spawn");
                self.release.recv().expect("等待测试释放 drain spawn");
            }
            let tx = self.sessions.clone();
            Ok(std::thread::spawn(move || {
                let _ = tx.send(session);
                loop {
                    match control.recv_control_with_token() {
                        Ok((WindowControlAction::Close, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Ok((
                            WindowControlAction::Focus
                            | WindowControlAction::SetState(_)
                            | WindowControlAction::ApplyWindowAttributes { .. },
                            _,
                        )) => {}
                        Ok((WindowControlAction::Abort, _)) => {
                            on_exit(Ok(()));
                            return Ok(());
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }))
        }
    }

    enum JoinOutcome {
        Ok,
        Error,
        Panic,
    }

    struct JoinOutcomeSpawner {
        outcomes: VecDeque<JoinOutcome>,
        started: Sender<()>,
    }

    impl SessionSpawner for JoinOutcomeSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            _session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            _control: WindowControlReceiver,
            _on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            let outcome = self.outcomes.pop_front().expect("预置 join outcome");
            let started = self.started.clone();
            Ok(std::thread::spawn(move || {
                let _ = started.send(());
                match outcome {
                    JoinOutcome::Ok => Ok(()),
                    JoinOutcome::Error => Err("join-only-error".to_string()),
                    JoinOutcome::Panic => panic!("join handle panic"),
                }
            }))
        }
    }

    struct TryFactoryRejectSpawner;

    impl SessionSpawner for TryFactoryRejectSpawner {
        fn spawn_session_window(
            &mut self,
            _id: WindowId,
            _options: Options,
            _session: SessionHandle,
            _make: Arc<Mutex<SessionWindowFactory>>,
            _control: WindowControlReceiver,
            _on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            panic!("可失败会话路径不得退回旧工厂");
        }

        fn spawn_session_window_try(
            &mut self,
            id: WindowId,
            options: Options,
            session: SessionHandle,
            make: Arc<Mutex<TrySessionWindowFactory>>,
            _control: WindowControlReceiver,
            on_exit: Box<dyn FnOnce(Result<(), String>) + Send>,
        ) -> Result<std::thread::JoinHandle<Result<(), String>>, String> {
            Ok(std::thread::spawn(move || {
                let result = {
                    let mut factory = make.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    factory(id, options, session)
                };
                let result = match result {
                    Ok(_) => Err("窗口工厂本应返回错误".to_string()),
                    Err(error) => Err(error),
                };
                on_exit(result.clone());
                result
            }))
        }
    }

    #[test]
    fn try_session_factory_error_is_reported_without_panic() {
        let mut spawner = TryFactoryRejectSpawner;
        let factory: TrySessionWindowFactory =
            Box::new(|_id, _options, _session| Err("app init failed".to_string()));

        let error = run_with_spawner_try(&mut spawner, vec![Options::default()], factory)
            .expect_err("窗口工厂错误必须传播到会话返回值");

        assert!(
            error.contains("app init failed"),
            "错误文本应保留工厂错误：{error}"
        );
    }

    fn wait_for_opened(handle: &SessionHandle) -> WindowId {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            for event in handle.drain_events() {
                match event {
                    SessionEvent::Opened { id } => return id,
                    SessionEvent::OpenFailed { id, error } => {
                        panic!("窗口 {id} 打开失败：{error}")
                    }
                    _ => {}
                }
            }
            assert!(std::time::Instant::now() < deadline, "等待 Opened 事件超时");
            std::thread::yield_now();
        }
    }

    fn wait_for_event<F>(
        handle: &SessionHandle,
        timeout: std::time::Duration,
        mut predicate: F,
    ) -> SessionEvent
    where
        F: FnMut(&SessionEvent) -> bool,
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            for event in handle.drain_events() {
                if predicate(&event) {
                    return event;
                }
            }
            assert!(std::time::Instant::now() < deadline, "等待会话事件超时");
            std::thread::yield_now();
        }
    }

    fn take_update_request(rx: &Receiver<SessionMessage>) -> (WindowId, WindowAttributes, u64) {
        match rx.try_recv().expect("更新请求") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::Update {
                    id,
                    attributes,
                    token,
                } => (id, attributes, token),
                other => panic!("期望 Update 请求，实际为 {other:?}"),
            },
            _ => panic!("不应收到非 Request 消息"),
        }
    }

    fn window_snapshot(handle: &SessionHandle, id: WindowId) -> WindowAttributeSnapshot {
        handle
            .attributes_by_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&id)
            .cloned()
            .expect("window snapshot")
    }

    fn noop_factory() -> SessionWindowFactory {
        Box::new(|_id, _options, _session| {
            (
                Box::new(NoopHost) as Box<dyn Host>,
                UiTree::new(Box::new(NoopWidget)),
            )
        })
    }

    fn noop_try_factory() -> TrySessionWindowFactory {
        try_session_factory(noop_factory())
    }

    #[test]
    fn window_ids_are_unique_and_not_reused() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let a = handle.open(Options::default()).expect("open a");
        let b = handle.open(Options::default()).expect("open b");
        assert!(a.get() < b.get());
        assert_ne!(a, b);
    }

    #[test]
    fn empty_initial_public_entry_point_remains_a_noop() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };

        run_with_spawner(&mut spawner, Vec::new(), noop_factory())
            .expect("空 initial 的旧入口必须直接成功返回");
        assert!(matches!(session_rx.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn window_id_exhaustion_is_sticky_and_never_reuses_ids() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::with_next_id(tx, Arc::new(AtomicU64::new(u64::MAX)));

        let last = handle.open(Options::default()).expect("最后一个 id");
        assert_eq!(last.get(), u64::MAX);
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::InvalidWindow(id)) if id.get() == 0
        ));
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::InvalidWindow(id)) if id.get() == 0
        ));
    }

    #[test]
    fn dynamic_close_ends_session_and_exposes_events() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let make: SessionWindowFactory = Box::new(|_id, _options, _session| {
            (
                Box::new(NoopHost) as Box<dyn Host>,
                UiTree::new(Box::new(NoopWidget)),
            )
        });
        let worker = std::thread::spawn(move || {
            run_with_spawner(&mut spawner, vec![Options::default()], make)
        });
        let handle = session_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("fake spawner must publish the session handle");
        let second = handle.open(Options::default()).expect("open second");
        handle.close(second).expect("close second");
        let first = handle
            .drain_events()
            .iter()
            .find_map(|event| match event {
                SessionEvent::Opened { id } => Some(*id),
                _ => None,
            })
            .expect("first opened event");
        handle.close(first).expect("close first");
        worker
            .join()
            .expect("session worker")
            .expect("session should close cleanly");
        let ended: Vec<_> = handle
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![None], "正常会话必须恰好记录一次 Ended");
    }

    #[test]
    fn quit_closes_live_windows_and_rejects_late_open() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let make: SessionWindowFactory = Box::new(|_id, _options, _session| {
            (
                Box::new(NoopHost) as Box<dyn Host>,
                UiTree::new(Box::new(NoopWidget)),
            )
        });
        let worker = std::thread::spawn(move || {
            run_with_spawner(
                &mut spawner,
                vec![Options::default(), Options::default()],
                make,
            )
        });
        let handle = session_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("fake spawner must publish the session handle");

        handle.quit().expect("quit request");
        let late = handle.open(Options::default());
        worker
            .join()
            .expect("session worker")
            .expect("quit should close both windows cleanly");

        let events = handle.drain_events();
        match late {
            Ok(late) => assert!(
                events.iter().any(
                    |event| matches!(event, SessionEvent::OpenFailed { id, .. } if *id == late)
                ),
                "quit 后已接受的 open 必须产生 OpenFailed：{events:?}"
            ),
            Err(SessionError::Closed) => {}
            Err(error) => panic!("收尾期 open 只能 Closed 或完成握手，实际为 {error:?}"),
        }
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            2,
            "quit 必须关闭两个存活窗口：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Ended { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn vetoed_quit_allows_subsequent_open() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = VetoOnceSpawner {
            sessions: session_tx,
            vetoed: Arc::new(AtomicBool::new(false)),
        };
        let worker = std::thread::spawn(move || {
            run_with_spawner(&mut spawner, vec![Options::default()], noop_factory())
        });
        let handle = session_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("fake spawner must publish the session handle");
        let first = wait_for_opened(&handle);

        handle.quit().expect("quit request");
        wait_for_event(
            &handle,
            std::time::Duration::from_secs(1),
            |event| matches!(event, SessionEvent::CloseVetoed { id } if *id == first),
        );

        let second = handle
            .open(Options::default())
            .expect("已被否决的 quit 不应关闭 open gate");
        let opened = wait_for_opened(&handle);
        assert_eq!(
            opened, second,
            "否决 quit 后的 open 必须真正产生 Opened 事件"
        );

        handle.close(first).expect("close vetoing window");
        handle.close(second).expect("close reopened window");
        worker
            .join()
            .expect("session worker")
            .expect("veto 后正常关闭两个窗口应成功");

        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            2,
            "两个窗口都必须恰好关闭一次：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Ended { .. }))
                .count(),
            1,
            "会话必须恰好结束一次：{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::OpenFailed { id, .. } if *id == second)),
            "否决后的 open 不得再产生 OpenFailed：{events:?}"
        );
    }

    #[test]
    fn unvetoed_quit_does_not_allow_session_revival() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx.clone());
        let observer = handle.clone();
        let (session_tx, _session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let mut coordinator = Coordinator {
            spawner: &mut spawner,
            make: Arc::new(Mutex::new(noop_try_factory())),
            tx,
            handle,
            live: HashMap::new(),
            threads: HashMap::new(),
            errors: Vec::new(),
            quitting: false,
            quit_generation: 0,
        };

        let first = WindowId::from_raw(1).expect("非零 id");
        coordinator.spawn(first, Options::default());
        assert_eq!(coordinator.live.len(), 1);

        let second = WindowId::from_raw(2).expect("非零 id");
        coordinator.request(WindowRequest::Quit);
        assert!(coordinator.quitting);
        coordinator.spawn(second, Options::default());
        assert_eq!(
            coordinator.live.len(),
            1,
            "没有被否决的 quit 不得因后续 open 而复活"
        );

        let events = observer.drain_events();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::OpenFailed { id, .. } if *id == second)),
            "quit 后提交的 open 必须报告 OpenFailed：{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::Opened { id } if *id == second)),
            "quit 后不得产生新的 Opened：{events:?}"
        );

        coordinator.finish().expect("finish cleanup");
    }

    #[test]
    fn ordinary_close_veto_after_quit_started_does_not_clear_quit() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx.clone());
        let observer = handle.clone();
        let (controls_tx, controls_rx) = mpsc::channel();
        let mut spawner = CapturingSpawner {
            controls: controls_tx,
        };
        let mut coordinator = capture_coordinator(&mut spawner, tx, handle);

        let first = WindowId::from_raw(1).expect("非零 id");
        coordinator.spawn(first, Options::default());
        let mut control = controls_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("spawner 必须交付控制接收端");
        let _ = observer.drain_events();

        // 窗口已经 poll 到普通 Close，但 Host 尚未裁决。
        coordinator.request(WindowRequest::Close(first));
        let (action, token) = control
            .poll_control_with_token()
            .expect("普通 Close 应进入控制队列");
        assert_eq!(action, WindowControlAction::Close);
        let ordinary_token = token.expect("普通 Close 必须带 token");

        // 此刻协调器才处理 quit；若普通 Close 的否决被误当成 quit 否决，
        // 下面的 open 会被错误接受。
        coordinator.request(WindowRequest::Quit);
        assert!(coordinator.quitting);
        control.record_close_vetoed_with_tokens(&[ordinary_token]);
        coordinator.drain_pending(&rx);

        let second = WindowId::from_raw(2).expect("非零 id");
        coordinator.spawn(second, Options::default());
        assert_eq!(
            coordinator.live.len(),
            1,
            "普通 Close 的否决不得清除当前 quit"
        );

        let events = observer.drain_events();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::CloseVetoed { id } if *id == first)),
            "普通 Close 的否决仍必须记录 CloseVetoed：{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::OpenFailed { id, .. } if *id == second)),
            "quit 仍锁存时 open 必须报告 OpenFailed：{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::Opened { id } if *id == second)),
            "普通 Close 的否决不得授权新的 Opened：{events:?}"
        );

        coordinator.finish().expect("finish cleanup");
    }

    #[test]
    fn older_quit_veto_does_not_clear_new_quit() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx.clone());
        let observer = handle.clone();
        let (controls_tx, controls_rx) = mpsc::channel();
        let mut spawner = CapturingSpawner {
            controls: controls_tx,
        };
        let mut coordinator = capture_coordinator(&mut spawner, tx, handle);

        let first = WindowId::from_raw(1).expect("非零 id");
        coordinator.spawn(first, Options::default());
        let mut control = controls_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("spawner 必须交付控制接收端");
        let _ = observer.drain_events();

        coordinator.request(WindowRequest::Quit);
        let (_, old_token) = control
            .poll_control_with_token()
            .expect("第一次 quit 的 Close");
        let old_token = old_token.expect("第一次 quit Close 必须带 token");
        coordinator.request(WindowRequest::Quit);
        let (_, new_token) = control
            .poll_control_with_token()
            .expect("第二次 quit 的 Close");
        let new_token = new_token.expect("第二次 quit Close 必须带 token");
        assert_ne!(old_token, new_token, "两次 quit 的 Close token 必须不同");

        let second = WindowId::from_raw(2).expect("非零 id");
        control.record_close_vetoed_with_tokens(&[old_token]);
        coordinator.drain_pending(&rx);
        assert!(coordinator.quitting, "旧 quit 的否决不得清除新 quit");
        coordinator.spawn(second, Options::default());
        assert_eq!(coordinator.live.len(), 1);

        control.record_close_vetoed_with_tokens(&[new_token]);
        coordinator.drain_pending(&rx);
        assert!(!coordinator.quitting, "当前 quit 的否决必须清除锁存");
        coordinator.spawn(second, Options::default());
        assert_eq!(coordinator.live.len(), 2, "当前 quit 被否决后允许新开窗");

        let events = observer.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::CloseVetoed { .. }))
                .count(),
            2,
            "两次否决必须各记录一次 CloseVetoed：{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::Opened { id } if *id == second)),
            "当前 quit 被否决后必须产生 Opened：{events:?}"
        );

        coordinator.finish().expect("finish cleanup");
    }

    #[test]
    fn close_vetoed_precedes_opened_authorized_by_it() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx.clone());
        let observer = handle.clone();
        let (controls_tx, controls_rx) = mpsc::channel();
        let mut spawner = CapturingSpawner {
            controls: controls_tx,
        };
        let mut coordinator = capture_coordinator(&mut spawner, tx, handle);

        let first = WindowId::from_raw(1).expect("非零 id");
        coordinator.spawn(first, Options::default());
        let mut control = controls_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("spawner 必须交付控制接收端");
        let _ = observer.drain_events();

        coordinator.request(WindowRequest::Quit);
        let (_, token) = control
            .poll_control_with_token()
            .expect("quit Close 应进入控制队列");
        let token = token.expect("quit Close 必须带 token");
        control.record_close_vetoed_with_tokens(&[token]);

        // 确定性暂停：内部消息已入队，但协调器尚未处理；公开事件不得提前出现。
        assert!(
            !observer
                .drain_events()
                .iter()
                .any(|event| matches!(event, SessionEvent::CloseVetoed { .. })),
            "协调器处理 veto 前不得记录 CloseVetoed"
        );

        coordinator.drain_pending(&rx);
        let veto_events = observer.drain_events();
        assert!(
            veto_events
                .iter()
                .any(|event| matches!(event, SessionEvent::CloseVetoed { id } if *id == first)),
            "处理 veto 时必须先记录 CloseVetoed：{veto_events:?}"
        );

        let second = WindowId::from_raw(2).expect("非零 id");
        coordinator.spawn(second, Options::default());
        let open_events = observer.drain_events();
        assert!(
            open_events
                .iter()
                .any(|event| matches!(event, SessionEvent::Opened { id } if *id == second)),
            "被否决的 quit 授权的新窗口必须产生 Opened：{open_events:?}"
        );

        let mut ordered = veto_events;
        ordered.extend(open_events);
        let veto_pos = ordered
            .iter()
            .position(|event| matches!(event, SessionEvent::CloseVetoed { id } if *id == first))
            .expect("CloseVetoed 事件");
        let open_pos = ordered
            .iter()
            .position(|event| matches!(event, SessionEvent::Opened { id } if *id == second))
            .expect("Opened 事件");
        assert!(
            veto_pos < open_pos,
            "CloseVetoed 必须先于由它授权的 Opened：{ordered:?}"
        );

        coordinator.finish().expect("finish cleanup");
    }

    #[test]
    fn event_queue_is_bounded_and_drops_oldest() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);

        for raw in 1..=257 {
            handle.record(SessionEvent::Opened {
                id: WindowId::from_raw(raw).expect("非零 id"),
            });
        }
        let events = handle.drain_events();
        assert_eq!(events.len(), 256);
        assert_eq!(handle.dropped_events(), 1);
        assert!(matches!(
            events.first(),
            Some(SessionEvent::Opened { id }) if id.get() == 2
        ));
        assert!(matches!(
            events.last(),
            Some(SessionEvent::Opened { id }) if id.get() == 257
        ));
    }

    #[test]
    fn session_control_receiver_records_focus_failure_with_its_window_id() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(7).expect("非零 id");
        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());

        control.record_focus_failure("平台拒绝聚焦".to_string());

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::FocusFailed { id: event_id, error }]
                    if *event_id == id && error == "平台拒绝聚焦"
            ),
            "控制源必须把平台错误写成带 WindowId 的 FocusFailed：{events:?}"
        );
    }

    #[test]
    fn update_window_validates_synchronously_and_routes_increment() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(11).expect("非零 id");
        let attributes = WindowAttributes::new().with_min_size(320, 200);

        handle
            .update_window(id, attributes)
            .expect("合法属性必须入队");
        match rx.try_recv().expect("更新请求") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::Update {
                    id: request_id,
                    attributes: request_attributes,
                    token,
                } => {
                    assert_eq!(request_id, id);
                    assert_eq!(request_attributes, attributes);
                    assert_ne!(token, 0, "内部更新 token 不能为 0");
                }
                other => panic!("期望 Update 请求，实际为 {other:?}"),
            },
            _ => panic!("不应收到非 Request 消息"),
        }

        let invalid = WindowAttributes::new()
            .with_min_size(900, 200)
            .with_max_size(800, 600);
        let error = handle
            .update_window(id, invalid)
            .expect_err("非法 min/max 必须同步失败");
        assert!(matches!(
            error,
            SessionError::InvalidWindowAttributes(ref message)
                if message.contains("min_size")
        ));
        assert!(rx.try_recv().is_err(), "非法属性不得写入会话请求通道");
    }

    #[test]
    fn update_window_rejects_constraint_conflict_across_two_updates() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = handle.open(Options::default()).expect("open window");
        match rx.try_recv().expect("open request") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::Open { id: opened, .. } => assert_eq!(opened, id),
                other => panic!("期望 Open，实际为 {other:?}"),
            },
            _ => panic!("不应收到非 Request 消息"),
        }

        let first = WindowAttributes::new().with_max_size(800, 600);
        handle.update_window(id, first).expect("第一次更新本身合法");
        match rx.try_recv().expect("first update request") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::Update {
                    id: updated,
                    attributes,
                    ..
                } => {
                    assert_eq!(updated, id);
                    assert_eq!(attributes, first);
                }
                other => panic!("期望 Update，实际为 {other:?}"),
            },
            _ => panic!("不应收到非 Request 消息"),
        }

        let second = WindowAttributes::new().with_min_size(900, 200);
        let error = handle
            .update_window(id, second)
            .expect_err("与已提交 max_size 冲突的第二次更新必须同步失败");
        assert!(matches!(
            error,
            SessionError::InvalidWindowAttributes(ref message)
                if message.contains("min_size") && message.contains("max_size")
        ));
        assert!(
            rx.try_recv().is_err(),
            "跨请求冲突不得把第二次 Update 写入会话请求通道"
        );
    }

    #[test]
    fn update_before_open_is_spawned_preserves_the_latest_snapshot() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let initial = Options::new("initial", 800, 600)
            .with_window_attributes(WindowAttributes::new().with_max_size(1200, 900));
        let id = handle.open(initial.clone()).expect("open window");

        let update = WindowAttributes::new().with_max_size(1000, 800);
        handle
            .update_window(id, update)
            .expect("update must be valid before coordinator processes Open");

        let (session_tx, _session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        coordinator.spawn(id, initial);

        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.projected().max_size(),
            Some(crate::WindowSize::new(1000, 800)),
            "协调器处理 Open 不得覆盖已排队的运行期更新"
        );
        assert_eq!(
            snapshot.confirmed.max_size(),
            Some(crate::WindowSize::new(1200, 900)),
            "未确认更新不得提前改写 confirmed 快照"
        );
    }

    #[test]
    fn session_control_receiver_records_window_update_failure() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(12).expect("非零 id");
        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());

        control.record_window_update_failure("平台拒绝更新".to_string());

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::WindowUpdateFailed { id: event_id, error }]
                    if *event_id == id && error == "平台拒绝更新"
            ),
            "控制源必须把平台错误写成带 WindowId 的 WindowUpdateFailed：{events:?}"
        );
    }

    #[test]
    fn closed_session_reports_closed_before_argument_validation() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        handle.mark_closed();

        let invalid = WindowAttributes::new()
            .with_min_size(900, 200)
            .with_max_size(800, 600);
        let id = WindowId::from_raw(1).expect("非零 id");
        assert!(matches!(
            handle.open(Options::default().with_window_attributes(invalid)),
            Err(SessionError::Closed)
        ));
        assert!(matches!(
            handle.update_window(id, invalid),
            Err(SessionError::Closed)
        ));
        assert!(matches!(handle.close(id), Err(SessionError::Closed)));
        assert!(matches!(handle.focus(id), Err(SessionError::Closed)));
        assert!(matches!(handle.quit(), Err(SessionError::Closed)));
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "关闭后的请求不得进入无人消费的会话队列"
        );
    }

    #[test]
    fn dropping_control_receiver_reports_unconsumed_window_update() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(21).expect("非零 id");
        let initial = WindowAttributes::new().with_max_size(1200, 900);
        handle.remember_window_attributes(id, initial);

        let update = WindowAttributes::new().with_max_size(800, 600);
        handle
            .update_window(id, update)
            .expect("更新应先进入 pending");
        let (_, _, token) = take_update_request(&rx);

        let (control_tx, control) = WindowControlSender::pair(id, handle.clone());
        assert!(control_tx.send(WindowControlAction::ApplyWindowAttributes {
            attributes: update,
            token,
        }));
        drop(control);

        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.confirmed.max_size(),
            Some(crate::WindowSize::new(1200, 900)),
            "未消费的更新不得推进 confirmed"
        );
        assert!(snapshot.pending.is_empty());
        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::WindowUpdateFailed { id: event_id, error }]
                    if *event_id == id && error.contains("未应用")
            ),
            "窗口线程退出前未消费的属性更新必须回写 WindowUpdateFailed：{events:?}"
        );
    }

    #[test]
    fn failed_window_update_restores_confirmed_snapshot_and_accepts_next_valid_update() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let initial = Options::new("attrs", 640, 480)
            .with_window_attributes(WindowAttributes::new().with_max_size(1200, 900));
        let id = handle.open(initial).expect("open window");
        assert!(matches!(
            rx.try_recv().expect("open request"),
            SessionMessage::Request(_)
        ));

        let failed_update = WindowAttributes::new().with_max_size(800, 600);
        handle
            .update_window(id, failed_update)
            .expect("first update must be queued");
        let (request_id, request_attributes, token) = take_update_request(&rx);
        assert_eq!(request_id, id);
        assert_eq!(request_attributes, failed_update);

        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());
        control.record_window_update_failure_with_token(token, "平台拒绝更新".to_string());
        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.confirmed.max_size(),
            Some(crate::WindowSize::new(1200, 900)),
            "失败更新必须回退到已确认快照"
        );
        assert!(snapshot.pending.is_empty(), "失败更新不得留在 pending");

        // 如果失败的 max=800 被错误保留，这条 min=1100 会被同步拒绝。
        let next = WindowAttributes::new().with_min_size(1100, 700);
        handle
            .update_window(id, next)
            .expect("失败回退后的合法更新必须仍可提交");
        let (_, _, next_token) = take_update_request(&rx);
        control.record_window_update_success(next_token);

        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.confirmed.min_size(),
            Some(crate::WindowSize::new(1100, 700))
        );
        assert_eq!(
            snapshot.confirmed.max_size(),
            Some(crate::WindowSize::new(1200, 900))
        );
        assert!(snapshot.pending.is_empty());
        assert!(matches!(
            handle.drain_events().as_slice(),
            [SessionEvent::WindowUpdateFailed { id: event_id, .. }] if *event_id == id
        ));
    }

    #[test]
    fn out_of_order_success_then_failure_does_not_rollback_later_update() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = handle.open(Options::default()).expect("open window");
        assert!(matches!(
            rx.try_recv().expect("open request"),
            SessionMessage::Request(_)
        ));

        let first = WindowAttributes::new().with_max_size(1000, 800);
        handle
            .update_window(id, first)
            .expect("first update must be queued");
        let (_, _, first_token) = take_update_request(&rx);
        let second = WindowAttributes::new().with_min_size(900, 600);
        handle
            .update_window(id, second)
            .expect("second update must validate against first pending update");
        let (_, _, second_token) = take_update_request(&rx);

        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());
        // 成功回调先到：第二个更新仍不能越过第一个未确认更新推进 confirmed。
        control.record_window_update_success(second_token);
        let snapshot = window_snapshot(&handle, id);
        assert_eq!(snapshot.confirmed, WindowAttributes::default());
        assert_eq!(snapshot.pending.len(), 2);

        // 第一个失败后，第二个已经成功，必须被推进而不是一起回滚。
        control.record_window_update_failure_with_token(first_token, "first failed".to_string());
        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.confirmed.min_size(),
            Some(crate::WindowSize::new(900, 600))
        );
        assert_eq!(snapshot.confirmed.max_size(), None);
        assert!(snapshot.pending.is_empty());
    }

    #[test]
    fn later_failed_update_does_not_persist_in_confirmed_snapshot() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let initial = Options::new("attrs", 640, 480)
            .with_window_attributes(WindowAttributes::new().with_max_size(1200, 900));
        let id = handle.open(initial).expect("open window");
        assert!(matches!(
            rx.try_recv().expect("open request"),
            SessionMessage::Request(_)
        ));
        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());

        let first = WindowAttributes::new().with_max_size(1000, 800);
        handle
            .update_window(id, first)
            .expect("first update must be queued");
        let (_, _, first_token) = take_update_request(&rx);
        control.record_window_update_success(first_token);

        let failed = WindowAttributes::new().with_max_size(800, 600);
        handle
            .update_window(id, failed)
            .expect("second update must be queued");
        let (_, _, failed_token) = take_update_request(&rx);
        control.record_window_update_failure_with_token(failed_token, "second failed".to_string());

        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.confirmed.max_size(),
            Some(crate::WindowSize::new(1000, 800)),
            "后续失败更新不得覆盖此前已成功确认的 max"
        );
        let next = WindowAttributes::new().with_min_size(900, 700);
        handle
            .update_window(id, next)
            .expect("基于已确认 max=1000 的更新必须仍可提交");
        let (_, _, _next_token) = take_update_request(&rx);
    }

    #[test]
    fn failed_enqueue_removes_pending_update_from_projection() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = handle.open(Options::default()).expect("open window");
        assert!(matches!(
            rx.try_recv().expect("open request"),
            SessionMessage::Request(_)
        ));
        drop(rx);

        assert!(matches!(
            handle.update_window(id, WindowAttributes::new().with_max_size(800, 600)),
            Err(SessionError::Closed)
        ));
        let snapshot = window_snapshot(&handle, id);
        assert_eq!(snapshot.confirmed, WindowAttributes::default());
        assert!(
            snapshot.pending.is_empty(),
            "入队失败后不得留下乐观 pending 更新"
        );
    }

    #[test]
    fn update_window_routes_explicit_clear_request() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(13).expect("非零 id");
        let attributes = WindowAttributes::new()
            .clear_position()
            .clear_min_size()
            .clear_max_size();

        handle
            .update_window(id, attributes)
            .expect("清除请求必须入队");
        match rx.try_recv().expect("清除请求") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::Update {
                    id: request_id,
                    attributes: request_attributes,
                    ..
                } => {
                    assert_eq!(request_id, id);
                    assert_eq!(request_attributes, attributes);
                    assert!(request_attributes.clears_position());
                    assert!(request_attributes.clears_min_size());
                    assert!(request_attributes.clears_max_size());
                }
                other => panic!("期望 Update 请求，实际为 {other:?}"),
            },
            _ => panic!("不应收到非 Request 消息"),
        }
    }

    #[test]
    fn session_control_receiver_records_close_veto_with_its_window_id() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(8).expect("非零 id");
        let (_control_tx, mut control) = WindowControlSender::pair(id, handle.clone());

        control.record_close_vetoed();

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::CloseVetoed { id: event_id }] if *event_id == id
            ),
            "控制源必须记录带 WindowId 的 CloseVetoed：{events:?}"
        );
    }

    #[test]
    fn control_receiver_drop_rejects_late_send_and_reports_queued_focus() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(409).expect("非零 id");
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());

        assert!(
            control_tx.send(WindowControlAction::Focus),
            "聚焦请求应先进入控制队列"
        );
        drop(control_rx);
        assert!(
            !control_tx.send(WindowControlAction::Focus),
            "接收端排空并关闭后，迟到的发送必须失败，不能成功入队后丢失"
        );

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::FocusFailed { id: event_id, error }]
                    if *event_id == id && error.contains("窗口线程已退出")
            ),
            "接收端退出时必须把已排队的 Focus 回写为 FocusFailed：{events:?}"
        );
    }

    #[test]
    fn set_window_state_request_routes_target_state() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(412).expect("非零 id");

        handle
            .set_window_state(id, WindowState::Maximized)
            .expect("状态切换请求必须入队");

        match rx.try_recv().expect("状态切换请求") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::SetState {
                    id: request_id,
                    state,
                } => {
                    assert_eq!(request_id, id);
                    assert_eq!(state, WindowState::Maximized);
                }
                other => panic!("期望 SetState，实际为 {other:?}"),
            },
            _ => panic!("不应收到非 Request 消息"),
        }
    }

    #[test]
    fn set_window_state_of_missing_window_reports_failure() {
        let (session_tx, _session_rx) = mpsc::channel();
        let handle = SessionHandle::new(session_tx);
        let (spawn_tx, _spawn_rx) = mpsc::channel();
        let mut spawner = FakeSpawner { sessions: spawn_tx };
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        let missing = WindowId::from_raw(413).expect("非零 id");

        coordinator.request(WindowRequest::SetState {
            id: missing,
            state: WindowState::Minimized,
        });

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::WindowStateFailed { id, state, error }]
                    if *id == missing
                        && *state == WindowState::Minimized
                        && error.contains("不存在")
            ),
            "不存在的窗口不能被静默吞掉：{events:?}"
        );
    }

    #[test]
    fn queued_state_change_survives_receiver_drop_as_failure() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(414).expect("非零 id");
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());

        assert!(
            control_tx.send(WindowControlAction::SetState(WindowState::Normal)),
            "状态切换请求应先进入控制队列"
        );
        drop(control_rx);

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::WindowStateFailed { id: event_id, state, error }]
                    if *event_id == id
                        && *state == WindowState::Normal
                        && error.contains("窗口线程已退出")
            ),
            "接收端退出时必须把已排队的 SetState 回写为 WindowStateFailed：{events:?}"
        );
    }

    #[test]
    fn queued_close_survives_receiver_drop_as_close_failed() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(415).expect("非零 id");
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());

        assert!(
            control_tx.send(WindowControlAction::Close),
            "关闭请求应先进入控制队列"
        );
        drop(control_rx);

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::CloseFailed { id: event_id, error }]
                    if *event_id == id && error.contains("窗口线程已退出")
            ),
            "接收端退出时必须把已排队的 Close 回写为 CloseFailed：{events:?}"
        );
    }

    #[test]
    fn abort_only_receiver_drop_records_no_close_failure() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(416).expect("非零 id");
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());

        assert!(
            control_tx.send(WindowControlAction::Abort),
            "Abort 应先进入控制队列"
        );
        drop(control_rx);

        assert!(
            handle.drain_events().is_empty(),
            "内部 Abort 不代表外部关闭请求，不应产生 CloseFailed"
        );
    }

    #[test]
    fn close_before_abort_reports_exactly_one_close_failure_on_receiver_drop() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let id = WindowId::from_raw(417).expect("非零 id");
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());

        assert!(control_tx.send(WindowControlAction::Close));
        assert!(control_tx.send(WindowControlAction::Abort));
        drop(control_rx);

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::CloseFailed { id: event_id, .. }] if *event_id == id
            ),
            "Close+Abort 同批丢弃时只能为一个已入队 Close 回报一次失败：{events:?}"
        );
    }

    fn test_coordinator<'a>(
        spawner: &'a mut FakeSpawner,
        handle: SessionHandle,
    ) -> Coordinator<'a, FakeSpawner> {
        let (tx, _rx) = mpsc::channel();
        Coordinator {
            spawner,
            make: Arc::new(Mutex::new(noop_try_factory())),
            tx,
            handle,
            live: HashMap::new(),
            threads: HashMap::new(),
            errors: Vec::new(),
            quitting: false,
            quit_generation: 0,
        }
    }

    fn capture_coordinator<'a>(
        spawner: &'a mut CapturingSpawner,
        tx: Sender<SessionMessage>,
        handle: SessionHandle,
    ) -> Coordinator<'a, CapturingSpawner> {
        Coordinator {
            spawner,
            make: Arc::new(Mutex::new(noop_try_factory())),
            tx,
            handle,
            live: HashMap::new(),
            threads: HashMap::new(),
            errors: Vec::new(),
            quitting: false,
            quit_generation: 0,
        }
    }

    #[test]
    fn close_of_missing_window_records_close_failed() {
        let (session_tx, _session_rx) = mpsc::channel();
        let handle = SessionHandle::new(session_tx);
        let (spawn_tx, _spawn_rx) = mpsc::channel();
        let mut spawner = FakeSpawner { sessions: spawn_tx };
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        let missing = WindowId::from_raw(404).expect("非零 id");

        coordinator.request(WindowRequest::Close(missing));

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::CloseFailed { id, error }]
                    if *id == missing && error.contains("不存在")
            ),
            "关闭不存在的窗口必须同步进入会话事件队列：{events:?}"
        );
    }

    #[test]
    fn close_with_disconnected_control_receiver_records_close_failed() {
        let (session_tx, _session_rx) = mpsc::channel();
        let handle = SessionHandle::new(session_tx);
        let (spawn_tx, _spawn_rx) = mpsc::channel();
        let mut spawner = FakeSpawner { sessions: spawn_tx };
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        let id = WindowId::from_raw(405).expect("非零 id");
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());
        drop(control_rx);
        coordinator.live.insert(id, control_tx);

        coordinator.request(WindowRequest::Close(id));

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::CloseFailed { id: event_id, error }]
                    if *event_id == id && error.contains("控制通道已关闭")
            ),
            "控制接收端断开时 close 不能被静默吞掉：{events:?}"
        );
    }

    #[test]
    fn undeliverable_window_update_rolls_back_confirmed_snapshot() {
        let (session_tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(session_tx);
        let id = WindowId::from_raw(407).expect("非零 id");
        let initial = WindowAttributes::new().with_max_size(1200, 900);
        handle.remember_window_attributes(id, initial);
        let update = WindowAttributes::new().with_max_size(800, 600);
        handle
            .update_window(id, update)
            .expect("更新先进入会话 pending");
        let (_, _, token) = take_update_request(&rx);

        let (spawn_tx, _spawn_rx) = mpsc::channel();
        let mut spawner = FakeSpawner { sessions: spawn_tx };
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        let (control_tx, control_rx) = WindowControlSender::pair(id, handle.clone());
        drop(control_rx);
        coordinator.live.insert(id, control_tx);

        coordinator.request(WindowRequest::Update {
            id,
            attributes: update,
            token,
        });

        let snapshot = window_snapshot(&handle, id);
        assert_eq!(
            snapshot.confirmed.max_size(),
            Some(crate::WindowSize::new(1200, 900))
        );
        assert!(
            snapshot.pending.is_empty(),
            "控制通道断开时必须回退对应 pending 更新"
        );
        assert!(matches!(
            handle.drain_events().as_slice(),
            [SessionEvent::WindowUpdateFailed { id: event_id, error }]
                if *event_id == id && error.contains("控制通道已关闭")
        ));
    }

    #[test]
    fn close_after_window_exited_records_close_failed() {
        let (session_tx, _session_rx) = mpsc::channel();
        let handle = SessionHandle::new(session_tx);
        let (spawn_tx, _spawn_rx) = mpsc::channel();
        let mut spawner = FakeSpawner { sessions: spawn_tx };
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        let id = WindowId::from_raw(406).expect("非零 id");
        let (control_tx, _control_rx) = WindowControlSender::pair(id, handle.clone());
        coordinator.live.insert(id, control_tx);
        coordinator.exited(id, Ok(()));
        assert!(matches!(
            handle.drain_events().as_slice(),
            [SessionEvent::Closed { id: event_id, error: None }] if *event_id == id
        ));

        coordinator.request(WindowRequest::Close(id));

        let events = handle.drain_events();
        assert!(
            matches!(
                events.as_slice(),
                [SessionEvent::CloseFailed { id: event_id, error }]
                    if *event_id == id && error.contains("已经关闭")
            ),
            "关闭已经结束的窗口不能被静默吞掉：{events:?}"
        );
    }

    #[test]
    fn accepting_gate_rejects_new_requests_without_losing_accepted_ones() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx);
        let accepted = handle.open(Options::default()).expect("会话开始时 open");

        handle.set_accepting(false);
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::Closed)
        ));
        handle
            .close(accepted)
            .expect("close 不受 accepting gate 限制");
        handle
            .focus(accepted)
            .expect("focus 不受 accepting gate 限制");
        handle.quit().expect("quit 不受 accepting gate 限制");
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::Closed)
        ));

        match rx.try_recv().expect("已接受的请求必须仍在队列中") {
            SessionMessage::Request(request) => match *request {
                WindowRequest::Open { id, .. } => assert_eq!(id, accepted),
                other => panic!("期望 Open 请求，实际为 {other:?}"),
            },
            _ => panic!("队列中不应出现非 Request 消息"),
        }
        for expected in ["close", "focus", "quit"] {
            match rx.try_recv().expect("非 open 请求必须继续入队") {
                SessionMessage::Request(request) => match (*request, expected) {
                    (WindowRequest::Close(id), "close") => assert_eq!(id, accepted),
                    (WindowRequest::Focus(id), "focus") => assert_eq!(id, accepted),
                    (WindowRequest::Quit, "quit") => {}
                    (request, expected) => panic!("期望 {expected}，实际为 {request:?}"),
                },
                _ => panic!("队列中不应出现非 Request 消息"),
            }
        }
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

        handle.set_accepting(true);
        assert!(handle.open(Options::default()).is_ok());
        drop(rx);
        assert!(matches!(handle.close(accepted), Err(SessionError::Closed)));
        assert!(matches!(handle.focus(accepted), Err(SessionError::Closed)));
        assert!(matches!(handle.quit(), Err(SessionError::Closed)));
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::Closed)
        ));
    }

    #[test]
    fn ended_event_reports_the_same_error_after_joining_threads() {
        let (session_tx, session_rx) = mpsc::channel();
        let mut spawner = ErrorExitSpawner {
            sessions: session_tx,
            error: "窗口执行失败".to_string(),
        };
        let worker = std::thread::spawn(move || {
            run_with_spawner(&mut spawner, vec![Options::default()], noop_factory())
        });
        let handle = session_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("fake spawner must publish the session handle");
        let id = wait_for_opened(&handle);

        handle.close(id).expect("close failing window");
        let result = worker.join().expect("session worker");
        let expected = format!("窗口 {id}: 窗口执行失败");
        assert_eq!(result, Err(expected.clone()));

        let ended: Vec<_> = handle
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![Some(expected)]);
    }

    #[test]
    fn empty_initial_helper_opens_from_on_ready_and_reopens_gate() {
        let (session_tx, _session_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut spawner = FakeSpawner {
                sessions: session_tx,
            };
            run_with_spawner_with_handle(&mut spawner, Vec::new(), noop_factory(), move |handle| {
                ready_tx
                    .send(handle.clone())
                    .expect("publish session handle");
                handle
                    .open(Options::default())
                    .expect("callback must open the first window");
            })
        });
        let handle = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("on_ready must run for an empty initial session");
        let first = wait_for_opened(&handle);

        let second = handle
            .open(Options::default())
            .expect("drain 开出新窗口后必须重新打开 accepting gate");
        wait_for_opened(&handle);
        handle.close(first).expect("close first");
        handle.close(second).expect("close second");

        worker
            .join()
            .expect("session worker")
            .expect("empty-initial session should close cleanly");
        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            2,
            "两个动态窗口都必须产生 Closed：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Ended { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn empty_initial_callback_without_requests_ends_immediately() {
        let (session_tx, _session_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut spawner = FakeSpawner {
                sessions: session_tx,
            };
            let result = run_with_spawner_with_handle(
                &mut spawner,
                Vec::new(),
                noop_factory(),
                move |handle| {
                    ready_tx.send(handle).expect("publish session handle");
                },
            );
            let _ = done_tx.send(result);
        });

        let handle = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("empty-initial callback must run");
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("empty callback without requests must end immediately");
        worker.join().expect("session worker");
        result.expect("empty callback without requests must end cleanly");

        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Ended { .. }))
                .count(),
            1,
            "empty callback must produce one Ended: {events:?}"
        );
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, SessionEvent::Opened { .. })),
            "empty callback must not create a window: {events:?}"
        );
        assert!(matches!(
            handle.open(Options::default()),
            Err(SessionError::Closed)
        ));
    }

    #[test]
    fn coordinator_reclaims_threads_across_open_close_rounds() {
        let (tx, rx) = mpsc::channel();
        let handle = SessionHandle::new(tx.clone());
        let observer = handle.clone();
        let (session_tx, _session_rx) = mpsc::channel();
        let mut spawner = FakeSpawner {
            sessions: session_tx,
        };
        let mut coordinator = Coordinator {
            spawner: &mut spawner,
            make: Arc::new(Mutex::new(noop_try_factory())),
            tx,
            handle,
            live: HashMap::new(),
            threads: HashMap::new(),
            errors: Vec::new(),
            quitting: false,
            quit_generation: 0,
        };

        for raw in 1..=20 {
            let id = WindowId::from_raw(raw).expect("非零 id");
            coordinator.spawn(id, Options::default());
            assert_eq!(coordinator.threads.len(), 1);
            coordinator.request(WindowRequest::Close(id));

            let (exited, result) = match rx
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("窗口线程必须回报 Exited")
            {
                SessionMessage::Exited { id, result } => (id, result),
                _ => panic!("不应收到额外消息"),
            };
            coordinator.exited(exited, result);
            assert!(
                coordinator.threads.is_empty(),
                "第 {raw} 轮关闭后 JoinHandle 必须被移除并 join"
            );

            if raw == 1 {
                coordinator.exited(id, Ok(()));
            }
        }

        coordinator.finish().expect("20 轮会话应正常结束");
        let events = observer.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Opened { .. }))
                .count(),
            20
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            20,
            "重复 Exited 不得重复记录 Closed"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Ended { .. }))
                .count(),
            1
        );
        assert_eq!(observer.dropped_events(), 0);
    }

    #[test]
    fn quit_queued_during_empty_drain_is_not_rejected_or_lost() {
        let (_session_tx, _session_rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let worker = std::thread::spawn(move || {
            let mut spawner = BlockingFirstSpawner {
                sessions: _session_tx,
                entered: entered_tx,
                release: release_rx,
                blocked_once: false,
            };
            let result = run_with_spawner_with_handle(
                &mut spawner,
                Vec::new(),
                noop_factory(),
                move |handle| {
                    ready_tx
                        .send(handle.clone())
                        .expect("publish session handle");
                    handle
                        .open(Options::default())
                        .expect("callback must queue one open");
                },
            );
            let _ = done_tx.send(result);
        });

        let handle = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("callback must publish the handle");
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("empty drain must reach the blocked spawn");
        let quit = handle.quit();
        release_tx.send(()).expect("release blocked spawn");
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("drain-time quit must not hang the session");
        worker.join().expect("session worker");

        quit.expect("drain 期间 quit 必须继续入队，不能被 accepting gate 拒绝");
        assert!(result.is_ok(), "{result:?}");
        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            1,
            "drain 中入队的 quit 必须关闭刚开出的窗口：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter_map(|event| match event {
                    SessionEvent::Ended { error } => Some(error.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![None]
        );
    }

    #[test]
    fn callback_panic_with_empty_initial_and_no_requests_finishes() {
        let (session_tx, _session_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut spawner = FakeSpawner {
                sessions: session_tx,
            };
            // 空 initial 且 callback 没有任何请求时，收尾必须正常结束而不是等待窗口。
            let result = run_with_spawner_with_handle(
                &mut spawner,
                Vec::new(),
                noop_factory(),
                move |handle| {
                    ready_tx.send(handle).expect("publish session handle");
                    panic!("callback panic");
                },
            );
            let _ = done_tx.send(result);
        });

        let handle = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("callback must publish the handle before panicking");
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("empty callback panic must finish without hanging");
        worker.join().expect("session worker");

        let error = result.expect_err("callback panic must be reported");
        assert!(error.contains("on_ready panic: callback panic"), "{error}");
        let ended: Vec<_> = handle
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![Some(error)]);
        assert!(matches!(handle.quit(), Err(SessionError::Closed)));
    }

    #[test]
    fn callback_panic_closes_initial_windows_and_records_ended_once() {
        let (session_tx, _session_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut spawner = FakeSpawner {
                sessions: session_tx,
            };
            let result = run_with_spawner_with_handle(
                &mut spawner,
                vec![Options::default()],
                noop_factory(),
                move |handle| {
                    ready_tx.send(handle).expect("publish session handle");
                    panic!("callback panic after open");
                },
            );
            let _ = done_tx.send(result);
        });

        let handle = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("callback must publish the handle");
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("callback panic must close live windows and finish");
        worker.join().expect("session worker");

        let error = result.expect_err("callback panic must be reported");
        assert!(error.contains("on_ready panic: callback panic after open"));
        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            1,
            "panic 收口必须关闭 initial 窗口：{events:?}"
        );
        let ended: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![Some(error)]);
        assert!(matches!(handle.quit(), Err(SessionError::Closed)));
    }

    #[test]
    fn callback_panic_aborts_when_host_never_approves_close() {
        let (session_tx, _session_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut spawner = VetoingCloseSpawner {
                sessions: session_tx,
            };
            let result = run_with_spawner_with_handle(
                &mut spawner,
                vec![Options::default()],
                noop_factory(),
                move |handle| {
                    ready_tx.send(handle).expect("publish session handle");
                    panic!("callback panic with vetoing host");
                },
            );
            let _ = done_tx.send(result);
        });

        let handle = ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("callback must publish the handle");
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("Abort 必须绕过永不批准 Close 的 Host 并结束会话");
        worker.join().expect("session worker");

        let error = result.expect_err("callback panic must be reported");
        assert!(
            error.contains("on_ready panic: callback panic with vetoing host"),
            "{error}"
        );
        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { .. }))
                .count(),
            1,
            "Abort 必须关闭 initial 窗口：{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::CloseVetoed { .. })),
            "不可否决的 Abort 不得记录 CloseVetoed：{events:?}"
        );
        let ended: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![Some(error)]);
        assert!(matches!(handle.quit(), Err(SessionError::Closed)));
    }

    #[test]
    fn exited_consumes_all_join_handle_outcomes_without_duplicate_errors() {
        let (tx, _rx) = mpsc::channel();
        let handle = SessionHandle::new(tx.clone());
        let observer = handle.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let mut spawner = JoinOutcomeSpawner {
            outcomes: VecDeque::new(),
            started: started_tx,
        };
        let mut coordinator = Coordinator {
            spawner: &mut spawner,
            make: Arc::new(Mutex::new(noop_try_factory())),
            tx,
            handle,
            live: HashMap::new(),
            threads: HashMap::new(),
            errors: Vec::new(),
            quitting: false,
            quit_generation: 0,
        };
        let cases = [
            (JoinOutcome::Ok, Ok(()), None),
            (JoinOutcome::Error, Ok(()), Some("join-only-error")),
            (
                JoinOutcome::Panic,
                Ok(()),
                Some("窗口线程 panic：join handle panic"),
            ),
            (
                JoinOutcome::Panic,
                Err("reported-before-panic".to_string()),
                Some("reported-before-panic"),
            ),
        ];

        for (offset, (outcome, message_result, expected)) in cases.into_iter().enumerate() {
            let id = WindowId::from_raw(offset as u64 + 1).expect("非零 id");
            coordinator.spawner.outcomes.push_back(outcome);
            coordinator.spawn(id, Options::default());
            started_rx
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("窗口线程必须通知已启动");
            coordinator.exited(id, message_result);

            let events = observer.drain_events();
            let closed = events
                .iter()
                .find_map(|event| match event {
                    SessionEvent::Closed {
                        id: closed_id,
                        error,
                    } if *closed_id == id => Some(error.clone()),
                    _ => None,
                })
                .expect("每个 Exited 必须记录 Closed");
            assert_eq!(closed.as_deref(), expected, "WindowId {id}");
        }

        let error = coordinator
            .finish()
            .expect_err("join 阶段补出的错误必须进入最终 Err");
        assert!(error.contains("WindowId(2): join-only-error"), "{error}");
        assert!(error.contains("WindowId(3): 窗口线程 panic"), "{error}");
        assert!(
            error.contains("WindowId(4): reported-before-panic"),
            "{error}"
        );
        assert_eq!(
            error.matches("窗口线程 panic").count(),
            1,
            "message 已 Err 时不得重复追加 join panic：{error}"
        );
        let ended: Vec<_> = observer
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Ended { error } => Some(error),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![Some(error)]);
    }

    #[test]
    fn finish_aborts_live_windows_before_joining() {
        let (session_tx, _session_rx) = mpsc::channel();
        let handle = SessionHandle::new(session_tx);
        let (spawn_tx, _spawn_rx) = mpsc::channel();
        let mut spawner = FakeSpawner { sessions: spawn_tx };
        let id = WindowId::from_raw(1).expect("非零 id");
        let mut coordinator = test_coordinator(&mut spawner, handle.clone());
        coordinator.spawn(id, Options::default());

        coordinator
            .finish()
            .expect("finish 必须先 Abort 存活窗口再 join，不能挂死");
        let events = handle.drain_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Closed { id: closed, .. } if *closed == id))
                .count(),
            1,
            "残留窗口必须产生一次 Closed：{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, SessionEvent::Ended { .. }))
                .count(),
            1,
            "结束路径必须仍恰好产生一次 Ended：{events:?}"
        );
    }
}
