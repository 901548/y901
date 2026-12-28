# 主题系统指南（THEME）

> 事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）。本文描述 `y901-ui::theme` 与运行时/后端的主题接线；
> `y901::app` 为实验性 v1。`system_theme()` 仍是**一次性快照**；需要实时跟随系统时使用
> `Options::theme_mode(ThemeMode::System)`（`0.16.0` 新增实验性，见 §3.3）。

主题把颜色、圆角、边框、选区/光标色与设计令牌从控件实现中抽离，按
`(Role, State)` 查固定表。主题是复制值（`Copy`），由后端持有并传给
`RenderCtx`；`UiTree` 不保存颜色。

## 1. 模型：8 槽位 × 5 状态列

`Theme`（`crates/y901-ui/src/theme.rs`）是 `const` 可构造的固定数组：

- **8 个视觉槽位**：`panel`、`button`、`text_input`、`text`、`list`、
  `scrollbar`、`list_item`、`window`；
- **5 个状态列**：`Normal`、`Hovered`、`Pressed`、`Focused`、`Disabled`；
- `Selected` 没有独立列，由 `Normal` 向 `Pressed` 混色 55% 派生；
- 每个槽位/状态格是一个 `Style`。

### 1.1 Style

`Style` 字段：`fg`、`bg`、`border`、`radius`、`padding`、`selection`、`caret`。
`Style::new(fg, bg)` 提供最常用构造；`blend_toward(other, t)` 生成派生状态，
`with_padding` / `with_radius` 提供链式覆盖。

### 1.2 Role → 槽位

`Role` 是开放的语义字符串，无障碍读屏器按它判断控件类型；主题只有 8 个槽位，
因此 `Theme::slot_index` / `Theme::slot` 做一层**别名映射**，使控件上报真实语义
角色而仍使用既有视觉槽：

| 语义角色 | 视觉槽位 |
|---|---|
| `switch` / `slider` / `checkbox` / `tab` / `radio_group` | `button` |
| `alert` / `group` / `status` / `progress` / `menu` / `splitter` / `tab_list` / `tooltip` | `panel` |
| `table` / `tree` / `tree_item` / `row` / `cell` / `grid_cell` / `column_header` / `menu_bar` / `listbox` | `list` |
| `combobox` / `number_input` | `text_input` |
| `option` | `list_item` |

未知角色回退到 `panel`（槽位 0），不 panic。运行期可按实例的槽位名表解析，
因此主题可重命名槽位而不依赖编译期常量表。

### 1.3 内建主题

- `Theme::DARK`（默认）、`Theme::LIGHT`、`Theme::HIGH_CONTRAST`；
- 模块级 `y901_ui::theme::LIGHT` / `HIGH_CONTRAST` 与 `DARK_THEME` 静态值；
- `Theme::variant()` 返回 `ThemeVariant::{Dark, Light, HighContrast}`；
  `is_high_contrast()` 用于诊断。
- 语义色助手：`muted_text_color()`、`divider_color()`、`info_color()`、
  `success_color()`、`warning_color()`、`error_color()`；高对比主题提高文本与
  禁用态可读性，并加粗边框/焦点环。
- 文本选区/光标色：暗色主题使用蓝灰选区与近白光标；浅色主题显式覆盖为
  浅底可见的蓝色选区与深蓝光标（不再沿用暗色默认值）；高对比主题使用
  不透明蓝选区与黄色光标。所有 `Style::selection`/`Style::caret` 均可通过
  `with_role_style` / `with_slot_style` 自定义。

主题不是“颜色常量集合”：组件通过 `ctx.theme().style(role, state)` 读取对应格，
不硬编码颜色。

## 2. 令牌（ThemeTokens）

`ThemeTokens` 汇总设计令牌，均为复制值：

| 令牌 | 字段 |
|---|---|
| `SpacingTokens` | `xs`/`sm`/`md`/`lg`/`xl`（默认 4/8/12/16/24） |
| `RadiusTokens` | `sm`/`md`/`lg`（默认 2/4/8） |
| `BorderTokens` | `width`/`emphasis`（默认 1/2，高对比 2/3） |
| `ShadowTokens` | `offset_y`/`blur`/`alpha`（高对比为 0） |
| `ControlMetrics` | `height`/`padding_x`/`padding_y`/`gap`/`icon_size` |
| `FocusRing` | `width`/`offset`/`color` |
| `TypographyTokens` | `body_size`/`label_size`/`caption_size`/`line_height` |
| `disabled_opacity` | 0..=1，`disabled_alpha()` 夹取 |

`ThemeTokens::DEFAULT` 与 `ThemeTokens::HIGH_CONTRAST` 是内建常数。通过
`Theme::with_tokens(tokens)` 返回新主题，不修改原值。

**采用边界**：控制配色仍走 8×5 的 `Style` 表；`ThemeTokens` 是公开设计令牌
契约。下表是按当前源码静态核对的实际采用情况（✓ 表示该控件读取并用于几何/
绘制；空白表示仍以 `Style` 表或控件自身常量为准）：

| 模块 | Spacing | Radius | Border | Control | Disabled | FocusRing | Typography |
|---|---|---|---|---|---|---|---|
| Button | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| Checkbox | | ✓ | ✓ | ✓ | ✓ | ✓ | |
| ComboBox | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| CommandPalette | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| DatePicker | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| ListView | ✓ | ✓ | ✓ | | ✓ | ✓ | |
| NumberInput | | ✓ | ✓ | ✓ | ✓ | ✓ | |
| Dialog / Menu | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| RadioGroup | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| Slider | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | |
| Switch | ✓ | ✓ | | ✓ | ✓ | ✓ | |
| TextInput / TextArea | | ✓ | ✓ | ✓ | ✓ | ✓ | |
| TreeView | ✓ | | | ✓ | ✓ | ✓ | |
| Table | ✓ | | ✓ | ✓ | ✓ | ✓ | |
| MenuBar | | ✓ | | ✓ | | ✓ | |
| Accordion | ✓ | | ✓ | | ✓ | ✓ | |
| Toast | ✓ | ✓ | ✓ | ✓ | | ✓ | |
| Alert | ✓ | ✓ | | ✓ | ✓ | ✓ | |
| Tooltip | ✓ | ✓ | ✓ | ✓ | | | |
| StatusBar | ✓ | | ✓ | | | | |
| ProgressBar | | | | ✓ | | | |
| Badge | ✓ | | | | | | |
| Popover | | ✓ | ✓ | | ✓ | ✓ | |
| EmptyState / ErrorState | | | ✓ | | ✓ | ✓ | |
| ContextMenu | | ✓ | | | | ✓ | |
| RichText | | | | ✓ | | | |
| Tabs | | ✓ | ✓ | ✓ | ✓ | ✓ | |
| SplitView | | ✓ | | | ✓ | ✓ | |
| DockLayout | | ✓ | | | ✓ | ✓ | |
| ScrollView | | | | | ✓ | ✓ | |

这带来默认几何的规范化变化（DatePicker 内边距 10→12、图标预留 34→32、圆角
5→4；NumberInput 圆角 0→4），并让上述控件键盘聚焦时出现焦点环。`Label`
等仍以各自的常量与 `Style` 表为主，不应假定所有控件已消费每一个字段；
`StatusBar` 的圆角来自显式 `WidgetStyle`，不是 `RadiusTokens`。新增采用应同步
更新本表。少数 ✓ 只覆盖该组中的一项（例如 SplitView/DockLayout 读取
`radius.sm` 仅用于焦点环圆角）；本表表示
“源码确实读取了该组令牌”，不表示该组所有视觉参数都已令牌化。

**投影（`ShadowTokens`）**：`Menu`、`Dialog`、`CommandPalette`、`Tooltip`、
`ComboList` 与 `Calendar` 在面板背景之前经 crate 私有的
`style::paint_popup_shadow` 绘制主题投影，并读取同一令牌组：`shadow.blur` 按
CSS box-shadow 习惯换算为高斯标准差 `sigma = blur / 2`，`offset_y` 与
`sigma` 随 `ctx.scale()` 缩放；高对比主题 `alpha == 0` 时不绘制任何投影。
这些弹出面板的 `Widget::ink_overflow` 返回 `|offset_y| + ceil(3 * sigma)` 与
Typography 墨迹外扩的较大值，保证局部重绘覆盖高斯 halo（`ceil(3σ)` 与图层模糊
截断半径一致）。支持 `LayerSpec::gaussian_blur` 的后端走精确卷积，旧后端由
`fill_gaussian_shadow` 默认实现兜底；真实 GPU 像素验收仍为 **NOT VERIFIED**。

**焦点环（`focus_ring`）**：`width`、`offset`、`color` 三个字段已由内建控件实际
消费——Button、Checkbox、ComboBox、CommandPalette、DatePicker、NumberInput、
RadioGroup、Slider、Switch、TextInput、TextArea、ListView、TreeView、Table、
Accordion 头部、MenuBar 项、Menu 行、Toast 动作按钮、Tabs 活动页签、Alert
关闭按钮、SplitView 分隔条、DockLayout 活动分隔条、ScrollView 视口、
ContextMenu 宿主、Popover 宿主以及 EmptyState / ErrorState 操作按钮统一经
`crate::style::paint_focus_ring`（crate 私有）绘制：宽度与间距按
`ctx.scale()` 换算到物理像素，`offset` 用于把环**向内**收缩，避免被父级滚动视口
或格子裁剪切掉；高对比主题因此会得到更宽的黄色焦点环。焦点环只在
`:focus-visible`（键盘/程序化聚焦）时出现，指针点击聚焦不画。

`WidgetStyle` 显式注入后接管容器表面：`bg` / `bg_to` 覆盖背景，`radius`
决定圆角（`0` 为直角），`border` 设置时绘制自定义描边；未设置 `bg` 时仍回退
主题底色，未设置 `focus_border` 时仍保留主题焦点环。Button、TextInput、
ComboBox 与 Table 的渲染测试直接断言这些组合路径。

文本控件默认前景色与内容派生色（P10 硬化）：

- `TextLabel` 未显式调用 `.color(..)` / `set_color` 时读取
  `Role::TEXT, State::Normal` 的前景色；显式颜色始终优先。
- `TextInput` / `TextArea` 未显式调用 `.style(..)` 时正文前景色跟随当前
  `TEXT_INPUT` 状态（Normal/Focused/Disabled）；显式 `.style(..)` 仍优先。
- `TextInput` / `TextArea` / `NumberInput` 的文本选区与光标直接消费当前状态
  `Style::selection` / `Style::caret`；不存在独立的
  `selection_color`/`caret_color` 公开覆盖入口。
- `TextInput` / `TextArea` 占位提示使用 `muted_text_color()`；IME 预编辑
  默认下划线使用当前主题 `TEXT_INPUT, Focused` 的 `caret` 色，错误下划线使用
  `error_color()`。
- `TextArea` 行号槽底色使用 `Role::PANEL, State::Normal` 背景，行号文字使用
  `muted_text_color()`，分隔线使用 `divider_color()`。
- `Menu` 面板边框使用 `divider_color()`；Dialog 等面板继续使用同一派生色。

其余令牌：

- `ShadowTokens` 已由 `Menu` / `Dialog` / `CommandPalette` / `Tooltip` /
  `ComboList` / `Calendar` 的弹出面板消费，其余控件仍不绘制主题投影；
- `TypographyTokens` 是字体刻度契约，实际字体族/字号由 `FontConfig` /
  `TypographyStyle` 决定，当前只有 CommandPalette 在布局时直接读取；
- `disabled_opacity` 通过 `disabled_alpha()` 暴露，已由表中 Disabled 列为 ✓
  的控件用于整体弱化；其余控件仍按 `State::Disabled` 配色处理。

## 3. 主题解析与系统偏好

### 3.1 ThemeMode 与 resolve

`ThemeMode`：

- `Dark`（默认）、`Light`、`HighContrast`；
- `System`：由调用方传入 `SystemTheme { dark, high_contrast }`；

`Theme::resolve(mode, system)`：

1. `Dark` / `Light` / `HighContrast` 直接返回对应内建主题；
2. `System` 在 `system.high_contrast` 为真时返回 `HIGH_CONTRAST`；
   否则 `system.dark` 为真返回 `DARK`，否则返回 `LIGHT`。

`SystemTheme` 提供 `LIGHT`、`DARK`、`HIGH_CONTRAST` 常量。

### 3.2 平台快照

`y901::system_theme()`（经 `y901-shell` 分发到后端）返回当前快照：

| 平台 | 读取来源 | 失败/缺省 |
|---|---|---|
| Windows | 注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme` 与 `SystemParametersInfo(SPI_GETHIGHCONTRAST)` | 读取失败按浅色、非高对比度 |
| Linux/X11 | `Y901_SYSTEM_THEME`（`dark`/`light`/`high-contrast`）优先，其次 `GTK_THEME`（如 `Adwaita:dark`、`HighContrast`） | 无法判定按浅色 |
| Web/WASM | `prefers-color-scheme: dark` 与 `forced-colors: active` 媒体查询 | 无 `window`/查询不可用按浅色 |

这些都是 `system_theme()` 的一次性快照：不注册 OS 回调，也不监听浏览器媒体查询
变化。手动调用适合“只在启动时取一次”或应用自定义的刷新策略；需要框架自动
跟随系统时使用下一节的 opt-in 模式。

### 3.3 实时跟随（opt-in）

```rust
use y901::ui::theme::ThemeMode;

let options = y901::Options::new("App", 800, 600)
    .theme_mode(ThemeMode::System);
```

`Options::theme_mode(ThemeMode::System)` 在 `0.16.0` 中提供以下语义：

1. **启动**：后端读取当前系统快照并解析内置 `LIGHT` / `DARK` /
   `HIGH_CONTRAST` 主题；
2. **运行期**：平台检测到变化后自动解析并调用 `WindowBackend::set_theme`，
   运行时随即 `invalidate_all()`；
3. **通知**：应用若实现了 `Host::on_system_theme_changed`，会在主题成功应用后
   收到新主题（默认空实现）；
4. **优先级**：同一帧内 `Host::take_theme_request` 的显式请求优先于自动更新；
   自动更新仍会被取走，避免下一帧反过来覆盖用户选择；显式主题一旦成功应用，
   runtime 会永久停用该窗口的自动系统跟随（`WindowBackend::suppress_system_theme_updates`），
   后续系统变化不会再覆盖应用选择的固定或自定义主题；
5. **互斥**：`.theme(..)` 与 `.theme_mode(..)` 后写者生效。固定主题不会跟随
   系统；`ThemeMode::Dark/Light/HighContrast` 是静态模式，只有 `System` 监听
   平台变化。

平台信号：

| 平台 | 实时信号 | 说明 |
|---|---|---|
| Windows | `WM_SETTINGCHANGE`（`"ImmersiveColorSet"` / `"HighContrast"`）、`WM_SYSCOLORCHANGE`、`WM_THEMECHANGED` | 消息回调只置位；窗口主题阶段查询注册表与 `SPI_GETHIGHCONTRAST` 后决定是否切换 |
| Linux/X11 | XSettings `Gtk/ThemeName` / `Net/ThemeName` | 与 DPI 相同的 1 秒轮询（`Y901_X11_THEME_POLL_MS` 可调）；`Y901_SYSTEM_THEME` / `GTK_THEME` 是显式覆盖，设置后不再跟随桌面变化 |
| Web/WASM | `prefers-color-scheme` 与 `forced-colors` 的 `change` 事件 | 回调只置位；下一帧重新查询并解析 |

**边界**：自动跟随只使用内置主题。自定义主题（品牌色、暗色变体等）不参与自动
切换；应用可以监听平台事件后自行派生主题并通过 `Cx::set_theme` /
`Host::take_theme_request` 更新。X11 的轮询是尽力而为：没有 XSettings manager
（例如裸 Xvfb）时不会产生变化信号；第一次查询前的主题来自启动快照。

## 4. 启动与运行时切换

### 4.1 启动

- `Options::theme(Option<Theme>)`：默认 `None`，平台层使用 `Theme::DARK`；
- 想**只按启动时**的系统偏好选主题：

```rust
use y901::ui::theme::{Theme, ThemeMode};

let theme = Theme::resolve(ThemeMode::System, y901::system_theme());
let options = Options::new("App", 800, 600).theme(Some(theme));
```

- 想**持续跟随**系统变化：`Options::new(..).theme_mode(ThemeMode::System)`，
  不需要手动解析，也不要再用 `.theme(..)` 覆盖（后写者会关闭跟随）。

### 4.2 运行时

主题切换走 `Host` 请求通道（`y901-runtime/src/lib.rs`）：

1. 应用设置请求：声明式应用使用 `Cx::set_theme(theme)`；retained-mode 可覆盖
   `Host::take_theme_request()`；后写覆盖前写；
2. 运行时在帧步骤中调用 `host.take_theme_request()`，再调用
   `WindowBackend::set_theme(theme)`；
3. 成功后在**本帧布局之前**执行 `tree.invalidate_all()` 并请求重排，使新主题的
   `ThemeTokens` 立即参与控件度量与几何；失败只记录错误，不 panic；
4. 后端把主题保存在自身并传给 `RenderCtx::theme()`。

`Cx::set_theme` 本身不重建视图、不发送消息，只在下一帧生效；若主题切换还需要
改变布局尺寸，控件应从 `TextMetrics::theme_tokens()` 读取令牌并据此测量。布局
缓存的度量身份包含 `ThemeTokens` 数值字段的精确位模式，因此真实后端在主题
切换后不会命中旧尺寸；忽略 `theme_tokens()` 的自定义后端仍应自行失效缓存。

### 4.3 自定义主题

- 以 `Theme::DARK`/`LIGHT` 为基底，用 `with_role_style(role, state, style)` 覆盖
  对应槽位；`State::Selected` 会被忽略（仍走派生规则），请覆盖 `Normal`/`Pressed`；
- `with_slot_style(slot, state, style)` 按槽位下标覆盖，越界下标安全忽略；
- `with_tokens(tokens)` 替换设计令牌；
- 不支持的“第 9 个槽位”会折叠到 `panel`；需要独立视觉角色时优先扩展现有
  槽位映射而不是假定主题有无限槽位。

## 5. 与控件、无障碍和 Web 的关系

- 控件通过 `RenderCtx::theme()` 获取当前主题；焦点可见性遵循
  `FocusSource::shows_focus_ring()`，指针点击聚焦不显示键盘焦点环。
- 焦点环的宽度/间距/颜色来自 `ThemeTokens::focus_ring`；内建 Button、
  Checkbox、ComboBox、CommandPalette、DatePicker、NumberInput、RadioGroup、
  Slider、Switch、TextInput、TextArea、ListView、TreeView、Table、Accordion
  头部、MenuBar 项、Menu 行与 Toast 动作按钮已接入（见 §2 采用矩阵），
  自定义控件可调用同样的令牌绘制自己的环。
- 文本选区/光标色来自 `Style::selection` 与 `Style::caret`，已由
  TextInput、TextArea 与 NumberInput 直接消费；`widget_style` 只接管容器
  表面（背景/圆角/描边/焦点边框），不覆盖文本选区或光标色。
- 高对比/强制色彩是主题系统的一部分，但屏幕阅读器实际呈现仍取决于平台适配器；
  Web 的 ARIA 镜像与主题色无关。
- 主题不提供图标资源、壁纸、字体族切换或全局样式表；字体由 `FontConfig` /
  `TypographyStyle` 管理。

## 6. 应用级系统能力评估（P10）

P10 同时评估了应用级资源与国际化能力；本轮**不扩大**公开 API 或依赖，
而是确认现有边界并记录后续设计入口：

| 能力 | 当前实现 / 边界 | 结论 |
|---|---|---|
| Icon system | 无通用矢量/字体图标注册表；DatePicker 等仅使用控件内部几何绘制（如日历图标，不是公开图标库） | 暂不实现；未来需要独立资源与缩放/主题着色设计 |
| Image resources | `Image` 已支持 RGBA/PNG（RGBA/RGB）纯 Rust 解码、`TextureId` 与引用计数生命周期；无 JPEG/WebP/GIF/SVG 或图片缓存淘汰 | 已满足基础图片资源；其余格式与缓存策略留给应用或后续阶段 |
| Resource bundles | 无打包/热更新/虚拟资源文件系统；应用自行负责资源来源与生命周期 | 暂不实现；需要避免把运行时资源格式冻结进 0.x 公共 API |
| Localization | 无自动翻译查找或语言切换运行时；SSR/应用层自行提供字符串；控件提供显式 placeholder/文案覆盖 | 保持应用负责；见 [I18N.md](I18N.md) |
| Number/date formatting | `NumberInput::decimal_separator` 只支持显式 `.`/`,`；`DatePicker::text(DatePickerText)` 支持月份/星期/导航文案覆盖；无 locale-aware 分组、货币、百分比、时区/历法 | 保持显式配置；不引入 ICU/locale 表 |
| Internationalization | shaping/Bidi/字素/断行与文本方向已覆盖；无 ICU 消息格式、复数规则、排序规则或语言检测 | 文本层可承载多语言；完整 i18n 运行时明确未实现 |

对应资源与文本边界细节见 [RESOURCES.md](RESOURCES.md) 与 [I18N.md](I18N.md)。
主题侧不接管字体族切换或图片资源；深色/浅色/高对比/自定义与运行时切换
已在 §3–§4 与控件渲染测试中覆盖。

## 7. 已知限制

- 实时跟随是 opt-in 且只覆盖内置主题；X11 依赖 1 秒 XSettings 轮询与桌面
  设置管理器，Win32/Web 由窗口/浏览器事件驱动；
- 无主题序列化/反序列化格式（主题是 Rust 值）；
- 焦点环令牌已覆盖 §2 列出的内建控件；间距/圆角/边框/阴影/控件度量/禁用不透明度
  尚未统一覆盖所有内建控件，具体以 §2 采用矩阵与投影说明为准；
- 图标系统、资源包、locale-aware 数字/日期格式与完整国际化运行时未实现，
  评估边界见 §6；
- 真实 Windows 高对比模式、Narrator 与浏览器强制色彩验收为 **NOT VERIFIED**；
- 没有 macOS 后端；原生 Wayland 实验性后端没有跨 compositor 的系统主题协议，
  因此不做对应系统主题探测。

## 8. 测试与验证

| 范围 | 位置 |
|---|---|
| 槽位映射一致性、未知角色回退、重命名槽位 | `crates/y901-ui/src/theme.rs` `tests` |
| Selected 派生、高对比可读性、`resolve` | `crates/y901-ui/src/theme.rs` |
| 浅色/高对比选区与光标色、自定义角色样式覆盖 | `crates/y901-ui/src/theme.rs` |
| 文本控件主题取色（正文/占位/选区/光标/预编辑/行号槽/菜单边框） | `y901-widgets` 的 `text_input`/`text_area`/`number_input`/`overlay`/`label` `tests` |
| 系统主题快照映射 | Win32 `runtime.rs`、X11 `lib.rs`、Web `lib.rs` 的 `system_theme*` 测试 |
| 实时跟随门控与去重 | `y901-runtime` 的 `Options`/`frame_step` 测试；Win32 `system_theme_tests`、X11 XSettings 解析与轮询、Web 媒体查询测试 |
| 应用层主题请求 | `crates/y901/src/app/tests.rs`（`set_theme` 不触发重建） |

```powershell
cargo test -p y901-ui --lib theme
cargo test -p y901-widgets --lib render_uses_theme
cargo test -p y901-widgets --lib default_color_follows_theme_unless_explicit
cargo test -p y901-widgets --lib menu_border_follows_theme_divider_color
cargo test -p y901-widgets --lib render_selection_and_caret_follow_theme_styles
cargo test -p y901-backend-win32 --lib system_theme
cargo test -p y901-backend-x11 --lib system_theme
cargo test -p y901-backend-web --lib system_theme
cargo test -p y901-runtime --lib theme
```

相关文档：[LAYOUT.md](LAYOUT.md)、[FRAMEWORK.md](FRAMEWORK.md)、
[COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)、[APP_LAYER.md](APP_LAYER.md)、
[ACCESSIBILITY.md](ACCESSIBILITY.md)、[TROUBLESHOOTING.md](TROUBLESHOOTING.md)。
