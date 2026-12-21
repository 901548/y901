# 原生 Wayland 后端设计边界

> 状态：**NOT IMPLEMENTED（未实现）**。原生 Wayland 不在当前支持矩阵中：仓库
> 没有 `y901-backend-wayland` crate、没有 Wayland 构建目标、没有 Wayland CI，
> 也没有兼容性或交付时间承诺。本文仅记录当前边界与未来实现前必须评估的清单，
> 不是已实现能力的说明。

## 1. 当前状态与替代路径

当前 Linux 支持面只有 **X11 T2** 后端；Wayland 桌面会话只能通过 **XWayland**
运行 X11 后端。这属于 X11 兼容路径，不是原生 Wayland 后端。

- X11 后端需要可连接的 X server（由 XWayland 在 Wayland 会话中提供）并读取
  `DISPLAY`；缺失时返回
  `DISPLAY 未设置：请在 X 会话或 Xvfb 下运行（如 xvfb-run -a）`。
- X11 后端通过 X11 协议建窗和接收事件，不直接使用 `wl_surface`、`xdg-shell`、
  `wl_seat` 等 Wayland 协议对象。
- GPU 路径按需动态加载系统 `libX11.so.6`、`libEGL.so.1`、`libGLESv2.so.2`；
  失败或设置 `Y901_FORCE_SOFT` 时回退 `SoftBackend + MIT-SHM/PutImage`。瞬态
  初始化、surface resize 或提交失败后，窗口层由 CPU 保底并按 250/500/1000ms
  有界退避最多重试 3 次；第 4 次连续失败或命中 WSL D3D12 安全守卫等永久条件后
  固定 CPU。真实驱动恢复仍未验收（**NOT VERIFIED**）。
- XWayland 无法提供原生 Wayland 的全部语义，包括原生分数缩放、原生
  `text-input-v3`/输入法协议、原生 compositor 装饰与部分输入/剪贴板行为；
  具体行为取决于 compositor 与 XWayland 版本，不能视为等价实现。
- 真实 X11/Orca 验收在当前版本未重跑；XWayland 与原生 Wayland 会话下的行为也
  未做专项验收，均为 **NOT VERIFIED**。

平台层级与支持承诺见 [PLATFORMS.md](../PLATFORMS.md)；X11 运行细节见
[x11.md](../runbooks/x11.md)；默认 feature 与转发链见
[FEATURES.md](../FEATURES.md)。

## 2. 设计目标（未来，当前未实现）

如果未来立项实现原生 Wayland 后端，至少需要满足以下约束；这些约束是设计清单，
不是当前季度或版本的交付承诺：

1. **只实现平台层**：复用 `y901-runtime` 的 `PlatformRuntime` / `Host` /
   `Options`、`SessionHandle` 多窗口会话、`y901-ui` 的 `UiTree`、`RenderCtx` 与
   `GpuScene`，不复制一套 UI 或渲染架构。
2. **保持零 C/C++ 源码编译边界**：不得为了协议或输入法引入需要本机 C/C++
   编译器的构建脚本；系统库只允许通过白名单绑定或运行期加载。任何新依赖都必须
   重新审计 [ZERO_C_PROOF.md](../ZERO_C_PROOF.md) 与许可证边界。
3. **默认 feature 为空**：后端不应由默认构建自动引入；在真实实现、测试与文档
   完成前，不能新增公开 API 或改变现有平台选择逻辑。
4. **不改变 X11 行为**：Wayland 支持不应让现有 X11 T2 路径退化；XWayland 仍
   应可作为兼容路径使用。
5. **失败不 panic**：缺少 compositor、协议能力不足、EGL 不可用等应在启动或运行
   路径返回明确错误，并记录可诊断状态。

## 3. 协议面考察清单（未来设计，当前未实现）

实现前需要明确每个协议的必需性、版本自动协商和降级策略，并为不支持时定义清晰
的降级行为。需要评估的协议/接口包括：

- **核心与表面**：`wl_display`、`wl_registry`、`wl_compositor`、
  `wl_subcompositor`、`wl_surface`、`wl_output`、`wl_shm`。
- **窗口 shell**：`xdg_wm_base`（xdg-shell）中的顶层/弹出窗口、configure/ack、
  resize、maximize/fullscreen、close 与最小化语义。
- **装饰与外观**：是否使用 `zxdg_decoration_manager_v1` 的服务端装饰，或提供
  客户端装饰；`wp_cursor_shape_v1` 的可用性与降级。
- **输入设备**：`wl_seat`、`wl_pointer`、`wl_keyboard`、`wl_touch`，包括能力
  变化、焦点 enter/leave、指针捕获与 grab 的生命周期映射。
- **剪贴板与拖放**：`wl_data_device_manager` / `wl_data_device` / `wl_data_source`
  的选择、复制、拖放和取消语义；需要与现有剪贴板/拖放契约对齐。
- **缩放与合成**：`wp_viewporter`、`wp_fractional_scale_v1` 等分数缩放能力；
  是否与 `wl_output` 整数 scale 组合，以及缺失时的保守降级。
- **输入法**：`zwp_text_input_v3`（客户端文本输入）与
  `zwp_input_method_v2`（输入法侧）的能力边界；必须区分“有 IME 支持”和“仅
  键盘输入”，不能静默丢 preedit/commit。
- **GPU 呈现**：如未来使用 `wp_linux_dmabuf_v1` 或其他零拷贝路径，必须单独评估
  buffer 格式、同步、设备/驱动兼容与回退；不能把 EGL 可用性当作必然条件。

协议版本与可选能力需要做**能力探测与显式降级**，不能在缺少协议时假设 compositor
会接受请求。

## 4. 输入与事件循环（未来设计，当前未实现）

- **键盘**：从 `wl_keyboard` keymap/keysym 到现有 `KeyInput` 与快捷键系统的
  映射；需评估死键、Compose、重复键、修饰键状态、输入法拦截顺序与键盘布局变化。
  键盘映射实现无论采用运行期系统库还是纯 Rust 方案，都不能破坏零 C/C++ 源码编译
  边界，且不能沿用“只支持基础 keysym”的未完成状态作为最终验收。
- **指针与触摸**：将 `wl_pointer`（motion/button/axis/frame）、`wl_touch` 转换为
  现有 `UiEvent`；保持 hover、指针捕获、模态、弹层焦点和 DnD 的状态机一致。
- **弹层与 grab**：`xdg_popup` 的 grab、重定位、关闭与焦点归还必须与当前
  retained-mode 的 popup 栈语义一致；不能只画一个不改焦点的浮层。
- **IME 组合态**：支持 preedit、光标区域、提交/取消；应用层整树重建导致 IME
  composition 被取消是已知 `y901::app` 行为，后端应如实反映取消事件，不能伪装
  为提交。
- **事件循环集成**：需要把 Wayland 的 fd/event dispatch 接入现有 `Host`、定时器、
  多窗口会话、关闭 veto 与唤醒机制；不能为 Wayland 单独开一套阻塞式主循环。

## 5. DPI、多显示器与几何（未来设计，当前未实现）

- 需要同时处理 `wl_output` 进入/离开、输出缩放变化、窗口所在输出切换、整数 scale
  与 fractional scale、buffer scale 与逻辑尺寸/物理像素的转换。
- 逻辑坐标、`RenderCtx`、命中测试、caret/selection、文本布局缓存和滚动必须使用
  同一缩放来源，避免“画面缩放但点击偏移”。
- 现有 DPI 政策见 [dpi-policy.md](dpi-policy.md)。未来实现必须补充真实
  compositor 的分数缩放、多输出迁移与运行期缩放验收；当前均 **NOT VERIFIED**。
- XWayland 下 X11 后端读取的是 X11 提供的 DPI/输出信息，不能等同于原生 Wayland
  的分数缩放语义。

## 6. 渲染与上屏（未来设计，当前未实现）

- **CPU 路径**：评估基于 `wl_shm` 的 buffer 分配、damage 区域、提交、buffer
  release 与帧回调节流，并保持与 `SoftBackend` 的像素格式、alpha 和局部更新契约
  一致。
- **GPU 路径**：若实现 EGL/GLES 上屏，必须通过运行期系统库加载并明确初始化失败、
  context loss、输出重配与 `Y901_FORCE_SOFT` 的处理策略。当前 X11 窗口层已有有界
  重试与 CPU 保底，但真实驱动恢复未验收；新后端是否提供恢复机制仍须单独设计并测试。
- **帧生命周期**：区分 compositor 的 frame callback 与内部重绘/空闲策略，避免
  无节制提交或把 compositor 的节流误当作应用帧率保证。
- **纹理/字形一致性**：shaping 与 rasterization 继续使用同一字体资源与 face
  index（见 [TEXT_PIPELINE.md](../TEXT_PIPELINE.md)）；后端只负责上屏，不应
  悄悄切换字体引擎或丢弃 GPU 场景的状态。

## 7. 无障碍（未来设计，当前未实现）

- Wayland 协议本身不提供完整桌面无障碍树。Linux 当前通过 AccessKit 的 AT-SPI
  适配器承载无障碍；但现有实现与验收针对 X11 路径，原生 Wayland 接入后必须重新
  验证 D-Bus/AT-SPI 注册、节点身份、焦点同步、动作路由与生命周期。
- 必须覆盖 Orca 等真实读屏器的实际读取与操作；在这之前，任何“Wayland 无障碍
  可用”的说法都只能是 **NOT IMPLEMENTED / NOT VERIFIED**。
- 复用并保持现有脱敏规则：`sensitive` 节点不得导出值、描述关系或动作参数；
  业务不得把秘密放入公开 label。
- **前置条件**：文本 selection/caret 的共享 AccessKit 映射已存在；Wayland 后端
  仍需接入平台无障碍适配器并完成真实验收，不能仅凭共享映射宣称已完成。

## 8. 多窗口、生命周期与平台服务（未来设计，当前未实现）

- 需要实现 `PlatformRuntime::run_many` / 会话入口对应的窗口生命周期：创建、
  configure、焦点、关闭请求/否决、强制关闭、退出、错误传播与资源清理。
- 应明确窗口装饰、最大化/全屏、最小化、多窗口焦点切换、弹层与主窗口的关系；
  `WindowId` 与平台对象之间只保留内部映射，不把 Wayland 指针泄露到公共 API。
- 剪贴板、拖放、光标、显示配置变化、挂起/恢复、compositor 重启等平台服务需要
  逐项定义能力与失败行为；没有验证前不得对外承诺。
- 原生 Wayland 后端若需要新 crate 或 feature，必须先更新支持矩阵、API 稳定性
  与 feature graph 文档；当前不得预先添加公开 API。

## 9. 测试与验收清单（未来，当前全部未完成）

以下项目是未来实现的前置验收门槛；当前仓库**没有**对应实现或通过记录：

- [ ] 在 CI 中增加 Linux Wayland 目标编译、`clippy -D warnings` 与 feature 组合
      检查（当前无 Wayland crate/CI）。
- [ ] 零 C/C++ 源码编译守卫覆盖新增依赖与运行期系统库加载路径。
- [ ] 协议单元测试：能力探测、版本协商、缺少可选协议时的降级、错误响应。
- [ ] 无头/可脚本化 compositor 集成测试：窗口映射、resize、关闭、弹层 grab、
      buffer release、frame callback 与多窗口会话。
- [ ] 输入矩阵：键盘布局/死键/Compose、指针捕获、触摸、剪贴板、拖放。
- [ ] IME 验证：preedit、commit、取消、光标区域、输入法切换。
- [ ] DPI 验证：整数/分数缩放、多输出迁移、运行期 scale 变化与命中测试。
- [ ] 渲染验证：`wl_shm` CPU 路径、EGL/GLES 成功/失败路径、context loss 与
      `Y901_FORCE_SOFT` 行为。
- [ ] 无障碍人工验收：Orca/AT-SPI 语义、焦点、动作、脱敏与文本选择缺口记录。
- [ ] 文档与支持矩阵更新，明确仍为 Experimental 或正式 Tier，并记录未验证项。

## 10. 相关文档

- [PLATFORMS.md](../PLATFORMS.md)：当前平台支持矩阵
- [FEATURES.md](../FEATURES.md)：feature 转发与默认依赖边界
- [API_STABILITY.md](../API_STABILITY.md)：公开 API 与实验性状态
- [TROUBLESHOOTING.md](../TROUBLESHOOTING.md)：X11/XWayland 诊断
- [ZERO_C_PROOF.md](../ZERO_C_PROOF.md)：零 C/C++ 源码编译边界
- [x11.md](../runbooks/x11.md)：当前 Linux/X11 运行路径
- [runtime-architecture.md](runtime-architecture.md)：运行时与多窗口设计
- [dpi-policy.md](dpi-policy.md)：DPI 政策
