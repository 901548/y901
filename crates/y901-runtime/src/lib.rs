//! 运行时公共接口。
//!
//! 本 crate 只定义与 GUI 事件循环相关的抽象（`Host`、`Waker`、`Options`），
//! 不引入任何 agent / RPC / MCP 依赖。
//!
//! 依赖方向：
//!
//! ```text
//! y901-runtime -> y901-ui
//! y901-backend-* -> y901-runtime
//! y901-app      -> y901-shell / y901-backend-win32
//! ```
#![deny(missing_docs)]
use y901_ui::{
    Command, DroppedFile, EventResult, Key, Modifiers, MouseButton, PointerId, PointerKind, Size,
    UiEvent, UiTree,
};

/// 渲染后端抽象（跨平台 v3 阶段 1）。
pub mod gfx;

/// 原生桌面开发者诊断入口（feature `desktop-debug`）。
///
/// 模块只在原生目标编译。它是进程内、按窗口绑定的 API，不启动网络监听；
/// 所有 `UiTree` 读取和帧统计聚合都发生在 UI 线程的 `run_loop` 帧边界。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub mod debug;

/// 统一诊断包的脱敏导出。
///
/// 从桌面 `DebugSnapshot` 或 Web 统一快照 JSON 逐项 allowlist 重建一份可对外
/// 提交的 JSON，不复制控件文本、输入内容、剪贴板、IME、路径或 action 参数。
/// Web 仅需纯 JSON 函数，因此本模块不绑定桌面目标。
pub mod diagnostic;

/// 原生桌面 Inspector overlay（feature `desktop-debug`）。
///
/// Inspector 与业务树隔离：关闭时不遍历树；打开后由后端在主树之后绘制，
/// 不进入业务命中、焦点或无障碍树。
#[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
pub mod inspector;

/// 平台后端之间**逐段同构**的事件循环骨架（原 y901-backend-common::runtime）。
pub mod runtime;

/// 事件循环需要的最小窗口抽象（原 y901-backend-common::window）。
pub mod window;

// 模块自带 `//!` 文档；不要额外加 `///`，否则 intra-doc 链接会按 crate 根作用域解析。
pub mod task;

pub use window::{WindowAttributes, WindowPosition, WindowSize};

/// 应用会话与运行期多窗口管理。
pub mod session;

// 模块自带 `//!` 文档（含 intra-doc 链接）。**不要在这里加 `///`**：
// 外层文档与内层文档会被合并，而链接按**父作用域**（crate 根）解析，
// 于是 `[Stage]` / `[enabled]` 这些模块内条目会全部变成断链（rustdoc -D warnings 会红）。
pub mod render_stats;

/// 帧时直方图（`Y901_PROFILE`）与 Web debug `profile` 的共享 schema。
pub use runtime::profile;

/// 桌面 `DebugProbe` 与 Web `debug_*` 统一诊断快照的 schema 版本。
///
/// 两边必须从同一常量生成 `schemaVersion`；升级诊断字段时只改这里。
pub const DEBUG_SNAPSHOT_SCHEMA_VERSION: u16 = 1;

/// 业务侧回调：App 与 Demo 实现它。
///
/// 运行时不认识任何业务，只在合适的时机回调这些方法。
/// 跨线程唤醒器：后台线程（PTY/RPC/网络）用它打断主循环的阻塞等待。
///
/// 为什么需要：主循环空闲时阻塞等待 Windows 消息（0% CPU），
/// 此时"管道里来了数据"不产生消息，必须显式唤醒，否则要等下一次输入。
pub trait Waker: Send + Sync + 'static {
    /// 唤醒主循环跑一帧。
    fn wake(&self);
}

/// 操作系统会话结束的原因。
///
/// 这是“当前登录会话即将结束”的**不可否决**通知，不是用户点击窗口关闭。
/// Win32 后端从 `WM_QUERYENDSESSION` / `WM_ENDSESSION` 的 `lParam` 映射；
/// 其他平台目前不会产生该信息。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionEndInfo {
    logoff: bool,
    critical: bool,
    close_application: bool,
}

impl SessionEndInfo {
    /// 构造会话结束信息。
    ///
    /// - `logoff`：用户注销；
    /// - `critical`：关键关机，系统不会因应用否决而等待；
    /// - `close_application`：应用被要求关闭（例如安装程序请求）。
    pub const fn new(logoff: bool, critical: bool, close_application: bool) -> Self {
        Self {
            logoff,
            critical,
            close_application,
        }
    }

    /// 是否是用户注销。
    pub const fn logoff(&self) -> bool {
        self.logoff
    }

    /// 是否是关键关机。
    pub const fn critical(&self) -> bool {
        self.critical
    }

    /// 是否是“应用被要求关闭”。
    pub const fn close_application(&self) -> bool {
        self.close_application
    }
}

type SessionEndQueryFn = dyn Fn(SessionEndInfo) -> bool + Send + Sync + 'static;

/// 会话结束查询守卫：平台在询问“能否结束当前登录会话”时**同步**调用。
///
/// 返回 `true` 表示允许，`false` 表示否决。回调运行在 GUI 线程的消息处理路径中，
/// 必须快速返回：不要弹模态框、阻塞等待主循环、创建窗口或重入消息泵。它适合检查
/// 一个已经维护好的 `Arc<AtomicBool>` / 共享状态。
///
/// 回调 panic 会被捕获并按“否决”处理，避免 panic 跨越 `extern "system"` 边界。
/// 关键关机（[`SessionEndInfo::critical`]）即使回调返回 `false` 也不能被平台阻止。
#[derive(Clone)]
pub struct SessionEndGuard {
    query: std::sync::Arc<SessionEndQueryFn>,
}

impl SessionEndGuard {
    /// 用闭包构造守卫。
    pub fn new(query: impl Fn(SessionEndInfo) -> bool + Send + Sync + 'static) -> Self {
        Self {
            query: std::sync::Arc::new(query),
        }
    }

    /// 执行查询；回调 panic 时返回 `false`（否决）。
    pub fn allows(&self, info: SessionEndInfo) -> bool {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.query)(info)))
            .unwrap_or_else(|_| {
                eprintln!("[y901] 会话结束查询回调 panic；按否决处理");
                false
            })
    }
}

impl std::fmt::Debug for SessionEndGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionEndGuard(<callback>)")
    }
}

/// 应用窗口/进程生命周期变化（平台无关）。
///
/// 由后端把平台事件（窗口激活、最小化、系统挂起、浏览器 hidden/visible 等）
/// 翻译成 `RawEvent::Lifecycle` 后交给 runtime。`Activated` / `Deactivated`
/// 与 `Suspended` / `Resumed` 是两条独立的状态轴：窗口可以失活但仍未挂起，
/// 也可以在前台运行时被系统挂起后恢复。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LifecycleEvent {
    /// 窗口进入前台并成为活动窗口。
    Activated,
    /// 窗口失去前台活动状态。
    Deactivated,
    /// 应用/窗口被挂起（系统休眠、浏览器页面隐藏等）。
    Suspended,
    /// 应用/窗口从挂起中恢复。
    Resumed,
}

/// 窗口状态：由平台在尺寸/可见性变化时上报。
///
/// 它描述的是**操作系统层面的窗口状态**，不是控件可见性。应用通过
/// [`Host::on_window_event`] 观察；`UiTree` 只关心可渲染客户区，不保存这个状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowState {
    /// 普通可见窗口（含从最小化恢复）。
    Normal,
    /// 最小化（客户区不可渲染）。
    Minimized,
    /// 最大化。
    Maximized,
}

/// 窗口级事件（非输入事件）。
///
/// 与 [`RawEvent`] 的输入事件分开：它们不影响命中测试，但应用需要据此
/// 保存布局、暂停动画或更新标题栏状态。平台未上报的信息不会伪造。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowEvent {
    /// 客户区左上角移动（屏幕坐标，物理像素）。
    ///
    /// 平台只提供客户区原点（Win32 `WM_MOVE`、X11 `TranslateCoordinates`），
    /// 因此这里不声称是外框坐标；需要外框时请自行加上边框/标题栏尺寸。
    Moved {
        /// 屏幕坐标 X（物理像素）。
        x: i32,
        /// 屏幕坐标 Y（物理像素）。
        y: i32,
    },
    /// 窗口状态变化。
    StateChanged(WindowState),
    /// 显示器拓扑、分辨率或工作区可能发生变化。
    ///
    /// 这是“需要重新查询显示环境”的通知，不携带显示器快照：不同平台对
    /// 显示器身份、排列和工作区的能力不一致，伪造统一结构会误导应用。
    /// 后端不保证一次物理变化只产生一条事件；应用应做去抖并只在下一次
    /// 需要布局或恢复窗口位置时查询。Win32 来源为 `WM_DISPLAYCHANGE`。
    DisplayChanged,
    /// 设备像素比/DPI 缩放变化（`1.0` = 96 DPI）。
    ScaleChanged(f32),
}

/// 应用层契约：平台运行时只负责窗口与事件，业务判断（命令、策略、快照去向）都由 Host 决定。
pub trait Host {
    /// 每帧空闲：抽事件队列、驱动 Tick、推送订阅。
    fn idle(&mut self, tree: &mut UiTree);

    /// 接收唤醒器（平台层在窗口创建后调用一次）。
    ///
    /// 默认实现：忽略——这样不关心异步唤醒的 Host 无需改动。
    /// 需要它的 Host 应保存起来，交给后台线程在"有数据"时 `wake()`。
    fn attach_waker(&mut self, _waker: std::sync::Arc<dyn Waker>) {}

    /// 处理一条应用级命令。返回 `true` 表示已处理。
    fn command(&mut self, tree: &mut UiTree, cmd: Command) -> bool;

    /// 事件钩子（在 `tree.dispatch` 之前调用）。
    fn event(&mut self, _tree: &mut UiTree, _ev: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    /// 窗口关闭意图需要 Host 审批时调用。
    ///
    /// 返回 `true` 表示批准关闭，事件循环将在本帧处理完后退出；
    /// 返回 `false` 表示否决，窗口、Host 与 `UiTree` 均保持原状，事件循环继续。
    ///
    /// 关闭意图可能来自平台 [`RawEvent::Close`]，也可能来自 Host 在
    /// [`Host::take_exit_request`] 中主动请求。同一帧里的多个关闭意图会合并为
    /// 一次调用；本批所有非关闭事件、组件命令与 [`Host::idle`] 都会先执行完，
    /// 再询问 Host，因此关闭决策能看到本帧最新的应用状态，也不会吞掉同批事件。
    ///
    /// 平台已经不可恢复的强制终止不会经过本方法，见
    /// [`crate::window::WindowBackend::take_forced_close`]。
    /// 默认返回 `true`，保持既有“点关闭按钮即退出”的行为。
    fn on_close_request(&mut self, _tree: &mut UiTree) -> bool {
        true
    }

    /// 应用主动请求关闭窗口。
    ///
    /// runtime 每帧在事件、命令、idle 与动画处理完成后取一次；返回 `true`
    /// 视为本帧出现关闭意图，仍会走 [`Host::on_close_request`] 审批，因此应用
    /// 可以再次否决（例如弹出未保存确认）。一次请求只消费一次；默认 `false`
    /// 表示不支持。
    ///
    /// 与 [`RawEvent::Close`] 同帧出现时只合并为一次 `on_close_request` 调用。
    fn take_exit_request(&mut self) -> bool {
        false
    }

    /// 操作系统会话即将结束时的最终通知（不可否决）。
    ///
    /// 平台已经确认会话将要结束；`run_loop` 会在本帧命令与空闲回调之后调用本方法，
    /// 再执行最终 Tick 与命令收尾，然后退出事件循环。应用应在这里保存状态、停止后台
    /// 任务；不要假设窗口还能再渲染一帧。默认空实现。
    fn on_session_end(&mut self, _tree: &mut UiTree, _info: SessionEndInfo) {}

    /// 应用窗口/进程生命周期变化。
    ///
    /// runtime 在收到 [`RawEvent::Lifecycle`] 时调用；同一帧内仍会按正常顺序执行
    /// 命令、[`Host::idle`] 和动画。默认空实现。
    fn on_lifecycle(&mut self, _tree: &mut UiTree, _event: LifecycleEvent) {}

    /// 窗口级事件：移动、状态变化、DPI/缩放变化。
    ///
    /// 与 [`Host::on_lifecycle`] 分开：激活/挂起描述应用生命周期，本钩子描述
    /// 窗口几何与显示状态。默认空实现。实现方不得在这里同步重建控件树；
    /// 需要界面变化时设置标记，由后续 [`Host::idle`] 统一处理。
    fn on_window_event(&mut self, _tree: &mut UiTree, _event: WindowEvent) {}

    /// 事件循环终止前的最终宿主收尾（正常关闭、会话结束、强制关闭、会话 Abort
    /// 以及 panic 恢复路径都会尝试恰好调用一次）。
    ///
    /// 与 [`Host::on_session_end`] 不同，本方法不携带平台原因，保证在最终 Tick
    /// 与命令收尾之后调用，用于释放宿主拥有的资源（后台任务、缓存、连接等）。
    /// 实现不应再派发 UI 事件或依赖下一次渲染。默认空实现。
    fn on_shutdown(&mut self, _tree: &mut UiTree) {}

    /// 应用请求切换主题（`Host` 表达意图，平台层执行）。
    ///
    /// 返回：`Some(theme)` = 请求切换，平台层在本帧末尾应用；`None` = 无请求。
    /// 一次请求只生效一次（平台层取走后即清空），避免每帧重复设置。
    /// 默认实现返回 `None`（不支持运行时切换的宿主无需实现）。
    fn take_theme_request(&mut self) -> Option<y901_ui::theme::Theme> {
        None
    }

    /// 平台检测到系统主题偏好变化，运行时已自动应用新主题。
    ///
    /// 仅当窗口通过 [`Options::theme_mode`] 选择了
    /// [`y901_ui::theme::ThemeMode::System`] 时才会调用。调用发生在
    /// `WindowBackend::set_theme` 成功并使整树失效之后；宿主无需再次设置主题，
    /// 但可以借此更新非绘制状态（例如自绘图标缓存或日志）。
    ///
    /// 默认空实现。手动 `.theme(..)` 固定主题、未启用系统跟随、平台没有
    /// 可观察的主题变化信号时都不会调用。
    fn on_system_theme_changed(&mut self, _theme: y901_ui::theme::Theme) {}

    /// 应用请求切换字体（族名 + 字号）。
    ///
    /// 返回：`Some(font)` = 请求切换；`None` = 无请求。
    /// 失败语义由平台层决定：字体加载失败时保留旧字体，并在 stderr 报告。
    fn take_font_request(&mut self) -> Option<FontConfig> {
        None
    }

    /// 应用请求一帧真实 backbuffer 快照。
    ///
    /// 返回 `true` 时，平台层会在本帧 present 前 request，并在 render 后
    /// 通过 [`Host::on_snapshot`] 回传 BGRA 像素。应用通常由快捷键（F12）
    /// 或菜单置位，再把 PNG 落盘。
    fn take_snapshot_request(&mut self) -> bool {
        false
    }

    /// 收到真实 backbuffer 像素：`pixels` 为 BGRA，长度 = width*height*4。
    ///
    /// 在 UI 线程、present 之后调用；实现方负责编码 PNG，不要做长耗时操作。
    fn on_snapshot(&mut self, _pixels: &[u8], _width: u32, _height: u32) {}

    /// 组件请求把 IME 候选窗钉到某处时调用。
    ///
    /// 默认实现直接消费 `UiTree` 里控件（`TextInput` / `TextArea` / `Table`）
    /// 在组字事件中提交的主窗口客户区锚点。应用可以覆盖它来做坐标变换；
    /// 但**不要返回 `None` 后假装组件会自己定位**——Win32/X11 后端只会在
    /// 这里拿到坐标后调用平台 IME API，返回 `None` 会让候选窗落在屏幕角落。
    fn ime_position(&mut self, tree: &mut UiTree) -> Option<(f32, f32)> {
        tree.take_pending_ime()
            .or_else(|| tree.focused_ime_anchor())
            .map(|pos| (pos.x, pos.y))
    }
}

/// 窗口工厂：每个窗口调一次，返回它自己的 `(Host, UiTree)`。
///
/// 为何是工厂而非实例：`Host` 与 `UiTree` **都不是 `Send`**，
/// 必须在各自线程内创建；工厂本身需 `Send`（它会被多个线程调用）。
///
/// 抽成别名也是为了让 `run_many` 的签名可读（否则 clippy 报 `type_complexity`）。
pub type WindowFactory = Box<dyn FnMut(usize) -> (Box<dyn Host>, UiTree) + Send>;

/// 可失败窗口工厂：与 [`WindowFactory`] 相同，但允许在窗口启动前报告错误。
///
/// 供需要把应用初始化失败以 `Result` 返回、而不是 panic 的调用方（例如
/// `y901::run_app_many`）使用。工厂返回的 `Err` 会带上窗口序号，作为
/// [`PlatformRuntime::try_run_many`] 的错误返回；不会创建半初始化窗口。
pub type TryWindowFactory = Box<dyn FnMut(usize) -> Result<(Box<dyn Host>, UiTree), String> + Send>;

/// 平台侧：每个后端实现一次。
pub trait PlatformRuntime {
    /// 跑完整主循环（建窗 → 事件 → 重绘 → 直到关闭）。
    ///
    /// ## 为什么是 `&mut self` 而不是静态方法
    ///
    /// 只有取 `&mut self`，才能写成 `Box<dyn PlatformRuntime>` 并在运行时选后端；
    /// 静态方法在 `dyn` 上不可调用（它不在 vtable 里），那就只能编译期选后端——
    /// 业务层就得认识具体类型。
    fn run(
        &mut self,
        host: Box<dyn Host>,
        build: Box<dyn FnOnce() -> UiTree>,
        options: Options,
    ) -> Result<(), String>;

    /// 跑**多个窗口**。
    ///
    /// 默认实现是**串行**（关一个再起下一个），用于不支持并行的后端；
    /// 支持并行的后端（Win32 / X11）应覆写为"每窗口一线程"。
    ///
    /// ## 为何传工厂而非实例
    ///
    /// `Host` 与 `UiTree` **都不是 `Send`**（`Host` trait 无 `Send` bound，
    /// `UiTree.root` 是 `Box<dyn Widget>`）。所以它们**必须在各自线程内创建**，
    /// 不能先在主线程构造再传进线程。
    /// `make` 本身需要 `Send`（它会被各线程调用）。
    ///
    /// ## 语义（**实现相关**）
    ///
    /// | 实现 | 执行 | 错误 |
    /// |---|---|---|
    /// | 默认（占位后端） | 串行，关一个起下一个 | 遇错即停 |
    /// | Win32 | 并行帧循环；工厂按索引串行调用 | 全部跑完再聚合 |
    /// | X11 | 并行，所有窗口同时起 | 全部跑完再聚合 |
    ///
    /// **若你的代码依赖具体语义**（例如"必须在第一个窗口关闭后再起第二个"），
    /// 请使用具体类型（`Win32Runtime`）而不是 `Box<dyn PlatformRuntime>`。
    ///
    /// ## 契约（**所有实现都保证**）
    ///
    /// - 对每个**成功创建并启动运行时**的窗口，`make` 恰好调用一次，索引范围为
    ///   `0..options_list.len()`；若后端在调用工厂前建窗失败，则该窗口不调用工厂；
    /// - 返回的建窗/运行时错误信息带窗口序号（格式 `窗口 {i}: {e}`）；
    /// - 并行实现会等待所有已启动窗口结束；正常关闭或错误返回后释放各自资源。
    /// - 每个窗口的事件只交给自己的 `Host`/`UiTree`，命令也只回派给该窗口的 Host；
    ///   关闭一个窗口不会消费或丢弃其他窗口的待处理事件。
    /// - `make(i)` 的 `i` 是启动列表中的固定索引，用于创建与错误定位，不是跨运行期
    ///   稳定的窗口身份。需要运行期稳定身份和动态增删窗口时使用 `run_session`；
    ///   实现不得让 Host 初始化或命令归属依赖与 `i` 无关的线程调度顺序。
    ///
    /// **不提供**跨窗口广播或按目标投递 API，也**不承诺**跨窗口 focus/label 命名
    /// 或共享状态同步；需要这些语义的应用必须自行实现协调层并定义顺序。当前运行时
    /// 只提供各自 host/tree 的隔离及后端窗口的并行启动。WASM 仍是单 page/canvas，
    /// 不支持该多窗口契约。
    ///
    /// 契约内的行为**可被测试保证**；契约外的行为（串行 vs 并行）由具体实现决定。
    fn run_many(
        &mut self,
        options_list: Vec<Options>,
        mut make: WindowFactory,
    ) -> Result<(), String> {
        for (i, options) in options_list.into_iter().enumerate() {
            let (host, tree) = make(i);
            // `run` 收 `FnOnce`，而工厂已经把树造好了 —— 用闭包包一层。
            // 不改 `run` 签名：那会动到两个后端与全部测试。
            // 错误带窗口序号：多窗口下"哪个窗口失败"是必要信息。
            if let Err(e) = self.run(host, Box::new(move || tree), options) {
                return Err(format!("窗口 {i}: {e}"));
            }
        }
        Ok(())
    }

    /// 运行**多个窗口**，并允许窗口工厂返回初始化错误。
    ///
    /// 语义与 [`PlatformRuntime::run_many`] 相同，但窗口工厂返回 `Result`：
    /// `Err(error)` 会中止对应窗口的启动并以 `窗口 {i}: {error}` 返回。
    /// 错误文本始终带窗口序号；`make(i)` 的索引、调用顺序与失败后是否继续
    /// 启动其他窗口由具体后端实现（与 `run_many` 一致）。
    ///
    /// 默认实现为串行：遇到工厂或运行错误立即返回，不继续后续窗口。Win32、
    /// X11 与 Wayland 覆写为各自的多窗口模型。WASM 仍是单 page/canvas，不支持
    /// 该多窗口契约。
    fn try_run_many(
        &mut self,
        options_list: Vec<Options>,
        mut make: TryWindowFactory,
    ) -> Result<(), String> {
        for (i, options) in options_list.into_iter().enumerate() {
            let (host, tree) = make(i).map_err(|error| format!("窗口 {i}: {error}"))?;
            if let Err(error) = self.run(host, Box::new(move || tree), options) {
                return Err(format!("窗口 {i}: {error}"));
            }
        }
        Ok(())
    }

    /// 运行一个可动态管理窗口的应用会话。
    ///
    /// `initial` 是启动时的窗口列表；之后应用可以保存
    /// [`session::SessionHandle`] 并调用 `open` / `close` / `focus` / `quit`。
    /// 所有窗口关闭后返回。默认实现返回
    /// [`session::SessionError::Unsupported`] 对应的错误文本；当前 Win32 与 X11
    /// 覆写该方法，Web 明确保持单 canvas。Win32/X11 的旧入口在 `initial` 为空时
    /// 保持兼容行为：立即返回 `Ok(())`，不调用窗口工厂，也不创建可用句柄；
    /// 其他后端仍返回 unsupported。需要从空窗口启动时请改用
    /// [`PlatformRuntime::run_session_with_handle`]。
    ///
    /// 与 [`PlatformRuntime::run_many`] 不同，会话模式允许在运行期改变窗口集合，
    /// 因此 `WindowId` 是公开身份，窗口线程下标不再是身份。
    fn run_session(
        &mut self,
        initial: Vec<Options>,
        make: crate::session::SessionWindowFactory,
    ) -> Result<(), String> {
        let _ = (initial, make);
        Err("run_session: 当前后端不支持运行期多窗口会话".to_string())
    }

    /// 运行一个可动态管理窗口的应用会话，并把已创建的句柄交给调用方。
    ///
    /// `on_ready` 在初始窗口请求提交后于协调器线程同步执行一次；即使 `initial`
    /// 为空也会调用。回调内只能同步提交请求，禁止等待 [`session::SessionEvent`]
    /// （尤其 `Opened` / `OpenFailed`）：协调器此时阻塞在回调里，等待事件会自锁。
    /// 空 `initial` 的回调必须同步发起 `open` 或 `quit`；否则回调返回后会话会
    /// 关闭 open gate、排空已入队请求，并在没有存活窗口时立即正常结束。异步
    /// `open` 不提供保活保证。成功返回只表示会话已经结束，窗口级结果通过
    /// [`session::SessionEvent`] 观察。
    ///
    /// 默认实现返回 unsupported 错误；Win32 与 X11 覆写该方法。Web 仍固定为
    /// 单 page/canvas，不提供多窗口会话。
    fn run_session_with_handle(
        &mut self,
        initial: Vec<Options>,
        make: crate::session::SessionWindowFactory,
        on_ready: Box<dyn FnOnce(crate::session::SessionHandle)>,
    ) -> Result<(), String> {
        let _ = (initial, make, on_ready);
        Err("run_session_with_handle: 当前后端不支持运行期多窗口会话".to_string())
    }

    /// 运行一个可动态管理窗口的应用会话，并允许窗口工厂返回初始化错误。
    ///
    /// 与 [`PlatformRuntime::run_session`] 语义相同；窗口工厂返回 `Err(error)`
    /// 时，该窗口线程以错误收尾并记录到 `SessionEvent::Closed { error }` 与
    /// 会话返回错误中，而不是通过 panic 传递。默认实现返回 unsupported 错误；
    /// Win32、X11 与 Wayland 覆写该方法。
    fn try_run_session(
        &mut self,
        initial: Vec<Options>,
        make: crate::session::TrySessionWindowFactory,
    ) -> Result<(), String> {
        let _ = (initial, make);
        Err("run_session: 当前后端不支持运行期多窗口会话".to_string())
    }

    /// 运行可动态管理窗口的应用会话，暴露会话句柄，并允许窗口工厂返回初始化错误。
    ///
    /// `on_ready` 的调用时机与约束同 [`PlatformRuntime::run_session_with_handle`]。
    /// 工厂错误会进入会话错误汇总，不会以 panic 传播。默认实现返回 unsupported
    /// 错误；Win32、X11 与 Wayland 覆写该方法。
    fn try_run_session_with_handle(
        &mut self,
        initial: Vec<Options>,
        make: crate::session::TrySessionWindowFactory,
        on_ready: Box<dyn FnOnce(crate::session::SessionHandle)>,
    ) -> Result<(), String> {
        let _ = (initial, make, on_ready);
        Err("run_session_with_handle: 当前后端不支持运行期多窗口会话".to_string())
    }
}

/// 后端实现 `PlatformRuntime::run_session_with_handle` 的内部桥接。
///
/// `run_with_spawner_with_handle` 位于 `session` 模块并保持 crate 内可见；后端
/// 通过本函数接入同一套协调器，不复制会话生命周期逻辑。业务代码应使用
/// [`PlatformRuntime::run_session_with_handle`]，不要直接调用本函数。
#[doc(hidden)]
pub fn run_session_with_handle_spawner<S: crate::session::SessionSpawner>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: crate::session::SessionWindowFactory,
    on_ready: Box<dyn FnOnce(crate::session::SessionHandle)>,
) -> Result<(), String> {
    crate::session::run_with_spawner_with_handle(spawner, initial, make, move |handle| {
        on_ready(handle)
    })
}

/// 后端实现 `PlatformRuntime::try_run_session_with_handle` 的内部桥接。
///
/// 与 [`run_session_with_handle_spawner`] 相同，但接受可失败窗口工厂。
/// 业务代码应使用 [`PlatformRuntime::try_run_session_with_handle`]，不要直接
/// 调用本函数。
#[doc(hidden)]
pub fn run_session_with_handle_spawner_try<S: crate::session::SessionSpawner>(
    spawner: &mut S,
    initial: Vec<Options>,
    make: crate::session::TrySessionWindowFactory,
    on_ready: Box<dyn FnOnce(crate::session::SessionHandle)>,
) -> Result<(), String> {
    crate::session::run_with_spawner_with_handle_try(spawner, initial, make, move |handle| {
        on_ready(handle)
    })
}

/// 不透明的窗口句柄：**业务与组件永远不接触 `HWND`/`XID`/`NSWindow*`**。
///
/// 包含尺寸与 `scale`（HiDPI），因为它们是平台无关的事实；
/// 底层句柄只供后端自己解包（而不是业务层）。
#[derive(Clone, Copy, Debug)]
pub struct WindowHandle {
    raw: gfx::PlatformWindowHandle,
    width: u32,
    height: u32,
    /// 物理像素 / 逻辑像素。Windows 通常 1.0，macOS Retina 2.0，Linux 可能 1.25/1.5。
    scale: f32,
}

impl WindowHandle {
    /// 由后端构造（业务不应调用）。
    pub fn new(raw: gfx::PlatformWindowHandle, width: u32, height: u32, scale: f32) -> Self {
        Self {
            raw,
            width,
            height,
            scale: if scale > 0.0 { scale } else { 1.0 },
        }
    }

    /// 逻辑尺寸。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 比例因子（物理/逻辑）。
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// 底层句柄（**只给后端用**）。
    pub fn raw(&self) -> gfx::PlatformWindowHandle {
        self.raw
    }
}

/// 事件源：把"事件从哪来"藏在实现里（Win32 消息队列 / X11 socket / Cocoa runloop）。
///
/// 和 `Presenter` 分开的理由：桥接两者的时机完全不同——
/// 事件源负责阻塞等待，`Presenter` 负责一帧像素上屏；合并会让每个平台各写一遍重绘策略。
pub trait EventSource {
    /// 取一批事件；`timeout_ms = 0` 表示不阻塞。
    fn poll(&mut self, timeout_ms: u32) -> Vec<RawEvent>;

    /// 跨线程唤醒句柄（后台线程用它打断 `poll` 的阻塞）。
    fn waker(&self) -> std::sync::Arc<dyn Waker>;
}

/// 像素呈现器：**纯 CPU 后端的统一出口**。
///
/// 为什么是 `&[u8]` 而不是 `Vec<u32>`：三个平台的底层都吃字节布局（
/// GDI `StretchDIBits` / X11 `PutImage` / `CGImage`），逐像素类型对接反而多一层转换。
/// 格式约定：**BGRA（预乘 alpha）**，行主序，与 `SoftBackend` 的缓冲区完全一致。
pub trait Presenter {
    /// 调整呈现尺寸（缓冲区重建）。
    fn resize(&mut self, width: u32, height: u32) -> Result<(), String>;

    /// 把一帧 BGRA 像素贴到窗口客户区。
    fn present(&mut self, pixels: &[u8], width: u32, height: u32) -> Result<(), String>;
}

/// 窗口参数。
#[derive(Clone, Debug)]
/// **推荐用 `Options::new(..)` + 链式构建器**，不要用字面量构造：
/// 字段目前仍是 `pub`（历史原因），但 0.7.0 会私有化，届时字面量构造会失效。
/// 现在改用 builder，将来升级就不用改代码。
pub struct Options {
    /// 窗口标题。
    title: String,
    /// **客户区**宽度，单位 **DIP**（逻辑像素，96 DPI = 1:1）。
    ///
    /// 实际物理像素 = `round(DIP × dpi_scale)`：125% 缩放下 `640` 会得到 800 像素客户区，
    /// 与 Windows 其它应用一致（见 `docs/design/dpi-policy.md`）。
    width: u32,
    /// **客户区**高度，单位 **DIP**。缩放规则同 [`Options::width`]。
    height: u32,
    /// 主题（`None` = [`y901_ui::theme::DARK_THEME`]）。
    ///
    /// 主题是**渲染属性**，由后端持有；`UiTree` 不保存主题（树不关心颜色）。
    /// 启动时可直接注入具体主题（例如用 `y901::system_theme()` +
    /// `Theme::resolve(ThemeMode::System, ..)` 解析系统偏好）；运行期切换通过
    /// [`Host::take_theme_request`] 约定的请求通道完成（`y901::app::Cx::set_theme`
    /// 会写入该请求，平台层在帧末应用）。
    theme: Option<y901_ui::theme::Theme>,
    /// 启动主题模式；`Some(ThemeMode::System)` 同时启用平台系统主题跟随。
    ///
    /// 与 `theme` 互斥：`.theme(..)` 与 `.theme_mode(..)` 后写者生效，避免
    /// “固定主题 + 跟随系统”同时存在时出现无法解释的覆盖顺序。
    theme_mode: Option<y901_ui::theme::ThemeMode>,
    /// 字体（`None` = NSimSun / 16px）。
    font: Option<FontConfig>,
    /// borderless fullscreen（无边框全屏）。
    ///
    /// 与环境变量 `Y901_FULLSCREEN` 取 **OR**：
    /// 环境变量保留为测试覆盖手段（无需改代码即可跑全屏场景）。
    fullscreen: bool,
    /// 实验性：浮层超出窗口客户区时，交给平台创建独立弹层表面。
    ///
    /// 默认关闭，保持现有窗口内浮层行为。当前只有 Win32 后端实现；
    /// 其他平台即使开启也继续使用窗口内浮层。
    native_popups: bool,
    /// 会话结束查询守卫（Win32 `WM_QUERYENDSESSION`）。
    session_end_guard: Option<SessionEndGuard>,
    /// 启动期窗口属性；未显式设置时保持平台默认。
    window_attributes: WindowAttributes,
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    debug_probe: Option<crate::debug::DebugProbe>,
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    inspector: crate::inspector::InspectorOptions,
}

/// 字体配置：族名 + 逻辑像素字号。
///
/// **注意**：字号是**全局**的——文本引擎只用一个字号，
/// 不支持同一文档内不同字号（富文本）。若将来需要富文本，
/// 再给 `TextStyle` 加 `font_size` 字段并让 `measure_text` 读它。
#[derive(Clone, Debug, PartialEq)]
pub struct FontConfig {
    /// 字体族名（DirectWrite family name），例如 `"NSimSun"` / `"JetBrains Mono"`。
    family: String,
    /// 字号（逻辑像素）。
    size: f32,
}

impl FontConfig {
    /// 新建字体配置：族名 + **逻辑像素**字号（96 DPI 下 1:1；125% 缩放下会被乘）。
    ///
    /// 为什么改成构造器：与 [`Options`] 同一个原因 —— 公开字段结构体每加字段都破坏一次。
    pub fn new(family: impl Into<String>, size: f32) -> Self {
        Self {
            family: family.into(),
            size,
        }
    }

    /// 字体族名。
    pub fn family(&self) -> &str {
        &self.family
    }

    /// 字号（逻辑像素）。
    pub fn size(&self) -> f32 {
        self.size
    }
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: "NSimSun".to_string(),
            size: 16.0,
        }
    }
}

impl FontConfig {
    /// **现代比例字体**（Windows 10/11 自带）：`Microsoft YaHei UI`。
    ///
    /// ⚠️ **先读这段再用**：Y901 的文本模型是**等宽 cell**
    /// （`cell_metrics_for` 固定按 `0.5em × 1em` 出 cell，绘制时按 `cell_span × cell.w` 步进），
    /// 所以比例字体只会被"按固定步进"放置 —— 字母间距会不均匀、窄字母偏松、
    /// 中文与西文混排时位置会偏。**它适合做视觉试验，不适合当默认**。
    ///
    /// 默认仍是 `NSimSun`（等宽、中英文齐全），原因就在上面这条。
    pub fn modern() -> Self {
        Self {
            family: "Microsoft YaHei UI".to_string(),
            size: 16.0,
        }
    }
}

impl Options {
    /// 新建窗口参数：**只要三个必需项**（标题 + 客户区宽高，单位 DIP）。
    ///
    /// 其余字段用链式构建器补：`.theme(..)` / `.font(..)` / `.fullscreen(true)`。
    ///
    /// 为什么改成构造器：字段原本全是 `pub`，外部用字面量构造 ——
    /// **每加一个字段都是一次破坏性变更**（0.6.0 就因为 `NodeInfo` 加字段破坏过一次）。
    /// 收成"私有字段 + 构建器"后，以后加字段不再破坏兼容。
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            title: title.into(),
            width,
            height,
            ..Default::default()
        }
    }

    /// 只改尺寸、标题与其余项全用默认（示例里"420x240 的小演示"很常见）。
    ///
    /// 为什么需要它：`Options::new` 要求显式给标题；而既有代码里有一批
    /// `Options { width, height, theme, ..Default::default() }` 的写法**根本没设标题**，
    /// 迁移时不该被迫复制默认标题字符串（那是把内部默认值泄漏到调用方）。
    pub fn sized(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            ..Default::default()
        }
    }

    /// 主题（`None` = 深色主题）。
    ///
    /// 与 [`Options::theme_mode`] 互斥，后写者生效：调用本方法会关闭系统主题跟随。
    pub fn theme(mut self, theme: Option<y901_ui::theme::Theme>) -> Self {
        self.theme = theme;
        // 后写者生效：显式主题会关闭 `theme_mode`，不再跟随系统。
        self.theme_mode = None;
        self
    }

    /// 选择主题模式；`ThemeMode::System` 启用实时系统主题跟随。
    ///
    /// 这是 post-0.15.0 的实验性能力：
    /// - 启动时按后端提供的系统快照解析主题；
    /// - 运行期由后端监听系统变化（Win32 窗口消息、X11 XSettings 轮询、
    ///   Web `prefers-color-scheme` / `forced-colors` 媒体查询），变化时自动
    ///   解析并应用内置 `LIGHT` / `DARK` / `HIGH_CONTRAST` 主题；
    /// - X11 的 `Y901_SYSTEM_THEME` / `GTK_THEME` 环境变量仍视为显式覆盖，
    ///   设置后不随桌面设置变化（环境变量本身在进程内不可变）。
    ///
    /// 与 [`Options::theme`] 互斥，后写者生效。自定义主题不参与自动跟随；
    /// 需要自定义配色时请自行监听平台事件并调用
    /// [`Host::take_theme_request`]；显式主题请求成功应用后，该窗口的自动系统
    /// 主题跟随会永久关闭，避免后续系统变化覆盖用户选择。
    pub fn theme_mode(mut self, mode: y901_ui::theme::ThemeMode) -> Self {
        self.theme_mode = Some(mode);
        // 后写者生效：模式选择会清掉固定主题，保证语义唯一。
        self.theme = None;
        self
    }

    /// 字体（`None` = NSimSun / 16px）。
    pub fn font(mut self, font: Option<FontConfig>) -> Self {
        self.font = font;
        self
    }

    /// borderless fullscreen（无边框全屏）。与环境变量 `Y901_FULLSCREEN` 取 OR。
    pub fn fullscreen(mut self, fullscreen: bool) -> Self {
        self.fullscreen = fullscreen;
        self
    }

    /// 实验性：浮层超出窗口客户区时使用平台原生弹层。
    ///
    /// 默认关闭。当前 Win32、X11（实验性）与 Wayland（实验性）支持；
    /// Web 继续走窗口内浮层。
    pub fn native_popups(mut self, enabled: bool) -> Self {
        self.native_popups = enabled;
        self
    }

    /// 设置窗口外框左上角位置（DIP）。
    ///
    /// 多显示器桌面允许负坐标；后端按当前窗口 DPI 换算为物理像素。
    pub fn position(mut self, x: i32, y: i32) -> Self {
        self.window_attributes = self.window_attributes.with_position(x, y);
        self
    }

    /// 设置最小客户区尺寸（DIP）。
    pub fn min_size(mut self, width: u32, height: u32) -> Self {
        self.window_attributes = self.window_attributes.with_min_size(width, height);
        self
    }

    /// 设置最大客户区尺寸（DIP）。
    pub fn max_size(mut self, width: u32, height: u32) -> Self {
        self.window_attributes = self.window_attributes.with_max_size(width, height);
        self
    }

    /// 设置是否允许用户交互式缩放。
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.window_attributes = self.window_attributes.with_resizable(resizable);
        self
    }

    /// 一次性替换全部启动期窗口属性。
    ///
    /// 名称用 `with_` 前缀是因为 Rust 不支持同名不同参数的重载；无参访问器
    /// [`Options::window_attributes`] 保留同名查询语义。
    pub fn with_window_attributes(mut self, attributes: WindowAttributes) -> Self {
        self.window_attributes = attributes;
        self
    }

    /// 安装会话结束查询守卫。
    ///
    /// 平台在询问能否结束当前登录会话时会**同步**调用该闭包；返回 `false` 可否决。
    /// 当前 Win32 在 `WM_QUERYENDSESSION` 使用；X11/Web 暂不产生该查询。
    /// 回调不得阻塞或重入 UI（见 [`SessionEndGuard`]）。
    pub fn on_session_end_query<F>(mut self, query: F) -> Self
    where
        F: Fn(SessionEndInfo) -> bool + Send + Sync + 'static,
    {
        self.session_end_guard = Some(SessionEndGuard::new(query));
        self
    }

    /// 为**当前窗口**绑定开发者诊断 probe。
    ///
    /// 一个 probe 只能绑定一个 runtime 窗口；需要多窗口时请分别创建 probe。
    /// 绑定只保存一个轻量句柄，不复制 `UiTree`，也不会在普通（未开启统计）
    /// 帧上读取时钟或分配统计对象。
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    pub fn debug_probe(mut self, probe: crate::debug::DebugProbe) -> Self {
        self.debug_probe = Some(probe);
        self
    }

    /// 配置原生 Inspector overlay。
    ///
    /// Inspector 只有在同时绑定 [`Options::debug_probe`] 时才会启用。默认开启，
    /// 快捷键 F12；可用 [`crate::inspector::InspectorOptions::disabled`] 关闭，
    /// 或换用其他快捷键。关闭状态不遍历树，也不产生常驻帧开销。
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    pub fn inspector(mut self, inspector: crate::inspector::InspectorOptions) -> Self {
        self.inspector = inspector;
        self
    }

    // ------------------------------------------------------------ 只读访问器
    // 字段私有后，后端与测试经访问器读取；刻意不提供 set_*（构建期之后改窗口参数没有定义好的语义）。

    /// 窗口标题。
    pub fn title(&self) -> &str {
        &self.title
    }

    /// 客户区宽度（DIP）。
    pub fn width(&self) -> u32 {
        self.width
    }

    /// 客户区高度（DIP）。
    pub fn height(&self) -> u32 {
        self.height
    }

    /// 主题（`None` = 深色主题）。
    pub fn theme_ref(&self) -> Option<&y901_ui::theme::Theme> {
        self.theme.as_ref()
    }

    /// 主题模式（`None` = 未显式选择模式）。
    pub fn theme_mode_ref(&self) -> Option<y901_ui::theme::ThemeMode> {
        self.theme_mode
    }

    /// 解析启动主题。
    ///
    /// 优先级：
    /// 1. 显式 [`Options::theme`]；
    /// 2. [`Options::theme_mode`]，用调用方提供的系统快照解析；
    /// 3. `None`（后端使用自己的默认主题，当前为深色）。
    ///
    /// 平台后端在创建窗口时调用本方法，因此同样的规则适用于 Win32、X11 与
    /// Web；单元测试可以直接注入 `SystemTheme` 验证映射，不依赖真实桌面。
    pub fn resolved_theme(
        &self,
        system: y901_ui::theme::SystemTheme,
    ) -> Option<y901_ui::theme::Theme> {
        self.theme.or_else(|| {
            self.theme_mode
                .map(|mode| y901_ui::theme::Theme::resolve(mode, system))
        })
    }

    /// 字体（`None` = 默认字体）。
    pub fn font_ref(&self) -> Option<&FontConfig> {
        self.font.as_ref()
    }

    /// 是否无边框全屏。
    pub fn fullscreen_enabled(&self) -> bool {
        self.fullscreen
    }

    /// 是否请求平台原生弹层（实验性）。
    pub fn native_popups_enabled(&self) -> bool {
        self.native_popups
    }

    /// 启动期窗口属性。所有字段都是可选的平台默认增量。
    pub fn window_attributes(&self) -> WindowAttributes {
        self.window_attributes
    }

    /// 会话结束查询守卫。
    pub fn session_end_guard_ref(&self) -> Option<&SessionEndGuard> {
        self.session_end_guard.as_ref()
    }

    /// 当前窗口绑定的开发者诊断 probe（仅 feature `desktop-debug`）。
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    pub fn debug_probe_ref(&self) -> Option<&crate::debug::DebugProbe> {
        self.debug_probe.as_ref()
    }

    /// 当前 Inspector 配置（仅 feature `desktop-debug`）。
    #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
    pub fn inspector_options(&self) -> crate::inspector::InspectorOptions {
        self.inspector
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: "Y901".to_string(),
            width: 1200,
            height: 800,
            theme: None,
            theme_mode: None,
            font: None,
            fullscreen: false,
            native_popups: false,
            session_end_guard: None,
            window_attributes: WindowAttributes::default(),
            #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
            debug_probe: None,
            #[cfg(all(feature = "desktop-debug", not(target_arch = "wasm32")))]
            inspector: crate::inspector::InspectorOptions::default(),
        }
    }
}

/// 平台原始事件：wndproc 只产出它，不认识 `UiTree`。
#[derive(Clone, Debug, PartialEq)]
pub enum RawEvent {
    /// 指针移动（客户区坐标，已按 DPI 换算成逻辑像素）。
    MouseMove {
        /// `MouseMove` 的位置 X（客户区逻辑像素）。
        x: f32,
        /// `MouseMove` 的位置 Y。
        y: f32,
    },
    /// 按下鼠标。
    MouseDown {
        /// `MouseDown` 的位置 X（客户区逻辑像素）。
        x: f32,
        /// `MouseDown` 的位置 Y。
        y: f32,
        /// `MouseDown` 的哪个鼠标键。
        button: MouseButton,
        /// 按下时的修饰键；Ctrl/Shift+点击靠它区分多选手势。
        mods: Modifiers,
    },
    /// 抬起鼠标。
    MouseUp {
        /// `MouseUp` 的位置 X（客户区逻辑像素）。
        x: f32,
        /// `MouseUp` 的位置 Y。
        y: f32,
        /// `MouseUp` 的哪个鼠标键。
        button: MouseButton,
        /// 抬起时的修饰键。
        mods: Modifiers,
    },
    /// 规范化指针按下（鼠标/触摸/手写笔统一事件族）。
    PointerDown {
        /// 平台分配的指针身份。
        pointer: PointerId,
        /// 指针设备类型。
        kind: PointerKind,
        /// 按下位置 X（客户区逻辑像素）。
        x: f32,
        /// 按下位置 Y。
        y: f32,
        /// 按下的键；触摸按主键处理。
        button: MouseButton,
        /// 按下时的修饰键。
        mods: Modifiers,
    },
    /// 规范化指针移动。
    PointerMove {
        /// 平台分配的指针身份。
        pointer: PointerId,
        /// 指针设备类型。
        kind: PointerKind,
        /// 当前位置 X（客户区逻辑像素）。
        x: f32,
        /// 当前位置 Y。
        y: f32,
    },
    /// 规范化指针抬起。
    PointerUp {
        /// 平台分配的指针身份。
        pointer: PointerId,
        /// 指针设备类型。
        kind: PointerKind,
        /// 抬起位置 X（客户区逻辑像素）。
        x: f32,
        /// 抬起位置 Y。
        y: f32,
        /// 抬起的键。
        button: MouseButton,
        /// 抬起时的修饰键。
        mods: Modifiers,
    },
    /// 规范化指针取消（系统手势、设备断开等）。
    ///
    /// 不同于抬起：框架不会把它当点击完成，也不会给传统控件合成 `MouseUp`。
    PointerCancel {
        /// 平台分配的指针身份。
        pointer: PointerId,
        /// 指针设备类型。
        kind: PointerKind,
        /// 取消时的最后已知位置 X（客户区逻辑像素）。
        x: f32,
        /// 取消时的最后已知位置 Y。
        y: f32,
    },
    /// 滚轮；带修饰键，因为 Ctrl+滚轮常用来缩放。
    Wheel {
        /// 松手位置的 X（客户区坐标）。
        x: f32,
        /// 松手位置的 Y。
        y: f32,
        /// `Wheel` 的滚动量；正数向上。
        delta: f32,
        /// `Wheel` 的当时的修饰键状态。
        mods: Modifiers,
    },
    /// 文件拖放（桌面的 WM_DROPFILES / XDND，浏览器的 DOM drop）。
    FileDrop {
        /// 桌面平台能提供的绝对路径；浏览器为空。
        paths: Vec<std::path::PathBuf>,
        /// 浏览器平台能提供的文件元数据；桌面可为空。
        files: Vec<DroppedFile>,
        /// 松手位置的 X（客户区坐标）。
        x: f32,
        /// 松手位置的 Y。
        y: f32,
    },
    /// 按键按下。
    KeyDown {
        /// 按下的键。
        key: Key,
        /// 当时的修饰键状态。
        mods: Modifiers,
        /// 是否由长按自动重复产生（第一次按下为 `false`）。
        repeat: bool,
    },
    /// 按键释放。
    KeyUp {
        /// 松开的键。
        key: Key,
        /// 松开时的修饰键状态。
        mods: Modifiers,
    },
    /// Alt+键（WM_SYSKEYDOWN）：系统键，不与普通 KeyDown 混用。
    SystemKeyDown {
        /// 系统级按键（如 Alt 组合），与普通 `KeyDown` 分开是因为它不该被组件当成文本输入。
        key: Key,
        /// `SystemKeyDown` 的当时的修饰键状态。
        mods: Modifiers,
    },
    /// 字符输入（已过键盘布局/输入法翻译）。
    Char {
        /// 字符。
        c: char,
    },
    /// 输入法事件。`composition` 区分"正在组字"与"已提交"。
    Ime {
        /// 组字中间串或最终串。
        text: String,
        /// `true` = 预编辑（只画不提交）；`false` = 已提交（应当进入文本输入）。
        composition: bool,
        /// 平台 IME 事实源的单调世代。
        ///
        /// `0` 表示该后端不区分世代；非零值由后端在 IME 焦点/来源变化时推进。
        /// runtime 会在分发前丢弃与当前世代不一致的迟到事件，避免旧组合串
        /// 落入刚获得焦点的新控件。
        epoch: u64,
    },
    /// 带结构化元数据的 IME 预编辑快照。
    ///
    /// 这是 [`RawEvent::Ime`] 的扩展形式：文本、光标和选区分别是 UTF-8
    /// 字符串及其字节偏移。能提供 `GCS_CURSORPOS` / IBus cursor 的后端应发送
    /// 本事件；只提供文本的后端继续发送 `Ime { composition: true }`。
    /// 空 `preedit` 表示组合结束并清除预编辑覆盖层。
    ImePreedit {
        /// 预编辑文本与可选偏移。偏移已由后端钳制到该文本的合法边界；
        /// runtime 仍会通过 [`y901_ui::Composition::set`] 再吸附一次。
        preedit: y901_ui::Composition,
        /// 平台 IME 事实源的单调世代；语义与 `Ime::epoch` 相同。
        epoch: u64,
    },
    /// 带修订号与世代校验的 IME 周围文本删除事务。
    ImeDelete {
        /// 已由平台后端基于最近只读快照构造、但尚未执行的删除请求。
        request: y901_ui::TextStoreDeleteRequest,
    },
    /// 带修订号与世代校验的 IME 原子区间替换事务。
    ImeReplace {
        /// 已由平台后端基于最近只读快照构造、但尚未执行的替换请求。
        request: y901_ui::TextStoreReplaceRequest,
    },
    /// 客户区尺寸变化。
    Resize {
        /// 新的客户区宽度。
        w: u32,
        /// 新的客户区高度。
        h: u32,
    },
    /// 请求把系统光标设成某个形状（由 `UiTree::cursor_at` 决定）。
    SetCursor {
        /// 位置 X。
        x: f32,
        /// 位置 Y。
        y: f32,
    },
    /// 可否决的窗口关闭请求。
    ///
    /// 强制终止（窗口已销毁、连接断开等）必须通过
    /// [`crate::window::WindowBackend::take_forced_close`] 或 `wait_events == None`
    /// 表达，不能复用本事件。
    Close,
    /// 操作系统会话即将结束（不可否决的最终通知）。
    ///
    /// 与 [`RawEvent::Close`] 不同：这不是“用户请求关闭窗口”，不能通过
    /// [`Host::on_close_request`] 否决。Win32 在 `WM_ENDSESSION` 的 `wParam != 0`
    /// 时产生；运行时会调用 [`Host::on_session_end`] 并结束事件循环。
    SessionEnd {
        /// 会话结束原因。
        info: SessionEndInfo,
    },
    /// 窗口/应用生命周期变化（激活、失活、挂起、恢复）。
    ///
    /// 该事件不经过 [`translate`]，由 runtime 直接交给 [`Host::on_lifecycle`]。
    Lifecycle {
        /// 生命周期变化。
        event: LifecycleEvent,
    },
    /// 窗口几何/状态变化。
    ///
    /// 该事件不经过 [`translate`]，由 runtime 直接交给
    /// [`Host::on_window_event`]。
    Window {
        /// 窗口级事件。
        event: WindowEvent,
    },
}

/// 纯函数翻译：平台事件 → 框架事件。可单测，不碰窗口。
pub fn translate(raw: &RawEvent, viewport: Size) -> Option<UiEvent> {
    match raw {
        RawEvent::MouseMove { x, y } => Some(UiEvent::MouseMove {
            pos: y901_ui::Pos::new(*x, *y),
        }),
        RawEvent::MouseDown { x, y, button, mods } => Some(UiEvent::MouseDown {
            pos: y901_ui::Pos::new(*x, *y),
            button: *button,
            modifiers: *mods,
        }),
        RawEvent::MouseUp { x, y, button, mods } => Some(UiEvent::MouseUp {
            pos: y901_ui::Pos::new(*x, *y),
            button: *button,
            modifiers: *mods,
        }),
        RawEvent::PointerDown {
            pointer,
            kind,
            x,
            y,
            button,
            mods,
        } => Some(UiEvent::PointerDown {
            pointer: *pointer,
            kind: *kind,
            pos: y901_ui::Pos::new(*x, *y),
            button: *button,
            modifiers: *mods,
        }),
        RawEvent::PointerMove {
            pointer,
            kind,
            x,
            y,
        } => Some(UiEvent::PointerMove {
            pointer: *pointer,
            kind: *kind,
            pos: y901_ui::Pos::new(*x, *y),
        }),
        RawEvent::PointerUp {
            pointer,
            kind,
            x,
            y,
            button,
            mods,
        } => Some(UiEvent::PointerUp {
            pointer: *pointer,
            kind: *kind,
            pos: y901_ui::Pos::new(*x, *y),
            button: *button,
            modifiers: *mods,
        }),
        RawEvent::PointerCancel {
            pointer,
            kind,
            x,
            y,
        } => Some(UiEvent::PointerCancel {
            pointer: *pointer,
            kind: *kind,
            pos: y901_ui::Pos::new(*x, *y),
        }),
        RawEvent::FileDrop { paths, files, x, y } => Some(UiEvent::FileDrop {
            paths: paths.clone(),
            files: files.clone(),
            pos: y901_ui::Pos::new(*x, *y),
        }),
        RawEvent::Wheel { x, y, delta, mods } => Some(UiEvent::Wheel {
            pos: y901_ui::Pos::new(*x, *y),
            delta: *delta,
            mods: *mods,
        }),
        // Alt+键 折叠成 `UiEvent::Key`：组件不需要区分来源。
        // 修饰键状态由平台层实时查询；按键释放单独上报 `UiEvent::KeyUp`，
        // 供需要"按住/松开"语义的组件使用。
        RawEvent::SystemKeyDown { key, mods } => Some(UiEvent::Key {
            key: *key,
            modifiers: *mods,
        }),
        RawEvent::KeyDown { key, mods, repeat } => Some(if *repeat {
            UiEvent::KeyRepeat {
                key: *key,
                modifiers: *mods,
            }
        } else {
            UiEvent::Key {
                key: *key,
                modifiers: *mods,
            }
        }),
        RawEvent::KeyUp { key, mods } => Some(UiEvent::KeyUp {
            key: *key,
            modifiers: *mods,
        }),
        RawEvent::Char { c } => Some(UiEvent::Text(c.to_string())),
        // 组合中 → Compose（不插入正文）；提交 → Text（插入正文）
        RawEvent::Ime {
            text, composition, ..
        } => {
            if *composition {
                Some(UiEvent::Compose(text.clone()))
            } else {
                Some(UiEvent::Text(text.clone()))
            }
        }
        RawEvent::ImePreedit { preedit, .. } => Some(UiEvent::ComposeSnapshot(preedit.clone())),
        RawEvent::ImeDelete { request } => Some(UiEvent::DeleteSurroundingText(*request)),
        RawEvent::ImeReplace { request } => Some(UiEvent::ReplaceTextRange(request.clone())),
        RawEvent::Resize { w: _, h: _ } => {
            let _ = viewport;
            Some(UiEvent::Resize)
        }
        // 光标位置只用于 SetCursor，不产生框架事件
        RawEvent::SetCursor { .. } => None,
        RawEvent::Close => None,
        RawEvent::SessionEnd { .. } => None,
        RawEvent::Lifecycle { .. } => None,
        RawEvent::Window { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_translates_to_positional_event() {
        let ev = translate(
            &RawEvent::MouseDown {
                x: 10.0,
                y: 20.0,
                button: MouseButton::Left,
                mods: Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
            },
            Size::new(100.0, 100.0),
        )
        .expect("event");
        match ev {
            UiEvent::MouseDown { pos, modifiers, .. } => {
                assert_eq!(pos.x, 10.0);
                assert_eq!(pos.y, 20.0);
                assert!(modifiers.ctrl, "鼠标修饰键必须原样翻译到 UiEvent");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn char_becomes_text() {
        let ev = translate(&RawEvent::Char { c: 'A' }, Size::new(1.0, 1.0)).unwrap();
        assert!(matches!(ev, UiEvent::Text(t) if t == "A"));
    }

    #[test]
    fn ime_preedit_snapshot_keeps_utf8_cursor_and_selection() {
        let mut preedit = y901_ui::Composition::empty();
        preedit.set("\u{4E2D}ab", Some((3, 4)), Some(4));
        let event = translate(
            &RawEvent::ImePreedit { preedit, epoch: 12 },
            Size::new(1.0, 1.0),
        )
        .expect("preedit event");
        assert_eq!(
            event,
            UiEvent::ComposeSnapshot({
                let mut composition = y901_ui::Composition::empty();
                composition.set("\u{4E2D}ab", Some((3, 4)), Some(4));
                composition
            })
        );
        let UiEvent::ComposeSnapshot(snapshot) = event else {
            panic!("structured IME input must remain a composition snapshot");
        };
        assert_eq!(snapshot.text(), "\u{4E2D}ab");
        assert_eq!(snapshot.selection(), Some((3, 4)));
        assert_eq!(snapshot.cursor(), Some(4));
    }

    #[test]
    fn ime_delete_translates_with_revision_and_epoch_preserved() {
        let capabilities = y901_ui::TextStoreCapabilities::READ_ONLY_SURROUNDING
            .with_delete_surrounding_text(true);
        let snapshot = y901_ui::TextStoreSnapshot::capture(
            y901_ui::TextStoreRevision::new(9),
            "a中b",
            0..5,
            y901_ui::DocumentSelection::new(4, 4),
            true,
            false,
            capabilities,
        )
        .expect("valid snapshot");
        let request = y901_ui::TextStoreDeleteRequest::from_wayland(&snapshot, 55, 3, 0)
            .expect("delete 中 immediately before cursor");
        let event = translate(&RawEvent::ImeDelete { request }, Size::new(100.0, 100.0))
            .expect("delete event");
        assert_eq!(event, UiEvent::DeleteSurroundingText(request));
        let UiEvent::DeleteSurroundingText(decoded) = event else {
            unreachable!();
        };
        assert_eq!(decoded.revision(), y901_ui::TextStoreRevision::new(9));
        assert_eq!(decoded.epoch(), 55);
        assert_eq!(decoded.range(), 1..4);
    }

    #[test]
    fn ime_replace_translates_with_revision_selection_and_payload_preserved() {
        let capabilities = y901_ui::TextStoreCapabilities::READ_ONLY_SURROUNDING
            .with_delete_surrounding_text(true);
        let selection = y901_ui::DocumentSelection::new(4, 0);
        let snapshot = y901_ui::TextStoreSnapshot::capture(
            y901_ui::TextStoreRevision::new(11),
            "a中b",
            0..5,
            selection,
            true,
            false,
            capabilities,
        )
        .expect("valid snapshot");
        let request = y901_ui::TextStoreReplaceRequest::from_snapshot(&snapshot, 77, 1..4, "文x")
            .expect("valid replacement");
        let event = translate(
            &RawEvent::ImeReplace {
                request: request.clone(),
            },
            Size::new(100.0, 100.0),
        )
        .expect("replace event");
        assert_eq!(event, UiEvent::ReplaceTextRange(request));
        let UiEvent::ReplaceTextRange(decoded) = event else {
            unreachable!();
        };
        assert_eq!(decoded.revision(), y901_ui::TextStoreRevision::new(11));
        assert_eq!(decoded.epoch(), 77);
        assert_eq!(decoded.selection(), selection);
        assert_eq!(decoded.range(), 1..4);
        assert_eq!(decoded.replacement(), "文x");
        assert_eq!(decoded.replacement_len(), 4);
    }

    #[test]
    fn pointer_events_translate_with_identity_and_kind() {
        let pointer = PointerId::new(7);
        let down = translate(
            &RawEvent::PointerDown {
                pointer,
                kind: PointerKind::Pen,
                x: 3.0,
                y: 4.0,
                button: MouseButton::Left,
                mods: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            },
            Size::new(100.0, 100.0),
        )
        .expect("pointer down");
        match down {
            UiEvent::PointerDown {
                pointer: p,
                kind,
                pos,
                button,
                modifiers,
            } => {
                assert_eq!(p, pointer);
                assert_eq!(kind, PointerKind::Pen);
                assert_eq!(pos.x, 3.0);
                assert_eq!(pos.y, 4.0);
                assert_eq!(button, MouseButton::Left);
                assert!(modifiers.shift);
            }
            other => panic!("unexpected {other:?}"),
        }

        let moved = translate(
            &RawEvent::PointerMove {
                pointer,
                kind: PointerKind::Touch,
                x: 5.0,
                y: 6.0,
            },
            Size::new(100.0, 100.0),
        )
        .expect("pointer move");
        assert!(matches!(
            moved,
            UiEvent::PointerMove { pointer: p, kind: PointerKind::Touch, pos }
                if p == pointer && pos.x == 5.0 && pos.y == 6.0
        ));

        let up = translate(
            &RawEvent::PointerUp {
                pointer,
                kind: PointerKind::Touch,
                x: 7.0,
                y: 8.0,
                button: MouseButton::Left,
                mods: Modifiers::default(),
            },
            Size::new(100.0, 100.0),
        )
        .expect("pointer up");
        assert!(matches!(
            up,
            UiEvent::PointerUp { pointer: p, kind: PointerKind::Touch, pos, .. }
                if p == pointer && pos.x == 7.0 && pos.y == 8.0
        ));

        let cancel = translate(
            &RawEvent::PointerCancel {
                pointer,
                kind: PointerKind::Touch,
                x: 9.0,
                y: 10.0,
            },
            Size::new(100.0, 100.0),
        )
        .expect("pointer cancel");
        assert!(matches!(
            cancel,
            UiEvent::PointerCancel { pointer: p, kind: PointerKind::Touch, pos }
                if p == pointer && pos.x == 9.0 && pos.y == 10.0
        ));
    }

    #[test]
    fn set_cursor_and_close_emit_nothing() {
        assert!(translate(&RawEvent::SetCursor { x: 1.0, y: 2.0 }, Size::new(1.0, 1.0)).is_none());
        assert!(translate(&RawEvent::Close, Size::new(1.0, 1.0)).is_none());
        assert!(translate(
            &RawEvent::SessionEnd {
                info: SessionEndInfo::new(true, false, false),
            },
            Size::new(1.0, 1.0),
        )
        .is_none());
    }

    struct DefaultImeHost;
    impl Host for DefaultImeHost {
        fn idle(&mut self, _tree: &mut UiTree) {}
        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            false
        }
    }

    #[test]
    fn default_host_uses_focused_widget_ime_anchor() {
        let mut tree = UiTree::new(Box::new(y901_widgets::TextInput::new("ime").label("备注")));
        tree.set_focus(Some("ime".to_string()))
            .expect("文本框应可聚焦");

        let mut host = DefaultImeHost;
        let first = host
            .ime_position(&mut tree)
            .expect("聚焦文本框后默认 Host 必须给出 IME 锚点");
        let second = host.ime_position(&mut tree);
        assert_eq!(
            second,
            Some(first),
            "插入符不变时默认 Host 必须返回稳定锚点"
        );
    }

    #[test]
    fn session_end_guard_preserves_reason_and_veto() {
        let info = SessionEndInfo::new(true, false, true);
        assert!(info.logoff());
        assert!(!info.critical());
        assert!(info.close_application());

        let seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen_by_guard = std::sync::Arc::clone(&seen);
        let guard = SessionEndGuard::new(move |info| {
            assert!(info.logoff());
            seen_by_guard.store(true, std::sync::atomic::Ordering::SeqCst);
            false
        });

        assert!(!guard.allows(info), "守卫返回 false 时必须保留否决结果");
        assert!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            "守卫必须收到原始会话结束原因"
        );
    }

    #[test]
    fn session_end_guard_turns_panic_into_veto() {
        let guard = SessionEndGuard::new(|_| panic!("test panic"));
        assert!(
            !guard.allows(SessionEndInfo::default()),
            "panic 不能跨越平台回调边界，必须按否决处理"
        );
    }

    #[test]
    fn key_repeat_and_release_stay_distinct() {
        let first = translate(
            &RawEvent::KeyDown {
                key: Key::Down,
                mods: Modifiers::default(),
                repeat: false,
            },
            Size::new(1.0, 1.0),
        )
        .unwrap();
        assert!(matches!(first, UiEvent::Key { key: Key::Down, .. }));

        let repeated = translate(
            &RawEvent::KeyDown {
                key: Key::Down,
                mods: Modifiers::default(),
                repeat: true,
            },
            Size::new(1.0, 1.0),
        )
        .unwrap();
        assert!(matches!(
            repeated,
            UiEvent::KeyRepeat { key: Key::Down, .. }
        ));

        let released = translate(
            &RawEvent::KeyUp {
                key: Key::Down,
                mods: Modifiers::default(),
            },
            Size::new(1.0, 1.0),
        )
        .unwrap();
        assert!(matches!(released, UiEvent::KeyUp { key: Key::Down, .. }));
    }

    #[test]
    fn browser_file_metadata_survives_translation() {
        let ev = translate(
            &RawEvent::FileDrop {
                paths: Vec::new(),
                files: vec![DroppedFile {
                    name: "报表.csv".to_string(),
                    size: 4096,
                    mime: "text/csv".to_string(),
                }],
                x: 12.0,
                y: 34.0,
            },
            Size::new(100.0, 100.0),
        )
        .expect("FileDrop 必须被翻译");
        match ev {
            UiEvent::FileDrop { paths, files, pos } => {
                assert!(paths.is_empty(), "浏览器不提供路径");
                assert_eq!(files[0].name, "报表.csv");
                assert_eq!(files[0].size, 4096);
                assert_eq!(files[0].mime, "text/csv");
                assert_eq!((pos.x, pos.y), (12.0, 34.0));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    struct SnapshotHost {
        requested: bool,
        pixels: usize,
        size: (u32, u32),
    }

    impl Host for SnapshotHost {
        fn idle(&mut self, _tree: &mut UiTree) {}
        fn command(&mut self, _tree: &mut UiTree, _cmd: Command) -> bool {
            true
        }
        fn take_snapshot_request(&mut self) -> bool {
            std::mem::take(&mut self.requested)
        }
        fn on_snapshot(&mut self, pixels: &[u8], width: u32, height: u32) {
            self.pixels = pixels.len();
            self.size = (width, height);
        }
    }

    #[test]
    fn snapshot_hooks_are_host_contract() {
        let mut host = SnapshotHost {
            requested: true,
            pixels: 0,
            size: (0, 0),
        };
        assert!(host.take_snapshot_request());
        assert!(!host.take_snapshot_request(), "请求应只消费一次");
        host.on_snapshot(&[1, 2, 3, 4], 1, 1);
        assert_eq!(host.pixels, 4);
        assert_eq!(host.size, (1, 1));
    }

    #[test]
    fn theme_mode_is_last_call_wins_and_resolves_system_snapshot() {
        use y901_ui::theme::{SystemTheme, Theme, ThemeMode};

        let system = Options::new("theme", 320, 200).theme_mode(ThemeMode::System);
        assert_eq!(system.theme_ref(), None);
        assert_eq!(system.theme_mode_ref(), Some(ThemeMode::System));
        assert_eq!(
            system.resolved_theme(SystemTheme::DARK),
            Some(Theme::DARK),
            "System 模式必须按注入的系统快照解析"
        );
        assert_eq!(
            system.resolved_theme(SystemTheme::HIGH_CONTRAST),
            Some(Theme::HIGH_CONTRAST),
            "高对比必须优先于普通深色"
        );

        let fixed_then_mode = Options::new("theme", 320, 200)
            .theme(Some(Theme::LIGHT))
            .theme_mode(ThemeMode::Dark);
        assert_eq!(
            fixed_then_mode.theme_ref(),
            None,
            "后写的 theme_mode 必须清掉固定主题"
        );
        assert_eq!(
            fixed_then_mode.resolved_theme(SystemTheme::LIGHT),
            Some(Theme::DARK)
        );

        let mode_then_fixed = Options::new("theme", 320, 200)
            .theme_mode(ThemeMode::System)
            .theme(Some(Theme::LIGHT));
        assert_eq!(
            mode_then_fixed.theme_mode_ref(),
            None,
            "后写的显式主题必须关闭系统跟随"
        );
        assert_eq!(
            mode_then_fixed.resolved_theme(SystemTheme::DARK),
            Some(Theme::LIGHT),
            "显式主题必须优先于系统快照"
        );

        let default = Options::new("theme", 320, 200);
        assert_eq!(
            default.resolved_theme(SystemTheme::DARK),
            None,
            "未选择主题时由后端使用默认值，不能伪造一个模式"
        );
    }
}
