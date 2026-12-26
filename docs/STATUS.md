# 项目状态

## 当前版本

- Workspace 版本：`0.16.0`（**未发布候选**；尚未创建 tag 或上传 crates.io）。
- crates.io 最新已发布：`0.15.0`（12/12 crate，2026-12-20）；上一版为 `0.14.0`。
  `0.15.0` 的发布说明、迁移指南
  和发布清单在 [RELEASE_NOTES_v0.15.0.md](RELEASE_NOTES_v0.15.0.md)、
  [MIGRATION_0.15.md](MIGRATION_0.15.md) 与 [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)。
- `0.16.0` 候选说明与迁移指南见
  [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md) 与
  [MIGRATION_0.16.md](MIGRATION_0.16.md)。
- 当前 `main` 是 `0.16.0` 发布候选工作树（变更见
  [CHANGELOG.md](../CHANGELOG.md) 的 `Unreleased` 段）；版本号已统一提升，但在
  tag 与上传完成前仍未发布，不能把候选能力误认为已发布 `0.15.0` 的 API。
- 默认 feature 全部为空；可选能力通过显式 feature 开启，详见
  [FEATURES.md](FEATURES.md) 与 [COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)。
- `y901::app` 是实验性声明式应用层 v1：能力已实现，但尚未承诺 1.0 API 稳定性；
  0.x 期间破坏性变更仍可能发生并需要迁移说明。详见
  [API_STABILITY.md](API_STABILITY.md) 与 [APP_LAYER.md](APP_LAYER.md)。

## 当前实现范围

- **字体与文本**：`FontContext`/`FontCatalog`/`ResolvedFaceId`/`FaceSlot`、
  `FontResourceId`、TTC/CFF OTC face index、显式字体 registry、Win32
  DirectWrite 与 Linux fontdb 系统字体 locator 的生产目录接入（只加载请求字族
  与策略回退字族，失败回退旧路径）、shaping（rustybuzz + Unicode Bidi）、私有
  multi-fragment mapping 校验、structured missing-glyph diagnostics、
  Soft/Win32 shaped 路径的 fallback resolver；P2.6 核心新增受限
  `FontLanguage`、`FontPolicy` exact/parent 语言 fallback，语言已进入
  `FontSelectionRequest`、rustybuzz language system 与 shaped/fallback/sequence
  cache identity，并由固定 `Y901Locale-test.ttf` 的 `TRK locl` glyph 替换测试
  验证；`TextLabel::typography`、`Button`/`Checkbox`/`RadioGroup` 与
  `TextInput`/`SearchField`/`TextArea` 的 `.typography(TypographyStyle)` 已
  opt-in 走 styled 度量/绘制 hook（含行高、ink overflow、光标/选区几何与
  IME preedit）；`Badge`、`ProgressBar`、`Tabs`、`Tooltip`/`TooltipHost`、
  `Alert`、`EmptyState`、`ErrorState`、`StatusBar`、`FormField`、`ComboBox`、
  `MenuBar`、`ContextMenu`、`Menu`、`Dialog`、`NumberInput`、`TreeView`、
  `Table`、`ListView`、`Accordion`、`DatePicker`、`ToastQueue`、`CommandPalette` 与
  `RichText`/`StyledText` 也已提供 opt-in `.typography(TypographyStyle)`；
  `RichText` 按 span 把显式加粗/斜体/字号覆盖到基础样式并保持跨 span 折行。
  弹出 `ComboList`/`Calendar`/`Menu`/`Tooltip` 继承所属样式，并针对性验证
  Soft/GPU/Win32 的逐调用语言 shaping（缓存隔离、精确 glyph id 与绘制实例）。
  未设置样式时 legacy 路径维持不变；`Table` 的表头、单元格、编辑缓冲、
  预编辑与验证错误文字已接入该 styled 模型，行高与表头随 styled 行高增长，
  命中、布局、光标与绘制共用同一几何；`ListView` 也提供 opt-in
  `.typography(TypographyStyle)`：`from_strings` 走 styled 度量/绘制并让行高随
  styled 行高增长，自定义 painter 仍自行用 styled hooks 绘制行内容（行几何同样
  按 styled 行高增长）；其余未 opt-in 调用点的自动语言请求传播与 X11 真实
  styled 运行验收仍未完成。
  显式 bytes 路径的 variable-font
  `VariationKey` 已统一应用到 metrics、advance、shaping 与 rasterization，
  未知轴/越界值 fail closed；Web 显式字体注册表已支持 variation 实例注册/替换，
  Win32 DirectWrite 与 Linux fontdb locator 会把已验证 variable font 的 `fvar`
  命名实例展开进 catalog（共享资源/face index、独立 `ResolvedFaceId`，按
  `wght`/`wdth`/`ital`/`slnt` 投影 weight/stretch/style；DirectWrite 的每实例
  字体对象按物理 face 合并），并由 `NotoSansVar-test.ttf` 的 locator 单测验证
  精确实例与 HVAR；真实系统 variable font 运行验收仍为 **NOT VERIFIED**。Win32
  `WM_FONTCHANGE` 与 Linux/X11
  系统字体热刷新路径已实现（Win32 去抖/有界重试并保留失败旧后端；X11 结构化
  签名轮询、尺寸/主题/缩放校验后原子替换）；X11 真机运行验收仍为
  **NOT VERIFIED**。X11 运行期 `set_font` 与 `Host::take_font_request` 的
  `after_frame` 消费路径已实现，失败保持旧后端。
- **Typography 与输入**：`y901-ui::typography`、比例/等宽文本引擎、caret/
  selection/IME、`TextBuffer`、`TextInput`/`TextArea` 的 shaped 光标与折行；
  `Word`/`Character`/`NoWrap` 三种折行策略、行尾空白一致的装饰线（下划线/
  删除线）、`TextLabel` 的 opt-in `typography` styled 度量/绘制、max_lines/
  省略号/对齐/首行缩进/段间距/段落方向/
  控件级裁剪、`TextAlign::Justify`（LTR/RTL/CJK/mixed-bidi 定向测试，
  visual caret stops 驱动跨 run 空白边界），以及
  TextArea 的字面制表位对齐（制表符分段仍保留真实 shaping 与分段内 Bidi
  视觉 run，命中/选区/折行/绘制共用同一几何）；TextArea 的线性选区与矩形选区
  均在视口裁剪后取填充矩形的非重叠几何并集，跨行、RTL 换行高亮与混合 Bidi
  多段选区每一点只混合一次。公开
  `y901_ui::Composition` 已用于 `TextInput`/`TextArea` 的 preedit，保存文本与
  可选的 UAX #29 吸附选区/光标偏移；Win32 `GCS_CURSORPOS` 与 X11 IBus
  `cursor_pos` 已通过 `RawEvent::ImePreedit` / `UiEvent::ComposeSnapshot`
  填充 UTF-8 字节偏移，`TextInput`/`TextArea` 用 preedit 光标定位候选窗和
  绘制 caret，并在单行换行归一化时重映射偏移；Web `compositionupdate` 在 DOM
  组合串于当前代理值中唯一可定位且选区合法时也发出结构化快照，歧义/越界或
  代理对半偏移退回文本-only。`Composition::set_with_metadata` 与
  `attributes()`/`clauses()` 进一步携带规范化 UTF-8 属性/子句区间：Win32
  解析 `GCS_COMPATTR`/`GCS_COMPCLAUSE`（含代理对与子句边界），X11 IBus 解析
  `IBusAttrList` 下划线/错误与前景/背景色，未知或畸形区间保守丢弃；TextInput
  在单行分隔符归一化时重映射区间，TextInput/TextArea 状态快照保留完整
  `Composition`；两个控件已按属性分段绘制覆盖层：背景填充、前景色剪辑重绘、
  错误/强调/已转换下划线、RTL 视觉顺序与密码显示串偏移重映射，且不重新 shaping
  或改变正文。Web 无属性来源，不伪造区间。空快照会清除预编辑与待处理候选窗
  请求。IME
  `preedit`（含光标/选区元数据）会随控件状态快照迁移并按新几何重算候选锚点。
  旧 `RawEvent::Ime`/`UiEvent::Compose` 仍保持文本兼容；
  `TextInput`/`TextArea`/`Table`/`CommandPalette` 已提供控制级只读
  `TextStoreSnapshot` / `TextStoreRevision`、完整 `Widget::ime_caret_rect()` 与有界只读
  `Widget::ime_text_store_snapshot()`；X11 IBus 已声明 `SURROUNDING_TEXT` 能力
  并通过 `SetSurroundingText` 提交字符索引上下文，实验性 Wayland
  `zwp_text_input_v3` 已在同一 `enable` commit 中提交 UTF-8 字节索引的
  surrounding-text 与 change cause（组合态保护、焦点切换清理）；两者在锚点
  与焦点控件完整 caret 矩形底边匹配时分别通过 `SetCursorLocation` /
  `set_cursor_rectangle` 投影完整矩形（Wayland 按 scale 换算逻辑坐标），否则
  保留 1×1 锚点。Win32 TSF
  文本服务 / 平台 TextStore 仍未接入，真实平台输入法验收仍未完成
  （**NOT VERIFIED**）。`TextBuffer` 的按词移动、双击选词与按词删除采用
  UAX #29 词段边界（CJK 逐字词、缩写、小数数值均按 UAX 分段；连续分隔段
  合并跨越），所有结果吸附到扩展字素簇边界，不做语言相关词典分词。真实
  Typography 后端的严格
  shaped 结构失败已在布局、Soft/GPU/Win32 绘制与度量、TextInput/TextArea、
  RichText 与 Table 中 fail closed，不静默回退 legacy cell 路径；legacy 引擎
  与测试替身的兼容回退仍保留。真实平台设备与输入法验收仍未完成。
- **UI、布局与 Runtime**：Flex/Grid/Wrap/Stack、布局缓存、默认竖向并支持显式
  水平轴的 `ScrollView`（二维偏移、双滚动条、DPI 几何与边界滚动链）、焦点/
  事件路由/指针捕获/模态、`y901::app`（消息、命令、任务、多窗口 session）与
  可保存控件状态；控件提供显式的本地化文案/小数分隔符配置：`ComboBox::placeholder`、
  `NumberInput::decimal_separator`（`'.'`/`','`，默认保持 ASCII `.`）与
  `DatePicker::text(DatePickerText)`（月份标题模板、星期与导航标签；默认中文不变），
  不包含自动 locale 检测或翻译运行时；声明式 `Element` 已转发 Typography、
  placeholder、小数分隔符、折行、禁用与水平/粘底滚动属性，并提供
  `search_field` 工厂；`AppHost::try_new*`
  以 `AppError` 返回初始化契约错误，运行期重建失败保留旧树并可通过
  `take_error()` 观察，`AppHost::new*` 保留兼容 panic 外壳；无弹层状态与组合
  工厂 `badge` / `badge_dot` / `alert` / `empty_state` / `error_state` /
  `form_field` / `status_bar` 已提供实验性声明式入口；多数表单、数据、
  浮层与导航控件已消费 `ThemeTokens`
  （完整采用矩阵见 [THEME.md](THEME.md) §2，默认几何有规范化变化），并统一
  硬化了指针按压-捕获-同目标释放生命周期、`:focus-visible` 焦点环、禁用语义
  抑制与窄布局可见范围裁剪（Accordion/Alert/Badge/StatusBar/Toast/MenuBar/
  ContextMenu/Menu/DatePicker）。
- **Renderer 与平台**：SoftBackend、共享 GPU 场景录制、D3D11/EGL-GLES3/WebGL2
  上屏、离屏图层隔离与组透明度（Soft 参考实现与共享 GPU 场景/各 GPU 后端执行
  路径；最大 8 层、按 depth 复用视口等大预乘目标；生产控件未调用 `push_layer`，
  真实 GPU 像素验收仍为 **NOT VERIFIED**）、圆角 SDF 描边/渐变、线性/径向/锥形
  渐变与线性衰减外/内阴影图元（`fill_shadow` / `fill_inner_shadow`；非高斯模糊，
  无 spread；径向/锥形与内阴影真实 GPU 视觉验收仍为 **NOT VERIFIED**）、device
  / resource lifecycle（D3D11 资源创建保留原始 HRESULT、重建保留 `TextureId`
  并以 `force_full` 重绘/恢复图片，失败不发布半成品；X11 与 Web 的持久
  `GpuScene` 跨后端重建保留；WebGL2 资源代次与一次性图片重传；`FontEngine`
  驱逐精确清理 L0/mip 脏区、`clear_atlas` 产出一次性整张 reset；真实
  D3D11/WARP/EGL/WebGL 上下文丢失与像素恢复验收仍为 **NOT VERIFIED**）、
  Web release 体积门禁；
  实验性 `y901-backend-wayland`（`xdg-shell` + `wl_shm` + 基础 `wl_seat` +
  `wl_pointer`/`wl_keyboard`/`wl_touch` 统一指针输入、机会式
  `wp_cursor_shape_v1`（不可用时回退 `wl_pointer.set_cursor` 的 Xcursor/内置
  形状）指针光标、UTF-8 文本剪贴板与 `wp_presentation` 反馈诊断，以及
  `wayland,a11y` 下的实验性主窗口 AT-SPI，opt-in Linux feature）。
- **Win32 触控/笔输入**：`WM_POINTER*` 将 `PT_TOUCH`/`PT_PEN` 映射到统一
  `RawEvent::Pointer*`（接触/移动/抬起/取消、多指独立身份、捕获丢失、弹层
  owner 客户区坐标、失活/弹层销毁取消、笔悬停移动与离开清理、次键一致映射）；
  不启用 `EnableMouseInPointer`，传统鼠标捕获/滚轮路径保持独立。真实触控屏/
  手写笔、压力/倾斜/橡皮擦、手掌拒绝、Raw Input 与 Windows Ink 手势未验收
  （**NOT VERIFIED**）。
- **Wayland 触摸输入（实验性）**：`wl_seat` 的 touch capability 会创建
  `wl_touch`，将 down/motion/up/cancel 映射到统一 `RawEvent::Pointer*`
  （`PointerKind::Touch`、左键、非零 `PointerId(raw_id + 1)`、当前修饰键与
  按 scale 换算的物理坐标）；多触点独立跟踪，拒绝重复 down、未配对事件、
  错误 surface 与非法坐标，cancel 按稳定 ID 顺序逐个取消并释放活动 ID。
  单测覆盖精确事件序列、ID 复用、多触点隔离与取消顺序；真实触摸屏/compositor
  注入、多指手势协调、手掌拒绝、压力/shape/orientation 与真机热插拔未验收
  （**NOT VERIFIED**）。
- **X11 触控输入（XInput2 2.2+）**：创建主窗口时协商 `XInputExtension` 与
  XI2 2.2+，在 `XIAllMasterDevices` 上选择 `TouchBegin`/`TouchUpdate`/
  `TouchEnd`；触控事件解码为 FP1616 坐标与 effective 修饰键后映射到统一
  `RawEvent::Pointer*`（`PointerKind::Touch`、左键、按 master/slave/touch id
  跟踪并为每个活动触点分配独立非零 `PointerId`）。重复 Begin、未配对
  Update/End、非有限坐标、发往其他窗口的事件与早于主指针来源栅栏的序列均
  fail closed；窗口 UnmapNotify、外部失焦、指针 owner 切换/捕获丢失与连接
  终止时按稳定 `PointerId` 顺序取消活动触点。无 `XInputExtension` 或版本低于
  2.2 时自动降级到传统核心指针路径，公开 `X11Event` 与 `poll_events` 签名
  不变。真实触摸硬件/驱动手势、笔设备、`TouchOwnership`、多设备热插拔与
  原生弹层独立 XI2 未实现或未验收（**NOT VERIFIED**）。
- **平台系统集成**：Windows 原生文件对话框（打开文件、保存文件、选择目录，
  支持过滤器、多选、默认扩展名与覆盖确认）与 WinRT Toast 系统通知（标题、
  正文与可选 AppUserModelID）；其他平台返回显式不支持。
- **Web 多指针生命周期**：DOM 监听器按 `pointerId` 独立跟踪并捕获所有活动鼠标/
  触摸/笔指针，不再丢弃第二根手指；`pointercancel` 与 `lostpointercapture`
  统一转为 `PointerCancel`，窗口 blur 与页面隐藏会取消全部活动指针并释放捕获，
  canvas 显式设置 `touch-action: none`。纯状态机与指针合流单测覆盖多指针隔离、
  重复/过期事件抑制和稳定取消顺序；真实多指触摸、浏览器捕获与跨浏览器行为仍为
  **NOT VERIFIED**。
- **Web 浏览器交互验收（P8.5）**：`scripts/web-smoke.mjs --interaction` 在真实
  无头 Chrome/CDP 中验证语义焦点与隐藏输入代理、`Tab`/`Shift+Tab`、文本插入、
  `Ctrl+C`/`Ctrl+V`、`Ctrl+S`、`DPR=2` 的 canvas/renderer/tree 缩放与命中测试、
  窗口 blur 指针取消与 focus 恢复、`visibilitychange` suspend/resume、A11y 邮箱
  镜像/AXTree 同步、敏感密码 `type=password` 与 DOM/AXTree 脱敏，以及 paste
  桥接；`www/a11y-form.html` 不再静态导入 DevTools 专属探针，普通 `-A11y` bundle
  单独验证无探针也可启动。这些检查已接入 opt-in 平台冒烟工作流，但尚未在 GitHub
  托管 runner 上执行；真实硬件 GPU、上下文丢失恢复、真实系统 IME、物理输入、
  跨浏览器与真人读屏器仍为 **NOT VERIFIED**。
- **Accessibility 硬化与集成测试（P9）**：`Semantics::level` 统一按 1-based
  输入并转换为 AccessKit 0-based（ARIA `aria-level` 保持 1-based）；TreeView
  虚拟项导出 1-based `level` 并保留 0-based 兼容 prop；Table 编辑校验失败导出
  `invalid` 与错误 `description`。新增真实 `UiTree` → AccessKit/ARIA 集成测试，
  覆盖 TextInput/TextArea/Button/Checkbox/Radio/Select/List/TreeView/Table/
  Dialog/Menu 11 类控件、动态增删与值/焦点/选择/Live region 更新，以及
  AccessKit 动作回派（按钮、复选框、单选项、下拉选项、菜单项、对话框按钮、
  树项展开/折叠/选择、表格单元格选择）。Windows 真实 HWND 的 UIA 自动化冒烟
  已在当前源码上重新通过；Narrator/Orca/浏览器真人读屏器人工验收仍未执行
  （**NOT VERIFIED**），Linux AT-SPI 与 Web 桥未在本轮重跑，macOS
  `NSAccessibility` 未实现（按计划跳过）。
- **Theme 体系硬化（P10）**：固定 8×5 样式表、ThemeTokens、Light/Dark/
  HighContrast/System/Custom 与平台运行时主题切换已具备；本轮修正 Light
  主题沿用暗色选区/光标默认值的问题（浅色现在使用浅底可见的蓝色选区与深蓝
  光标）。`TextLabel`、`TextInput`、`TextArea` 默认正文前景色改为跟随主题
  （显式 `.color(..)` / `set_color` / `.style(..)` 始终优先）；TextInput/
  TextArea/NumberInput 的选区与光标消费当前状态 `Style::selection`/`caret`；
  占位提示使用 `muted_text_color()`，IME 预编辑下划线使用主题 caret 色，
  TextArea 行号槽使用主题 panel/muted/divider，Menu 面板边框使用
  `divider_color()`。新增跨 Dark/Light/HighContrast/自定义主题的最终渲染
  颜色断言。图标系统、资源包、locale-aware 数字/日期格式与完整 i18n 运行时
  经评估保持未实现边界（见 [THEME.md](THEME.md) §6、[I18N.md](I18N.md) 与
  [RESOURCES.md](RESOURCES.md)）；真实 Windows 高对比模式与浏览器强制色彩
  人工验收仍为 **NOT VERIFIED**。
- **API 稳定性与 SemVer 审计（P11）**：公开面分级、Stable/Experimental/
  Internal/`doc(hidden)`/Deprecated 状态与 0.x 兼容责任已覆盖当前 0.16.0
  候选；补齐 `TextLayoutReport*`（Experimental、layout-local）、`Clipboard`
  重导出、`TextEdit`/`TextStore`、`FontLanguageParseError`、`doc(hidden)`
  renderer 集成桥与 Web 后端公开项的分类。修正 SemVer 守卫在 0.x minor
  升级时被工具自动推导为 major change 并跳过全部 223 项 lint 的问题：脚本现以
  `--release-type patch` 逐 crate 执行严格检查并按 0.x/1.x 规则解释破坏项。
  相对 `v0.15.0` 实际检出 `y901-ui`、`y901-runtime`、
  `y901-backend-web`、`y901-widgets` 四个 crate 的破坏性 API 差异，全部已由
  0.16 minor 策略覆盖并记录在 [MIGRATION_0.16.md](MIGRATION_0.16.md) §3.5；
  其余 8 个既有 crate 通过，新增 `y901-backend-wayland` 无基线并单独记录。
  本轮未新增公共 API、依赖或默认 feature；0.16.0 仍为未发布候选。
- **跨平台验证收口（P12）**：在 0.16 候选工作树上完成 workspace library
  3159 passed / 0 failed / 4 ignored；integration/golden/robustness 测试、
  shaping/a11y/feature 矩阵、P12.5 fuzz smoke（3 passed）、benchmark smoke
  （15 项）、doctest（17 passed）、rustdoc、fmt、check、clippy 与 125 项
  feature graph 检查全部通过。WASM 全目标与 Web feature 矩阵、Linux/X11
  目标编译、Wayland compile-only、应用模板 native 与 wasm 检查均通过；真实
  平台硬件、GPU、IME、读屏器与托管 CI 运行仍未在本机执行（**NOT VERIFIED**）。
- **文档事实一致性（P13）**：修正安装/快速开始与架构文档中把已发布 `0.15.0`
  继续称作候选、缺少显式安装入口的问题，补充文档入口覆盖；文档链接检查覆盖
  111 个文件、629 条链接（542 local / 87 external），文档一致性检查通过。
  本阶段未修改公共 API、依赖或默认 feature。
- **正式发布准备与 Web 预算重设（P14）**：严格 SemVer 检查覆盖 12 个既有 crate
  × 223 checks，4 个确认破坏性差异的 crate 已记录在迁移说明，新 Wayland crate
  无基线；MSRV 1.92 一致；离线 `cargo deny` 四类检查通过，`cargo audit` 在
  1662 条 advisory、203 个依赖上报告 0 vulnerability（在线 DB 刷新受网络重置
  影响）；13/13 crate 打包校验与发布顺序/CI 工作流审计通过。Web release 构建
  默认启用 `LTO=fat` 与 `codegen-units=1`，四个 bundle 通过重设后的
  1.75 / 2.1 / 2.5 / 1.9 MiB 硬预算（实测 1,582,476 / 1,919,322 / 2,208,175 /
  1,678,258 B）。`0.16.0` 仍是未发布候选，托管 CI 与真实平台验收仍为
  **NOT VERIFIED**。
- **Accessibility**：AccessKit 语义映射、Win32 UIA、X11 AT-SPI、Web ARIA 隐藏
  镜像，以及同时启用 `wayland,a11y` 时的实验性 Wayland 主窗口 AT-SPI；
  敏感字段脱敏和主要适配器生命周期已加固。Windows 真实 HWND 的 UIA
  自动化冒烟覆盖按钮/复选框/文本/密码/滑块；Linux 私有 session bus 中的
  AT-SPI 树/动作冒烟覆盖同一控件集；Web 无头冒烟同时检查序列化 DOM 与 Chrome
  AXTree，并在交互后复查值/焦点更新与敏感脱敏；Narrator/Orca/真人读屏器验收
  仍未执行。
- **工程设施**：13 crate（12 个已发布 + 实验性 Wayland 后端）、MSRV 1.92、
  零 C 源码守卫、feature graph 守卫、架构
  白名单、文档链接审计、打包检查、集成/golden/鲁棒性测试、框架微基准与
  无头 Chrome Web dev 冒烟脚本（CPU 2D 与 WebGL2/SwiftShader、ARIA DOM/AXTree
  与 CDP 交互；本地/可用环境执行，不在 PR CI 必跑），以及独立的 P12.5
  确定性 fuzz smoke harness
  （真实 libFuzzer campaign 未在本机运行）和 opt-in 的平台冒烟工作流；后者
  尚未在 GitHub 托管 runner 上实际执行。

明确的实现边界：

- 控件行为硬化（press/capture/leave/capture-lost 取消、禁用动作抑制、可见范围
  裁剪与 DPI/主题令牌）由 `y901-widgets` 内联单测覆盖；真实平台硬件、输入法、
  屏幕阅读器与人工交互验收仍为 **NOT VERIFIED**。
- `crates/y901-render/src/text/mapping.rs` 是 shaping 内部私有校验基础设施，
  **不是公开 API**；完整跨平台 deterministic fallback 与真实设备验收尚未完成。
  CFF OTC face 0/1 已由 `Y901Cff-test.otc` 在 `FaceSlot`、shaping、
  rasterization 与 glyph cache 身份路径验证，但平台 locator 发现真实系统 CFF
  OTC 仍未验收。不能对外声称“生产 fallback 已全部交付”。
- Win32 `/` Linux/X11 自研引擎生产构造路径已接入私有 `DirectWriteFontLocator` /
  `LinuxFontLocator`，目录只包含请求字族与 `FontPolicy` 回退字族，构建失败时
  回退旧的 `resolve_font_path` / `platform_fallback_paths` 路径；
  `Y901_FONT=legacy` 与未启用 `shaping` 的默认 Win32 D3D 路径仍使用
  DirectWrite `TextEngine`。
- 原生 AccessKit 已映射文本 selection/caret（`TextRun`/`TextSelection`/
  `SetTextSelection`）；Web 只读 ARIA 镜像不复制选区。`system_theme()` 仍是
  快照；`Options::theme_mode(ThemeMode::System)` 提供 Win32/X11/Web 的 opt-in
  实时系统主题跟随（只覆盖内置主题）。X11 已提供有界 GPU 初始化/提交重试与 CPU
  保底，但真实驱动恢复仍为 **NOT VERIFIED**；X11 键盘支持 Shift / AltGr /
  CapsLock、Unicode 与 legacy keysym、死键/Compose（系统 Compose 表与内置西欧
  后备）及 IBus 路径，并通过私有 XKB 协议子集读取 key types/多 group keysyms
  与订阅映射变化事件（Xvfb `us,de` 切换测试通过，真实桌面/硬件布局切换仍为
  **NOT VERIFIED**）；macOS 后端未实现。
  原生 Wayland 后端是实验性 opt-in：基础建窗/首帧/seat/双窗口剪贴板与六形状
  光标、German XKB keymap/AltGr/CapsLock/dead-key，以及原生 `xdg_popup` 单弹层
  （configure/ack、首帧、`popup_done`、非法锚点回退 `InWindow`）与双弹层栈
  （同时创建、关闭栈顶保留底层）已做真实 Weston 冒烟；私有纯
  Rust XKB keymap 解析与本地 Compose 已接入，但剪贴板仅限 UTF-8 文本；指针光标
  已接入机会式 `wp_cursor_shape_v1`（v1 六种枚举、per-pointer device 生命周期与
  enter serial 重发），Weston 9 无该协议时回退客户端 Xcursor 主题/六种内置形状
  并通过现有 Weston 冒烟；支持 `wp_cursor_shape_v1` 的真实 compositor 路径、
  真实桌面 Xcursor 主题视觉与高 DPI/fractional 渲染仍未验证；
  `wp_presentation` feedback 已记录 clock id、
  presented/discarded、刷新周期与提交到呈现延迟，但仅用于诊断且未实现自适应帧
  调度；`zwp_text_input_v3` 已接入 preedit/commit、有界 surrounding-text 与
  完整 caret rectangle 投影（逻辑坐标换算、fail-closed 回退），但完整 IME
  （TSF 等）、非 Latin 布局、真实桌面多 group/多布局切换、分数缩放、
  `xdg_popup.grab`、真实桌面多弹层交互与 GPU 仍未完成；`wl_touch` 已接入统一
  指针事件并在单测中验证多触点
  与 cancel 语义，但真实触摸硬件与手势未验收。Wayland AT-SPI 适配器已接入主
  surface（surface-local
  物理像素 bounds、`wl_keyboard` 焦点、最新 `NodeIdMap` 动作回派、fail-open），
  但原生弹层没有独立 AT-SPI 根，真实 GNOME/KDE/Orca 验收仍为 **NOT VERIFIED**。
  Win32 文件对话框与 Toast 通知已完成 COM/WinRT
  配置自动化测试，但真实交互/显示未在本轮手工验收（桌面应用 Toast 需注册
  AppUserModelID）。

## 平台状态

| Tier | 平台 | 当前状态 |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | 参考平台；CI 编译/单测/集成测试；UIA 自动化冒烟通过，真实硬件与 Narrator 未重验 |
| T2 | Linux / X11 | 尽力支持；CI 编译/单测；XInput2 2.2+ 触控单测与 Xvfb 协商/翻译/取消测试通过，真实触摸硬件未验证；XKB 多 group 布局（type map/groupInfo/State group 位）单测与隔离 Xvfb `us,de` live 测试通过，真实桌面布局切换未验证；真实 X11/Orca 未在本轮重验；Wayland 默认经 XWayland |
| Experimental | Linux / 原生 Wayland | opt-in；Weston 首帧/presentation feedback/seat/双窗口剪贴板/六形状光标回退/German keymap/原生 `xdg_popup` 单弹层与双弹层栈冒烟通过；XKB keymap/dead-key Compose 为私有实现；机会式 `wp_cursor_shape_v1` 已接入并通过 v1 枚举单测，支持该协议的真实 compositor 路径未验收；剪贴板仅 UTF-8 文本；`wp_presentation` 仅诊断、无自适应帧调度；原生弹层无 `xdg_popup.grab`，真实桌面多弹层交互/外部点击与键盘焦点转移自动 dismiss 未验收；实验性主窗口 AT-SPI 已接入但真实 GNOME/KDE/Orca 未验收；`wl_touch` 多触点/cancel 单测通过但真实触摸硬件/手势未验证；真实桌面光标主题/高 DPI、完整 IME/非 Latin 与真实桌面多布局切换/分数缩放未验证 |
| T3 | Web / wasm32 | 编译/feature 矩阵/release 体积门禁；无头 Chrome CPU 2D、WebGL2/SwiftShader、ARIA DOM+AXTree 与 CDP 交互（焦点/键盘/IME 代理/剪贴板/DPR/生命周期）冒烟通过；真实硬件 GPU/系统 IME/物理输入/真人读屏器 NOT VERIFIED |
| 不支持 | macOS | 无后端；设计说明见 `docs/design/`，不承诺 |

详见 [PLATFORMS.md](PLATFORMS.md) 与 [ACCESSIBILITY.md](ACCESSIBILITY.md)。

## 验证命令

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --lib
cargo test --locked --workspace --doc
cargo doc --locked --workspace --no-deps
cargo deny --all-features check
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-architecture.ps1
pwsh -NoProfile -File scripts/check-feature-graph.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
pwsh -NoProfile -File scripts/check-font-fixtures.ps1
pwsh -NoProfile -File scripts/check-packaging.ps1
# Linux/WSL：真实 Weston 首帧/presentation feedback、原生 xdg_popup、seat、剪贴板与光标冒烟（可选）
bash scripts/wayland-smoke.sh

# 有 Chrome 与 Node.js 的开发机：无头浏览器 dev bundle 冒烟（可选）
pwsh scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs
pwsh scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2

# 隐藏 ARIA 镜像的序列化 DOM + Chrome AXTree 冒烟（可选，非真人读屏器验收）
pwsh scripts/web-build.ps1 -Profile dev -A11y
node scripts/web-smoke.mjs --page a11y-form

# 浏览器交互冒烟（CDP：焦点/键盘/剪贴板/DPR/指针与可见性生命周期，需 -DevTools）
pwsh scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs --interaction
pwsh scripts/web-build.ps1 -Profile dev -DevTools -A11y
node scripts/web-smoke.mjs --page a11y-form --interaction

# Windows 真实 HWND 的 UIA 树/动作冒烟（可选，交互式桌面，非 Narrator 验收）
pwsh -NoProfile -File scripts/uia-smoke.ps1 -TargetDir <独立 target 目录>

# Linux/WSL 真实 AT-SPI 树/动作冒烟（可选，私有总线 + Xvfb，非 Orca 验收）
bash scripts/atspi-smoke.sh --target-dir <独立 target 目录>
```

CI 矩阵与 Web 体积预算见 `.github/workflows/ci.yml` 与
[runbooks/web.md](runbooks/web.md)。真实平台设备、硬件 GPU 驱动/上下文丢失/
屏幕阅读器验收，以及真实系统 IME/物理输入/跨浏览器的浏览器 e2e 属于人工/环境
专项验证，本轮未执行，不能由本文件、CI 编译结果或 SwiftShader 无头冒烟替代。
