# 窗口与会话指南

> 事实基线：crates.io 最新已发布版本为 `0.15.0`；当前工作树是未发布的 `0.16.0` 候选；`y901::app` 是实验性 v1。平台能力与验证边界见
> [PLATFORMS.md](PLATFORMS.md) 与 [STATUS.md](STATUS.md)。

本文说明窗口参数、单/多窗口入口、会话生命周期、DPI、全屏、弹层与关闭语义。运行时
四层模型与帧顺序见 [RUNTIME.md](RUNTIME.md)，接口定义见
[y901-runtime/src/window.rs](../crates/y901-runtime/src/window.rs)、
[y901-runtime/src/session.rs](../crates/y901-runtime/src/session.rs) 与
[y901-runtime/src/lib.rs](../crates/y901-runtime/src/lib.rs)。

## 1. Options 与窗口属性

### 1.1 Options

`Options` 字段私有，通过构建器配置；这让未来新增字段不破坏用户源码。默认值：

- 标题 `Y901`，客户区 `1200×800` DIP；
- 主题 `None`（平台层使用深色主题）；
- 字体 `None`（`NSimSun` 16 逻辑像素）；
- 非全屏、非原生弹层、无启动期窗口属性增量、无会话结束查询守卫。

主要构建器：

| 构建器 | 含义 |
|---|---|
| `Options::new(title, width, height)` | 指定标题与客户区 DIP 尺寸 |
| `Options::sized(width, height)` | 使用默认标题 |
| `.theme(Option<Theme>)` / `.font(Option<FontConfig>)` | 启动主题/字体 |
| `.fullscreen(bool)` | 无边框全屏；与 `Y901_FULLSCREEN` 环境变量取 OR |
| `.native_popups(bool)` | 实验性原生弹层托管，默认关闭 |
| `.position(x, y)` / `.min_size(w, h)` / `.max_size(w, h)` / `.resizable(bool)` | 写入启动期 `WindowAttributes` 增量 |
| `.with_window_attributes(WindowAttributes)` | 一次性替换全部启动期窗口属性 |
| `.on_session_end_query(Fn(SessionEndInfo) -> bool)` | 同步会话结束查询守卫；当前 Win32 使用 |
| `.debug_probe(..)` / `.inspector(..)` | 仅 `desktop-debug` 原生构建 |

`Options` 还提供只读访问器（如 `title()`、`width()`、`height()`、`theme_ref()`、
`font_ref()`、`fullscreen_enabled()`、`native_popups_enabled()`、
`window_attributes()`、`session_end_guard_ref()`）。

### 1.2 WindowPosition 与 WindowSize

- `WindowPosition::new(x, y)`：窗口外框左上角，单位 DIP，坐标相对虚拟桌面；多显示器
  允许负值。后端按目标窗口当前 DPI 换算为物理像素。
- `WindowSize::new(width, height)`：客户区尺寸，单位 DIP；零尺寸非法，应用前应先
  `WindowAttributes::validate()`。
- `Options::width` / `height` 与 `WindowSize` 都是 DIP：实际物理客户区约等于
  `round(DIP × dpi_scale)`。

### 1.3 WindowAttributes

`WindowAttributes` 表示一次**增量**更新，字段均为可选：

- `None` 表示本次保留当前值；
- `set_position(None)` / `set_min_size(None)` / `set_max_size(None)` 仍是“本次不改”；
- 要移除已保存的位置或约束，必须使用 `clear_position()` / `clear_min_size()` /
  `clear_max_size()`；
- `merged(update)` 只覆盖 update 中显式给出的字段，并消费 clear 标志；
- `constrain_size(w, h)` 把期望客户区夹到 min/max 内，零宽高按 1 处理；
- `validate()` 拒绝零尺寸和 `min > max`，允许负位置；
- `resizable = false` 只禁止用户交互缩放，不阻止应用通过 API 调整窗口；
- Web 没有桌面窗口属性：非空属性更新返回 unsupported，空更新成功。

## 2. 创建窗口与入口

### 2.1 声明式应用入口

位于 [y901/src/app/mod.rs](../crates/y901/src/app/mod.rs)：

- `run_app(app, options)`：单窗口；
- `run_app_many(options_list, make)`：启动时固定的多窗口，每窗口独立 `App`；
- `run_app_session(initial, make)`：可动态增减窗口的会话；
- `run_app_session_with_handle(initial, make, on_ready)`：会话并在启动后取得
  `SessionHandle`，支持从空 `initial` 启动。

原生平台阻塞运行至会话结束；`wasm32` 的 `run_app` 安装树与 `requestAnimationFrame`
后立即返回，由浏览器帧回调驱动。`run_app_many` 与会话入口在 wasm32 直接返回
“Web 后端只支持单 canvas”的错误。

### 2.2 运行时入口

`PlatformRuntime` 提供 `run`、`run_many`、`run_session` 与
`run_session_with_handle`。页面/应用层入口只是对它们的薄封装。

`run_many` 的关键契约：

- 工厂参数 `usize` 仅是启动列表索引，用于创建与错误定位，**不是稳定窗口身份**；
- 每个窗口拥有独立 `Host` / `UiTree`；不提供跨窗口广播、共享状态或焦点策略；
- 默认实现串行，Win32/X11 覆盖为并行；错误文本带窗口序号 `窗口 {i}: ...`。

空会话兼容性：

- Win32/X11 旧 `run_session(Vec::new(), ..)` 保持兼容：立即返回 `Ok(())`、不调用
  工厂、也不创建可用句柄；
- 需要从空窗口启动时使用 `run_session_with_handle`；
- `on_ready` 在初始请求提交后同步调用一次，只能同步提交请求，**不能等待
  `SessionEvent`**（会与协调器自锁）；空 `initial` 时必须同步 `open` 或 `quit`。

## 3. 会话与 WindowId

`WindowId` 是非零 `u64`，会话内单调分配且不复用；不是线程下标，也不暴露平台句柄。
`SessionHandle` 可克隆，但共享事件队列是单消费者语义。

### 3.1 SessionHandle 方法

| 方法 | 立即结果 | 异步结果/事件 |
|---|---|---|
| `open(Options)` | 返回新 `WindowId`；只表示请求已入队 | `Opened` / `OpenFailed` |
| `close(id)` | `Ok(())` 表示请求已入队；重复调用可能重复产生关闭请求，不是完整幂等 | `CloseFailed`，或窗口最终 `Closed`；Host 否决时 `CloseVetoed` |
| `focus(id)` | `Ok(())` 表示请求已入队 | `FocusFailed`；成功与否仍由平台/WM 决定 |
| `update_window(id, attrs)` | 同步校验非法属性与 pending 投影；`Ok(())` 表示已入队 | `WindowUpdateFailed`；失败丢弃对应 pending 更新，使投影回退到最近 confirmed 快照，但不保证回滚平台已部分生效的状态 |
| `quit()` | 对所有当前窗口发出关闭请求，不是强杀 | 任一窗口否决当前世代时先 `CloseVetoed` 再解除 quit 锁存；全部结束产生 `Ended` |
| `drain_events()` | 取走共享事件队列 | 建议只由单一协调点调用 |
| `dropped_events()` | 返回事件队列累计丢弃数 | 队列上限 256，满时丢最旧 |

同步错误 `SessionError`：`Closed`、`InvalidWindow(WindowId)`、`Unsupported`、
`InvalidWindowAttributes(String)`。窗口不存在、控制通道断开或平台失败通常通过
`SessionEvent::*Failed` 异步报告。

### 3.2 关闭、否决与 Abort

- `close` 与 `quit` 都是可被 `Host::on_close_request` 否决的请求；批准后执行最终
  Tick、命令收尾与 `Host::on_shutdown`，再销毁窗口。
- `quit` 有世代语义；被当前世代窗口否决时先记录 `CloseVetoed`，随后解除退出锁存，
  允许重新 `open`；处理到否决前的新 `open` 以 `OpenFailed` 拒绝。
- 平台强制关闭（窗口被外部销毁、连接断开、图形不可恢复等）不可否决，走
  `WindowBackend::take_forced_close` 或 `wait_events == None`，跳过平台渲染但执行宿主收尾。
- 会话 `Abort` 不可否决、不调用 `Host::on_close_request`、也不冒充平台 `SessionEnd`；
  它会拒绝尚未执行的属性更新/聚焦请求并执行确定性收尾。
- Windows 会话结束查询通过 `Options::on_session_end_query` / `SessionEndGuard` 同步
  调用；回调必须快速返回，panic 按否决处理；关键关机仍不能被应用阻止。X11/Web
  当前不产生该查询。

## 4. 焦点、DPI、全屏与弹层

### 4.1 焦点

- `SessionHandle::focus(WindowId)` 请求把窗口带到前台；`WindowBackend::request_focus`
  只是尽力请求，窗口管理器可能拒绝，不能保证 Windows 的 `SetForegroundWindow`
  一定成功。
- `Cx::focus(node_id)` / `Cx::clear_focus()` 是框架内部控件焦点请求，best-effort，
  不改变 OS 窗口前台状态；两者不要混淆。
- `FocusFailed` 覆盖控制请求未送达或平台 API 返回错误，不把“平台接受请求”升级为
  “WM 一定授予焦点”。

### 4.2 DPI 与缩放

- 公共尺寸/位置均用 DIP；后端按当前窗口 DPI 换算物理像素。
- Win32：per-monitor DPI，处理 `WM_DPICHANGED`；失败时保留 pending 并在后续帧重试。
- X11：启动时按 XSettings、`Xft.dpi`、XRandR、屏幕毫米等来源探测；运行期约每秒
  轮询缩放并重建软后端；多输出时按窗口根坐标选择所在输出，环境变量/XSettings/
  `Xft.dpi` 仍优先。真实多屏跨屏 DPI 切换未在本轮硬件上验证（**NOT VERIFIED**）。
- Web：使用 `window.devicePixelRatio` 调整 canvas backing store、布局缩放与指针坐标。
- macOS 未实现；原生 Wayland 是 opt-in 实验性后端，见
  [design/wayland-backend.md](design/wayland-backend.md)。

### 4.3 全屏

- 启动期通过 `Options::fullscreen(true)` 或 `Y901_FULLSCREEN` 请求无边框全屏。
- `WindowBackend::set_fullscreen` 是可选后端能力；Win32/X11 有对应实现，Web 使用
  Fullscreen API。
- 当前应用层 `Cx` 没有 `set_fullscreen` 方法，不应把启动配置描述成统一的运行期 API。
- Web 全屏必须由用户手势触发，并受浏览器权限/策略限制。

### 4.4 原生弹层

- 默认 `Options::native_popups = false`，浮层保持在窗口内。
- Win32 已实现原生弹层表面、独立 UIA 根与弹层 IME 隔离；属于实验性能力。
- X11 源码存在 `PopupHosting::NativeWhenClipped` 路径、原生表面与独立 AT-SPI 根，
  但 `Options::native_popups` 注释仍写“当前只有 Win32 实现”，且真实 X11 弹层未在
  本轮验收（**NOT VERIFIED**）。
- Web 不创建 OS 原生弹层，也没有进程 spawn 能力。
- 弹层栈失败时按后端策略整栈回退窗口内 Overlay；`UiTree` 仍是浮层、焦点、IME 与
  语义树的唯一事实源，详见
  [design/native-popup-2-contract.md](design/native-popup-2-contract.md)。

## 5. 生命周期顺序

每帧由 runtime 驱动，窗口层看到的顺序是：

1. `tree.begin_frame()`，过滤过期 IME epoch；
2. 处理事件批次：合并 `Close`、记录 `SessionEnd`、分发生命周期与普通事件，普通事件
   先 `Host::event` 再 `tree.dispatch`，每条事件后调用 `window.after_event`；
3. 处理命令（有限轮次，当前最多 8 轮）→ `Host::idle` → 动画推进 → 再处理命令；
4. 检查强制关闭、`SessionEnd`、`take_exit_request` 与 `on_close_request`；
5. 消费主题请求并 `window.set_theme`，成功后全树失效并在本帧布局前请求重排；
6. 需要时 `window.relayout`（使用切题后的新 `ThemeTokens`）；
7. `window.after_frame`；
8. `window.render`；
9. `window.after_present`；
10. 关闭获批或强制终止时执行确定性收尾：命令收尾 → 最终 Tick → 命令收尾 →
    `Host::on_shutdown`；`TerminationOnce` 保证清理只执行一次。

`App` 生命周期钩子与底层 `Host` 对应：`on_close_request` 可否决，
`on_session_end` 不可否决，`on_background` / `on_foreground` 与 `on_suspend` /
`on_resume` 是两条独立状态轴；`on_shutdown(reason)` 在最终清理阶段调用一次。
`LifecycleEvent::Deactivated` / `Suspended` 还会触发框架的
`pointer_capture_lost` 清理。

## 6. 平台差异速查

| 能力 | Win32 | X11 | Web | macOS |
|---|---|---|---|---|
| 单窗口运行 | 支持 | 支持 | 单 canvas | 未实现 |
| 多窗口 `run_many` | 并行 | 并行 | 拒绝 | 未实现 |
| 动态会话 | 支持 | 支持 | 明确 unsupported | 未实现 |
| 窗口属性更新 | 支持 | 支持 | 非空更新 unsupported | 未实现 |
| 系统主题 | 快照；`theme_mode(System)` 实时跟随 | 快照；`theme_mode(System)` 按 XSettings 轮询 | 媒体查询；`theme_mode(System)` 监听 change | 未实现 |
| 原生弹层 | 实验性 | 源码有路径，真实 X11 未验收 | 无 | 未实现 |
| 文件对话框 | Common Item Dialog（打开/保存/目录） | — | — | — |
| 原生通知 | WinRT Toast（需注册 AUMID） | — | — | — |

Linux 原生 Wayland（opt-in 实验性，`y901/wayland`）支持单窗口、`run_many`、
动态会话和窗口尺寸/可调整属性；不支持客户端指定顶层位置，没有 `xdg_popup`
原生弹层、系统主题协议、文件对话框或原生通知。键盘解析 compositor 下发的 XKB
keymap（私有纯 Rust 实现，含多 group 与 dead-key/Compose），German Weston 冒烟
通过，但完整 IME、非 Latin 布局与真实桌面多布局切换未验收；剪贴板仅支持 UTF-8
文本且路由到当前获得键盘焦点的窗口；指针光标机会式使用 compositor 的
`wp_cursor_shape_v1`，协议缺失时回退客户端侧 `wl_pointer.set_cursor` 的 Xcursor
主题搜索与六种内置形状（支持该协议的真实 compositor 路径、真实桌面主题视觉与
高 DPI/fractional 渲染未验证）。

## 7. 常见限制

- 跨窗口共享状态、广播和焦点策略由应用自行实现；`SessionHandle` 不提供。
- `run_many` 的索引不稳定，不能在窗口生命周期内当作身份使用。
- 会话事件队列有界且丢最旧；单消费者 drain，必要时检查 `dropped_events()`。
- 焦点请求不保证 WM 授予焦点；属性更新失败的回滚仅针对会话快照。
- IME A→B→A 快速切焦在旧 HWND 迟到消息晚于新焦点 START 时依赖系统消息顺序，是已知
  残余风险；真实输入法候选窗未验证。
- Win32 Toast 真实显示需要已注册的 AppUserModelID；自动化测试只覆盖 WinRT 对象
  创建与 XML 生成，真实显示验收为 **NOT VERIFIED**。
- 系统主题实时跟随是 opt-in：`Options::theme_mode(ThemeMode::System)`；X11 依赖
  1 秒 XSettings 轮询与桌面设置管理器，环境变量 `Y901_SYSTEM_THEME` /
  `GTK_THEME` 会固定主题、不随桌面变化。
- X11 真实桌面/硬件 XKB 多 group 布局切换与真实驱动下的 GPU 恢复验收未完成；
  原生 Wayland 实验性后端仍有完整 IME/非 Latin 与真实桌面多布局切换/无障碍等
  缺口，剪贴板仅支持 UTF-8 文本，指针光标在 Weston 9 上仅验证客户端回退路径的
  六种内置形状及表面缓存（`wp_cursor_shape_v1` 真实 compositor 路径未验收），macOS
  后端未实现。
- 所有真实硬件/GPU/输入法/读屏器验收状态见 [PLATFORMS.md](PLATFORMS.md)；本轮未做
  的项目均为 **NOT VERIFIED**。

相关文档：[design/multi-window-session.md](design/multi-window-session.md)、
[design/dpi-policy.md](design/dpi-policy.md)、
[design/native-popup-2-contract.md](design/native-popup-2-contract.md)、
[RUNTIME.md](RUNTIME.md)、[PLATFORMS.md](PLATFORMS.md)、[APP_LAYER.md](APP_LAYER.md)。
