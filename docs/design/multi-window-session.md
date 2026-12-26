# 多窗口应用会话设计（0.13 M2）

> 归档说明：本文是实现与验证设计记录；文中 `tests/`、`scripts/` 与设备证据路径
> 指向 Git 标签 `v0.14.0`，当前 `main` 只保留最小守卫。

> 状态（2026-12-09）：**核心契约、Win32/X11 动态生命周期与聚焦已验证；
> Win32 焦点/IME/原生弹层 DPI 隔离、X11 grab/XID/root children 已补真实平台
> 回归；干净树候选 `de38732` 的 Windows 完整门禁与 Linux 15/15 步验收均已
> 通过。示例人工外观、真实硬件输入法/DPI 与跨窗口拖放 payload 仍待完成**。
> `WindowId`、`SessionHandle`、请求/事件/错误类型、会话协调器、
> `run_loop_with_session` 已进入 `y901-runtime` 工作树；Win32/X11 均已有
> `run_session` / `run_session_with_handle` / `request_focus` 与平台会话测试，
> `multi_window` 已改为会话示例，Web 已明确返回 unsupported。0.14 M3 新增
> 空 initial 会话入口和 `Ended` / `CloseVetoed` / 丢事件计数；旧
> Win32/X11 的 `run_session(Vec::new())` 仍保持 no-op。Win32 空 initial 真窗契约测试已通过，
> X11 新入口已接线并通过测试目标编译，尚未在本机 X11 会话复验。Win32 真窗口动态生命周期、
> `native_popup_win32` 24 条真实窗口用例、X11 Xvfb 动态开关/聚焦/20 轮循环、
> `real_window` 72 条用例均已实测通过；Linux 全量 2126/44/269、15/15 步
> `EXIT_0`、`SKIP_COUNT=0`，Windows 完整门禁 2191/101/269，两份证据均绑定
> `HEAD=de38732` / `WORKTREE_DIRTY=0`。跨窗口拖放只有平台级语义，没有进程内
> payload，详见 §10。
>
> 当前 `main` 只保留实现与设计记录；本文引用的 GitHub 门禁、平台测试和
> `multi_window` 示例均随 `v0.14.0` 归档。
>
> 权威定义：
> [`session.rs`](../../crates/y901-runtime/src/session.rs) 与
> [`PlatformRuntime::run_session`](../../crates/y901-runtime/src/lib.rs) /
> [`run_session_with_handle`](../../crates/y901-runtime/src/lib.rs)。

## 1. 目标与边界

应用会话解决的是**窗口生命周期与路由**，不是业务状态容器：

- 应用可以在会话运行期请求开窗、关窗、聚焦和退出；
- 每个窗口继续拥有自己的 `Host` 与 `UiTree`；
- 平台句柄（`HWND`、`XID`、canvas）不进入会话 API；
- 跨窗口业务通信、共享模型、命令广播由应用层自行定义；
- Web 不把多个 canvas runtime 伪装成同一个多窗口会话。

本文描述平台无关契约。具体平台如何创建窗口、如何把原生关闭事件映射为
可否决的 `RawEvent::Close`，由后端实现。

## 2. 窗口身份

`WindowId` 是应用会话内的稳定身份：

```rust
pub struct WindowId(u64);
```

- 从 `1` 开始单调分配，`0` 保留为“无窗口”，`WindowId::from_raw(0)` 返回
  `None`；
- 同一会话内不复用；窗口关闭后，其 id 不会分配给后续窗口；
- id 不是线程下标，也不是 `run_many` 的工厂索引；
- id 不暴露平台句柄。`get()` 只供日志、持久化和诊断使用，组件不应依赖原始值
  做窗口路由；
- 工厂执行顺序、线程启动顺序与 id 顺序不构成跨窗口初始化协议。

## 3. `SessionHandle` 请求模型

`SessionHandle` 可克隆，窗口线程和应用协调点都可以保存它。应用通常只通过
以下方法提交请求：

| 方法 | 请求 | 立即结果 | 后续观察 |
|---|---|---|---|
| `open(options)` | `WindowRequest::Open { id, options: Box<Options> }` | 返回新分配的 `WindowId`，只表示请求已入队 | `SessionEvent::Opened` 或 `SessionEvent::OpenFailed` |
| `close(id)` | `WindowRequest::Close(id)` | `Ok(())` 表示请求已入队；重复调用不额外报错，但可能重复提交关闭副作用，不是完整幂等 | 成功送达后目标窗口最终以 `SessionEvent::Closed` 结束，Host 可否决；未送达时产生 `SessionEvent::CloseFailed` |
| `focus(id)` | `WindowRequest::Focus(id)` | `Ok(())` 表示请求已入队 | 成功由平台/WM 决定；请求未送达或平台聚焦 API 失败时出现 `SessionEvent::FocusFailed` |
| `set_window_state(id, state)` | `WindowRequest::SetState { id, state }` | `Ok(())` 只表示请求已入队；`state` 只接受 `WindowState::{Normal, Minimized, Maximized}` | 平台应用成功不额外发事件（操作系统随后产生 `WindowEvent::StateChanged`）；未送达、后端不支持或平台应用失败时产生 `SessionEvent::WindowStateFailed` |
| `update_window(id, attributes)` | `WindowRequest::Update { id, attributes, token }` | 参数和“已确认 + pending”投影会在同步阶段校验；`Ok(())` 只表示请求已入队 | 平台成功后推进该 token 的 pending；失败时回滚对应 pending 并产生 `SessionEvent::WindowUpdateFailed` |
| `quit()` | `WindowRequest::Quit` | `Ok(())` 表示请求已入队 | 对所有当前窗口发送关闭请求；不是强制终止 |
| `drain_events()` | — | 取走共享事件队列 | 只应由一个协调点调用 |

`WindowRequest` 是公开枚举，保留给日志、测试和后续路由层复用；应用不应手工
构造 `Open` 的 `id`，应调用 `SessionHandle::open`。

`open` 的关键点是**请求与建窗结果分离**：

1. 会话先分配稳定 id；
2. 请求进入协调器通道；
3. 后端创建平台窗口并启动窗口线程；
4. 成功记录 `Opened`，失败记录 `OpenFailed`。

因此调用方拿到 id 后不能假设窗口已经可见或已经开始跑首帧。

## 4. 事件与错误

### 4.1 同步错误

`SessionError` 表示请求提交阶段的失败：

| 错误 | 含义 |
|---|---|
| `Closed` | 会话已经退出，请求通道关闭 |
| `InvalidWindow(WindowId)` | 窗口 id 不可用，例如 id 空间耗尽 |
| `Unsupported` | 当前后端没有运行期窗口管理能力；`run_session` 默认实现和 Web 使用该语义 |

`focus` 传入不存在的 id 通常不会同步报错，而是在协调器检查后产生
`FocusFailed`；这样才能保持“请求通道先接受、目标窗口状态后裁决”的模型。

### 4.2 生命周期事件

`SessionEvent` 进入 `SessionHandle` 的共享队列：

| 事件 | 含义 |
|---|---|
| `Opened { id }` | 后端已接受并启动窗口线程；不保证首帧已经提交 |
| `OpenFailed { id, error }` | 创建平台窗口或启动线程前失败，也用于会话正在退出时拒绝新开窗 |
| `Closed { id, error }` | 窗口线程结束；`error = None` 表示正常关闭，`Some` 表示平台或宿主错误 |
| `CloseFailed { id, error }` | 关闭请求没有送达：窗口不存在/已关闭，或控制接收端已断开 |
| `FocusFailed { id, error }` | 聚焦请求失败：窗口已不存在、控制通道已关闭，或平台聚焦 API 返回错误 |
| `WindowStateFailed { id, state, error }` | 状态切换请求未送达、后端不支持运行期状态切换，或平台应用后验证失败；`state` 是未成功应用的目标状态 |
| `WindowUpdateFailed { id, error }` | 窗口属性更新未送达或平台应用失败；对应 pending 会话快照会回滚，不自动回滚已经部分生效的平台状态 |
| `CloseVetoed { id }` | Host 否决了关闭请求；窗口仍保持存活 |
| `Ended { error }` | 所有窗口线程 join 后会话恰好记录一次；`error = None` 表示正常结束 |

事件队列有三个明确约束：

- 容量为 `256`，满时丢弃最旧事件；
- 累计丢弃数量通过 `SessionHandle::dropped_events()` 查询，不会把缺口伪装成完整事件流；
- 事件是共享队列，不是每个窗口的事件流。多个消费者同时 `drain_events`
  会互相漏掉事件，应用应只在一个协调点消费。

`FocusFailed` 同时覆盖两类失败：控制动作没有送到目标窗口线程，以及窗口线程
调用 `WindowBackend::request_focus` 后平台返回错误。即使平台 API 返回成功，
窗口管理器仍可能因用户正在操作其他应用或前台锁策略而不授予焦点；这种
“已请求但未保证”的语义不会伪装成更强的跨平台承诺。

## 5. 后端责任

后端通过 `SessionSpawner::spawn_session_window` 接入会话协调器：

1. 为目标 `WindowId` 创建平台窗口；
2. 在**目标窗口线程内**调用一次 `SessionWindowFactory`，取得该窗口自己的
   `(Host, UiTree)`；
3. 使用 `WindowControlReceiver` 接收 `Close` / `Focus` /
   `ApplyWindowAttributes { attributes, token }` / 内部 `Abort` 动作，并注册
   waker，使协调器能打断阻塞等待；属性动作成功后调用
   `record_window_update_success(token)`，失败调用
   `record_window_update_failure_with_token(token, error)`，不能丢弃 token；
   `Abort` 不可否决、不调用
   `Host::on_close_request`、不是平台 `SessionEnd`、不产生 `CloseVetoed`，用于
   callback panic 或协调器强制收尾；
4. 用 `run_loop_with_session`（有桌面诊断时用 debug 版本）运行窗口循环；普通
   `run_loop` 不消费会话控制动作；
5. 线程结束（包括 panic 路径）时恰好调用一次 `on_exit`，让协调器观察到
   `Closed`；
6. 把窗口/平台错误回传给协调器，最终聚合到 `run_session` 的 `Err`。

工厂必须在窗口线程内执行，因为 `Host` 与 `UiTree` 都不是 `Send`。后端不得
把 `HWND`、`XID`、canvas 或线程句柄放入公开会话类型。

## 6. Win32 / X11 / Web 行为差异

下表区分**契约要求**与**当前工作树状态**：

| 平台 | 契约要求 | 当前状态（2026-12-09） |
|---|---|---|
| Win32 | 每个窗口独立 HWND/线程；关闭请求复用 `WM_CLOSE -> RawEvent::Close` 的可否决路径；聚焦只做平台请求 | `session_runtime` 2 passed；`native_popup_win32` **24 passed**（含双窗口会话聚焦、旧弹层迟到 IME END、弹层自身 `WM_DPICHANGED`）；会话聚焦优先当前可聚焦弹层，IME 按来源 HWND + epoch 隔离，弹层 DPI 在渲染阶段提交 |
| X11 | 每个窗口自带 X11 connection；关闭请求复用 `WM_DELETE_WINDOW -> ClientMessage -> RawEvent::Close`；聚焦请求由 WM/EWMH 决定 | `real_window` **72 passed / 2 ignored**，`session_runtime --ignored` **3 passed**；20 轮 open/close 每轮验证主窗 + 原生弹层 XID、root children 回基线、grab 可用性；主 grab 释放改为帧边界 Ungrab+Sync，冲突解除后按退避恢复 |
| Web | 单 page/canvas，多窗口会话明确返回 unsupported，不静默退化为单窗口 | `WasmRuntime::run_session` 已返回明确错误；多个 `create_runtime_on` 实例不是同一个会话 |

Win32 与 X11 的平台细节仍以现有原生弹层和窗口生命周期实现为准；M2 只要求把
它们接到统一的会话请求/事件模型，不重写平台消息循环。

## 7. 关闭可否决语义

`SessionHandle::close` 和 `SessionHandle::quit` 都是**关闭请求**，不是强杀：

1. 协调器向目标窗口发送 `WindowControlAction::Close`；
2. 窗口循环把动作转成 `RawEvent::Close`；
3. 运行时沿用现有 `Host::on_close_request` 协议；
4. 返回 `true` 才结束该窗口，返回 `false` 则窗口、Host 与 `UiTree` 保持存活；
5. 最后一个窗口批准关闭后，协调器等待所有窗口线程退出并返回。

因此：

- 关闭确认框、未保存文档拦截等应用逻辑可以直接复用 `on_close_request`；
- `quit()` 只是对所有当前窗口发出关闭请求，任一窗口仍可否决；
- `quit()` 会进入“会话正在退出”状态，在处理到当前 quit 世代的关闭请求前，新
  `open` 以 `OpenFailed` 拒绝；
- 若某个窗口否决当前 quit 世代，协调器先记录 `CloseVetoed`，再解除 quit 锁存；
  之后的新 `open` 可以正常创建窗口；
- 普通单窗口 `close` 的否决、或旧 quit 世代的迟到否决，都不解除当前 quit 锁存；
- 平台不可恢复的强制终止不经过 `on_close_request`，也不属于会话可否决语义。

## 8. 初始空列表语义

两个入口的空 `initial` 语义不同：

- Win32/X11 的旧 `run_session`（及其底层 `run_with_spawner`）：`initial` 为空时
  立即返回 `Ok(())`，不调用窗口工厂，也不创建可用的 `SessionHandle`；这是
  Win32/X11 的兼容行为。
- `PlatformRuntime::run_session_with_handle`：即使 `initial` 为空也进入会话循环，
  并在初始窗口请求提交后调用一次 `on_ready(SessionHandle)`。回调内只能同步
  提交请求，**禁止等待 `Opened` / `OpenFailed` 等事件**：协调器此时阻塞在回调
  里，`open` 后等待 `Opened` 会自锁。空 `initial` 的回调必须同步提交 `open`
  或 `quit`；若回调不提交任何请求，协调器会在回调返回后关闭 open gate、排空
  已排队请求（没有则立即正常结束），不会留下一个不可用的空会话。不能依赖
  另一个线程异步 open 来保活；回调拿到的初始窗口请求结果仍通过事件异步观察。

## 9. 与 `run_many` 的区别

| 维度 | `run_many` | `run_session` |
|---|---|---|
| 窗口身份 | 工厂参数的 `usize` 索引 | 会话分配的 `WindowId` |
| 窗口集合 | 启动时固定的 `Vec<Options>` | 初始列表 + 运行期 `open` / `close` |
| 工厂签名 | `FnMut(usize) -> (Host, UiTree)` | `FnMut(WindowId, Options, SessionHandle) -> (Host, UiTree)` |
| 窗口级请求 | 无统一 API | `open`、`close`、`focus`、`quit` |
| 关闭裁决 | 各自窗口的现有关闭路径 | 统一转成可否决的 `RawEvent::Close` |
| 结束条件 | 启动的窗口全部结束 | 当前存活窗口全部结束 |
| 身份稳定性 | 索引只在启动枚举中有意义 | id 在会话内稳定且不复用 |

两者都保持“一个窗口一个 `Host`、一个 `UiTree`、一条窗口线程”的隔离模型。
`run_session` 不替应用提供跨窗口焦点策略、共享状态或命令广播。

## 10. 已知边界

- **工厂调用顺序**：工厂在目标窗口线程内调用，但多个窗口的调用先后由后端线程
  调度决定；共享初始化不能假设按 `WindowId` 顺序发生。
- **焦点由 WM 决定**：`Focus` 只是请求。窗口可能被用户正在操作的其他应用、
  窗口管理器策略或平台前台锁拒绝；`FocusFailed` 覆盖请求未送达和平台聚焦
  API 错误，但不把“平台接受请求”升级为“WM 一定授予焦点”。
- **事件消费**：共享队列有界且丢最旧事件；应用应只在一个协调点 drain。
- **异步开窗**：`open` 返回 id 不等于窗口创建成功；需要等待 `Opened` /
  `OpenFailed`。
- **会话句柄生命周期**：`SessionHandle` 只在对应会话运行期间有效；会话结束后
  请求返回 `Closed`，不能跨会话复用。
- **退出中的会话**：`quit` 发起后、处理到否决结果前，新开窗以 `OpenFailed`
  拒绝；若当前 quit 世代被任一窗口否决，锁存解除并允许后续开窗；若未被否决，
  锁存保持到所有窗口结束。
- **线程退出信号**：后端必须保证 `on_exit` 恰好调用一次；否则协调器无法可靠
  判断最后一个窗口是否退出。
- **Web**：不支持运行期多窗口会话；多个 canvas runtime 不是同一会话。
- **跨窗口拖放**：Win32 现有拖放是 HWND 级 `WM_DROPFILES`，X11 是每窗口
  XDND；会话层没有进程内跨窗口 payload。应用若要“把 A 窗口的条目拖到 B
  窗口”，必须自己维护共享模型/命令，或走操作系统拖放目标；这不是当前
  `SessionHandle` 的职责，也不会伪装成已支持。
- **焦点前台限制**：Win32 `request_focus` 仍要求 `SetForegroundWindow`
  成功；系统前台锁拒绝时产生 `FocusFailed`。聚焦弹层时优先当前
  `keyboard_focused` 的原生表面，而不是无条件 `SetFocus(main)`。
- **IME 证据边界**：Win32 新测试用合成 `WM_IME_*` 消息验证来源/世代与迟到
  消息隔离，没有覆盖真实输入法候选窗、真实组字串或不同 UI 线程交错。
   A→B→A 快速切焦后，若旧 HWND 的迟到消息晚于新焦点上的新 START 到达，
   HWND+epoch 无法仅凭消息本身区分新旧世代；当前依赖 Windows 消息队列顺序，
   这是已知残余风险，不把它写成绝对隔离。
- **DPI 证据边界**：Win32 新测试用合成 `WM_DPICHANGED` 和 forced-soft
  路径验证弹层自身 scale/字体刷新，几何仍由 `UiTree` layer rect 单一所有；D3D 跨物理显示器、真实 DPI 迁移
  仍需硬件环境验证。X11 只报告平台可用的 DPI 信息，不虚构每显示器协议。
  弹层因外部销毁/重建而重新创建时仍按 owner 当前 scale 初始化；跨显示器后
  重建会回到 owner scale，完整“每弹层 DPI 继承”留待后续版本。
- **示例验收**：`multi_window` 的 API 路径已由会话测试覆盖，但“三窗口、
  关闭中间偏好、运行期新建/关闭、F1/F2、Ctrl+Q 否决”的人工外观走查仍
  未替代自动化测试；示例源码只保存在 `v0.14.0`。
- **当前实现拆分**：核心会话契约与 Win32/X11 接线仍在当前树；隔离回归和
  `multi_window` 示例已归档。历史测试通过不等于当前真实输入法、跨物理显示器
  或人工外观验收完成。

## 11. 验收入口

- 计划与状态：[PLAN_0.13.0.md](../PLAN_0.13.0.md)、[STATUS.md](../STATUS.md)
- 历史验收矩阵保存在 Git 标签 `v0.14.0`
- 迁移说明：[MIGRATION_0.13.md](../MIGRATION_0.13.md)
