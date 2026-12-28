# 平台支持矩阵

> 版本基线 / Version baseline: `0.16.0`
>
> 本文对应当前源码工作树（`0.16.0` 已发布基线加未提交变更）；未提交实现不属于
> 已发布包承诺，发布状态见 [STATUS.md](STATUS.md)。

本文区分**支持层级**、**本轮自动化验证**与**真实设备/读屏器验收**。编译通过
不等于正式支持；历史 `v0.14.0` 的设备证据不能冒充当前版本的验收结果。

## 支持层级

| Tier | 平台 | 后端 | 编译 / CI | 自动化测试 | 本轮真实运行 | 承诺 |
|---|---|---|---|---|---|---|
| T1 | Windows 10/11 x86_64 | Win32 + D3D11/WARP + 软件路径 | Windows CI 全 workspace check/clippy/tests | 单元、集成、golden、鲁棒性、shaping、UIA 功能单测与真实 HWND UIA 冒烟 | 真实 UIA 树/动作冒烟通过；真机/GPU/Narrator 未验收（NOT VERIFIED） | 参考平台，发布阻断 |
| T2 | Linux x86_64 + X11 | X11 协议 + 可选 EGL/GLES3 + 软件上屏 | Linux CI check/clippy/tests | 单元、特征组合、零 C、wasm 同步检查、私有总线 AT-SPI 树/动作冒烟、Xvfb XInput2 触控协商/翻译/取消测试 | Xvfb/AT-SPI 自动化冒烟与 XInput2 触控测试通过；真实桌面/Orca/多屏/真实触摸硬件未验证（NOT VERIFIED） | 尽力支持 |
| Experimental | Linux x86_64 + 原生 Wayland | `xdg-shell` + 原生 `xdg_popup` 弹层（positioner 锚定、按锚点包含关系推导的嵌套父链、configure/ack、`wl_shm` 上屏、`popup_done`、v3+ 同尺寸 `reposition` 与旧 compositor 重建回退、每弹层独立 fractional/output scale、主表面兄弟层与显式嵌套层 `grab` 安全策略且 `grab` 仅在首次映射前发送、失败闭合回退 InWindow）+ `wl_shm` + `wl_seat`（指针/键盘/`wl_touch`、私有 XKB keymap/keysym/Compose）+ 机会式 `wp_cursor_shape_v1`（不可用时回退 `wl_pointer.set_cursor`：Xcursor 主题 + 6 内置形状）+ UTF-8 文本剪贴板（可选 feature）+ Copy-only 接收端文件 DnD 动作协商 + `wp_presentation` 反馈诊断（不参与调度）+ 可选实验性主窗口与原生弹层独立 AT-SPI 根（`a11y`） | Linux 目标 check/clippy；默认 feature 不引入 | crate 单元测试（含 `wl_touch` 映射、`wp_cursor_shape_v1` 枚举映射、每弹层 scale、嵌套父链/几何、reposition/grab 策略、DnD 动作/版本协商与 AT-SPI 独立根适配器）+ Weston 首帧/presentation feedback/原生单弹层/双弹层栈/嵌套弹层/seat/双窗口剪贴板/六形状光标回退/German keymap/嵌套 grab 共 9 项冒烟 | Weston German QWERTZ/AltGr/CapsLock/dead-key、首帧 presentation feedback、原生 `xdg_popup` 单/双弹层栈、两层嵌套父链、非法锚点回退与两层嵌套 grab 冒烟通过；剪贴板仅 UTF-8 文本；DnD 接收端仅 Copy、无发送端 API；已映射/重定位后按协议禁止补发 grab（`invalid_grab`，需销毁重建），真实 v3 重定位 compositor、真实桌面（GNOME/KDE）多弹层交互/外部点击/键盘焦点转移自动 dismiss 未验收；真实触摸硬件/手势、支持 `wp_cursor_shape_v1` 的 compositor 路径、真实桌面 Xcursor 主题视觉、高 DPI/fractional 光标渲染未验证；完整 IME、非 Latin 布局、真实桌面多布局切换、分数缩放、自适应帧调度、真实桌面 AT-SPI/Orca、多输出未验证（NOT VERIFIED） | 仅实验，不承诺 |
| T3 | Web / wasm32 | Canvas 2D 或可选 WebGL2 | wasm32 CI 编译 + feature 矩阵 + release bundle 预算 | 宿主端单元测试、导出检查、体积门禁、无头 Chrome dev 冒烟脚本 | 无头 Chrome CPU 2D 与 WebGL2/SwiftShader 启动/首帧通过；真实 GPU/IME/输入/读屏器未验证（NOT VERIFIED） | 演示与触达 |
| 不支持 | macOS | 无后端 | 不编译 | 无 | 未实现 | 不承诺（见设计说明） |
| 不支持 | Android / iOS | 无后端 | 不编译 | 无 | 未实现 | 不承诺 |

未启用 `wayland` feature 或显式设置 `Y901_BACKEND=x11` 时，Wayland 桌面仍通过
XWayland 使用 T2 的 X11 后端；原生 Wayland 是独立的实验性后端，不是 T2 的
等价替代。

## Windows / Win32 + D3D11

- 直接调用 Win32、Direct3D 11、系统输入/IME、DPI 与桌面剪贴板接口。
- 默认构建不需要 Visual Studio、Windows SDK 或 C/C++ 编译器；生成的可执行文件运行时
  依赖 VC++ 运行库，干净机器缺少该运行库时需要安装 redistributable。
- 支持 DPI、隐藏窗口、原生弹层、多窗口会话和文件拖放。
- 原生文件对话框使用 `IFileOpenDialog` / `IFileSaveDialog`，支持打开文件、
  保存文件、选择目录、过滤器、多选、默认扩展名与覆盖确认；自动化测试覆盖
  COM 创建和配置，真实交互仍需 Windows 手工验收（**NOT VERIFIED**）。
- 原生 Toast 通知使用 WinRT `Windows.UI.Notifications`（`ToastGeneric`），支持
  标题、正文与可选 AppUserModelID；自动化测试覆盖 WinRT 激活、对象创建、XML 转义
  与参数校验。未打包桌面应用真实显示需要注册 AppUserModelID，通知中心交互仍为
  手工验收（**NOT VERIFIED**）。
- 渲染优先级：D3D11 硬件设备 → WARP（`FeatureLevel 11/10_1/10_0`）是 D3D 内部
  回退；CPU `SoftBackend` 只在显式配置或 `Y901_FORCE_SOFT` 时启用，**不是**
  D3D11 初始化失败后的自动切换。设备丢失（device lost）会触发重建与资源重传。
- DirectWrite fixture collection 使用项目内固定字体 bytes，仅测试可见；生产
  自研引擎路径（shaped D3D、`Y901_FONT=self`、forced-soft、原生弹层与 DPI 重建）
  使用 `DirectWriteFontLocator` 构建并发布仅含请求字族与 `FontPolicy` 回退字族的
  catalog，失败时回退旧的 `resolve_font_path` / `platform_fallback_paths` 路径。
  生产目录刷新在独立暂存缓存中重读命中的字体文件；size/last-write-time 只用于
  同一次构建内的文件去重，重读字节未变时保留原 `FontResourceId`，内容变化才
  分配新身份，因此同长度且恢复 last-write-time 的替换也不会绕过字节复核。
  `Y901_FONT=legacy` 与未启用 `shaping` 的默认 D3D 路径保持 DirectWrite
  `TextEngine`。
- 系统字体 `WM_FONTCHANGE` 走 150ms 去抖合并，只在帧边界重建字体后端；失败保留
  旧后端并按 250ms/500ms 有界重试，热刷新同样执行上述文件字节复核。去抖、帧
  边界替换、同元数据强制重读与失败回滚单测通过；真实系统字体安装/移除交互仍为
  **NOT VERIFIED**。
- 触控/手写笔通过 `WM_POINTER*` 接入统一 pointer 事件：`PT_TOUCH`/`PT_PEN`、
  多指独立身份、捕获丢失/取消、弹层 owner 客户区坐标、次键一致映射与笔悬停
  移动/取消；不启用 `EnableMouseInPointer`，传统鼠标捕获/滚轮路径保持不变。
  真实触控/笔硬件、压力/倾斜/橡皮擦、手掌拒绝、Raw Input 与 Windows Ink 手势
  仍未验收（**NOT VERIFIED**/未实现）。
- 已知缺口：`system_theme()` 为快照；`Options::theme_mode(ThemeMode::System)` 可
  opt-in 实时跟随窗口消息（只覆盖内置主题）；Raw Input 未实现。
  文本 selection/caret 已通过共享 AccessKit 桥映射；`scripts/uia-smoke.ps1` 已在
  当前源码上通过真实 HWND 的 UIA 树与动作冒烟（按钮、复选框、文本框、密码脱敏、
  滑块），但 Narrator 人工朗读/焦点顺序验收未在本轮重跑。

## Linux / X11

- 直接实现 X11 wire protocol；构建期不链接 `libX11`、`xcb` 或 `xkbcommon`，不编译
  C/C++ 源码。
- 运行时 GPU 路径按需动态加载系统 `libX11.so.6`、`libEGL.so.1` 与
  `libGLESv2.so.2`；缺少这些库时使用 CPU 软件上屏与 MIT-SHM/PutImage。
- EGL/GLES3 首帧懒初始化；瞬态初始化、surface resize 或提交失败时由 CPU 路径保底，
  并按 250ms / 500ms / 1000ms 有界退避最多重试 3 次，第 4 次连续失败后固定 CPU。
  `Y901_FORCE_SOFT` 与 WSL Mesa D3D12 安全守卫直接禁用 GPU 重试；真实驱动恢复尚未
  在本轮验证（**NOT VERIFIED**）。
- 需要可连接的 X server（无桌面环境可用 Xvfb）。剪贴板使用 X11 selection；
  文件拖放仅接收端 copy（主窗口与原生弹层目标）；键盘支持 Shift / AltGr /
  CapsLock、Unicode 与 legacy keysym、数字键盘、死键/Compose（系统 Compose 表与
  内置西欧后备）及 IBus 路径；
  通过私有 XKB 协议子集（`XkbUseExtension`/`XkbSelectEvents`/`XkbGetMap`）读取
  key types 与多 group keysyms，按 core `state` 的 group 位选择布局，并把
  `XkbMapNotify`/`XkbNewKeyboardNotify` 归一化为 `MappingNotify` 触发重拉映射。
  Xvfb 下 `us,de` 布局切换与 group-1 AltGr 键值已通过隔离 live 测试；真实桌面/
  硬件布局切换仍为 **NOT VERIFIED**。
- DPI 启动时综合 XSettings、`Xft.dpi`、XRandR 与物理尺寸；运行期刷新在多个活动
  输出间按窗口根坐标选择所在输出的物理 DPI（环境变量、XSettings 与 `Xft.dpi`
  仍优先），未命中输出时回退整屏估算。真实多屏硬件 DPI 切换仍未验证
  （**NOT VERIFIED**）。
- 生产软后端启动时通过 `LinuxFontLocator`（`fontdb`）构建只含请求字族与策略
  回退字族的 catalog；弹层与 DPI 缩放重建复用已枚举 face 和字体快照缓存。
  资源快照与系统字体签名在 Unix 上同时比较
  `dev/ino/ctime/ctime_nsec`，因此同长度且恢复 mtime 的文件替换不会复用
  旧字节或旧 `FontResourceId`；时间戳粒度极粗的文件系统上仍是 best-effort
  检测。
  目录失败时回退旧字体路径。系统字体热刷新通过精确结构化签名轮询、严格重扫与
  尺寸/主题/缩放校验后原子替换实现；运行期 `set_font` 与
  `Host::take_font_request` 也已接线，失败均保留旧后端。真实 X11 桌面运行与
  系统字体安装/移除交互仍为 **NOT VERIFIED**。
- 实验性原生弹层（`Options::native_popups(true)`）：每个弹层使用独立 X 连接上的
  `override-redirect` 表面，事件换算回主树坐标并复用同一棵 `UiTree`，支持按需
  键盘焦点/grab、`a11y` 下独立 AT-SPI 根与 XDND 文件拖放目标；Xvfb 已覆盖建面、
  重排/层级、焦点恢复、外部销毁回退与 XDND 握手/取消。真实桌面窗口管理器组合、
  多弹层嵌套 grab 与读屏器整体验收仍未完成（**NOT VERIFIED**）。
- 触控：支持 XInput2（XI2）2.2+ 主窗口触控闭环（`XIQueryVersion` 协商后以
  `XISelectEvents` 在 `XIAllMasterDevices` 上选择 TouchBegin/Update/End）。
  解码后的触点映射为统一 `RawEvent::Pointer*`（`PointerKind::Touch`、
  `MouseButton::Left`、FP1616 坐标、effective 修饰键与非零独立 `PointerId`）；
  多触点按 master/slave/touch id 独立跟踪，重复/未配对事件、非法坐标与过期
  序列栅栏 fail closed。窗口 UnmapNotify、外部失焦、指针 owner 切换/捕获丢失
  与连接终止会取消所有活动触点。无 `XInputExtension` 或版本低于 2.2 时降级
  传统核心指针路径；`X11Event` 公共枚举不扩大。真实触摸屏硬件、驱动手势、
  笔设备、`TouchOwnership` 与多设备热插拔未实现或未验收（**NOT VERIFIED**）；
  原生弹层仍走指针模拟路径。
- `scripts/atspi-smoke.sh` 已在当前源码上通过私有 session bus + AT-SPI registry +
  Xvfb 的树/动作冒烟（按钮、复选框、可编辑文本、滑块值、密码脱敏）。它不启动
  Orca，也不覆盖真实桌面会话或原生弹层多根。
- 已知缺口：真实桌面 X11/Orca 验收、真实触摸硬件/笔设备与驱动手势、真实桌面/
  硬件 XKB 多布局切换、多屏硬件 DPI 与真实输入法真机验收均为 **NOT VERIFIED**。

## Linux / Wayland（实验性）

- 独立 crate `y901-backend-wayland`，只在 `target_os = "linux"` 编译；默认
  feature 为空，必须显式启用 `y901/wayland`（或 `y901-shell/wayland`）。
- 后端选择：`Y901_BACKEND=wayland` 显式指定；仅当 `WAYLAND_DISPLAY` 存在且
  `DISPLAY` 不存在时才自动选择。`DISPLAY` 与 `WAYLAND_DISPLAY` 同时存在时保持
  X11/XWayland 历史行为。显式请求未编译的 Wayland 或未知值会 fail closed。
- 已实现：`xdg-shell` 顶层生命周期（`xdg_wm_base` v1..=6；从
  `xdg_toplevel.configure` 解析并去重 `activated`/`suspended` 两轴，映射为
  `RawEvent::Lifecycle`）、`wl_shm` CPU 上屏、基础原生 `xdg_popup`
  弹层（连续原生后缀的 `xdg_positioner`/`xdg_popup` 创建、configure 尺寸校验与
  ack、双缓冲 `wl_shm` 上屏、`popup_done` 关闭、多弹层按栈顺序复用与逆序销毁、
  同尺寸几何移动在 `xdg_popup` v3+ 且已映射时原地 `reposition`，旧版本或未映射
  层回退销毁重建；按锚点包含关系选择最近更早原生层作为直接父 `xdg_surface`，
  父层未映射时延迟创建子层；
  非法栈或锚点失败闭合回退 `InWindow`；输入原点固定在树内自然摆放矩形，不随
  compositor 调整漂移；`xdg_popup.grab` 在首次映射前安全接入：主表面兄弟层要求
  无其他 grabbing 弹层，嵌套层要求父层存活、身份匹配、已显式 grab 且为最顶层
  grabbing 弹层；已映射/重定位后按协议禁止补发 grab（`invalid_grab`），需要新
  grab 时必须销毁并重建）、`wl_seat` 指针/键盘/
  `wl_touch` 触摸事件（多触点独立身份、物理坐标换算、重复/未配对/错误 surface
  拒绝与稳定顺序 cancel）、
  私有纯 Rust XKB keymap 解析（keycodes/types/symbols、别名、最多 8 group 与
  type map/preserve）、Shift/AltGr/CapsLock 与 dead-key/Compose 状态机、客户端按键
  重复、`wp_viewporter`、机会式 `wp_fractional_scale_v1` / `zwp_text_input_v3` /
  `wl_data_device` UTF-8 文本剪贴板（路由到当前焦点窗口）与文件拖放（URI 接收；
  v3+ 仅协商 Copy，缺少 Copy 或非 Copy 动作保守取消，v1/v2 不发送 v3 `finish`），
  以及机会式 `wp_cursor_shape_manager_v1` / `wp_cursor_shape_device_v1.set_shape`
  枚举光标（按 `wl_pointer.enter` serial 提交 v1 六种形状，由 compositor 处理
  主题与缩放；协议缺失或没有 per-pointer device 时回退客户端侧
  `wl_pointer.set_cursor`：Xcursor 主题搜索 + 六种内置形状、`wl_shm` 表面、
  buffer scale 与热点）；`wp_presentation` v1..=2 记录
  `clock_id`、presented/discarded 计数、刷新周期与提交到呈现延迟，但只做统计/
  诊断，帧调度仍使用 `wl_surface.frame` callback；同时启用 `wayland,a11y` 时
  接入实验性主窗口与每个原生弹层的独立 AT-SPI 根，根 bounds 为 surface-local
  物理像素，键盘焦点来自 `wl_keyboard` 并按 `keyboard_surface` 归属，各根用
  独立的最近 `NodeIdMap` 回派动作；独立根未激活或快照失败时主树 fail-open，
  适配失败不影响窗口生命周期。
- 字体：软渲染通过私有 `WaylandFontLocator` / `WaylandFontSystem` 接入
  `FontContext`、`fontdb` 目录、`FontPolicy` 回退字族与
  `SoftBackend::new_with_font_context`；styled family/weight/style/stretch 与
  language 选择沿用 X11 的同一套身份与缓存契约。文件快照按长度、mtime 与
  Unix `dev/ino/ctime/ctime_nsec` 识别，同长度且恢复 mtime 的替换会重读字节并
  分配新 `FontResourceId`。真实 GNOME/KDE/Weston 字体目录与系统字体替换仍为
  **NOT VERIFIED**。
- 真实运行验证：Weston 9 headless 首帧与 frame callback 验证
  `wp_presentation` 的 `clock_id`、`presented`、刷新周期、延迟、`discarded=0`
  与待定 feedback 清理；headless 原生弹层冒烟验证 `xdg_popup` 建面、
  configure/ack、首帧呈现、`popup_done` 与非法锚点回退 `InWindow`，以及双弹层栈
  同时创建、关闭栈顶后保留底层 surface 与计数，以及锚点位于父层矩形内的
  `submenu` 成为嵌套 `xdg_popup`、父表面坐标换算、关闭重开子层不重建父层；
  Weston X11 后端
  `seat=true pointer=true keyboard=true`；双窗口跨连接 UTF-8 文本剪贴板往返与
  `wl_data_source` cancelled 清理；Weston 9 不实现 `wp_cursor_shape_v1`，回退路径下
  `xdotool` 注入六区域验证六种内置光标形状的 24×24 表面与热点；`setxkbmap de`
  注入 German 布局后验证物理 Z/Y、AltGr+E=`€`、
  `dead_acute`+e=`é`、CapsLock/AltGr 组合与关闭 CapsLock 后恢复；父层由主表面
  pointer click serial 显式 grab 后，嵌套子层消费 `keydown` 产生的新 keyboard
  serial，关闭子层保留父层 grab。九项都由当前工作树
  的 ignored 测试在临时 compositor 下执行，不依赖系统已安装输入法或桌面。
- 明确缺口：完整 IME、非 Latin 布局、GNOME/KDE 等真实桌面多 group/多布局切换、
  XKB options 与非文本扩展字段仍未验收；剪贴板仅支持 UTF-8 文本，不处理图像/
  富文本/PRIMARY，真实桌面应用与输入法互操作未验收；真实 fractional compositor
  与多输出迁移未验证（主表面与每个原生弹层已各自创建 `wp_fractional_scale_v1`
  并按 `wl_surface.enter` / `leave` 跟踪自身输出整数 scale，弹层 scale 变化原地
  重建软渲染目标/物理缓冲，已由 crate 单测覆盖）；
  支持 `wp_cursor_shape_v1` 的真实 compositor 路径、真实桌面 Xcursor 主题视觉与
  高 DPI/fractional 光标渲染未验证；无自适应帧调度、presentation queue 或多输出刷新预测；
  真实 GNOME/KDE 激活/遮挡/锁屏生命周期时序未验收；原生弹层已覆盖主表面兄弟层
  与“父层显式 grabbing 且为最顶层”的嵌套 grab，Weston 9 真实冒烟验证到两层，
  但三层以上真实交互、真实 v3 重定位 compositor、真实
  桌面多弹层交互、外部点击/键盘焦点转移自动 dismiss 与独立 IME 未验收；DnD 无发送端 API；
  无 GPU/dmabuf；
  `wl_touch` 已作基础映射但真实触摸屏/compositor 注入、多指手势、
  手掌拒绝与 shape/orientation 未验收；AT-SPI 适配器尚未在真实 GNOME/KDE/Orca 验收
  （**NOT VERIFIED**）；平台文件对话框/通知仍为
  X11/Win32/Web 路径。详见 [design/wayland-backend.md](design/wayland-backend.md)。

## Web / wasm32

- 目标为 `wasm32-unknown-unknown`；默认路径是 CPU 软光栅 + Canvas 2D 局部更新。
- `webgl` feature（由 `y901`/`y901-shell` 转发）可启用 WebGL2 实例化绘制；无可用
  上下文时回退 Canvas2D，并实现上下文丢失后的资源重建/重传路径。
- 使用 Pointer Events、隐藏 input IME、Fullscreen API 和浏览器剪贴板权限模型；
  所有活动鼠标/触摸/笔指针按 `pointerId` 独立捕获并进入统一 `RawEvent::Pointer*`，
  `pointercancel`/`lostpointercapture`、窗口 blur 与页面隐藏均会取消活动指针并
  释放捕获，canvas 显式设置 `touch-action: none`。真实多指硬件与跨浏览器验收
  仍为 **NOT VERIFIED**。
- 字体只接受调用方显式提供的 bytes 与可选 collection face index；不枚举系统字体，
  不使用 CSS `FontFace` 匹配。
- `scripts/web-build.ps1 -Profile release` 校验入口导出，以 `LTO=fat` /
  `codegen-units=1` 构建，并执行 1.75–2.5 MiB 的 release wasm 体积硬预算；
  `-DevTools` 不得进入 release bundler。
- `scripts/web-smoke.mjs` 可在已安装 Chrome/Chromium 与 Node.js 的环境中，对
  dev/`-DevTools` bundle 做真实无头浏览器启动、字体加载、Canvas 2D 或
  WebGL2/SwiftShader 首帧与 debug 快照冒烟；`--page a11y-form` 另可检查
  `-A11y` bundle 隐藏 ARIA 镜像的序列化 DOM 契约，并通过 CDP
  `Accessibility.getFullAXTree` 检查 Chrome AXTree（角色、表单状态、敏感脱敏、
  表格与活动单元格）。`--interaction` 进一步通过 CDP 验证真实鼠标/键盘/文本
  输入、剪贴板往返、焦点与隐藏代理、`DPR=2` 缩放、指针取消、窗口/可见性生命周期
  以及 A11y 表单的 DOM/AXTree 动态更新与脱敏；普通 `-A11y` bundle 仍单独验证
  不依赖 DevTools 探针即可启动。该项已接入每周/手动平台冒烟工作流，但不是每次
  PR 的必跑项，也不覆盖真实 GPU/驱动、上下文丢失恢复、真实系统 IME、物理输入
  硬件、跨浏览器或真人读屏器验收。
- Web 为 T3：不提供 OS 原生弹窗或 spawn 进程，剪贴板/全屏/IME 行为受浏览器安全
  模型限制，真实浏览器读屏器/IME/跨浏览器验收未在本轮执行（NOT VERIFIED）。

## 构建矩阵

```powershell
# Windows / 当前宿主
cargo check --locked --workspace --all-targets

# wasm32
cargo check --locked --workspace --all-targets --target wasm32-unknown-unknown

# Linux / X11 目标（工具链安装该 target 时）
cargo check --locked --target x86_64-unknown-linux-gnu -p y901-backend-x11

# Linux / Wayland（实验性；只在 Linux 目标解析 wayrs 依赖）
cargo check --locked -p y901-backend-wayland --features shaping,a11y
```

完整 Web 构建见 [WASM.md](WASM.md) 与 [runbooks/web.md](runbooks/web.md)；
X11 运行细节见 [runbooks/x11.md](runbooks/x11.md)。

## 零 C 边界

Y901 不编译 C/C++ 源码，也不携带需要本机 C 工具链的 build script。例外是平台
ABI 绑定与运行时系统库：

- Windows API 通过 `windows-sys` 等白名单平台绑定声明，不编译 C 源码。
- X11 通过协议字节和系统 ABI 调用；GPU 路径在运行时 dlopen 系统 Xlib/EGL/GLES。
- EGL/GLES3 属于部署期系统图形能力，不是 Y901 的构建期 C 依赖。

这不等同于“运行时不依赖任何系统库”，也不等于允许任意 `-sys` crate；实际守卫见
[ZERO_C_PROOF.md](ZERO_C_PROOF.md) 与 `crates/y901-shell/tests/no_c_deps.rs`。

## 已知出范围项

- macOS 后端与 NSAccessibility。
- Android、iOS。
- 原生 Wayland 的完整剪贴板（图像/富文本/PRIMARY）/IME/非 Latin 布局与真实桌面
  多布局切换/GPU 能力（实验性后端之外的工作），以及真实桌面 AT-SPI/Orca
  无障碍验收与生产级读屏承诺。
- 浏览器生产级读屏承诺、OS 原生弹窗与进程 spawn。
- 彩色字形完整支持、平台 locator 发现真实系统 CFF OTC、穷尽的复杂脚本排版与
  所有平台真实硬件验收。
