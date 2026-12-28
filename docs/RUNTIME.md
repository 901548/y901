# 运行时权威指南

> 版本基线 / Version baseline: `0.16.0`

> 事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）；`y901::app` 为实验性声明式应用层 v1。本文与
> [design/runtime-architecture.md](design/runtime-architecture.md) 保持一致，并按
> 当前 `y901-runtime` 与 `y901::app` 源码核对；两者冲突时以源码与平台状态文档
> [PLATFORMS.md](PLATFORMS.md) 为准。本文不表示已完成真实设备验收。

运行时负责窗口生命周期、事件循环、焦点/布局/渲染边界、会话路由与异步任务，
但不把平台句柄暴露给业务。

## 1. 四层模型

```text
Application   y901::app（App / Element / Cx / AppHost）
    │  业务状态、消息、命令、任务、生命周期钩子
    ▼
Session       y901_runtime::session（WindowId / SessionHandle / SessionEvent）
    │  动态窗口集合、请求路由、退出协调
    ▼
Window        PlatformRuntime / WindowBackend / Host / UiTree
    │  平台窗口、事件循环、焦点/捕获、布局、合成、渲染、无障碍
    ▼
Task          y901_runtime::task（TaskRuntime / TaskSpawner / JoinHandle）
       Future 轮询、取消、跨线程唤醒与消息边界
```

各层可独立使用：retained-mode 应用可直接使用 `Host + UiTree + PlatformRuntime`；
声明式应用使用 `App/Cx/Element`；任务层可独立用于后台 Future。

## 2. 各层职责与公开 API

### 2.1 Application 层（`y901::app`）

入口类型为 `App`、`Cx<M>`、`Element<M>` 与 `AppHost<A>`，位于
[y901/src/app/mod.rs](../crates/y901/src/app/mod.rs)。

- **所有权**：每个窗口一个独立 `App`、`Cx` 与 `AppHost`；消息队列、命令注册表与
  `TaskRuntime` 属于 `AppHost`，不跨窗口共享。
- **App 钩子**：`init`、`update`、`view`、`on_close_request`（可否决）、
  `on_session_end`（不可否决）、`on_background` / `on_foreground`、
  `on_suspend` / `on_resume`、`on_shutdown(ShutdownReason)`。
- **Cx 能力**：`window_id`、`session`、`handle`、`spawn`、`task_spawner`、
  `cancel_all_tasks`、`active_tasks`、`request_redraw`、`request_exit`、`focus`、
  `clear_focus`、`set_theme`、`send`、`send_without_redraw`。
- **`CxHandle`**：可跨线程投递消息；队列容量 4096，每帧 `Host::idle` 预算 1024，
  满时 drop-newest，`dropped()` 返回累计丢弃数。后台任务通过它回到 UI 线程修改状态。
- **初始化约束**：`AppHost::try_new` / `try_new_in_session` 通过 `AppError`
  报告初始化消息超过 64 轮、重复节点 id、重复命令名或多个自定义命令回退；
  `AppHost::new*` 保留兼容 panic 外壳。运行期重建失败保留旧树并通过
  `AppHost::take_error()` 报告。`on_close_request` 否决后 `AppHost` 会同步 pump
  重建，使确认对话框可立即显示。
- **错误入口**：`run_app*` 返回 `Result<(), String>`；`run_app` 会把首帧前的
  `AppError` 转成 `Err(String)`。`wasm32` 上 `run_app` 安装树与 rAF 后立即返回，
  其他多窗口入口直接返回单 canvas 错误。

### 2.2 Session 层（`y901_runtime::session`）

定义于 [y901-runtime/src/session.rs](../crates/y901-runtime/src/session.rs)：

- **身份**：`WindowId` 为非零 `u64`，会话内单调分配且不复用；不是线程下标、`run_many`
  索引或平台句柄。
- **请求**：`SessionHandle::open` / `close` / `focus` / `set_window_state` /
  `update_window` / `quit`。`Ok(())` 通常表示请求已入队，平台结果通过
  `SessionEvent` 异步观察。`set_window_state` 只接受
  `WindowState::{Normal, Minimized, Maximized}`；后端不支持时以
  `WindowStateFailed` 异步报告，不伪造成功。
- **事件**：`Ended`、`CloseVetoed`、`Opened`、`OpenFailed`、`Closed`、`CloseFailed`、
  `FocusFailed`、`WindowStateFailed`、`WindowUpdateFailed`。队列容量 256，满时丢最旧；`dropped_events()`
  暴露累计丢弃数，建议只由单一协调点 `drain_events()`。
- **更新一致性**：`update_window` 同步校验“已确认状态 + pending 投影”；平台失败时
  丢弃对应 pending 更新，使投影回退到最近 confirmed 快照，但不会自动回滚平台已部分
  生效的状态。
- **退出**：`close` / `quit` 都向目标窗口发送可被 `Host::on_close_request` 否决的
  关闭请求。`quit` 有世代号；当前世代被否决时先记录 `CloseVetoed` 再解除退出锁存，
  之后可重新开窗；处理到否决前的新 `open` 以 `OpenFailed` 拒绝。
- **所有权**：会话不拥有业务状态，不提供跨窗口广播或焦点策略。

### 2.3 Window 层（`PlatformRuntime` / `Host` / `WindowBackend` / `UiTree`）

`Host` 定义在 [y901-runtime/src/lib.rs](../crates/y901-runtime/src/lib.rs)，
`WindowBackend` 定义在 [y901-runtime/src/window.rs](../crates/y901-runtime/src/window.rs)。

`Host` 主要回调：

- `idle`、`event`、`command`；
- `on_close_request`（默认批准）、`take_exit_request`；强制终止使用
  `WindowBackend::take_forced_close` 或 `wait_events == None`，不经过 Host；
- `on_session_end`（不可否决）、`on_lifecycle`、`on_shutdown`；
- `take_theme_request`、`take_font_request`、`take_snapshot_request`、`on_snapshot`；
- `ime_position`（默认取 `UiTree` 的 IME 锚点）。

`PlatformRuntime` 主要入口：

- `run`：单窗口，阻塞至正常关闭或错误（Web 为安装 rAF 后快速返回）；
- `run_many`：启动期固定多窗口；工厂索引只用于启动与错误定位；Win32/X11 并行，
  默认实现串行；
- `run_session`：动态会话；Win32/X11 支持，Web 与默认实现返回 unsupported；
  旧 Win32/X11 `run_session(Vec::new())` 立即 `Ok(())` 且不调用工厂；
- `run_session_with_handle`：支持空 `initial` 与 `on_ready(SessionHandle)`；回调内不得
  等待 `SessionEvent`，空会话必须同步 `open` 或 `quit`。

`WindowBackend` 关键点：

- `wait_events` 返回 `None` 表示不可恢复终止，不能复用为可否决关闭；
- `take_forced_close` 表示不可否决终止，runtime 不询问 `on_close_request`、不再走
  平台渲染；
- `render` 返回 `Skipped` / `Presented` / `RetryScheduled`；可恢复上屏失败由
  `RetryScheduled` 交给循环退避重试；
- `after_event`、`after_frame`、`after_present`、`refresh_a11y` 把平台特有能力放在
  后端，不污染通用循环；
- `set_fullscreen`、`set_font`、`request_focus`、`apply_window_attributes` 是可缺省
  能力，默认返回不支持或 no-op。

`Host` 与 `UiTree` 都不是 `Send`，必须在窗口线程创建/销毁。Win32、X11、Web 的
平台句柄只存在于后端内部。

### 2.4 Task 层（`y901_runtime::task`）

定义于 [y901-runtime/src/task.rs](../crates/y901-runtime/src/task.rs)：

- `TaskRuntime` 拥有任务表、就绪队列、取消状态和结果槽；`TaskSpawner` 可克隆并跨线程
  提交；`JoinHandle` 同时是可等待 Future 与取消句柄。
- 原生平台默认惰性工作线程，最多 4 个（按可用并行度在 `1..=4` 间取值）；`wasm32`
  或无 worker 模式为协作模式，需宿主周期性 `drive_ready(budget)` 并通过宿主 Waker
  请求下一帧。
- 丢弃 `JoinHandle` 是 detach，不是取消；`cancel` 请求取消单个任务，`cancel_all`
  保留运行时可用，`shutdown` 关闭运行时。
- 取消在下次轮询边界生效，不能抢占正在 `poll` 的 Future；关闭后新任务立即以
  `JoinError::Shutdown` 结束；任务 panic 被捕获为 `JoinError::Panicked`，不杀死工作
  线程。
- 任务不能获得 `UiTree`、`Host` 或平台句柄；更新 UI 必须通过 `CxHandle` 投递消息
  或使用 Waker，由 UI 线程统一修改状态。

## 3. 事件与帧顺序

`frame_step` / `frame_step_with_stats` 的当前顺序（与设计文档一致）：

1. `tree.begin_frame()`；IME 事件按后端 epoch 过滤迟到组字；
2. 处理本批事件：
   - `RawEvent::Close` 合并为本帧一次关闭意图；
   - `RawEvent::SessionEnd` 记录为不可否决会话结束；
   - `RawEvent::Lifecycle` 直接交 `Host::on_lifecycle`；
   - `RawEvent::Window` 直接交 `Host::on_window_event`（移动/状态/缩放，见 4.4）；
   - `RawEvent::Resize` 标记需要重排；
   - 其余事件经 `translate` 后先 `Host::event`，未处理再 `tree.dispatch`；
   - 每条普通事件后调用 `window.after_event`（焦点变化时推进 IME 世代等）；
3. `drain_commands_to_host`（最多 8 轮）→ `Host::idle`；
4. `tree.tick_animations(dt)` → 再 `drain_commands_to_host`；
5. 处理强制关闭、`SessionEnd`、`take_exit_request` 与 `on_close_request`；
6. `Host::take_theme_request` / `take_system_theme_update` → `window.set_theme`；
   成功则 `tree.invalidate_all()`、标记本帧需要重排，失败仅记录日志；
7. 如需要（含刚切换主题），`window.relayout(tree)`——布局缓存身份包含
   `ThemeTokens`，因此切题后的控件几何会在同一帧更新；
8. `window.after_frame`；
9. `window.render`；
10. `window.after_present`；
11. 结束帧并决定继续/退出。

空闲时每 500ms（`A11Y_REFRESH`）且本帧未上屏时会调用 `window.refresh_a11y`，以便
后来启动的读屏器仍能获取语义树。动画/Tick 与等待超时由运行时统一计算，不依赖各
后端各自节流。

## 4. 关闭、挂起与收尾

### 4.1 正常关闭

平台 `RawEvent::Close` 或 `Host::take_exit_request()` 合并为一次关闭意图；同批事件、
命令、`idle` 与动画完成后才询问 `Host::on_close_request`。返回 `true` 批准，继续完成
本帧布局/主题/`after_frame`/渲染/`after_present`，然后执行确定性收尾并退出；
返回 `false` 保持窗口、Host、UiTree 原状。

### 4.2 不可否决路径

- `SessionEnd`：平台已确认会话结束，不询问 `on_close_request`；先
  `Host::on_session_end`，再处理命令并执行确定性收尾，返回 `forced_close=true`。
- 强制关闭：`wait_events == None` 或 `take_forced_close()`，跳过平台渲染钩子，但仍
  执行最终 Tick/命令收尾。
- 会话 `Abort`：不调用 `on_close_request`，不是平台 `SessionEnd`，不产生
  `CloseVetoed`；拒绝未执行的属性更新/聚焦请求后收尾。

确定性收尾统一为：`drain_commands_to_host` → 最终 `UiEvent::Tick` →
`drain_commands_to_host` → `Host::on_shutdown`。`TerminationOnce` 保证同一循环内只执行
一次；关闭获批、会话结束、强制关闭、Abort 与 panic 恢复共享该保证。

### 4.3 挂起/恢复与前后台

`LifecycleEvent::Activated` / `Deactivated` 与 `Suspended` / `Resumed` 是两条独立轴；
窗口可以失活但未挂起，也可以在前台时被系统挂起后恢复。`Deactivated` / `Suspended`
会通知控件 `pointer_capture_lost`。`App` 对应钩子为 `on_background` /
`on_foreground` 与 `on_suspend` / `on_resume`。

平台来源均按轴独立去重：

| 平台 | Active 轴 | Suspended 轴 |
|---|---|---|
| Win32 | `WM_ACTIVATEAPP` / 前台窗口归属 | `WM_POWERBROADCAST` 的 `PBT_APMSUSPEND` 与恢复 |
| X11 | `FocusIn` / `FocusOut` + input focus 复查 | `WM_STATE = Iconic`（最小化）与离开最小化 |
| Wayland | `xdg_toplevel.configure` 的 `activated` | `xdg_toplevel.configure` 的 `suspended` |
| Web | window focus / blur | `visibilitychange` |

X11 没有跨桌面一致的“系统挂起”信号，因此把权威的窗口最小化（`WM_STATE =
IconicState`）投影为 `Suspended`；恢复/最大化/普通状态投影为 `Resumed`。该来源
只表示窗口对用户不可见，不声称系统电源挂起；真实桌面多窗口管理器时序仍为
**NOT VERIFIED**。

### 4.4 窗口几何与状态事件

`RawEvent::Window` 不经过 `translate`，也不进入 `UiTree` 的命中/捕获/冒泡链；它直接交给
`Host::on_window_event`（`App` 层对应 `App::on_window_event`）。四种事件：

- `WindowEvent::Moved { x, y }`：**客户区**左上角，屏幕坐标、物理像素；
- `WindowEvent::StateChanged(WindowState::{Normal, Minimized, Maximized})`：只描述
  操作系统窗口状态，不是控件可见性；
- `WindowEvent::DisplayChanged`：显示器拓扑/分辨率/工作区可能变化，不携带快照；
  后端不保证一次物理变化只产生一条事件，应用应去抖并在下一次布局时自行查询；
- `WindowEvent::ScaleChanged(scale)`：`1.0` = 96 DPI。只有字体引擎与软后端都已按新
  scale 生效后才上报；重建失败时不上报（不谎报）。

平台来源与去重：

| 平台 | Moved | StateChanged | DisplayChanged | ScaleChanged |
|---|---|---|---|---|
| Win32 | `WM_MOVE`（坐标去重） | `WM_SIZE` 的 `SIZE_*`（状态去重） | `WM_DISPLAYCHANGE`（触发整窗重绘） | `WM_DPICHANGED` 消费成功 |
| X11 | 帧边界 `TranslateCoordinates` | `WM_STATE` + `_NET_WM_STATE`（`PropertyNotify`/映射变化触发复查） | 不伪造（RandR 变化当前不投影） | 缩放提交成功 |
| Web | 不伪造（浏览器不提供窗口坐标） | 不伪造 | 不伪造 | `devicePixelRatio` 变化且引擎重建成功 |

注意 X11 没有“窗口被最小化”的专用事件；`WM_STATE = IconicState` 才是权威信号，
`UnmapNotify` 只触发一次帧边界复查，不直接推断状态。重复的同一坐标/同一状态会被
去重，避免拖动缩放期间刷出成百上千条事件。

### 4.5 会话结束查询

`SessionEndGuard` 用于平台同步询问“能否结束当前登录会话”的路径（当前 Win32
`WM_QUERYENDSESSION`）。回调运行在 GUI 消息路径中，必须快速返回，不得弹模态框或
重入消息泵；回调 panic 捕获后按否决处理，但关键关机不可被应用阻止。X11/Web 当前
不会产生该查询。

## 5. 主题、字体与快照请求

| 请求 | 当前消费路径 | 说明 |
|---|---|---|
| 主题 | runtime 每帧消费 `Host::take_theme_request` 并调用 `window.set_theme` | 平台通用；成功全树失效并在同帧布局前重排，失败只记日志 |
| 系统主题跟随 | runtime 每帧调用 `WindowBackend::take_system_theme_update`（默认 `None`） | 仅 `Options::theme_mode(ThemeMode::System)` 窗口；与应用显式请求同帧时应用优先 |
| 字体 | 启动期 `Options::font` 通用；运行期 `Host::take_font_request` 由 Win32 与 X11 `after_frame` 消费 | X11 真机运行仍为 **NOT VERIFIED**；Web 无对应运行期消费路径 |
| 快照 | `Host::take_snapshot_request` / `on_snapshot` 契约存在；当前主要 Win32 路径消费与回传 | 不能当作所有后端统一的现成能力 |

`system_theme()` 探测仍是快照（Win32 注册表/高对比度、X11 环境变量与 XSettings
主题名、Web 媒体查询）。显式选择 `Options::theme_mode(ThemeMode::System)` 后，
后端才监听/轮询平台信号；成功应用时 runtime 全树失效、同帧重排并调用
`Host::on_system_theme_changed`。`Cx::set_theme` 只写一次性请求，不触发重建或
唤醒；没有 `Cx::set_font` API。

## 6. 错误边界与 panic 收尾

- 帧循环对单帧工作使用 `catch_unwind`；Host/后端 panic 时先 `tree.end_frame()` 并执行
  确定性收尾，再恢复原始 panic；收尾自身再次 panic 会被吞掉以避免二次 panic abort。
- `window.render` 返回致命错误时同样先执行收尾，再向调用方返回错误。
- `AppHost` 对初始化消息轮次与重复节点 id 进行硬断言；这些是编程错误边界，不会静默
  丢弃状态。
- 平台/会话回调中的 panic 不会穿越 `extern "system"` 边界；`SessionEndGuard` 按否决
  处理，属性更新回调 panic 记失败后继续由帧边界收尾。
- Web 的 `WasmRuntime::run` 不阻塞页面线程；运行时由浏览器 rAF 驱动。

## 7. 未验证项与边界

- Windows 真实硬件 GPU/设备丢失、跨显示器 DPI 与 Narrator/UIA 本轮未验证
  （**NOT VERIFIED**）。
- Linux 真实 X11、Orca/AT-SPI、多屏 DPI 与真实输入法本轮未验证
  （**NOT VERIFIED**）；默认 Linux 路径仍是 X11/XWayland。原生 Wayland 是 opt-in
  实验性后端，已接入私有 XKB keymap/dead-key Compose 与 German Weston 冒烟，
  但完整 IME、非 Latin 布局、真实桌面多布局切换与 UTF-8 文本剪贴板之外的平台服务
  仍有明确缺口；指针光标已接入机会式 `wp_cursor_shape_v1`，协议缺失时回退客户端
  Xcursor 主题与六种内置形状，但支持该协议的真实 compositor 路径、真实桌面主题
  视觉与高 DPI/fractional 渲染未验证。
- Web 当前浏览器、IME、WebGL2 上下文丢失恢复与读屏器本轮未验证
  （**NOT VERIFIED**）。
- macOS 后端未实现；`system_theme()` 为快照，实时跟随是
  `Options::theme_mode(ThemeMode::System)` 的 opt-in 能力且只覆盖内置主题；
  原生 AccessKit 已映射文本 selection/caret，Web 只读 ARIA 镜像不复制选区；
  Win32 文件对话框与 WinRT Toast 通知已有自动化配置测试，但真实交互/显示
  （Toast 需注册 AUMID）仍为手工验收项。
- 历史 `v0.14.0` 的设备、读屏器或手工验收证据不能冒充当前 `0.16.0` 发布版本的
  验收结果。

相关文档：[design/runtime-architecture.md](design/runtime-architecture.md)、
[WINDOW_GUIDE.md](WINDOW_GUIDE.md)、[BACKEND_GUIDE.md](BACKEND_GUIDE.md)、
[ACCESSIBILITY.md](ACCESSIBILITY.md)、[APP_LAYER.md](APP_LAYER.md)、
[PLATFORMS.md](PLATFORMS.md)、[STATUS.md](STATUS.md)。
