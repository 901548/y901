//! 声明式应用层。
//!
//! 这一层把 retained-mode 的 [`Widget`] / [`UiTree`] 包装成更常见的
//! `App + Msg + Element` 结构：
//!
//! ```
//! use y901::app::{button, column, text, App, AppHost, Cx, Element};
//! use y901::runtime::Host;
//!
//! struct Counter {
//!     count: u32,
//! }
//!
//! enum Msg {
//!     Inc,
//! }
//!
//! impl App for Counter {
//!     type Msg = Msg;
//!
//!     fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>) {
//!         match msg {
//!             Msg::Inc => {
//!                 self.count += 1;
//!                 cx.request_redraw();
//!             }
//!         }
//!     }
//!
//!     fn view(&self) -> Element<Self::Msg> {
//!         column(vec![
//!             text(format!("计数：{}", self.count)),
//!             button("加一", || Msg::Inc),
//!         ])
//!     }
//! }
//!
//! let (mut host, mut tree) = AppHost::new(Counter { count: 0 });
//! let _ = (&mut host, &mut tree);
//! ```
//!
//! # v1 行为
//!
//! v1 在消息处理完成后默认重建整棵根树，并通过
//! `UiTree::save_widget_states` / `restore_widget_states` 迁移控件状态。
//! 焦点、输入框内部选区与滚动等状态按有效 ID 迁移；应用显式改写的受控 value
//! 优先于旧快照。控件自己打开的弹层（popup/overlay）不属于这组状态，重建时
//! 会被关闭。需要弹层的应用应暂时继续使用 retained-mode。
//! 只有明确不需要改变界面的消息才用 [`Cx::send_without_redraw`]。
//! 后台线程应通过 [`Cx::handle`] 取得 [`CxHandle`] 投递消息；外部队列有界，
//! 每条 `idle` 按预算处理，避免后台生产者无限占用 GUI 帧。
//!
//! # ID
//!
//! - 显式 [`Element::id`] 优先；
//! - 否则 [`Element::key`] 生成 `父路径#key`；key 中的 `%`、`#`、`/`
//!   会转义为 `%25`、`%23`、`%2F`，因此 `key("a/0")` 与“父 key `a` 的第 0 个
//!   子节点”不会碰撞；
//! - 否则按树路径生成 `app`、`app/0`、`app/0/1` 这类稳定 ID。
//!
//! 同一棵树内的有效 ID 必须唯一。按钮与可编辑控件的命令名使用有效 ID。
//! key 会在重建时按有效 ID 迁移控件状态；未设置 key 的列表项只按位置路径识别，
//! 重排后会串状态，v1 不保证这种场景。key 只在同一父路径下有效：把同一 key
//! 移到另一个父容器下会得到不同的有效 ID，不会继承旧状态。

use std::collections::HashMap;
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use y901_runtime::session::{SessionHandle, WindowId};
use y901_runtime::task::{JoinHandle, TaskRuntime, TaskSpawner};
use y901_ui::{
    Align, Axis, Command, Edges, EventResult, Flex, FlexItem, Json, Justify, Rect, RenderCtx,
    UiEvent, UiTree, Widget,
};
use y901_widgets::{
    Button, Checkbox, ComboBox, ListView, NumberInput, ProgressBar, RadioGroup, ScrollView, Slider,
    Spinner, Switch, Table, Tabs, TextArea, TextInput, TextLabel, TreeView,
};

pub use y901_runtime::task::{JoinError, TaskId};
pub use y901_ui::signal::{Signal, Subscription};
pub use y901_ui::state::State;

mod handle;

use self::handle::{lock_external, ExternalState};
pub use self::handle::{CxHandle, EXTERNAL_MESSAGE_BUDGET, EXTERNAL_MESSAGE_CAPACITY};

/// 声明式应用。
///
/// `update` 只修改业务状态；通过 [`Cx::send`] 投递消息时默认会在消息处理完后
/// 重建界面。只有明确不会影响 UI 的消息才用 [`Cx::send_without_redraw`]。
pub trait App: 'static {
    /// 应用消息类型。
    type Msg: 'static;

    /// 初始化应用。
    ///
    /// 在首棵 [`UiTree`] 构建前调用。这里发送的消息（以及 `update` 继续发送的
    /// follow-up）会先按轮处理完，再生成首帧界面。
    fn init(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// 运行时请求关闭窗口时审批。
    ///
    /// 返回 `true` 批准退出，返回 `false` 否决并继续运行。否决时可以修改状态、
    /// 发送消息或请求重绘；[`AppHost`] 会在同一帧同步处理这些消息并重建界面，
    /// 因此确认对话框可以立即出现。
    ///
    /// 不要在这里调用 [`Cx::request_exit`]：运行时已经处于关闭审批阶段，再次请求
    /// 会与下一帧形成重复审批。`AppHost` 会防御性清除本钩子内新设置的退出请求。
    fn on_close_request(&mut self, _cx: &mut Cx<Self::Msg>) -> bool {
        true
    }

    /// 操作系统会话即将结束时收到最终通知。
    ///
    /// 这是不可否决的收尾回调，运行时不会再执行一次 [`y901_runtime::Host::idle`]。
    /// 必须在这里同步保存业务状态、停止后台任务；不要依赖消息队列或下一次重绘。
    fn on_session_end(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// 窗口失去前台活动状态（例如切到其他应用、被最小化）。
    ///
    /// 若界面需要反映活动状态，请在钩子内调用 [`Cx::request_redraw`] 或投递消息。
    fn on_background(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// 窗口重新进入前台活动状态。
    fn on_foreground(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// 应用/窗口被挂起（系统休眠、浏览器页面隐藏等）。
    ///
    /// 挂起与前后台是独立状态轴；钩子内应停止非必要的定时刷新，但不要假设
    /// 进程一定存活，持久化仍应放在 [`App::on_session_end`] / [`App::on_shutdown`]。
    fn on_suspend(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// 应用/窗口从挂起中恢复。
    fn on_resume(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// 应用宿主即将释放时调用一次。
    ///
    /// 运行时在关闭获批、会话结束、强制关闭、会话 Abort 或 panic 收尾路径上
    /// 调用；正常路径保证在最终 Tick 和命令收尾之后、后台任务被取消之前触发。
    /// 可用它释放应用自有资源。不要在这里依赖下一次渲染或阻塞等待后台任务。
    fn on_shutdown(&mut self, _cx: &mut Cx<Self::Msg>, _reason: ShutdownReason) {}

    /// 处理一条消息。
    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<Self::Msg>);

    /// 根据当前业务状态生成界面。
    fn view(&self) -> Element<Self::Msg>;

    /// 观察一条原始 UI 事件（在控件树分发**之前**调用）。
    ///
    /// 用途：需要窗口级快捷键、全局拖放协调或诊断的应用可以在不包裹每个控件
    /// 的前提下看到指针/键盘/文本/滚动/焦点事件。控件树仍会照常收到同一条事件。
    ///
    /// 返回 [`EventResult::Handled`] 只表示"应用已处理"——它**不会**阻止控件树
    /// 分发；需要阻止控件时应在自定义控件里消费事件。默认忽略。
    ///
    /// 副作用：可以调用 `cx.send` / `cx.request_redraw`；消息在本帧后续
    /// `idle` 中处理，因此不会在事件派发中途重入重建界面。
    fn on_event(&mut self, _event: &UiEvent, _cx: &mut Cx<Self::Msg>) -> EventResult {
        EventResult::Ignored
    }

    /// 观察窗口级事件：移动、最小化/最大化状态、DPI 缩放变化。
    ///
    /// 与输入事件分开：窗口事件不参与命中测试，也不会进入 [`UiTree`] 的
    /// 捕获/冒泡链。平台没有上报的信息不会伪造（例如 X11 无 DPI 来源时
    /// 不会产生 [`y901_runtime::WindowEvent::ScaleChanged`]）。
    ///
    /// 与 [`App::on_event`] 一样，本钩子在帧内同步调用；需要改界面时请调用
    /// [`Cx::request_redraw`] 或投递消息，让重建发生在随后的 `idle`，不要在
    /// 这里同步操作控件树。
    fn on_window_event(&mut self, _event: y901_runtime::WindowEvent, _cx: &mut Cx<Self::Msg>) {}
}

/// 应用宿主关闭的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownReason {
    /// [`App::on_close_request`] 批准了关闭请求。
    CloseApproved,
    /// 操作系统会话结束（[`App::on_session_end`] 之后）。
    SessionEnd,
    /// 运行时强制关闭、会话 Abort、panic 收尾或宿主被直接丢弃。
    ForcedOrAbort,
}

/// 应用层可用的窗口句柄。
///
/// 这是 [`WindowId`] + [`SessionHandle`] 的轻量封装，让业务代码不必同时记住
/// "窗口 id 从哪来、会话句柄放哪"。它**不暴露平台窗口句柄**（HWND / XID /
/// canvas），也不提供同步窗口操作：所有请求都入队，结果通过
/// [`y901_runtime::session::SessionEvent`] 异步观察。
///
/// 单窗口 [`run_app`] 没有会话，因此 `Cx::window()` 返回 `None`；
/// 通过 [`run_app_session`] / [`run_app_session_with_handle`] 或多窗口工厂
/// 启动时才有值。
#[derive(Clone, Debug)]
pub struct Window {
    id: WindowId,
    session: SessionHandle,
}

impl Window {
    /// 由会话身份构造窗口句柄。
    pub fn new(id: WindowId, session: SessionHandle) -> Self {
        Self { id, session }
    }

    /// 稳定的窗口 id（会话内身份，不是线程下标或平台句柄）。
    pub fn id(&self) -> WindowId {
        self.id
    }

    /// 共享会话句柄。
    pub fn session(&self) -> &SessionHandle {
        &self.session
    }

    /// 请求关闭本窗口（仍可被 `App::on_close_request` 否决）。
    pub fn close(&self) -> Result<(), y901_runtime::session::SessionError> {
        self.session.close(self.id)
    }

    /// 请求把本窗口带到前台。
    pub fn focus(&self) -> Result<(), y901_runtime::session::SessionError> {
        self.session.focus(self.id)
    }

    /// 增量更新本窗口的位置/尺寸约束/可缩放性。
    pub fn update(
        &self,
        attributes: y901_runtime::WindowAttributes,
    ) -> Result<(), y901_runtime::session::SessionError> {
        self.session.update_window(self.id, attributes)
    }
}

/// 应用上下文。
///
/// 它在 `App::init` / `App::update` 中提供消息投递与重绘请求。消息默认触发
/// 重建；[`Cx::send_without_redraw`] 是只处理状态、不重建 view 的显式例外。
pub struct Cx<M> {
    messages: VecDeque<M>,
    dirty: bool,
    external: Arc<Mutex<ExternalState<M>>>,
    invalidation: y901_ui::signal::Invalidation,
    /// 状态失效钩子读取的唤醒器槽位（与 `external.waker` 同步）。
    waker_slot: Arc<Mutex<Option<Arc<dyn y901_runtime::Waker>>>>,
    exit_requested: Arc<AtomicBool>,
    focus_request: Option<Option<String>>,
    theme_request: Option<y901_ui::theme::Theme>,
    tasks: TaskSpawner,
    window: Option<WindowContext>,
}

struct WindowContext {
    id: WindowId,
    session: SessionHandle,
}

impl<M> Cx<M> {
    fn new(tasks: TaskSpawner) -> Self {
        let external = Arc::new(Mutex::new(ExternalState::new()));
        let invalidation = y901_ui::signal::Invalidation::new();
        // 应用层没有 UiTree 的每帧 drain：状态一写入就唤醒事件循环，
        // 下一次 `Host::idle` 再统一转成重建请求。钩子只在队列从空变非空
        // 时触发，因此高频写入不会放大成高频唤醒。
        // 只捕获唤醒器槽位，不把整个 `ExternalState<M>` 拖进闭包：后者需要
        // `M: 'static`，而 `Cx` 本身不强制这个约束。
        let waker_slot = Arc::new(Mutex::new(None::<Arc<dyn y901_runtime::Waker>>));
        let slot = Arc::clone(&waker_slot);
        invalidation.set_wake_hook(Some(std::rc::Rc::new(move || {
            let waker = slot.lock().ok().and_then(|slot| slot.clone());
            if let Some(waker) = waker {
                waker.wake();
            }
        })));
        Self {
            messages: VecDeque::new(),
            dirty: false,
            external,
            invalidation,
            waker_slot,
            exit_requested: Arc::new(AtomicBool::new(false)),
            focus_request: None,
            theme_request: None,
            tasks,
            window: None,
        }
    }

    fn new_in_session(tasks: TaskSpawner, window_id: WindowId, session: SessionHandle) -> Self {
        let mut cx = Self::new(tasks);
        cx.window = Some(WindowContext {
            id: window_id,
            session,
        });
        cx
    }

    /// 当前窗口的会话身份；普通单窗口 [`run_app`] 启动时返回 `None`。
    ///
    /// 通过 [`run_app_session`] / [`run_app_session_with_handle`] 或多窗口工厂创建时，
    /// 返回稳定的 [`WindowId`]。该 id 是会话内身份，不是线程下标或平台句柄。
    pub fn window_id(&self) -> Option<WindowId> {
        self.window.as_ref().map(|window| window.id)
    }

    /// 当前窗口所属的会话句柄；普通单窗口 [`run_app`] 启动时返回 `None`。
    ///
    /// 应用可用它请求打开、关闭或聚焦其他窗口，以及退出整个会话。句柄不暴露平台
    /// 窗口句柄；跨窗口状态与焦点策略仍由应用自行协调。
    pub fn session(&self) -> Option<&SessionHandle> {
        self.window.as_ref().map(|window| &window.session)
    }

    /// 当前窗口的应用层句柄；普通单窗口 [`run_app`] 启动时返回 `None`。
    ///
    /// 与分别调用 [`Cx::window_id`] + [`Cx::session`] 等价，但把两者绑成一个
    /// 值，便于在 `update` 里保存或传给辅助函数。
    pub fn window(&self) -> Option<Window> {
        self.window
            .as_ref()
            .map(|window| Window::new(window.id, window.session.clone()))
    }

    /// 获取可克隆、可发送到后台线程的消息句柄。
    ///
    /// 句柄投递的消息进入独立的有界外部队列，由后续 [`y901_runtime::Host::idle`] 按每帧
    /// 预算消费。`M` 必须是 `Send + 'static`；句柄不会阻塞 GUI 线程。
    pub fn handle(&self) -> CxHandle<M>
    where
        M: Send + 'static,
    {
        CxHandle::new(Arc::clone(&self.external))
    }

    /// 提交一个异步任务到应用级任务运行时。
    ///
    /// future 在线程池中运行（`wasm32` 上由宿主帧循环协作驱动），不会拿到
    /// `UiTree` 或 `Host`。任务需要更新界面时，应通过 [`Cx::handle`] 返回的
    /// [`CxHandle`] 把消息投递回 UI 线程，由 `App::update` 统一修改状态。
    ///
    /// 返回的 [`JoinHandle`] 可等待结果或取消任务；丢弃句柄会让任务继续运行
    /// （detach）。应用关闭获批或收到 `on_session_end` 时，宿主会自动关闭
    /// 任务运行时并取消仍活跃的任务。
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn(future)
    }

    /// 获取可克隆、可跨线程使用的任务提交句柄。
    ///
    /// 句柄共享应用的任务运行时：调用 [`TaskSpawner::shutdown`] 会关闭运行时的
    /// 整个任务集，因此普通业务代码优先使用 [`Cx::spawn`] 或
    /// [`Cx::cancel_all_tasks`]。
    pub fn task_spawner(&self) -> TaskSpawner {
        self.tasks.clone()
    }

    /// 取消当前全部活跃任务，但保持任务运行时可用。
    pub fn cancel_all_tasks(&self) {
        self.tasks.cancel_all();
    }

    /// 当前仍在运行或等待中的任务数量。
    pub fn active_tasks(&self) -> usize {
        self.tasks.active_tasks()
    }

    /// 请求在下次 `Host::idle` 中重建界面。
    ///
    /// [`Cx::send`] 已默认调用它；只有不经过消息队列的状态变更才需要显式调用。
    pub fn request_redraw(&mut self) {
        self.dirty = true;
    }

    /// 声明一份与 owner 绑定的应用状态。
    ///
    /// 返回的 [`State<T>`] 在值真正变化时把 owner 推进应用层失效队列；下一次
    /// `Host::idle` 会据此重建 view。它适合"状态由 `App` 持有、`view()` 只读"
    /// 的场景：不需要为每次变化手写一条消息。
    ///
    /// 与 retained-mode 的 `UiTree::use_state` 语义一致，但 owner 只是应用层
    /// 的标脏键，不要求对应真实控件 id。
    pub fn use_state<T: Clone + PartialEq + 'static>(
        &self,
        owner: impl Into<String>,
        initial: T,
    ) -> State<T> {
        State::new(owner, initial, self.invalidation.clone())
    }

    /// 新建一个可观察信号，供多个 [`State`] / 订阅者共享。
    ///
    /// 信号本身不绑定 owner：需要驱动 view 重建时，用
    /// [`Signal::subscribe`] 把 owner 订阅到 [`Cx::invalidation`] 队列上。
    pub fn signal<T: Clone + 'static>(&self, initial: T) -> Signal<T> {
        Signal::new(initial)
    }

    /// 应用层失效队列句柄（给 [`Signal::subscribe`] / [`State::also_invalidate`] 用）。
    pub fn invalidation(&self) -> y901_ui::signal::Invalidation {
        self.invalidation.clone()
    }

    /// 请求关闭当前窗口。
    ///
    /// 此方法只设置一次性退出标志，不触发重建，也不唤醒 waker。运行时会在本帧
    /// 消息、命令与动画处理完后消费该请求，并仍通过
    /// [`App::on_close_request`] 审批；应用可以在审批中否决关闭。
    pub fn request_exit(&mut self) {
        self.exit_requested.store(true, Ordering::SeqCst);
    }

    /// 请求把键盘焦点移到指定有效 ID。
    ///
    /// 请求在本次 `Host::idle` 的消息处理与重建完成后应用；它本身不标记 dirty、
    /// 不发送消息，也不唤醒 waker。同一轮内后一次 [`Cx::focus`] 或
    /// [`Cx::clear_focus`] 会覆盖前一次请求。目标不存在、不可聚焦或被控件拒绝时，
    /// 聚焦是 best-effort：失败会写入 stderr，不会 panic。
    pub fn focus(&mut self, id: impl Into<String>) {
        self.focus_request = Some(Some(id.into()));
    }

    /// 请求清除键盘焦点。
    ///
    /// 与 [`Cx::focus`] 共用一次性请求槽位，后写覆盖前写；同样不触发重建。
    pub fn clear_focus(&mut self) {
        self.focus_request = Some(None);
    }

    /// 请求运行时切换主题。
    ///
    /// 主题是复制值，只保留最近一次请求；运行时通过
    /// [`y901_runtime::Host::take_theme_request`] 取走并清空后生效一次。
    /// 本方法不标记 dirty，也不发送消息。
    pub fn set_theme(&mut self, theme: y901_ui::theme::Theme) {
        self.theme_request = Some(theme);
    }

    /// 投递一条消息并请求重建界面。
    ///
    /// 消息不会在当前的 `update` 调用里重入；它进入队列，由下一轮
    /// `Host::idle` 处理。`dirty` 会立即置位，因此即使 `update` 没有显式调用
    /// [`Cx::request_redraw`]，下一次 `Host::idle` 也会在消费消息后重建 view。
    pub fn send(&mut self, msg: M) {
        self.send_without_redraw(msg);
        self.request_redraw();
    }

    /// 投递一条只处理状态、不重建 view 的消息。
    ///
    /// 适用于日志、计数器等明确不影响界面的后台消息。队列仍会由下一轮
    /// `Host::idle` 消费，但不会仅因为这条消息而构建新的控件树。
    pub fn send_without_redraw(&mut self, msg: M) {
        self.messages.push_back(msg);
    }

    fn take_messages(&mut self) -> Vec<M> {
        self.messages.drain(..).collect()
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// 排空状态失效队列；有变化就请求重建。
    fn drain_state_invalidation(&mut self) {
        if !self.invalidation.is_empty() {
            self.invalidation.clear();
            self.dirty = true;
        }
    }

    fn take_exit_request(&self) -> bool {
        self.exit_requested.swap(false, Ordering::SeqCst)
    }

    fn take_focus_request(&mut self) -> Option<Option<String>> {
        self.focus_request.take()
    }

    fn take_theme_request(&mut self) -> Option<y901_ui::theme::Theme> {
        self.theme_request.take()
    }

    fn take_external_batch(&self) -> handle::ExternalBatch<M> {
        lock_external(&self.external).take_batch(EXTERNAL_MESSAGE_BUDGET)
    }

    fn install_waker(
        &self,
        waker: Arc<dyn y901_runtime::Waker>,
    ) -> (bool, Option<Arc<dyn y901_runtime::Waker>>) {
        let mut external = lock_external(&self.external);
        let has_backlog = external.has_messages();
        let previous = external.waker.replace(Arc::clone(&waker));
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
        (has_backlog, previous)
    }

    fn wake_external(&self) {
        let waker = lock_external(&self.external).waker.clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// 声明式界面元素。
///
/// 元素只描述控件类型与属性，真正的 [`Widget`] 在
/// [`AppHost::new`] 或 `Host::idle` 重建时创建。
pub struct Element<M> {
    id: Option<String>,
    key: Option<String>,
    flex: Option<FlexItem>,
    attrs: Attributes,
    kind: ElementKind<M>,
}

impl<M: 'static> Element<M> {
    /// 设置显式节点 ID。
    ///
    /// 显式 ID 优先于 [`Element::key`] 和自动路径 ID。调用方必须保证同一棵树内唯一。
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// 设置局部 key。
    ///
    /// 没有显式 ID 时，有效 ID 为 `父路径#key`。与显式 ID 同时设置时，
    /// 显式 ID 胜出。
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// 设置控件在父容器中的 flex 参数。
    ///
    /// 该属性应用于 `TextLabel`、`Button`、`TextInput`、`text_area`、
    /// `checkbox`、`radio_group`、`switch`、`number_input`、`progress`、`spinner`、
    /// `slider`、`select`、`tabs`、`tree`、`table`、`list_view`、`scroll` 与
    /// `row` / `column`。`custom` 控件忽略该属性，factory 应在自己的控件上设置。
    pub fn flex(mut self, item: FlexItem) -> Self {
        self.flex = Some(item);
        self
    }

    /// 设置背景色。
    ///
    /// 仅应用于 `row` / `column`（转调 [`Flex::background`]）；其他元素忽略。
    pub fn background(mut self, color: y901_ui::Color) -> Self {
        self.attrs.background = Some(color);
        self
    }

    /// 设置文字颜色。
    ///
    /// 仅应用于 `text`（转调 [`TextLabel::color`]）；其他元素忽略。
    pub fn text_color(mut self, color: y901_ui::Color) -> Self {
        self.attrs.text_color = Some(color);
        self
    }

    /// 设置文字字号（逻辑像素）。
    ///
    /// 仅应用于 `text`（转调 [`TextLabel::size`]）；其他元素忽略。
    /// 非有限或非正数的值会被忽略，保留控件默认字号。无效值不会覆盖此前通过
    /// 本方法设置的有效字号。
    pub fn font_size(mut self, size: f32) -> Self {
        if size.is_finite() && size > 0.0 {
            self.attrs.font_size = Some(size);
        }
        self
    }

    /// 设置进度条是否显示百分比文字。
    ///
    /// 仅应用于 `progress`；其他元素忽略。
    pub fn show_text(mut self, show: bool) -> Self {
        self.attrs.show_text = show;
        self
    }

    /// 设置控件的键盘/滚轮步进。
    ///
    /// 应用于 `slider` 与 `number_input`。slider 调用时转成 `f32` 再交给
    /// [`Slider::step`]；number_input 保留 `f64` 精度交给 [`NumberInput::step`]。
    /// 非有限、非正数等非法值由控件自行忽略，无需调用方预校验。其他元素忽略。
    pub fn step(mut self, step: impl Into<f64>) -> Self {
        self.attrs.step = Some(step.into());
        self
    }

    /// 设置数值输入框的取值范围。
    ///
    /// 仅应用于 `number_input`（转调 [`NumberInput::range`]）；`NaN`、`Infinity`
    /// 或 `min > max` 等非法参数由控件忽略，不会 panic。其他元素忽略。
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.attrs.number_range = Some((min, max));
        self
    }

    /// 设置数值输入框展示的小数位数。
    ///
    /// 仅应用于 `number_input`（转调 [`NumberInput::decimals`]，控件收敛到
    /// `0..=6`）；其他元素忽略。
    pub fn decimals(mut self, places: usize) -> Self {
        self.attrs.decimals = Some(places);
        self
    }

    /// 为数值输入框设置显式提交处理器。
    ///
    /// 仅应用于 `number_input`；其他元素忽略该属性。用户按 `Enter` 确认时，
    /// 该处理器收到控件规范化后的有限 `f64` 并生成消息。启用后，应用层为控件
    /// 注册 `{id}:submit` 命令并转调 [`NumberInput::submit_command`]，命令载荷为
    /// `{"value": f64}`；缺失、非数字或非有限的 `value` 会被严格拒绝并返回
    /// `None`。原有的 `{id}` change 命令与处理器保持独立。
    ///
    /// submit 命令名固定保留 `{id}:submit` 后缀。使用显式 ID 时，调用方必须
    /// 避免该名字与其他节点的有效 ID 或注册命令名冲突；registry 重名会 panic，
    /// 这是既有行为。
    pub fn on_submit(mut self, handler: impl Fn(f64) -> M + 'static) -> Self {
        if let ElementKind::NumberInput { on_submit, .. } = &mut self.kind {
            *on_submit = Some(Box::new(handler));
        }
        self
    }

    /// 设置 Spinner 的直径（逻辑像素）。
    ///
    /// 仅应用于 `spinner`（转调 [`Spinner::size`]）；过小的值由控件收敛到其
    /// 最小直径。其他元素忽略。
    pub fn spinner_size(mut self, size: f32) -> Self {
        self.attrs.spinner_size = Some(size);
        self
    }

    /// 设置树的初始选中路径。
    ///
    /// 仅应用于 `tree`；路径是从根开始的子索引序列。构建后转调
    /// [`TreeView::select_path`]，路径必须当前可见；无效路径由控件忽略。其他元素忽略。
    pub fn selected_path(mut self, path: Vec<usize>) -> Self {
        self.attrs.selected_path = Some(path);
        self
    }

    /// 设置表格或列表的初始选中行（数据下标）。
    ///
    /// 应用于 `table` 与 `list_view`；table 在设置列与行之后转调
    /// [`Table::selected`]，list_view 在设置长度与 painter 之后转调
    /// [`ListView::selected`]。越界行由控件过滤。其他元素忽略。
    pub fn selected(mut self, index: Option<usize>) -> Self {
        self.attrs.selected = index;
        self
    }

    /// 设置表格或列表是否启用多选。
    ///
    /// 应用于 `table` 与 `list_view`；其他元素忽略。
    pub fn multi_select(mut self, enabled: bool) -> Self {
        self.attrs.multi_select = enabled;
        self
    }

    /// 设置表格或列表受控的完整选择集合（数据下标）。
    ///
    /// 应用于 `table` 与 `list_view`；与 [`Element::selected`] 的活动行配合使用。
    /// 构建时在 `.selected(...)` 与 `.multi_select(...)` 之后分别调用
    /// [`Table::select_many`] / [`ListView::select_many`]，并使用传入的完整集合。
    /// 活动行不在集合内时，行为由控件决定（table 会改选显示顺序最靠前的成员）。
    /// 非法或越界集合由控件整次拒绝并保持当前状态；list_view 在单选模式下收到
    /// 多行集合时也会整次拒绝，不会 panic。未调用本方法时，多选集合不会跨整树
    /// 重建保留。
    pub fn selected_rows(mut self, rows: Vec<usize>) -> Self {
        self.attrs.selected_rows = Some(rows);
        self
    }

    /// 用工厂创建自定义控件。
    ///
    /// 工厂收到最终解析出的有效 ID（显式 ID、key 或树路径 ID），必须返回具有同一 ID
    /// 的控件。`custom` **不会**为控件注册命令处理器，因此控件发出的
    /// `Command::App` 通常会被 `AppHost::command` 拒绝。需要命令入口时请改用
    /// [`Element::custom_with_commands`]。
    pub fn custom<F>(factory: F) -> Self
    where
        F: Fn(&str) -> Box<dyn Widget> + 'static,
    {
        Self::custom_inner(Box::new(factory), None)
    }

    /// 用工厂创建自定义控件，并为未命中的 `Command::App` 注册 fallback。
    ///
    /// 工厂收到最终解析出的有效 ID（显式 ID、key 或树路径 ID），必须返回具有同一 ID
    /// 的控件。`handler` 收到命令名与参数，返回 `Some(Msg)` 表示接受该命令；
    /// 精确注册的内置命令名仍然优先，只有未命中时才调用本 fallback。
    ///
    /// 同一棵树内最多只能有一个 `custom_with_commands` fallback；重复注册会 panic，
    /// 避免多个自定义控件静默争抢命令。
    pub fn custom_with_commands<F, H>(factory: F, handler: H) -> Self
    where
        F: Fn(&str) -> Box<dyn Widget> + 'static,
        H: Fn(&str, &Json) -> Option<M> + 'static,
    {
        Self::custom_inner(Box::new(factory), Some(Box::new(handler)))
    }

    fn custom_inner(
        factory: CustomFactory,
        command_handler: Option<CustomCommandHandler<M>>,
    ) -> Self {
        Self {
            id: None,
            key: None,
            flex: None,
            attrs: Attributes::default(),
            kind: ElementKind::Custom {
                factory,
                command_handler,
            },
        }
    }

    /// 设置禁用状态。
    ///
    /// 应用于 `Button`、`TextInput`、`text_area`、`Checkbox`、
    /// `radio_group`、`switch`、`number_input`、`slider`、`select` 与 `tabs`；
    /// 其他元素忽略。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.attrs.disabled = disabled;
        self
    }

    /// 设置控件的无障碍标签。
    ///
    /// 应用于 `text_input`、`text_area`、`progress`、`slider`、`select`、`tabs`、
    /// `radio_group`、`switch`、`number_input`、`spinner`、`tree`、`table`、
    /// `list_view` 与 `scroll`；其他元素忽略。
    pub fn label(mut self, label: &str) -> Self {
        self.attrs.label = Some(label.to_string());
        self
    }

    /// 设置密码模式。
    ///
    /// 应用于 `text_input` 与 `text_area`；其他元素忽略。
    pub fn password(mut self, password: bool) -> Self {
        self.attrs.password = password;
        self
    }

    /// 设置内边距。
    ///
    /// 应用于 `row` / `column`、`text_input` 与 `text_area`；其他元素忽略。
    pub fn padding(mut self, padding: Edges) -> Self {
        self.attrs.padding = Some(padding);
        self
    }

    /// 设置滚动容器是否粘底。
    ///
    /// 仅应用于 `scroll`（转调 [`ScrollView::stick_to_bottom`]）；其他元素忽略。
    /// 开启后内容变高时视图自动跟随到最底部，适合日志与聊天列表。
    pub fn stick_to_bottom(mut self, stick: bool) -> Self {
        self.attrs.stick_to_bottom = Some(stick);
        self
    }

    /// 设置子元素间距。
    ///
    /// 仅应用于 `row` / `column`；其他元素忽略。
    pub fn gap(mut self, gap: f32) -> Self {
        self.attrs.gap = Some(gap);
        self
    }

    /// 设置交叉轴对齐。
    ///
    /// 仅应用于 `row` / `column`；其他元素忽略。
    pub fn align(mut self, align: Align) -> Self {
        self.attrs.align = Some(align);
        self
    }

    /// 设置主轴分布。
    ///
    /// 仅应用于 `row` / `column`；其他元素忽略。
    pub fn justify(mut self, justify: Justify) -> Self {
        self.attrs.justify = Some(justify);
        self
    }

    fn into_widget(
        self,
        parent_path: &str,
        slot: Option<usize>,
        registry: &mut CommandRegistry<M>,
    ) -> Box<dyn Widget> {
        let id = if let Some(id) = self.id.as_deref() {
            id.to_string()
        } else if let Some(key) = self.key.as_deref() {
            format!("{parent_path}#{}", encode_key_component(key))
        } else if let Some(index) = slot {
            format!("{parent_path}/{index}")
        } else {
            "app".to_string()
        };
        let Element {
            id: _,
            key: _,
            flex,
            attrs,
            kind,
        } = self;

        match kind {
            ElementKind::Text(text) => {
                let mut widget = TextLabel::new(&id, text);
                if let Some(color) = attrs.text_color {
                    widget = widget.color(color);
                }
                if let Some(size) = attrs.font_size {
                    widget = widget.size(size);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Button { label, on_press } => {
                registry.register(id.clone(), move |_| Some(on_press()));
                let mut widget = Button::new(&id, label).on_click(id.clone(), Json::obj());
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::TextInput { value, on_change } => {
                registry.register(id.clone(), move |args| {
                    args.get("text").and_then(Json::as_str).map(&on_change)
                });
                let mut widget = TextInput::new(&id)
                    .with_text(value)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if attrs.password {
                    widget = widget.password(true);
                }
                if let Some(padding) = attrs.padding {
                    widget = widget.padding(padding);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::TextArea { value, on_change } => {
                registry.register(id.clone(), move |args| {
                    args.get("text").and_then(Json::as_str).map(&on_change)
                });
                let mut widget = TextArea::new(&id)
                    .with_text(value)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if attrs.password {
                    widget = widget.password(true);
                }
                if let Some(padding) = attrs.padding {
                    widget = widget.padding(padding);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Checkbox {
                label,
                checked,
                on_change,
            } => {
                registry.register(id.clone(), move |args| args.as_bool().map(&on_change));
                let mut widget = Checkbox::new(&id, label, checked)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::RadioGroup {
                options,
                selected,
                on_change,
            } => {
                let option_count = options.len();
                registry.register(id.clone(), move |args| {
                    let index = parse_json_index(args.get("index")?)?;
                    (index < option_count).then(|| on_change(index))
                });
                let mut widget = RadioGroup::new(&id, options, selected)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Switch { checked, on_change } => {
                registry.register(id.clone(), move |args| args.as_bool().map(&on_change));
                let mut widget =
                    Switch::new(&id, checked).change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Progress { value } => {
                let mut widget = ProgressBar::new(&id, value).show_text(attrs.show_text);
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Spinner => {
                let mut widget = Spinner::new(&id);
                if let Some(size) = attrs.spinner_size {
                    widget = widget.size(size);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Slider { value, on_change } => {
                registry.register(id.clone(), move |args| {
                    let value = parse_json_unit_interval(args.get("value")?)?;
                    Some(on_change(value))
                });
                let mut widget =
                    Slider::new(&id, value).change_command(Command::app(id.clone(), Json::obj()));
                if let Some(step) = attrs.step {
                    widget = widget.step(step as f32);
                }
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::NumberInput {
                value,
                on_change,
                on_submit,
            } => {
                registry.register(id.clone(), move |args| {
                    let value = parse_json_finite_f64(args.get("value")?)?;
                    Some(on_change(value))
                });
                let mut widget = NumberInput::new(&id, value)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if let Some(handler) = on_submit {
                    let submit_name = format!("{id}:submit");
                    registry.register(submit_name.clone(), move |args| {
                        let value = parse_json_finite_f64(args.get("value")?)?;
                        Some(handler(value))
                    });
                    widget = widget.submit_command(Command::app(submit_name, Json::obj()));
                }
                if let Some(step) = attrs.step {
                    widget = widget.step(step);
                }
                if let Some(decimals) = attrs.decimals {
                    widget = widget.decimals(decimals);
                }
                if let Some((min, max)) = attrs.number_range {
                    widget = widget.range(min, max);
                }
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Select {
                items,
                selected,
                on_change,
            } => {
                registry.register(id.clone(), move |args| {
                    let index = parse_json_index(args.get("index")?)?;
                    Some(on_change(index))
                });
                let mut widget = ComboBox::new(&id, items)
                    .selected(selected)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Tabs {
                items,
                selected,
                on_change,
            } => {
                registry.register(id.clone(), move |args| {
                    let index = parse_json_index(args.get("index")?)?;
                    Some(on_change(index))
                });
                let mut widget = Tabs::new(&id, items, Box::new(|_, _, _, _| {}));
                let selected = selected.min(widget.len().saturating_sub(1));
                widget.selection().set(selected);
                widget = widget
                    .content_height(0.0)
                    .change_command(Command::app(id.clone(), Json::obj()));
                if attrs.disabled {
                    widget = widget.disabled(true);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Table {
                columns,
                rows,
                on_select,
            } => {
                registry.register(id.clone(), move |args| {
                    let row = parse_json_index(args.get("row")?)?;
                    let rows = args
                        .get("rows")
                        .and_then(parse_json_usize_array)
                        .unwrap_or_else(|| vec![row]);
                    Some(on_select(TableSelection { row, rows }))
                });
                let mut widget = Table::new(&id);
                for column in columns {
                    widget = widget.column(column);
                }
                for row in rows {
                    widget = widget.row(row);
                }
                if let Some(selected) = attrs.selected {
                    widget = widget.selected(Some(selected));
                }
                if attrs.multi_select {
                    widget = widget.multi_select(true);
                }
                if let Some(selected_rows) = attrs.selected_rows {
                    let _ = widget.select_many(selected_rows);
                }
                widget = widget.command(Command::app(id.clone(), Json::obj()));
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Tree { items, on_select } => {
                registry.register(id.clone(), move |args| {
                    let path = parse_json_usize_array(args.get("path")?)?;
                    Some(on_select(path))
                });
                let mut widget =
                    TreeView::new(&id, items).select_command(Command::app(id.clone(), Json::obj()));
                if let Some(path) = attrs.selected_path {
                    let _ = widget.select_path(&path);
                }
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::ListView {
                len,
                row_height,
                on_select,
                painter,
            } => {
                registry.register(id.clone(), move |args| {
                    let row = parse_json_index(args.get("row")?)?;
                    let rows = args
                        .get("rows")
                        .and_then(parse_json_usize_array)
                        .unwrap_or_else(|| vec![row]);
                    Some(on_select(ListSelection { row, rows }))
                });
                let mut widget = ListView::new(&id, row_height)
                    .len(len)
                    .painter(painter)
                    .selected(attrs.selected)
                    .multi_select(attrs.multi_select);
                if let Some(selected_rows) = attrs.selected_rows {
                    let _ = widget.select_many(selected_rows);
                }
                widget = widget.select_command(Command::app(id.clone(), Json::obj()));
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Flex { axis, children } => {
                let mut widget = match axis {
                    Axis::Horizontal => Flex::row(&id),
                    Axis::Vertical => Flex::column(&id),
                };
                if let Some(padding) = attrs.padding {
                    widget = widget.padding(padding);
                }
                if let Some(gap) = attrs.gap {
                    widget = widget.gap(gap);
                }
                if let Some(align) = attrs.align {
                    widget = widget.align(align);
                }
                if let Some(justify) = attrs.justify {
                    widget = widget.justify(justify);
                }
                if let Some(background) = attrs.background {
                    widget = widget.background(background);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                for (index, child) in children.into_iter().enumerate() {
                    widget.push_boxed(child.into_widget(&id, Some(index), registry));
                }
                Box::new(widget)
            }
            ElementKind::Scroll { child } => {
                let child = (*child).into_widget(&id, Some(0), registry);
                let mut widget = ScrollView::new(&id, child);
                if let Some(label) = attrs.label {
                    widget = widget.label(label);
                }
                if let Some(stick) = attrs.stick_to_bottom {
                    widget = widget.stick_to_bottom(stick);
                }
                if let Some(item) = flex {
                    widget = widget.flex_item(item);
                }
                Box::new(widget)
            }
            ElementKind::Custom {
                factory,
                command_handler,
            } => {
                if let Some(handler) = command_handler {
                    registry.register_fallback(handler);
                }
                factory(&id)
            }
        }
    }
}

/// 普通文本标签。
pub fn text<M>(label: impl Into<String>) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Text(label.into()),
    }
}

/// 按钮。
///
/// 点击后调用 `on_press` 并产生一条消息。按钮的命令名就是它的有效 ID。
pub fn button<M>(label: impl Into<String>, on_press: impl Fn() -> M + 'static) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Button {
            label: label.into(),
            on_press: Box::new(on_press),
        },
    }
}

/// 单行文本输入框。
///
/// `value` 是当前业务状态对应的文本，`on_change` 在用户编辑后把全文转换为消息。
/// 重建时只有新 view 的 `value` 与旧快照文本一致，框架才会迁移光标、选区与
/// 滚动等控件内部状态；应用显式改成不同的 `value` 时以应用值为准。
pub fn text_input<M>(
    value: impl Into<String>,
    on_change: impl Fn(&str) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::TextInput {
            value: value.into(),
            on_change: Box::new(on_change),
        },
    }
}

/// 多行文本输入框。
///
/// `value` 是当前业务状态对应的文本，`on_change` 在用户编辑后把全文转换为消息。
/// 重建时 [`TextArea`] 通过 `save_state` / `restore_state` 迁移光标、选区与滚动等
/// 控件内部状态；应用显式改成不同的 `value` 时以应用值为准。
pub fn text_area<M>(
    value: impl Into<String>,
    on_change: impl Fn(&str) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::TextArea {
            value: value.into(),
            on_change: Box::new(on_change),
        },
    }
}

/// 复选框。
///
/// 用户切换状态后，`on_change` 收到新状态并产生消息。
pub fn checkbox<M>(
    label: impl Into<String>,
    checked: bool,
    on_change: impl Fn(bool) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Checkbox {
            label: label.into(),
            checked,
            on_change: Box::new(on_change),
        },
    }
}

/// 单选组。
///
/// `options` 是每项显示文本，`selected` 是初始选中下标（越界由
/// [`RadioGroup::new`] 过滤为无选择）。用户改变选择后，控件发送
/// `Command::App { args: {"index": usize} }`；注册表严格解析下标并校验
/// `index < options.len()`，非法或越界载荷返回 `None`。支持 [`Element::label`]、
/// [`Element::disabled`] 与 [`Element::flex`]。
pub fn radio_group<M>(
    options: Vec<String>,
    selected: Option<usize>,
    on_change: impl Fn(usize) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::RadioGroup {
            options,
            selected,
            on_change: Box::new(on_change),
        },
    }
}

/// 开关。
///
/// 用户切换状态后，控件发送的参数是**裸 JSON bool**（不是对象）；
/// 注册表用 `Json::as_bool` 严格解析，非法载荷返回 `None`。支持
/// [`Element::label`]、[`Element::disabled`] 与 [`Element::flex`]。
pub fn switch<M>(checked: bool, on_change: impl Fn(bool) -> M + 'static) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Switch {
            checked,
            on_change: Box::new(on_change),
        },
    }
}

/// 只读进度条。
///
/// `value` 交给 [`ProgressBar`] clamp 到 `0..=1`；支持 [`Element::show_text`]、
/// [`Element::label`] 与 [`Element::flex`]。
pub fn progress<M>(value: f32) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Progress { value },
    }
}

/// 显示型加载指示器。
///
/// 这是**只显示、不发消息**的动画控件：每帧由 `Tick` 推进相位，框架因此会把它
/// 当作持续动画节点。应用层不注册任何命令。支持 [`Element::label`]、
/// [`Element::flex`] 与 [`Element::spinner_size`]。
pub fn spinner<M>() -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Spinner,
    }
}

/// 水平滑块。
///
/// `value` 是 `0..=1` 的比例；控件会 clamp 并忽略 NaN/Infinity。用户输入后发送
/// `Command::App { args: {"value": f32} }`，注册表校验有限数值、转 `f32` 并再次
/// clamp 后调用 `on_change`。支持 [`Element::step`]、[`Element::label`]、
/// [`Element::disabled`] 与 [`Element::flex`]。
pub fn slider<M>(value: f32, on_change: impl Fn(f32) -> M + 'static) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Slider {
            value,
            on_change: Box::new(on_change),
        },
    }
}

/// 数值输入框。
///
/// `value` 是当前已提交值；控件提交新值后发送
/// `Command::App { args: {"value": f64} }`。注册表只接受存在且有限的
/// `args["value"]`，非法载荷返回 `None`，不会在应用层 clamp 或取整。
/// 需要区分显式提交（`Enter`）时，可配置 [`Element::on_submit`]；此时应用层
/// 注册额外的 `{id}:submit` 命令，载荷同样为 `{"value": f64}`，并通过
/// [`NumberInput::submit_command`] 发出。
///
/// 适用于表单中的连续数值输入；整数约束、小数位与范围应通过
/// [`Element::decimals`]、[`Element::range`] 声明，由控件负责展示与提交规范化。
/// 支持 [`Element::step`]、[`Element::on_submit`]、[`Element::label`]、
/// [`Element::disabled`] 与 [`Element::flex`]。
pub fn number_input<M>(value: f64, on_change: impl Fn(f64) -> M + 'static) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::NumberInput {
            value,
            on_change: Box::new(on_change),
            on_submit: None,
        },
    }
}

/// 下拉选择框。
///
/// 用户选择后，控件发送 `Command::App { args: {"index": usize} }`；注册表严格校验
/// 下标后调用 `on_change`。支持 [`Element::label`]、[`Element::disabled`] 与
/// [`Element::flex`]。
pub fn select<M>(
    items: Vec<String>,
    selected: Option<usize>,
    on_change: impl Fn(usize) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Select {
            items,
            selected,
            on_change: Box::new(on_change),
        },
    }
}

/// 仅标签栏的页签控件。
///
/// 应用层 v1 不承载页面内容：控件内容区高度固定为 0，应用根据 `selected` 自己
/// 渲染当前页。切换时命令参数为 `{"index": usize}`，注册表校验后调用
/// `on_change`。支持 [`Element::label`]、[`Element::disabled`] 与
/// [`Element::flex`]。
pub fn tabs<M>(
    items: Vec<String>,
    selected: usize,
    on_change: impl Fn(usize) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Tabs {
            items,
            selected,
            on_change: Box::new(on_change),
        },
    }
}

/// 表格行选择事件。
///
/// 字段均为数据行下标，不是排序或过滤后的显示位置。`row` 是活动行，`rows` 是
/// 完整选择集合；旧控件载荷没有 `rows` 时，应用层回退为 `vec![row]`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSelection {
    /// 当前活动行（数据下标）。
    pub row: usize,
    /// 完整选择集合（数据下标，保持命令载荷顺序）。
    pub rows: Vec<usize>,
}

/// 数据表格。
///
/// 构建顺序固定为列、行、活动行、多选开关、受控选择集合、命令：
/// `Table::selected` 需要先有行才能过滤越界下标。选择命令参数包含
/// `{"row": usize, "rows": [usize, ...]}`；`rows` 缺失或非法时回退为 `vec![row]`。
/// 支持 [`Element::selected`]、[`Element::multi_select`]、
/// [`Element::selected_rows`]、[`Element::label`] 与 [`Element::flex`]。
pub fn table<M>(
    columns: Vec<y901_widgets::TableColumn>,
    rows: Vec<Vec<String>>,
    on_select: impl Fn(TableSelection) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Table {
            columns,
            rows,
            on_select: Box::new(on_select),
        },
    }
}

/// 层级树视图。
///
/// `items` 是根节点列表；用户交互选中后发送
/// `Command::App { args: {"path": [usize, ...]} }`。`path` 是从根节点开始的子索引
/// 序列，注册表逐项校验有限、非负整数后调用 `on_select`。支持
/// [`Element::selected_path`]、[`Element::label`] 与 [`Element::flex`]。
///
/// v1 不提供懒加载；初始路径必须当前可见，否则 `select_path` 会忽略且不 panic。
pub fn tree<M>(
    items: Vec<y901_widgets::TreeItem>,
    on_select: impl Fn(Vec<usize>) -> M + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Tree {
            items,
            on_select: Box::new(on_select),
        },
    }
}

/// 虚拟列表行选择事件。
///
/// 字段均为数据行下标，不受行过滤或显示顺序影响。`row` 是最近一次交互行，
/// `rows` 是完整选择集合；命令载荷没有 `rows` 或其非法时，应用层回退为
/// `vec![row]`，与 [`TableSelection`] 的载荷约定一致。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListSelection {
    /// 当前活动行（数据下标）。
    pub row: usize,
    /// 完整选择集合（数据下标，保持命令载荷顺序）。
    pub rows: Vec<usize>,
}

/// 虚拟列表。
///
/// `len` 是数据行数，`row_height` 是固定行高；`painter(index, rect, ctx)` 负责在
/// 给定矩形内绘制第 `index` 行。`ctx` 使用 [`crate::ui::RenderCtx`]（即
/// `y901::ui::RenderCtx`，不是渲染后端的具体类型）。
///
/// painter 是**retained-mode 逃生口**：应用层不负责把行内容声明化，也不保存
/// 行数据；数据变化时调用方应重新构建 Element（`len` 变化同理）。
///
/// 构建顺序固定为长度、painter、初始活动行、多选开关、受控选择集合、选择命令。
/// [`Element::selected_rows`] 会用传入集合回填完整选择；活动行不在集合内时，
/// 行为由控件决定。list_view 处于单选模式时，多行集合会被整次拒绝。
///
/// 用户交互改变选择后，控件发送 `{"row": usize, "rows": [usize, ...], "selected_count": usize}`；
/// 注册表解析 `row` 与 `rows`，忽略 `selected_count`，`rows` 缺失或非法时回退为
/// `vec![row]`。支持 [`Element::selected`]、[`Element::multi_select`]、
/// [`Element::selected_rows`]、[`Element::label`] 与 [`Element::flex`]。
pub fn list_view<M>(
    len: usize,
    row_height: f32,
    on_select: impl Fn(ListSelection) -> M + 'static,
    painter: impl FnMut(usize, Rect, &mut dyn RenderCtx) + 'static,
) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::ListView {
            len,
            row_height,
            on_select: Box::new(on_select),
            painter: Box::new(painter),
        },
    }
}

/// 水平排列子元素。
pub fn row<M>(children: Vec<Element<M>>) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Flex {
            axis: Axis::Horizontal,
            children,
        },
    }
}

/// 垂直排列子元素。
pub fn column<M>(children: Vec<Element<M>>) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Flex {
            axis: Axis::Vertical,
            children,
        },
    }
}

/// 垂直滚动容器。
///
/// 子元素的有效 ID 以滚动容器 ID 为父路径（默认为 `{scroll_id}/0`）。
/// 支持 [`Element::flex`]、[`Element::label`] 与 [`Element::stick_to_bottom`]。
pub fn scroll<M>(child: Element<M>) -> Element<M> {
    Element {
        id: None,
        key: None,
        flex: None,
        attrs: Attributes::default(),
        kind: ElementKind::Scroll {
            child: Box::new(child),
        },
    }
}

/// 创建一个固定水平宽度的空白元素。
///
/// 用于 `row` 中分隔相邻控件。`column` 中的纵向留白应使用
/// [`Element::custom`] 返回带固定高度的空容器。
pub fn spacer<M: 'static>(px: f32) -> Element<M> {
    let width = if px.is_finite() { px.max(0.0) } else { 0.0 };
    Element::custom(move |id| Box::new(Flex::row(id).flex_item(FlexItem::width(width))))
}

type SignalWakeHook = (Arc<dyn y901_runtime::Waker>, std::rc::Rc<dyn Fn()>);

/// 声明式应用宿主。
///
/// 它实现 [`Host`](y901_runtime::Host)，负责消息队列、命令路由与整树重建。
pub struct AppHost<A: App> {
    app: A,
    cx: Cx<A::Msg>,
    registry: CommandRegistry<A::Msg>,
    tasks: TaskRuntime,
    active: bool,
    suspended: bool,
    shutdown_notified: bool,
    shutdown_reason: ShutdownReason,
    /// 已安装到 `UiTree` 失效队列上的 Signal/State 唤醒钩子。
    ///
    /// 缓存 `(Waker, Rc<dyn Fn()>)`：waker 未变时每帧只做一次 `Rc::clone` 赋值，
    /// 不重新分配闭包；waker 变化（`attach_waker` 再次注入）时重建钩子。
    signal_wake_hook: Option<SignalWakeHook>,
}

const INIT_MESSAGE_MAX_ROUNDS: usize = 64;
const TASK_POLL_BUDGET: usize = 256;

impl<A: App> AppHost<A> {
    /// 构造应用宿主与首棵控件树。
    ///
    /// 先调用 `App::init`，反复处理初始化阶段投递的消息直到队列为空，再调用
    /// `App::view` 构建首帧。初始化消息超过 64 轮未清空会 panic，避免自触发
    /// 消息循环在首帧前无限运行。返回的树可直接交给运行时。
    pub fn new(app: A) -> (Self, UiTree) {
        Self::new_with_context(app, None)
    }

    /// 在应用会话的指定窗口内构造宿主与首棵控件树。
    ///
    /// 行为与 [`AppHost::new`] 相同，但 `Cx::window_id()` 返回 `window_id`，
    /// `Cx::session()` 返回传入的会话句柄。通常由 [`run_app_session`] 的窗口
    /// 工厂调用；需要自行组合 [`y901_runtime::PlatformRuntime::run_session`] 时
    /// 也可以直接使用。
    pub fn new_in_session(window_id: WindowId, session: SessionHandle, app: A) -> (Self, UiTree) {
        Self::new_with_context(
            app,
            Some(WindowContext {
                id: window_id,
                session,
            }),
        )
    }

    fn new_with_context(mut app: A, window: Option<WindowContext>) -> (Self, UiTree) {
        let tasks = TaskRuntime::new();
        let mut cx = match window {
            Some(window) => Cx::new_in_session(tasks.spawner(), window.id, window.session),
            None => Cx::new(tasks.spawner()),
        };
        app.init(&mut cx);
        let mut host = Self {
            app,
            cx,
            registry: CommandRegistry::default(),
            tasks,
            active: true,
            suspended: false,
            shutdown_notified: false,
            shutdown_reason: ShutdownReason::ForcedOrAbort,
            signal_wake_hook: None,
        };
        host.drain_init_messages();
        let _ = host.cx.take_dirty();
        let mut tree = host.build_tree();
        host.apply_pending_focus(&mut tree);
        (host, tree)
    }

    fn drain_init_messages(&mut self) {
        for _ in 0..INIT_MESSAGE_MAX_ROUNDS {
            let messages = self.cx.take_messages();
            if messages.is_empty() {
                return;
            }
            for msg in messages {
                self.app.update(msg, &mut self.cx);
            }
        }
        if !self.cx.messages.is_empty() {
            panic!("y901::app::AppHost::new 的 init 消息超过 {INIT_MESSAGE_MAX_ROUNDS} 轮仍未清空");
        }
    }

    fn build_tree(&mut self) -> UiTree {
        let (root, registry) = self.build_root();
        self.registry = registry;
        let tree = UiTree::new(root);
        Self::assert_unique_ids(&tree);
        tree
    }

    /// 构建新树及其命令表，但**不提交**到宿主。
    ///
    /// 调用方必须先完成重复 id 等结构预检，再把命令表写回 `self.registry`；
    /// 这样预检失败（panic）时旧树与旧命令表仍然配对，不会出现“旧树 +
    /// 新 registry”的半提交状态。
    fn build_root(&mut self) -> (Box<dyn Widget>, CommandRegistry<A::Msg>) {
        let element = self.app.view();
        let mut registry = CommandRegistry::default();
        let root = element.into_widget("app", None, &mut registry);
        (root, registry)
    }

    fn pump(&mut self, tree: &mut UiTree) {
        self.sync_signal_waker(tree);
        if self.tasks.drive_ready(TASK_POLL_BUDGET) {
            self.cx.wake_external();
        }
        let batch = self.cx.take_external_batch();
        if batch.redraw {
            self.cx.request_redraw();
        }
        for msg in batch.messages {
            self.app.update(msg, &mut self.cx);
        }

        let messages = self.cx.take_messages();
        for msg in messages {
            self.app.update(msg, &mut self.cx);
        }

        // `State` / `Signal` 的写入不经过消息队列，也不产生 `EventResult`；
        // 在这里统一把失效转成"重建 view"。
        self.cx.drain_state_invalidation();

        if self.cx.take_dirty() {
            let states = tree.save_widget_states();
            let (root, registry) = self.build_root();
            // **先预检再替换**：重复 id 必须在改动旧树之前失败，否则 panic
            // 会把正在显示的树破坏成半成品。状态在挂载后、恢复焦点前迁移，
            // 这样控件收到 `Focus(true)` 时看到的是恢复后的内部状态。
            let duplicates = UiTree::duplicate_ids_in(root.as_ref());
            assert!(
                duplicates.is_empty(),
                "y901::app 要求树内唯一 id；发现重复 id：{}",
                duplicates.join(", ")
            );
            // 预检通过才提交命令表：重复 id 触发 panic 时旧树仍与旧命令表匹配。
            self.registry = registry;
            let _ = tree.replace_root_with_widget_states(root, states);
            tree.invalidate_all();
        }

        if batch.backlog {
            self.cx.wake_external();
        }

        self.apply_pending_focus(tree);
    }

    /// 把当前事件循环 `Waker` 接到树的响应式失效队列上。
    ///
    /// Signal/State 变化只写 UI 线程本地的失效集合；没有这个钩子时，若变化
    /// 不经过事件/消息，宿主无法从 `EventResult` 得知需要重排，只能等下一次
    /// 轮询。钩子只在队列从空变非空时调用 `waker.wake()`。
    fn sync_signal_waker(&mut self, tree: &mut UiTree) {
        let Some(waker) = lock_external(&self.cx.external).waker.clone() else {
            return;
        };
        let up_to_date = self
            .signal_wake_hook
            .as_ref()
            .map(|(installed, _)| Arc::ptr_eq(installed, &waker))
            .unwrap_or(false);
        if !up_to_date {
            let wake = Arc::clone(&waker);
            let hook: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || wake.wake());
            self.signal_wake_hook = Some((waker, hook));
        }
        if let Some((_, hook)) = &self.signal_wake_hook {
            tree.set_wake_hook(Some(std::rc::Rc::clone(hook)));
        }
    }

    fn apply_pending_focus(&mut self, tree: &mut UiTree) {
        let Some(target) = self.cx.take_focus_request() else {
            return;
        };
        if let Err(error) = tree.set_focus(target.clone()) {
            let target = target.as_deref().unwrap_or("<clear>");
            eprintln!("[y901::app] 应用焦点 {target:?} 失败：{error}");
        }
    }

    fn assert_unique_ids(tree: &UiTree) {
        let duplicates = tree.duplicate_ids();
        assert!(
            duplicates.is_empty(),
            "y901::app 要求树内唯一 id；发现重复 id：{}",
            duplicates.join(", ")
        );
    }

    fn begin_shutdown(&mut self, reason: ShutdownReason) {
        if self.shutdown_notified {
            return;
        }
        self.shutdown_notified = true;
        self.shutdown_reason = reason;
        self.app.on_shutdown(&mut self.cx, reason);
        self.tasks.shutdown();
    }
}

impl<A: App> y901_runtime::Host for AppHost<A> {
    fn idle(&mut self, tree: &mut UiTree) {
        self.pump(tree);
    }

    fn event(&mut self, _tree: &mut UiTree, ev: &UiEvent) -> EventResult {
        self.app.on_event(ev, &mut self.cx)
    }

    fn on_window_event(&mut self, _tree: &mut UiTree, event: y901_runtime::WindowEvent) {
        self.app.on_window_event(event, &mut self.cx);
    }

    fn attach_waker(&mut self, waker: Arc<dyn y901_runtime::Waker>) {
        self.tasks.attach_waker(Arc::clone(&waker));
        let (has_backlog, previous) = self.cx.install_waker(Arc::clone(&waker));
        drop(previous);
        if has_backlog {
            waker.wake();
        }
    }

    fn on_close_request(&mut self, tree: &mut UiTree) -> bool {
        let approved = self.app.on_close_request(&mut self.cx);
        let _ = self.cx.take_exit_request();
        if !approved {
            self.pump(tree);
        } else if !self.shutdown_notified {
            // 只记录原因；真正的 on_shutdown/task 取消由 runtime 在最终 Tick
            // 与命令收尾之后调用 Host::on_shutdown 时统一执行。
            self.shutdown_reason = ShutdownReason::CloseApproved;
        }
        approved
    }

    fn take_exit_request(&mut self) -> bool {
        self.cx.take_exit_request()
    }

    fn take_theme_request(&mut self) -> Option<y901_ui::theme::Theme> {
        self.cx.take_theme_request()
    }

    fn on_session_end(&mut self, _tree: &mut UiTree, _info: y901_runtime::SessionEndInfo) {
        self.app.on_session_end(&mut self.cx);
        if !self.shutdown_notified {
            self.shutdown_reason = ShutdownReason::SessionEnd;
        }
    }

    fn on_lifecycle(&mut self, tree: &mut UiTree, event: y901_runtime::LifecycleEvent) {
        match event {
            y901_runtime::LifecycleEvent::Activated => {
                if !self.active {
                    self.active = true;
                    self.app.on_foreground(&mut self.cx);
                }
            }
            y901_runtime::LifecycleEvent::Deactivated => {
                // 失活后平台不再保证继续投递 Move/Up；先结束树内指针手势，
                // 避免控件停在“永远按着”的状态。重复事件幂等。
                let _ = tree.notify_pointer_capture_lost();
                if self.active {
                    self.active = false;
                    self.app.on_background(&mut self.cx);
                }
            }
            y901_runtime::LifecycleEvent::Suspended => {
                let _ = tree.notify_pointer_capture_lost();
                if !self.suspended {
                    self.suspended = true;
                    self.app.on_suspend(&mut self.cx);
                }
            }
            y901_runtime::LifecycleEvent::Resumed => {
                if self.suspended {
                    self.suspended = false;
                    self.app.on_resume(&mut self.cx);
                }
            }
        }
    }

    fn on_shutdown(&mut self, _tree: &mut UiTree) {
        self.begin_shutdown(self.shutdown_reason);
    }

    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool {
        let Some(msg) = self.registry.dispatch(&cmd) else {
            return false;
        };
        self.cx.send(msg);
        tree.invalidate_all();
        true
    }
}

impl<A: App> Drop for AppHost<A> {
    fn drop(&mut self) {
        if !self.shutdown_notified && !std::thread::panicking() {
            self.begin_shutdown(ShutdownReason::ForcedOrAbort);
        } else {
            self.tasks.shutdown();
        }
    }
}

/// 用当前平台运行时启动声明式应用。
///
/// 原生平台上，`PlatformRuntime::run` 会运行主循环并阻塞到窗口关闭或返回错误。
/// `wasm32` 上浏览器不能阻塞页面线程：`WasmRuntime::run` 安装控件树并启动
/// `requestAnimationFrame` 循环后立即返回 `Ok(())`；此后应用由浏览器帧回调驱动。
pub fn run_app<A: App>(app: A, options: y901_runtime::Options) -> Result<(), String> {
    let mut runtime = crate::create_runtime();
    let (host, tree) = AppHost::new(app);
    runtime.run(Box::new(host), Box::new(move || tree), options)
}

/// 在桌面平台启动多个独立窗口，每个窗口拥有独立的 App 实例。
///
/// `make(i)` 在对应窗口的宿主线程内创建应用；跨窗口状态必须由应用自行用
/// `Arc<Mutex<_>>` 等机制协调。Win32 / X11 可并行运行窗口，默认运行时实现串行；
/// 工厂调用顺序与失败语义见 [`y901_runtime::PlatformRuntime::run_many`]。
///
/// wasm32 只有单个 page/canvas，本函数直接返回
/// `Err("run_app_many: Web 后端只支持单 canvas")`，不会调用运行时多窗口入口。
pub fn run_app_many<A, F>(options_list: Vec<y901_runtime::Options>, make: F) -> Result<(), String>
where
    A: App,
    F: FnMut(usize) -> A + Send + 'static,
{
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (options_list, make);
        Err("run_app_many: Web 后端只支持单 canvas".to_string())
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut make = make;
        let mut runtime = crate::create_runtime();
        runtime.run_many(
            options_list,
            Box::new(move |index| {
                let (host, tree) = AppHost::new(make(index));
                (Box::new(host), tree)
            }),
        )
    }
}

/// 用当前平台运行时启动一个可动态管理窗口的声明式应用会话。
///
/// `initial` 是启动时的窗口列表；`make(WindowId, Options, SessionHandle)` 在对应
/// 窗口线程内为每个窗口创建独立的 `App` 实例。每个窗口的 `Cx::window_id()` /
/// `Cx::session()` 都指向该窗口自己的身份与共享会话句柄。应用可通过会话句柄在
/// 运行期调用 `open` / `close` / `focus` / `quit`。
///
/// 与 [`run_app_many`] 相同，窗口之间不共享状态或控件树；跨窗口协调由应用自行
/// 负责。Win32 / X11 支持运行期多窗口会话，默认后端返回 unsupported；wasm32
/// 固定为单 page/canvas，本函数直接返回不支持错误。空 `initial` 需要主动开窗时
/// 请使用 [`run_app_session_with_handle`]。
pub fn run_app_session<A, F>(initial: Vec<y901_runtime::Options>, make: F) -> Result<(), String>
where
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static,
{
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (initial, make);
        Err("run_app_session: Web 后端只支持单 canvas".to_string())
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut runtime = crate::create_runtime();
        run_app_session_on(runtime.as_mut(), initial, make)
    }
}

/// 启动声明式应用会话，并把共享会话句柄交给启动协调回调。
///
/// `on_ready` 在初始窗口请求提交后同步调用一次，可用于从空窗口启动时主动
/// `open` 一个窗口，或保存句柄做跨窗口协调。与
/// [`y901_runtime::PlatformRuntime::run_session_with_handle`] 相同，回调内只能
/// 同步提交请求，不能等待 `SessionEvent`，否则会与协调器自锁。
pub fn run_app_session_with_handle<A, F, R>(
    initial: Vec<y901_runtime::Options>,
    make: F,
    on_ready: R,
) -> Result<(), String>
where
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static,
    R: FnOnce(SessionHandle) + 'static,
{
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (initial, make, on_ready);
        Err("run_app_session_with_handle: Web 后端只支持单 canvas".to_string())
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut runtime = crate::create_runtime();
        run_app_session_with_handle_on(runtime.as_mut(), initial, make, on_ready)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn run_app_session_on<R, A, F>(
    runtime: &mut R,
    initial: Vec<y901_runtime::Options>,
    make: F,
) -> Result<(), String>
where
    R: y901_runtime::PlatformRuntime + ?Sized,
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static,
{
    runtime.run_session(initial, app_session_factory(make))
}

#[cfg(not(target_arch = "wasm32"))]
fn run_app_session_with_handle_on<R, A, F, C>(
    runtime: &mut R,
    initial: Vec<y901_runtime::Options>,
    make: F,
    on_ready: C,
) -> Result<(), String>
where
    R: y901_runtime::PlatformRuntime + ?Sized,
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static,
    C: FnOnce(SessionHandle) + 'static,
{
    runtime.run_session_with_handle(initial, app_session_factory(make), Box::new(on_ready))
}

#[cfg(not(target_arch = "wasm32"))]
fn app_session_factory<A, F>(mut make: F) -> y901_runtime::session::SessionWindowFactory
where
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static,
{
    Box::new(move |window_id, options, session| {
        let app = make(window_id, options, session.clone());
        let (host, tree) = AppHost::new_in_session(window_id, session, app);
        (Box::new(host), tree)
    })
}

/// 转义自动 ID 中的 key 组件，避免 `#`/`/` 破坏路径分段语义。
fn encode_key_component(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for ch in key.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '/' => out.push_str("%2F"),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Default)]
struct Attributes {
    disabled: bool,
    label: Option<String>,
    password: bool,
    show_text: bool,
    step: Option<f64>,
    number_range: Option<(f64, f64)>,
    decimals: Option<usize>,
    spinner_size: Option<f32>,
    selected: Option<usize>,
    selected_rows: Option<Vec<usize>>,
    selected_path: Option<Vec<usize>>,
    multi_select: bool,
    padding: Option<Edges>,
    background: Option<y901_ui::Color>,
    text_color: Option<y901_ui::Color>,
    font_size: Option<f32>,
    stick_to_bottom: Option<bool>,
    gap: Option<f32>,
    align: Option<Align>,
    justify: Option<Justify>,
}

enum ElementKind<M> {
    Text(String),
    Button {
        label: String,
        on_press: Box<dyn Fn() -> M>,
    },
    TextInput {
        value: String,
        on_change: Box<dyn Fn(&str) -> M>,
    },
    TextArea {
        value: String,
        on_change: Box<dyn Fn(&str) -> M>,
    },
    Checkbox {
        label: String,
        checked: bool,
        on_change: Box<dyn Fn(bool) -> M>,
    },
    RadioGroup {
        options: Vec<String>,
        selected: Option<usize>,
        on_change: Box<dyn Fn(usize) -> M>,
    },
    Switch {
        checked: bool,
        on_change: Box<dyn Fn(bool) -> M>,
    },
    Progress {
        value: f32,
    },
    Spinner,
    Slider {
        value: f32,
        on_change: Box<dyn Fn(f32) -> M>,
    },
    NumberInput {
        value: f64,
        on_change: Box<dyn Fn(f64) -> M>,
        on_submit: Option<Box<dyn Fn(f64) -> M>>,
    },
    Select {
        items: Vec<String>,
        selected: Option<usize>,
        on_change: Box<dyn Fn(usize) -> M>,
    },
    Tabs {
        items: Vec<String>,
        selected: usize,
        on_change: Box<dyn Fn(usize) -> M>,
    },
    Table {
        columns: Vec<y901_widgets::TableColumn>,
        rows: Vec<Vec<String>>,
        on_select: Box<dyn Fn(TableSelection) -> M>,
    },
    Tree {
        items: Vec<y901_widgets::TreeItem>,
        on_select: Box<dyn Fn(Vec<usize>) -> M>,
    },
    ListView {
        len: usize,
        row_height: f32,
        on_select: Box<dyn Fn(ListSelection) -> M>,
        painter: ListRowPainter,
    },
    Flex {
        axis: Axis,
        children: Vec<Element<M>>,
    },
    Scroll {
        child: Box<Element<M>>,
    },
    Custom {
        factory: CustomFactory,
        command_handler: Option<CustomCommandHandler<M>>,
    },
}

type CustomFactory = Box<dyn Fn(&str) -> Box<dyn Widget>>;
type ListRowPainter = Box<dyn FnMut(usize, Rect, &mut dyn RenderCtx)>;
type CustomCommandHandler<M> = Box<dyn Fn(&str, &Json) -> Option<M>>;
type CommandHandler<M> = Box<dyn Fn(&Json) -> Option<M>>;

fn parse_json_index(value: &Json) -> Option<usize> {
    let value = value.as_f64()?;
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > usize::MAX as f64 {
        return None;
    }
    Some(value as usize)
}

fn parse_json_finite_f64(value: &Json) -> Option<f64> {
    value.as_f64().filter(|value| value.is_finite())
}

fn parse_json_usize_array(value: &Json) -> Option<Vec<usize>> {
    let Json::Arr(items) = value else {
        return None;
    };
    items.iter().map(parse_json_index).collect()
}

fn parse_json_unit_interval(value: &Json) -> Option<f32> {
    let value = value.as_f64().filter(|value| value.is_finite())?;
    let value = value as f32;
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(0.0, 1.0))
}

struct CommandRegistry<M> {
    handlers: HashMap<String, CommandHandler<M>>,
    fallback: Option<CustomCommandHandler<M>>,
}

impl<M> Default for CommandRegistry<M> {
    fn default() -> Self {
        Self {
            handlers: HashMap::new(),
            fallback: None,
        }
    }
}

impl<M> CommandRegistry<M> {
    fn register(&mut self, name: String, handler: impl Fn(&Json) -> Option<M> + 'static) {
        if self.handlers.contains_key(&name) {
            panic!("y901::app 命令名重复：{name}");
        }
        self.handlers.insert(name, Box::new(handler));
    }

    fn register_fallback(&mut self, handler: CustomCommandHandler<M>) {
        if self.fallback.is_some() {
            panic!("y901::app 只允许一个 custom 命令回退处理器");
        }
        self.fallback = Some(handler);
    }

    fn dispatch(&self, cmd: &Command) -> Option<M> {
        let Command::App { name, args } = cmd else {
            return None;
        };
        if let Some(handler) = self.handlers.get(name) {
            return handler(args);
        }
        self.fallback
            .as_ref()
            .and_then(|handler| handler(name, args))
    }
}

#[cfg(test)]
mod tests;
