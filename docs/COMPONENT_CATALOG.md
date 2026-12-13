# 组件目录与质量线

> 本文是 0.14 M0 的事实目录：组件名、公开类型、示例与 feature 边界。
> 源码与 `crates/y901-widgets/src/lib.rs` 是最终事实来源；本目录由
> `scripts/check-doc-truth.ps1` 校验模块覆盖，避免组件增加后文档继续停在旧版本。

## 1. 快速入口

```bash
# 最小单入口示例
cargo run --example hello -p y901

# 组件画廊
cargo run -p y901-shell --example static_page
cargo run -p y901-shell --example table
cargo run -p y901-shell --example form_field
cargo run -p y901-shell --example product_components
cargo run -p y901-shell --example component_gallery

# 三窗口参考应用（只依赖 y901 公开 API）
cargo run --manifest-path examples/workbench/Cargo.toml
```

组件的统一质量线：

- 只依赖 `y901-core` / `y901-ui` 的公开 API；
- 鼠标、键盘、无障碍动作走同一条状态变化路径；
- 有明确的状态机和 `Command` / 事件出口；
- 支持禁用、只读（适用时）、主题、缩放和窄宽度布局；
- 有单元/交互/布局断言，以及可运行示例；
- Web 至少验证 ARIA 语义，桌面至少验证 AccessKit 语义。

## 2. 输入与表单

| 模块 | 公开类型 | 示例 | 说明 |
|---|---|---|---|
| `button` | `Button` | `hello` / `static_page` | 点击只发 `Command`，不藏业务逻辑 |
| `text_input` | `TextInput` / `Clipboard` / `MemoryClipboard` / `NullClipboard` | `hello` / `static_page` | 单行输入、IME、选区、剪贴板抽象 |
| `text_area` | `TextArea` | `text_area` | 多行输入、软折行、IME 与选区 |
| `checkbox` | `Checkbox` | `static_page` / `form_field` / Web `a11y-toggles.html` | 布尔状态 + `Toggle` 语义；默认激活聚焦并播报已勾选/未勾选 |
| `radio` | `RadioGroup` | `component_gallery` / Web `a11y-toggles.html` | 组内单选与键盘导航；选中项作为活动后代，虚拟项 `click → select(index)` |
| `switch` | `Switch` | `switch` / Web `a11y-toggles.html` | 开关控件，UIA/ARIA 使用 toggle 语义；默认激活聚焦并播报已打开/已关闭 |
| `slider` | `Slider` | `a11y_demo` / Web `a11y-slider.html` | 数值范围、步进与键盘调整；水平方向、点击聚焦与标准增减动作 |
| `number_input` | `NumberInput` | `a11y_demo` | 数值解析、步进、范围与滚轮；UIA `SpinButton` / ARIA `spinbutton` |
| `combo_box` | `ComboBox` | `combo_box` | 可编辑/不可编辑组合框与弹层选择 |
| `date_picker` | `Date` / `DatePicker` | `product_components` | 公历解析、最小/最大、键盘日历 |
| `form` | `Form` / `FormReport` / `FormValidation` / `FormFieldError` | `form_field` | 有序校验、错误汇总、首个无效字段聚焦 |
| `form_field` | `FormField` | `form_field` | 标签 / 帮助 / 错误 / 必填 / 无效态包装 |

## 3. 布局、数据与容器

| 模块 | 公开类型 | 示例 | 说明 |
|---|---|---|---|
| `label` | `TextLabel` / `parse_color` | `hello` / `static_page` | 单段文本与颜色解析 |
| `rich_text` | `RichText` / `StyledText` / `Span` / `Block` / `InlineStyle` | `static_page` | 段落、代码块与内联样式 |
| `image` | `Image` | `image_gallery` | 图片绘制与缩放 |
| `list` | `VerticalList` | `static_page` | 简单纵向列表 |
| `list_view` | `ListView` / `RowPainter` | `list_view` | 虚拟列表、多选、过滤 |
| `table` | `Table` / `TableColumn` / `SortOrder` / `TableCellEdit` / `CellEditState` | `table` / `product_components` | 排序、过滤、多选、列宽、可编辑单元格 |
| `tree_view` | `TreeView` / `TreeItem` | `tree_view` | 树展开/折叠、键盘活动项 |
| `scroll` | `ScrollView` / `Scrollbar` | `component_gallery` / `list_view` | 局部滚动与滚动条 |
| `split` | `SplitView` | `component_gallery` / Web `a11y-split.html` | 可拖拽两栏分隔布局；splitter 方向、0..1 比例、2% 步进与默认激活聚焦 |
| `dock` | `DockLayout` / `DockState` / `DockSide` | rustdoc | 左/中/右/底四区停靠、拖拽分隔条、键盘调整、运行期显隐与独立 splitter 无障碍节点 |
| `tabs` | `Tabs` | `static_page` / `a11y_demo` | 标签栏、键盘循环与活动页签 |
| `accordion` | `Accordion` / `AccordionSection` / `AccordionMode` | `workbench` | 单开/多开、键盘导航、禁用节与 expanded 语义 |
| `overlay` | `Dialog` / `Menu` | `static_page` / `popover` | 浮层内容；挂载由 `UiTree::popups` 负责 |
| `popover` | `Popover` | `popover` | 锚点浮层与关闭策略 |

## 4. 导航、反馈与状态

| 模块 | 公开类型 | 示例 | 说明 |
|---|---|---|---|
| `command_palette` | `CommandPalette` / `PaletteCommand` | `product_components` / `workbench` | 键盘优先的命令检索与执行覆盖层 |
| `menu_bar` | `MenuBar` / `MenuEntry` | `component_gallery` / Web `composites.html` | 菜单栏与键盘状态机 |
| `context_menu` | `ContextMenu` | `component_gallery` / Web `overlays.html` | 右键菜单与键盘导航 |
| `tooltip` | `Tooltip` / `TooltipHost` | `component_gallery` | 悬停延时提示 |
| `alert` | `Alert` / `AlertKind` | `alert` | 四种告警样式与 live region 语义 |
| `badge` | `Badge` / `BadgeKind` | `badge` | 状态徽标 |
| `skeleton` | `Skeleton` / `SkeletonShape` | `skeleton` | 加载占位与动画 |
| `spinner` | `Spinner` | `spinner` | 不确定进度指示 |
| `progress` | `ProgressBar` | `static_page` | 确定进度与范围语义 |
| `status_bar` | `StatusBar` / `StatusBarItem` | `workbench` | 左/右状态项、分隔符、禁用态与 status/group 语义 |
| `empty_state` | `EmptyState` | `empty_state` | 空数据状态 |
| `error_state` | `ErrorState` | `error_state` | 错误状态与重试入口 |
| `toast` | `ToastQueue` / `Toast` / `ToastAction` / `ToastKind` | `product_components` | 队列、超时、动作、live region |
| `style` | `WidgetStyle` | 所有示例 | 共享样式构建器 |

## 5. Feature 矩阵

| Feature | 影响 | 默认 | 备注 |
|---|---|---|---|
| `shaping` | `y901-render` 的 rustybuzz 复杂文本管线 | 关 | 阿拉伯/希伯来/印度语系、bidi、grapheme cluster；默认仍是 cell 管线 |
| `a11y` | AccessKit 映射 + Win32 UIA / X11 AT-SPI / Web ARIA | 关 | Web 默认是只读隐藏镜像 |
| `web-editable-mirror` | Web 单个非敏感单行/多行控件由 `contenteditable` 镜像持有焦点 | 关 | 实验性，不进入默认发布路径与 Web 预算矩阵 |
| `webgl` | Web/WebGL2 实例化场景 | 关 | 无 WebGL2 上下文时回退 Canvas2D |
| `desktop-debug` | 原生 `DebugProbe` 与后端接线 | 关 | 仅原生目标；`devtools` 是其伞形入口 |
| `devtools` | 开发者诊断面（原生 probe + Web 调试导出） | 关 | 生产 release 不应包含可写调试入口 |
| `terminal` | `y901-extras` 的 `TerminalWidget` | 关 | 默认依赖图无 PTY / VT / 进程依赖 |

## 6. 示例覆盖与缺口

以下组件仍没有一对一独立示例，但已有可运行组合覆盖：

- `Checkbox` / `Slider` / `NumberInput`：`a11y_demo`、`native_inspector`；
- `Popover`：`popover`；
- `Form` / `FormField`：`form_field`；
- `Dialog` / `DatePicker` / `ToastQueue` / `CommandPalette`：
  `product_components` 与 `examples/workbench`。
- `DockLayout`：暂无独立二进制示例；rustdoc 提供可编译的 `no_run` 用法，
  四区布局、拖拽分隔条、状态快照与键盘循环由 `dock` 组件测试覆盖。
  `DockLayout` / `DockState` / `DockSide` 已加入 `y901` 与 `y901-widgets`
  的 prelude。

`RadioGroup`、`MenuBar`、`ContextMenu`、`Tooltip`、`ScrollView` 与
`SplitView` 由 `component_gallery` 同时覆盖；其中菜单浮层、tooltip 与右键菜单
仍另有 Web fixture / 组件测试。0.14 的公开组件均至少有 rustdoc 或可运行示例；
DockLayout 的独立桌面示例留到后续版本。

其他边界：

- `Table`、`TextInput` 与 `TextArea` 的 0.14 平台双击间隔已接入；`Table`
  的程序化提交命令、Tab 进入下一格与窄列错误标记也已实现，行为变化记录在
  [MIGRATION_0.14.md](MIGRATION_0.14.md) §4。
- Web 的 ARIA/键盘覆盖在 `www/a11y*.html`、`www/collections.html`、
  `www/composites.html`、`www/overlays.html` 等 fixture 中；它们需要
  `devtools` 构建才能导入调试探针。
