# Runtime 与应用模型架构

> 状态：P5 工作树实现契约。本文描述 `y901-runtime`、`y901::app` 与平台后端当前的
> 职责边界；平台验证状态以 [PLATFORMS.md](../PLATFORMS.md) 和
> [STATUS.md](../STATUS.md) 为准。

## 1. 四层模型

Y901 的运行时分为四个明确层次，而不是让应用直接持有窗口、事件循环或渲染器：

```text
Application  y901::app（App / Element / Cx / AppHost）
    │  业务状态、消息、命令、任务、生命周期钩子
    ▼
Session      y901_runtime::session（WindowId / SessionHandle / SessionEvent）
    │  动态窗口集合、请求路由、退出协调
    ▼
Window       PlatformRuntime / WindowBackend / Host / UiTree
    │  平台窗口、事件循环、焦点/捕获、布局、合成、渲染、无障碍
    ▼
Task         y901_runtime::task（TaskRuntime / TaskSpawner / JoinHandle）
       异步 Future、取消、跨线程唤醒与消息边界
```

各层可以独立使用：retained-mode 应用可以直接使用 `Host + UiTree + PlatformRuntime`，
不依赖 `y901::app`；声明式应用也不需要自行操作底层 `UiTree`、命令编码或平台句柄。

## 2. 各层职责与所有权

### 2.1 Application 层

入口类型为 `App`、`Cx<M>`、`Element<M>` 与 `AppHost<A>`，位于 `crates/y901/src/app/`。

- **所有权**：应用业务状态由 `App` 拥有；每个窗口一个独立的 `App`、`Cx` 与
  `AppHost`。消息队列、命令注册表和 `TaskRuntime` 都属于 `AppHost`，不跨窗口共享。
- **生命周期**：`App::init` 在首棵树构建前执行；`update` 消费消息；`view` 生成
  `Element` 树；`AppHost` 在 `idle` 中处理外部消息、任务就绪与脏标记，必要时重建
  根树并迁移可保存的控件状态。
- **事件与命令**：控件产生 `Command::App`，`AppHost` 通过 `CommandRegistry` 转成
  强类型消息并投递到有界队列；不会向后台线程暴露 `UiTree`。
- **生命周期钩子**：`on_close_request` 可否决关闭；`on_session_end` 是不可否决的
  最终通知；`on_background` / `on_foreground` 与 `on_suspend` / `on_resume` 分属
  两条独立状态轴；`on_shutdown` 在最终 Tick 和命令收尾之后恰好调用一次。
- **多窗口**：`Cx::window_id()` 返回稳定的 `WindowId`，`Cx::session()` 返回共享的
  `SessionHandle`。跨窗口业务状态、广播与焦点策略仍由应用自行协调。
- **错误**：`AppHost` 内部对消息循环设置有限轮次预算（例如初始化 64 轮）并断言
  唯一 ID；应用入口向调用方返回 `Result<(), String>`。应用可通过 `CxHandle`
  把后台失败作为消息送回 UI 线程处理。

**AppContext 边界**：当前不存在第二套全局 `AppContext`。`Cx<M>` 是每个窗口唯一
的应用上下文；`SessionHandle` 是显式的跨窗口会话句柄。避免再引入重复上下文系统，
否则消息/任务/关闭语义会出现两个事实源。

### 2.2 Session 层

会话类型位于 `crates/y901-runtime/src/session.rs`。

- **所有权**：`SessionHandle` 可克隆，可交给窗口线程、应用和协调线程；它只持有
  请求通道、稳定 ID 分配器、会话状态和共享事件队列，不拥有业务状态。
- **身份**：`WindowId`（非零 `u64`）在会话内单调分配且不复用，不是线程下标或
  `run_many` 的启动索引。
- **窗口管理**：`open` / `close` / `focus` / `update_window` / `quit` 都是请求，
  `Ok(())` 表示已入队而非平台结果；平台结果通过 `SessionEvent` 异步观察。
- **事件**：`SessionEvent` 队列容量为 256，满时丢弃最旧事件，并通过
  `dropped_events()` 暴露累计丢弃数。只应由单一路由点消费。
- **退出**：`close` 与 `quit` 都走可否决的 `Host::on_close_request`。`quit` 有
  世代号；当前世代的关闭否决先记录 `CloseVetoed` 再解除退出锁存，因此之后可以
  重新开窗。普通关闭或旧世代否决不影响当前 `quit`。
- **后端适配**：平台实现 `SessionSpawner`，由协调器在目标窗口线程调用
  `SessionWindowFactory`，得到该窗口自己的 `(Host, UiTree)`；窗口线程通过
  `WindowControlReceiver` 接收关闭/聚焦/属性更新/不可否决的 Abort。
- **错误**：同步提交失败使用 `SessionError`；窗口不存在、控制通道断开或平台
  聚焦/更新失败通过 `SessionEvent::*Failed` 报告。

会话不是业务状态容器，也不替应用做跨窗口广播或焦点策略。

### 2.3 Window 层

窗口层由 `PlatformRuntime`、`WindowBackend`、`Host` 与 `UiTree` 组成。

- **所有权**：每个窗口拥有自己的平台窗口（`HWND`/`XID`/canvas）、事件循环、
  `Host`、`UiTree`、渲染目标与 IME/光标状态。`Host` 与 `UiTree` 都不是 `Send`，
  必须在窗口线程内创建和销毁。
- **生命周期**：平台运行时创建窗口、注入 `Host` 与 `UiTree`、运行事件循环。
  `Frame` 顺序为：收集窗口/会话事件 → `Host::event` / `UiTree::dispatch` →
  处理命令 → `Host::idle` → 再处理命令 → 布局/主题/字体请求 → 渲染 →
  清理退出路径。
- **事件模型**：平台原始事件经 `translate` 转为统一 `UiEvent`；目标、捕获、冒泡、
  `StopPropagation` 与默认动作阻止由 `UiTree` 维护。指针捕获按 `PointerId` 管理；
  窗口失活、挂起、节点卸载或目标失效时通过 `pointer_capture_lost` 通知控件。
- **焦点与模态**：`UiTree` 维护焦点路径、Tab 顺序、焦点作用域、模态焦点限制、
  焦点恢复与 `:focus-visible` 来源。`focus_scope` 与 `Modal` 都限制背景焦点。
- **渲染与无障碍**：后端消费 `UiTree` 的布局、绘制层、裁剪与语义树；平台句柄与
  具体图形 API 不进入应用层。SoftBackend 是确定性几何 oracle，GPU 后端属于同一
  `RenderCtx`/绘制层契约的加速实现。
- **关闭与收尾**：正常关闭先完成本帧事件、命令与 `idle`，再询问
  `Host::on_close_request`；批准后执行最终 Tick、命令收尾与
  `Host::on_shutdown`，随后销毁窗口资源。`SessionEnd` 不可否决，`Abort` 与强制
  关闭绕过关闭审批但仍执行宿主收尾。

### 2.4 Task 层

任务类型位于 `crates/y901-runtime/src/task.rs`。

- **所有权**：`TaskRuntime` 拥有任务表、就绪队列、取消状态与结果槽；
  `TaskSpawner` 是跨线程提交句柄；`JoinHandle` 同时是可等待 Future 与取消句柄，
  丢弃句柄表示 detach 而非取消。
- **执行模式**：原生平台默认惰性工作线程轮询；`wasm32` 或无工作线程模式由 UI 线程
  在 `drive_ready` 中协作轮询，并通过宿主 `Waker` 请求下一帧。
- **UI 线程规则**：任务不能获得 `UiTree`、`Host` 或平台窗口句柄。任务更新界面必须
  通过 `CxHandle` 投递消息，或使用 `Waker` 唤醒事件循环；UI 状态只由 UI 线程修改。
- **取消与关闭**：`JoinHandle::cancel` 取消单个任务，`cancel_all` 取消活跃任务但
  保持运行时可用，`shutdown` 关闭运行时；已取消/关闭任务的 future 在下一次轮询
  边界被丢弃。任务 panic 被捕获为 `JoinError::Panicked`，不会杀死工作线程。
- **错误**：`JoinError::{Cancelled, Panicked, Shutdown}` 携带稳定 `TaskId`；关闭后
  新提交的任务立即以 `JoinError::Shutdown` 结束。

## 3. 线程与数据流

```text
后台线程 / 异步任务
    │ CxHandle::send / Waker::wake
    ▼
会话协调器（可选）
    │ WindowRequest / WindowControlAction
    ▼
窗口线程：Host + UiTree
    │ 布局、绘制命令、语义树
    ▼
平台后端（Win32 / X11 / Web）→ 屏幕
```

不可跨越的线程边界：

1. `Host`、`UiTree` 与控件对象不跨线程。
2. 应用闭包在窗口线程进入 `App::update` / `App::view`，背景任务只投递消息。
3. 平台窗口句柄不进入公共会话或应用 API。
4. 同一会话的 `SessionHandle` 可跨线程克隆，但事件队列只建议单消费者。

## 4. 平台能力差异

| 平台 | 单窗口运行 | `run_many` | 动态会话 | 说明 |
|---|---|---|---|---|
| Win32 | 支持 | 支持（每窗口线程） | 支持 | 参考平台；D3D11 与原生弹层/IME 接线 |
| X11 | 支持 | 支持 | 支持（实现存在） | 本机验证受运行环境限制，需真实 X11/Xvfb 复核 |
| Web/WASM | 支持单 canvas | 拒绝 | 明确返回 unsupported | 多个 canvas runtime 不属于同一会话 |
| 默认/其他 | 声明式错误入口 | 默认串行 | 返回 unsupported | 不伪装成支持 |

## 5. 当前边界

- 单个窗口内 `y901::app` 采用整树重建和控件状态迁移，不是增量 VDOM；重建时
  弹层关闭、进行中的 IME 组合被取消。
- `run_app_many` 与 `run_app_session` 不提供跨窗口共享状态、广播或焦点策略；
  需要时由应用用 `Arc<Mutex<_>>`、消息通道或自有协调层实现。
- `run_many` 的 `usize` 是启动索引；需要运行期稳定身份和动态增删窗口时使用
  `run_session` / `run_app_session`。
- Web 固定单 page/canvas；原生 Wayland 是 Linux 专用 opt-in 实验性后端（基础
  窗口/首帧/seat、UTF-8 文本剪贴板、机会式 `wp_cursor_shape_v1` 与客户端光标回退，
  其余平台服务未接入）；
  macOS 后端尚未实现。
- 真实 GPU 设备丢失、跨物理显示器 DPI、真实屏幕阅读器与跨平台手工验收不由单元
  测试替代，必须按平台单独记录。
