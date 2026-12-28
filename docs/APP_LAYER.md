# 声明式应用层（实验性 v1）

> 状态：**实验性 v1（随 0.15.0 发布）**。本文描述当前工作树中的
> `y901::app`；应用入口、生命周期、消息/任务与多窗口会话 API 已具备 v1 能力，
> 但在 1.0 前不承诺完整 API 稳定性，0.x minor 版本仍可能需要迁移。该层首次随
> `0.15.0` 提供，不在 `0.14.0` 中。分级规则见
> [API_STABILITY.md](API_STABILITY.md)，发布状态以 [STATUS.md](STATUS.md) 为准。

## 定位

`y901::app` 是建在 retained-mode 之上的声明式应用层：业务代码实现 `App`，
用 `view()` 返回一棵由 `Element` 描述的界面，框架再把它转换成真实的
`Widget` / `UiTree`。

它**不是** `Widget` / `UiTree` 的替代品：

- 低层控件、布局、事件、焦点、弹层、语义树和渲染契约仍由 `y901-ui` /
  `y901-widgets` 提供。
- `y901::app` 负责消息队列、命令路由、受控值同步和整树重建。
- 需要自定义绘制、弹层/overlay、细粒度局部更新或直接控制 `UiTree` 生命周期时，
  仍应使用 retained-mode，参见 [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md) 与
  [FRAMEWORK.md](FRAMEWORK.md)。异步消息、后台任务和多窗口会话已由应用层提供。

当前 v1 支持的基础元素是 `text`、`button`、`text_input`、`search_field`、
`text_area`、`checkbox`、`row`、`column`、`scroll`、`spacer`、`Element::custom` 与
`Element::custom_with_commands`。v1.3 实验 API 另提供 `progress`、`slider`、
`select`、`tabs`、`tree` 与 `table`。v1.4 在此基础上增加
`radio_group`、`switch`、`number_input`、`spinner`、`list_view` 与
`ListSelection`。v1.5 增加运行期多窗口会话入口 `run_app_session` /
`run_app_session_with_handle`，以及 `Cx::window_id` / `Cx::session` 窗口身份；
同时新增无弹层状态与组合工厂 `badge`、`badge_dot`、`alert`、`empty_state`、
`error_state`、`form_field` 与 `status_bar`。`Element` 同时补齐 Typography、
占位提示、折行、禁用与滚动属性转发。
公开入口主要有 `App`、`AppError`、`Cx`、`CxHandle`、`Element`、`AppHost`、
`run_app`、`run_app_many`、`run_app_session` 与
`run_app_session_with_handle`。

## 最小计数器

```rust
use y901::app::{button, column, run_app, text, App, Cx, Element};
use y901::runtime::Options;

struct Counter {
    count: u32,
}

enum Msg {
    Inc,
}

impl App for Counter {
    type Msg = Msg;

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            Msg::Inc => self.count += 1,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text(format!("计数：{}", self.count)),
            button("加一", || Msg::Inc),
        ])
    }
}

fn main() -> Result<(), String> {
    run_app(
        Counter { count: 0 },
        Options::new("Y901 计数器", 360, 200),
    )
}
```

按钮点击会由 `AppHost::command` 转成消息并调用 `Cx::send`，因此这条路径本身就会
安排下一次重建；即使 `update` 没有显式调用 `Cx::request_redraw`，计数文本也会刷新。

`run_app` 是单窗口启动便利入口。需要自行组合 runtime 时，`AppHost::new(app)` 返回
`(AppHost<A>, UiTree)`：先把两者交给 `PlatformRuntime::run`，后续由 `Host::idle`
驱动消息处理与重建。`AppHost::new` 还会执行 `App::init`、清空初始化阶段投递的
消息并构建首棵树；`AppHost::try_new(app)` 执行同一流程但以 `AppError` 返回契约
错误，不会 panic。多窗口构造入口另有 `try_new_in_session`。

普通应用开发者只需要实现 `App`、用 `Element` 描述 `view()`，并通过 `Cx` 投递消息、
请求重绘、启动任务与访问会话；不需要直接操作 `UiTree`、底层 `Command` 或平台
backend 结构。需要自定义窗口/帧循环时再使用 `AppHost` 与 `PlatformRuntime`。

## 消息流

v1 的典型链路如下：

```text
Widget event
  -> Command::App { name, args }
  -> AppHost::command
  -> CommandRegistry
  -> Msg
  -> Cx::send
  -> 下一轮 Host::idle
  -> App::update
  -> App::view
  -> 构建新控件树
  -> UiTree::replace_root
  -> restore_widget_states
```

关键点：

- 内置按钮、单行/多行输入框、复选框、单选组、开关、数值输入框、滑块、下拉框、
  标签栏、树、表格与虚拟列表把交互转换成 `Command::App`。按钮和可编辑控件等使用
  有效 ID 作为命令名。
- 常用参数约定：可编辑文本为 `text`；复选框与开关为裸 JSON `bool`；单选组、
  下拉框与标签栏为 `{"index": usize}`；滑块为 `{"value": f32}`，数值输入框为
  `{"value": f64}`；树为 `{"path": [usize, ...]}`；表格与虚拟列表为
  `{"row", "rows"}`，虚拟列表还附带 `selected_count`。数值输入框配置
  `.on_submit(...)` 后另有独立的 `{id}:submit`，载荷同样是 `{"value": f64}`。
- `AppHost::command` 通过命令注册表把 `Command::App` 转成应用消息。没有匹配
  处理器时返回 `false`。
- `Cx::send` 不会在当前 `update` 调用里递归执行下一条消息；消息进入队列，由下一轮
  `Host::idle` 消费。一次 `idle` 会先处理当前批次消息，再根据 dirty 状态决定是否
  重建 view。
- 在 `update` 中继续 `send` 的消息也等到下一轮 `idle`。需要多条消息完成的状态，
  不要假设它们在同一次 `update` 中同步跑完。
- `App::init` 中投递的消息会在首棵树构建前反复处理；超过 64 轮仍未清空时
  `AppHost::try_new*` 返回 `AppError::InitMessageLimitExceeded`，兼容入口
  `AppHost::new*` 则 panic。

## 初始化与重建错误处理

`AppError` 是实验性 `y901::app` 的结构化契约错误，当前覆盖：

- `DuplicateElementIds { ids }`：新树中存在重复的有效 ID；
- `DuplicateCommand { name }`：多个控件注册了同一个命令名（包括
  `number_input` 的 `{id}:submit`）；
- `DuplicateCustomCommandFallback`：同一棵树注册了多个
  `custom_with_commands` 回退处理器；
- `InitMessageLimitExceeded { max_rounds }`：`App::init` 自触发消息超过 64 轮。

初始化阶段调用 `AppHost::try_new` / `try_new_in_session` 会返回
`Result<(AppHost<A>, UiTree), AppError>`；失败时不会返回半初始化的宿主或树。
`AppHost::new` / `new_in_session` 保留原签名，内部对错误 panic，作为兼容外壳。
`run_app` 使用 `try_new`，因此首帧前的契约错误会通过现有 `Result<(), String>`
返回；`run_app_many` 与 `run_app_session*` 分别使用 `try_run_many` /
`try_run_session*` 与 `AppHost::try_new*`，窗口工厂返回的契约错误同样通过
`Result<(), String>` 返回（多窗口错误包含窗口序号），不会经过 panic 外壳。

运行期 `Host::idle` 的签名不能返回 `Result`。当消息处理触发重建且
`App::view` 产生上述错误时，`AppHost` 不会 panic，也不会替换当前树或命令表：
旧树、旧命令表与控件状态保持配对，宿主向 stderr 写出一条诊断并把最新错误保存；
调用方可在 `idle` 后通过 `AppHost::take_error()` 取走错误。成功重建不会清除
尚未取走的错误，调用方应明确消费它。该行为避免无效的重建把正在显示的界面
破坏成半成品。

## Cx 语义

| API | 投递消息 | 请求重建 | 用途 |
|---|---:|---:|---|
| `Cx::request_redraw()` | 否 | 是 | 状态已在消息队列之外改变，需要下一次 `Host::idle` 重建 view |
| `Cx::send(msg)` | 是 | 是 | 常规消息入口；入队并立即标记需要重建 |
| `Cx::send_without_redraw(msg)` | 是 | 否 | 明确不影响界面的日志、统计等消息 |
| `Cx::request_exit()` | 否 | 否 | 请求关闭当前窗口；不唤醒 waker，仍走关闭审批 |
| `Cx::focus(id)` | 否 | 否 | 在本轮消息与重建完成后请求键盘焦点；后写覆盖前写 |
| `Cx::clear_focus()` | 否 | 否 | 在本轮消息与重建完成后清除焦点；与 `focus` 共用一次性槽位 |
| `Cx::set_theme(theme)` | 否 | 否 | 保存一次性主题请求，由运行时的 `Host::take_theme_request` 取走 |

dirty 是批处理语义：如果同一批消息中任意一条调用了 `send` 或
`request_redraw`，整批处理完后仍会重建。`send_without_redraw` 只是不**单独**触发
重建，并不会清除其他路径已经设置的 dirty。若它修改的内容会影响下一帧界面，
应改用 `send` 或补一次 `request_redraw`。

命令由 `AppHost::command` 接收时已经通过 `Cx::send` 标记为 dirty，所以常规
“控件命令 -> 消息 -> 更新状态”路径不需要额外请求重绘。

## 后台线程与外部消息（v1.2 experimental）

> 状态：`v1.2 / experimental`。这是 v1.2 的第一块能力；API、默认容量与每帧预算
> 仍可能在后续版本调整。

`Cx::handle()` 返回可 `Clone + Send + Sync` 的 `CxHandle<M>`，适用于后台线程、
PTY、网络或 RPC 回调。`M` 必须满足 `Send + 'static`。典型用法是在 `App::init`
或 `App::update` 中取得句柄，再把它移动到一个长时间运行的后台任务：

```rust
use std::thread;
use y901::app::{button, column, text, App, Cx, CxHandle, Element};

enum Msg {
    WorkStarted,
    Loaded(String),
}

struct WorkerApp {
    value: String,
    handle: Option<CxHandle<Msg>>,
}

impl App for WorkerApp {
    type Msg = Msg;

    fn init(&mut self, cx: &mut Cx<Self::Msg>) {
        let handle = cx.handle();
        self.handle = Some(handle.clone());
        thread::spawn(move || {
            // 耗时读取、网络请求或其它后台工作。
            let value = "loaded from background".to_string();
            if !handle.send(Msg::Loaded(value)) {
                // 队列满时消息被丢弃，可用 handle.dropped() 观测累计数。
            }
        });
    }

    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            Msg::WorkStarted => {}
            Msg::Loaded(value) => self.value = value,
        }
    }

    fn view(&self) -> Element<Self::Msg> {
        column(vec![
            text(self.value.clone()),
            button("启动", || Msg::WorkStarted),
        ])
    }
}
```

API 与语义：

| API | 入队 | 默认请求重建 | 返回值 |
|---|---:|---:|---|
| `CxHandle::send(msg)` | 是 | 是 | 入队成功为 `true` |
| `CxHandle::send_without_redraw(msg)` | 是 | 否 | 入队成功为 `true` |
| `CxHandle::dropped()` | 否 | 否 | 队列满丢弃的累计数 |

- 外部队列容量为 `EXTERNAL_MESSAGE_CAPACITY`（默认 4096）。队列满时采用
  **drop-newest**：丢弃新消息、`dropped` 递增、`send*` 返回 `false`，已有消息
  保持不变。发送方不会阻塞 GUI 线程。
- `send_without_redraw` 只表示“这条消息本身不请求重建”；它仍会入队并唤醒宿主，
  使消息得到处理。它不会清除其它消息或 `Cx::request_redraw` 已经设置的 dirty。
  如果后台消息会改变界面，应使用 `send`。
- 每次 `Host::idle` 先处理最多 `EXTERNAL_MESSAGE_BUDGET`（默认 1024）条外部消息，
  再处理本轮开始时已有的内部 `Cx` 消息与重建逻辑。预算耗尽且外部队列仍有积压时，
  宿主会在本帧结束后再唤醒一次，把剩余消息放到后续帧，避免无限占用一帧。
- 外部 `send` 的 redraw 标记会合并到本轮 dirty。若队列跨越多个帧才排空，尚未处理
  的 `send` 仍会在对应后续帧触发重建；只有 `send_without_redraw` 的批次不会仅因此
  重建 view。
- 发送成功后会唤醒已附加的 `Waker`，但 `wake()` 和 `App::update` 都在共享锁释放后
  执行。`Host::attach_waker` 安装唤醒器时若已有积压，会立即唤醒一次。
- 锁中毒会被恢复而不是 panic；后台发送方不会因 GUI 线程曾 panic 而永久失效。

wasm 注意事项：浏览器主线程不能像原生平台一样创建阻塞式后台线程。wasm 上应把
`CxHandle` 移入异步任务（例如由 `WasmRuntime` 的 `Waker` 驱动的 future），在任务
完成后调用 `send` / `send_without_redraw`。应用层实现本身不引用 `std::thread`，
因此同一份 `CxHandle` API 可用于原生线程和 wasm 异步任务。

## 生命周期与主动退出（v1.2 experimental）

应用可以通过 `Cx::request_exit()` 主动请求关闭当前窗口：

```rust
enum Msg {
    Quit,
}

fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
    match msg {
        Msg::Quit => cx.request_exit(),
    }
}
```

- `request_exit` 只设置一次性退出标志：不修改 view，不标记 dirty，也不唤醒
  `Waker`。运行时在消息、命令与动画处理完后消费一次，第二次查询为 `false`。
- 主动退出仍会进入 `App::on_close_request` 审批，因此未保存确认、取消关闭等策略
  同样有效。
- **不要在 `on_close_request` 内再次调用 `request_exit`**。关闭审批已经在本帧进行，
  再次请求会形成下一帧的重复审批。`AppHost` 会在钩子返回后防御性清除钩子内新设置
  的退出请求。

应用生命周期钩子：

```rust
fn on_close_request(&mut self, cx: &mut Cx<Self::Msg>) -> bool {
    if self.has_unsaved_changes {
        self.show_confirm = true;
        cx.request_redraw();
        false
    } else {
        true
    }
}

fn on_session_end(&mut self, _cx: &mut Cx<Self::Msg>) {
    self.save_state_synchronously();
}
```

- 返回 `false` 否决关闭时，`AppHost` 会同步 pump 钩子投递的消息、`request_redraw`
  和已排队的消息，并在同一帧重建树；确认对话框因此不需要等待下一帧。
- 返回 `true` 批准关闭时，运行时即将终止；应用层不会为钩子消息做额外重建。
- 运行时在最终收尾阶段把 `SessionEndInfo` 传给 `Host::on_session_end`，
  `AppHost` 随即委托 `App::on_session_end`。这是不可否决通知；运行时已经不会再
  调用一次 `Host::idle`，所以钩子必须同步保存状态、停止后台工作，不能依赖
  `Cx::send`、`CxHandle` 或之后的重绘来落盘。

## 应用级事件观察（`App::on_event`）

`App::on_event` 在控件树分发**之前**收到每一条原始 `UiEvent`：

```rust
fn on_event(&mut self, event: &UiEvent, cx: &mut Cx<Self::Msg>) -> EventResult {
    if let UiEvent::Key { key, modifiers } = event {
        if *key == Key::S && modifiers.ctrl {
            cx.send(Msg::Save);
            return EventResult::Handled;
        }
    }
    EventResult::Ignored
}
```

用途是窗口级快捷键、全局拖放协调、输入诊断这类"不想包裹每个控件"的需求。

关键语义：

- 这是**只观察**的钩子。返回 `Handled` 只表示应用已处理，控件树仍会收到同一条
  事件；需要阻止控件响应时，应在自定义控件里消费事件。
- 钩子内可以 `send` / `request_redraw`；消息在本帧后续 `idle` 中处理，不会在
  事件派发中途重入重建界面。
- 需要"控件先处理、应用兜底"的语义时，应实现自定义控件或在 `update` 里根据
  控件命令决定，而不是依赖这个钩子。

## 窗口级事件（`App::on_window_event`）

移动、最小化/最大化、DPI 缩放变化不进入控件命中模型，通过独立钩子观察：

```rust
fn on_window_event(&mut self, event: y901::runtime::WindowEvent, cx: &mut Cx<Self::Msg>) {
    match event {
        y901::runtime::WindowEvent::ScaleChanged(scale) => {
            self.scale = scale;
            cx.request_redraw();
        }
        y901::runtime::WindowEvent::StateChanged(state) => {
            self.minimized = state == y901::runtime::WindowState::Minimized;
        }
        y901::runtime::WindowEvent::Moved { .. } => {}
    }
}
```

关键语义：

- 与 `App::on_event` 相同，钩子在帧内同步调用；改界面请 `request_redraw` 或发消息，
  让重建发生在随后的 `idle`。
- `StateChanged` 只描述操作系统窗口状态，不是控件可见性；最小化时不会伪造 `Resize`。
- `ScaleChanged` 只在平台真正提交新 scale（字体引擎与后端都已生效）后上报；重建失败
  时保持旧值，应用不会拿到一个"看似生效"的 DPI。
- 平台没有提供的信息不会伪造：Web 没有窗口坐标，就不会产生 `Moved`。

## 控件间拖放（v1.6）

`y901-ui` 提供窗口**内部**的拖放会话（区别于 `UiEvent::FileDrop` 表示的外部
文件拖入）：

- 源控件在按下并移动超过阈值后调用 `EventCtx::begin_drag(DragPayload::new(kind, data))`；
- 树建立会话并向源派发 `DragStart`，之后只向源派发 `DragMove`（预览跟随指针）；
- 目标控件通过 `Widget::drop_target()` 返回 `DropTarget::accepting(kind)` 声明
  自己接受哪些载荷；命中从最深节点向上冒泡，禁用/关闭节点被跳过；
- 目标依次收到 `DragEnter` / `DragOver` / `DragLeave` / `Drop`；
- 会话结束时源收到一次 `DragEnd { dropped }`，`dropped = false` 表示目标拒绝或
  手势被取消，源必须回滚预览。

```rust
impl Widget for Card {
    fn drop_target(&self) -> Option<DropTarget> {
        Some(DropTarget::accepting("card"))
    }

    fn event(&mut self, ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        match event {
            UiEvent::Drop { payload, .. } => {
                let Some(id) = payload.downcast_ref::<u64>() else {
                    return EventResult::Ignored;
                };
                self.accept(*id); // 返回 Ignored 即拒绝本次放置
                EventResult::Handled
            }
            _ => EventResult::Ignored,
        }
    }
}
```

约定：

- `DropTarget` 只做**载荷类型**协商；业务校验（索引范围、权限）放在 `Drop` 里，
  返回 `Ignored` 拒绝。
- 每个 `DragEnter` 都有配对的 `DragLeave`；`Drop` 之后也会补一次 `DragLeave`。
- Esc 只结束会话、不释放指针捕获（指针仍按着，释放会导致随后的抬起落到别的控件）；
  `PointerCancel`、窗口失活、控件卸载会同时结束会话并清理捕获。
- 源控件不能假设会话期间还能收到普通 `MouseMove`；需要跟随指针请用 `DragMove`。

## 桌面多窗口（v1.2 起；v1.5 增加运行期会话）

```rust
pub fn run_app_many<A, F>(
    options_list: Vec<y901_runtime::Options>,
    make: F,
) -> Result<(), String>
where
    A: App,
    F: FnMut(usize) -> A + Send + 'static,
```

- `make(i)` 中的 `i` 是启动列表索引（`0..options_list.len()`），只用于启动创建与
  错误定位，不是跨运行期稳定的窗口身份。每个索引创建一个**独立**的 `App`、`Cx`
  和 `CxHandle` 空间；消息、registry 与控件树不跨窗口共享。
- 跨窗口共享业务状态需要应用自行使用 `Arc<Mutex<_>>`、消息总线等协调；应用层
  **不提供**跨窗口广播、焦点或 label 命名同步。
- Win32 / X11 后端并行运行各自窗口，默认运行时实现串行；工厂调用的线程与顺序
  保证见 [`y901_runtime::PlatformRuntime::run_many`]，不要依赖未承诺的调度顺序。
- wasm32 只有单个 page/canvas：`run_app_many` 直接返回
  `Err("run_app_many: Web 后端只支持单 canvas")`，不会调用多窗口运行时入口。

### 运行期多窗口会话（v1.5）

需要运行期开窗、关窗、聚焦或整个会话退出时，使用会话入口：

```rust
use y901::app::{run_app_session, App, Cx, Element};
use y901::runtime::session::{SessionHandle, WindowId};
use y901::runtime::Options;

fn make_window(_id: WindowId, _options: Options, session: SessionHandle) -> MyApp {
    MyApp {
        session: Some(session),
    }
}

run_app_session(vec![Options::new("主窗口", 800, 600)], make_window)?;
```

稳定入口与窗口身份：

```rust
pub fn run_app_session<A, F>(
    initial: Vec<y901_runtime::Options>,
    make: F,
) -> Result<(), String>
where
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static;

pub fn run_app_session_with_handle<A, F, R>(
    initial: Vec<y901_runtime::Options>,
    make: F,
    on_ready: R,
) -> Result<(), String>
where
    A: App,
    F: FnMut(WindowId, y901_runtime::Options, SessionHandle) -> A + Send + 'static,
    R: FnOnce(SessionHandle) + 'static;

impl<M> Cx<M> {
    pub fn window_id(&self) -> Option<WindowId>;
    pub fn session(&self) -> Option<&SessionHandle>;
}
```

- `make` 在每个窗口自己的线程内调用，返回该窗口独立的 `App` 实例；`App::init`
  及之后所有 `Cx` 钩子都能读取 `cx.window_id()` 与 `cx.session()`。
- `run_app_session` 的 `initial` 为空时遵循运行时旧会话入口语义：Win32/X11 直接
  返回 `Ok(())`，不会调用 `make`。需要从空窗口启动并在启动阶段主动开窗时，使用
  `run_app_session_with_handle` 并在 `on_ready` 中同步调用 `session.open(options)`。
- `on_ready` 在协调器线程执行，只能同步提交请求；不能等待 `SessionEvent`，否则
  会自锁。窗口级创建结果通过 `SessionHandle::drain_events()` 观察。
- `Cx::request_exit()` 只请求关闭当前窗口；关闭整个会话使用
  `cx.session().map(SessionHandle::quit)`。两者仍然遵循可否决的
  `App::on_close_request` 审批语义。
- 需要绕开声明式层自行组合运行时，可调用
  `AppHost::new_in_session(window_id, session, app)`；它与
  [`y901_runtime::PlatformRuntime::run_session`] 的工厂签名直接对应；结构化错误
  版本为 `AppHost::try_new_in_session`。
- wasm32 固定为单 page/canvas：两个会话入口都返回明确的不支持错误，不会降级
  成单窗口并伪装成功。
- 会话层不提供跨窗口广播、共享业务状态或焦点策略；应用自行用 `Arc<Mutex<_>>`、
  消息通道或命令协调。`WindowId` 是稳定会话身份，不是线程下标或平台句柄。

## v1.3 实验性控件与焦点/主题

> 状态：`v1.3 / experimental`。`progress`、`slider`、`select`、`tabs`、`tree`、
> `table` 以及 `Cx::focus` / `Cx::clear_focus` / `Cx::set_theme` 是当前
> `0.16.0` 发布版中的实验 API，自 `0.15.0` 起提供（不在 `0.14.0` 中）；
> 在 `0.15.0` 与当前 `0.16.0` 发布版中均标记为实验性，签名与语义可能调整。

这些元素沿用 v1 的整树重建模型。每个元素应设置稳定 `.id(...)` 或 `.key(...)`；
交互命令名就是最终有效 ID。

### Progress

```rust
use y901::app::progress;
use y901::ui::FlexItem;

progress(self.download_progress)
    .id("download.progress")
    .show_text(true)
    .label("下载进度")
    .flex(FlexItem::fill())
```

- `value` 交给 `ProgressBar` clamp 到 `0..=1`，越界不会 panic 或外溢。
- `.show_text(bool)` 控制轨道中间是否绘制百分比文字。
- `.label(&str)` 提供无障碍名称，`.flex(FlexItem)` 参与父容器布局。

### Slider

```rust
use y901::app::slider;

slider(self.volume, Msg::VolumeChanged)
    .id("volume")
    .step(0.05)
    .label("音量")
    .flex(FlexItem::fill())
```

`update` 保存新的 `0..=1` 比例：

```rust
Msg::VolumeChanged(value) => self.volume = value,
```

- `value` 是 `0..=1` 的比例，不是任意业务范围；控件会 clamp，NaN/Infinity 退回归一
  后的安全值。需要业务量程时由应用自行换算。
- `.step(f32)` 设置方向键与滚轮步进，默认 `0.01`；非法值由 `Slider::step` 忽略。
- 只有用户输入会发送 `Command::App { args: {"value": f32} }`；程序侧改值不发命令。
  应用层要求该字段为有限数值，转 `f32` 后再 clamp 到 `0..=1`；NaN、Infinity、
  非数字或缺失参数返回 `None`。
- 支持 `.placeholder(...)`（未选中时替代默认“请选择”）、`.typography(...)`、
  `.label(...)`、`.disabled(bool)` 与 `.flex(...)`。

### Select（ComboBox）

```rust
use y901::app::select;

select(
    vec!["低".to_string(), "中".to_string(), "高".to_string()],
    Some(self.priority),
    Msg::PriorityChanged,
)
.id("priority")
.label("优先级")
.flex(FlexItem::width(180.0))
```

`update` 保存新的下标：

```rust
Msg::PriorityChanged(index) => self.priority = index,
```

- `selected: Option<usize>` 是初始选中项；越界值由控件过滤为未选中。
- 用户切换后，控件发送 `Command::App { args: {"index": usize} }`。
- 应用层只接受有限、非负且没有小数部分的数值；负数、小数、`NaN`、字符串或缺失
  参数均返回 `None`，不会产生消息。
- 支持 `.label(...)`、`.disabled(bool)` 与 `.flex(...)`。

### Tabs（header-only）

```rust
use y901::app::tabs;

tabs(
    vec!["概览".to_string(), "详情".to_string(), "日志".to_string()],
    self.current_tab,
    Msg::TabChanged,
)
.id("workspace.tabs")
.label("工作区视图")
```

**应用层 v1 的 `tabs` 只提供标签栏，不是多页容器。** 内容区高度被设为 `0.0`；
应用必须在 `update` 保存 `selected`，并在 `view` 中根据 `self.current_tab`
自行渲染当前页内容：

```rust
Msg::TabChanged(index) => self.current_tab = index,

// 在 view 的 column / row 中，紧挨标签栏追加应用自己的页面内容。
match self.current_tab {
    0 => overview_view(),
    1 => detail_view(),
    _ => log_view(),
}
```

- `selected: usize` 是初始页；越界时控件停在有效范围内。
- 切换命令参数为 `{"index": usize}`，应用层使用与 `select` 相同的严格校验。
- 支持 `.label(...)`、`.disabled(bool)` 与 `.flex(...)`。
- 标签栏应保持 Auto 高度（约 32px）；不要把 `FlexItem::fill()` 用在 tabs 上，
  应用页面内容应放在紧邻的独立 flex 容器里。
- 不要把它描述成自动切换/销毁页面子树的多页容器；页面生命周期完全由应用控制。

### Table

```rust
use y901::app::{table, TableSelection};
use y901::widgets::TableColumn;

enum Msg {
    TableSelection(TableSelection),
}

struct TasksState {
    rows: Vec<Vec<String>>,
    active_row: Option<usize>,
    selected_rows: Vec<usize>,
}

table(
    vec![
        TableColumn::flex("名称"),
        TableColumn::fixed("状态", 80.0),
    ],
    self.rows.clone(),
    Msg::TableSelection,
)
.id("tasks")
.selected(self.active_row)
.selected_rows(self.selected_rows.clone())
.multi_select(true)
.label("任务表")
.flex(FlexItem::fill())
```

回调同时拿到活动行与完整选择集合：

```rust
Msg::TableSelection(selection) => {
    self.active_row = Some(selection.row);
    self.selected_rows = selection.rows;
}
```

- `TableSelection { row, rows }` 的下标都是原数据行下标，不是排序/过滤后的显示
  位置。`row` 是活动行，`rows` 是完整集合，保持命令载荷顺序。
- 单选时不设置 `.multi_select(...)` 或传 `false`；此时 `rows` 通常只包含活动行。
- 多选时传 `.multi_select(true)`，应用应以 `rows` 为完整选择，以 `row` 为当前
  活动行。
- `.selected(Option<usize>)` 设置初始活动行。应用层先添加列与行，再调用
  `Table::selected`，因此越界行会被控件过滤，不会保留悬空选择。
- `.selected_rows(Vec<usize>)` 设置**受控的完整选择集合**，与
  `.selected(Option<usize>)` 的活动行配合使用。构建时应用层在
  `.selected(...)` 与 `.multi_select(...)` 之后调用 `Table::select_many`：
  活动行在集合内时会被保留；活动行不在集合内时，控件会改选集合中显示顺序最靠前
  的成员。
- 受控多选应同时传递活动行与完整集合。若不传 `.selected_rows(...)`，整树重建后
  只会恢复活动行，多选集合会丢失。集合中任一行越界或当前不可见时，控件会拒绝
  整次回填并保留活动行。
- 控件命令参数为 `{"row": usize, "rows": [usize, ...]}`。若 `rows` 缺失或含任一
  非法值，应用层回退为 `vec![row]`；若 `row` 缺失或非法，整条命令返回 `None`。
  这个兼容回退允许旧控件只发送 `row`。
- 支持 `.label(...)`、`.typography(...)` 与 `.flex(...)`。设置 `.typography(...)`
  后，表头、单元格、编辑缓冲、预编辑与验证错误文字走 styled 度量/绘制 hook，
  行高与表头高度随 styled 行高增长；命中、布局、光标与绘制共用同一几何。

### Tree（TreeView）

```rust
use y901::app::tree;
use y901::widgets::TreeItem;

tree(
    vec![TreeItem::branch(
        "src",
        vec![
            TreeItem::leaf("main.rs"),
            TreeItem::branch("app", vec![TreeItem::leaf("mod.rs")]),
        ],
    )],
    Msg::TreeSelected,
)
.id("files")
.selected_path(self.selected_tree_path.clone())
.label("文件树")
.flex(FlexItem::fill())
```

`update` 保存新的路径：

```rust
Msg::TreeSelected(path) => self.selected_tree_path = path,
```

- `path` 是**从根开始**的子索引序列，不是扁平可见行下标。例如 `[0, 1]` 表示第一个
  根节点的第二个子节点；折叠父节点后路径仍稳定。
- 用户交互发送 `Command::App { args: {"path": [usize, ...]} }`。应用层要求 `path`
  是数组，且每一项都是有限、非负、整数；缺失、非数组或任一非法项返回 `None`。
- `.selected_path(Vec<usize>)` 设置初始选中路径。应用层构建树后调用
  `TreeView::select_path`；路径必须当前可见（祖先都已展开），无效路径由控件忽略且
  不 panic，也不会发命令。
- v1 **没有懒加载**：所有节点一次性通过 `items` 提供，展开状态也随 `TreeItem`
  重建。不要把它描述成按需请求子节点的虚拟树。
- 支持 `.label(...)` 与 `.flex(...)`。

### 焦点控制

```rust
fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
    match msg {
        Msg::EditRequested => cx.focus("editor"),
        Msg::CloseEditor => cx.clear_focus(),
    }
}
```

- 请求在下一次 `Host::idle` 的消息处理与可能发生的重建之后应用；`AppHost::new`
  与 `AppHost::try_new` 都会在首棵树构建后应用 `App::init` 中的请求。
- `focus` / `clear_focus` 共用一次性槽位，后写覆盖前写；它们不标记 dirty、
  不触发重建、不发送命令，也不唤醒 waker。
- 聚焦是 **best-effort**：目标不存在、不可聚焦或被控件否决时不会 panic；失败会
  写入 stderr，日志包含目标 id 与错误，并保留原焦点。
- 如果要聚焦的控件只会在某次重建后出现，应在同一轮修改状态并调用 `focus`，
  让焦点在重建完成后应用。

### 主题控制

```rust
use y901::ui::theme::Theme;

fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
    match msg {
        Msg::UseDarkTheme => cx.set_theme(Theme::DARK),
        Msg::UseLightTheme => cx.set_theme(y901::ui::theme::LIGHT),
    }
}
```

- `Theme` 是 `Copy`；`Cx` 只保存最近一次请求，后写覆盖先写。
- `AppHost` 实现 `Host::take_theme_request`：第一次取走返回 `Some(theme)` 并清空，
  第二次返回 `None`。运行时应用主题后会全量失效并在本帧布局前重排；应用层不把
  主题请求标记为 dirty。
- 若同一条消息还改变了需要重新生成 view 的业务状态，请另外使用 `send` 或
  `request_redraw`；`set_theme` 本身只表达主题意图。

## v1.4 实验性表单控件

> 状态：`v1.4 / experimental`。`radio_group`、`switch`、`number_input`、`spinner`
> 与 `list_view` 自 `0.15.0` 起提供（不属于 `0.14.0`），在 `0.15.0` 与
> 当前 `0.16.0` 发布版中仍标记为实验性；签名与行为仍可能调整。

这些元素沿用 v1 的整树重建模型。每个元素应设置稳定 `.id(...)` 或 `.key(...)`；
交互命令名就是最终有效 ID。

### RadioGroup

```rust
use y901::app::radio_group;
use y901::ui::FlexItem;

enum Msg {
    LevelChanged(usize),
}

radio_group(
    vec!["基础".to_string(), "进阶".to_string(), "专家".to_string()],
    Some(self.level),
    Msg::LevelChanged,
)
.id("level")
.label("难度")
.flex(FlexItem::height(76.0))
```

`update` 保存新的下标：

```rust
Msg::LevelChanged(index) => self.level = index,
```

- 构造函数为 `radio_group(options: Vec<String>, selected: Option<usize>,
  on_change: impl Fn(usize) -> M)`。`selected` 是受控选中项；构造时越界值由
  `RadioGroup` 过滤为 `None`。
- 用户改变选择后，控件发送 `Command::App { args: {"index": usize} }`。应用层严格
  校验它是有限、非负、无小数且 `< options.len()` 的下标；非法或越界载荷返回
  `None`，不会产生消息。
- 支持 `.label(...)`、`.disabled(bool)` 与 `.flex(...)`。`.label(...)` 是无障碍
  名称，不替代每项可见文本。
- `radio_group` 是 `y901::app` 工厂函数；底层控件类型是
  `y901::widgets::RadioGroup`。
- 限制：布局固定为纵向单选组，只支持组级禁用，没有逐项禁用；用户交互只能把
  选择改成某个有效下标，不能把已有选择重新清空为 `None`。

### Switch

```rust
use y901::app::switch;

switch(self.notifications, Msg::NotificationsChanged)
    .id("notifications")
    .label("通知")
    .flex(FlexItem::width(44.0))
```

`update` 直接保存布尔值：

```rust
Msg::NotificationsChanged(checked) => self.notifications = checked,
```

- 构造函数为 `switch(checked: bool, on_change: impl Fn(bool) -> M)`。`checked` 是
  受控状态，下一次 `view` 必须回填。
- 用户切换后，参数是**裸 JSON bool**（`true` 或 `false`），不是对象；应用层用
  `Json::as_bool` 严格解析，非法载荷返回 `None`。
- 支持 `.label(...)`、`.disabled(bool)` 与 `.flex(...)`。`.label(...)` 只是无障碍
  名称，控件不会自动绘制旁边的人话标签；应用应自行放一个 `text` 或标签控件。
- 限制：只有开/关两态，不提供三态或不确定状态。

### NumberInput

```rust
use y901::app::number_input;

number_input(self.amount, Msg::AmountChanged)
    .id("amount")
    .label("数量")
    .step(0.5)
    .range(0.0, 10.0)
    .decimals(1)
    .on_submit(|value| Msg::AmountSubmitted(value))
    .flex(FlexItem::height(34.0))
```

`update` 分别处理值变化和显式提交：

```rust
Msg::AmountChanged(value) => self.amount = value,
Msg::AmountSubmitted(value) => {
    self.amount = value;
    // 例如只在这里执行“确认表单”的业务动作。
}
```

- 构造函数为 `number_input(value: f64, on_change: impl Fn(f64) -> M)`。`value` 是
  受控的**已提交值**。
- 已提交值变化后，控件发送 `Command::App { args: {"value": f64} }`。应用层只接受
  存在且有限的 `value`；非数字、NaN、Infinity 或缺失参数返回 `None`。应用层不会
  再次 clamp 或取整，范围与精度由控件的 `.range(...)`、`.decimals(...)` 负责。
- `.step(impl Into<f64>)` 设置方向键与滚轮步进；`.range(min, max)` 设置提交时的
  钳制范围；`.decimals(usize)` 设置展示与规范化精度，控件收敛到 `0..=6`；
  `.decimal_separator(char)` 只接受 `'.'` 或 `','`，设为 `','` 后显示、编辑、
  解析与语义值都使用逗号（输入点号会规范化为逗号），默认保持 `'.'`。非法
  step/range/分隔符由控件忽略。
- `Element::on_submit(impl Fn(f64) -> M)` 已支持，用于监听 **Enter 显式提交**。启用后
  应用层额外注册 `{id}:submit` 命令，载荷为 `{"value": f64}`；它通过
  `NumberInput::submit_command` 发出，与原来的 `{id}` change 命令完全独立。值变化后
  按 Enter 可能依次产生 change 与 submit 两条消息；值未变化时按 Enter 仍可产生
  submit；失焦提交不算显式提交。
- 普通键入只改编辑缓冲，不立即发消息。失焦、Enter、步进等路径在已提交值实际变化
  后才发送 change 消息；程序侧回填受控值不会触发消息。
- 未提交的编辑态由 `NumberInput` 的 `save_state` / `restore_state` 跨整树重建
  保留，包括编辑缓冲、光标、选区与撤销历史。恢复只在新树的已提交 `value` 与旧
  快照一致时发生；外部状态已改成另一个值时会丢弃旧草稿。
- 支持 `.on_submit(...)`、`.label(...)`、`.disabled(bool)` 与 `.flex(...)`。
- submit 命令名固定为 `{有效ID}:submit`。使用显式 `.id(...)` 时，必须确保这个
  名字不与其他节点的有效 ID 或已注册命令名重复；重复注册会以
  `AppError::DuplicateCommand` 失败（`new` 兼容外壳会 panic）。
- 限制：submit 只表示 Enter 显式确认；失焦提交仍然只有 change。非法或空缓冲不会
  产生 submit，应用不能把它当作“任意提交路径”的统一回调。

### Spinner

```rust
use y901::app::spinner;

spinner::<Msg>()
    .id("busy")
    .label("正在加载")
    .spinner_size(20.0)
    .flex(FlexItem::width(20.0))
```

- 构造函数为 `spinner()`，只显示加载动画，不接收受控值。
- **没有消息或命令载荷**；应用层不注册任何回调，也没有 `Msg` 可接收。
- `.spinner_size(f32)` 设置直径，控件收敛到最小 `8.0`；`.label(...)` 提供无障碍
  名称；`.flex(...)` 参与父容器布局。
- 控件通过 `Tick` 持续推进相位，因此挂载期间会持续请求动画帧。
- 限制：没有启停、确定性或进度语义；`.label(...)` 不绘制可见文字。需要表达真实
  进度时使用 `progress`。

### ListView

`ListView` 同时支持 opt-in `.typography(TypographyStyle)` 与 painter 绘制逃生口：

- `ListView::from_strings` 的默认文本行在设置 typography 后走 styled 度量/绘制
  hook（含段落方向），行高至少为 styled 行高加 4px 余量；未设置时保持 legacy
  文本原点与固定行高。
- 自定义 `painter` 仍自行组织行内容：需要 styled 文字时在回调内按
  `TypographyStyle` 调用 `ctx.draw_text_styled(...)` /
  `ctx.draw_text_directional_styled(...)`，并按 `ctx.line_height_styled(...)`
  安排行内几何。设置 `.typography(...)` 后行高同样按 styled 行高增高，命中、
  滚动与无障碍虚拟行共享同一几何；`.painter(...)` / `.set_painter(...)` 覆盖
  `from_strings` 的默认文本绘制。

```rust
use y901::app::{list_view, ListSelection};
use y901::ui::{Color, Pos, Rect, RenderCtx, TextStyle};

enum Msg {
    RowsSelected(ListSelection),
}

let rows = self.rows.clone();
let active_row = self.active_row;
let selected_rows = self.selected_rows.clone();

list_view(
    rows.len(),
    24.0,
    Msg::RowsSelected,
    move |index: usize, rect: Rect, ctx: &mut dyn RenderCtx| {
        let selected = selected_rows.contains(&index);
        let active = Some(index) == active_row;
        let background = if selected {
            Color::rgba(0.18, 0.34, 0.56, 1.0)
        } else {
            Color::rgba(0.08, 0.09, 0.13, 1.0)
        };
        ctx.fill_rect(rect, background);
        if active {
            ctx.fill_rect(
                Rect::new(rect.x, rect.y, 3.0, rect.h),
                Color::rgba(0.38, 0.72, 1.0, 1.0),
            );
        }
        if let Some(label) = rows.get(index) {
            ctx.draw_text(
                Pos::new(rect.x + 8.0, rect.y + 4.0),
                label,
                &TextStyle::fg(Color::WHITE).size(14.0),
            );
        }
    },
)
.id("rows")
.multi_select(true)
.selected(self.active_row)
.selected_rows(self.selected_rows.clone())
.label("行列表")
.flex(FlexItem::height(132.0))
```

回调保存活动行与完整集合：

```rust
Msg::RowsSelected(selection) => {
    self.active_row = Some(selection.row);
    self.selected_rows = selection.rows;
}
```

- 构造函数为 `list_view(len: usize, row_height: f32, on_select: impl
  Fn(ListSelection) -> M, painter: impl FnMut(usize, Rect, &mut dyn RenderCtx))`。
  `painter` 只负责在框架给出的行矩形里画第 `index` 个数据行。
- 用户交互改变选择后，控件发送
  `{"row": usize, "rows": [usize, ...], "selected_count": usize}`。`row` 是最近
  交互行，`rows` 是完整选择集合，`selected_count` 是集合大小；应用层解析 `row` 与
  `rows`，忽略 `selected_count`。`rows` 缺失或非法时回退为 `vec![row]`。所有
  下标都是数据行下标，不是显示位置。
- 受控属性是 `.selected(Option<usize>)` 活动行、`.multi_select(bool)` 多选开关与
  `.selected_rows(Vec<usize>)` 完整选择集合；支持 `.label(...)`、`.typography(...)`
  与 `.flex(...)`。设置 typography 后行高至少容纳 styled 行高加 4px 余量。
  `.selected_rows(...)` 应配合 `.multi_select(true)` 使用，应用层会在
  `.selected(...)`、`.multi_select(...)` 之后调用 `ListView::select_many` 回填完整
  集合。活动行不在集合内时，活动行如何回落由控件决定。
- `.selected_rows(...)` 中任一行越界或当前不可见时，控件会整次拒绝并保持当前选择；
  单选模式下传入多于一行同样整次拒绝，不会 panic。未调用 `.selected_rows(...)`
  时，整树重建后只保留 `.selected(...)` 指定的活动行。
- 底层 `ListView::save_state` / `restore_state` 只保留用户驱动的**滚动偏移**，选择
  集合、活动行、过滤与交互瞬态都不在快照里；完整多选状态必须由应用每次 view 通过
  `.selected(...)` 与 `.selected_rows(...)` 受控回填。
- painter 的 `ctx` 是 `&mut dyn y901::ui::RenderCtx`，即 `y901::ui`（公开重导出的
  `y901_ui`）中的渲染契约；不要依赖 `y901::render` 里的具体后端类型。框架已把
  `ctx` 裁剪到可见区，painter 只画当前行。
- painter 是 **retained-mode 逃生口**：行内容不进入 `Element` 声明树，也不由
  `ListView` 持有数据。数据内容或行数变化时，应用必须重新构建 `list_view` Element；
  需要行内按钮、子控件或自定义行级命中测试时，应继续使用 retained-mode 组合控件。
- painter **不接收选择状态**。选中背景、悬停效果与文字样式都需要应用在构建
  Element 时捕获当前受控状态并自行绘制；多选时应捕获 `.selected_rows(...)` 的
  集合快照绘制所有选中行，再单独强调活动行。
- 类型位置：`list_view` 工厂和 `ListSelection` 在 `y901::app`；底层控件
  `ListView` 与 `RowPainter` 在 `y901::widgets`。
- 限制：这是非声明式列表，应用层只提供整表选择命令，没有内建的行内子控件、
  按行事件路由或自定义命中测试；固定 `row_height` 也意味着应用层不暴露动态行高
  provider。

## v1.5 实验性状态与组合工厂

> 状态：`v1.5 / experimental`。`badge`、`badge_dot`、`alert`、`empty_state`、
> `error_state`、`form_field` 与 `status_bar` 是当前 `0.16.0` 发布版中的实验 API，签名与
> 行为仍可能调整。它们都在主树内构建普通控件，不创建浮层或原生窗口，不提供通知
> 队列、自动消失或堆叠管理。

这些工厂沿用整树重建模型。交互动作以元素最终有效 ID 注册为应用命令，载荷为
`null`；禁用态通过控件自身的 disabled 语义抑制用户动作，而不是切换消息类型。

### Badge

```rust
use y901::app::{badge, badge_dot};
use y901::widgets::BadgeKind;

badge("beta")
    .id("release.badge")
    .badge_kind(BadgeKind::Accent)
    .label("Beta channel");

badge_dot()
    .id("inbox.unread")
    .badge_kind(BadgeKind::Error)
    .label("Unread messages");
```

- `badge(text)` 等价于 `Badge::new`；`badge_dot()` 等价于 `Badge::dot`，不绘制文字。
- 支持 `.badge_kind(BadgeKind)`、`.label(&str)`、`.typography(TypographyStyle)` 与
  `.flex(FlexItem)`。
- 徽标不注册应用命令。带文字徽标默认以文字作为无障碍名称；纯圆点徽标没有可见文字，
  必须通过 `.label(...)` 提供名称，否则不会暴露为语义节点。

### Alert

```rust
use y901::app::alert;
use y901::widgets::AlertKind;

alert(AlertKind::Warning, "Disk almost full")
    .id("notice.disk")
    .description("Free up space before exporting.")
    .on_dismiss(|| Msg::DismissNotice);
```

- `alert(kind, title)` 只渲染一条内联提示；不提供队列、自动消失、堆叠或多条合并。
- `.on_dismiss(impl Fn() -> M + 'static)` 注册关闭处理器。用户关闭时控件发出
  `Command::App { name: "<有效ID>", args: null }`，应用层调用处理器得到消息；未设置
  处理器时没有关闭动作，也不注册对应命令。
- 支持 `.description(...)`、`.disabled(bool)`、`.typography(TypographyStyle)` 与
  `.flex(FlexItem)`。`.typography(...)` 作用于标题与说明；关闭字形 `×` 继续使用
  legacy 字形路径。禁用态不暴露 `dismiss` 语义动作，也不接收用户关闭操作。

### EmptyState 与 ErrorState

```rust
use y901::app::{empty_state, error_state};

empty_state("No documents")
    .id("documents.empty")
    .description("Create your first document.")
    .action("Create", || Msg::CreateDocument);

error_state("Could not load")
    .id("documents.error")
    .description("The server returned 500.")
    .action("Retry", || Msg::RetryLoad);
```

- `empty_state(title)` 与 `error_state(title)` 分别构建空状态和错误状态；都由
  `.action(label, impl Fn() -> M + 'static)` 配置唯一操作按钮。激活按钮时发出
  `Command::App { name: "<有效ID>", args: null }` 并调用处理器；未配置动作时没有按钮
  与命令。重复调用 `.action(...)` 只保留最后一次配置。
- 支持 `.description(...)`、`.disabled(bool)`、`.typography(TypographyStyle)` 与
  `.flex(FlexItem)`。`.typography(...)` 同时作用于标题、说明与操作按钮文字。
- 语义动作名固定为：`empty_state` 的 `"action"`，`error_state` 的 `"retry"`；禁用
  时两者都关闭动作并标记 `disabled`。`EmptyState` 的说明进入
  `props["description"]`；`ErrorState` 的说明进入一等 `description` 字段，并带
  `props["kind"]="error"` 与 Assertive live region。

### FormField

```rust
use y901::app::{form_field, text_input};

form_field(
    "Email",
    text_input(self.email.clone(), Msg::EmailChanged),
)
.id("account.email")
.required(true)
.help_text("Use your work address.")
.error("Enter a valid email.")
.invalid(!self.email_is_valid);
```

- `form_field(label, child)` 包装一个输入子元素。子元素默认有效 ID 为
  `"{字段有效ID}/0"`；子元素自己的 `.id(...)` 或 `.key(...)` 仍然优先，其命令按
  正常规则以最终有效 ID 注册。字段包装自身不注册命令。
- 支持 `.label(&str)`（覆盖 `form_field` 的可见标签参数）、`.help_text(...)`、
  `.error(...)`、`.required(bool)`、`.invalid(bool)`、`.typography(TypographyStyle)`
  与 `.flex(FlexItem)`。
- `.error(non_empty)` 会隐式进入无效态；随后调用 `.invalid(false)` 可隐藏错误显示并
  退出无效语义，但控件内部仍保留错误文案，之后 `.invalid(true)` 会再次显示。
  同一构建链上的调用顺序决定最终状态。
- `.typography(...)` 只作用于字段标签、必填标记、帮助与错误文字，不覆盖子控件自己的
  文字样式。字段标签、必填、无效和帮助/错误描述会投影到字段语义及首个可聚焦后代；
  后代已经显式提供的语义字段优先。
- `FormField` 自身没有禁用态，`.disabled(...)` 不会转发给字段包装；需要禁用输入时，
  请设置子控件的 `.disabled(...)`。

### StatusBar

```rust
use y901::app::status_bar;
use y901::widgets::StatusBarItem;

status_bar(
    [
        StatusBarItem::new("Ready"),
        StatusBarItem::new("Syncing").disabled(true),
    ],
    [StatusBarItem::new("UTF-8"), StatusBarItem::new("Ln 1")],
)
.id("workspace.status")
.label("Workspace status")
.separators(true);
```

- `status_bar(left, right)` 接收左右两组项目；每项可以是 `StatusBarItem`、`String`
  或字符串切片，保留传入顺序。右侧整组靠右对齐。
- 支持 `.label(&str)`（整条状态栏的无障碍名称，未设置时为 `Status bar`）、
  `.disabled(bool)`（整条禁用）、`.separators(bool)`（默认绘制项目分隔符）、
  `.typography(TypographyStyle)` 与 `.flex(FlexItem)`。逐项禁用通过
  `StatusBarItem::disabled(true)` 设置。
- 状态栏是只读控件，不注册应用命令，语义角色为 `status`、live region 为 Polite；
  左右项目通过虚拟 `group`/`TEXT` 语义子节点暴露，并包含各自禁用状态。

## 受控输入与状态迁移

`text_input(value, on_change)` 与 `text_area(value, on_change)` 分别是受控单行与
多行输入：

- `value` 来自应用状态；用户编辑后，`on_change` 收到全文并产生消息。
- `update` 应写入新的业务值；下一次 `view` 再把新值传回 `text_input` /
  `text_area`。
- 重建时，框架按有效 ID 保存并尝试恢复控件内部状态。

```rust
text_area(self.notes.clone(), |text| Msg::Notes(text.to_string()))
    .id("notes")
    .label("Notes")
    .flex(FlexItem::height(88.0))
```

多行输入同样必须走消息，不要在 view 或事件回调中直接修改 `UiTree`。`on_change`
拿到的是完整多行文本，示例中的 `Msg::Notes(String)` 应把它写回业务状态。

恢复规则：

- 新 view 的文本与旧控件快照文本**相同**，且密码模式一致时，保留光标、选区、
  撤销历史和水平滚动。
- 新文本与旧快照**不同**时，外部/应用值优先。旧选区、旧撤销历史和旧滚动不会
  迁移到新值。
- 密码模式与快照不一致时，整份编辑状态拒绝迁移；普通输入与密码输入之间不会
  互相继承选区、滚动或撤销历史。
- 焦点由 `UiTree::replace_root` 按 ID 单独恢复，不属于文本快照；恢复时保留原焦点
  来源，因此键盘聚焦后的 `:focus-visible` 焦点环可见性不会因重建被误判为指针聚焦。
  新树中不存在该 ID、控件不可聚焦/已禁用，或焦点恢复被控件 veto 时，焦点不会恢复，
  也不会重试。
- 仍在进行的指针手势与控件状态快照一起迁移：文本输入/文本区的选区拖拽、数值输入
  拖拽、滑杆拖拽、滚动容器/列表/表格的滚动条拖拽，以及表格列宽与按压目标，会在
  新树的同 ID 控件收到活动指针捕获后继续处理移动和松手。新树里目标消失、隐藏或
  禁用时，捕获按丢失语义收尾；源或目标消失的活动拖放会话会先按取消语义结束，
  不会把松手误投递给尚未协商过的新节点。
- `TextInput`/`TextArea` 的 IME 进行中 `preedit` 会随 widget 状态快照迁移；
  候选窗锚点由新控件按恢复后的几何重新计算。平台自身是否保持 composition
  仍取决于后端，不能把控件状态迁移等同于真实 IME 验收。

`radio_group` 的 `selected`、`switch` 的 `checked`、`number_input` 的已提交
`value`、`slider`、`select`、`tabs`、`table` 与 `list_view` 的选择参数同样是
受控输入：`update` 应保存控件消息中的新值，下一次 `view` 再回填。

`number_input` 的普通键入只形成控件内部草稿；未提交编辑态由控件 `save_state` /
`restore_state` 跨整树重建保留，前提是新树回填的已提交 `value` 与旧快照一致。
外部把 `value` 改成另一个值会丢弃旧草稿。配置 `.on_submit(...)` 后，`{id}:submit`
可单独观察 Enter 显式提交；它与 `{id}` 的值变化消息独立，值未变化时按 Enter 仍可
产生 submit，而失焦提交不会触发 submit。

`checkbox` 的选中状态由 view 中的 `checked` 参数控制。自定义控件若需要跨重建保留
内部状态，应实现 `Widget::save_state` / `Widget::restore_state`；没有实现这些钩子的
临时状态会在重建时丢失。

### 整树重建与未消费命令

`AppHost` 在 `Cx` 处于 dirty 状态时重建整棵树。`UiTree::replace_root` 会作废旧树在
合成 `Focus(false)`、卸载期间产生的未消费命令，包括 `Command::Node` 及其级联；
`UiTree::drain_commands` 只返回当前主树代际的命令，旧代命令不会在新树上执行。

- `number_input` 的未提交草稿不会因无关消息触发的整树重建和合成失焦被意外提交；
  草稿仍由 `save_state` / `restore_state` 跨重建保留。
- 用户真实失焦仍会提交一次 change；按 Enter 仍通过 `{id}:submit` 显式提交。
- 新树挂载及后续交互产生的新命令属于当前代，不受旧代清理影响。

## 滚动容器

`scroll(child)` 包装一个子元素，例如用于日志或聊天记录的 `column`：

```rust
let rows = self
    .logs
    .iter()
    .map(|log| text(log.text.clone()).key(log.id.to_string()))
    .collect();

scroll(column(rows).gap(4.0))
    .id("logs")
    .label("Activity log")
    .stick_to_bottom(true)
    .flex(FlexItem::fill())
```

- `.label(...)` 为滚动区域提供无障碍标签。
- `.stick_to_bottom(true)` 在内容变高时跟随到底部，适合只追加的日志。
- `.flex(FlexItem::fill())` 让滚动区域占用父容器的剩余空间。
- 日志列表应由应用限制长度；v1 的 `scroll` 不是虚拟列表，整个子元素树仍会构建和
  布局，无限追加会持续增加重建与布局成本。

## 样式与布局属性

应用层样式是显式属性，不是 CSS，也不会向子元素级联。v1 的可应用范围如下：

| 元素 | 可用属性 |
|---|---|
| `row` / `column` | `.background(Color)`、`.padding(Edges)`、`.gap(f32)`、`.align(Align)`、`.justify(Justify)`、`.flex(FlexItem)` |
| `text` | `.typography(TypographyStyle)`、`.wrap(bool)`、`.wrap_mode(WrapMode)`、`.max_lines(usize)`、`.ellipsis(bool)`、`.text_align(TextAlign)`、`.text_direction(TextDirection)`、`.text_color(Color)`、`.font_size(f32)`、`.flex(FlexItem)` |
| `button` | `.typography(TypographyStyle)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `text_input` / `search_field` | `.typography(TypographyStyle)`、`.placeholder(&str)`、`.label(&str)`、`.password(bool)`、`.disabled(bool)`、`.padding(Edges)`、`.flex(FlexItem)` |
| `text_area` | `.typography(TypographyStyle)`、`.placeholder(&str)`、`.label(&str)`、`.password(bool)`、`.disabled(bool)`、`.padding(Edges)`、`.wrap(bool)`、`.wrap_mode(WrapMode)`、`.rows(usize)`、`.flex(FlexItem)` |
| `checkbox` | `.typography(TypographyStyle)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `radio_group` | `.typography(TypographyStyle)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `switch` | `.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `number_input` | `.typography(TypographyStyle)`、`.step(f64)`、`.range(f64, f64)`、`.decimals(usize)`、`.decimal_separator(char)`、`.on_submit(...)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `progress` | `.typography(TypographyStyle)`、`.show_text(bool)`、`.label(&str)`、`.flex(FlexItem)` |
| `spinner` | `.spinner_size(f32)`、`.label(&str)`、`.flex(FlexItem)` |
| `badge` / `badge_dot` | `.badge_kind(BadgeKind)`、`.label(&str)`、`.typography(TypographyStyle)`、`.flex(FlexItem)` |
| `alert` | `.description(&str)`、`.on_dismiss(...)`、`.disabled(bool)`、`.typography(TypographyStyle)`、`.flex(FlexItem)` |
| `empty_state` / `error_state` | `.description(&str)`、`.action(...)`、`.disabled(bool)`、`.typography(TypographyStyle)`、`.flex(FlexItem)` |
| `form_field` | `.label(&str)`、`.help_text(&str)`、`.error(&str)`、`.required(bool)`、`.invalid(bool)`、`.typography(TypographyStyle)`、`.flex(FlexItem)` |
| `status_bar` | `.label(&str)`、`.disabled(bool)`、`.separators(bool)`、`.typography(TypographyStyle)`、`.flex(FlexItem)` |
| `slider` | `.step(f32)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `select` | `.typography(TypographyStyle)`、`.placeholder(&str)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `tabs` | `.typography(TypographyStyle)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `tree` | `.typography(TypographyStyle)`、`.selected_path(Vec<usize>)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `table` | `.typography(TypographyStyle)`、`.selected(Option<usize>)`、`.selected_rows(Vec<usize>)`、`.multi_select(bool)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `list_view` | `.selected(Option<usize>)`、`.selected_rows(Vec<usize>)`、`.multi_select(bool)`、`.stick_to_bottom(bool)`、`.label(&str)`、`.disabled(bool)`、`.flex(FlexItem)` |
| `scroll` | `.label(&str)`、`.disabled(bool)`、`.horizontal_scroll(bool)`、`.stick_to_bottom(bool)`、`.flex(FlexItem)` |
| `custom` | 不转发样式；factory 返回的控件自行设置 |

- `.background(...)` 只应用于 `row` / `column`；`.text_color(...)` 与
  `.font_size(...)` 只应用于 `text`。对不支持的元素设置这些属性会被忽略。
- `.typography(...)` 只转发给原生支持 opt-in `TypographyStyle` 的上述控件；
  `switch`、`slider`、`spinner`、`list_view`、`scroll` 与容器元素当前忽略该属性。
  `text` 的 `.wrap(...)`、`.wrap_mode(...)`、`.max_lines(...)`、
  `.ellipsis(...)`、`.text_align(...)` 与 `.text_direction(...)` 只在 styled
  路径生效，并共同决定最终折行、省略和绘制位置。
- `.placeholder(...)` 由 `text_input`、`search_field`、`text_area` 与 `select`
  消费：文本输入控件不把它写入文本缓冲区或无障碍值，`select` 在未选中项目时
  用它替代默认“请选择”显示文字与语义值。`.wrap(...)` 与 `.wrap_mode(...)`
  同样应用于 `text_area`；`.rows(...)` 只控制 `text_area` 在无高度约束时的
  默认可视行数。
- `.font_size(...)` 使用逻辑像素；非有限或非正数的值被忽略。连续设置时，无效值不会
  覆盖此前已经设置的有效字号。
- `.padding(...)` 应用于 `row` / `column`、`text_input` 与 `text_area`。
- `.description(...)`、`.on_dismiss(...)`、`.action(...)`、`.help_text(...)`、
  `.error(...)`、`.required(...)`、`.invalid(...)` 与 `.separators(...)` 只由各自
  对应的状态/表单工厂消费；设置在其他元素上会被忽略。
- `checkbox`、`radio_group`、`switch`、`number_input`、`progress`、`spinner`、
  `slider`、`select`、`tabs`、`tree`、`table` 与 `list_view` 的 `.flex(...)`
  以及 `badge`、`badge_dot`、`alert`、`empty_state`、`error_state`、`form_field`、
  `status_bar` 的 `.flex(...)` 会参与父容器布局。Slider 直接接收 `flex_item`，
  没有额外的应用层包装节点。
- `custom` 是唯一不自动转发 `.flex(...)` 的元素；自定义 factory 必须在返回的控件上
  自行设置 flex（若控件支持）。

## ID、key 与命令注册

每个元素的**有效 ID** 按以下优先级解析：

1. `Element::id(...)`：显式 ID 优先，调用方必须保证整棵树内唯一。
2. `Element::key(...)`：没有显式 ID 时生成 `父路径#key`，例如 `app#row-a`。
3. 自动路径：根为 `app`，子节点为 `app/0`、`app/0/1`。

约束：

- 同一棵树内的有效 ID 必须唯一。重复 ID 在 `AppHost::try_new*` 中返回
  `AppError::DuplicateElementIds`，在兼容的 `AppHost::new*` 中 panic；运行期重建
  发现重复 ID 时不替换旧树，并把错误保存到 `AppHost::take_error()`。
- 按钮与可编辑控件用有效 ID 作为命令名；重复命令注册在 `try_new*` 中返回
  `AppError::DuplicateCommand`，在兼容入口中 panic；运行期重建同样保留旧树。
- `number_input(...).on_submit(...)` 额外注册 `{有效ID}:submit`。显式 `.id(...)`
  时必须保证该后缀命令不与其他节点 ID 或命令名冲突，否则同样会触发
  `DuplicateCommand`。
- key 用于让同一位置的元素在重建、插入和重排后仍被识别为同一逻辑节点。
- 动态列表必须为列表项提供稳定 key，例如使用业务对象的 ID，而不是仅依赖下标。
  未设置 key 的列表项只按路径识别，重排后会把文本、焦点等状态关联到错误的行。

```rust
column(
    items
        .iter()
        .map(|item| text(item.title.clone()).key(item.id.clone()))
        .collect(),
)
```

## 自定义控件

`Element::custom(factory)` 接收一个 `Fn(&str) -> Box<dyn Widget>`。factory 收到最终
解析出的有效 ID，返回的控件必须使用同一个 ID。它只负责创建控件，**不会**注册应用
命令处理器；控件发出的 `Command::App` 通常会因没有匹配命令而被拒绝。

`Element::custom_with_commands(factory, handler)` 额外注册一个 fallback：

- `handler` 接收 `(命令名, 参数 JSON)`，返回 `Option<Msg>`；返回 `Some` 表示接受。
- 精确注册的内置命令优先；只有未命中时才调用自定义 fallback。
- 同一棵树最多允许一个 `custom_with_commands` fallback；重复注册在 `try_new*`
  中返回 `AppError::DuplicateCustomCommandFallback`，在兼容入口中 panic。
- factory 仍必须返回使用有效 ID 的控件。

flex 转发：`Element::flex(...)` 可直接应用于 `text`、`button`、`text_input`、
`text_area`、`checkbox`、`radio_group`、`switch`、`number_input`、`progress`、
`spinner`、`slider`、`select`、`tabs`、`tree`、`table`、`list_view`、`scroll`
以及 `badge`、`badge_dot`、`alert`、`empty_state`、`error_state`、`form_field`、
`status_bar` 与 `row` / `column`。`custom` 不会由应用层自动套用 `.flex`；自定义
factory 需要在返回的控件上自行设置 flex（若该控件支持）。

## v1 限制

- 每次需要刷新界面时重建整棵根树，没有细粒度 diff，也没有局部 view 更新。
- 控件实例仍会随根树替换而重新挂载/卸载，并无物理实例复用；焦点来源、活动指针
  捕获及内置编辑/拖拽状态会迁移，但未通过 `save_state` 暴露的 hover 等瞬时状态
  仍会丢失。
- 旧树卸载与合成 `Focus(false)` 产生的未消费命令会随树代际切换作废，包括
  `Command::Node` 级联，不会在新树的命令注册表上误执行。
- 控件自己打开的 popup/overlay 不属于主树状态，整树替换时会被关闭。
- `TextInput`/`TextArea` 会迁移进行中的 `preedit`；其他控件和平台原生
  composition 生命周期仍可能有各自限制。
- 桌面已提供 `run_app_many` 与 `run_app_session*` 多窗口入口，但不提供跨窗口广播、
  共享状态或焦点协调；wasm 仍是单 canvas，后台任务应使用异步任务而非线程。
- `custom` 的 `Element::flex(...)` 不生效，必须由 factory 自行设置。
- 样式没有继承或主题级联；v1 只支持上表列出的显式属性，其余属性会被忽略。
- 应用层 `slider` 的取值范围固定为 `0..=1`；业务量程换算由应用负责。
- 应用层 `tabs` 是 header-only：内容区高度固定为 0，页面内容必须由应用根据
  `selected` 自行渲染，不能把它当作自动管理页面子树的容器。
- 应用层 `tree` 的 path 是从根开始的子索引序列，不是扁平行号；初始选中路径必须
  当前可见，且 v1 不提供懒加载。
- 表格 `TableSelection` 使用原数据行下标；排序或过滤后不要把它误当作显示位置。
- 表格受控多选必须同时回填 `.selected(...)` 与 `.selected_rows(...)`；不提供
  `selected_rows` 时，整树重建后只会保留活动行。若活动行不在集合内，控件会选中
  集合中显示顺序最靠前的成员。
- 焦点请求是 best-effort，目标不存在/不可聚焦/被拒绝时只写 stderr 并保留原焦点。
- 主题请求只消费一次且不标记 dirty；运行时负责应用主题、全量失效并在同帧重排。
- `scroll` 不是虚拟列表；应用需要限制日志/列表长度，避免整树重建和布局成本无限增长。
- 应用层 `number_input` 的 `.on_submit(...)` 只覆盖 Enter 显式提交；失焦提交仍只有
  change，非法/空缓冲不会触发 submit。显式 ID 必须避免与 `{id}:submit` 重名。
- `list_view` 不是声明式行列表：行内容只能由 painter 直接绘制，数据或行数变化时
  应用必须重建 Element；painter 不接收选择状态，也不持有业务数据。
- 应用层 `list_view` 没有内建的行内子控件、按行事件路由或自定义行级命中测试；
  只有整表选择命令。需要这些交互时应使用 retained-mode 或自行扩展控件。
- `list_view` 的完整多选集合必须通过 `.multi_select(true)` 与
  `.selected_rows(Vec<usize>)` 受控回填；底层快照只保留滚动偏移，缺少集合回填时
  整树重建后只保留活动行。
- `spinner` 没有应用消息、启停或确定性进度 API，挂载期间持续动画；`switch`、
  `radio_group`、`number_input` 与 `spinner` 的 `.label(...)` 不自动绘制可见标签。
- `badge`、`alert`、`empty_state`、`error_state` 与 `status_bar` 都不是浮层或通知
  队列：`alert` 每次只画一条，不自动消失；`empty_state` / `error_state` 每个实例只
  有一个动作；`status_bar` 只读且没有点击命令。
- `form_field` 只包装一个工厂传入的子元素，不执行校验、不拥有禁用态，也不会把自身
  Typography 级联给子控件；禁用与输入样式由子控件负责。
- 动态列表若缺少稳定 key，重排后状态会串行。
- `App::init` 阶段的自触发消息最多处理 64 轮，超过后 `try_new*` 返回
  `AppError::InitMessageLimitExceeded`，兼容入口 panic。

这些限制是 v1 的已知边界，不应被文档或示例描述成 1.0 稳定保证。

## 测试与验收

应用层单元测试：

```powershell
cargo test -p y901 app
```

静态检查与文档链接检查：

```powershell
cargo check -p y901
pwsh -NoProfile -File scripts/check-doc-links.ps1
```

手工验收至少覆盖：

- 计数器按钮点击后文本更新。
- 与输入内容无关的重建不会丢失焦点、选区、滚动和撤销历史。
- 应用显式改写输入值后，新值优先，旧编辑状态不串入。
- 密码模式切换时，编辑状态不跨模式迁移。
- 动态列表重排后，带 key 的项保留各自状态。
- 进度条的越界值被 clamp，`show_text` 能显示/隐藏百分比。
- 滑块只发用户输入命令，`0..=1` 越界值被 clamp，自定义 step 能驱动键盘变化。
- 树的合法 visible path 能初始化选中，非法 path 被拒绝且无效初始路径不 panic。
- 下拉框与标签栏的非法 `index` 被拒绝，表格非法 `row` 被拒绝且缺失 `rows` 回退。
- `init` / `update` 中的焦点请求在正确时机生效，缺失目标不会 panic。
- 主题请求第一次取走为 `Some`、第二次为 `None`。
- 重复 ID、重复命令注册与重复自定义 fallback 在 `try_new*` 中返回对应
  `AppError`，在 `new*` 兼容入口中 panic；失败重建保留旧树并可通过
  `take_error()` 观察。
- 徽标、告警、空/错误状态、字段包装与状态栏的无障碍语义、禁用态和精确绘制路径；
  `alert` / `empty_state` / `error_state` 的动作命令通过有效 ID 路由，`form_field`
  子控件通过默认 `{字段ID}/0` 路径发出编辑命令。

源码实现见 `crates/y901/src/app/mod.rs`，行为用例见
`crates/y901/src/app/tests.rs`。低层 retained-mode 用法继续参见
[FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)。
