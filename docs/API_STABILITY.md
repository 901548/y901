# API 稳定性与版本策略

> 当前事实基线：当前 workspace 版本为 `0.16.0`（已发布）；crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）。本文描述当前版本的 API 分级、
> 兼容责任与变更规则。发布状态以
> [STATUS.md](STATUS.md) 为准。
>
> 相对 `0.15.0` 新增的 API 会在对应条目标注；这些能力首次随 `0.16.0` 提供。

Y901 目前处于 `0.x` 阶段。本文的目标不是宣称 API 已经达到 1.0 稳定，而是把
“哪些接口面向谁、哪些承诺兼容、哪些仍可调整、变更时必须提供什么”写清楚，
避免把实验接口、隐藏接口或内部实现误当成稳定承诺。

## 1. 版本与工程基线

- **版本**：workspace 统一版本为 `0.16.0`（已发布）；
  crates.io 最新已发布版本为 `0.16.0`，上一版 `0.15.0`，更早为 `0.14.0`。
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

## 5. 当前 `0.16.0` 公开面分类

下表是当前 `0.16.0` 发布版中需要特别说明的公开面。分类基于实际模块可见性、现有文档
和代码中的状态标记；没有明确承诺的接口不应被外部项目当成 1.0 稳定合同。

| 公开面 | 级别 | 状态 | 说明 |
|---|---|---|---|
| `y901::app`（`App`、`AppError`、`Cx`、`Element`、`AppHost` 及 `run_app*` 入口） | Level 1 | **Experimental** | 实验性声明式应用层。v1 能力已实现（消息、命令、任务、多窗口会话等），但**不承诺 1.0 API 稳定性**；首次随已发布的 `0.15.0` 提供，不在 `0.14.0` 中。post-0.15.0 新增 `AppError`、`AppHost::try_new` / `try_new_in_session` 与 `take_error()`：初始化失败以结构化错误返回（`new*` 保留兼容 panic 外壳），运行期重建失败保留旧树并记录错误；同时新增实验性 `badge` / `badge_dot` / `alert` / `empty_state` / `error_state` / `form_field` / `status_bar` 工厂及对应 `Element` 属性。部分 v1.3/v1.4 控件子集在 [APP_LAYER.md](APP_LAYER.md) 中另有实验性说明。 |
| `y901::prelude`、`create_runtime` / `try_create_runtime`、`system_theme`、`Host` / `Options` / `WindowAttributes` | Level 1 | Stable（0.x 策略）；`Options::theme_mode` / `theme_mode_ref` / `resolved_theme` 为 **Experimental**（`0.16.0` 新增） | 应用启动与平台抽象入口保持兼容；平台支持边界仍以 [PLATFORMS.md](PLATFORMS.md) 为准。`system_theme` 是快照探测；`Options::theme_mode(ThemeMode::System)` 提供 Win32/X11/Web 的 opt-in 实时跟随（只覆盖内置主题），`Options::resolved_theme` 负责启动主题的显式优先解析。`Host::on_system_theme_changed` 与 `WindowBackend::take_system_theme_update` 都是带默认实现的增量钩子。 |
| `y901::file_dialog`（`FileDialog`、`FileDialogKind`、`FileFilter`、`FileDialogError`） | Level 1 | **Experimental**（当前仅 Windows；`0.16.0` 新增） | 原生打开/保存/目录选择入口。Windows 使用 Common Item Dialog，自动处理 STA 与前台 owner；Linux/X11、Web 返回 `Unsupported`。同步模态调用必须从 UI 线程发起，真实系统对话框交互仍属手工验收项。 |
| `y901::notification`（`Notification`、`NotificationError`） | Level 1 | **Experimental**（当前仅 Windows；`0.16.0` 新增） | 系统通知入口。Windows 通过 WinRT `ToastGeneric` 发送，支持标题、正文与可选 AppUserModelID；Linux/X11、Web 返回 `Unsupported`。未打包桌面应用需注册 AUMID，真实通知显示仍属手工验收项。 |
| `y901::widgets` 公开控件 | Level 1 | Stable（0.x 策略） | 通用控件行为矩阵是 Level 2 自定义控件的参考实现；`y901-widgets/shaping` 仅用于集成测试，不是生产运行时转发入口（见 [FEATURES.md](FEATURES.md)）。post-0.15.0 新增的显式本地化配置（`ComboBox::placeholder`、`NumberInput::decimal_separator`、`DatePicker::text(DatePickerText)`）与控件 `.typography(..)`/disabled 扩展均属 0.x additive API。当前工作树新增的 `CodeEditor`、`RichTextEditor`（含 additive 的 `text_store_revision` / `text_store_snapshot` 与 `double_click_window` / `get_double_click_window`）、`NumberInput` 的 additive `preedit` / `text_store_revision` / `text_store_snapshot` 与 IME 受控写回、`MarkdownViewer`、`parse_markdown`、`FileExplorer`、`FileEntry`/`FileEntryKind`、`LineChart`/`BarChart`/`ChartSeries` 与 `VirtualList`/`VirtualizedList` 类型别名同样遵循 0.x additive 规则；各自受限能力与未完成交互见 [COMPONENT_CATALOG.md](COMPONENT_CATALOG.md) §6，不得把它们描述为完整 IDE/可视化产品控件。 |
| `y901_ui::widget::Widget`、`MountCtx`、`EventCtx`、`RenderCtx`、`Semantics`、`TextSelectionSemantics`、`UiEvent::SetTextSelection` 等 | Level 2 | Stable（0.x 策略） | 自定义控件扩展契约。新增 trait 方法必须有默认实现，不得把可选方法变成必需方法；`UiEvent` 新变体属于 0.x 扩展，匹配方必须保留通配分支；`#[doc(hidden)] pub` 仍受兼容性约束。post-0.15.0 新增的 `RenderCtx::fill_shadow` 与 `fill_inner_shadow` 是可覆盖的默认方法，分别表示线性衰减圆角外阴影与裁剪到圆角形状内部的内阴影（非高斯/spread）；`RenderCtx::push_layer` / `pop_layer` 同样是带默认实现的图层隔离与组透明度契约，默认分别返回 `false` / 空操作，表示后端不支持，旧自定义后端无需改实现即可继续编译；当前 `SoftBackend` 是参考实现，`GpuCanvas` 与 WebGL2/EGL-GLES3/D3D11 后端实现相同契约，生产 `UiTree` 尚无调用者，真实 GPU 像素验收仍为 **NOT VERIFIED**。`Widget::ime_caret_rect` 与 `Widget::ime_text_store_snapshot` 同样是默认 `None` 的只读 IME 钩子，`UiTree::focused_ime_caret_rect` / `focused_ime_text_store_snapshot` 只查询焦点控件。post-0.15.0 新增的 `Role::IMAGE`、`EventCtx::request_popup_following` / `request_modal_popup_following` 与 `#[doc(hidden)]` 的 `Widget::for_each_state_child` / `for_each_state_child_mut` / `on_popup_closed` 均以可选默认行为提供，旧自定义控件和旧 `Role` 匹配代码无需改动；`Widget::children_mut` 与 `children_mut_for_traversal` 的文档明确结构修改必须经 `UiTree` 结构接口，逃逸修改会被 `UiTree::debug_verify_invariants` 检出。 |
| `y901_ui::tree::{DuplicateWidgetIds, TabRoute}` 与 `UiTree::{try_new, try_replace_root, try_replace_root_with_widget_states, duplicate_ids, debug_verify_invariants, open_popup_following, open_modal_popup_following, with_node_state_mut, with_popup_state_mut}` | Level 3 | Stable（0.x 策略）；校验与 state-only 入口为 additive 扩展 | 初始建树、根替换和动态入口统一以结构化错误报告重复控件 ID；`try_*` 不改变旧 panic 外壳的兼容行为。`debug_verify_invariants` 是只读诊断入口，检查焦点/捕获/索引/绘制序等结构不变量；`open_*_following` 与 `EventCtx` 同源，浮层在布局时解析 owner 当前矩形。`with_node_state_mut` / `with_popup_state_mut` 是 `0.16.0` 后 additive 的仅视觉/语义状态事务：不请求重排、局部标脏并刷新语义 revision，旧 `with_node_mut` / `with_popup_mut` 的保守失效语义保持不变；调试构建拒绝回调改变 id、子结构、布局版本或布局/索引相关属性。目标隐藏、未布局、未索引或原生浮层时保守整窗标脏；该入口不适用于几何或结构修改。仅覆盖 `UiTree` 公开可达接口，不把 `pub(crate)` 索引暴露为稳定 API。 |
| `y901_ui::{TextGraphemeSpan, TextClusterOwnership, TextGlyphOwnership, TextFragmentOwnership, TextGlyphAssociation, TextSourceCompleteness, TextOwnershipCompleteness, TextOwnershipAvailability, TextAssociationCompleteness, TextLayoutCompleteness, TextMissingGlyphReason, TextMissingGlyphDiagnostic, TextLayoutReport, TextLayoutReportLookup}` 与 `TextMetrics::{shaped_layout_report, shaped_layout_report_directional}` | Level 2 | **Experimental**（layout-local；`0.16.0` 新增） | 与本次 shaping/mapping 同源的只读缺字与 ownership/association 诊断 DTO。ordinal 与 byte range 仅在所属 `TextLayoutReport` 内有效，不能跨布局缓存，也不暴露私有 `FragmentId`/`GraphemeId` 作为稳定身份。`TextMetrics` 的两个查询方法均带默认实现并返回 `Unavailable`，旧后端与 legacy cell 路径无需改动。 |
| `y901_ui::{Clipboard, MemoryClipboard, NullClipboard}`（及 `y901-widgets` 兼容重导出） | Level 2 | Stable（0.x 策略；规范定义 post-0.15.0 迁入 `y901_ui`） | 同步纯文本剪贴板端口与默认/内存实现；`y901-widgets` 的 `text_input` 与根导入路径继续重导出同一 trait 身份。`y901-widgets::clipboard` 自 v0.15.0 起即为私有模块，不是公开导入路径；公开入口是 `y901-widgets::{Clipboard, MemoryClipboard, NullClipboard}`、`y901-widgets::text_input::{Clipboard, MemoryClipboard, NullClipboard}` 与 `y901_ui::{Clipboard, MemoryClipboard, NullClipboard}`。规范定义迁移只改变定义 crate/路径，不改变旧导入源代码；详见 [MIGRATION_0.16.md](MIGRATION_0.16.md) §3.1.1。 |
| `y901_ui::{TextEdit, DocumentSelection, EditOutcome}`（及 `y901_ui` 根 re-export） | Level 3 | Stable（0.x 策略；`0.16.0` 新增） | 借用 `TextBuffer` 与 `Composition` 的布局无关编辑会话，编排选区、删除、撤销/重做、剪贴板命令与 preedit 提交；不拥有第二份正文或剪贴板。`DocumentSelection` 保留 anchor/cursor 方向，`EditOutcome` 区分 handled/text/selection/history 变化。 |
| `y901_ui::Composition`、`CompositionAttribute`、`CompositionAttributeRange`、`CompositionClauseRange`（及 `y901_ui` 根 re-export） | Level 3 | Stable（0.x 策略；`0.16.0` 新增） | 共享 IME preedit 值：保存尚未提交的文本、可选的 UTF-8 字节选区/光标偏移，以及规范化的 UTF-8 属性/子句区间，写入时钳制并按 UAX #29 字素边界吸附，不写入 `TextBuffer` 或撤销历史。`set_with_metadata` 提供完整快照；`set`/`clear` 清空元数据，`update` 保守清空元数据。`y901-widgets` 的 `TextInput`/`TextArea`/`NumberInput`/`RichTextEditor` 保留完整值并随状态快照迁移，`TextInput`/`NumberInput` 在单行分隔符归一化时重映射区间（`NumberInput` 提交/受控写回时按数值规则过滤）；Win32 IMM `GCS_COMPATTR`/`GCS_COMPCLAUSE`、X11 IBus `IBusAttrList` 与 Web `compositionupdate`（仅文本/光标/选区）已接线。`TextInput`/`TextArea`/`NumberInput`/`RichTextEditor` 复用按规范化属性分段绘制背景、前景色、语义下划线和 RTL 视觉顺序；密码显示串重映射仅适用于支持密码模式的 `TextInput`/`TextArea`。旧 `RawEvent::Ime`/`UiEvent::Compose` 保持文本兼容；穷尽 `match` 需补新枚举分支。X11 IBus 与实验性 Wayland `zwp_text_input_v3` 已接入有界只读 surrounding-text；Win32 TSF `ITextStoreACP` 适配已接入并以 `ImePreedit`/`ImeReplace` 投影文本、光标/选区与受控替换，属性经有界 `GUID_PROP_ATTRIBUTE` 读取投影；TSF 标准预定义属性中没有 `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，因此 clause 保持为空（不伪造），IMM32 仍解析 `GCS_COMPCLAUSE`；真实 IME 运行时与 Web 属性投影仍未验收（**NOT VERIFIED**）。 |
| `y901_ui::{TextStoreRevision, TextStoreCapabilities, TextStoreSnapshot, TextStoreDeleteRequest, TextStoreReplaceRequest}`（及 `y901_ui` 根 re-export） | Level 3 | Stable（0.x 策略；`0.16.0` 新增，删除与受控替换事务为 additive 扩展） | IME 文本存储值契约，偏移为 UTF-8 字节与 UAX #29 字素边界；`TextStoreSnapshot::capture` 对未包含完整选区、越界、敏感/不可编辑控件或活动组合态 fail closed。`TextStoreCapabilities::delete_surrounding_text` 声明删除能力；`RawEvent::ImeDelete` / `UiEvent::DeleteSurroundingText` 携带经 revision、epoch、UTF-8 范围与字素边界校验的 `TextStoreDeleteRequest`，TSF 通过 `TextStoreReplaceRequest` 与 `RawEvent::ImeReplace` 执行受 revision/epoch 保护的替换。六个现有可编辑控件（`TextInput`、`TextArea`、`CommandPalette`、`Table` 编辑单元格、`RichTextEditor`、`NumberInput`）实现受控删除/替换事务并拒绝陈旧请求；`RichTextEditor` 限定当前连续可编辑段落组，`NumberInput` 拒绝行分隔符替换、按数值规则过滤并在无有效变化时整体拒绝；`TextBuffer::delete_range`/`replace_range` 与 `TextEdit::delete_absolute_range`/`replace_absolute_range` 是复用同一字素边界规则的编辑原语。Win32 TSF 通过受限 `ITextStoreACP` 适配读取有界快照并以 `ImeReplace` 写回，但这不是可任意读写的通用平台 TextStore，`ImeDelete` 可由 X11 IBus、Wayland 与 Web `beforeinput` 路径触发（Web 仅普通 hidden `<input>`/`<textarea>` 代理，校验 DOM 值/选区/窗口一致且 fail-closed；重复待发请求不再次入队且不拦截浏览器默认删除，随后 `input` 全量快照接管，该路径有单测但真实浏览器行为仍 **NOT VERIFIED**），其他自定义控件也需显式实现事件处理。 |
| `y901_ui::{AnnouncementPriority, Announcement, ANNOUNCEMENT_POLITE_ID, ANNOUNCEMENT_ASSERTIVE_ID}` 与 `UiTree::{announce, clear_announcements, announcements, latest_announcement, announcement_sequence}` | Level 3 | Stable（0.x 策略；`0.16.0` 新增） | 应用级 live announcement 队列：保留最近 32 条、单调序号、连续同优先级同文本去重；有公告时 `UiTree::snapshot()` 暴露稳定虚拟 `status`/`alert` live 节点，AccessKit 与 ARIA（文本内容 + `aria-live` + `aria-atomic`）可消费。不做平台播报调度；真实 Narrator / Orca / 浏览器读屏器朗读仍未验收（**NOT VERIFIED**）。 |
| `y901_ui::typography`（`FontFamily`、`FontWeight`、`FontStyle`、`FontStretch`、`FontFallback`、`FontLanguage`、`FontLanguageParseError`、`FontPolicy`、`TypographyStyle`、`TypographyMetrics`、`FontMetrics`、`FontGeneration`） | Level 3 | Stable（0.x 策略） | T1 冻结的 opt-in 数据契约；post-0.15.0 新增的 `FontLanguage`/`FontLanguageParseError`、`FontStretch` 与 `FontPolicy` 语言级 fallback 方法只处理受限 ASCII 标签、OpenType 宽度类别 `1..=9` 与 exact/parent 轴，不是完整 BCP-47/ICU；这些类型均为 additive 扩展，不要求下游补结构体字段或 match 分支。`FontStretch` 已贯通 `TypographyStyle`、`FontSelectionRequest`、`FontSelectionIdentity` 与 shaped 请求指纹（请求路径只从 `FontSelectionRequest` 读取 stretch）。Win32 / X11 / Wayland 生产 `FontPolicy` 已在各自固定全局 fallback 列表内配置语言级映射（`zh-hans`/`zh-hant`/`zh`/`ja`/`ko`/`ar`/`he`/`hi`/`th`），不自动推断用户 locale。核心 resolver、shaped cache identity、文本与复合公开控件（含 `RichText`/`StyledText` 的逐 span 轴覆盖）的 `.typography(TypographyStyle)` styled 度量/绘制路径和 Soft/GPU/Win32 逐调用语言 shaping 已接入 weight/style/stretch/language（弹出 `ComboList`/`Calendar`/`Menu`/`Tooltip` 继承所属控件样式；`Table` 也已接入表头、单元格与编辑态；`ListView` 也已接入 `from_strings` 行与行几何，自定义 painter 仍自行绘制）；其余未 opt-in 调用点的自动语言传播与真实平台字体/IME slot 运行验收尚未完成；不改变旧 `TextStyle` / `CellGridEngine` 的兼容路径。详见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md) 与 [design/p2.6-language-fallback.md](design/p2.6-language-fallback.md)。 |
| `y901_ui::text_layout::{TextAlign, TextLayoutOptions}`、`y901_ui::layout::FlexItem`、`y901_ui::Align`、`y901_ui::LayoutDirection`、`y901_ui::widget::Visibility` | Level 3 | Stable（0.x 策略） | `TextAlign::Justify`、`Align::Baseline`、`FlexItem::relative_offset`、`FlexItem::order`、`LayoutDirection` 与 `Visibility` 是 `0.16.0` 新增扩展；`TextAlign`/`Align` 新变体会要求下游补 match 分支，`FlexItem` 新字段会要求结构体字面量补字段或使用 `..FlexItem::NO_LIMITS`。`Widget::baseline_offset` 与 `Widget::visibility` 带默认实现，不要求现有自定义控件补方法。`Visibility::Hidden` 保留布局占位并从绘制/命中/焦点/事件/拖放/语义中排除整棵子树；需要不占位的控件必须从父容器移除。进入下一 minor 版本前必须在迁移说明中列出。 |
| `y901_runtime::task`（`TaskId`、`JoinError`、`JoinHandle`、`TaskSpawner`、`TaskRuntime`） | Level 3 | Stable（0.x 策略） | 平台无关异步任务运行时，也是 `y901::app` 的任务边界。自 `0.15.0` 起提供的公开接口；后续变更仍须遵循 0.x 迁移规则。 |
| `y901_runtime::session`（`WindowId`、`SessionHandle`、`SessionEvent`、`WindowRequest`、`SessionError` 等） | Level 3 | Stable（0.x 策略） | 运行期多窗口会话契约。后端不支持时通过 `SessionError::Unsupported` 等错误返回，不暴露平台句柄；Web 后端固定单 canvas，不提供桌面式多窗口会话。post-0.15.0 新增 `SessionHandle::set_window_state`、`SessionEvent::WindowStateFailed` 与 `WindowRequest::SetState`；状态切换是异步请求，后端不支持或未送达时以 `WindowStateFailed` 报告。 |
| `y901_runtime::{TryWindowFactory, PlatformRuntime::try_run_many / try_run_session / try_run_session_with_handle, run_session_with_handle_spawner_try}` 与 `y901_runtime::session::{TrySessionWindowFactory, SessionSpawner::spawn_session_window_try, run_with_spawner_try}` | Level 3 | Stable（0.x 策略）；可失败工厂链路为 additive 扩展 | 与既有 `WindowFactory`/`SessionWindowFactory` 并行维护：工厂返回 `Result` 时在建窗前失败，不产生半初始化窗口，错误文本保留窗口序号并进入会话 `Closed { error }`/最终返回值。`try_*` 方法提供默认串行或 unsupported 实现，Win32/X11/Wayland 覆写多窗口语义，Web 仍明确拒绝多窗口；`run_session_with_handle_spawner_try` 为 `#[doc(hidden)]` 的后端内部桥接，业务代码应使用 `PlatformRuntime::try_run_session_with_handle`。 |
| `y901_runtime::{SessionEndInfo, SessionEndGuard, LifecycleEvent}`、`RawEvent::Lifecycle` / `RawEvent::SessionEnd` 与 `Host::{on_lifecycle, on_session_end}` | Level 3 | Stable（0.x 策略）；生命周期回调为 additive 扩展 | `Activated`/`Deactivated`/`Suspended`/`Resumed` 与 `SessionEnd` 统一进入 runtime；`SessionEndGuard` 用 `catch_unwind` 隔离用户查询回调并保证关键会话结束不可被否决。各后端只承诺实际接线的事件：Win32 覆盖激活与会话结束，Web 覆盖可见性、焦点与媒体查询，X11 覆盖激活/失焦而 suspend/resume 尚无协议级来源，Wayland 仅提供对应钩子；`LifecycleEvent` 新增变体仍需 0.x 迁移说明。 |
| `y901_render::backend_font`（`FontContext`、`FontResourceId`、`ResolvedFaceId`、`FaceSlot`、`FontCatalog`、`FontLocator` 等）与 `y901_render::{resolve_font_face, resolve_font_path, register_platform_fallback_faces}`、`MyFontEngine::{new_with_face, push_fallback_face, push_fallback_collection, release_resources}` | Level 3 | **doc(hidden)** | T1 后端字体集成桥，使用 `#[doc(hidden)] pub`；没有在 `y901` 根单独命名 re-export，但可通过公开的 `y901::render::backend_font` 路径访问。模块文档明确不在 T1 承诺 SemVer 稳定；同时仍承担公开可达接口的兼容责任。后续已加入 TTF/TTC/CFF OTC face 验证、collection face index，将私有 DirectWrite/Linux/Wayland locator 接入 Win32/X11/Wayland 自研引擎生产构造路径，并在既有隐藏 `FaceSlot` 上为 locator 增加命名实例展开与轴投影方法（不新增公共 UI API）。`register_platform_fallback_faces` 只处理平台 fallback 候选的精确 `(path, face_index)` 注册；`MyFontEngine::release_resources` 供 runtime 终止时幂等释放字体缓存/图集，不构成热切换 API。完整跨平台 fallback、平台 locator 发现真实系统 CFF OTC、真实系统 variable font 运行验收与真实设备验收尚未完成，不应被外部项目当作完整生产字体系统。 |
| `y901_backend_web::font_registry`（`ExplicitFontRegistry`、`FontRegistrationId`、`FontRole`、`FontRegistrationSpec`、`FontRegistryError`） | Level 3 | Stable（0.x 策略；Web 专用） | Web 显式字体适配器，只接受调用方提供的字体 bytes 与可选 collection face index；不枚举系统字体，也不使用 CSS `FontFace` 匹配。跨浏览器真实运行验收为 **NOT VERIFIED**，变更仍需迁移说明。同 crate 的 `WasmWindow`/`WasmState`/`WasmDebugFrame`/`WasmDebugState`/`Present`/`release_resources`/`set_dispose_hook` 属于 T3 低层生命周期桥（`set_dispose_hook` 为 shell 集成用的公开隐藏钩子），只在 wasm32 目标构成运行时契约；真实浏览器释放顺序、上下文丢失与多实例隔离仍需浏览器验收。 |
| `y901_backend_wayland`（`WaylandRuntime`、`SUPPORT_STATUS`、`clipboard_get_text`、`clipboard_set_text`） | Level 3 | **Experimental**；剪贴板桥为 `#[doc(hidden)]` | 仅 Linux 编译的实验性后端。`clipboard_get_text` / `clipboard_set_text` 是供 `y901-shell` 使用的低层集成桥，不构成稳定应用 API，无焦点窗口时 fail closed；UTF-8 文本剪贴板已通过 crate 单测与 Weston 双窗口冒烟，图像/富文本/PRIMARY 与真实桌面互操作未验收。软渲染启动路径已通过私有 `WaylandFontLocator` / `WaylandFontSystem` 接入 `FontContext`、catalog 与 `SoftBackend::new_with_font_context`，不再绕过 styled 选面/语言策略。指针光标机会式使用 compositor `wp_cursor_shape_v1`（v1 六种枚举、per-pointer device 生命周期），协议缺失时回退客户端侧 `wl_pointer.set_cursor` 的 Xcursor 主题与六种内置形状；实现保持在 crate 私有模块，不增加公开 API。XKB keymap/keysym/Compose 同样为私有模块，German Weston 冒烟通过，但完整 IME、非 Latin 布局与真实桌面多布局切换未验收；主表面与每个原生弹层各自创建 `wp_fractional_scale_v1` 并跟踪所在输出整数 scale，弹层 scale 变化时原地重建软渲染目标/物理缓冲；`xdg_popup` v3+ 同尺寸移动原地 `reposition`，旧 compositor 重建回退；DnD 仅接收端 Copy-only 动作协商，无发送端公开 API；`a11y` feature 下主窗口与每个原生弹层各自拥有 crate-private AT-SPI 独立根与局部 `NodeIdMap`（主树 fail-open），均不增加公开 API；`wp_presentation` feedback 统计同样是 crate-private 诊断，不增加公开 API，也不实现自适应帧调度；支持 `wp_cursor_shape_v1` 的真实 compositor 路径、真实桌面 Xcursor 主题视觉、真实 fractional compositor、v3 reposition 真实 compositor、高 DPI 渲染与真实 GNOME/KDE/Orca 未验收。 |
| `y901_render::text` shaping/diagnostics 集成桥（`ShapingFace`、`ShapedLayoutReport`、`MissingGlyphDiagnostic`、`MissingGlyphReason`、`SourceRange`、`FragmentId`、`GlyphEvidenceId`、`OwnershipCompleteness`、`AssociationCompleteness`）与平台后端 `#[doc(hidden)]` 窗口/IME 钩子 | Level 3 | **doc(hidden)** | 仅用于 renderer/backend 与平台后端集成，不是应用或稳定扩展 API；仍可通过公开模块路径访问的 `pub` 项继续承担 0.x 兼容审查，不得用 `#[doc(hidden)]` 逃避迁移说明。`text/mapping` 本身保持 private；对外只通过 Experimental `TextLayoutReport` 投影诊断证据，不暴露私有 `FragmentId`/`GraphemeId` 身份。 |
| `y901_a11y`（`a11y` feature） | Level 3 | Stable（0.x 策略） | AccessKit 桥与 Web ARIA 映射层。Windows UIA、Linux AT-SPI、Web ARIA 适配器按目标平台启用；原生 AccessKit 已映射文本 selection/caret（合成 `TextRun` + `SetTextSelection`），Web 只读 ARIA 镜像不复制选区。真实读屏器验收未在当前版本重验。 |
| `y901::terminal` / `y901::extras`（`terminal` / `extras` feature） | Level 3 | Stable（0.x 策略） | 可选终端扩展，默认不编译、不引入 `portable-pty`；`extras` 是 `terminal` 的兼容别名。 |
| `devtools` / `desktop-debug` | Level 3 | Stable（0.x 策略；调试专用） | 默认关闭的开发者诊断能力；不应在发布构建启用。facade `y901` 只暴露 `devtools`，由它转发到 `y901-shell/devtools`；没有对外的直接 `desktop-debug` feature。 |
| `webgl`（Web 可选渲染）与 `web-editable-mirror`（Web 实验性可编辑镜像） | Level 3 | `webgl`：Stable（0.x，T3 平台）；`web-editable-mirror`：**Experimental** | 两者当前均由 `y901` facade 经 `y901-shell` 转发；桌面构建不启用 WebGL 后端效果。`web-editable-mirror` 隐含 `a11y`，只面向实验性 Web 验收，不进入 release 体积预算矩阵。详见 [FEATURES.md](FEATURES.md)。 |
| 平台后端低层入口（`y901_backend_win32::{D3dBackend, Win32Runtime, Window, runtime, window, ime, backend}`、`y901_backend_x11`、`y901_backend_wayland` 的公开运行时/窗口/事件桥） | Level 3 | Stable（0.x 策略）或 **Experimental**（Wayland）；`#[doc(hidden)]` 项仍受兼容审查 | 平台后端 crate 不是应用入口，公开面用于组合根、集成测试和平台验证；Win32/X11 维持 0.x 兼容责任，Wayland 明确 Experimental。内部 `backend`/`window`/`ime` 中仍有公开可达的事件与诊断桥，新增字段/枚举变体按 0.x 迁移规则处理；本表未逐方法复制的项目以 rustdoc 和各 crate `#![deny(missing_docs)]` 为清单来源，不能据此把内部实现误称为稳定应用 API。 |
| `crates/y901-render/src/text/mapping.rs` 及内部 font locator / fallback 实现 | Internal | Internal | **不是公开 API**。A1/A2/A3 mapping 是 shaped 布局构造内部使用的私有 mapping/ownership 校验基础设施，不是生产 fallback 入口，也没有自动选面/重选 face 的生产 fallback caller；mapping 本身不导出，不能声称已提供完整生产 fallback。Win32 `DirectWriteFontLocator`、Linux/X11 `LinuxFontLocator` 与 `WaylandFontLocator` 是私有模块，已接入各自自研引擎生产构造路径，但不构成公开 API。 |

### 5.1 公开模块与模块重导出覆盖清单

以下三张受标记表由 `scripts/check-api-stability.ps1` 对照源码与 Cargo 元数据做只读
守卫：公开模块表逐项核对每个 crate 的根 `pub mod`、嵌套公开模块、公开模块
re-export 与外部 crate re-export；feature 表核对每个非 `default` feature 的声明
crate 集合；`#[doc(hidden)]` 表按“公开模块源文件含隐藏属性”的保守口径核对，
防止新增隐藏接口逃离分类。模块公开不等于其中每个符号都是 Level 1：符号级状态
仍以 §5 总表和 rustdoc 为准。`—` 表示该 crate 只有根导出，没有 `pub mod`。

<!-- api-public-modules:start -->
| Crate | 公开模块与模块重导出 | 级别 | 状态与边界 |
|---|---|---|---|
| `y901` | `a11y`, `app`, `backend`, `core`, `extras`, `file_dialog`, `notification`, `prelude`, `render`, `runtime`, `shell`, `terminal`, `ui`, `widgets` | Level 1 / Level 2 / Level 3 | 0.x 门面；`app` 为 Experimental，`file_dialog`/`notification` 当前仅 Windows 且为 Experimental；`a11y`/`terminal`/`extras` 由 feature 门控，`backend` 按目标平台选择，其余为子 crate 或公开模块路线。 |
| `y901-a11y` | `accesskit`, `aria`, `platform`, `platform::unix_atspi`, `platform::windows_uia` | Level 3 | Stable（0.x）；`accesskit` 是外部 crate re-export，平台适配子模块分别由 `unix-atspi`/`windows-uia` feature 门控；真实读屏器互操作未签核。 |
| `y901-backend-wayland` | — | Level 3 | Experimental；无公开 `pub mod`，公开面集中在 crate 根导出，剪贴板集成桥与运行时边界见 §5 与 §5.3，真实 GNOME/KDE 验收为 **NOT VERIFIED**。 |
| `y901-backend-web` | `aria`, `bindings`, `font_engine`, `font_registry`, `frame`, `ime_binding`, `input`, `keys`, `present`, `web_clipboard`, `webgl` | Level 3 | Stable（0.x，T3）；wasm32 浏览器后端，`webgl`/`a11y`/`web-editable-mirror` feature 门控；根导出含隐藏生命周期钩子，真实跨浏览器/GPU/IME 未签核。 |
| `y901-backend-win32` | `backend`, `backend::d3d11`, `backend::font`, `font_engine`, `ime`, `runtime`, `soft`, `window` | Level 3 | Stable（0.x，仅 Windows 编译）；`font_engine` 与 `soft` 是 `y901-render` 模块 re-export；`a11y`/`shaping`/`desktop-debug` feature 门控，真实设备与输入法未签核。 |
| `y901-backend-x11` | `clipboard`, `conn`, `decode`, `encode`, `event_code`, `ime`, `ime::ibus`, `keys`, `opcode`, `randr`, `runtime`, `shm`, `window`, `xauth`, `xdnd`, `xdnd::atom_name` | Level 3 | Stable（0.x，仅 Linux 编译）；协议/窗口/IME 低层适配面，`a11y`/`shaping`/`desktop-debug` feature 门控，真实 X11 桌面、多显示器与 Orca 未签核。 |
| `y901-core` | `interval`, `text` | Level 3 | Stable（0.x）；纯数据区间与 Unicode 显示宽度原语，无默认 feature。 |
| `y901-extras` | `grid`, `palette`, `paste`, `selection`, `terminal`, `vt` | Level 3 | Stable（0.x）；仅通过 `terminal`/`extras` feature 编译，默认不引入 PTY 依赖。 |
| `y901-render` | `atlas`, `atlas_pressure`, `backend_font`, `composite`, `font`, `font_engine`, `font_fallback`, `gaussian`, `gpu`, `mip`, `render_state`, `sdf`, `soft`, `text`, `text::layout` | Level 3 | Stable（0.x）；`backend_font` 与 `text` 是集成桥（§5.3），`shaping` 为显式 feature；`text/mapping.rs` 保持 private。 |
| `y901-runtime` | `debug`, `diagnostic`, `gfx`, `inspector`, `profile`, `render_stats`, `runtime`, `runtime::profile`, `session`, `task`, `window` | Level 3 | Stable（0.x）；`profile` 是 `runtime::profile` 的根 re-export，`debug`/`inspector` 受 `desktop-debug` feature 门控；窗口与任务生命周期契约仍承担 0.x 兼容责任。 |
| `y901-shell` | `app_demo`, `clipboard`, `debug`, `demo`, `file_dialog`, `notification`, `secret`, `snapshot`, `wasm_entry`, `widget_clipboard` | Level 3 | Stable（0.x）；`file_dialog`/`notification` 为 Experimental，`wasm_entry` 仅 wasm32，`debug` 受 `desktop-debug` 门控；应用启动与系统集成桥边界明确。 |
| `y901-ui` | `animation`, `clipboard`, `cluster`, `color`, `command`, `event`, `fasthash`, `geometry`, `grid`, `image`, `invalidate`, `json`, `layout`, `proportional`, `query`, `shortcut`, `signal`, `state`, `text`, `text_bidi`, `text_edit`, `text_layout`, `text_store`, `theme`, `timer`, `tree`, `typography`, `widget`, `wrap` | Level 2 / Level 3 | Stable（0.x）；`widget` 是扩展契约（Level 2），其余为框架低层模块（Level 3）；`tree`/`widget`/`proportional`/`typography` 含隐藏集成钩子（§5.3）。 |
| `y901-widgets` | `accordion`, `alert`, `badge`, `button`, `chart`, `checkbox`, `code_editor`, `combo_box`, `command_palette`, `context_menu`, `date_picker`, `dock`, `empty_state`, `error_state`, `file_explorer`, `form`, `form_field`, `image`, `label`, `list`, `list_view`, `markdown_viewer`, `menu_bar`, `number_input`, `overlay`, `popover`, `prelude`, `progress`, `radio`, `rich_text`, `rich_text_editor`, `scroll`, `skeleton`, `slider`, `spinner`, `split`, `status_bar`, `style`, `switch`, `table`, `tabs`, `text_area`, `text_input`, `toast`, `tooltip`, `tree_view` | Level 1 | Stable（0.x）；45 个公开组件模块加 `prelude` 便捷导出；各组件的键盘/焦点、无障碍、Theme/DPI 与限制矩阵见 [COMPONENT_CATALOG.md](COMPONENT_CATALOG.md) §6。 |
<!-- api-public-modules:end -->

### 5.2 Feature 门控公开面覆盖清单

下表覆盖所有**非 `default`** 的显式 Cargo feature；每个 `y901*` crate 的默认 feature
集合仍为空，由 `scripts/check-feature-graph.ps1` 与 [FEATURES.md](FEATURES.md) 守卫。
`shaping`、`a11y`、`terminal`/`extras`、`devtools`/`desktop-debug`、平台专用
feature 与实验性 Web 镜像均在下表标明公开 API 影响和验收边界。

<!-- api-feature-surfaces:start -->
| Feature | 声明 crate | 公开 API 影响 | 状态与边界 |
|---|---|---|---|
| `a11y` | `y901`, `y901-backend-wayland`, `y901-backend-web`, `y901-backend-win32`, `y901-backend-x11`, `y901-shell` | 启用 facade `y901::a11y`、后端语义/ARIA/UIA/AT-SPI 桥与 `a11y` 相关 trait 实现 | 默认关闭；真实 Narrator/Orca/浏览器真人读屏器与跨平台 UIA/AT-SPI 实机互操作未签核。 |
| `desktop-debug` | `y901-backend-win32`, `y901-backend-x11`, `y901-runtime`, `y901-shell` | 启用原生 `DebugProbe`/`Inspector`、`y901_shell::debug` 与平台诊断钩子 | 默认关闭；facade 不直接暴露，只经 `devtools` 转发；调试构建不得进入发布产物。 |
| `devtools` | `y901`, `y901-shell` | 转发原生 `desktop-debug` 与 Web 调试导出，启用开发者诊断入口 | 默认关闭；Web 发布预算与安全边界见 [FEATURES.md](FEATURES.md)。 |
| `extras` | `y901` | 历史兼容别名，转发到 `terminal` 并公开 `y901::extras`/`y901::terminal` | 默认关闭；不引入额外语义，保留旧导入路径。 |
| `shaping` | `y901`, `y901-backend-wayland`, `y901-backend-web`, `y901-backend-win32`, `y901-backend-x11`, `y901-render`, `y901-shell`, `y901-widgets` | 启用 Rustybuzz 复杂脚本 shaping、styled/shaped 文本契约与后端集成路径 | 默认关闭；`y901-widgets/shaping` 仅测试语义，不是生产运行时转发入口；真实设备/GPU/平台字体验收仍未签核。 |
| `terminal` | `y901` | 启用可选 `y901::terminal`/`y901::extras` 与 `y901-extras` 终端控件、Grid/VT/PTY 面 | 默认关闭；启用后才拉入 PTY 依赖，不进入默认可执行体。 |
| `unix-atspi` | `y901-a11y` | 启用 Linux AT-SPI 适配器与固定 `nexaccess-unix 0.3.11` 端口 | 默认关闭；由 X11/Wayland 的 `a11y` 显式启用，真实桌面/Orca 未签核。 |
| `wayland` | `y901`, `y901-shell` | 启用实验性原生 Wayland 后端及其窗口、弹层、IME、剪贴板与 AT-SPI 集成面 | 默认关闭；仅 Linux 编译，默认路径仍是 X11/XWayland，真实 GNOME/KDE 与 fractional compositor 未签核。 |
| `web-editable-mirror` | `y901`, `y901-backend-web`, `y901-shell` | 启用实验性 Web 单控件 `contenteditable` 镜像并隐含 `a11y` | 默认关闭；不进入 Web 发布体积预算矩阵，真实跨浏览器/IME 行为未签核。 |
| `webgl` | `y901`, `y901-backend-web`, `y901-shell` | 启用 WebGL2 上屏路径与相关 Web 后端公开入口 | 默认关闭；桌面目标不编译该后端，真实硬件 GPU 像素与上下文恢复未签核。 |
| `windows-uia` | `y901-a11y` | 启用 Windows UIA 适配器与 `accesskit_windows`/`windows` 桥 | 默认关闭；由 Win32 后端 `a11y` 显式启用，真实 Narrator 与高 DPI 验收未签核。 |
<!-- api-feature-surfaces:end -->

### 5.3 `#[doc(hidden)]` 公开模块源文件覆盖清单

下表按公开模块源文件是否出现 `#[doc(hidden)]` 列出所有受影响模块或 crate 根。
守卫采用文件级保守口径：即使某个属性落在 `pub(crate)` 字段或 `#[cfg(test)]` 辅助项，
该模块仍须进入清单；公开可达的隐藏项继续承担 §3 所述 0.x 兼容审查责任，不能用
“未出现在 rustdoc”当作规避迁移说明的理由。内部集成桥可以比稳定应用 API 更频繁
调整，但必须在变更说明中列出影响范围。

<!-- api-doc-hidden-surfaces:start -->
| 公开模块或 crate 根 | 隐藏接口类别 | 兼容约束 |
|---|---|---|
| `y901_backend_wayland` | crate 级集成桥：全局剪贴板读写入口 | 仅供 shell 组合根与集成测试；0.x 可调整，变更须说明，真实桌面剪贴板互操作未签核。 |
| `y901_backend_web` | wasm 根生命周期：一次性 dispose 钩子与内部状态协作字段 | 仅供 shell 组合根；不构成应用扩展承诺，真实浏览器释放顺序未签核。 |
| `y901_backend_win32::backend` | 旧 D3D 后端兼容 resize 入口 | 原始低层集成桥；保留兼容外壳并承担 0.x 审查，真实 GPU 设备恢复未签核。 |
| `y901_backend_win32::window` | 消息/输入辅助函数与平台自动化观测访问器 | 仅供后端集成与 UIA/IME/弹层测试；变更须说明，平台真实交互未签核。 |
| `y901_backend_x11::window` | 事件/窗口状态集成钩子与平台自动化观测访问器 | 仅供 X11 后端集成与 Xvfb/AT-SPI 验证；变更须说明，真实桌面验收未签核。 |
| `y901_extras::terminal` | 终端测试驱动与布局观测辅助方法 | 仅供终端 crate 单测；仍可通过公开模块路径访问，须按 0.x 迁移规则处理。 |
| `y901_render` | 根级隐藏模块路由 `backend_font` | 公开可达的后端字体集成入口；文件级分类同时覆盖模块声明与其独立条目。 |
| `y901_render::backend_font` | 平台字体 locator、catalog、resolved face 与 fallback 集成桥 | 承担公开可达兼容审查；真实系统字体发现与完整 fallback 未签核。 |
| `y901_render::font` | styled/shaping 身份、cluster coverage 与行度量集成 trait/辅助函数 | renderer 与后端共享契约；隐藏不等于内部不可达，变更须记录 0.x 影响。 |
| `y901_render::font_engine` | 路径/face 解析与平台 fallback 注册辅助入口 | 集成用兼容入口；真实系统 TTC/OTC 与可变字体运行未签核。 |
| `y901_render::gpu` | GPU 后端集成与测试辅助入口 | 仅供共享 GPU 场景和平台后端；真实 D3D11/EGL/WebGL 像素与设备丢失未签核。 |
| `y901_render::soft` | SoftBackend 集成与测试辅助入口 | 参考渲染路径；隐藏入口仍承担 0.x 兼容责任，像素 oracle 与金样另行记录。 |
| `y901_render::text` | shaping/diagnostics 集成桥与 runs-aware 辅助函数 | 私有 mapping 不导出；只经文档化诊断 DTO 投影，完整生产 fallback 未完成。 |
| `y901_render::text::layout` | layout/shaping/映射协作辅助入口 | 仅供 renderer/后端组合；不构成应用 API，变更须列出兼容影响。 |
| `y901_runtime` | crate 级 session spawner 桥接函数 | 业务应使用公开 `PlatformRuntime` 入口；隐藏函数仅供 shell/后端组合根。 |
| `y901_runtime::session` | close token 与受控会话协作钩子 | 多窗口生命周期内部桥；真实平台窗口生命周期验收仍按平台边界单列。 |
| `y901_ui::invalidate` | 失效队列集成与测试辅助入口 | 仅供 `UiTree` 失效事务与诊断测试；变更须保持公开事务语义一致。 |
| `y901_ui::proportional` | styled/shaped 文本后端与缓存协作钩子 | 文本几何与 shaped 绘制共享契约；不得绕过 fail-closed 或公开 legacy 兼容边界。 |
| `y901_ui::text_bidi` | Bidi/shaping 协作辅助入口 | 仅供文本引擎与后端集成；真实跨平台混排验收仍按平台/文本边界单列。 |
| `y901_ui::tree` | state-only traversal、Popup 生命周期与诊断 trace 集成入口 | 公开可达兼容责任；调试不变量检查和状态迁移语义须保持版本文档化。 |
| `y901_ui::typography` | shaping identity、诊断与测试辅助入口 | T1 数据契约的集成子面；新增字段/方法须按 0.x additive 或迁移规则签核。 |
| `y901_ui::widget` | trait 默认集成方法、状态遍历与 Popup 生命周期钩子 | Level 2 扩展契约；新增方法必须保留默认实现，旧自定义控件无需改代码。 |
| `y901_widgets::image` | 图像控件集成与测试辅助入口 | 公开可达兼容责任；真实资源解码/缩放验收边界见 [RESOURCES.md](RESOURCES.md)。 |
| `y901_widgets::label` | 兼容的颜色解析辅助入口 | 公开可达兼容责任；不因隐藏文档而免除 0.x 迁移审查。 |
<!-- api-doc-hidden-surfaces:end -->

## 6. API 修改与发布前检查

任何触及公开面的改动，在提交前应至少确认：

1. **公开面清单是否同步**：运行 `scripts/check-api-stability.ps1 -SelfTest` 与正式
   扫描，确认 13 个 crate 的公开模块/重导出、11 个非 `default` feature 与
   `#[doc(hidden)]` 公开模块源文件均在三张清单中且没有漏项、重复或未知项。
2. **分级与状态是否仍准确**：新增公开项是否归入正确 Level；Experimental 是否在文档
   和模块文档中标明；是否存在遗漏的 facade 路径。
3. **`#[doc(hidden)]` 是否被滥用**：需要兼容责任的桥接接口是否仍在
   [TEXT_PIPELINE.md](TEXT_PIPELINE.md) 或相关模块文档中说明；真正内部实现是否
   保持私有。
4. **feature 图是否仍符合约定**：默认 feature 为空，转发链与
   [FEATURES.md](FEATURES.md) 一致，`scripts/check-feature-graph.ps1` 通过。
5. **MSRV 与依赖是否符合约束**：零 C/C++ 源码编译边界未被破坏，新增依赖有明确
   理由、许可证与 MSRV 依据。
6. **是否需要迁移说明**：破坏性变更只进入 minor 版本，并记录旧用法、新用法和
   行为差异；候选版本不应冒充已发布版本。
7. **平台与真实验收是否被夸大**：编译/单测通过不能写成真实设备、读屏器或浏览器
   验收通过；未执行项目明确标注 **NOT VERIFIED**。

### 6.1 `0.16.0` 相对 `v0.15.0` 的真实 API diff

`cargo-semver-checks 0.49.0` 在 `0.15.0 -> 0.16.0` 这类 0.x minor 升级上若按版本
自动推导发布类型，会把 0.16 当成允许任意破坏的 major change 并跳过全部检查。
因此 [scripts/check-semver-bump.ps1](../scripts/check-semver-bump.ps1) 固定以
`--release-type patch` 对 12 个已有 crate 运行严格兼容检查，再由脚本按项目
0.x 规则判断当前 minor 提升是否允许；新 crate `y901-backend-wayland` 没有
`v0.15.0` 基线，单独跳过并记录。

发布签核使用 `-StrictSignoff -AllowNewCrate <name> -ReportPath <path>`：新 crate
必须逐项显式批准，未批准或失效的批准项都会阻断，且会写出包含 baseline、
版本 bump、已检查/破坏/新增 crate 与失败原因的 JSON 清单，作为可归档证据；
不再把“基线中不存在”默默当作通过。

2026-12-26 在当前工作树的实际结果为 12 个既有 crate 全部执行 223 项检查：
`y901`、`y901-a11y`、`y901-backend-win32`、`y901-backend-x11`、`y901-core`、
`y901-extras`、`y901-render`、`y901-shell` 通过；以下 4 个 crate 检出破坏性差异，
均已由 `0.16.0` 的 0.x minor 策略允许并记录在
[MIGRATION_0.16.md](MIGRATION_0.16.md)：

- `y901-ui`：`FlexItem` 新字段、`Align::Baseline` 与判别值变化、`TextAlign::Justify`、
  `UiEvent::ComposeSnapshot`；
- `y901-runtime`：`RawEvent::ImePreedit` 导致的后续变体判别值变化，以及
  `WindowRequest::SetState` / `WindowControlAction::SetState` /
  `WindowEvent::DisplayChanged` / `SessionEvent::WindowStateFailed`；
- `y901-backend-web`：`WasmWindow` 新字段与 `FontRegistryError` 新变体；
- `y901-widgets`：工具把 `TextInput`/`SearchField` 的 struct→type alias 以及
  `Clipboard`/`MemoryClipboard`/`NullClipboard` 的定义迁出报告为旧路径缺失；
  既有导入路径与 trait 身份兼容边界见迁移说明 §3.1.1。

该审计只证明相对 `v0.15.0` 的公共 API 变化已被识别；0.16 发布的真实设备、
Windows/Linux 平台运行与发布后验证仍按 [PLATFORMS.md](PLATFORMS.md) 和
[RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md) 单独记录。

## 7. 当前已知限制（与 API 承诺直接相关）

以下限制适用于当前 `0.16.0` 发布版，不能用 API 状态或编译成功来掩盖：

- `crates/y901-render/src/text/mapping.rs` 仍是 shaped 布局构造内部使用的私有
  mapping/ownership 校验基础设施；mapping 没有公开 API，也不是生产 fallback
  入口，完整生产 fallback 尚未完成。
- 原生 AccessKit 已映射文本 selection/caret（`TextSelectionSemantics`、
  `UiEvent::SetTextSelection`、`TextRun`/`SetTextSelection`）；Web 只读 ARIA
  镜像不复制选区。`system_theme()` 是快照；实时跟随需要显式
  `Options::theme_mode(ThemeMode::System)`，只覆盖内置主题。
- Win32 原生通知已实现（WinRT Toast；自动化测试覆盖对象创建与 XML 生成，真实
  显示需注册 AUMID 且仍为 **NOT VERIFIED**）；Win32 文件对话框已实现并有 COM
  配置自动化测试，但真实对话框交互仍为 **NOT VERIFIED**。字体 locator 已接入
  Win32/X11/Wayland 自研引擎生产构造路径，Win32/X11 系统字体热刷新与 X11
  运行期 `set_font` 路径已实现，但 X11/Wayland 真机运行、完整 deterministic
  fallback 与真实设备验收尚未完成（**NOT VERIFIED**）。
- Linux/X11 的 EGL/GLES 瞬态初始化、surface resize 或提交失败由 CPU 路径保底，
  并按 250ms / 500ms / 1000ms 有界退避最多重试 3 次，第 4 次连续失败后固定 CPU；
  `Y901_FORCE_SOFT`、WSL D3D12 安全守卫与非 ES3 上下文直接禁用。该恢复是窗口内部
  行为，不构成公开 API 或真实驱动恢复承诺（**NOT VERIFIED**）。
- TTC 的 face 1 与 CFF OTC 的 face 0/1 已验证；平台 locator 发现真实系统
  CFF OTC 仍未验收（**NOT VERIFIED**）。
- macOS 未实现；原生 Wayland 是 Linux 专用、默认关闭的实验性后端，默认 Linux
  路径仍是 X11/XWayland，剪贴板仅支持 UTF-8 文本；私有 XKB keymap/dead-key
  Compose 已接入，但完整 IME、非 Latin 布局与真实桌面多布局切换等平台服务仍有
  明确缺口；指针光标已接入机会式 `wp_cursor_shape_v1`，协议缺失时回退客户端
  Xcursor 主题与六种内置形状；主表面与每个原生弹层各自使用
  `wp_fractional_scale_v1` 并跟踪所在输出 scale，弹层 scale 变化时原地重建
  物理缓冲，但支持该协议的真实 compositor 路径、真实桌面主题视觉、真实
  fractional compositor 与高 DPI 渲染未验收；`wp_presentation`
  反馈仅用于 crate-private 统计/诊断，未接入自适应帧调度。详细平台边界见
  [PLATFORMS.md](PLATFORMS.md) 与
  [design/wayland-backend.md](design/wayland-backend.md)。

相关文档：

- [STATUS.md](STATUS.md)：当前版本与实现边界
- [FEATURES.md](FEATURES.md)：feature 矩阵与转发链
- [PLATFORMS.md](PLATFORMS.md)：平台支持层级与验收状态
- [TROUBLESHOOTING.md](TROUBLESHOOTING.md)：常见错误与诊断
- [MIGRATION_0.16.md](MIGRATION_0.16.md)：当前版本迁移入口
- [MIGRATION_0.14.md](MIGRATION_0.14.md)：更早版本迁移入口
