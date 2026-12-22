# 原生 Wayland 后端（实验性）

> 状态：**Experimental / 实验性**。`y901-backend-wayland` 已实现基础原生
> Wayland 窗口、`wl_shm` 软件上屏、`wl_seat` 指针/键盘与 `xdg-shell` 生命周期，
> 并在真实 Weston compositor 下通过首帧与 seat 冒烟测试。它不是 X11 后端的
> 替代品，也没有达到与 Win32/X11 相同的支持承诺；默认 Linux 后端仍是 X11。
>
> **不得**把本文描述为“Wayland 支持已完成”。剪贴板、IME、分数缩放、真实
> 键盘布局、无障碍、原生弹层与平台服务仍有明确缺口，见 §6。

## 1. 支持等级与启用方式

| 项目 | 状态 |
|---|---|
| 编译目标 | `target_os = "linux"`；其它目标编译空壳 |
| 默认 Linux 后端 | X11（不因存在 `WAYLAND_DISPLAY` 而改变历史默认，除非下文条件成立） |
| 启用 feature | `y901/wayland` → `y901-shell/wayland` → `dep:y901-backend-wayland` |
| 默认 feature | 仍为空；`wayland` 不会自动启用 |
| 平台选择 | `Y901_BACKEND=x11` 或 `Y901_BACKEND=wayland` |
| 自动选择 | 仅在启用 `wayland` feature、存在 `WAYLAND_DISPLAY` 且不存在 `DISPLAY` 时选 Wayland |
| 缺 feature 的显式请求 | `Y901_BACKEND=wayland` 返回可读错误，不静默回退 |
| 未知 `Y901_BACKEND` 值 | 返回可读错误（fail closed） |

`DISPLAY` 与 `WAYLAND_DISPLAY` 同时存在时保持 X11/XWayland 历史行为；想使用原生
Wayland 必须显式设置 `Y901_BACKEND=wayland`。

Wayland 会话没有 XWayland 时，X11 专用平台服务（剪贴板实现、XSettings 等）
不可用；当前 shell 的跨平台剪贴板/文件对话框/通知入口仍以 Win32/X11/Web 为主，
不要假定启用 Wayland 窗口后端就自动获得这些服务。

## 2. 架构

- **只做平台层**：`y901-backend-wayland` 实现 `y901-runtime` 的
  `PlatformRuntime` / `WindowBackend` / `SessionSpawner`；UI 树、布局、事件路由、
  焦点、文本 shaping 与软光栅继续复用 `y901-ui` / `y901-runtime` /
  `y901-render`，没有复制一套 UI 架构。
- **每窗口一条连接**：每个窗口线程拥有自己的 `wayrs_client::Connection` 与
  `State`，与 X11 的每窗口线程模型一致；多窗口会话由 runtime 的
  `run_session` / `run_many` 调度，不共享可变连接。
- **协议实现**：纯 Rust `wayrs-client` + `wayrs-protocols`；依赖只在 Linux 上
  解析，不引入 C/C++ 源码构建。`libc` 仅用于 `poll`、`pipe2`、`memfd_create`
  与 `mmap` 系统调用。
- **上屏**：`SoftBackend` 生成 ARGB8888 像素，复制到 `memfd` 支撑的
  `wl_shm` buffer；双缓冲 + `wl_buffer.release` 回收。resize 时旧 buffer 先进入
  retire 列表，只有收到 `release` 后才销毁并 `munmap`，避免 compositor 仍读取
  共享内存时释放造成 use-after-free。
- **帧节流**：每帧提交 `wl_surface.frame` callback；没有可用 buffer 时返回
  `RenderOutcome::RetryScheduled`，不阻塞 UI 线程。
- **逻辑/物理像素**：整棵 UI 树按物理像素布局；`wl_pointer` 的逻辑坐标乘以
  当前 scale 后进入 UI。IME 光标矩形反向除以 scale，转换为 surface-local 坐标。
- **唤醒**：`Waker` 通过非阻塞 pipe 唤醒 `poll`，支持 runtime 任务/命令在窗口
  空闲时立即推进。

## 3. 协议与能力矩阵

| 能力 | 实现 | 真实运行验证 |
|---|---|---|
| `xdg-shell` 顶层窗口 / configure / ack / close | 是 | Weston headless 首帧通过 |
| `wl_compositor` + `wl_surface` 生命周期 | 是 | 同上 |
| `wl_shm` + `wl_buffer` release | 是（双缓冲、retire-on-release） | 首帧提交与 frame callback 通过 |
| `wl_seat` / `wl_pointer` / `wl_keyboard` 基础事件 | 是 | Weston X11 后端 seat 冒烟通过；未做真实输入注入 |
| 键盘重复 | 客户端按 `repeat_info` 实现 | 未做真实按键注入验收 |
| XKB keymap 解析 / 布局切换 / 死键 / Compose | **否**：读取 keymap 字节但当前使用 evdev→US 布局内置映射 | **NOT VERIFIED**；非 US 布局会错误映射 |
| `zwp_text_input_v3` preedit/commit | 基础接入（enable/disable、光标矩形、preedit/commit） | Weston 9 无该协议；**NOT VERIFIED** |
| `wl_data_device` 文件拖放（URI list、接收端 copy） | 基础接入 | 未做真实 DnD 注入；**NOT VERIFIED** |
| 剪贴板 selection 读写 API | 仅跟踪 selection MIME；未暴露给 shell/应用 | **NOT IMPLEMENTED** |
| `wp_viewporter` | 是（逻辑 destination + buffer scale 1） | Weston headless `viewport=true` 路径通过 |
| `wp_fractional_scale_v1` | 协议存在且 viewporter 可用时启用 | Weston 9 无该协议；**NOT VERIFIED** |
| 多输出整数缩放 | 取所有 `wl_output` 的最大整数 scale 作后备 | 未做多输出迁移验收 |
| `wp_presentation` | 仅能力探测；帧节流使用 frame callback | **NOT USED / NOT VERIFIED** |
| `xdg_popup` 原生弹层 | **否**；应用浮层仍在同一主 surface 内绘制 | — |
| 光标形状 / `wp_cursor_shape_v1` | **否** | — |
| 触摸 | **否** | — |
| 无障碍（AT-SPI） | **否**；`a11y` feature 只有依赖占位，未接入与验收 | — |
| GPU / dmabuf | **否**；只有 CPU `wl_shm` | — |

## 4. 窗口与事件语义

- 启动时绑定 `wl_compositor`、`wl_shm`、`xdg_wm_base`，机会式绑定
  `wl_seat`、`wp_viewporter`、`wp_fractional_scale_v1`、
  `zwp_text_input_manager_v3`、`wl_data_device_manager`。
- `xdg_wm_base.ping` 立即 `pong`；`xdg_surface.configure` 与
  `xdg_toplevel.configure` 合并处理，ack 最后一个 serial。
- `width/height == 0` 的 configure 保留客户端当前逻辑尺寸；非零时采用 compositor
  建议尺寸。
- `maximized` / `fullscreen` 状态从 `states` 数组解析并更新内部状态；
  `set_fullscreen` 只发送协议请求，最终状态以 configure 为准。
- `apply_window_attributes` 支持最小/最大尺寸与 resizable=false（通过
  `set_min_size`/`set_max_size`）；不支持客户端指定顶层位置。
- `request_focus` 明确返回不支持：Wayland 协议不允许客户端抢占焦点。
- `take_system_theme_update` 返回 `None`：Wayland 没有跨 compositor 的系统主题
  协议，不伪造更新。
- 关闭请求映射为 `RawEvent::Close`；窗口错误通过 `take_forced_close` 与
  `render` 的 `Err` 传播，不 panic。

## 5. 已执行的运行验证

验证日期：2026-12-22。测试环境：WSL2 Ubuntu 22.04，Weston 9.0.0；独立
`CARGO_TARGET_DIR`（`D:` 盘）。所有结果来自当前工作树，不是历史报告。

| 验证 | 命令要点 | 结果 |
|---|---|---|
| crate 单元测试 | `cargo test -p y901-backend-wayland --lib` | 13 passed, 0 failed, 2 ignored |
| Weston headless 首帧 | `wayland_smoke_presents_first_frame_and_acknowledges_callback -- --ignored` | 1 passed；320×200 首帧 `Presented`，收到 frame callback；`viewport=true`、`seat=false` |
| Weston X11 后端 seat | 同上，`wayland_smoke_exposes_pointer_and_keyboard_when_seat_present` | 1 passed；`seat=true pointer=true keyboard=true` |

运行脚本思路：为测试进程创建私有 `XDG_RUNTIME_DIR`，以
`weston --backend=headless-backend.so`（或 `x11-backend.so --use-pixman`）启动
临时 compositor，等待 socket 后执行 ignored 测试；测试结束杀掉 compositor。
headless 后端不提供 `wl_seat`，所以 seat 测试必须使用 X11/Wayland 后端或带
seat 的桌面 compositor。

这些验证只覆盖“建窗 + 首帧 + frame callback”和“seat 能力探测”，**不覆盖**
剪贴板、DnD、IME、分数缩放、真实键盘布局、触摸、无障碍、弹层 grab、多输出
迁移或 GPU。不得用编译通过或这两条冒烟测试替代上述验收。

## 6. 明确缺口（本轮不扩大范围）

1. **键盘布局**：当前 `evdev` 码位映射固定为 US 布局；Dead keys、Compose、
   group 切换与非拉丁布局未实现。真实桌面输入可能错误，使用前必须评估。
2. **剪贴板**：只接收 selection 的 MIME 列表，没有复制/粘贴数据通路，也未接入
   `y901_shell::clipboard`。
3. **IME**：`zwp_text_input_v3` 只有基础路径；没有真实输入法验收，也没有
   content purpose/hint 的控件级映射。
4. **分数缩放**：协议路径已实现但 Weston 9 缺少该协议，未做真实 compositor
   验收；多输出迁移与每-surface scale 未验证。
5. **平台服务**：文件对话框、通知、系统主题、光标与大部分剪贴板实现仍依赖
   X11/Win32/Web；原生 Wayland 会话没有等价服务。
6. **无障碍**：AT-SPI 未接入；`a11y` feature 不构成 Wayland 无障碍支持。
7. **原生弹层**：没有 `xdg_popup`；浮层在主 surface 内绘制，与 X11 原生弹层
   语义不同。
8. **GPU**：没有 EGL/dmabuf 路径；所有像素经 CPU 软光栅 + `wl_shm`。
9. **触摸与输入设备热插拔**：只处理 pointer/keyboard 能力变化，无触摸。
10. **Presentation**：未使用 `wp_presentation` feedback 做延迟/刷新率诊断。

## 7. 设计约束

1. **不改变 X11 默认行为**：默认 Linux 仍选 X11；Wayland 必须显式启用。
2. **零 C/C++ 源码编译**：`wayrs` 纯 Rust；`libc` 只调用系统 ABI。守卫见
   [ZERO_C_PROOF.md](../ZERO_C_PROOF.md)。
3. **失败不 panic**：缺少 compositor、协议对象创建失败、buffer 分配失败都返回
   可读错误或进入有界重试。
4. **不泄露平台句柄**：`WaylandWindow`、`Connection`、协议对象均为 crate-private；
   公共面只有 `WaylandRuntime` 与状态常量。
5. **不把共享指针当身份**：运行时窗口生命周期以对象所有权和协议 release 事件
   为准，不依赖指针地址。

## 8. 测试与诊断

Linux/WSL 上可执行：

```bash
export CARGO_TARGET_DIR=/mnt/d/901548-targets/y901-wayland
cargo test --locked -p y901-backend-wayland --lib
```

真实 compositor 冒烟测试默认 `#[ignore]`，避免普通 CI 在无显示环境失败。仓库
自带脚本会依次启动 headless Weston 与（存在 `DISPLAY` 时）X11 后端 Weston：

```bash
CARGO_TARGET_DIR=/mnt/d/901548-targets/y901-wayland \
  bash scripts/wayland-smoke.sh
```

脚本为每次运行创建私有 `XDG_RUNTIME_DIR` 与唯一 socket，不会连接用户正在使用
的 compositor。headless 模式验证首帧；X11 模式验证 `wl_seat` 的 pointer/keyboard
能力。没有 `DISPLAY` 时脚本明确跳过 seat 测试；此时只能标记 **NOT VERIFIED**，
不能写成通过。CI 在 Xvfb 下执行同一脚本。

## 9. 相关文档

- [PLATFORMS.md](../PLATFORMS.md)：平台支持矩阵
- [FEATURES.md](../FEATURES.md)：`wayland` feature 与默认依赖边界
- [API_STABILITY.md](../API_STABILITY.md)：实验性 API 与公共面
- [ZERO_C_PROOF.md](../ZERO_C_PROOF.md)：零 C/C++ 源码编译边界
- [x11.md](../runbooks/x11.md)：当前默认 Linux/X11 路径
- [TROUBLESHOOTING.md](../TROUBLESHOOTING.md)：启动与后端选择诊断
- [runtime-architecture.md](runtime-architecture.md)：运行时与多窗口设计
- [dpi-policy.md](dpi-policy.md)：DPI 政策
