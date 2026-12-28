# Y901 架构入口

> 本文是架构文档的总入口，描述当前 `0.16.0` 发布版本的典型分层与边界。
> 更细的契约、模块白名单和历史设计记录分别见文末链接。crates.io 上一版
> 为 `0.15.0`；发布状态以 [STATUS.md](STATUS.md) 为准。

## 1. 目标与硬约束

Y901 是 retained-mode、纯 Rust、跨桌面与 Web 的通用 GUI 框架。架构首先保证：

1. **不编译 C/C++ 源码**：字体解析、shaping、断行、bidi、PNG 解码全部使用纯
   Rust crate；平台 ABI 绑定（如 `windows-sys`）在白名单内，不运行原生 C 构建。
2. **平台差异收敛在后端**：控件、布局、语义树与场景录制不出现 Win32、X11、
   DOM 或具体 GPU API 类型。
3. **单一应用入口**：普通应用只依赖 `y901`；子 crate 是可裁剪的高级入口。
4. **默认 feature 为空**：shaping、无障碍、终端、WebGL、调试面等能力显式开启。
5. **未验证能力必须标注**：编译通过不等于平台运行时验收，文档和 CI 必须区分。

## 2. 分层与 crate

```text
应用代码（retained-mode 或实验性 y901::app）
        │
        ▼
y901-shell（组合根、平台选择、剪贴板/文件对话框/通知/密钥/快照、create_runtime）
        │
        ├── y901-runtime（Host / PlatformRuntime / 会话 / 事件翻译 / 任务 / 诊断）
        ├── y901-widgets（可复用控件，仅依赖 ui/core）
        ├── y901-render（字体身份、字形、shaping、软光栅、GPU 场景）
        ├── y901-ui（Widget/UiTree、布局、事件、主题、文本契约、语义）
        └── 平台后端（Win32 / X11 / Wayland / Web）
                └── 可选 y901-a11y（AccessKit 语义映射与平台桥）
```

| Crate | 职责 | 关键边界 |
|---|---|---|
| `y901-core` | 区间集合、Unicode 显示宽度等纯数据 | 无 UI/平台依赖 |
| `y901-ui` | `Widget`、`UiTree`、布局、事件、主题、文本策略、Typography 类型、语义树 | 不引用具体渲染器或后端 |
| `y901-render` | `backend_font` 身份、字形引擎、私有 fallback/mapping、shaping、atlas、软光栅、`GpuScene` | 不依赖 runtime、widgets 或平台后端 |
| `y901-widgets` | 基础/复合控件与表单组合 | 只依赖 `y901-core`/`y901-ui`（渲染仅 dev 依赖） |
| `y901-runtime` | `Host`、`PlatformRuntime`、`RawEvent`、窗口会话、任务运行时、帧诊断 | 平台无关；不引用具体后端 |
| `y901-a11y`（feature-gated） | `Semantics` → AccessKit，Windows UIA / Linux AT-SPI 桥 | 不拥有控件、不参与布局 |
| `y901-backend-win32` | Win32、D3D11/WARP、IME、DPI、原生弹层、UIA | 实现 runtime 契约；不反向污染 UI |
| `y901-backend-x11` | 自研 X11 协议、EGL/GLES3（运行期加载）、软件上屏、AT-SPI | 不链接 Xlib/xcb，不编译 C |
| `y901-backend-wayland` | 实验性 `xdg-shell`、`wl_shm` 软件上屏、基础 `wl_seat`、UTF-8 `wl_data_device` 剪贴板、机会式 text-input/DnD、可选实验性 AT-SPI | 仅 Linux；默认不启用；不是 X11 的等价替代 |
| `y901-backend-web` | wasm32、Canvas 2D / WebGL2、DOM 输入、显式字体注册、ARIA | 目标条件依赖；桌面不编译 |
| `y901-extras` | 可选终端 Grid/VT/PTY | 仅 `terminal`/`extras` feature 进入依赖图 |
| `y901-shell` | 后端选择、`create_runtime()`、剪贴板/文件对话框/通知等 OS 适配、Web 导出入口 | composition root，不承载业务逻辑 |
| `y901` | facade、prelude、feature 转发、模块别名 | 唯一常用入口；不隐藏平台类型 |

物理块的依赖白名单由 `scripts/check-architecture.ps1` 守卫，设计约定见
[ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md)。

## 3. 帧与数据流

1. **平台输入**：后端把 OS/浏览器事件翻译成 `y901-runtime::RawEvent` 与
   `y901-ui::UiEvent`；运行时负责焦点、指针捕获、弹层路由与窗口会话。
2. **控件状态**：事件进入 `UiTree`，控件通过 `EventCtx` 返回 `EventResult`
   与命令/失效意图。
3. **布局**：`y901-ui` 的约束布局（Flex/Grid/Wrap/Stack）与 `LayoutCache`
   重新计算受影响节点；fresh 条件包含 constraints、layout version、dirty、
   scale bits 与 font revision。
4. **场景录制**：控件只调用 `RenderCtx`；`y901-render::GpuScene` 把图元录成
   平台无关实例、批次、纹理/图集更新与裁剪状态。
5. **上屏**：`SoftBackend` 做确定性 CPU 光栅；Win32 D3D11、X11 EGL/GLES3、
   Web WebGL2 消费同一份场景。静止帧不重绘，局部变化优先走脏区。
6. **无障碍**：`Widget::semantics` 形成语义快照，可选映射到 AccessKit/UIA/
   AT-SPI 或浏览器隐藏 ARIA 镜像。

状态与失效模型见 [FRAMEWORK.md](FRAMEWORK.md)、[LAYOUT.md](LAYOUT.md)、
[RENDERER.md](RENDERER.md) 与 [RUNTIME.md](RUNTIME.md)。

## 4. 应用模型

两种入口共存：

- **Retained-mode**：`Host` + `UiTree` + `PlatformRuntime`；适合自定义绘制、细粒度
  局部更新和直接控制节点生命周期。
- **声明式应用层**：`y901::app` 的 `App`、`Cx`、`Element`、`AppHost`、
  `run_app` / `run_app_session`；负责消息、命令、任务、多窗口会话与可保存控件
  状态。它是**实验性 v1**，不代表 1.0 API 稳定。

详见 [APP_LAYER.md](APP_LAYER.md)、[FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md) 与
[design/runtime-architecture.md](design/runtime-architecture.md)。

## 5. 字体与文本

- `y901-render::backend_font` 定义 `FontContext`、`FontResourceId`、
  `ResolvedFaceId`、`FaceSlot`、`FontCatalog`、`FontPolicy` 等身份与失效契约；
  collection 的 `face_index` 与旧 fallback chain slot 分离。
- `font_engine/fallback.rs` 是私有 grapheme 级 fallback resolver，已接入 shaped
  Soft/Win32 路径；私有 `DirectWriteFontLocator` 与 Linux `font_locator` 已接入
  Win32/X11 自研引擎生产构造路径，按请求字族与 `FontPolicy` 回退字族构建目录，
  目录失败时回退旧的 `resolve_font_path` / `platform_fallback_paths` 路径。
- `text/mapping.rs` 是 shaped 布局内部私有的 multi-fragment mapping / ownership
  校验，不是公开 API，也不代表完整生产 fallback 已交付。
- 文本编辑、Bidi、换行、caret/selection/IME 与 Typography 几何由 `y901-ui` 与
  `y901-widgets` 提供；默认未开启 shaping 时保留等宽兼容路径。

详见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[TEXT_EDITING.md](TEXT_EDITING.md)、
[I18N.md](I18N.md) 与 [RESOURCES.md](RESOURCES.md)。

## 6. 平台与无障碍

| 平台 | 层级 | 当前状态 |
|---|---|---|
| Windows 10/11 + Win32/D3D11 | T1 | 参考平台；CI 编译/单测/集成；TSF `ITextStoreACP` 适配已接入并带单测、IMM32 保留回退；真实 GPU/Narrator/输入法未重验 |
| Linux + X11（含 XWayland） | T2 | 尽力支持；CI 编译/单测；真实 X11/Orca 未重验 |
| Linux + 原生 Wayland | Experimental | 独立 opt-in 后端；Weston 首帧/presentation feedback/seat/双窗口剪贴板/六形状光标回退/German keymap 冒烟通过；私有 XKB keymap/dead-key Compose、机会式 `wp_cursor_shape_v1` 与可选实验性 AT-SPI 已接入；剪贴板仅 UTF-8 文本，`wp_presentation` 仅作诊断且未实现自适应调度，支持 `wp_cursor_shape_v1` 的真实 compositor 路径、真实桌面光标主题/高 DPI、完整 IME/非 Latin、真实桌面多布局切换与真实 GNOME/KDE/Orca 无障碍验收仍未完成 |
| Web / wasm32 | T3 | 编译/feature 矩阵/release 体积门禁；真实浏览器/IME/读屏器 NOT VERIFIED |
| macOS | 不支持 | 无后端，仅有设计说明 |

平台边界与限制见 [PLATFORMS.md](PLATFORMS.md)、[WASM.md](WASM.md)、
[BACKEND_GUIDE.md](BACKEND_GUIDE.md) 与 [ACCESSIBILITY.md](ACCESSIBILITY.md)。

## 7. Feature 与依赖隔离

- Workspace 的 `default` feature 为空；能力由 `y901` 转发到 shell 与对应后端。
- `shaping` 转发到 render 与 Win32/X11/Wayland/Web 后端（Wayland 为弱转发）；
  `wayland` 只影响 Linux 目标；`webgl`、`web-editable-mirror` 只影响 Web 目标；
  `terminal` 隔离 PTY/VT 依赖；`a11y` 按平台启用 UIA/AT-SPI/ARIA；原生 Wayland
  需同时启用 `wayland,a11y` 才编译实验性 AT-SPI 适配器（弱转发，不启用空后端）。
- 原生依赖通过 `cfg(target_os)` / `cfg(target_arch)` 隔离，WASM 不引入原生后端。
- 完整矩阵与自动守卫见 [FEATURES.md](FEATURES.md) 与
  `scripts/check-feature-graph.ps1`。

## 8. 工程质量与验证

`.github/workflows/ci.yml` 覆盖 Windows、Linux/X11、Linux/Wayland（实验性）、WASM
与依赖/许可证检查；还包括
feature graph、架构白名单、文档链接、版本一致性、打包检查、golden contracts、
确定性鲁棒性语料（fuzzing 的 CI 替代品）和微基准框架。真实 GPU、屏幕阅读器、
浏览器 e2e 与手工平台验收不能被编译结果替代，须单独记录为已验证或 NOT VERIFIED。

性能基线与 Web 体积预算见 [PERFORMANCE.md](PERFORMANCE.md)；发布门禁见
[RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md) 与 [CRATES_IO.md](CRATES_IO.md)。

## 9. 明确未完成项

- 完整 deterministic 跨平台 fallback 验收、平台 locator 发现真实系统 CFF OTC，
  以及真实系统 variable font 命名实例运行验收（显式 bytes 轴实例化与平台
  locator 展开已由固定 fixture 测试，但尚未在真实设备字体集合上验收）；
  macOS 仍无 locator；Wayland 后端暂用保守的 `resolve_font_path` /
  `platform_fallback_paths`，不宣称已接入 LinuxFontLocator；Win32/X11 系统字体
  热刷新与 X11 运行期 `set_font` 已接线，但真实 X11/设备验收未完成
  （**NOT VERIFIED**）。
- Raw Input 与真实触控/笔硬件验收；Win32 已将 `WM_POINTER*` 的
  `PT_TOUCH`/`PT_PEN` 接触、取消与笔悬停映射到统一 `RawEvent::Pointer*`，
  Linux/X11 已通过 XInput2 2.2+ 接入主窗口触控（低版本降级核心指针），但真实
  触摸硬件、驱动手势、笔设备、`TouchOwnership` 与多设备热插拔、压力/倾斜/
  橡皮擦、手掌拒绝与 Windows Ink 手势仍未验收（**NOT VERIFIED**）。实时系统
  主题监听已由 Win32/X11/Web 的 opt-in `ThemeMode::System` 路径提供，但真实
  设备验收仍为 **NOT VERIFIED**。
- X11 真实桌面/硬件下的 XKB 多 group 布局切换验收、真实驱动下的 GPU 恢复验收及
  跨屏 DPI 全面验收。
- macOS、Android、iOS 后端；原生 Wayland 的完整剪贴板（图像/富文本/PRIMARY）/
  完整 IME/非 Latin 布局与真实桌面多布局切换/GPU/支持 `wp_cursor_shape_v1` 的
  真实 compositor 路径/真实桌面 Xcursor 主题视觉与高
  DPI 光标渲染等生产级能力；Wayland AT-SPI 仅为主 surface 实验实现，真实
  GNOME/KDE/Orca 验收尚未完成。
- 真实设备/屏幕阅读器/浏览器性能与兼容性验收。

这些项目不得在发布说明或文档中被描述成已经支持。

## 10. 文档地图

- 总览与边界：[STATUS.md](STATUS.md)、[FRAMEWORK.md](FRAMEWORK.md)、
  [ARCHITECTURE_BLOCKS.md](ARCHITECTURE_BLOCKS.md)
- 应用与控件：[QUICKSTART.md](QUICKSTART.md)、[FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)、
  [APP_LAYER.md](APP_LAYER.md)、[COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)、
  [COOKBOOK.md](COOKBOOK.md)、[WINDOW_GUIDE.md](WINDOW_GUIDE.md)
- 文本与布局：[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[TEXT_EDITING.md](TEXT_EDITING.md)、
  [LAYOUT.md](LAYOUT.md)、[THEME.md](THEME.md)、[I18N.md](I18N.md)、
  [RESOURCES.md](RESOURCES.md)
- Runtime 与渲染：[RUNTIME.md](RUNTIME.md)、[RENDERER.md](RENDERER.md)、
  [design/runtime-architecture.md](design/runtime-architecture.md)
- 平台与无障碍：[PLATFORMS.md](PLATFORMS.md)、[WASM.md](WASM.md)、
  [BACKEND_GUIDE.md](BACKEND_GUIDE.md)、[ACCESSIBILITY.md](ACCESSIBILITY.md)
- 工程与发布：[FEATURES.md](FEATURES.md)、[API_STABILITY.md](API_STABILITY.md)、
  [PERFORMANCE.md](PERFORMANCE.md)、[DEPENDENCIES.md](DEPENDENCIES.md)、
  [ZERO_C_PROOF.md](ZERO_C_PROOF.md)、[TROUBLESHOOTING.md](TROUBLESHOOTING.md)、
  [CRATES_IO.md](CRATES_IO.md)、[RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)、
  [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)、
  [MIGRATION_0.15.md](MIGRATION_0.15.md)
