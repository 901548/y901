# 组件目录与质量线

> 版本基线 / Version baseline: `0.16.0`

> 本文对应当前工作树：`0.16.0` 已发布基线加尚未提交的 v0.17–v0.19 累计实现。
> 源码与 `crates/y901-widgets/src/lib.rs` 是最终事实来源；版本号和 crates.io
> 发布状态仍以 [STATUS.md](STATUS.md) 为准。
> 下表中的“示例”列只指向当前官方示例 `hello` / `component_gallery` /
> `developer_tools` / `a11y_smoke`（辅助功能冒烟程序，不是产品 Demo）或
> `rustdoc` / 单测；`v0.14.0` 归档入口只作为历史说明，不能当作当前可编译示例。

## 1. 快速入口

```bash
# 最小单入口示例
cargo run --locked -p y901 --example hello

# 当前控件矩阵（基础控件/表单/列表/表格/树/编辑器/图表/文件树/Dock）
cargo run --locked -p y901 --example component_gallery

# 原生 DebugProbe + F12 Inspector + Theme 切换
cargo run --locked -p y901 --example developer_tools --features devtools

# 独立应用模板
cargo run --manifest-path templates/y901-app/Cargo.toml
```

组件的统一质量线：

- 只依赖 `y901-core` / `y901-ui` 的公开 API；
- 鼠标、键盘、无障碍动作走同一条状态变化路径；
- 有明确的状态机和 `Command` / 事件出口；
- 支持禁用、只读（适用时）、主题、缩放和窄宽度布局；
- 指针交互遵循 `MouseDown` → 捕获 → 同目标 `MouseUp` 生命周期，`MouseLeave`
  与 `pointer_capture_lost` 取消未完成按压；键盘/程序化聚焦的焦点环只走
  `:focus-visible`，禁用态 `focusable()` 返回 `false` 且不暴露可执行语义动作；
- 带运行时 `set_*` 状态更新入口的控件实现 `Widget::as_any_mut`，可通过
  `UiTree::with_node_mut` 触达；禁用态契约矩阵由 `contract_conformance_tests`
  统一覆盖，包括禁用后不可聚焦、不暴露可执行语义动作，以及禁用已打开浮层的
  `ContextMenu` 在下一 `Tick` 请求关闭并退订；
- 自绘表面、命中矩形与虚拟无障碍节点都被裁剪到控件实际可见范围；
- `0.16.0` 已发布基线与当前工作树累计实现的质量基线包含 crate 内联单测、
  集成/golden/鲁棒性测试和历史可运行示例；
- Web ARIA 与桌面 AccessKit 语义有单元测试和编译门禁；真实屏幕阅读器验收本轮
  未重跑，属于 **NOT VERIFIED**。

## 2. 输入与表单

| 模块 | 公开类型 | 示例 | 说明 |
|---|---|---|---|
| `button` | `Button` | `hello` / `component_gallery` / `developer_tools` / `a11y_smoke` | 点击只发 `Command`，不藏业务逻辑 |
| `text_input` | `TextInput` / `SearchField` / `Clipboard` / `MemoryClipboard` / `NullClipboard` | `component_gallery` / `a11y_smoke` | 单行输入、IME、选区、剪贴板抽象；preedit 按属性分段绘制背景/前景/语义下划线并处理 RTL 与密码重映射；`SearchField` 是同一编辑契约的搜索语义别名 |
| `text_area` | `TextArea` | `developer_tools` | 多行输入、软折行、IME 与选区；preedit 与 TextInput 共用按属性分段绘制 |
| `code_editor` | `CodeEditor` | `component_gallery` | `TextArea` 的轻量代码编辑预设：默认行号、Tab 空格缩进、自动缩进、关闭软换行；保留 IME/选区/文本事务；无语法高亮、补全或语言服务 |
| `rich_text_editor` | `RichTextEditor` / `RichTextPosition` | `component_gallery` | 基于 `Block`/`Span` 的可编辑富文本、字素簇边界、粗斜体、段落拆分合并、撤销/重做、纯文本剪贴板、鼠标左键点击/拖拽、`Shift` 选区与平台双击选词、`Ctrl+←/→` UAX #29 按词导航、`Ctrl+Backspace/Delete` 按词删除、按 shaped 几何绘制选区高亮、IME composition/preedit 覆盖层与候选锚点、修订号化 TextStore 快照与受控删除/替换、状态快照迁移；代码块只读且阻断跨组词操作，上下/Home/End 按共享折行/Bidi 视觉几何导航（保留目标 X 与插入符亲和，未布局时回退逻辑行），preedit 为基础文本样式与单行语义 |
| `checkbox` | `Checkbox` | `component_gallery` / `a11y_smoke` | 布尔状态 + `Toggle` 语义；默认激活聚焦并播报已勾选/未勾选 |
| `radio` | `RadioGroup` | `component_gallery` / 单测 | 组内单选与键盘导航；选中项作为活动后代，虚拟项 `click → select(index)` |
| `switch` | `Switch` | `component_gallery` / 单测 | 开关控件，UIA/ARIA 使用 toggle 语义；默认激活聚焦并播报已打开/已关闭 |
| `slider` | `Slider` | `component_gallery` / `a11y_smoke` | 数值范围、步进与键盘调整；水平方向、点击聚焦与标准增减动作 |
| `number_input` | `NumberInput` | `component_gallery` / 单测 | 数值解析、步进、范围、滚轮、显式 `'.'`/`','` 小数分隔符与 IME preedit/候选锚点；修订号化只读 TextStore 快照与受控删除/替换，提交按数值规则过滤；UIA `SpinButton` / ARIA `spinbutton` |
| `combo_box` | `ComboBox` | `component_gallery` / 单测 | 仅选择型组合框与弹层选择，不是自由编辑/过滤输入；未选中占位文案可由 `.placeholder(...)` 配置 |
| `date_picker` | `Date` / `DatePicker` / `DatePickerText` | `component_gallery` / 单测 | 公历解析、最小/最大、键盘日历与显式 `DatePickerText` 本地化文案；字段/日历完整按下-捕获-同目标释放，禁用/越界日期与导航不暴露动作，活动日期格绘制焦点可见环 |
| `form` | `Form` / `FormReport` / `FormValidation` / `FormFieldError` | `component_gallery` / rustdoc / 单测 | 有序校验、错误汇总、首个无效字段聚焦 |
| `form_field` | `FormField` | `component_gallery` / 单测 | 标签 / 帮助 / 错误 / 必填 / 无效态包装 |

## 3. 布局、数据与容器

| 模块 | 公开类型 | 示例 | 说明 |
|---|---|---|---|
| `label` | `TextLabel` / `parse_color` | `hello` / `component_gallery` / `developer_tools` / `a11y_smoke` | 单段文本与颜色解析；可选折行策略、行数上限/省略号、对齐/缩进/段间距、段落方向、下划线/删除线与控件级裁剪 |
| `rich_text` | `RichText` / `StyledText` / `Span` / `Block` / `InlineStyle` | `component_gallery`（经 MarkdownViewer）/ 单测 | 段落、代码块与内联样式 |
| `markdown_viewer` | `MarkdownViewer` / `parse_markdown` | `component_gallery` | 受限 Markdown 子集展示：标题、段落、列表、引用、围栏代码、行内粗/斜/代码；复用 `Block`/`StyledText`，不执行脚本、不抓图、不解析 HTML、不做链接导航 |
| `image` | `Image` | `rustdoc` / 单测 | 图片绘制与缩放 |
| `list` | `VerticalList` | `rustdoc` / 单测 | 简单纵向列表 |
| `list_view` | `ListView` / `RowPainter` | `component_gallery` / 单测 | 虚拟列表、多选、过滤、opt-in Typography |
| `table` | `Table` / `TableColumn` / `SortOrder` / `TableCellEdit` / `CellEditState` | `component_gallery` / 单测 | 排序、过滤、多选、列宽、可编辑单元格、opt-in Typography |
| `tree_view` | `TreeView` / `TreeItem` | `component_gallery` / 单测 | 树展开/折叠、键盘活动项 |
| `file_explorer` | `FileExplorer` / `FileEntry` / `FileEntryKind` | `component_gallery` | 包装 `TreeView` 的纯内存文件树：目录展开/折叠、文件激活命令/回调与虚拟无障碍动作；不访问 `std::fs`、不监视/排序/过滤磁盘 |
| `chart` | `LineChart` / `BarChart` / `ChartSeries` | `component_gallery` | 轻量 `Role::IMAGE` 语义图表：图例、刻度、网格、坐标轴、折线裁剪/缺失断线、含零柱图域、禁用透明度与主题/DPI 消费；无缩放/平移/提示框交互 |
| `scroll` | `ScrollView` / `Scrollbar` | `component_gallery` | 默认竖向滚动；显式启用水平轴后支持自然宽内容、双向偏移、双滚动条、Shift+滚轮/方向键与边界滚动链；画廊本身也由竖向 `ScrollView` 承载 |
| `split` | `SplitView` | `rustdoc` / 单测 | 可拖拽两栏分隔布局；splitter 方向、0..1 比例、2% 步进与默认激活聚焦；当前无官方示例 |
| `dock` | `DockLayout` / `DockState` / `DockSide` | `component_gallery` / rustdoc | 左/中/右/底四区停靠、拖拽分隔条、键盘调整、运行期显隐与独立 splitter 无障碍节点；当前画廊展示左右侧栏 + 中区 |
| `tabs` | `Tabs` | `rustdoc` / 单测 | 标签栏、键盘循环与活动页签 |
| `accordion` | `Accordion` / `AccordionSection` / `AccordionMode` | `rustdoc` / 单测 | 单开/多开、键盘导航、禁用节与 expanded 语义；按压态、圆角样式和焦点可见环 |
| `overlay` | `Dialog` / `Menu` | `rustdoc` / 单测 | 浮层内容；挂载由 `UiTree::popups` 负责；`Menu` 支持禁用项、可见行滚动、指针捕获取消与焦点环 |
| `popover` | `Popover` | `rustdoc` / 单测 | 锚点浮层与关闭策略 |

## 4. 导航、反馈与状态

| 模块 | 公开类型 | 示例 | 说明 |
|---|---|---|---|
| `command_palette` | `CommandPalette` / `PaletteCommand` | `rustdoc` / 单测 | 键盘优先的命令检索与执行覆盖层 |
| `menu_bar` | `MenuBar` / `MenuEntry` | `rustdoc` / 单测 | 菜单栏与键盘状态机；禁用菜单/项、窄栏裁剪、按压捕获与焦点环；当前无官方示例 |
| `context_menu` | `ContextMenu` | `rustdoc` / 单测 | 右键菜单与键盘导航；禁用项拒绝选择/打开并在全禁用时抑制 popup；运行时禁用已打开菜单会在下一 `Tick` 请求关闭并退订，且可通过 `UiTree::with_node_mut` 触达 setter；当前无官方示例 |
| `tooltip` | `Tooltip` / `TooltipHost` | `rustdoc` / 单测 | 悬停延时提示；当前无官方示例 |
| `alert` | `Alert` / `AlertKind` | `rustdoc` / 单测 | 四种告警样式与 live region 语义 |
| `badge` | `Badge` / `BadgeKind` | `rustdoc` / 单测 | 状态徽标；`dot` 徽标仅在显式 `.label(..)` 后暴露语义名称 |
| `skeleton` | `Skeleton` / `SkeletonShape` | `rustdoc` / 单测 | 加载占位与动画 |
| `spinner` | `Spinner` | `rustdoc` / 单测 | 不确定进度指示 |
| `progress` | `ProgressBar` | `component_gallery` | 确定进度与范围语义 |
| `status_bar` | `StatusBar` / `StatusBarItem` | `rustdoc` / 单测 | 左/右状态项、分隔符、禁用态与 status/group 语义；spacing/border/radius 令牌与部分可见分隔符修正 |
| `empty_state` | `EmptyState` | `rustdoc` / 单测 | 空数据状态 |
| `error_state` | `ErrorState` | `rustdoc` / 单测 | 错误状态与重试入口 |
| `toast` | `ToastQueue` / `Toast` / `ToastAction` / `ToastKind` | `rustdoc` / 单测 | 队列、超时、动作、live region；焦点可见环、指针捕获、短视口卡片与命中区域裁剪 |
| `style` | `WidgetStyle` | `rustdoc` / 单测 | 共享样式构建器 |

## 5. Feature 矩阵

| Feature | 影响 | 默认 | 备注 |
|---|---|---|---|
| `shaping` | `y901-render` 的 rustybuzz 复杂文本管线 | 关 | 阿拉伯/希伯来/印度语系、bidi、grapheme cluster；默认仍是 cell 管线 |
| `a11y` | AccessKit 映射 + Win32 UIA / X11 AT-SPI / Web ARIA | 关 | Web 默认是只读隐藏镜像 |
| `web-editable-mirror` | Web 单个非敏感单行/多行控件由 `contenteditable` 镜像持有焦点 | 关 | 实验性；由 `y901`/`y901-shell` 转发，不进入默认发布路径与 Web 预算矩阵 |
| `webgl` | Web/WebGL2 实例化场景 | 关 | 由 `y901`/`y901-shell` 转发；无 WebGL2 上下文时回退 Canvas2D |
| `desktop-debug` | 原生 `DebugProbe` 与后端接线 | 关 | 不向 `y901` 门面暴露；位于 `y901-shell`/`y901-runtime`/Win32/X11 原生层，由 `devtools` 启用 |
| `devtools` | 开发者诊断面（原生 probe + Web 调试导出） | 关 | `y901` 门面只暴露此统一入口；生产 release 不应包含可写调试入口 |
| `wayland` | 实验性原生 Wayland 后端 | 关 | 仅 Linux；由 `y901`/`y901-shell` opt-in 转发，不替代默认 X11/XWayland 后端 |
| `terminal` | `y901-extras` 的 `TerminalWidget` | 关 | 默认依赖图无 PTY / VT / 进程依赖 |

## 6. 逐组件质量矩阵

> 本矩阵以 `crates/y901-widgets/src/lib.rs` 的公开模块清单、各模块源码、
> `crates/y901/examples/` 的当前四个官方入口与 crate 内联单测为证据来源。
> 覆盖全部 45 个公开组件模块（排除 `prelude` 与私有模块），不把 `v0.14.0`
> 历史归档入口当作当前可运行示例。稳定级别统一采用
> `API_STABILITY.md` 中的 `Level 1 / Stable (0.x)`（0.x 兼容承诺，不等于 1.0 冻结）；
> 真实 IME、GPU、屏幕阅读器与平台设备验收仍为 **NOT VERIFIED**。

<!-- component-quality-matrix:start -->

### 6.1 输入与表单

| 模块 | 稳定级别 | 键盘/焦点与输入 | 无障碍（role / actions / 虚拟节点） | Theme / DPI | 已知限制 | 当前示例 / 证据 |
|---|---|---|---|---|---|---|
| `button` | Level 1 / Stable (0.x) | 可聚焦；鼠标点击与 Enter/Space 激活；禁用态不触发 | `Role::BUTTON`；action `click`；无虚拟子节点；禁用时无动作 | `ThemeTokens` + `scale()` 状态色、圆角与焦点环 | 单行标签；`set_selected` 需调用方自行标脏重绘 | hello / component_gallery / developer_tools / a11y_smoke |
| `text_input` | Level 1 / Stable (0.x) | 可聚焦；完整单行编辑键、Ctrl 组合、选词、鼠标点击/拖拽与 IME preedit | `TEXT_INPUT` / `SEARCH_INPUT`；actions `set_text`、`focus`；无虚拟子节点 | Theme + `scale()`；preedit 属性分段、RTL 与密码重映射 | 默认 `NullClipboard`；密码模式限制受控删除与选区导出；单行 | component_gallery / a11y_smoke |
| `text_area` | Level 1 / Stable (0.x) | 可聚焦；多行编辑、选区/矩形选区、导航键、自动缩进与 IME | `TEXT_INPUT`；actions `set_text`、`focus`；无虚拟子节点 | Theme + `scale()`；与 `TextInput` 共用属性化 preedit 绘制 | 默认 `wrap=true`、`tab_indents=false`、`NullClipboard`；无语言感知缩进 | developer_tools |
| `code_editor` | Level 1 / Stable (0.x) | 可聚焦；编辑、导航、选区、IME 与文本事务全部委托 `TextArea` | 委托 `TEXT_INPUT` 语义、`set_text` / `focus` actions 与选择语义 | 全部委托 `TextArea` 的 Theme 与 `scale()` | 无语法高亮、补全或 LSP；默认行号与空格缩进预设 | component_gallery |
| `rich_text_editor` | Level 1 / Stable (0.x) | 可聚焦；鼠标点击/拖拽、双击选词、全键盘编辑、IME preedit 与折行/Bidi 视觉导航 | `TEXT_INPUT`；actions `focus`、`select_all`、`set_text`、`insert_text`、`undo`、`redo`、`toggle_bold`、`toggle_italic`；无虚拟子节点 | Theme + `scale()`；按 shaped 几何绘制选区与 preedit | 代码块只读且阻断跨段操作；剪贴板仅纯文本；历史有界；preedit 仅基础样式与单行语义 | component_gallery |
| `checkbox` | Level 1 / Stable (0.x) | 可聚焦；鼠标点击与 Space 切换 | `CHECKBOX`；action `toggle`；checked 语义；无虚拟子节点 | Theme + `scale()` | 仅布尔态；无 indeterminate/三态 | component_gallery / a11y_smoke |
| `radio` | Level 1 / Stable (0.x) | 组内可聚焦；鼠标选择、上下方向键移动，禁用项跳过 | `RADIO_GROUP` + 虚拟 `RADIO` 子节点；根与虚拟子项 `select` | Theme + `scale()` | 选项仅为字符串；无独立 `Radio` 控件 | component_gallery / 单测 |
| `switch` | Level 1 / Stable (0.x) | 可聚焦；鼠标点击与 Enter/Space 切换 | `SWITCH`；action `toggle`；checked 语义；无虚拟子节点 | Theme + `scale()` | 无内置文字，必须显式 `.label(..)`；无三态 | component_gallery / 单测 |
| `slider` | Level 1 / Stable (0.x) | 可聚焦；方向键、Home/End/Page、滚轮、轨道点击与拖拽 | `SLIDER`；actions `click`、`set_value`、`step`；值/范围语义；无虚拟子节点 | Theme + `scale()` | 仅水平方向与 0..1 归一化值；点轨道直接跳转，无独立滑块拖动分支 | component_gallery / a11y_smoke |
| `number_input` | Level 1 / Stable (0.x) | 可聚焦；数值编辑、步进、滚轮、范围钳制、光标移动与 IME preedit/候选锚点 | `NUMBER_INPUT`；actions `set_text`、`set_value`、`step`；数值范围语义；无虚拟子节点 | Theme + 缓存 `scale()`；preedit 走同源 shaped 几何 | 单行；最多 6 位小数；显式 `'.'`/`','` 分隔符，无本地化分组；受控删除/替换校验修订号与字素边界，替换拒绝行分隔符且过滤后无有效变化时整体拒绝 | component_gallery / 单测 |
| `combo_box` | Level 1 / Stable (0.x) | 可聚焦；鼠标/键盘展开、选择与关闭弹层 | `COMBOBOX`；根 actions `select`、`expand`、`collapse`；弹层 `LISTBOX` + 虚拟 `OPTION` | Theme + `scale()` | 仅选择型，不是自由编辑或过滤输入；结果延至下一次 Focus/Tick/MouseUp 吸收；禁用父级立即关闭并清空弹层动作与虚拟项 | component_gallery / 单测 |
| `date_picker` | Level 1 / Stable (0.x) | 可聚焦；字段与日历键盘导航、Home/End/Page、鼠标选择与显式文本本地化 | `COMBOBOX`；日历 `Role("grid")` + 虚拟 `GRID_CELL`；actions `click`、`select`、`expand`、`collapse` | Theme + `scale()` | 公历 1..9999；不自动推断 locale；字段非自由文本编辑；提交延至下一事件/Tick | component_gallery / 单测 |
| `form` | Level 1 / Stable (0.x) | 非 Widget；Host 侧校验编排，可显式聚焦首个无效字段，自身无事件处理 | 无 role、actions 或虚拟节点（不进入树） | 不消费 Theme 或 DPI | 不保存字段值；每字段只保留第一错误；字符计数按 scalar 而非 grapheme | component_gallery / rustdoc / 单测 |
| `form_field` | Level 1 / Stable (0.x) | 包装单个子控件；无自身 action；点击 header 可聚焦目标 | `FORM_FIELD`；无 actions 与虚拟节点；包装并转发单子目标 | Theme 颜色 + `metrics.scale()` 间距 | 不做校验；只支持单子目标；无背景或边框 | component_gallery / 单测 |

### 6.2 文本、数据与容器

| 模块 | 稳定级别 | 键盘/焦点与输入 | 无障碍（role / actions / 虚拟节点） | Theme / DPI | 已知限制 | 当前示例 / 证据 |
|---|---|---|---|---|---|---|
| `label` | Level 1 / Stable (0.x) | 不可聚焦；无键鼠或 IME 输入 | `TEXT`；actions `set_text`、`set_color`；无虚拟子节点 | 前景色走 Theme，度量走 `TextMetrics`；未完整消费 control spacing token | 默认不折行；颜色仅 hex 解析；只读文本 | hello / component_gallery / developer_tools / a11y_smoke |
| `rich_text` | Level 1 / Stable (0.x) | 不可聚焦；只读展示，无键鼠/IME 或选区编辑 | `TEXT`；以合并纯文本暴露 value；无 actions 或虚拟子节点 | `normalized_scale()`、`control.padding_y`、Theme 文本/代码背景与缓存键；可选 typography | 只读，不是通用排版引擎；`RichTextEditor` 是独立模块 | component_gallery（经 MarkdownViewer）/ 单测 |
| `markdown_viewer` | Level 1 / Stable (0.x) | 不可聚焦；只读，事件保持 `Ignored` | 委托 `TEXT` 与纯文本 value；无 actions 或虚拟子节点 | 全部委托 `StyledText` 的 Theme、缓存与可选 typography | 仅受限 Markdown 子集；不解析 HTML/抓图/脚本/链接导航 | component_gallery |
| `image` | Level 1 / Stable (0.x) | 不可聚焦；事件恒为 `Ignored`，无交互 | `Role::IMAGE`；label/尺寸/fit 属性；无 actions 或虚拟子节点 | 不消费 Theme tokens，也不读取 scale | 静态 RGBA/PNG/纹理；16384px 边长与 128 MiB 上限；无主题化、DPI 适配或动画 | rustdoc / 单测 |
| `list` | Level 1 / Stable (0.x) | 不可聚焦；只排列真实 children，无键鼠行为 | `Role::LIST`；label 与 count；无 actions 或虚拟子节点 | 不消费 Theme tokens；用 `metrics.scale()` 缩放 padding/gap/布局 | 明确非虚拟化，所有子节点均排布；大数据集应使用 `ListView` | rustdoc / 单测 |
| `list_view` | Level 1 / Stable (0.x) | 可聚焦；鼠标选择/滚动条拖拽/hover；Ctrl+A、Space/Enter、方向/Home/End/Page、Shift/Ctrl 扩选合并；Alt 组合键留给外层 | `Role::LIST`；根 actions `scroll_to_ratio`、`select_row`（禁用时不声明）；仅可见范围虚拟 `LIST_ITEM` 提供 `select_row`，并接受默认 `click` 严格翻译到过滤后的可见数据行 | 完整运行期 Theme tokens + 归一化 `scale()`；行高、滚动条、逻辑像素滚轮、状态色、焦点环与可选 typography | 单列 painter 自绘且不持有数据；`save_state` 只恢复偏移/滚动条拖拽，不保存选择/hover | component_gallery / 单测 |
| `table` | Level 1 / Stable (0.x) | 可聚焦；鼠标调列宽/排序/选行/双击编辑；Text 输入、Enter/F2/Escape、Alt+左右、导航与扩选 | `Role::TABLE`；根 `select_row`、`sort`；表头与可见单元格虚拟节点提供 `sort_column`、`select_cell`、`select_row`，接受默认 `click` 并拒绝越界/不可见/不可排序目标 | 归一化 `scale()`；命中边距、padding、边框、透明度、焦点环、禁用态与可选 typography | 统一行高；无冻结列、列内过滤或横向滚动条；过滤数据由应用提供 | component_gallery / 单测 |
| `tree_view` | Level 1 / Stable (0.x) | 可聚焦；鼠标滚动/展开/选行/hover；方向键、Home/End 导航，无修饰键扩选且边界不循环 | `Role::TREE`；根无 actions；可见裁剪范围虚拟 `TREE_ITEM` 提供 `click`、`expand`、`collapse`；索引动作严格拒绝小数、非有限值与越界值 | 行高、缩进、chevron、状态色、滚动条、焦点环与可选 typography 结合 tokens + 归一化 `scale()` | 无 Enter 激活与多选；折叠后选择可留在不可见项，不自动跳到父节点 | component_gallery / 单测 |
| `file_explorer` | Level 1 / Stable (0.x) | 委托 `TreeView` 鼠标/方向/折叠/滚动/焦点；额外 Enter 激活目录或文件 | 委托 `Role::TREE`；可激活文件/非空目录虚拟节点追加 `activate` 并映射为路径 action | 完全委托 `TreeView` | 纯内存模型，不访问 `std::fs`；无监视/排序/过滤/重命名/删除/系统图标；`inner_mut()` 可绕过回调 | component_gallery / 单测 |
| `chart` | Level 1 / Stable (0.x) | 不可聚焦；事件恒为 `Ignored`，无缩放/平移/tooltip 交互 | `Role::IMAGE`；kind/series/points/domain 文本摘要；无 actions 或虚拟子节点 | `scale()` 缩放尺寸/线宽/点；消费 Theme 文本、面板、分割线、状态色与可选 typography | 仅静态折线/柱形；无非有限值绘制；柱图域始终含零；无文件/网络/交互 | component_gallery / developer_tools / 单测 |
| `scroll` | Level 1 / Stable (0.x) | `ScrollView` 可聚焦，滚轮/Page/Home/End/方向与滚动条拖拽；独立 `Scrollbar` 仅鼠标悬停/拖拽 | `ScrollView` 为 `Role("scroll_view")`，actions `scroll_to`/`scroll_to_x`/`scroll_to_ratio`/`scroll_to_ratio_x`；`Scrollbar` 为 `Role("scrollbar")`，无 actions | Theme 状态色/透明度/焦点环；滚动条尺寸与步长多为常量乘 `scale()`，未完整消费 spacing/control tokens | 仅固定一个内容 child；`children_mut()` 不可用于树层增删；仅溢出时显示滚动条 | component_gallery / 单测 |
| `split` | Level 1 / Stable (0.x) | 可聚焦；鼠标分隔条捕获拖拽/hover；方向键按 0.02 调整，Home/End 夹紧最小值 | `Role::SPLITTER`；actions `click`、`step`、`set_ratio`；ratio/range/orientation；无虚拟子节点 | 视觉分隔宽、命中区、最小尺寸与焦点环随 `scale()` 缩放，焦点环消费 tokens | 恰有两个 child，不能树层增删；键盘步长固定 0.02 | rustdoc / 单测 |
| `dock` | Level 1 / Stable (0.x) | 有 divider 时可聚焦；鼠标拖拽/hover/捕获；F6/Shift+F6 切换活动 divider，方向/Home/End 调整 | `Role::GROUP`；根提供显隐/尺寸/活动侧/重置 actions；可见且已布局 divider 虚拟 `SPLITTER` 提供 `click`/`step`/`set_value` | tokens + `ctx.scale()`：逻辑尺寸、1px 分隔条、最小尺寸与热区/焦点环按 DPI 换算；四槽默认尺寸与 KEY_STEP 保持逻辑像素常量 | 固定四槽，不是完整标签化/浮动 Dock；隐藏面板仍需调用方显式重排 | component_gallery / 单测 |
| `tabs` | Level 1 / Stable (0.x) | 可聚焦（禁用时不进入焦点顺序并拒绝事件）；鼠标按下/捕获选择；左右循环与 Home/End 切换 | `Role::TAB_LIST`；根 action `select(index)`；全部标签虚拟 `TAB` 提供 `select` 并映射虚拟 click | Theme tokens + `scale()`；状态色、焦点环、指示条、内容位移与可选 typography | 叶子控件；非活动页不是真实 Widget/布局，内容只能 painter 回调；直接改 `Rc<Cell>` 会绕过回调 | rustdoc / 单测 |
| `accordion` | Level 1 / Stable (0.x) | 至少一个启用 section 时可聚焦；鼠标点击/捕获 header；Up/Down/Home/End、Enter/Space（无修饰键，长按不重复切换） | `Role::PANEL`；根 action `toggle(index)`；各 section 虚拟 `BUTTON` 提供 `click`/`toggle`/`expand`/`collapse` | tokens + `scale()` 覆盖 header/body padding、gap、边框、状态色、焦点环与可选 typography | 正文仅 `String`，不能承载任意子 Widget；无嵌套/异步内容；键盘导航循环 | rustdoc / 单测 |
| `overlay` | Level 1 / Stable (0.x) | `Menu` 打开且有启用项时可聚焦，鼠标 hover/捕获/拖出取消，Up/Down/Home/End/Enter/Space/Escape；`Dialog` 打开时模态聚焦并阻断外部输入 | `Menu` 为 `Role("menu")` + `select` + 可见 `MENU_ITEM`；`Dialog` 为 `Role("dialog")` + `close`/`select(index)` + 虚拟 `BUTTON` | Theme tokens + `scale()`；Dialog spacing/control、状态色、焦点环与可选 typography 较完整 | Menu 仅扁平字符串项，无子菜单/图标/任意子控件且须由全屏 overlay 托管；Dialog 尺寸 200–800×150–600，程序化增删不自动标脏/挂载 | rustdoc / 单测 |
| `popover` | Level 1 / Stable (0.x) | `PANEL`；Enter/Space/点击/无障碍 `open` 动作打开；触发区占据 anchor 空白 | `Role::PANEL`；`open` action 与 disabled；因工厂内容任意不声明 `has_popup`；无虚拟子节点 | Theme tokens + `scale()`：边框、圆角、状态色与焦点环；不消费 spacing/control | 无公开 open API；弹层内容无固定 ARIA 类型；无完整主题化与富内容布局 | rustdoc / 单测 |

### 6.3 导航、反馈与样式

| 模块 | 稳定级别 | 键盘/焦点与输入 | 无障碍（role / actions / 虚拟节点） | Theme / DPI | 已知限制 | 当前示例 / 证据 |
|---|---|---|---|---|---|---|
| `command_palette` | Level 1 / Stable (0.x) | 打开时模态捕获；Esc/Enter/方向/Page/Backspace/IME；焦点执行为主 | `Role("dialog")` + 虚拟 `TEXT_INPUT`/`LISTBOX`/`OPTION`；actions `focus`、`select`；modal 语义 | 完整 `ThemeTokens` + `scale()` + 阴影与可选 typography | 无全局快捷键、模糊排序、左右光标或选区；打开时吞掉未匹配事件 | rustdoc / 单测 |
| `menu_bar` | Level 1 / Stable (0.x) | 鼠标/键盘 Left/Right/Enter/Down/Esc；按压捕获与焦点环，禁用菜单/项拒绝 | `Role::MENU_BAR`；根 action `open(index)`；虚拟 `MENU_ITEM` 提供 `open` 并接受默认 `click` | Theme + `scale()` 状态色、禁用态与焦点环 | 无 Alt 助记键；标题按固定字符宽度估算；无溢出滚动 | rustdoc / 单测 |
| `context_menu` | Level 1 / Stable (0.x) | Enter/Space/F10/右键打开；鼠标与键盘导航委托 `Menu` 弹层 | `Role::MENU`；action `select`；可见 `MENU_ITEM` 虚拟节点由 `Menu` 提供 | 宿主 Theme + `scale()` | 仅字符串项；无图标、勾选、快捷键或子菜单 | rustdoc / 单测 |
| `tooltip` | Level 1 / Stable (0.x) | 悬停延时打开、Focus 立即打开；按需 tick；无自身键盘动作 | `Tooltip` 为 `TOOLTIP`，`TooltipHost` 为 `PANEL`；无 actions 或虚拟子节点 | `ThemeTokens` + `scale()` + 阴影 | 仅文本；`TooltipHost` 固定单子控件；无箭头、富内容或禁用态 | rustdoc / 单测 |
| `alert` | Level 1 / Stable (0.x) | 鼠标点击与 Enter/Space 关闭；无 Escape 关闭 | `Role::ALERT`；action `dismiss`；live region 语义；无虚拟子节点 | Theme + `scale()` | 无队列、自动消失或堆叠；说明文本单行裁剪 | rustdoc / 单测 |
| `badge` | Level 1 / Stable (0.x) | 不可交互；无焦点与键鼠输入 | `Role::TEXT`；无 actions 或虚拟子节点；无 label 的 dot 语义隐藏 | Theme 颜色 + `metrics.scale()` | 仅 label/kind 属性；静态单行，无交互 | rustdoc / 单测 |
| `skeleton` | Level 1 / Stable (0.x) | 装饰节点；无焦点/输入；脉冲态按需 Tick，静态态不请求 Tick | `PANEL` 且 `exposed(false)`；无 actions 或虚拟子节点 | Theme divider + `metrics.scale()` 覆盖高度、宽度、间距与圆角 | tick 驱动而非时间驱动；无 reduced-motion | rustdoc / 单测 |
| `spinner` | Level 1 / Stable (0.x) | 不可交互；无焦点/输入 | `PANEL`；semantics `busy=true`；无 actions、虚拟子节点或 live region | Theme 强调色 + `scale()` | 无暂停或 reduced-motion；按 tick 次数驱动，依赖帧率；无 live region | rustdoc / 单测 |
| `progress` | Level 1 / Stable (0.x) | 只读；不可聚焦、无交互 | `Role::PROGRESS`；label/value/Politeness 与范围语义；无 actions 或虚拟子节点 | Theme control + `scale()` | 无 indeterminate、方向控制、禁用态或 `WidgetStyle` | component_gallery / 单测 |
| `status_bar` | Level 1 / Stable (0.x) | 只读；无自身交互 | `Role::STATUS`；虚拟 `GROUP -> TEXT`；无 actions | Theme + `scale()`；spacing/border/radius 令牌与可见分隔符修正 | 无交互或溢出菜单；仅支持整项隐藏；默认英文 label | rustdoc / 单测 |
| `empty_state` | Level 1 / Stable (0.x) | 鼠标点击与 Enter/Space 触发 `action` | `Role::PANEL`；action `action`；无虚拟子节点 | 部分 Theme 消费 + `scale()` | 固定单 action/图标/按钮；单行文案；无 IME 或 `WidgetStyle` | rustdoc / 单测 |
| `error_state` | Level 1 / Stable (0.x) | 鼠标点击与 Enter/Space 触发 `retry`；无 Escape | `Role::PANEL`；action `retry`；Assertive live region；无虚拟子节点 | 部分 Theme 消费 + `scale()` | 固定单 action/图标/按钮；单行文案；无 Escape 或 `WidgetStyle` | rustdoc / 单测 |
| `toast` | Level 1 / Stable (0.x) | 鼠标/键盘激活、焦点遍历与超时；按 tick 更新队列 | `PANEL` + 虚拟 `ALERT -> BUTTON`；actions `click`、`dismiss`、`action`；live region | 完整 `ThemeTokens` + `scale()` | 固定右下角；hover/focus 不暂停超时；仅一个 action；无 `WidgetStyle` | rustdoc / 单测 |
| `style` | Level 1 / Stable (0.x) | 非 Widget；无焦点、输入或事件 | 无 role、actions 或虚拟节点 | `WidgetStyle` 覆盖与 crate 私有 helper；焦点环/阴影消费 Theme + scale | 样式自身不乘 scale；无前景色、状态变体、阴影或 typography；不是独立组件 | rustdoc / 单测 |

<!-- component-quality-matrix:end -->

## 7. 示例覆盖与缺口

当前 `crates/y901/examples/` 的官方入口：

- `hello`：最小 retained-mode 应用与命令回传；
- `component_gallery`：基础控件、表单（`Form` / `FormField` 校验与 `RadioGroup` /
  `Switch` / `NumberInput` / `ComboBox` / `DatePicker`）、数据视图（`ListView` /
  `Table` / `TreeView`）、`CodeEditor`、`RichTextEditor`、`MarkdownViewer`、
  `LineChart` / `BarChart`、`FileExplorer` 与 `DockLayout`；
- `developer_tools`：原生 `DebugProbe`、F12 `Inspector` overlay、RenderStats /
  action trace 与 `Host::take_theme_request` 主题切换（需 `--features devtools`）；
- `a11y_smoke`：Windows UIA 自动化验收程序，不是产品 Demo；
- Web 页面：`www/index.html`、`www/debug.html`、`www/a11y-form.html`。

`component_gallery` 的表单校验在 `Host::command` 中读取 `TextInput` 与
`NumberInput` 的当前值，再通过 `Form::validate_and_apply` 写回字段错误并聚焦
首个无效字段；示例只使用内存模型，不访问文件系统或网络。

`MenuBar`、`ContextMenu`、`Tooltip`、`SplitView`、`ToastQueue`、
`CommandPalette` 等更多组合案例仍保存在 Git 标签 `v0.14.0` 中，属于历史归档；
刷新示例时应迁移到当前 API 后再放回 `crates/y901/examples/`，不要把旧文件直接
当作当前测试或发行包入口。

新控件的明确边界：

- `RichTextEditor` 已接入鼠标点击/拖拽/`Shift` 选区、按 shaped 几何绘制选区高亮、
  IME composition/preedit/候选锚点与修订号化 TextStore 快照/受控写回，状态快照会
  迁移 preedit/dragging/capture_owned；`Ctrl+←/→` 与 `Ctrl+Backspace/Delete` 复用
  `TextBuffer` 的 UAX #29 词边界并限制在当前连续段落组，平台双击窗口内再次点击
  选中所在词段（显式 `double_click_window` 优先于树级值）；上下/Home/End 按共享
  折行/Bidi 视觉几何导航并保留目标 X 与插入符亲和（布局未建立时回退逻辑行），
  preedit 采用基础文本样式与单行语义，剪贴板仅纯文本；
- `FileExplorer` 仅是纯内存模型，应用必须自行完成磁盘到 `FileEntry` 的转换；
- `MarkdownViewer` 只支持受限子集，不提供链接导航、图片加载或 HTML；
- `LineChart` / `BarChart` 只提供静态数据可视化与运行期数据/域更新，不提供缩放、
  平移、图例点击或悬浮 tooltip；
- 所有新控件必须继续复用 `Widget`/Layout/Event/Rendering 契约，不能绕过
  Typography、禁用态、焦点可见环或无障碍语义一致性。

其他边界：

- `Table`、`TextInput` 与 `TextArea` 的 0.14 平台双击间隔已接入；`Table`
  的程序化提交命令、Tab 进入下一格与窄列错误标记也已实现，行为变化记录在
  [MIGRATION_0.14.md](MIGRATION_0.14.md) §4。
- 当前 Web 页面只有 `www/index.html`、`www/debug.html` 和
  `www/a11y-form.html`；ARIA 的扩展验收页面（`collections.html`、
  `composites.html`、`overlays.html`、`a11y-*.html`）保存在 `v0.14.0` 标签中，
  不再出现在当前工作树，也不应作为当前测试入口引用。
