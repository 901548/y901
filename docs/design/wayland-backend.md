# 原生 Wayland 后端（实验性）

> 状态：**Experimental / 实验性**。`y901-backend-wayland` 已实现基础原生
> Wayland 窗口、`wl_shm` 软件上屏、`wl_seat` 指针/键盘/触摸、`xdg-shell`
> 生命周期、原生 `xdg_popup` 弹层（主表面/父弹层父子链、configure/ack、上屏、
> `popup_done`、显式 grab 安全策略、失败闭合回退）与 `wl_data_device` UTF-8 文本剪贴板，以及机会式
> `wp_cursor_shape_v1` compositor 光标（不可用时回退 `wl_pointer.set_cursor`
> 的 Xcursor 主题 + 内置形状）。主表面与每个原生弹层各自跟踪
> `wp_fractional_scale_v1.preferred_scale` 与所在输出整数 scale。键盘已接入私有
> 纯 Rust XKB keymap 解析与
> dead-key/Compose 状态机，并通过 `wp_presentation` feedback 记录呈现延迟与刷新
> 周期诊断；同时启用 `a11y` 时接入实验性主窗口与原生弹层独立 AT-SPI 适配器。它在真实 Weston
> compositor 下通过首帧、seat、双窗口剪贴板、六形状光标、German
> QWERTZ/AltGr/CapsLock/dead-key、单弹层、双弹层栈、嵌套弹层与嵌套 grab 共
> 9 项冒烟测试。它不是
> X11 后端的替代品，也没有达到与 Win32/X11 相同的支持承诺；默认 Linux 后端仍是
> X11。
>
> **不得**把本文描述为“Wayland 支持已完成”。剪贴板仅覆盖 UTF-8 文本；光标在
> Weston 9 只验证客户端回退路径的内置形状与表面缓存，`wp_cursor_shape_v1`
> 真实 compositor 路径与真实桌面 Xcursor 主题视觉、高 DPI 渲染均未验收；
> 完整 IME、GNOME/KDE 等
> 真实桌面多布局切换与非 Latin 布局、分数缩放、真实桌面激活/挂起生命周期与
> 多弹层交互、平台服务仍有明确缺口；真实触摸屏与多指手势验收尚未完成；
> AT-SPI 主窗口与每个原生弹层各有独立根，均
> 使用 surface-local 物理像素 bounds，
> 真实 GNOME/KDE/Orca 验收尚未完成，见 §6。

## 1. 支持等级与启用方式

| 项目 | 状态 |
|---|---|
| 编译目标 | `target_os = "linux"`；其它目标编译空壳 |
| 默认 Linux 后端 | X11（不因存在 `WAYLAND_DISPLAY` 而改变历史默认，除非下文条件成立） |
| 启用 feature | `y901/wayland` → `y901-shell/wayland` → `dep:y901-backend-wayland` |
| 可选 AT-SPI | 同时启用 `y901/wayland,a11y`；shell 弱转发到 `y901-backend-wayland?/a11y` |
| 默认 feature | 仍为空；`wayland` 不会自动启用 |
| 平台选择 | `Y901_BACKEND=x11` 或 `Y901_BACKEND=wayland` |
| 自动选择 | 仅在启用 `wayland` feature、存在 `WAYLAND_DISPLAY` 且不存在 `DISPLAY` 时选 Wayland |
| 缺 feature 的显式请求 | `Y901_BACKEND=wayland` 返回可读错误，不静默回退 |
| 未知 `Y901_BACKEND` 值 | 返回可读错误（fail closed） |

`DISPLAY` 与 `WAYLAND_DISPLAY` 同时存在时保持 X11/XWayland 历史行为；想使用原生
Wayland 必须显式设置 `Y901_BACKEND=wayland`。

Wayland 会话没有 XWayland 时，XSettings 等 X11 专用平台服务不可用。shell 的
`system_clipboard()` 与窗口后端使用同一选择规则：启用 `wayland` feature 且选择
原生 Wayland 时，UTF-8 文本剪贴板经当前获得键盘焦点的 Wayland 窗口桥接；文件
对话框、通知与系统主题等仍以 Win32/X11/Web 路径为主，不会因启用 Wayland 窗口
后端而自动获得。指针光标优先使用 compositor 的
`wp_cursor_shape_manager_v1` / `wp_cursor_shape_device_v1.set_shape`（用户主题与
缩放由 compositor 负责）；协议不可用时回退到客户端侧
`wl_pointer.set_cursor`（Xcursor 主题搜索 + 六种内置形状），不依赖 X11/XWayland。

## 2. 架构

- **只做平台层**：`y901-backend-wayland` 实现 `y901-runtime` 的
  `PlatformRuntime` / `WindowBackend` / `SessionSpawner`；UI 树、布局、事件路由、
  焦点、文本 shaping 与软光栅继续复用 `y901-ui` / `y901-runtime` /
  `y901-render`，没有复制一套 UI 架构。
- **每窗口一条连接**：每个窗口线程拥有自己的 `wayrs_client::Connection` 与
  `State`，与 X11 的每窗口线程模型一致；多窗口会话由 runtime 的
  `run_session` / `run_many` 调度，不共享可变连接。
- **协议实现**：纯 Rust `wayrs-client` + `wayrs-protocols`；依赖只在 Linux 上
  解析，不引入 C/C++ 源码构建。`libc` 仅用于 `poll`、`pipe2`、`memfd_create`、
  `mmap` 与 `clock_gettime` 系统调用。
- **上屏**：`SoftBackend` 生成 ARGB8888 像素，复制到 `memfd` 支撑的
  `wl_shm` buffer；双缓冲 + `wl_buffer.release` 回收。resize 时旧 buffer 先进入
  retire 列表，只有收到 `release` 后才销毁并 `munmap`，避免 compositor 仍读取
  共享内存时释放造成 use-after-free。
- **帧节流**：每帧提交 `wl_surface.frame` callback；没有可用 buffer 时返回
  `RenderOutcome::RetryScheduled`，不阻塞 UI 线程。
- **原生弹层（`xdg_popup`）**：当树处于 `PopupHosting::NativeWhenClipped` 且
  `native_popup_stack()` 返回连续原生后缀时，按层创建独立 `wl_surface` /
  `xdg_surface` / `xdg_positioner` / `xdg_popup`，支持 `wp_viewporter` 与双缓冲
  `wl_shm` 上屏。层按自底向上顺序创建；若某层锚点完整落在更早原生层的自然矩形
  内，则选择最近的包含层作为直接父 `xdg_surface`，否则保持主表面兄弟层。嵌套层
  的 positioner 逻辑尺寸与锚点换算到直接父表面坐标系，父层尚未 configure/上屏时
  先等待重试，不提前创建子层。`PopupOrigin` 固定在树内自然
  摆放矩形，不随 compositor configure 的 x/y 漂移；指针 enter/motion 与触摸
  down 通过该原点投回窗口物理坐标。`xdg_popup.configure` 的宽高必须与请求的
  逻辑尺寸一致，非法位置或尺寸不匹配 fail closed；ack 后重绘提交。
  `popup_done` 关闭对应 token 的弹层；`wl_keyboard.leave` 与键盘能力移除会把
  全部原生弹层标为 dismiss（销毁时按归属清理触点与 surface）。几何或协议失败
  时销毁全部原生弹层并回退 `PopupHosting::InWindow`
  （`native_popup_fallbacks`），不静默重试同一失败输入。同一批多弹层复用连续
  前缀，从栈顶（Vec 尾部）逆序销毁；没有可用 buffer 时保留 `needs_repaint`
  并在后续帧重试。前缀内弹层 id、父表面与逻辑尺寸不变但 rect/anchor 移动时，
  已 configure 并上屏且 `xdg_popup` v3+ 的层通过 `xdg_popup.reposition` 原地
  重定位，保留 `wl_surface`/`xdg_surface`/`xdg_popup`；旧 compositor 或尚未
  映射的层仍在安全边界销毁重建。重定位后等待新的 configure/ack 再提交内容，
  输入原点 x/y 跟随树内自然矩形。能力摘要暴露 `native_popups_created/active`、
  `popup_configure_acks`、`popup_frames_presented`、
  `native_popup_dismissals` 与 `native_popup_fallbacks`。`xdg_popup.grab` 只在
  首次映射前评估一次：目标必须可聚焦、焦点归属一致、无 modal/overlay、seat 与
  可用按下 serial 齐全；主表面兄弟层要求当前没有其他 grabbing 弹层，嵌套层则
  要求父层仍存活、`wl_surface` 身份匹配、已显式 grab 且仍是最顶层 grabbing
  弹层。策略拒绝不消费 serial，已发送的 serial 绑定 token 防重复。协议禁止对
  已映射弹层发送 `grab`（`invalid_grab`），`reposition` 也不能新增 grab，因此
  当前只在首次 `wl_surface.commit`/映射前评估一次；真实桌面自动 dismiss 与外部
  交互仍未验收，不声称所有弹层都会自动 dismiss。
- **呈现反馈**：绑定 `wp_presentation`（v1..=2）并记录 `clock_id`；每次有效渲染
  在 `wl_surface.commit` 前请求一次性 `wp_presentation_feedback`，最多保留 64 个
  待定 feedback。`presented` / `discarded` 计数保存在 crate-private 能力摘要中；
  `presented` 解析 64 位秒与纳秒时间戳、刷新周期、sequence 与 flags，并用
  `clock_gettime` 在同一 clock 读取提交时间计算呈现延迟。时间戳非法、clock 不可读
  或 presented 早于提交时间时保持延迟未知。feedback 是一次性对象，compositor 发送
  终态事件后自动销毁；达到待定上限时跳过新 feedback 请求，不阻塞渲染。该反馈仅
  用于统计/诊断，帧调度仍使用 frame callback，不实现自适应帧调度或呈现队列。
- **窗口生命周期**：绑定 `xdg_wm_base`（v1..=6），从 `xdg_toplevel.configure`
  的完整状态快照解析 `activated`(4) 与 `suspended`(9)；两轴独立跟踪并在
  `xdg_surface.configure` 被接受后以 `RawEvent::Lifecycle` 上报。初始基线与
  `AppHost` 一致（激活且未挂起），只在真实转换时上报，重复 configure 去重；
  首轮 configure 若未置 `activated` 会在首批事件中上报 `Deactivated`。该状态
  表示 compositor 的顶层激活/重绘挂起语义，不等同于键盘指针焦点，也不由后端
  强制丢弃后续帧提交，应用通过 Host 生命周期回调决定是否暂停工作。
- **剪贴板**：`wl_data_device` selection 属于获得键盘焦点的连接；进程内
  `ClipboardHub` 将 `y901_shell::clipboard` 的同步调用路由到当前焦点窗口。窗口在
  输入事件中记录 serial，在事件循环推进时提交 `set_selection`；远端 selection
  经 `wl_data_offer.receive` 与后台有界 pipe 读取（16 MiB 上限、UTF-8 校验、5 秒
  总超时）预取并缓存；失焦销毁 offer 并清除远端缓存，自有 `wl_data_source` 保留到
  compositor 发出 `cancelled`。没有焦点窗口时 fail closed，不伪造 serial。
- **逻辑/物理像素**：整棵 UI 树按物理像素布局；`wl_pointer` 的逻辑坐标乘以
  当前 scale 后进入 UI，`wl_touch` 同样按当前 scale 换算。IME 光标矩形反向除以
  scale，转换为 surface-local 坐标。窗口通过 `wl_surface.enter` / `leave` 跟踪
  surface 当前所在输出；每个 `wl_output` 的整数 scale 独立保存，surface 的整数
  scale 取当前所在输出的最大值，只有在尚未收到任何 enter 时才回退到全局最大整数
  scale。
- **触摸**：`wl_seat.capabilities` 的 Touch 能力创建 `wl_touch`，能力移除或窗口
  销毁时调用 v3+ `release`。`down` 先校验 surface 属于当前窗口，再占用活动 ID；
  `motion`/`up` 只接受活动 ID，负 ID、重复 down、未配对事件和非有限坐标 fail
  closed。Wayland 触摸 id 映射为 `PointerId(id + 1)`，避免与
  `PointerId::MOUSE == 0` 冲突；坐标按当前 scale 换算为窗口物理像素。`up` 使用
  最后记录位置，`cancel` 清空全部活动触点并按原始 ID 升序逐个发出
  `PointerCancel`；成功 `down`/`up` 更新剪贴板桥输入 serial。`frame`、`shape`
  与 `orientation` 当前不参与基础指针映射。
- **指针光标**：启动时机会式绑定 `wp_cursor_shape_manager_v1`（v1..=2）；
  seat 提供 pointer capability 时为其创建 `wp_cursor_shape_device_v1`。在
  `after_frame` 按最近指针坐标调用 `tree.cursor_at`，在最近一次
  `wl_pointer.enter` serial 下发送 `set_shape`，枚举值固定为 v1 的
  `Default`/`Pointer`/`Text`/`EwResize`/`NsResize`/`Grab`；leave 或重新 enter
  会清空已应用状态并在新 serial 下重发，pointer capability 移除或窗口销毁时销毁
  device/manager。compositor 路径不创建客户端光标表面，scale 变化也不重建表面。
  协议缺失或没有可用 device 时回退客户端路径：按 `XCURSOR_THEME` /
  `XCURSOR_SIZE` / `XCURSOR_PATH` /
  `XDG_DATA_DIRS` / `HOME` 搜索并解析 Xcursor 主题（含 `Inherits` 链、字节/尺寸
  上限与畸形输入拒绝）；主题缺失时回退到 6 种内置形状（`Default`、`Pointer`、
  `Text`、`ResizeHorizontal`、`ResizeVertical`、`Grab`）。每个形状缓存独立的
  `wl_shm` ARGB8888 `wl_surface`，按窗口 scale 选择 `wl_surface.set_buffer_scale`
  与 surface-local 热点。仅在 `wl_pointer.enter` 记录最新 serial 后才调用
  `wl_pointer.set_cursor(serial, surface, hotspot_x, hotspot_y)`；leave、失焦或
  seat 移除会清空 serial 与应用状态，scale 变化时先取消光标再重建表面，窗口销毁
  前取消光标并销毁缓存表面。两条路径不会在同一 pointer 上混用。
- **键盘与 Compose**：私有 `keymap` 模块解析 compositor 下发的展开后 XKB 文本
  keymap（`xkb_keycodes` / `xkb_types` / `xkb_symbols`、key alias、最多 8 个
  group 与 type map/preserve）。`xkb_compatibility` / `xkb_geometry` 与 key 内的
  `repeat` / `action` 等非文本字段按跳过处理，`include` 按 fail-closed 拒绝；只有
  未收到 keymap 或 keymap 不可解析时才回退内置 US，一旦加载有效 keymap，未映射
  物理键不产生事件。`keysym` 模块解码 ASCII/Latin-1、Unicode、legacy、数字键盘
  与导航/功能 keysym；`compose` 模块从 `XCOMPOSEFILE` 或 locale
  `compose.dir`/`locale.alias` 解析有界 Compose 表并提供内置西欧后备，处理 dead
  key 与 `Multi_key` 序列。KeyDown 的翻译结果会保存到 KeyUp；重复按键按当前
  modifiers/group 重新解析且 dead key 不重复；失焦清空 pressed、repeat、Compose
  与 keymap 状态。
- **唤醒**：`Waker` 通过非阻塞 pipe 唤醒 `poll`，支持 runtime 任务/命令在窗口
  空闲时立即推进。
- **无障碍（opt-in）**：`a11y` feature 使用共享的
  `y901-a11y::platform::unix_atspi::UnixAtspi`。Wayland 不暴露全局窗口坐标，
  根 bounds 固定为 surface-local 物理像素 `(0,0)..(width,height)`。主 surface 与
  每个原生 `xdg_popup` 各自拥有独立 root 与 `NodeIdMap`；弹层子树按弹层原点
  平移并按表面实际物理尺寸缩放，合成根使用稳定、非用户文本的标签。渲染同样
  按表面自身物理尺寸与 DPI 重新测量、排版，返回前恢复主窗口度量布局和全局
  矩形；输入仍使用主窗口 scale 投回。键盘焦点来自
  `wl_keyboard` 的 enter/leave，并按 `keyboard_surface` 区分主窗口与具体弹层，
  不根据指针或应用状态猜测。每次渲染帧边界与空闲 `refresh_a11y` 会推送语义快照
  并回派异步动作；未知、已删除或合成根节点丢弃，适配器异常不影响窗口生命周期。
  独立弹层根只在当前帧成功提交且 AT-SPI 客户端已连接时过滤主树中的对应弹层；
  快照缺失、重基准失败或适配器未激活时 fail-open，弹层保留在主树。

## 3. 协议与能力矩阵

| 能力 | 实现 | 真实运行验证 |
|---|---|---|
| `xdg-shell` 顶层窗口 / configure / ack / close | 是 | Weston headless 首帧通过 |
| `wl_compositor` + `wl_surface` 生命周期 | 是 | 同上 |
| `wl_shm` + `wl_buffer` release | 是（双缓冲、retire-on-release） | 首帧提交与 frame callback 通过 |
| `wl_seat` / `wl_pointer` / `wl_keyboard` / `wl_touch` 基础事件 | 是（touch 见下行） | Weston X11 后端 seat 冒烟与 German keymap 按键注入冒烟通过；touch 为 crate 单测 |
| 键盘重复 | 客户端按 `repeat_info` 实现，重复时按当前 modifiers/group 重解析；dead key 不重复 | 单测覆盖；未做真实长按重复验收（**NOT VERIFIED**） |
| XKB keymap 解析 / 多 group / 死键 / Compose | 是：私有纯 Rust 有界 XKB 文本解析（keycodes/types/symbols、别名、最多 8 group、type map/preserve）、keysym 转换与本地 Compose 状态机；无有效 keymap 时才回退 US | crate 单测 + Weston German QWERTZ/AltGr/CapsLock/dead_acute 冒烟通过；非 Latin 布局、GNOME/KDE 真实多布局切换与完整 IME 未验收 |
| `zwp_text_input_v3` preedit/commit/surrounding/content-type | 基础接入：enable/disable、保守 `set_content_type` 映射与状态去重、有界 surrounding-text、`delete_surrounding_text` 受控删除、`set_cursor_rectangle` 与 preedit/commit | Weston 9 无该协议；真实输入法与候选窗 **NOT VERIFIED** |
| `wl_data_device` 文件拖放（URI list、接收端 Copy-only） | 基础接入：仅在 `wl_data_device.enter` 后对 DnD offer 协商动作；v3+ 在 `source_actions` 含 Copy 时发送 `set_actions(Copy, Copy)` 与 `accept`，仅在 `action == Copy` 后于 drop 请求 `finish`；v1/v2 不发送 v3 请求且不调用 `finish`；缺 MIME、非 Copy、Move/Ask、未知 surface 或非法状态均保守销毁 offer；坐标按当前表面原点/主 scale 投回窗口物理坐标 | crate 单测覆盖版本/动作/MIME/坐标边界；未做真实 DnD 注入、无发送端 API，**NOT VERIFIED** |
| 剪贴板 selection 读写 | UTF-8 文本（`text/plain;charset=utf-8` / `UTF8_STRING` / `text/plain`），路由到焦点窗口，后台 pipe 有界读取 | Weston X11 后端双窗口跨连接读写与 source cancelled 清理冒烟通过；图像/富文本/PRIMARY 与真实桌面互操作未验收 |
| `wp_viewporter` | 是（逻辑 destination + buffer scale 1） | Weston headless `viewport=true` 路径通过 |
| `wp_fractional_scale_v1` | 协议存在且 viewporter 可用时为主表面与每个原生弹层表面分别创建对象；低于 1.0 或非法 preferred scale 忽略并保留回退 | crate 单测覆盖 per-surface preferred scale、主/弹层隔离与回退；Weston 9 无该协议；真实 fractional compositor 验收 **NOT VERIFIED** |
| 多输出整数缩放 | 按 `wl_surface.enter` / `leave` 跟踪主表面与原生弹层各自所在输出，每个 `wl_output` 独立记录整数 scale；主表面取自身输出最大值（未收到 enter 前回退全局最大值），弹层取自身输出最大值并回退到主窗口当前 scale | crate 单测覆盖 enter/leave、多输出取最大、弹层独立 fractional 优先、非法值忽略与回退；真实多输出迁移验收 **NOT VERIFIED** |
| `wp_presentation` | 绑定 v1..=2，记录 `clock_id`；每个渲染提交请求一次性 feedback，统计 presented/discarded，解析刷新周期、sequence/flags 并以同一 clock 计算提交到呈现延迟；最多 64 个待定；仅诊断，节流仍用 frame callback | Weston 9 headless 首帧冒烟通过：收到 `clock_id` 与 `presented`、刷新周期及延迟有值、`discarded == 0`、待定项清空；真实桌面多输出/可变刷新率与自适应调度未验收 |
| `xdg_shell` 顶层窗口 | 绑定 v1..=6；configure/ack/close、最大/全屏、`activated`/`suspended` 独立两轴去重并映射到 `RawEvent::Lifecycle` | Weston headless 首帧/单弹层/双弹层栈/嵌套弹层与 X11 后端 seat/剪贴板/光标/keymap/嵌套 grab 共 9 项冒烟通过；激活/挂起真机顺序与 GNOME/KDE 验收 **NOT VERIFIED** |
| `xdg_popup` 原生弹层 | 连续原生后缀的 `xdg_positioner` + `xdg_popup`；按锚点包含关系推导自底向上父子链并换算到父表面坐标系、有限值/边界校验、configure 尺寸校验与 ack、`wl_shm` 双缓冲上屏、`popup_done` 关闭、多弹层按栈顺序复用与逆序销毁、失败闭合回退 `InWindow`；同尺寸几何移动在 v3+ 且已映射时用 `xdg_popup.reposition` 原地更新，否则重建；输入原点固定在树内自然摆放矩形；每弹层独立 `wp_fractional_scale_v1` 与输出跟踪，scale 变化时原地重建软渲染目标/物理缓冲；`xdg_popup.grab` 覆盖主表面兄弟层及父层已显式 grabbing 且为最顶层的嵌套层，且只允许在首次映射前发送 | Weston 9 headless 单弹层、双弹层栈与两层嵌套弹层冒烟通过（configure/ack/首帧、关闭栈顶保留底层、`popup_done`、非法锚点回退 `InWindow`）；X11 后端两层嵌套 grab 冒烟通过（父层消费主表面 pointer serial，子层消费更新后的 keyboard serial，销毁子层保留父层 grab）；crate 单测覆盖嵌套父链/几何换算、reposition 准入条件、grab 策略与弹层 per-surface fractional/output 回退；Weston 9 为旧 `xdg_wm_base`，v3/真实桌面（GNOME/KDE）重定位、外部点击/键盘焦点转移自动 dismiss、真实 fractional 输出 **NOT VERIFIED**；`grab` 仅允许首次映射前，已映射后为协议错误（需销毁重建） |
| 光标形状 / `wp_cursor_shape_v1` | 机会式 `wp_cursor_shape_manager_v1` + per-pointer device + `set_shape`（v1 六种枚举）；协议缺失时回退客户端 `wl_pointer.set_cursor`（Xcursor 主题 + 6 种内置形状、`wl_shm` 表面、buffer scale 与热点） | 单测固定六种 v1 枚举值；Weston 9 无该协议，客户端回退的六区域六形状冒烟通过；支持 `wp_cursor_shape_v1` 的真实 compositor 路径、真实桌面 Xcursor 主题视觉、高 DPI/fractional 渲染 **NOT VERIFIED** |
| 触摸 | 是：`wl_touch` down/motion/up/cancel → `RawEvent::Pointer*`；ID+1、scale 换算、多触点独立跟踪、重复/未配对/错误 surface 拒绝与稳定顺序 cancel | crate 单测覆盖精确事件序列与边界；真实触摸屏/compositor 注入、多指手势协调、palm rejection、pressure/shape/orientation 与真机热插拔 **NOT VERIFIED** |
| 无障碍（AT-SPI） | **实验性 opt-in**：`wayland,a11y` 接入主 surface 与每个原生 `xdg_popup` 的独立 AccessKit Unix adapter；根 bounds 为 surface-local 物理像素，焦点来自 `wl_keyboard` 且按 `keyboard_surface` 归属，各 adapter 用局部 `NodeIdMap` 回派动作；独立根未激活/快照失败时主树 fail-open | crate 单测覆盖 bounds/焦点/独立映射/主树过滤/动作回派；真实 GNOME/KDE compositor 与 Orca **NOT VERIFIED** |
| GPU / dmabuf | **否**；只有 CPU `wl_shm` | — |

## 4. 窗口与事件语义

- 启动时绑定 `wl_compositor`、`wl_shm`、`xdg_wm_base`（v1..=6），机会式绑定
  `wl_seat`、`wp_viewporter`、`wp_fractional_scale_v1`、
  `wp_presentation`、`wp_cursor_shape_manager_v1`、`zwp_text_input_manager_v3`、
  `wl_data_device_manager`。
- `xdg_wm_base.ping` 立即 `pong`；`xdg_surface.configure` 与
  `xdg_toplevel.configure` 合并处理，ack 最后一个 serial。
- `width/height == 0` 的 configure 保留客户端当前逻辑尺寸；非零时采用 compositor
  建议尺寸。
- `maximized` / `fullscreen` 状态从 `states` 数组解析并更新内部状态；
  `set_fullscreen` 只发送协议请求，最终状态以 configure 为准。
- `xdg_toplevel.configure.states` 同时解析 `activated` 与 `suspended`；缺失位按
  完整快照语义视为 false，未知状态值与不完整尾部忽略。两轴转换只在
  `xdg_surface.configure` 被接受后上报 `Activated`/`Deactivated` 与
  `Suspended`/`Resumed`，同一 configure 同时改变两轴时固定按激活轴、挂起轴顺序。
- `apply_window_attributes` 支持最小/最大尺寸与 resizable=false（通过
  `set_min_size`/`set_max_size`）；不支持客户端指定顶层位置。
- `request_focus` 明确返回不支持：Wayland 协议不允许客户端抢占焦点。
- `take_system_theme_update` 返回 `None`：Wayland 没有跨 compositor 的系统主题
  协议，不伪造更新。
- 关闭请求映射为 `RawEvent::Close`；窗口错误通过 `take_forced_close` 与
  `render` 的 `Err` 传播，不 panic。
- 原生弹层计划只接受 `native_popup_stack()` 的连续原生后缀；重复 id、z_index
  错位、非连续层或超过 `MAX_NATIVE_POPUP_LAYERS` 均失败闭合。被裁剪的主窗口、
  工具提示与模态 `NativePopupPlan::Modal` 不创建原生表面（模态会关闭已有原生
  弹层）；`NoStack`/`NoSurface` 同样销毁已有弹层。弹层逻辑尺寸按
  `ceil(physical / scale)` 计算；完全越界的锚点视为非法输入，零尺寸点锚点按
  1×1 处理；`Below`/`Above`/`Left`/`Right` 映射到 positioner 的
  anchor/gravity，constraint adjustment 固定为 `FlipX|FlipY|SlideX|SlideY`。
  compositor 返回的 configure 位置只做有限值校验，不改变 UiTree 命中或输入
  投影原点。弹层创建前置条件为主 surface 已映射并完成首帧提交。
- 每个原生弹层在创建 `wl_surface` 后若 `wp_fractional_scale_v1` 可用则创建自己的
  fractional scale 对象，并处理自身的 `wl_surface.enter` / `leave` 输出事件；
  渲染 scale 优先取 own preferred scale，其次取 own 输出最大整数 scale，再回退到
  主窗口当前 scale。scale 变化时保持表面、`xdg_surface`、`xdg_popup` 与 configure
  状态不变，只原地重建软渲染目标、物理缓冲尺寸（无 viewporter 时同时更新
  `buffer_scale`）并请求重绘；重绘会按该表面物理尺寸与 DPI 重新测量、排版
  弹层，完成后恢复主窗口度量状态，A11y 子树边界同样缩放到表面物理尺寸。
  主窗口 scale 或逻辑尺寸变化仍销毁全部原生弹层。弹层的输入/IME 原点换算
  仍使用主窗口 scale，因为 surface-local 逻辑坐标不由弹层缓冲 scale 改变。
- 原生弹层锚点/矩形变化但 id、父窗口几何与逻辑尺寸保持不变时，若
  `xdg_popup.version() >= 3` 且该层已完成 configure 并至少上屏一次，则新建并
  配置 `xdg_positioner` 后调用 `xdg_popup.reposition`，再请求重绘；新位置由后续
  `xdg_popup.repositioned` + configure/ack 生效。较旧 compositor、未映射层或
  尺寸变化会拒绝复用该前缀项并走销毁重建，避免对未映射表面或 v1/v2 对象发送
  非法请求。重定位只更新树内自然矩形的输入原点 x/y，不改变原点 scale 语义。
- 指针 enter/motion 与触摸 down 按 `popup_surface_origins` 把 surface-local
  坐标投回主窗口物理坐标；未知表面忽略；`popup_done` 只关闭对应 token 的
  弹层；`wl_keyboard.leave`、键盘能力移除会把全部原生弹层标为 dismiss
  （`wl_keyboard.enter` 清除该标志），指针能力移除只清理指针焦点与状态。
  销毁弹层时只取消该弹层的活动触点，不影响其他弹层或主窗口。
- 指针光标在 `after_frame` 按最近指针坐标调用 `tree.cursor_at`。有 compositor
  device 时同形状不重复 `set_shape`，新 enter 或形状变化才重发；没有 device 时
  同形状复用缓存表面，新 enter、形状变化或 scale 变化才重新提交 `set_cursor`。
  单形状表面创建失败只记录一次并保持上一光标，不把窗口置为终止。
- 键盘 `Enter` / `Key` / `Modifiers`、指针 `Enter` / `Button` 与触摸
  `down` / `up` 更新剪贴板桥的最近输入 serial；`wl_keyboard.leave` 销毁
  selection offer 并使桥失焦，自有
  `wl_data_source` 不随失焦销毁，以便继续应答其他客户端的 `send`。
- `wl_keyboard.modifiers` 的 depressed/latched/locked 与 group 进入
  `ModifierState`；Shift/AltGr/CapsLock 由 XKB type map、level 与 preserve 语义
  决定。CapsLock 不冒充框架 `Modifiers::shift`，只用于 keysym 选择与字母大写
  变换。`wl_keyboard.keymap` 以精确 `size` 读取，限制 8 MiB 并校验严格 UTF-8；
  截断、非法编码或无可用键定义都会回退内置 US 并记录诊断。
- dead key / `Multi_key` 前缀与目标键不产生 `KeyDown`/`KeyUp`，只提交有序
  `RawEvent::Char`；修饰键不取消序列，导航/取消键会结束并消费该序列。Compose
  输出是已提交文本，不借用 IBus/IME 世代号；完整 `zwp_text_input_v3` 输入法链路
  仍是独立路径，未做真实输入法验收。
- 写入在窗口事件循环中创建 `wl_data_source`、声明三种 UTF-8 文本 MIME 并发送
  `set_selection`；窗口退出时销毁未取消的 data source。读取由后台线程消费 pipe，
  过期 generation 的结果会被丢弃。

## 5. 已执行的运行验证

Weston 运行冒烟验证日期：2026-12-23（2026-12-27 复跑原生 `xdg_popup`、
嵌套父链/嵌套 grab 与 9 项 smoke）；AT-SPI 适配器与 shell feature 组合验证日期：
2026-12-25。
测试环境：WSL2 Ubuntu 22.04，Weston 9.0.0；独立 `CARGO_TARGET_DIR`（工作树外，
不复用其他任务缓存）。所有结果来自当前工作树，不是历史报告。

| 验证 | 命令要点 | 结果 |
|---|---|---|
| crate 单元测试 | `cargo test --locked -p y901-backend-wayland --lib` | 130 passed, 0 failed, 9 ignored（共 139） |
| crate shaping 测试 | `cargo test --locked -p y901-backend-wayland --lib --features shaping` | 130 passed, 0 failed, 9 ignored（共 139） |
| shell Wayland/a11y/shaping 测试 | `cargo test --locked -p y901-shell --lib --features wayland,a11y,shaping` | 50 passed, 0 failed |
| Weston headless 首帧 | `wayland_smoke_presents_first_frame_and_acknowledges_callback -- --ignored` | 1 passed；320×200 首帧 `Presented`，收到 frame callback 与 `wp_presentation` feedback；`clock_id`、刷新周期与延迟有值，`discarded=0`，待定 feedback 清空；`viewport=true`、`seat=false` |
| Weston headless 原生弹层 | `wayland_smoke_maps_native_xdg_popup_and_acknowledges_configure` | 1 passed；120×120 原生 `xdg_popup`（anchor `Rect(200,180,80,20)`、树内 rect `(200,200,120,120)`）完成 configure、ack 与首帧上屏，configure ack 与 presented 计数递增；UI `close_popup` 销毁表面；重开后注入 `popup_done` 关闭并计数；非法锚点 `Rect(400,100,20,10)` 触发失败闭合回退 `InWindow`，重排后 Overlay rect 为 `(200,0,120,120)` |
| Weston headless 多弹层栈 | `wayland_smoke_keeps_lower_native_xdg_popup_when_top_closes` | 1 passed；同时打开 `popup-a`（120×100，树内 rect `(200,200,120,100)`）与 `popup-b`（90×70，树内 rect `(20,200,90,70)`），两层 z_index `[0,1]` 均创建/configure/呈现且输入原点等于各自 rect；关闭栈顶 b 后保留 a 的 surface/token，`native_popups_created` 仍为 2；再关闭 a 后 `native_popups_active=0` |
| Weston headless 嵌套弹层 | `wayland_smoke_nests_native_xdg_popup_under_mapped_parent` | 1 passed；父层 `menu` 完成 configure/上屏后，锚点完整落在其矩形内的 `submenu` 以父 `xdg_surface` 为直接父层，positioner `parent_size` 等于父层逻辑尺寸，输入原点仍为树内绝对矩形；关闭并重开 `submenu` 不重建父层，`native_popups_created` 最终为 3，全部关闭后 active 为 0 |
| Weston X11 后端 seat | 同上，`wayland_smoke_exposes_pointer_and_keyboard_when_seat_present` | 1 passed；`seat=true pointer=true keyboard=true` |
| Weston X11 后端剪贴板 | 同上，`wayland_smoke_clipboard_roundtrips_between_focused_windows` | 1 passed；窗口 A 写入，窗口 B 经独立连接读取且内容逐字节一致；B 接管后 A 的 data source 收到 cancelled 并清理 |
| Weston X11 后端光标 | 同上，`wayland_smoke_applies_pointer_cursor_shapes` | 1 passed；Weston 9 不提供 `wp_cursor_shape_v1`（`cursor_shape_protocol=false`），回退路径下全屏 800×600 经 `xdotool` 注入六个区域；`Default`/`Pointer`/`Text`/`ResizeHorizontal`/`ResizeVertical`/`Grab` 均经 `wl_pointer.set_cursor` 应用，6 个 24×24 表面与热点精确匹配；`scale=1`、`buffer_scale=1` |
| Weston X11 后端 German 键盘 | 同上，`wayland_smoke_translates_non_us_keymap_and_dead_keys` | 1 passed；German QWERTZ 的物理 Z/Y 键输出 `y`/`z`，AltGr+E 输出 `€`，`dead_acute`+e 输出单个 `é`，CapsLock+AltGr+Q 输出 `@`，Shift+CapsLock+AltGr+Q 输出 `Ω`，关闭 CapsLock 后恢复 `q` |
| Weston X11 后端嵌套 grab | `wayland_smoke_forwards_popup_grabs_through_nested_chain` | 1 passed；主表面真实 pointer click 产生父层 grab serial；父层 grabbing 后由 `keydown` 产生的新 keyboard serial 驱动嵌套子层 grab，且父层 grab 记录保留；关闭子层后父层 surface/grab 保持，关闭父层后无 grabbing 弹层 |
| crate shaping+a11y 单测 | `cargo test --locked -p y901-backend-wayland --lib --features shaping,a11y`（WSL2，2026-12-27 复跑） | 134 passed, 0 failed, 9 ignored（共 143）；覆盖嵌套父链与几何换算、嵌套 grab 策略、reposition 准入策略、Copy-only DnD 版本/动作协商与坐标、弹层/输入、surface-local bounds、焦点与尺寸更新、最新 `NodeIdMap` 动作回派与 fail-open；未运行真实 AT-SPI 客户端/compositor 或 Orca |

运行脚本思路：为测试进程创建私有 `XDG_RUNTIME_DIR`，以
`weston --backend=headless-backend.so`（或 `x11-backend.so --use-pixman`）启动
临时 compositor，等待 socket 后执行 ignored 测试；测试结束杀掉 compositor。
headless 后端不提供 `wl_seat`，所以 seat 测试必须使用 X11/Wayland 后端或带
seat 的桌面 compositor。在 Xvfb 下执行
`xvfb-run -a bash scripts/wayland-smoke.sh` 时，九条 ignored 冒烟测试均通过
（headless 首帧、原生单弹层、双弹层栈、嵌套弹层，加 X11 后端 seat/剪贴板/光标/keymap/嵌套 grab）；
脚本会依次启动 headless Weston 与 X11 后端 Weston。X11 后端冒烟需要
`xdotool` 注入真实指针/按键位置；German keymap 冒烟还需要 `setxkbmap`
（`x11-xkb-utils`），因为 Weston 的 X11 后端会继承宿主 X server keymap。脚本会
在测试后恢复原 X11 布局，CI 会安装 `weston`、`xdotool` 与相应 XKB 工具。

这些验证只覆盖“建窗 + 首帧 + frame callback + presentation feedback”、“原生
`xdg_popup` 单弹层的 configure/ack/首帧/`popup_done`/非法锚点回退、双弹层栈
关闭栈顶保留底层、两层嵌套父链与显式 grab 转发”、“seat 能力探测”、“两个聚焦窗口之间的 UTF-8 文本剪贴板
读写与取消清理”和“六种内置光标形状的应用、表面缓存、缓冲尺寸与热点”以及
“Weston German 单一 group 的 QWERTZ、AltGr、CapsLock 与 dead_acute Compose”、
`wl_touch` 多触点/取消/坐标换算 crate 单测，以及 a11y 适配器的 crate 单测，
**不覆盖**完整 IME、分数缩放、
GNOME/KDE 真实多布局切换、非 Latin 布局、真实触摸屏/多指手势、真实
AT-SPI/Orca 无障碍验收、真实桌面激活/挂起顺序、三层以上嵌套、多输出迁移或 GPU。
剪贴板验证不覆盖真实桌面应用互操作、
`PRIMARY` selection、图像/富文本或系统剪贴板管理器；光标验证不覆盖真实桌面
Xcursor 主题视觉、高 DPI/fractional 渲染、支持 `wp_cursor_shape_v1` 的 compositor
路径或硬件光标平面。
不得用编译通过或上述冒烟测试替代这些验收。

## 6. 明确缺口（本轮不扩大范围）

1. **键盘与输入法覆盖**：私有 XKB 解析器支持 compositor 展开后的标准
   `xkb_keycodes`/`xkb_types`/`xkb_symbols`、别名、最多 8 group 与 type
   map/preserve；不解析 `include`，跳过 `xkb_compatibility`/`xkb_geometry` 及
   key 内 `repeat`/`action`/`virtualMods` 等扩展字段。真实 Weston 冒烟只覆盖
   German 单 group；GNOME/KDE 多 group 切换、非 Latin 布局、自定义 XKB options、
   Compose 文件之外的 dead-key 组合及与系统输入法的协作均为 **NOT VERIFIED**。
   本地 Compose/dead-key 状态机不替代完整 IME。
2. **剪贴板**：仅实现 UTF-8 文本 selection（不处理图像、富文本、`PRIMARY`）；
   没有真实桌面应用互操作、剪贴板管理器或命令行工具验收。
3. **IME**：`zwp_text_input_v3` 已接入基础路径、有界 surrounding-text、
   `delete_surrounding_text` 受控删除与保守的 content purpose/hint 映射
   （敏感→`Password`/`SensitiveData`，`NumberInput`→`Number`，显式多行文本→
   `Multiline`，其余 `Normal`/`None`；当前协议无 `Search` purpose，搜索控件
   回退 `Normal`/`None`）。映射按焦点控件 role/semantics 计算并缓存，首次启用
   先 `set_content_type` 再 `enable`，仅映射变化或 disable 后重新 enable 时重发。
   没有真实输入法/候选窗验收（**NOT VERIFIED**）。
4. **分数缩放**：主表面与每个原生弹层均各自创建 `wp_fractional_scale_v1` 对象并
   按 `wl_surface.enter` / `leave` 跟踪所在输出整数 scale；弹层获得独立 scale 后
   原地重建软渲染目标/物理缓冲而不重建表面。上述行为由 crate 单测覆盖，但
   Weston 9 缺少 fractional 协议，真实 fractional compositor 与多输出迁移仍未
   验证（**NOT VERIFIED**）。
5. **平台服务与光标视觉**：文件对话框、通知与系统主题仍依赖 X11/Win32/Web；
   原生 Wayland 会话没有等价服务。指针光标已接入机会式
   `wp_cursor_shape_v1`（compositor 主题/缩放）与客户端 Xcursor/内置后备，但
   支持该协议的真实 compositor 路径、真实桌面主题视觉与高 DPI/fractional 渲染
   尚未验收（**NOT VERIFIED**）。
6. **无障碍**：AT-SPI 适配器已作为实验性 `a11y` feature 接入主 surface 与每个
   原生 `xdg_popup` 的独立根，bounds 是 surface-local 物理像素而非桌面全局
   坐标；独立根本帧提交成功且客户端已连接时才从主树过滤弹层，否则 fail-open。
   真实 GNOME/KDE compositor、Orca 朗读、焦点顺序与完整控件矩阵均未验收
   （**NOT VERIFIED**）。
7. **原生弹层的剩余缺口**：已实现 `xdg_popup` 建面、configure/ack、双缓冲
   上屏、`popup_done`、多弹层栈复用/逆序销毁、按锚点包含关系推导的嵌套父链与
   父表面坐标换算、v3+ 同尺寸 `xdg_popup.reposition` 与旧 compositor 重建回退、
   每弹层独立 fractional/output scale、失败闭合回退 `InWindow`，以及主表面兄弟层
   和“父层已显式 grabbing 且为最顶层”的嵌套层 `xdg_popup.grab` 安全策略。
   Weston 9 已覆盖两层嵌套建面/重建与两层嵌套 grab；已映射弹层按协议禁止补发
   grab（需销毁重建并在新弹层首次映射前抓取），真实 v3 重定位 compositor、
   真实 GNOME/KDE 多弹层交互与自动 dismiss、独立 IME 与真实桌面验收仍未完成
   （**NOT VERIFIED**）。
   compositor 若返回与请求不同的 configure 尺寸仍会被视为失败并回退 `InWindow`。
8. **GPU**：没有 EGL/dmabuf 路径；所有像素经 CPU 软光栅 + `wl_shm`。
9. **触摸与输入设备热插拔**：`wl_touch` 基础映射与 pointer/keyboard/touch
   能力移除已实现并由单测覆盖；真实触摸屏/compositor 注入、多指手势协调、
   手掌拒绝、pressure、`shape`/`orientation`（当前忽略）与真机热插拔场景均为
   **NOT VERIFIED**。
10. **Presentation**：`wp_presentation` feedback 仅用于延迟/刷新周期统计与诊断；
    尚未实现自适应帧调度、presentation queue、多输出刷新预测或 deadline pacing，
    真实桌面多显示器与可变刷新率场景未验收。
11. **窗口生命周期**：`xdg_toplevel.configure` 的 `activated`/`suspended` 已解码、
    去重并映射到 `RawEvent::Lifecycle`，但真实 GNOME/KDE 的激活切换、遮挡/锁屏
    挂起顺序与恢复时机未验收（**NOT VERIFIED**）；后端尚未强制暂停帧提交，是否
    暂停由 Host 生命周期回调决定。

## 7. 设计约束

1. **不改变 X11 默认行为**：默认 Linux 仍选 X11；Wayland 必须显式启用。
2. **零 C/C++ 源码编译**：`wayrs` 纯 Rust；`libc` 只调用系统 ABI。守卫见
   [ZERO_C_PROOF.md](../ZERO_C_PROOF.md)。
3. **失败不 panic**：缺少 compositor、协议对象创建失败、buffer 分配失败都返回
   可读错误或进入有界重试。
4. **不泄露平台句柄**：`WaylandWindow`、`Connection`、协议对象均为 crate-private；
   公共面只有 `WaylandRuntime`、状态常量，以及供 `y901-shell` 使用的
   `#[doc(hidden)]` 实验性剪贴板桥。
5. **不把共享指针当身份**：运行时窗口生命周期以对象所有权和协议 release 事件
   为准，不依赖指针地址。

## 8. 测试与诊断

Linux/WSL 上可执行：

```bash
export CARGO_TARGET_DIR=../y901-wayland-target
cargo test --locked -p y901-backend-wayland --lib
```

真实 compositor 冒烟测试默认 `#[ignore]`，避免普通 CI 在无显示环境失败。仓库
自带脚本会依次启动 headless Weston 与（存在 `DISPLAY` 时）X11 后端 Weston：

```bash
CARGO_TARGET_DIR=../y901-wayland-target \
  bash scripts/wayland-smoke.sh
```

脚本为每次运行创建私有 `XDG_RUNTIME_DIR` 与唯一 socket，不会连接用户正在使用
的 compositor。headless 模式验证首帧、`wp_presentation` feedback、原生
`xdg_popup` 单弹层、双弹层栈与嵌套弹层；X11 模式验证 `wl_seat` 的 pointer/keyboard
能力、双窗口剪贴板往返、六种光标形状、German keymap/dead-key 序列与嵌套 grab。脚本需要
`weston`、`xdotool` 以及 keymap 测试所需的
`setxkbmap`；没有 `DISPLAY` 时明确跳过 seat、剪贴板、光标、keymap 与嵌套 grab 测试，此时
只能标记 **NOT VERIFIED**，不能写成通过。CI 在 Xvfb 下执行同一脚本。

## 9. 相关文档

- [PLATFORMS.md](../PLATFORMS.md)：平台支持矩阵
- [FEATURES.md](../FEATURES.md)：`wayland` feature 与默认依赖边界
- [API_STABILITY.md](../API_STABILITY.md)：实验性 API 与公共面
- [ZERO_C_PROOF.md](../ZERO_C_PROOF.md)：零 C/C++ 源码编译边界
- [x11.md](../runbooks/x11.md)：当前默认 Linux/X11 路径
- [TROUBLESHOOTING.md](../TROUBLESHOOTING.md)：启动与后端选择诊断
- [runtime-architecture.md](runtime-architecture.md)：运行时与多窗口设计
- [dpi-policy.md](dpi-policy.md)：DPI 政策
