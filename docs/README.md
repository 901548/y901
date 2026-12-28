# Y901 文档索引

> 版本基线 / Version baseline: `0.16.0`

> 当前发布版本为 `0.16.0`（上一版为 `0.15.0`）。发布状态见 [STATUS.md](STATUS.md)，平台边界见
> [PLATFORMS.md](PLATFORMS.md)。本索引中的相对链接由
> `scripts/check-doc-links.ps1` 校验。

## 1. 入门

- [安装与 feature 选择](../README.md#install)：crates.io 安装片段、可选 feature 与最小程序。
- [QUICKSTART.md](QUICKSTART.md)：从空项目到第一个窗口。
- [PLATFORMS.md](PLATFORMS.md)：平台支持层级、构建边界与出范围声明。
- [runbooks/win32.md](runbooks/win32.md)：Windows / Win32 构建、运行与调试。
- [runbooks/x11.md](runbooks/x11.md)：Linux / X11 构建与运行。
- [runbooks/web.md](runbooks/web.md)：Web / wasm32 构建、运行与体积预算。
- [runbooks/win32-debug.md](runbooks/win32-debug.md)：原生调试探针。

## 2. 架构与开发

- [ARCHITECTURE.md](ARCHITECTURE.md)：架构总入口与 crate 分层。
- [ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md)：依赖白名单与物理块边界。
- [FRAMEWORK.md](FRAMEWORK.md)：组件模型、布局/渲染契约与坐标系统。
- [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)：控件扩展与应用开发指南。
- [DEVELOPER_TOOLS.md](DEVELOPER_TOOLS.md)：DebugProbe、Inspector overlay、
  主题系统与原生/Web 调试能力边界。
- [APP_LAYER.md](APP_LAYER.md)：实验性声明式应用层 v1（`y901::app`）。
- [WINDOW_GUIDE.md](WINDOW_GUIDE.md)：窗口属性、生命周期、DPI、弹层与会话。
- [LAYOUT.md](LAYOUT.md)：约束、Flex/Grid/Wrap/Stack 与布局缓存。
- [COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)：控件目录、质量矩阵与 feature 矩阵。
- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)：字体身份、shaping、断行、诊断与 mapping。
- [TEXT_EDITING.md](TEXT_EDITING.md)：`TextBuffer`、光标、选区、IME 与编辑控件。
- [THEME.md](THEME.md)：主题槽位、样式、tokens 与系统主题快照/实时跟随。
- [I18N.md](I18N.md)：Unicode/Bidi、复杂脚本 shaping、fallback 与 i18n 边界。
- [RESOURCES.md](RESOURCES.md)：图片/PNG、字体 bytes、WASM registry 与生命周期。
- [RENDERER.md](RENDERER.md)：渲染契约、图元、合成差异、GPU 资源与恢复。
- [RUNTIME.md](RUNTIME.md)：Host、会话、事件循环、任务与声明式应用运行时。
- [BACKEND_GUIDE.md](BACKEND_GUIDE.md)：平台后端契约与集成指南。
- [ACCESSIBILITY.md](ACCESSIBILITY.md)：AccessKit、UIA、AT-SPI、ARIA 与已知缺口。
- [COOKBOOK.md](COOKBOOK.md)：定时器、状态栏、浮层和失效模式等常见做法。
- [audit/PROJECT_AUDIT.md](audit/PROJECT_AUDIT.md)：v0.17 基线审计与当前收口状态。

## 3. 工程与发布

- [FEATURES.md](FEATURES.md)：feature 转发链、默认依赖边界与体积预算。
- [API_STABILITY.md](API_STABILITY.md)：API 分级、`doc(hidden)` 规则与 0.x SemVer。
- [PERFORMANCE.md](PERFORMANCE.md)：性能模型、微基准与 Web 体积基线。
- [performance/BENCHMARKS.md](performance/BENCHMARKS.md)：完整规模基准与原始测量输出。
- [DEPENDENCIES.md](DEPENDENCIES.md)：依赖策略、许可证与安全公告记录。
- [ZERO_C_PROOF.md](ZERO_C_PROOF.md)：零 C/C++ 源码编译的边界与守卫。
- [TROUBLESHOOTING.md](TROUBLESHOOTING.md)：常见错误、诊断命令与修复方式。
- [STATUS.md](STATUS.md)：当前实现范围、平台状态与明确限制。
- [WASM.md](WASM.md)：Web 后端能力、字体注册、DOM 输入与限制。
- [CRATES_IO.md](CRATES_IO.md)：crate 发布顺序、门禁与常见失败。
- [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)：发布前完整检查清单与签核表。
- [RELEASE/1.0_CHECKLIST.md](RELEASE/1.0_CHECKLIST.md)：1.0 发布前逐项核对清单（规划中）。
- [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)：0.15.0 发布说明。
- [MIGRATION_0.15.md](MIGRATION_0.15.md)：0.14 → 0.15 迁移说明。
- [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md)：0.16.0 发布说明。
- [MIGRATION_0.16.md](MIGRATION_0.16.md)：0.15 → 0.16 迁移说明。
- [CHANGELOG.md](../CHANGELOG.md)：累计变更记录。

## 4. 专题设计记录

- [design/a2-multi-fragment-mapping.md](design/a2-multi-fragment-mapping.md)：A2/A3 mapping 契约。
- [design/a4-diagnostics.md](design/a4-diagnostics.md)：结构化缺字诊断。
- [design/a5-unicode-acceptance.md](design/a5-unicode-acceptance.md)：Unicode shaping 验收矩阵。
- [design/ime-composition-metadata.md](design/ime-composition-metadata.md)：IME 组合属性/子句元数据契约。
- [design/win32-ime-tsf-evaluation.md](design/win32-ime-tsf-evaluation.md)：Win32 IMM32 回退与受限 TSF `ITextStoreACP` 适配实现及真机验收边界。
- [design/runtime-architecture.md](design/runtime-architecture.md)：运行时架构设计。
- [design/glyph-atlas-contract.md](design/glyph-atlas-contract.md)：图集增量与所有权契约。
- [design/gpu-layer-isolation.md](design/gpu-layer-isolation.md)：GPU 离屏图层隔离与组透明度契约。
- [design/gpu-resource-lifecycle.md](design/gpu-resource-lifecycle.md)：GPU 设备/资源创建、丢失、重建、驱逐、同步与关闭契约（P7.4）。
- [design/dpi-policy.md](design/dpi-policy.md)：DPI 策略。
- [design/text-sharpness.md](design/text-sharpness.md)：文本锐度与 gamma 讨论。
- [design/multi-window-session.md](design/multi-window-session.md)：多窗口会话设计。
- [design/web-editable-a11y-mirror.md](design/web-editable-a11y-mirror.md)：Web 可编辑 ARIA 镜像。
- [design/wayland-backend.md](design/wayland-backend.md)：原生 Wayland 实验性后端（Experimental）。
- [design/macos-backend.md](design/macos-backend.md)：macOS 后端设计评估（NOT IMPLEMENTED）。

`design/` 下其余文件保留为历史设计记录；其中出现的历史测试路径或设备证据如已
移除，应指向 Git 标签 `v0.14.0` 归档，而不是当作当前仓库文件。

## 5. 历史入口

- [ROADMAP.md](ROADMAP.md)
- [PLAN_0.13.0.md](PLAN_0.13.0.md)
- [PLAN_0.14.0.md](PLAN_0.14.0.md)
- [A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md)
- [MIGRATION_0.14.md](MIGRATION_0.14.md)
- [RELEASE_NOTES_v0.14.0.md](RELEASE_NOTES_v0.14.0.md)

完整历史计划、测试矩阵、设备证据与验收记录保存在 Git 标签 `v0.14.0`。
