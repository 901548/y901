# Y901 0.14 → 0.15 迁移说明

> 状态：**0.15.0 已发布到 crates.io（12/12 crate，2026-12-20）**，annotated tag
> `v0.15.0` 指向 `3c19c11e`，docs.rs 构建成功。上一已发布版本为 `0.14.0`。
> 本文记录从 `0.14.0` 到 `0.15.0` 的公开 API、
> feature、行为和平台边界变化；发布状态以 [STATUS.md](STATUS.md) 为准。

## 1. 兼容性摘要

- **版本**：12 个 workspace crate 统一切换到 `0.15.0`，内部 path 依赖约束同步。
- **MSRV**：保持 Rust `1.92`，未提高最低工具链要求。
- **默认 feature**：仍然全部为空；未开启任何 feature 时保持轻量依赖树。
- **SemVer**：0.x 规则下允许在 minor 版本包含有迁移说明的破坏性变化。本轮
  大部分是新增 API，少数返回类型与公开结构/枚举需要调用方更新（见 §3）。
- **仓库范围**：0.15 候选树已收敛为 framework-only；历史 Demo、探针脚本与完整
  验收日志保留在 Git 标签 `v0.14.0`，不再作为跑通 `0.15` 的前置条件。
- **发布记录**：`0.15.0` 已上传 crates.io 且 docs.rs 构建成功；发布状态以
  [STATUS.md](STATUS.md) 与 [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)
  为准。

## 2. 升级步骤

1. 将 `y901` 与直接使用的 `y901-*` crate 一起升级到同一版本；workspace crate
   必须保持版本一致。
2. 如果需要 shaped 文本、无障碍、终端或 WebGL，显式开启对应 feature；不要
   假设默认 profile 会自动启用它们。
3. 检查对 `UiEvent` 的穷尽 `match`，补上新增的 `Scroll`、`Pointer*` 与
   `SetTextSelection` 分支（见 §3.1）。
4. 检查使用结构体字面量构造的 `TextStyle`、`EventCtx` 与主题类型，补上新增
   字段或改用构造器/`..TextStyle::default()`。
5. 检查调用 `TextBuffer::insert_str` 与 `Invalidation::also_invalidate` 的代码：
   它们现在返回 `bool` / `Subscription`；忽略返回值仍可编译，但需要保存句柄时
   请显式接收。
6. 如果依赖旧字体加载路径，迁移到 `y901_render::backend_font` 的资源/face
   identity；需要 shaped 布局时使用 `y901`/`y901-render` 的 `shaping` feature。
7. 如需使用声明式应用层，请显式启用 `y901::app` 并注意它是**实验性 v1**。
8. 重新运行 `cargo fmt`、`cargo check`、`cargo test`，并在 Windows/Linux/WASM
   目标上检查 feature 组合。

## 3. 需要留意的公开 API 变化

### 3.1 事件、指针与滚动

- `UiEvent` 新增：
  - `UiEvent::Scroll { delta, pos, source }`；
  - `UiEvent::PointerDown`、`PointerMove`、`PointerUp`、`PointerCancel`；
  - `UiEvent::SetTextSelection { anchor, focus }`（无障碍桥回派的文本选区，
    UTF-8 字节偏移）。
- 新增 `PointerId`、`PointerKind`、`ScrollSource`、`ScrollDelta`、
  `DispatchOutcome`、`FocusSource`，以及 `UiEvent` 的
  `pointer_id()` / `pointer_kind()` / `is_pointer_event()` / `position()` 辅助方法。
- `EventCtx` 新增指针/焦点/默认行为相关字段与方法（包括 `prevent_default()`、
  `is_default_prevented()`、`focus_visible()`、`focus_source()`）。
- `Widget` 增加了带默认实现的指针扩展方法（例如 `accepts_pointer_events` /
  指针捕获相关回调）；旧实现保持兼容，但需要多指针、触摸或笔语义的控件应检查
  并覆盖这些方法。
- **迁移动作**：对 `UiEvent` 的穷尽 `match` 添加新分支或 `_` 分支；不要用裸
  结构体字面量复制 `EventCtx`。

### 3.2 文本、样式与编辑

- `TextStyle` 新增 `strike_through: bool`。`TextStyle::default()` 会自动补全；
  使用结构体字面量的代码需显式添加该字段或使用 `..TextStyle::default()`。
- `TextBuffer::insert_str(&str)` 的返回值从 `()` 改为 `bool`（表示是否有变化）。
  `TextBuffer` 新增事务 API：`begin_transaction()`、`commit_transaction()`、
  `abort_transaction()`、`in_transaction()`。
- `TextMetrics` 新增带默认实现的方法：`font_generation()`、`font_metrics()`、
  `line_font_metrics()`、方向化 shaped 行方法以及 shaped-run 方法。旧测试替身和
  第三方实现无需立即覆盖，但真实字体后端应实现它们以支持 DPI/字体 revision
  缓存、行盒几何与复杂脚本。
- 新增 `LineBoxGeometry`、`TextAlign`、`RectangularSelection`、`WrapMode`、
  `WrapOptions`、`wrap_with_options()`，以及文本/选区脏区辅助函数。
- `Semantics` 新增 `text_selection: Option<TextSelectionSemantics>` 与
  `.text_selection(anchor, focus)` 构建器（UTF-8 字节偏移）；`TextInput` /
  `TextArea` 在非密码模式下自动填充。`TextSelectionSemantics` 为新增公开类型。
- `y901-ui::typography` 新增 `FontFamily`、`FontWeight`、`FontStyle`、
  `FontFallback`、`FontPolicy`、`FontMetrics`、`FontGeneration`、
  `TypographyStyle`、`LineHeight` 等配置/几何类型，并在 `y901_ui` 根部导出。
- `y901-widgets` 新增 `Select`、`VirtualizedList`、`SearchField`、
  `VirtualizedTable`、`DataGrid`、`NumberInputState` 等名称；部分旧名仍保留为
  兼容别名/同一类型。

### 3.3 失效、信号与树

- `Signal::batch()` 与 `Subscription` 新增；`Subscription` 支持
  `id()`、`cancel()`、`is_active()`、`revision()`。
- `Invalidation::also_invalidate()` 现在返回 `Subscription`（以前返回 `()`）；
  `Invalidation` 还新增 `remove()`/`clear()`/`set_wake_hook()` 等管理接口。
- `UiTree` 新增 `replace_root()`、`replace_root_with_widget_states()`、
  `save_widget_states()`、`restore_widget_states()`、焦点作用域、`dispatch_event()`、
  `dispatch_to_event()` 与重复 id 检查。根替换会丢弃旧树残留命令；依赖旧
  “继续消费隐藏代际命令”行为的代码需要重新检查。
- `TextBuffer`、`TextMetrics` 与 `UiTree` 的上述新增多数为增量 API；阅读
  [TEXT_EDITING.md](TEXT_EDITING.md)、[LAYOUT.md](LAYOUT.md) 与
  [RUNTIME.md](RUNTIME.md) 了解语义。

### 3.4 主题与系统偏好

- `y901_ui::theme` 新增 `ThemeTokens`、`SpacingTokens`、`RadiusTokens`、
  `BorderTokens`、`ShadowTokens`、`ControlMetrics`、`FocusRing`、
  `TypographyTokens`、`ThemeMode`、`ThemeVariant` 与 `SystemTheme`。
- 新增 `Theme::resolve(mode, system)`，以及平台/门面级 `system_theme()`。
- 系统主题目前是**快照**（Windows 注册表、Linux XSettings/GTK 环境、Web
  media query），不监听实时变化。

### 3.5 字体、shaping 与诊断

- 新增 `y901_render::backend_font` 公开模块，提供 `FontContext`、
  `FontContextIdentity`、`FontContextRevision`、`FontResourceId`、
  `FontResourceSnapshot`、`ResolvedFaceId`、`FaceSlot`、`FontStretch`、
  `FontCatalog`、`FontResolver` 等身份/解析契约，并在 `FontEngine`/`SoftBackend`
  中接入。
- `MyFontEngine` 新增 `from_face_slot()`、`with_font_selection()`、
  `rebind_font_context()`、`font_context_identity()`、`shaping_identity()`、
  `push_face_slot()` 等；旧 `push_fallback()` 保留。
- `y901_render::text` 新增 shaped 诊断和 run 报告类型（`ShapedLayoutReport`、
  `MissingGlyphDiagnostic`、`GlyphEvidenceId`、`SourceRange`、
  `OwnershipCompleteness`、`AssociationCompleteness`、`ShapedRunCaretStop` 等），
  以及 collection face-aware shaping 入口。
- **私有边界**：`y901_render::text::mapping` 仍是 private module，只由 shaped
  布局内部校验调用；`font_engine::fallback` 是私有 resolver。不要依赖它们作为
  公共 API，也不要声称完整生产 fallback 已交付。
- Win32 `DirectWriteFontLocator` 与 Linux `font_locator` 仍是私有模块，但已接入
  各自自研引擎的生产构造路径；它们不是公开 API，也不代表完整生产 fallback 已交付。

### 3.6 Runtime、任务与声明式应用层

- 新增 `y901::app`（`App`、`Cx`、`CxHandle`、`Element`、`AppHost`、`run_app`、
  `run_app_many`、`run_app_session` 等），以及消息/命令/任务/窗口会话与可保存
  控件状态。它是**实验性 v1**，不是稳定 1.0 API。
- `y901-runtime` 新增 `task` 模块（`TaskRuntime`、`TaskSpawner`、`JoinHandle`、
  `JoinError`、`TaskId`）、`LifecycleEvent`、会话句柄与有默认实现的 `Host`
  生命周期钩子（`take_exit_request()`、`on_lifecycle()`、`on_shutdown()`）。
- `y901::prelude` 的历史常用项保持兼容；`app` 模块需要显式导入
  `use y901::app::{...}`。

### 3.7 Feature 与依赖

| Feature | 0.14 | 0.15 候选 |
|---|---|---|
| `y901/default` | 空 | 仍为空 |
| `y901/shaping` | 主要转发 render | 经 shell 转发到 render、Win32、X11、Web |
| `y901/webgl` | 无 facade 入口 | 转发 `y901-shell/webgl` → wasm 后端 |
| `y901/web-editable-mirror` | 无 facade 入口 | 转发 shell → wasm 后端，并隐含 `a11y` |
| `y901-shell/shaping` | 转发 render + Win32 + X11 | 增加 `y901-backend-web/shaping` |
| Linux 字体发现 | 无 | 新增仅 Linux 的纯 Rust `fontdb 0.24`（关闭默认 feature），并接入 X11 自研引擎目录构建 |

依赖审计与新增依赖理由见 [DEPENDENCIES.md](DEPENDENCIES.md)；feature 图见
[FEATURES.md](FEATURES.md)。

## 4. 行为变化与迁移注意

- **布局缓存**：fresh 条件现在包含字体 metric identity/revision；旧代码若依赖
  “改了字体度量但不清缓存仍命中”的行为，需要按新的 `font_generation` 契约更新。
- **根树替换**：旧代际命令会被丢弃，避免延迟回调污染新树；依赖旧行为的命令
  队列测试需要更新。
- **D3D11 脏区**：多脏矩形/复制路径有新的批处理与安全回退；不要把 CPU 的
  `SoftBackend` 失败自动回退当成 D3D11 行为（WARP 是 D3D 内部回退）。
- **Web 构建**：`-Profile release -DevTools` 会被脚本拒绝；release bundle 受
  1.5–2.25 MiB 体积硬预算约束。`-Profile dev -DevTools` 仅用于本地调试。
- **无障碍**：隐藏 ARIA 镜像、UIA/AT-SPI 的语义更新保持可选；敏感 input
  `value` 不会复制到镜像。原生 AccessKit 出口新增文本 selection/caret 映射
  （`TextRun` + `SetTextSelection`）；Web 只读 ARIA 镜像仍不复制选区。
- **平台仓库收敛**：当前不再包含历史 Demo/探针脚本；需要旧示例时查看
  `v0.14.0` 标签，不要在当前分支寻找已删除文件。

## 5. 已知限制（0.15 候选）

- Windows：真实 GPU/Narrator 未在本轮重验；文件对话框、原生通知、实时主题
  监听、完整触摸/笔/Raw Input 未实现；DirectWrite locator 已接入自研引擎生产
  构造路径，但系统字体热更新与完整跨平台 fallback 未验收。
- Linux/X11：真实 X11/Orca 未在本轮重验；完整 XKB/死键/Compose、GPU 失败重试
  与逐屏 DPI 未完成；fontdb locator 已接入启动/弹层/DPI 重建路径，但真实 Linux
  运行与系统字体热更新未验收。
- Web：T3；浏览器 smoke、IME 与真实读屏器 NOT VERIFIED；不提供 OS 弹窗或进程
  spawn；系统主题为快照。
- 文本：CFF OTC 未验证，彩色字形支持不完整，复杂脚本上下文安全切面未完成。
- macOS、原生 Wayland、Android、iOS 无后端。

## 6. 相关文档

- [CHANGELOG.md](../CHANGELOG.md)
- [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)
- [API_STABILITY.md](API_STABILITY.md)
- [FEATURES.md](FEATURES.md)
- [PLATFORMS.md](PLATFORMS.md)
- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)
