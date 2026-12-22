# macOS 后端设计边界

> 状态：**NOT IMPLEMENTED（未实现）**。macOS 不在当前支持矩阵中：仓库没有
> macOS 后端 crate、没有 macOS CI、没有 macOS 构建产物，也没有兼容性或交付时间
> 承诺。本文中的 `NSWindow`、`CoreText`、`Metal`、`NSAccessibility` 等内容均
> 只是未来设计考察，不代表当前已经实现或计划在当前版本实现。

## 1. 当前状态与行为

当前受支持的原生平台只有 Windows/Win32（T1）和 Linux/X11（T2），另有 Web/wasm32
（T3）。平台矩阵见 [PLATFORMS.md](../PLATFORMS.md)。

- 在未实现平台上，`y901::create_runtime()` 返回内部 `UnsupportedRuntime` 占位
  运行时；`run` / `run_session` 返回错误而不是 panic，错误格式为：

  ```text
  当前平台（{OS} {ARCH}）尚未实现后端；当前支持 Windows/Win32、Linux/X11、Linux/Wayland（实验性）与 Web/wasm32，见 docs/PLATFORMS.md
  ```

- 没有 `y901-backend-macos` 或其他 macOS 专用实现；`y901` 的 X11 后端只对
  `target_os = "linux"` 编译，因此 macOS 上也不存在“用 X11 后端兜底”的受支持
  路径。
- Web/wasm32 可以在 macOS 机器的浏览器中运行，但这属于 T3 Web 路径，不是原生
  macOS 后端；当前浏览器运行、IME 与读屏器验收均为 **NOT VERIFIED**。
- 截至当前版本，没有任何 macOS 自动化或人工验收记录可作为支持证据。

运行时的平台错误与通用限制见 [TROUBLESHOOTING.md](../TROUBLESHOOTING.md)。

## 2. 未来设计目标（当前均未实现）

如果未来决定实现原生 macOS 后端，应先满足以下架构约束；这些是设计门槛，不是
当前承诺：

1. **接入现有平台抽象**：复用 `y901-runtime` 的 `PlatformRuntime` / `Host` /
   `Options`、`SessionHandle` 多窗口会话，以及 `y901-ui` 的 `UiTree`、
   `RenderCtx`、`GpuScene` 与 `SoftBackend` 契约，避免另起一套 UI/事件架构。
2. **保持零 C/C++ 源码编译边界**：Apple 框架调用应通过经过审计的系统 ABI 绑定
   或运行期 FFI；不得悄悄引入需要本机 C/C++/Objective-C 编译器的构建脚本。
   任何绑定方案都必须重新核对 [ZERO_C_PROOF.md](../ZERO_C_PROOF.md) 的依赖
   白名单与许可证策略。
3. **默认 feature 为空**：后端平台选择应保持条件编译，不能在未实现前改变现有
   平台分发、默认依赖图或公开 API。
4. **错误可诊断且不 panic**：主线程要求、缺少窗口/设备、权限或沙箱限制应返回
   明确错误并保留诊断信息，不能用 `unimplemented!()` 让进程在运行时崩溃。
5. **不夸大完成度**：只有实现、自动化验证与必要的人工验收同时完成后，才能把
   macOS 从“不支持”改列入平台矩阵；在此之前文档必须继续明确
   **NOT IMPLEMENTED**。

## 3. 应用生命周期与窗口（未来考察）

未来实现需要评估 AppKit 与现有运行时/多窗口会话的映射：

- `NSApplication` 生命周期、主线程 run loop、`delegate` 回调、`autoreleasepool`
  与 Rust 事件循环/唤醒机制的集成；UI 对象必须保持主线程亲和性。
- `NSWindow` / `NSView` 的创建、显示、隐藏、resize、最小化、最大化/全屏、关闭
  请求与终止流程；关闭 veto、窗口恢复与多窗口 `SessionHandle` 行为需要和原生
  后端一致。
- 应用激活/失活、菜单栏、Dock、重新打开窗口、后台/前台切换、应用退出时未决任务
  的处理。
- 窗口装饰、弹层/overlay、模态、焦点作用域和指针捕获在 `NSView` 事件模型下的
  实现方式；不能只创建窗口而不接入现有 popup/focus 语义。
- App Sandbox、entitlements、文件访问权限与安全作用域书签（如适用）；这些属于
  发布与权限设计，当前未评估、未实现。

## 4. 输入、键盘与 IME（未来考察）

- **事件输入**：`NSEvent` 的指针移动/按键/滚轮、触摸板/手势、修饰键、焦点
  enter/leave、键盘布局与 Command 快捷键，需映射到现有 `UiEvent` / `KeyInput`
  契约，不能改变其他平台已冻结的事件语义。
- **键盘文本**：死键、Compose、输入法拦截顺序、按键重复、布局切换；需要与当前
  X11 基础 keysym 路径的边界区分，并进行真实布局测试。
- **IME**：通过 `NSTextInputClient` 一类系统输入契约实现 preedit/marked text、
  提交/取消、光标区域与候选窗口定位；组合态取消必须如实反馈，不能伪装为提交。
  `y901::app` 整树重建会取消进行中的 IME composition 是已知行为，新后端不能
  掩盖这一事件。
- **剪贴板与拖放**：`NSPasteboard`、拖放会话、取消与多类型剪贴板数据映射到现有
  剪贴板/拖放 API；要区分敏感字段脱敏与普通文本复制。
- **光标与输入状态**：光标形状、指针捕获、滚轮惯性、键盘焦点与窗口激活状态
  必须保持和 `UiTree` 事件路由一致。

## 5. 渲染与图形（未来考察）

当前仓库没有 Metal 渲染器。若未来实现，应在 `SoftBackend` 与共享 `GpuScene`
之上评估：

- `NSView` + `CAMetalLayer` / Metal 的可选 GPU 上屏，以及与 `SoftBackend` CPU
  路径的关系；无 Metal 设备或初始化失败时是否回退 CPU、是否允许重试，必须单独
  定义并测试，不能假设与 Windows/X11 完全一致。
- AppKit 原点/坐标系与 Y901 逻辑坐标系（左上角）的转换；`RenderCtx`、命中测试、
  caret/selection、滚动与窗口 resize 不得出现系统性的坐标偏移。
- Retina/backing scale、整数 scale、窗口跨显示器迁移、显示配置变化和全屏切换下
  的 drawable 尺寸、字体度量、光标与命中测试一致性。
- 颜色空间（sRGB/Display P3 等）、alpha 预乘、纹理格式、交换链/帧提交节奏与
  遮挡/可见性变化处理；这些会影响像素与截图对比测试。
- GPU device loss、drawable 失效、应用挂起/恢复时的资源重建或明确失败策略。
- 与现有 `GpuScene`、字形图集、`FontResourceId`/`ResolvedFaceId` 身份及缓存失效
  机制保持一致；后端不能偷偷重排字体或复用不匹配的 glyph ID。

## 6. 字体与文本（未来考察）

当前文本栈以 `y901-render` 的自研字体引擎、`ttf-parser`、可选 `rustybuzz`
shaping、`backend_font` 身份契约与私有 fallback/mapping 校验为核心；完整生产
fallback 尚未完成。未来 macOS 字体支持需要评估：

- `CoreText` / `CTFont` / `CTFontManager` / `CTFontCollection` 作为系统字体发现
  与解析候选；它们只能作为未来 locator 的考察项，当前**没有** macOS locator
  实现。
- 新 locator 必须落回现有 `FontContext`、`FontResourceId`、`ResolvedFaceId`、
  `FaceSlot` 与 `FontCatalog` 契约，确保 shaping 和 rasterization 使用同一字体
  字节与 face index；不能仅按 family 名分别查询导致 glyph ID 错配。
- TTC face index、资源复用与缓存失效规则必须复用现有测试模型。当前 TTC face 1
  已验证，但 **CFF OTC 尚未验证（NOT VERIFIED）**；macOS 若引入系统 collection
  字体，需要单独覆盖对应格式与 face index。
- 需要定义系统字体与调用方显式字体的优先级、沙箱限制、字体变化后的缓存失效；
  在这之前不能声称已完成 macOS 系统字体发现或完整 fallback。
- shaping 的显式 feature 转发、私有 A1/A2 mapping 校验与缺字诊断边界应与
  [FEATURES.md](../FEATURES.md) 和 [TEXT_PIPELINE.md](../TEXT_PIPELINE.md)
  保持一致；mapping 本身不是公开 API。

## 7. 无障碍（未来考察）

- macOS 使用 `NSAccessibility` / VoiceOver 体系，当前仓库没有对应适配器。现有
  `a11y` feature 只覆盖 Windows UIA、Linux X11 AT-SPI 与 Web ARIA 镜像，不能
  外推到 macOS。
- 未来需要把语义树映射到 `NSAccessibility`：角色、label、value、state、焦点、
  action、live region、虚拟子节点与窗口关系，并验证 UIA/AT-SPI 的现有语义契约
  是否能在 macOS 上等价表达。
- 必须保持 `sensitive` 节点的值/描述/参数脱敏；不能把密码或敏感数据导出给
  VoiceOver。
- **前置条件**：跨平台 AccessKit 的文本 selection/caret 映射已由
  `y901_a11y` 提供；macOS 仍需实现 `NSAccessibility` 适配器并完成 VoiceOver
  验收，不能仅凭共享映射宣称 macOS 已支持 selection 无障碍。
- 真实 VoiceOver 人工验收属于未来工作，当前标记为 **NOT IMPLEMENTED /
  NOT VERIFIED**。

## 8. 平台服务、主题与分发（未来考察）

- 系统主题：当前 `system_theme()` 在 Windows/Linux/Web 提供快照探测，且这三个
  平台已通过 `Options::theme_mode(ThemeMode::System)` 提供 opt-in 的内置主题
  实时跟随；macOS 若实现，应同时接入快照与外观变化通知（例如 `NSAppearance`
  通知），不能仅凭其它平台的实现宣称 macOS 已支持。
- 原生菜单、文件对话框、通知、剪贴板、拖放、窗口恢复、显示配置变化与电源事件：
  需要逐项决定是否支持及失败降级方式；当前没有 macOS 实现。
- 应用打包、签名、公证、App Sandbox、Gatekeeper 与架构分发（如 universal
  binary）属于平台交付工作；当前没有 macOS CI 或发布产物，不作承诺。
- 若未来引入平台专用公开 API，必须先经过 [API_STABILITY.md](../API_STABILITY.md)
  的分级、状态与 0.x 迁移审查；当前不得预置占位公开 API。

## 9. FFI、线程与内存安全（未来考察）

- AppKit/Objective-C 对象有主线程与引用计数要求；跨 FFI 的回调必须定义线程、
  生命周期、自动释放池与错误传播规则。
- 禁止让 Rust panic 跨 FFI 边界展开；在边界捕获错误并转换为可诊断的宿主错误。
- 后台任务应继续通过 `y901-runtime` 的任务/消息边界投递结果，不能从工作线程直接
  修改 `UiTree` 或 AppKit 对象。
- Objective-C runtime 调用、系统框架 ABI 绑定与内存所有权都需要单独安全审计，
  并保持零 C/C++ 源码编译守卫。

## 10. 测试与验收清单（未来，当前全部未完成）

以下门槛只有在真正实现 macOS 后端时才适用；当前没有一项具备实现或通过记录：

- [ ] macOS CI：workspace check、`clippy -D warnings`、lib/doc 测试与 feature 组合
      编译（当前无 macOS CI）。
- [ ] 零 C/C++ 源码编译、依赖白名单、许可证与 MSRV 守卫覆盖新增后端和绑定。
- [ ] 应用生命周期与窗口测试：启动、关闭 veto、退出、多窗口会话、全屏、resize、
      激活/失活与恢复。
- [ ] 输入测试：键盘布局、死键/Compose、快捷键、指针捕获、滚轮、触摸板、剪贴板
      与拖放。
- [ ] IME 测试：preedit、提交/取消、光标区域、候选窗口与焦点切换。
- [ ] 渲染测试：CPU 路径、Metal 路径、Retina/分数缩放、多显示器迁移、颜色空间、
      device loss 与截图对比。
- [ ] 字体测试：系统字体发现、显式字体、TTC face index、CFF OTC（当前未验证）
      与缓存失效；确认 shaping/rasterization 使用同一 face 身份。
- [ ] 无障碍：VoiceOver 人工验收、语义/焦点/动作、`sensitive` 脱敏与 selection
      缺口记录。
- [ ] 打包与权限：Sandbox、entitlements、签名、公证与干净机器运行验证。
- [ ] 文档更新：把 macOS 状态、未验证项与支持层级如实写回平台矩阵和发布说明。

## 11. 当前替代方案

- 没有受支持的 Y901 原生 macOS 后端；不要建议把 Linux X11 后端直接搬到
  macOS，也不要承诺 XQuartz 可以作为受支持方案。
- 可用的受支持路径是 Windows/Win32、Linux/X11，或在浏览器中运行 Web/wasm32；
  Web 属于 T3，当前浏览器与读屏器验收仍为 **NOT VERIFIED**。
- 若业务必须在 macOS 上交付，当前应在外部评估其他技术方案，或等待未来完成受支持
  的原生后端；不要把设计文档中的候选技术写成已实现能力。

## 12. 相关文档

- [PLATFORMS.md](../PLATFORMS.md)：平台支持矩阵
- [FEATURES.md](../FEATURES.md)：feature 转发与默认依赖边界
- [API_STABILITY.md](../API_STABILITY.md)：公开 API 与实验性状态
- [TROUBLESHOOTING.md](../TROUBLESHOOTING.md)：未实现平台错误与通用诊断
- [ZERO_C_PROOF.md](../ZERO_C_PROOF.md)：零 C/C++ 源码编译边界
- [TEXT_PIPELINE.md](../TEXT_PIPELINE.md)：字体、shaping 与私有 mapping 边界
- [runtime-architecture.md](runtime-architecture.md)：运行时与多窗口设计
- [dpi-policy.md](dpi-policy.md)：DPI 政策
