# Y901 0.15 → 0.16 迁移说明

> 版本基线 / Version baseline: `0.16.0`

> **状态：`v0.16.0` 发布。** 本文记录 `0.15.0` → `0.16.0` 的公开 API 与行为变化；
> 发布状态与发布后验证以 [STATUS.md](STATUS.md) 和
> [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md) 为准。

## 1. 兼容性摘要

- **版本与 crate 数**：workspace 从 `0.15.0` 的 12 个已发布 crate 扩展为
  13 个 crate（新增实验性 `y901-backend-wayland`）。下游如使用大小写敏感的
  crate 清单、发布脚本或文档数量，请更新为 13/13。
- **MSRV**：保持 Rust `1.92`，edition `2021`。
- **默认 feature**：全部 crate 继续保持空默认 feature。Wayland 需显式开启
  `y901/wayland`，Linux 默认后端仍是 X11/XWayland。
- **SemVer**：`0.x` 规则下允许在 minor 版本包含带迁移说明的源兼容变化。
- **Crate 边界**：`y901-render::text::mapping` 仍是 private module；不要将其
  视为公开 fallback API。

## 2. 升级步骤

1. 将 `y901` 与直接使用的 `y901-*` crate 同步提升到同一版本，并保持所有内部
   path 依赖的 `version` 约束一致。
2. 搜索对 `Align`、`TextAlign`、`FlexItem` 的穷尽 `match` 或结构体字面量：
   - `Align` 新增 `Baseline`；
   - `TextAlign` 新增 `Justify`；
   - `FlexItem` 新增 `order` 与 `relative_offset` 字段。
   同时检查是否显式构造或匹配 `y901_ui::Composition`；这是 post-0.15.0 新增的
   公开 preedit 值类型，旧代码若只接受字符串，需要改用 `.text()` 或
   `Composition::set/update/clear`。`UiEvent` 新增 `ComposeSnapshot(Composition)`，
   `y901_runtime::RawEvent` 新增 `ImePreedit { preedit, epoch }`；两者不是
   `#[non_exhaustive]`，下游穷尽 `match` 需要补分支或 `_`。旧的
   `UiEvent::Compose(String)` / `RawEvent::Ime` 保持兼容。
   `RawEvent::ImePreedit` 插入在 `Resize` 之前，未声明 `#[repr(...)]` 的
   `RawEvent` 后续变体判别值随之偏移；下游不得依赖 `RawEvent` /
   `UiEvent` 的数值判别值或做无类型边界的 `as` 转换。
3. 如需 RTL Flex、baseline 对齐或隐藏占位，显式使用 `LayoutDirection::Rtl`、
   `Align::Baseline`、`Widget::visibility()` / `Visibility::Hidden`，并确认父容器
   的布局方向与焦点/事件策略。
4. 如有自定义 `Host::event` 实现：`Host::event` 的 `Handled` 不再阻止
   `UiTree::dispatch`；Host 与控件树结果会合并。依赖“Host 吃掉事件后控件不再
   收到”的代码应改由控件或事件路由策略处理。
5. 如有自定义安排阶段对 `LayoutCache::size_for_arrange` 的调用：缓存命中现在
   还比较 `Constraints`。这是更保守的缓存失效，不会改变公开签名，但可能增加
   约束变化时的一次重新测量。
6. 针对 Wayland：启用 `wayland` feature；如需要实验性主窗口 AT-SPI，同时启用
   `a11y`（`wayland,a11y`）。单独启用 `a11y` 不会启用 Wayland 后端；该适配器
   仅覆盖主 surface 且未经真实 GNOME/KDE/Orca 验收。
7. 重新运行 `cargo fmt --all -- --check`、workspace check/clippy/test，并在
   Windows、Linux/X11、Linux/Wayland（取决于目标）、wasm32 上检查 feature 组合。

## 3. 公开 API 与行为变化

### 3.1 布局与控件

- `y901_ui::Align` 新增 `Baseline`；水平 Flex 用首个基线对齐，没有基线的控件
  退化为底边对齐。下游穷尽 `match` 需补分支或 `_`。
- `y901_ui::text_layout::TextAlign` 新增 `Justify`；软换行行按词或 CJK 字素间隙
  分配剩余空间，段落末行仍按起点对齐。
- `FlexItem` 新增：
  - `order: i32`：稳定排序视觉流顺序，不改变树身份或绝对定位项；
  - `relative_offset: (f32, f32)`：只平移最终矩形，不改变测量/兄弟流。
  结构体字面量需补字段，建议使用 `..FlexItem::NO_LIMITS` 或
  `..FlexItem::default()`。
- 新增 `LayoutDirection::{Ltr, Rtl}` 与 `Flex::direction()` 语义：镜像水平主轴和
  垂直 Flex 的交叉轴 `Start`/`End`，不改树序、绘制遍历和焦点遍历。
- 新增 `Visibility::{Visible, Hidden}` 与带默认实现的 `Widget::visibility()`。
  `Hidden` 保留布局占位，但从绘制、命中、焦点、事件、拖放、捕获有效性、语义树
  与 Tick 排除整棵子树；要释放占位必须移除节点。默认实现为 `Visible`，旧控件
  无需补方法。
- `ScrollView` 可显式开启水平滚动；默认仍是竖向以保持文本折行行为。
- `TextArea` 的字面制表符改为按 shaped 分段消费，而非让整行退回 legacy cell
  路径；制表位、caret、命中、选区、折行和绘制共享同一几何。
- 新增显式本地化配置：`ComboBox::placeholder` 覆盖未选中占位文案，
  `NumberInput::decimal_separator`（仅接受 `'.'` 或 `','`）统一显示、编辑与
  解析，`DatePicker::text(DatePickerText)` 覆盖月份标题模板、星期与导航标签；
  `DatePickerText` 从 `y901-widgets` 根与 `y901::prelude` 导出。默认中文文案与
  ASCII `.` 行为保持不变；不包含自动 locale 检测或翻译运行时。

### 3.1.1 单行输入与 Clipboard 类型

- `y901-widgets::TextInput` 与 `y901-widgets::SearchField` 现在是共享实现
  `TextInputBase<const SEARCH: bool>` 的类型别名。公开构造器、链式方法、
  `Widget` 实现与旧导入路径保持可用；区别只在无障碍角色
  （`Role::TEXT_INPUT` 与 `Role::SEARCH_INPUT`）。下游不能把这两个名字当作
  可自行写字段字面量的独立 struct，也不应依赖它们的 `TypeId` 或类型名称。
- `Clipboard`、`MemoryClipboard`、`NullClipboard` 的规范定义迁到
  `y901_ui::clipboard`，并由 `y901_ui` 根、`y901-widgets::text_input` 与
  `y901-widgets` 根重导出。`y901-widgets::clipboard` 模块是私有的，因此
  `y901-widgets::clipboard::Clipboard` 不是受支持的公开导入路径；应使用
  `y901-widgets::Clipboard`、`y901-widgets::text_input::Clipboard` 或
  `y901_ui::Clipboard`。旧公开导入路径与自定义 `Clipboard` 实现保持源兼容；
  跨 `y901_ui` / `y901-widgets` 共享自定义剪贴板时，应使用同一 trait 身份
  （即上述重导出的 `Clipboard`）。

### 3.2 文本、字体与诊断

- 新增公开 `y901_ui::Composition`（并从 `y901_ui` 根导出），用于承载 IME
  preedit 以及可选的 UAX #29 吸附 UTF-8 选区/光标偏移。`TextInput`/`TextArea`
  已迁移到该类型并随控件状态快照保留偏移。新增
  `RawEvent::ImePreedit` → `UiEvent::ComposeSnapshot` 结构化预编辑路径；
  Win32 IMM `GCS_CURSORPOS`、X11 IBus `cursor_pos` 与 Web `compositionupdate`
  （DOM 组合数据无歧义时）已填充 UTF-8 光标/选区偏移，空快照清除预编辑与
  候选窗请求。新增根导出 `CompositionAttribute`、`CompositionAttributeRange`
  与 `CompositionClauseRange`，以及 `Composition::set_with_metadata` /
  `attributes()` / `clauses()`：Win32 IMM 与 X11 IBus 填充 UTF-8 属性/子句
  区间，TextInput/TextArea 随状态快照保留元数据并在单行归一化时重映射偏移。
  旧 `RawEvent::Ime` / `UiEvent::Compose` 保持文本兼容；Web 在歧义或非法选区
  下退回文本-only。按属性分段绘制、X11 IBus 与实验性 Wayland 的有界只读
  surrounding-text（`Widget::ime_text_store_snapshot`）已实现；Win32 TSF
  文本服务/平台 TextStore 与真实平台 IME 验收仍未完成。
- Win32 与 Linux/X11 增加系统字体热刷新；X11 增加运行期 `set_font` 和
  `Host::take_font_request` 消费。X11 真机/真实桌面运行仍为 **NOT VERIFIED**。
- 显式字体字节的 `VariationKey` 现在在 metrics、advance、shaping 与
  rasterization 间一致传递；未知轴、越界值或不支持的坐标表 fail closed。
  Web `ExplicitFontRegistry` 同步支持 variation 注册/替换；Win32/X11
  平台 locator 会把已验证的 `fvar` 命名实例自动展开进 catalog。该扩展不
  改变现有公开 UI API，真实系统 variable font 运行验收仍为 **NOT VERIFIED**。
- 真实 Typography 后端对结构失败的 shaping 继续 fail closed，不再静默退回
  legacy cell / shaped_line 路径；测试替身、legacy DirectWrite 和第三方兼容
  后端保留原来的回退行为。
- `TextBuffer`/`TextArea`/`TextInput`/`TextLabel` 继续共享比例排版与 shaped
  行盒；`TextLabel` 的折行、对齐、缩进和段落间距使用同一 `LaidOutText`。
- 公开文本/复合控件新增 opt-in `.typography(TypographyStyle)` builder，包括
  `RichText`/`StyledText`（逐 span 显式字号/加粗/斜体覆盖基础轴，语言与
  fallback 继承基础样式）。未调用 builder 时 legacy 度量、绘制与几何保持不变；
  弹出 `ComboList`/`Calendar`/`Menu`/`Tooltip` 继承所属控件样式。`Table` 已通过
  `.typography(...)` 接入该模型（表头、单元格、编辑缓冲、预编辑与验证错误文字
  均走 styled 路径，行高与表头随 styled 行高增长）；`ListView` 同样支持
  `.typography(...)`：`from_strings` 走 styled 路径并让行高随 styled 行高增长，
  自定义 painter 仍自行绘制行内容（行几何同样按 styled 行高增长）。
- Typography 数据面新增 `FontLanguage`、`FontLanguageParseError`，以及
  `FontPolicy::{with_language_fallback, language_fallbacks, language_fallback,
  set_language_fallback, remove_language_fallback, language_fallback_chain}`
  与 `TypographyStyle::{with_language, without_language, language}`。它们只增加
  受限 ASCII 语言标签与 exact/parent 级 fallback，不做完整 BCP-47/ICU；所有类型
  字段保持私有，旧结构体/函数签名无需修改。`FontLanguageParseError` 是公开
  错误枚举，若外部分支穷尽匹配其五个变体，今后增加变体仍按 0.x 迁移规则处理。
- 新增公开文本编辑会话 `y901_ui::{TextEdit, DocumentSelection, EditOutcome}`
  （并从 `y901_ui` 根导出）：借用 `TextBuffer` 与 `Composition` 统一编排选区、
  替换、删除、撤销/重做、剪贴板与 preedit 提交，不拥有第二份正文。同步补齐
  只读 IME 契约 `TextStoreRevision` / `TextStoreCapabilities` /
  `TextStoreSnapshot`：UTF-8 字节与 UAX #29 字素边界、活动组合态或越界窗口
  fail closed；不提供写回 TextStore 的权限或平台协议实现。
- 新增应用级 live announcement 队列
  `AnnouncementPriority` / `Announcement` / `ANNOUNCEMENT_POLITE_ID` /
  `ANNOUNCEMENT_ASSERTIVE_ID` 及 `UiTree::{announce, clear_announcements,
  announcements, latest_announcement, announcement_sequence}`；AccessKit 与 Web
  ARIA 可消费语义树中的 live 节点，但不承诺平台播报调度或读屏器实际朗读。
- 私有 `text/mapping` 增加 provenance、ownership、association 与
  rejected-glyph 测试；这些类型不对外导出，不构成可依赖的公共 API。

### 3.2.1 渲染器与图层隔离

- `RenderCtx` 新增带默认实现的 `push_layer(bounds, opacity) -> bool` 与
  `pop_layer()`：`push_layer` 返回 `true` 时后端提供离屏图层隔离与组透明度；
  返回 `false` 时调用方仍必须配对 `pop_layer` 并跳过该层内容绘制。默认实现返回
  `false` / 空操作，旧自定义后端与测试 mock 无需修改即可编译。`SoftBackend`
  是参考实现；`GpuCanvas` 以及 WebGL2、EGL-GLES3、D3D11 后端实现同一图层契约
  （视口等大目标按 depth 复用、最大 8 层、预乘合成、组透明度只乘一次；无效
  bounds、空裁剪交集或过深嵌套 fail closed）。生产控件仍未调用 `push_layer`，
  GPU 侧真实像素验收仍为 **NOT VERIFIED**；遮罩仍未实现。`fill_shadow` 与
  `fill_inner_shadow` 是线性衰减的圆角外/内阴影，不是高斯模糊；内阴影裁剪到原
  圆角形状内部，并保持 1px 抗锯边。
- `RenderCtx` 另新增带默认实现的 `fill_radial_gradient(rect, from, to, center,
  radius)` 与 `fill_conical_gradient(rect, from, to, center, start_angle)`：径向
  使用逻辑圆心与半径，圆形 `t` 按像素中心距离钳制到 `[0, 1]`；锥形角度以弧度
  计，`0` 为 `+x`、正方向为屏幕坐标 `+y`（视觉顺时针），圆心为 `t == 0`，旋转
  一周回到 `from`。两者随正均匀缩放变换缩放几何，裁剪只限制可见区域而不重新
  基准化相位；非有限输入、空矩形及非法半径不产生绘制。默认实现以最多
  `32 × 32` 个矩形单元格采样兜底，旧自定义后端无需修改即可编译；`SoftBackend`、
  `GpuCanvas`、WebGL/GLES 与 D3D11 提供精确实现。真实 GPU 视觉验收仍为
  **NOT VERIFIED**。

### 3.2.2 结构化布局报告（Experimental）

- 新增公开 Experimental DTO：`TextGraphemeSpan`、`TextClusterOwnership`、
  `TextGlyphOwnership`、`TextFragmentOwnership`、`TextGlyphAssociation`、
  `TextSourceCompleteness`、`TextOwnershipCompleteness`、
  `TextOwnershipAvailability`、`TextAssociationCompleteness`、
  `TextLayoutCompleteness`、`TextMissingGlyphReason`、
  `TextMissingGlyphDiagnostic`、`TextLayoutReport` 与
  `TextLayoutReportLookup`，以及 `TextMetrics::{shaped_layout_report,
  shaped_layout_report_directional}` 两个默认返回 `Unavailable` 的查询方法。
- 这些报告是 layout-local 只读快照：ordinal、byte range 与 fragment 顺序只在
  所属布局内有效，不应跨布局/字体 generation 缓存，也不暴露私有
  `FragmentId`/`GraphemeId`。`y901-render::text` 的 `ShapedLayoutReport`、
  `MissingGlyphDiagnostic`、`FragmentId` 等仍是 renderer/backend 之间的
  `#[doc(hidden)]` 集成桥，不是稳定应用 API；`text/mapping` 继续保持 private。

### 3.3 运行时与事件

- `frame_step` 现在对每个翻译后的 `UiEvent` 都先调用 `Host::event`，再调用
  `UiTree::dispatch`，并合并两者结果决定重排。`Handled` 只表示“已处理”，
  不再短接控件树；Host 或控件任一返回 `Relayout` 都会触发本帧布局。
- `LayoutCache::size_for_arrange` 现在要求 `Constraints` 也匹配后才会复用；
  Flex 在 `measured.len() != children.len()` 的 fallback 路径会按当前可用空间
  重新测量，避免同长度/同身份控件复用旧约束尺寸。
- `WindowBackend::set_window_state` 是带默认实现的新方法，默认返回 unsupported
  错误；自定义后端必须实现才能真正支持运行期最小化/最大化/恢复。Win32 与
  X11 已实现，运行时验收仍以各自平台章节为准。
- `WindowEvent` 新增 `DisplayChanged`（显示器拓扑/分辨率变化通知，不携带快照）；
  下游穷尽 `match` 需补分支或 `_`。Win32 由 `WM_DISPLAYCHANGE` 产生，X11/Web
  当前不产生该事件。
- `y901_runtime::session` 新增 `SessionHandle::set_window_state`、
  `SessionEvent::WindowStateFailed`、`WindowRequest::SetState` 与
  `WindowControlAction::SetState(state)`；`Ok(())` 只表示请求已入队，平台失败、
  后端不支持或窗口线程已退出通过 `WindowStateFailed` 异步报告。
- `Options::{theme_mode, theme_mode_ref, resolved_theme}` 提供 opt-in 系统主题
  实时跟随与启动解析；只覆盖内置 Dark/Light/HighContrast，不跟随外部自定义
  主题，也不改变默认 `theme_mode = None`（由后端使用内建默认主题，当前为深色）
  的路径。`Host::on_system_theme_changed` 与
  `WindowBackend::take_system_theme_update` 均有默认实现。
- 新增 Experimental 平台系统入口 `y901::file_dialog`（`FileDialog`、`FileDialogKind`、
  `FileFilter`、`FileDialogError`）与 `y901::notification`（`Notification`、
  `NotificationError`）。当前仅 Windows 实现，其他平台返回 unsupported；
  真实系统对话框交互与未注册 AppUserModelID 的通知显示仍为 **NOT VERIFIED**。
- `y901::app` 仍为 **Experimental**；事件修复不改变这一稳定级别。

### 3.3.1 控件视觉规范化

- `CommandPalette`、`DatePicker`、`NumberInput` 开始消费 `ThemeTokens` 的圆角、
  边框、间距/控件度量、禁用透明度与焦点环。默认几何因此发生规范化变化：
  `DatePicker` 字段内边距由 10 变为 12、图标预留由 34 变为 32、圆角由 5 变为 4；
  `NumberInput` 圆角由 0 变为 4；三者键盘聚焦时会绘制统一焦点环。自定义主题
  可通过 `Theme::with_tokens` 覆盖这些值。

### 3.4 Feature 与平台

| Feature / 平台 | 0.15 | 0.16 |
|---|---|---|
| `y901/wayland` | 无 | 转至 `y901-shell/wayland` → `y901-backend-wayland`；仅 Linux |
| `y901-backend-wayland` | 不在 workspace | 新增实验性 crate；默认空 feature |
| `y901-backend-wayland/a11y` | 无 | 新增实验性 `a11y = ["y901-a11y/unix-atspi"]`；主 surface AT-SPI，真实 desktop/Orca 未验收 |
| `y901/shaping` | 转发 render/shell/Win32/X11/Web | 增加弱转发 `y901-backend-wayland?/shaping` |
| `y901/a11y` | Win32/X11/Web | 经 shell 增加弱转发 `y901-backend-wayland?/a11y`；未启用 `wayland` 时不引入 |
| 默认 feature | 全空 | 保持全空 |

Wayland 能力边界（建窗、`wl_shm`、基础 seat、基础原生 `xdg_popup`、私有
XKB/dead-key Compose、UTF-8 剪贴板、机会式 `wp_cursor_shape_v1` 与客户端光标
回退、`wp_presentation` 诊断与可选实验性主 surface AT-SPI）见
[design/wayland-backend.md](design/wayland-backend.md)。真实
GNOME/KDE/Orca AT-SPI 验收、`xdg_popup.grab` 与真实桌面多弹层交互、GPU/dmabuf、
触摸、自适应帧调度与完整 IME 均未实现或未验收。

Web 后端同时有两类需要迁移的公开类型变化：

- `y901_backend_web::WasmWindow` 新增 `theme_mode` 与 `theme_change_pending`
  字段；直接写结构体字面量的下游需要补齐字段（通常经运行时构造路径获得）。
- `y901_backend_web::FontRegistryError` 新增 `UnknownVariationAxis` 与
  `VariationOutOfRange`，用于显式字体 variation 的未知轴/越界 fail-closed；
  穷尽 `match` 需补分支或 `_`。

### 3.5 相对 `v0.15.0` 的真实 API diff 结论

在 `0.15.0 -> 0.16.0` 的 0.x minor 升级上，`cargo-semver-checks 0.49.0` 若按
版本号自动推导会跳过全部检查；本项目脚本固定使用 `--release-type patch` 执行
严格检查（12 个既有 crate 各 223 项，`y901-backend-wayland` 为新 crate 无基线）。
实际检出的破坏性差异及对应迁移位置如下，全部由 0.16 minor 允许：

| Crate | 检出的公共 API 差异 | 迁移位置 |
|---|---|---|
| `y901-ui` | `FlexItem` 新增字段；`Align::Baseline` 与判别值变化；`TextAlign::Justify`；`UiEvent::ComposeSnapshot` | §3.1、§3.2、升级步骤 2 |
| `y901-runtime` | `RawEvent::ImePreedit` 导致后续判别值变化；`WindowRequest::SetState` / `WindowControlAction::SetState`；`WindowEvent::DisplayChanged`；`SessionEvent::WindowStateFailed` | §3.3、升级步骤 2 |
| `y901-backend-web` | `WasmWindow` 新字段；`FontRegistryError` 新变体 | §3.4 |
| `y901-widgets` | `TextInput`/`SearchField` 从独立 struct 变为共享类型别名；`Clipboard`/`MemoryClipboard`/`NullClipboard` 规范定义迁出并重导出 | §3.1.1 |

其余 8 个既有 crate 未检出破坏性差异。SemVer 工具输出只覆盖兼容性 lints，
不等同于平台运行或真实设备验收。详细分级与审计口径见
[API_STABILITY.md](API_STABILITY.md) §6.1。

## 4. 已知限制

- `y901::app` 仍会在 dirty 更新时重建整棵根树；最小 keyed 子项协调、部分瞬态
  状态保持与稳定 1.0 承诺尚未完成。
- 完整跨平台 fallback、语言感知 fallback stage、真实系统 CFF OTC 发现与真实
  设备/读屏器/IME 验收仍未完成或 **NOT VERIFIED**；系统字体热刷新和 X11
  `set_font` 已实现，但 X11 真机运行时验收仍未完成。
- macOS 原生后端不存在；原生 Wayland 仅为 Experimental。
- GPU/D3D11 的 group opacity / layer isolation 已接入共享场景与后端执行层，但
  尚无生产 `UiTree` 调用者，真实 GPU 像素验收仍为 **NOT VERIFIED**；遮罩、
  旋转/剪切/非均匀变换、混合模式与高斯/扩散阴影仍未接入统一后端契约。

## 5. 相关文档

- [CHANGELOG.md](../CHANGELOG.md)
- [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md)
- [API_STABILITY.md](API_STABILITY.md)
- [FEATURES.md](FEATURES.md)
- [PLATFORMS.md](PLATFORMS.md)
- [FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)
- [LAYOUT.md](LAYOUT.md)
- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
