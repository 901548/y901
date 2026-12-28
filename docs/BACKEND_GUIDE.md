# 后端开发与集成指南

> 事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）；`y901::app` 是实验性声明式应用层 v1。平台状态以
> [PLATFORMS.md](PLATFORMS.md) 与 [STATUS.md](STATUS.md) 为准。本文描述当前源码
> 的后端契约与平台差异，不代表已做过真机、GPU、输入法或读屏器验收。

本文面向平台后端、渲染后端和集成作者。公开入口与稳定性分级见
[API_STABILITY.md](API_STABILITY.md)，feature 转发与依赖隔离见
[FEATURES.md](FEATURES.md)。

## 1. 契约分层

当前平台运行时由以下边界组成：

```text
PlatformRuntime
    ├─ Host            应用回调、关闭审批、命令、主题/字体/快照请求
    ├─ WindowBackend   事件等待、窗口操作、重排、渲染与帧后钩子
    └─ UiTree          事件路由、焦点、布局、绘制层与语义树
```

| 契约 | 位置 | 职责 |
|---|---|---|
| `PlatformRuntime` | [y901-runtime/src/lib.rs](../crates/y901-runtime/src/lib.rs) | 单窗口运行、`run_many`、动态会话 `run_session` / `run_session_with_handle` |
| `WindowBackend` | [y901-runtime/src/window.rs](../crates/y901-runtime/src/window.rs) | 每窗口的平台事件、视口/DPI、重排、渲染、全屏、主题/字体、聚焦、属性更新、无障碍刷新与帧后钩子 |
| `Host` | [y901-runtime/src/lib.rs](../crates/y901-runtime/src/lib.rs) | `idle`、`event`、`command`、关闭审批、会话结束、生命周期、收尾、IME 锚点与能力请求 |
| `EventSource` / `Presenter` | [y901-runtime/src/lib.rs](../crates/y901-runtime/src/lib.rs) | 最小事件源与 CPU 像素出口抽象；`Presenter` 约定 BGRA 预乘 alpha，不能把它当成所有 GPU 后端的统一出口 |
| `RenderBackend` | [y901-runtime/src/gfx.rs](../crates/y901-runtime/src/gfx.rs) | 零平台依赖的 GPU 提交契约，当前由 D3D 后端与 `RecordingBackend` 使用 |
| 会话桥 | [y901-runtime/src/session.rs](../crates/y901-runtime/src/session.rs) | `WindowId`、请求路由、窗口线程工厂与共享事件队列 |

要点：

- `Host` 与 `UiTree` 都不是 `Send`，必须在各自窗口线程内创建和销毁。
- `WindowBackend::wait_events` 返回 `None` 表示后端已不可恢复地终止，属于不可否决
  退出；用户关闭必须作为 `RawEvent::Close` 进入事件批次，由 `Host::on_close_request`
  裁决。
- `WindowBackend::render` 必须自行判断脏区并返回 `RenderOutcome`：`Skipped`、
  `Presented` 或 `RetryScheduled { after }`。调用方不得另查 `tree.dirty()`。
- 可缺省能力用明确错误或默认 no-op 表达，例如 `set_font`、`request_focus`、
  `apply_window_attributes`、`set_fullscreen`。后端不能在失败时 panic。
- `PlatformRuntime::run_many` 的工厂索引仅用于启动与错误定位；Win32/X11 并行，
  默认实现串行。跨窗口广播、共享状态与焦点策略不在契约内。
- `EventSource` 与 `Presenter` 仍保留为最小抽象和 CPU 出口；当前 Win32、X11、Web
  的完整运行时接线以 `PlatformRuntime` + `WindowBackend` 为准。X11/Web 的 GPU 路径
  直接使用共享 GPU 场景与各自图形 API，并不都实现 `RenderBackend`。
- `RenderBackend` 的生命周期是 `create` → `resize` / `present` → `Drop`；设备丢失时
  `present` 返回错误，由调用方决定 `rebuild` 或退出。当前 D3D 后端与
  `RecordingBackend` 使用该契约，测试替身可记录调用而不创建真实设备。

## 2. 平台选择、cfg 与 feature 隔离

业务代码不应自行写平台 `#[cfg]`；平台选择集中在
[y901-shell/src/lib.rs](../crates/y901-shell/src/lib.rs) 的 `try_create_runtime` /
`create_runtime`：

- Windows 目标选择 `y901-backend-win32`；
- Linux 目标选择 `y901-backend-x11`；
- `wasm32` 目标选择 `y901-backend-web`；
- 其他目标返回显式不支持错误，不伪装成可用后端。

`y901` 与 `y901-shell` 通过 Cargo 目标条件依赖裁剪平台后端，避免在非目标平台编译
对应协议栈或平台绑定。默认 feature 全部为空；可选能力由调用方显式开启：

| Feature | 转发与效果 | 默认 |
|---|---|---|
| `shaping` | `y901` → `y901-render/shaping` + `y901-shell/shaping`；shell 再转发到三个平台后端 | 关 |
| `a11y` | `y901` → `y901_a11y` + shell；各后端连接宿主对应的 UIA / AT-SPI / ARIA 适配 | 关 |
| `terminal` / `extras` | 启用可选终端扩展；`extras` 为兼容别名 | 关 |
| `devtools` | `y901` → shell；原生转发到 `desktop-debug`，wasm 编译 Web 调试导出 | 关 |
| `webgl` | 经 shell 转发到 Web 后端；仅 wasm32 有意义 | 关 |
| `web-editable-mirror` | 经 shell 隐含 `a11y` 并转发到 Web 后端；实验性，默认关闭 | 关 |

隔离检查入口包括 `scripts/check-feature-graph.ps1`、`scripts/check-architecture.ps1`
与 `scripts/check-packaging.ps1`。这些检查只证明依赖/边界规则，不替代平台真机验收。
零 C/C++ 编译边界见 [ZERO_C_PROOF.md](ZERO_C_PROOF.md)。

## 3. 三个现有平台实现

### 3.1 Windows / Win32

- 直接调用 Win32 与 D3D11，不需要构建期 C/C++ 工具链；运行时依赖系统图形/运行库。
- 设备创建顺序是 HWND 硬件 D3D11 → WARP。WARP 是 D3D 内部兼容回退；CPU
  `SoftBackend` 只在显式配置或 `Y901_FORCE_SOFT` / 测试 force-soft 时启用，
  **不是** D3D11 初始化失败后的自动切换。
- D3D 设备丢失/重建由 D3D 后端执行 `rebuild` 与资源重传；`RenderOutcome::RetryScheduled`
  由运行时按退避继续尝试，超过后端阈值才返回错误。真实硬件设备丢失与跨物理显示器
  DPI 仍需专项验收（**NOT VERIFIED**）。
- 系统主题快照来自注册表 `AppsUseLightTheme` 与 `SPI_GETHIGHCONTRAST`；
  `Options::theme_mode(ThemeMode::System)` 额外处理 `WM_SETTINGCHANGE`
  （`ImmersiveColorSet` / `HighContrast`）、`WM_SYSCOLORCHANGE` 与
  `WM_THEMECHANGED`，在窗口主题阶段重新查询并去重。
- IME 按窗口维护状态与世代，`WM_IME_*` 事件带 epoch，运行时丢弃迟到组字；
  DPI 处理 `WM_DPICHANGED` 并保留 pending 重试；剪贴板使用桌面接口；文件拖放使用
  `DragAcceptFiles` + `WM_DROPFILES`。
- UIA 适配器必须在 `ShowWindow` 之前挂载；原生弹层可拥有独立 UIA 根，销毁顺序已
  加固。真实 Narrator/UIA 验收本轮未重跑（**NOT VERIFIED**）。
- Win32 文件对话框通过系统 Common Item Dialog 实现：`y901::file_dialog` 提供
  打开文件、保存文件、选择目录、过滤器、多选、默认扩展名和覆盖确认；Windows
  实现自动建立/复用 STA，使用当前进程的前台窗口作为 owner，不向公开 API 暴露
  `HWND`。自动化测试覆盖 COM 对象创建与配置；真实对话框交互仍未在本轮手工
  验收（**NOT VERIFIED**）。
- Win32 系统通知通过 WinRT `Windows.UI.Notifications` 发送 `ToastGeneric` XML：
  `y901::notification` 支持标题、正文与可选 AppUserModelID；`RoInitialize`
  自动建立 MTA 或复用现有 apartment，不向公开 API 暴露 WinRT 类型。未打包桌面
  应用需要注册 AUMID 才能显示；自动化测试覆盖 WinRT 激活、对象创建与 XML 转义，
  真实通知显示与通知中心交互仍未在本轮手工验收（**NOT VERIFIED**）。
- 字体：生产自研引擎路径（启用 `shaping` 且非 `Y901_FONT=legacy`、显式
  `Y901_FONT=self`、forced-soft、原生弹层与 DPI 重建）使用
  `DirectWriteFontLocator` 发布仅含请求字族与 `FontPolicy` 回退字族的
  `FontContext` catalog，再构造 `MyFontEngine`；目录失败时回退旧的
  `resolve_font_path` / `platform_fallback_paths` 路径。`Y901_FONT=legacy` 与
  未启用 `shaping` 的默认 D3D 路径继续使用 DirectWrite `TextEngine`；启动期
  shaped 自研引擎失败会直接报错，启动期与运行期都不自动降级到 DirectWrite。
- 原生弹层：`Options::native_popups` 在 Win32 设置 `PopupHosting::NativeWhenClipped`，
  支持原生表面、IME 与 UIA 根；这是实验性能力。

### 3.2 Linux / X11

- 直接实现 X11 wire protocol，构建期不链接 `libX11`、`xcb` 或 `xkbcommon`，不编译
  C/C++ 源码。EGL/GLES3 在运行时动态加载系统 `libX11.so.6`、`libEGL.so.1`、
  `libGLESv2.so.2`。
- GPU 路径在首帧懒初始化；瞬态初始化、surface resize 或提交失败时，本帧/等待期间
  继续由 CPU 路径上屏，并按 250ms / 500ms / 1000ms 有界退避最多重试 3 次（首次
  失败 + 3 次重试，第 4 次连续失败后固定 CPU）。成功提交一帧后连续失败计数清零；
  `Y901_FORCE_SOFT`、WSL Mesa D3D12 安全守卫和非 OpenGL ES 3 上下文直接禁用 GPU
  重试。真实驱动下的自动恢复尚未做真机验收（**NOT VERIFIED**）。
- DPI 启动时综合 XSettings、`Xft.dpi`、XRandR 单输出与屏幕毫米信息；运行期按
  `Y901_X11_DPI_POLL_MS` 轮询缩放并重建软后端。多输出时使用窗口根坐标选择所在
  活动输出的物理 DPI，未命中或更高优先级缩放来源存在时回退既有策略。真实多屏
  硬件上的跨屏 DPI 切换仍未验证（**NOT VERIFIED**）。
- 键盘按 keymap → keysym → `Key`/`char` 映射，支持 Shift / AltGr / CapsLock、
  Unicode 与 legacy keysym、数字键盘及 F1–F24；死键与 `Multi_key` 通过系统
  Compose 表（`XCOMPOSEFILE`、locale `compose.dir`/`locale.alias` 与有界 include）
  及内置西欧后备解析，IME 优先于 Compose。XKB 多 group 布局通过私有协议子集
  （`XkbUseExtension`/`XkbSelectEvents`/`XkbGetMap` KeyTypes+KeySyms）读取，按
  key type map、`groupInfo` 与 core `state` 的 group 位选择 keysym，并把
  `XkbMapNotify`/`XkbNewKeyboardNotify` 归一化为 `MappingNotify`；Xvfb `us,de`
  切换测试通过，真实桌面/硬件布局切换未验证（**NOT VERIFIED**）。IBus 通过自研
  raw D-Bus 连接，连接失败降级为 `NoIme` 且不吞普通按键；弹层使用独立 IME 上下文。
- 剪贴板走 X11 selection；文件拖放仅实现 XDND v5 接收端 copy（修正 Enter
  版本/类型列表位、Position 打包坐标/action、Status 矩形与 action 字段、
  Finished 版本字段，并校验活动源窗口与 copy action）。主窗口与仍存活的原生弹层
  都在 `MapWindow` 前写入 `XdndAware`；弹层独立连接收到的 ClientMessage 回主连接
  统一处理，Status/Finished 的 target 字段保持源最初进入的 XID，drop 坐标换算回
  主树客户区且不被主窗口边界夹取；弹层销毁会取消 pending drop 并回
  `XdndFinished(false)`。Xvfb 合成源握手与销毁取消测试通过，真实 GTK/Qt/Chromium
  拖放源兼容性仍为 **NOT VERIFIED**。
- 无障碍走 AT-SPI；主窗口与原生弹层的 root bounds/focus 已接入，弹层 adapter
  未激活或提交失败时 fail-open，保留在窗内/主树，不阻断弹层托管。
- 运行期 `WindowBackend::set_font` 已实现：校验非空字族与有限正字号，使用共享
  当前字体状态重建并校验软后端，成功后原子替换、清布局缓存并更新 GPU 字体状态；
  失败保留旧后端。生产软后端启动时通过 `LinuxFontLocator`（`fontdb`）发布仅含
  请求字族与策略回退字族的 catalog，弹层与 DPI 缩放重建复用缓存，目录失败回退
  旧字体路径；系统字体变化通过节流轮询与结构化签名触发热刷新。真实 Linux/X11
  运行时验收仍为 **NOT VERIFIED**。`shaping` 路径使用项目文本引擎与平台 fallback
  资源。
- 原生弹层：`native_popups(true)` 会为 Win32、X11（实验性）与 Wayland（实验性）
  设置 `PopupHosting::NativeWhenClipped` 并建立独立表面；Win32 使用独立 UIA 根，
  X11 与 Wayland 在 `a11y` feature 下使用独立 AT-SPI 根。Xvfb 与 Weston 已覆盖
  建面、定位/重建、焦点/取消、DnD 目标与失败回退，真实桌面交互、窗口管理器组合与
  读屏器整体验收仍为 **NOT VERIFIED**。

### 3.3 Web / wasm32

- 固定单 page / 单 canvas；`run_many` 与运行期多窗口会话明确返回不支持错误。
- 默认使用 CPU 软光栅 + Canvas2D 局部更新；`webgl` feature 启用可选 WebGL2。
  WebGL 初始化失败回退 Canvas2D；资源创建失败可保留 CPU+WebGL 纹理路径。
- 已实现 `webglcontextlost` / `webglcontextrestored` 恢复状态机（阻止默认行为、
  计数、资源重建与整帧/纹理重传），但当前没有浏览器真人验收（**NOT VERIFIED**）。
- `system_theme()` 为 `prefers-color-scheme` / `forced-colors` 媒体查询快照；
  `Options::theme_mode(ThemeMode::System)` 监听二者 `change` 事件，下一帧重新查询
  并自动跟随内置主题。
- 不枚举系统字体，也不使用 CSS `FontFace` 匹配；只接受调用方显式提供的字体 bytes
  与可选 collection face index（`ExplicitFontRegistry`）。
- 默认文本编辑由隐藏 `<input>` / `<textarea>` 代理承担，镜像只读；实验性
  `web-editable-mirror` 可让符合条件的 textbox 镜像持有焦点。详见
  [ACCESSIBILITY.md](ACCESSIBILITY.md) 与
  [design/web-editable-a11y-mirror.md](design/web-editable-a11y-mirror.md)。
- 使用 `window.devicePixelRatio` 调整 canvas backing store、布局缩放与指针坐标；
  全屏受 Fullscreen API 与用户手势约束；文件拖放只提供 name/size/MIME，不暴露绝对
  路径；剪贴板受浏览器权限模型约束；没有 OS 原生弹层与进程 spawn。
- `WasmRuntime::run` 安装 host/tree 并启动 `requestAnimationFrame` 后立即返回，不
  阻塞页面线程；`wait_events` 非阻塞。

## 4. GPU 生命周期与回退矩阵

| 平台 | 初始路径 | GPU 失败/丢失 | CPU 回退 | 重试语义 |
|---|---|---|---|---|
| Win32 | D3D11 硬件 → WARP | D3D 设备丢失触发重建与资源重传 | 仅显式 Soft/`Y901_FORCE_SOFT`，不是 D3D 失败自动回退 | `RetryScheduled` 按退避重试，超阈值报错 |
| X11 | 首帧懒加载 EGL/GLES3 | 初始化、surface resize 或提交失败 | 同帧/等待期间继续由 CPU 上屏 | 250/500/1000ms 有界退避，最多 3 次重试；第 4 次连续失败固定 CPU；成功帧清零 |
| Web | Canvas2D 默认；可选 WebGL2 | `webglcontextlost` 进入恢复状态机 | WebGL 初始化失败回退 Canvas2D | 恢复后重建/重传；真实浏览器未验收 |

SoftBackend 是确定性几何/绘制参考实现；GPU 后端必须保持同一 `RenderCtx` 与绘制层
契约。详见 [RENDERER.md](RENDERER.md)。

## 5. 字体与 shaping 注入

- 启动期字体通过 `Options::font(Some(FontConfig::new(family, size)))` 注入；默认
  `NSimSun` 16 逻辑像素。`FontConfig` 使用全局字号，不是富文本样式。
- `Host::take_font_request` 是可选请求钩子，但当前统一帧循环没有平台无关的字体消费
  路径：Win32 与 X11 在 `after_frame` 消费，Web 没有对应运行期消费路径。
  不要把运行期改字体写成跨平台保证；X11 真机验收仍为 **NOT VERIFIED**。
- `shaping` feature 从 facade 转发到 `y901-render` 与 shell，再转发到三个平台后端；
  未开启时使用兼容文本路径。
- Win32 与 Linux/X11 的自研引擎生产构造路径已接入各自私有字体 locator；生产
  catalog 只加载请求字族与 `FontPolicy` 回退字族，失败回退旧路径。两端运行期
  字体切换均已实现 `set_font` 并在 `after_frame` 消费字体请求，失败保持旧后端；
  Web 尚无对应运行期消费路径，X11 真机尚未运行验收。完整文本管线与限制见
  [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。

## 6. IME、DPI、剪贴板、DnD 与无障碍接线

| 能力 | Win32 | X11 | Web |
|---|---|---|---|
| 指针 | 传统鼠标 + `WM_POINTER*` 触控/手写笔（多点、捕获丢失取消、次键与笔悬停） | 传统鼠标/滚轮 + XInput2 2.2+ 触控（多点、失焦/销毁取消）；笔未接入 | Pointer Events（mouse/touch/pen）+ `pointercancel` |
| IME | per-window 状态、`WM_IME_*`、epoch 过滤 | IBus raw D-Bus；失败降级 `NoIme`；弹层独立上下文 | 隐藏原生 input/textarea；实验可编辑镜像 |
| DPI | `WM_DPICHANGED`、DIP→物理、pending 重试 | 启动多源探测 + 约 1 秒轮询缩放 | `devicePixelRatio` 调整 backing store |
| 剪贴板 | 桌面剪贴板接口 | X11 selection | 浏览器剪贴板权限模型 |
| 文件 DnD | `WM_DROPFILES`（路径） | XDND 接收端 copy（主窗口与原生弹层目标） | DOM drop；仅 name/size/MIME，无绝对路径 |
| 文件对话框 | Common Item Dialog（打开/保存/目录） | 暂不支持 | 暂不支持 |
| 系统通知 | WinRT Toast（需注册 AUMID） | 暂不支持 | 暂不支持 |
| 无障碍 | UIA（`ShowWindow` 前挂载、弹层独立根） | AT-SPI（主窗/弹层 root bounds 与 focus） | 隐藏 ARIA 镜像；可选实验可编辑镜像 |
| 系统主题 | 注册表/高对比度快照；`theme_mode(System)` 窗口消息跟随 | 环境变量 + XSettings 快照；`theme_mode(System)` 轮询跟随 | 媒体查询快照；`theme_mode(System)` 监听 change |

手势/指针统一经 `RawEvent` 与 `UiTree`；Win32 触控/笔不再依赖合成为传统鼠标
消息，X11 通过 XInput2 2.2+ 将主窗口触控映射为 `PointerKind::Touch`（无 XI2
时降级核心指针，真实触摸硬件/笔设备未验收）；窗口失活/弹层销毁会为受影响
contact 生成 `PointerCancel`，同时仍通过 `pointer_capture_lost` 清理传统控件
捕获状态。平台不得维护第二份焦点/语义事实源。

原生 Wayland（实验性，`wayland` feature）：键盘输入由 crate 私有模块解析
compositor 下发的展开后 XKB keymap（keycodes/types/symbols、别名、最多 8 group、
type map/preserve），支持 Shift/AltGr/CapsLock、Unicode/legacy/数字键盘/导航与
功能 keysym，以及有界 dead-key/Compose 状态机；无有效 keymap 时才回退内置 US。
German QWERTZ/AltGr/CapsLock/dead_acute 已有真实 Weston 冒烟，但不覆盖完整 IME、
非 Latin 布局或真实桌面多布局切换。剪贴板通过 `wl_data_device` 读写 UTF-8
文本，由当前获得键盘焦点的窗口提交 `set_selection` 并应答 `data_source.send`；
没有焦点窗口时 fail closed；图像、富文本与 `PRIMARY` 尚未实现。指针光标通过
机会式 `wp_cursor_shape_manager_v1` 为每个 pointer 提交 v1 枚举形状，协议缺失时
回退客户端侧 `wl_pointer.set_cursor` 的 Xcursor 主题搜索与六种内置形状；支持该
协议的真实 compositor 路径、真实桌面主题视觉与高 DPI/fractional 渲染未验收。
文件对话框、通知
与系统主题仍没有原生 Wayland 路径。`wp_presentation` v1..=2 已用于记录
`clock_id`、presented/discarded 计数、刷新周期与提交到呈现延迟，但这些只属于
crate-private 诊断，不改变 frame callback 节流，也不构成自适应帧调度。同时启用
`wayland,a11y` 时，主窗口与每个原生 `xdg_popup` 各接入共享的 AccessKit Unix
AT-SPI adapter 和独立根；根 bounds 使用 surface-local 物理像素，焦点来自
`wl_keyboard` 并按 `keyboard_surface` 归属，各 adapter 用局部 `NodeIdMap` 回派
动作，独立根失败或未激活时主树 fail-open；真实 GNOME/KDE/Orca 未验收。
`xdg_toplevel.configure` 的 `activated`/`suspended` 独立两轴已去重并映射
到 `RawEvent::Lifecycle`，但真实 GNOME/KDE 的激活/遮挡/锁屏时序尚未验收。原生
`xdg_popup` 已提供基础链路：连续原生后缀的 `xdg_positioner` 锚定、configure
尺寸校验与 ack、双缓冲 `wl_shm` 上屏、`popup_done`、多弹层按栈顺序复用/逆序
销毁与失败闭合回退 `InWindow`，输入原点固定为树内自然摆放矩形，并实现主表面
兄弟层与“父层已显式 grabbing 且为最顶层”的嵌套层 `xdg_popup.grab` 安全策略
（Weston 9 两层嵌套 grab 冒烟通过）；已映射/重定位后补发 grab 属协议错误
（`invalid_grab`），当前只在首次映射前评估；真实桌面多弹层交互、外部点击/键盘
焦点转移自动 dismiss 与独立 IME 尚未验收。主表面与每个原生弹层
已各自创建 `wp_fractional_scale_v1` 对象并跟踪所在输出整数 scale；弹层 scale
变化时原地重建软渲染目标/物理缓冲（不重建表面），但真实 fractional compositor
与多输出迁移仍未验收。

## 7. 扩展新后端的步骤

1. 新建独立后端 crate，实现 `PlatformRuntime` 与 `WindowBackend`，把平台事件翻译为
   `RawEvent` / `UiEvent`；不要向公共 API 暴露 `HWND`、`XID`、canvas 等句柄。
2. 在 `y901` 与 `y901-shell` 增加目标条件依赖，并在 `try_create_runtime` 与
   `system_theme` 增加唯一分叉；未支持目标继续返回显式错误。
3. 保持默认 feature 为空；按 [FEATURES.md](FEATURES.md) 增加 `shaping` / `a11y` /
   平台专属 feature 的转发，并补充 feature graph 守卫。
4. 实现不可否决终止（`wait_events == None` 或 `take_forced_close`）、可否决
   `RawEvent::Close`、生命周期事件、`RenderOutcome` 与 `after_event` / `after_frame` /
   `after_present` / `refresh_a11y` 钩子语义。
5. 若支持多窗口会话，复用 [session.rs](../crates/y901-runtime/src/session.rs) 的协调器，
   在窗口线程内调用窗口工厂并回传更新/聚焦/关闭结果；若不支持，必须像 Web 一样明确
   返回 unsupported，不能静默退化成单窗口。
6. 接入平台 IME、DPI、剪贴板、DnD 与无障碍适配器；所有平台能力都要写清失败与回退
   语义，不能把“编译通过”写成“真实设备通过”。
7. 增加契约/单测、无 C 依赖与 feature 隔离测试，并在 [PLATFORMS.md](PLATFORMS.md)
   单独记录真机、GPU、输入法、读屏器验收结果或 **NOT VERIFIED**。

## 8. 测试与限制

建议的只读验证入口：

```powershell
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --lib
pwsh -NoProfile -File scripts/check-feature-graph.ps1
pwsh -NoProfile -File scripts/check-packaging.ps1
```

当前限制与未验证项：

- Windows 真实 Toast 显示（需注册 AUMID）、真实 GPU、设备丢失、多显示器 DPI、
  Narrator/UIA 验收本轮未做（**NOT VERIFIED**）。
- Linux 真实 X11/Orca/AT-SPI、多屏 DPI 真机验收与真实输入法未验证（**NOT VERIFIED**）；
  默认 Linux 路径仍是 X11/XWayland。
- 原生 Wayland 仅有 opt-in 实验性后端：基础窗口/首帧/seat/双窗口剪贴板与六形状
  指针光标回退与 German keymap/dead-key 已冒烟，剪贴板仅支持 UTF-8 文本；
  `wp_cursor_shape_v1` 已接入并有 v1 枚举单测但真实 compositor 路径未验收；
  真实桌面 Xcursor 主题视觉、高 DPI/fractional 光标渲染、完整 IME、
  非 Latin 布局与真实桌面多布局切换、真实 fractional compositor 验收、
  真实桌面激活/挂起时序、真实桌面多弹层交互/自动 dismiss 未验收；嵌套 grab
  已实现并有 Weston 9 两层嵌套冒烟；已映射/重定位后补发 grab 被协议禁止
  （`invalid_grab`）；每弹层 fractional/output 跟踪已实现并有单测；
  GPU/dmabuf 未实现；
  实验性主窗口与原生弹层独立 AT-SPI 根已接入但真实 GNOME/KDE/Orca 未验收（**NOT VERIFIED**）；
  `wp_presentation` 反馈只做诊断，自适应帧调度与
  presentation queue 未实现。见
  [design/wayland-backend.md](design/wayland-backend.md)。
- Web 当前浏览器、WebGL2 上下文丢失、IME 与读屏器未验收（**NOT VERIFIED**）。
- macOS 后端未实现。
- 系统主题实时跟随需显式 `Options::theme_mode(ThemeMode::System)`，只覆盖内置
  主题且 X11 依赖 XSettings 轮询；字体 locator 的启动/刷新范围与运行期字体切换
  仍有上述能力边界。

相关文档：[PLATFORMS.md](PLATFORMS.md)、[FEATURES.md](FEATURES.md)、
[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[RENDERER.md](RENDERER.md)、
[WASM.md](WASM.md)、[ZERO_C_PROOF.md](ZERO_C_PROOF.md)、
[PERFORMANCE.md](PERFORMANCE.md)、[runbooks/win32.md](runbooks/win32.md)、
[runbooks/x11.md](runbooks/x11.md)、[runbooks/web.md](runbooks/web.md)。
