# API 稳定性与版本策略

> 当前事实基线：workspace 版本为 `0.15.0`，它是**已发布版本**（crates.io `0.15.0`，上一版 `0.14.0`）。本文描述当前版本的 API 分级、
> 兼容责任与变更规则。发布状态以
> [STATUS.md](STATUS.md) 为准。
>
> 工作树中 `0.15.0` 之后新增的未发布 API 会在对应条目标注；版本号在发布准备时
> 统一提升。未发布条目不能当作 crates.io `0.15.0` 已提供的能力。

Y901 目前处于 `0.x` 阶段。本文的目标不是宣称 API 已经达到 1.0 稳定，而是把
“哪些接口面向谁、哪些承诺兼容、哪些仍可调整、变更时必须提供什么”写清楚，
避免把实验接口、隐藏接口或内部实现误当成稳定承诺。

## 1. 版本与工程基线

- **版本**：workspace 统一版本为 `0.15.0`（已发布到 crates.io）；
  crates.io 最新已发布版本为 `0.14.0`。
- **MSRV**：Rust `1.92`（仓库工具链固定为 `1.92.0`），edition `2021`。
- **平台范围**：Windows T1、Linux X11 T2、Linux 原生 Wayland（Experimental，
  opt-in）、Web/wasm32 T3；macOS 未实现。详细分级与本轮验证边界见
  [PLATFORMS.md](PLATFORMS.md)。
- **零 C/C++ 源码编译**：框架自身不编译 C/C++ 源码，只使用白名单平台 `-sys`
  绑定及运行期系统库/ABI 调用；这不等于“运行时不依赖任何系统库”。守卫与边界
  见 [ZERO_C_PROOF.md](ZERO_C_PROOF.md)。
- **默认 feature 为空**：可选能力必须由调用方显式开启，转发链与依赖边界见
  [FEATURES.md](FEATURES.md)。

## 2. API 分级

API 分级描述接口的**目标使用者与修改约束**，不等同于后文的稳定性状态。
一个 Level 1 接口仍可能是 Experimental，一个 Level 3 接口也可能是 Stable。

| 级别 | 面向对象 | 典型接口 | 兼容重点 |
|---|---|---|---|
| **Level 1 Application API** | 应用开发者 | `y901::app`、`y901::prelude`、`create_runtime` / `try_create_runtime`、`system_theme`、`y901::file_dialog`、`y901::notification`、`y901::runtime::{Host, Options}`、`y901::widgets` 的公开控件 | 应用启动、窗口选项、消息/任务/会话入口、系统对话框、系统通知与通用控件保持可预期；实验性子层必须明确标注 |
| **Level 2 Widget Extension API** | 自定义控件与扩展作者 | `y901_ui::widget::{Widget, MountCtx, EventCtx, RenderCtx, Semantics, TextMetrics, RenderCtx}` 等扩展契约 | 新增 trait 方法必须提供默认实现；不得把可选能力改成必需实现；事件、布局、语义与绘制契约保持稳定 |
| **Level 3 Low-level Framework API** | 渲染、平台、集成与工具作者 | `y901_core`、`y901_ui` 低层模块、`y901_render`、`y901_runtime`、`y901_shell`、`y901_a11y`、平台后端适配层 | 低层数据类型和身份契约需要迁移说明；平台/后端集成桥可能带 `#[doc(hidden)]` 或 Experimental 标记，必须按实际状态判断 |

Level 2 的扩展规则另见 [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)；Level 1 的声明式
入口另见 [APP_LAYER.md](APP_LAYER.md)。

## 3. 稳定性状态

| 状态 | 含义 | 在 0.x 阶段的承诺 |
|---|---|---|
| **Stable** | 已作为公开合同提供，文档说明预期用途 | 在 0.x 策略下尽量保持兼容；如必须破坏性变更，只在 minor 版本进行，并提供迁移说明。**不等于 1.0 稳定承诺。** |
| **Experimental** | 明确标注为实验性的接口或功能 | 可能在后续 minor 版本调整、重命名或移除；变化仍需在发布/迁移说明中记录，调用方不应把它当成 1.0 承诺。 |
| **Internal** | 私有模块、`pub(crate)` 或未导出的实现细节 | 不属于公开 API，不提供兼容承诺，也不应通过外部路径依赖。 |
| **doc(hidden)** | 使用 `#[doc(hidden)] pub` 隐藏文档、但仍是 Rust 公开可达项 | **仍有公开 API 的兼容责任**；不能用隐藏文档或 facade 未单独 re-export 来规避兼容性审查。 |
| **Deprecated** | 标记为弃用、保留迁移窗口的接口 | 必须说明替代入口与移除计划；当前工作树中**没有**已标记 `#[deprecated]` 的 API。 |

### `doc(hidden)` 的边界

`#[doc(hidden)] pub` 只是不在文档中展示，编译器仍允许下游 crate 导入和命名它，
因此它不是“私有实现”的同义词。Y901 对这类接口的处理原则是：

1. 能从公开模块路径访问的 `#[doc(hidden)]` 项，仍纳入兼容性审查。
2. 后端集成桥可以在 0.x 期间调整得更频繁，但变化必须说明影响范围，不能让
   下游无意中依赖一个未声明、随时消失的入口。
3. 真正的内部实现应保持私有（`mod` / `pub(crate)`），不要用 `#[doc(hidden)]`
   包装后再声称“不是公开 API”。

## 4. SemVer 0.x 策略

Y901 采用 Rust/Cargo 生态的 `0.x` SemVer 约定：

- **minor 版本**（如 `0.14` → `0.15`）可以包含破坏性 API 变更，但必须在发布说明/
  迁移文档中明确列出旧入口、新入口与行为差异；`0.15.0` 已在 crates.io 发布，
  其变更以 [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md) 与
  [MIGRATION_0.15.md](MIGRATION_0.15.md) 为准。
- **patch 版本**只应包含兼容修复、安全修复或文档修正，不应破坏公开 API、默认
  feature 或既定行为，也不应抬高 MSRV。
- **版本号不可复用**：发布后的版本内容不可原地更改；候选阶段发现问题应继续在
  发布前修正，而不是把半成品标记为已发布。
- **0.x 的 Stable 不等于 1.0**：即使状态为 Stable，调用方仍应预期 minor 版本
  可能出现需要迁移的变更。

### Feature 变更规则

- 所有 `y901*` crate 的**默认 feature 集合保持为空**；新增能力必须是显式
  opt-in，不能静默改变默认依赖图。
- feature 的转发边关系（`y901` → `y901-shell` → 后端/渲染层）属于公开合同。
  新增、删除或重命名 feature，或改变其转发目标，都必须同步更新
  [FEATURES.md](FEATURES.md)、相关测试与迁移说明。
- `docs.rs` 的 `package.metadata.docs.rs.features` 只影响文档构建时展示的 API，
  **不会改变用户构建的默认 feature**。
- 新 feature 若引入依赖，必须继续满足零 C/C++ 源码编译、许可证与 feature graph
  守卫；不能把实验依赖混入默认路径。

### MSRV 与工具链规则

- 当前 MSRV 为 Rust `1.92`、edition `2021`；依赖升级不得在未说明的情况下抬高
  MSRV。
- 提高 MSRV 属于需要迁移说明的兼容性变化，应在 minor 版本中明确记录，而不是
  在 patch 版本中静默发生。
- 验证与 CI 使用 `--locked` 检查锁定依赖，避免本地工具链或依赖解析漂移掩盖
  可复现性问题。

## 5. 当前 `0.15.0` 公开面分类

下表是当前候选工作树中需要特别说明的公开面。分类基于实际模块可见性、现有文档
和代码中的状态标记；没有明确承诺的接口不应被外部项目当成 1.0 稳定合同。

| 公开面 | 级别 | 状态 | 说明 |
|---|---|---|---|
| `y901::app`（`App`、`Cx`、`Element`、`AppHost` 及 `run_app*` 入口） | Level 1 | **Experimental** | 实验性声明式应用层。v1 能力已实现（消息、命令、任务、多窗口会话等），但**不承诺 1.0 API 稳定性**；首次随已发布的 `0.15.0` 提供，不在 `0.14.0` 中。部分 v1.3/v1.4 控件子集在 [APP_LAYER.md](APP_LAYER.md) 中另有实验性说明。 |
| `y901::prelude`、`create_runtime` / `try_create_runtime`、`system_theme`、`Host` / `Options` / `WindowAttributes` | Level 1 | Stable（0.x 策略）；`Options::theme_mode` / `theme_mode_ref` / `resolved_theme` 为 **Experimental**（post-0.15.0 未发布） | 应用启动与平台抽象入口保持兼容；平台支持边界仍以 [PLATFORMS.md](PLATFORMS.md) 为准。`system_theme` 是快照探测；`Options::theme_mode(ThemeMode::System)` 提供 Win32/X11/Web 的 opt-in 实时跟随（只覆盖内置主题），`Options::resolved_theme` 负责启动主题的显式优先解析。`Host::on_system_theme_changed` 与 `WindowBackend::take_system_theme_update` 都是带默认实现的增量钩子。 |
| `y901::file_dialog`（`FileDialog`、`FileDialogKind`、`FileFilter`、`FileDialogError`） | Level 1 | **Experimental**（当前仅 Windows；post-0.15.0 未发布） | 原生打开/保存/目录选择入口。Windows 使用 Common Item Dialog，自动处理 STA 与前台 owner；Linux/X11、Web 返回 `Unsupported`。同步模态调用必须从 UI 线程发起，真实系统对话框交互仍属手工验收项。 |
| `y901::notification`（`Notification`、`NotificationError`） | Level 1 | **Experimental**（当前仅 Windows；post-0.15.0 未发布） | 系统通知入口。Windows 通过 WinRT `ToastGeneric` 发送，支持标题、正文与可选 AppUserModelID；Linux/X11、Web 返回 `Unsupported`。未打包桌面应用需注册 AUMID，真实通知显示仍属手工验收项。 |
| `y901::widgets` 公开控件 | Level 1 | Stable（0.x 策略） | 通用控件行为矩阵是 Level 2 自定义控件的参考实现；`y901-widgets/shaping` 仅用于集成测试，不是生产运行时转发入口（见 [FEATURES.md](FEATURES.md)）。 |
| `y901_ui::widget::Widget`、`MountCtx`、`EventCtx`、`RenderCtx`、`Semantics`、`TextSelectionSemantics`、`UiEvent::SetTextSelection` 等 | Level 2 | Stable（0.x 策略） | 自定义控件扩展契约。新增 trait 方法必须有默认实现，不得把可选方法变成必需方法；`UiEvent` 新变体属于 0.x 扩展，匹配方必须保留通配分支；`#[doc(hidden)] pub` 仍受兼容性约束。 |
| `y901_ui::typography`（`FontFamily`、`FontWeight`、`FontStyle`、`FontFallback`、`FontPolicy`、`TypographyStyle`、`FontMetrics`、`FontGeneration`） | Level 3 | Stable（0.x 策略） | T1 冻结的 opt-in 数据契约；不解析字体、不实现 fallback，也不改变旧 `TextStyle` / `CellGridEngine` 的兼容路径。详见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。 |
| `y901_runtime::task`（`TaskId`、`JoinError`、`JoinHandle`、`TaskSpawner`、`TaskRuntime`） | Level 3 | Stable（0.x 策略） | 平台无关异步任务运行时，也是 `y901::app` 的任务边界。属于 0.15 候选版中的公开接口；后续变更仍须遵循 0.x 迁移规则。 |
| `y901_runtime::session`（`WindowId`、`SessionHandle`、`SessionEvent`、`WindowRequest`、`SessionError` 等） | Level 3 | Stable（0.x 策略） | 运行期多窗口会话契约。后端不支持时通过 `SessionError::Unsupported` 等错误返回，不暴露平台句柄；Web 后端固定单 canvas，不提供桌面式多窗口会话。 |
| `y901_render::backend_font`（`FontContext`、`FontResourceId`、`ResolvedFaceId`、`FaceSlot`、`FontCatalog`、`FontLocator` 等） | Level 3 | **doc(hidden)** | T1 后端字体集成桥，使用 `#[doc(hidden)] pub`；没有在 `y901` 根单独命名 re-export，但可通过公开的 `y901::render::backend_font` 路径访问。模块文档明确不在 T1 承诺 SemVer 稳定；同时仍承担公开可达接口的兼容责任。后续已加入 TTF/TTC/CFF OTC face 验证、collection face index，并将私有 DirectWrite/Linux locator 接入 Win32/X11 自研引擎生产构造路径；完整跨平台 fallback、平台 locator 发现真实系统 CFF OTC 与真实设备验收尚未完成，不应被外部项目当作完整生产字体系统。 |
| `y901_backend_web::font_registry`（`ExplicitFontRegistry`、`FontRegistrationId`、`FontRole`、`FontRegistrationSpec`、`FontRegistryError`） | Level 3 | Stable（0.x 策略；Web 专用） | Web 显式字体适配器，只接受调用方提供的字体 bytes 与可选 collection face index；不枚举系统字体，也不使用 CSS `FontFace` 匹配。跨浏览器真实运行验收为 **NOT VERIFIED**，变更仍需迁移说明。 |
| `y901_backend_wayland`（`WaylandRuntime`、`SUPPORT_STATUS`、`clipboard_get_text`、`clipboard_set_text`） | Level 3 | **Experimental**；剪贴板桥为 `#[doc(hidden)]` | 仅 Linux 编译的实验性后端。`clipboard_get_text` / `clipboard_set_text` 是供 `y901-shell` 使用的低层集成桥，不构成稳定应用 API，无焦点窗口时 fail closed；UTF-8 文本剪贴板已通过 crate 单测与 Weston 双窗口冒烟，图像/富文本/PRIMARY 与真实桌面互操作未验收。客户端侧 `wl_pointer.set_cursor` 指针光标主题/内置形状实现保持在 crate 私有模块，不增加公开 API；XKB keymap/keysym/Compose 同样为私有模块，German Weston 冒烟通过，但完整 IME、非 Latin 布局与真实桌面多布局切换未验收；`wp_presentation` feedback 统计同样是 crate-private 诊断，不增加公开 API，也不实现自适应帧调度；真实桌面 Xcursor 主题视觉、高 DPI/fractional 渲染与 `wp_cursor_shape_v1` 未验收。 |
| `y901_a11y`（`a11y` feature） | Level 3 | Stable（0.x 策略） | AccessKit 桥与 Web ARIA 映射层。Windows UIA、Linux AT-SPI、Web ARIA 适配器按目标平台启用；原生 AccessKit 已映射文本 selection/caret（合成 `TextRun` + `SetTextSelection`），Web 只读 ARIA 镜像不复制选区。真实读屏器验收未在当前版本重验。 |
| `y901::terminal` / `y901::extras`（`terminal` / `extras` feature） | Level 3 | Stable（0.x 策略） | 可选终端扩展，默认不编译、不引入 `portable-pty`；`extras` 是 `terminal` 的兼容别名。 |
| `devtools` / `desktop-debug` | Level 3 | Stable（0.x 策略；调试专用） | 默认关闭的开发者诊断能力；不应在发布构建启用。facade `y901` 只暴露 `devtools`，由它转发到 `y901-shell/devtools`；没有对外的直接 `desktop-debug` feature。 |
| `webgl`（Web 可选渲染）与 `web-editable-mirror`（Web 实验性可编辑镜像） | Level 3 | `webgl`：Stable（0.x，T3 平台）；`web-editable-mirror`：**Experimental** | 两者当前均由 `y901` facade 经 `y901-shell` 转发；桌面构建不启用 WebGL 后端效果。`web-editable-mirror` 隐含 `a11y`，只面向实验性 Web 验收，不进入 release 体积预算矩阵。详见 [FEATURES.md](FEATURES.md)。 |
| `crates/y901-render/src/text/mapping.rs` 及内部 font locator / fallback 实现 | Internal | Internal | **不是公开 API**。A1/A2 mapping 已接入 shaping 路径，但 production mapping 目前是 shaping 内部私有校验；mapping 本身不导出，不能声称已提供完整生产 fallback。Win32 `DirectWriteFontLocator` 与 Linux/X11 `LinuxFontLocator` 是私有模块，已接入各自自研引擎生产构造路径，但不构成公开 API。 |

## 6. API 修改与发布前检查

任何触及公开面的改动，在提交前应至少确认：

1. **分级与状态是否仍准确**：新增公开项是否归入正确 Level；Experimental 是否在文档
   和模块文档中标明；是否存在遗漏的 facade 路径。
2. **`#[doc(hidden)]` 是否被滥用**：需要兼容责任的桥接接口是否仍在
   [TEXT_PIPELINE.md](TEXT_PIPELINE.md) 或相关模块文档中说明；真正内部实现是否
   保持私有。
3. **feature 图是否仍符合约定**：默认 feature 为空，转发链与
   [FEATURES.md](FEATURES.md) 一致，`scripts/check-feature-graph.ps1` 通过。
4. **MSRV 与依赖是否符合约束**：零 C/C++ 源码编译边界未被破坏，新增依赖有明确
   理由、许可证与 MSRV 依据。
5. **是否需要迁移说明**：破坏性变更只进入 minor 版本，并记录旧用法、新用法和
   行为差异；候选版本不应冒充已发布版本。
6. **平台与真实验收是否被夸大**：编译/单测通过不能写成真实设备、读屏器或浏览器
   验收通过；未执行项目明确标注 **NOT VERIFIED**。

## 7. 当前已知限制（与 API 承诺直接相关）

以下限制适用于当前候选版，不能用 API 状态或编译成功来掩盖：

- `crates/y901-render/src/text/mapping.rs` 仍是 shaping 内部私有校验；mapping 没有
  公开 API，A1/A2 已接入 shaping 路径，但完整生产 fallback 尚未完成。
- 原生 AccessKit 已映射文本 selection/caret（`TextSelectionSemantics`、
  `UiEvent::SetTextSelection`、`TextRun`/`SetTextSelection`）；Web 只读 ARIA
  镜像不复制选区。`system_theme()` 是快照；实时跟随需要显式
  `Options::theme_mode(ThemeMode::System)`，只覆盖内置主题。
- Win32 原生通知已实现（WinRT Toast；自动化测试覆盖对象创建与 XML 生成，真实
  显示需注册 AUMID 且仍为 **NOT VERIFIED**）；Win32 文件对话框已实现并有 COM
  配置自动化测试，但真实对话框交互仍为 **NOT VERIFIED**。字体 locator 已接入
  Win32/X11 自研引擎生产构造路径，但系统字体热更新、完整 deterministic fallback
  与真实设备验收尚未完成。
- Linux/X11 的 EGL/GLES 瞬态初始化、surface resize 或提交失败由 CPU 路径保底，
  并按 250ms / 500ms / 1000ms 有界退避最多重试 3 次，第 4 次连续失败后固定 CPU；
  `Y901_FORCE_SOFT`、WSL D3D12 安全守卫与非 ES3 上下文直接禁用。该恢复是窗口内部
  行为，不构成公开 API 或真实驱动恢复承诺（**NOT VERIFIED**）。
- TTC 的 face 1 与 CFF OTC 的 face 0/1 已验证；平台 locator 发现真实系统
  CFF OTC 仍未验收（**NOT VERIFIED**）。
- macOS 未实现；原生 Wayland 是 Linux 专用、默认关闭的实验性后端，默认 Linux
  路径仍是 X11/XWayland，剪贴板仅支持 UTF-8 文本；私有 XKB keymap/dead-key
  Compose 已接入，但完整 IME、非 Latin 布局与真实桌面多布局切换等平台服务仍有
  明确缺口；客户端指针光标仅完成 Xcursor 主题与六种内置形状路径，真实桌面主题
  视觉、高 DPI/fractional 渲染与 `wp_cursor_shape_v1` 未验收；`wp_presentation`
  反馈仅用于 crate-private 统计/诊断，未接入自适应帧调度。详细平台边界见
  [PLATFORMS.md](PLATFORMS.md) 与
  [design/wayland-backend.md](design/wayland-backend.md)。

相关文档：

- [STATUS.md](STATUS.md)：当前版本与实现边界
- [FEATURES.md](FEATURES.md)：feature 矩阵与转发链
- [PLATFORMS.md](PLATFORMS.md)：平台支持层级与验收状态
- [TROUBLESHOOTING.md](TROUBLESHOOTING.md)：常见错误与诊断
- [MIGRATION_0.14.md](MIGRATION_0.14.md)：上一版本迁移入口
