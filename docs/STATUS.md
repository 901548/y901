# 项目状态

## 当前版本

- Workspace 版本：`0.16.0`（**已发布；13/13 crate 在 crates.io 且未被 yank**）。
- crates.io 最新已发布版本：`0.16.0`（13/13 crate，2026-12-26）；上一版
  `0.15.0`（12/12 crate，2026-12-20）；更早为 `0.14.0`。
- `0.16.0` 发布说明与迁移指南见
  [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md) 与
  [MIGRATION_0.16.md](MIGRATION_0.16.md)。
- `0.16.0` 变更见 [CHANGELOG.md](../CHANGELOG.md) 与
  [RELEASE_NOTES_v0.16.0.md](RELEASE_NOTES_v0.16.0.md)；发布后核查结果：
  crates.io 13/13 未被 yank、docs.rs 13/13 `doc_status=true`、registry
  消费者 4/4 通过、GitHub Release `v0.16.0` 已创建（tag 指向
  `05f456ba`，Release Readiness 6/6 job 通过）。
- **当前工作树（未提交）**：在 `0.16.0` 基线上累计推进 v0.17–v0.19 的核心
  正确性、IME、平台、性能和控件工作；版本号与发布状态尚未变更。审计项与
  里程碑状态见 [ROADMAP.md](ROADMAP.md) 与
  [audit/PROJECT_AUDIT.md](audit/PROJECT_AUDIT.md)，性能原始数据见
  [performance/BENCHMARKS.md](performance/BENCHMARKS.md)，1.0 签核项见
  [RELEASE/1.0_CHECKLIST.md](RELEASE/1.0_CHECKLIST.md)。2026-12-28 最终本地
  验证矩阵（Windows 本机、WSL Linux/Xvfb、Weston、AT-SPI、UIA、WASM、包装、
  SemVer、依赖审计、基准 smoke 与官方示例矩阵）见本文件
  [最终本地验证快照](#最终本地验证快照)。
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
  `FontLanguage`、`FontPolicy` exact/parent 语言 fallback；Win32 / X11 /
  Wayland 生产策略在各自固定全局 fallback 列表内提供
  `zh-hans`/`zh-hant`/`zh`/`ja`/`ko`/`ar`/`he`/`hi`/`th` 语言级重排（不自动
  推断用户 locale，不是完整 BCP-47/ICU）。`FontStretch`（OpenType 宽度类别
  `1..=9`）已贯通 `TypographyStyle`、`FontSelectionRequest`、
  `FontSelectionIdentity` 与 shaped 请求指纹，resolver 请求路径只从 request
  读取 stretch。语言已进入 `FontSelectionRequest`、rustybuzz language system 与
  shaped/fallback/sequence cache identity，并由固定 `Y901Locale-test.ttf` 的
  `TRK locl` glyph 替换测试验证；`TextLabel::typography`、`Button`/
  `Checkbox`/`RadioGroup` 与
  `TextInput`/`SearchField`/`TextArea` 的 `.typography(TypographyStyle)` 已
  opt-in 走 styled 度量/绘制 hook（完整 `TypographyStyle`，含
  weight/style/stretch/language、行高、ink overflow、光标/选区几何与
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
   签名轮询、尺寸/主题/缩放校验后原子替换）；Win32 DirectWrite 生产目录刷新在
   独立暂存缓存中重读命中字体文件，size/last-write-time 只用于同一次构建内去重，
   字节未变时保持 `FontResourceId`，内容变化才分配新身份；X11 真机运行验收仍为
   **NOT VERIFIED**。X11 运行期 `set_font` 与 `Host::take_font_request` 的
  `after_frame` 消费路径已实现，失败保持旧后端。X11 结构化签名与
  X11/Wayland 文件资源缓存同时比较 Unix `dev/ino/ctime/ctime_nsec`，避免同
  长度、恢复 mtime 的替换复用旧字体字节或旧 `FontResourceId`；真实桌面系统
  字体替换仍未验收。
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
  `y901_ui::Composition` 已用于 `TextInput`/`TextArea`/`NumberInput` 的 preedit
  （`RichTextEditor` 也保存同一组合值），保存文本与可选的 UAX #29 吸附选区/
  光标偏移；Win32 IMM `GCS_CURSORPOS`、TSF 组合状态与
  X11 IBus `cursor_pos` 已通过 `RawEvent::ImePreedit` / `UiEvent::ComposeSnapshot`
  填充 UTF-8 字节偏移，已接入控件用 preedit 光标定位候选窗和绘制 caret，单行
  控件在换行归一化时重映射偏移；Web `compositionupdate` 在 DOM
  组合串于当前代理值中唯一可定位且选区合法时也发出结构化快照，歧义/越界或
  代理对半偏移退回文本-only。`Composition::set_with_metadata` 与
  `attributes()`/`clauses()` 进一步携带规范化 UTF-8 属性/子句区间：Win32 IMM
  解析 `GCS_COMPATTR`/`GCS_COMPCLAUSE`（含代理对与子句边界），X11 IBus 解析
  `IBusAttrList` 下划线/错误与前景/背景色，未知或畸形区间保守丢弃；TextInput
  与 NumberInput 在单行分隔符归一化时重映射区间，TextInput/TextArea/NumberInput/
  RichTextEditor 状态快照保留完整 `Composition`；这些控件复用按属性分段绘制
  覆盖层：背景填充、前景色剪辑重绘、错误/强调/已转换下划线、RTL 视觉顺序与
  密码显示串偏移重映射（密码重映射仅 `TextInput`/`TextArea` 有密码模式时适用），
  且不重新 shaping 或改变正文。Web 无属性来源，不伪造区间。空快照会清除预编辑
  与待处理候选窗
  请求。IME
  `preedit`（含光标/选区元数据）会随控件状态快照迁移并按新几何重算候选锚点。
  旧 `RawEvent::Ime`/`UiEvent::Compose` 仍保持文本兼容；
  `TextInput`/`TextArea`/`Table`/`CommandPalette`/`RichTextEditor`/`NumberInput`
  已提供控制级只读 `TextStoreSnapshot` / `TextStoreRevision`、完整
  `Widget::ime_caret_rect()` 与有界只读 `Widget::ime_text_store_snapshot()`；
  `TextStoreCapabilities::delete_surrounding_text`、`RawEvent::ImeDelete` /
  `ImeReplace` 与 `UiEvent::DeleteSurroundingText` / `ReplaceTextRange` 已形成经
  修订号、世代、折叠选区与 UAX #29 字素边界校验的受控删除/替换事务，六个可编辑
  控件会取消活动 preedit、清理候选窗并按各自历史/过滤语义写回；其中
  `RichTextEditor` 限定当前连续可编辑段落组，`NumberInput` 拒绝行分隔符替换并按
  数值规则过滤候选文本（过滤后无有效变化时整体拒绝）；X11 IBus 已声明
  `SURROUNDING_TEXT` 能力
  并通过 `SetSurroundingText` 提交字符索引上下文，实验性 Wayland
  `zwp_text_input_v3` 已在同一 `enable` commit 中提交 UTF-8 字节索引的
  surrounding-text 与 change cause（组合态保护、焦点切换清理）；Wayland 还按
  焦点控件 role/semantics 缓存并发送保守 `set_content_type`（敏感→
  `Password`/`SensitiveData`、`NumberInput`→`Number`、显式多行→`Multiline`，
  当前协议无 `Search` 枚举故搜索控件回退 `Normal`/`None`）；两者在锚点
  与焦点控件完整 caret 矩形底边匹配时分别通过 `SetCursorLocation` /
  `set_cursor_rectangle` 投影完整矩形（Wayland 按 scale 换算逻辑坐标），否则
  保留 1×1 锚点，并已接入 `DeleteSurroundingText` 删除事件；Web 普通 hidden
  `<input>`/`<textarea>` 代理在 `beforeinput` 阶段把删除意图映射为受
  revision/epoch/字素边界校验的 `TextStoreDeleteRequest`（fail-closed；下一帧前
  重复请求不再次入队且不拦截浏览器默认删除，随后 `input` 全量快照接管并清除旧
  待发请求；该路径有单测覆盖，真实浏览器行为仍 **NOT VERIFIED**）。Win32 已接入受限
  TSF `ITextStoreACP` / `ITfContextOwnerCompositionSink` 适配：主窗口与原生弹层
  按 owner/source/epoch 管理 document manager，`TsfDocument` 状态机处理锁、选区、
  组合、在途替换与 `ImeReplace` 受控写回；纯 `TsfCompositionMetadata` 投影覆盖
  `TF_ATTR_*`/下划线/COLORREF 颜色、UTF-16→UTF-8 与代理对边界裁剪，并把
  `LayoutChange`/只读态 `StatusChange`/属性 `AttrsChange` 去重或合并后发布到
  composition sink；COM 侧已在同步只读 edit session 内有界读取
  `GUID_PROP_ATTRIBUTE` 并解析 display attributes（含私有 `fBoldLine`/`crLine`
  与经 `GetSysColor` 解析的合法系统颜色；TSF 标准预定义属性中没有
  `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，因此 clause
  保持为空、不伪造，IMM32 兼容层仍解析
  `GCS_COMPCLAUSE`；公共 `CompositionAttribute` 尚无下划线粗细/颜色变体）。
  IMM32 保留回退路径并在 TSF 接管来源时抑制重复消息；真实 Microsoft Pinyin/
  日韩输入法、候选窗、真实 TSF 属性链与高 DPI 运行时验收仍未完成
  （**NOT VERIFIED**）。
  `RichTextEditor` 已支持鼠标左键点击/拖拽与 `Shift` 选区、按 shaped 段落几何
  绘制选区高亮、IME composition/preedit 覆盖层与候选锚点，状态快照迁移
  preedit/dragging/capture_owned；还提供修订号化的只读 TextStore 快照及
  `DeleteSurroundingText`/`ReplaceTextRange` 受控写回（限定当前可编辑段落组，代码块、
  跨组与陈旧请求 fail-closed），并保留撤销历史与过滤语义。上下/Home/End 按共享
  折行与双向重排后的视觉行几何导航（连续上下保留目标 X，软折行与 Bidi run 边界
  保留插入符亲和；布局未建立时回退逻辑行）；`Ctrl+←/→`、`Ctrl+Backspace/Delete`
  复用 `TextBuffer` 的 UAX #29 词边界并限制在当前连续段落组，平台双击窗口内的
  再次点击选中所在词段（显式窗口优先于树级值）。preedit 为基础文本样式与单行
  语义，剪贴板仅纯文本。
  `TextBuffer` 的按词移动、双击选词与按词删除采用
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
- **状态更新事务（本轮新增）**：新增 additive `UiTree::with_node_state_mut` /
  `with_popup_state_mut`，用于只改视觉/语义状态且不改变几何或结构的控件更新；
  不请求重排、按目标矩形加子树墨迹边距局部标脏，并立即刷新语义 revision。
  隐藏、未布局、未索引或原生浮层目标保守退化为整窗标脏；调试构建拒绝结构、
  布局版本、可见性或索引相关属性逃逸。旧 `with_node_mut` / `with_popup_mut`
  的保守失效语义保持不变。WSL2 同环境复测中单控件状态更新在 100 widgets
  从 638.4 µs 降至 32.6 µs、50,000 widgets 从 27.0 ms 降至 0.715 ms（短样本
  2 次测量）；局部重绘经 `SoftBackend::clear_rects` 后与全量重绘逐像素一致。
  详见 [performance/BENCHMARKS.md](performance/BENCHMARKS.md) 第 3 节；真实 GPU/
  窗口呈现帧时间仍未验收（**NOT VERIFIED**）。
- **缓存容量边界（本轮新增）**：为文本/字体/布局缓存增加单实例估算 retained
  bytes 预算与确定性退化：Soft/Win32 shaped 布局 64 槽 / 4 MiB / 单条 1 MiB
  （按最近使用淘汰）、比例布局 4 MiB / 单条 1 MiB / 默认 64 条（LRU）、单控件
  `TextLayoutCache` 2 MiB、字形元数据 16,384 项（图集固定 2048² RGBA = 16 MiB）、
  fallback plan 8 条 / 2 MiB / 单条 512 KiB、sequence probe 1024 条 / 单条键
  4 KiB、候选 face 链 32 条 / 1 MiB / 单条 64 KiB、script layout 256 条、
  Soft coverage 4096 项；超限时当前调用仍返回正确布局，但跳过缓存或按
  LRU/FIFO 淘汰最旧项。预算不含分配器元数据、共享字体资源、GPU/驱动内存或
  RSS，且按窗口/实例累计；长期 RSS 压力、多窗口累计上限与 Win32 缓存测试的
  真实 Windows 运行仍未验证（**NOT VERIFIED**）。详见
  [PERFORMANCE.md](PERFORMANCE.md#缓存容量边界与退化行为2026-12-27)。
- **Renderer 与平台**：SoftBackend、共享 GPU 场景录制、D3D11/EGL-GLES3/WebGL2
  上屏、离屏图层隔离与组透明度（Soft 参考实现与共享 GPU 场景/各 GPU 后端执行
  路径；最大 8 层、按 depth 复用视口等大预乘目标；按需创建 `backdrop`/`blur`
  效果目标；`UiTree` 弹层开启动画已通过 `LayerSpec` 隔离图层一次完成组透明度
  与仿射缩放（旧后端在配对弹出占位层后回退到变换 + 背景膜），
  `Widget::ink_overflow` 作为图层外溢/blur halo 的统一脏区边距契约覆盖标脏
  扩展、旧位置清理与局部候选筛选；`Menu`/`Dialog`/`CommandPalette`/`Tooltip`/
  `ComboList`/`Calendar` 弹出面板经 `fill_gaussian_shadow` 消费 `ShadowTokens`（高对比关闭，
  `ink_overflow` 覆盖 `3σ` halo），生产控件仍不直接使用任意遮罩/模糊图层，
  真实 GPU 像素验收仍为 **NOT VERIFIED**）、`LayerSpec` 通用图层合成
  （Alpha/Luminance/invert 遮罩、可逆仿射、共享 65-tap 可分离 σ 高斯模糊、
  `Normal`/预乘 `Add`/完整 W3C 混合模式；未知模式 fail closed）、
  圆角 SDF 描边/渐变、线性/径向/锥形渐变、带 `spread` 的线性衰减外/内阴影
  （`fill_shadow_with_spread` / `fill_inner_shadow_with_spread`）与真正 σ
  高斯外阴影（`fill_gaussian_shadow` / `fill_gaussian_shadow_with_spread`；
  真实 GPU 视觉验收仍为 **NOT VERIFIED**）、device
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
  `wayland,a11y` 下的实验性主窗口与原生弹层独立 AT-SPI 根，opt-in Linux feature）。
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
  本轮未新增公共 API、依赖或默认 feature。
- **跨平台验证收口（P12，0.16.0 发布快照）**：在 0.16 发布工作树上完成 workspace library
  3159 passed / 0 failed / 4 ignored；integration/golden/robustness 测试、
  shaping/a11y/feature 矩阵、P12.5 fuzz smoke（3 passed）、benchmark smoke
  （15 项）、doctest（17 passed）、rustdoc、fmt、check、clippy 与 125 项
  feature graph 检查全部通过。WASM 全目标与 Web feature 矩阵、Linux/X11
  目标编译、Wayland compile-only、应用模板 native 与 wasm 检查均通过；真实
  平台硬件、GPU、IME、读屏器与托管 CI 运行仍未在本机执行（**NOT VERIFIED**）。
- **文档事实一致性（P13，0.16.0 发布快照）**：修正安装/快速开始与架构文档中把已发布 `0.15.0`
  继续称作候选、缺少显式安装入口的问题，补充文档入口覆盖；文档链接检查覆盖
  111 个文件、629 条链接（542 local / 87 external），文档一致性检查通过。
  本阶段未修改公共 API、依赖或默认 feature。
- **正式发布准备与 Web 预算重设（P14，0.16.0 发布快照）**：严格 SemVer 检查覆盖 12 个既有 crate
  × 223 checks，4 个确认破坏性差异的 crate 已记录在迁移说明，新 Wayland crate
  无基线；MSRV 1.92 一致；离线 `cargo deny` 四类检查通过，`cargo audit` 在
  1662 条 advisory、203 个依赖上报告 0 vulnerability（在线 DB 刷新受网络重置
  影响）；13/13 crate 打包校验与发布顺序/CI 工作流审计通过。Web release 构建
  默认启用 `LTO=fat` 与 `codegen-units=1`，四个 bundle 通过重设后的
  1.75 / 2.1 / 2.5 / 1.9 MiB 硬预算（实测 1,582,476 / 1,919,322 / 2,208,175 /
  1,678,258 B）。托管 CI 与真实平台验收仍为
  **NOT VERIFIED**。
- **Accessibility**：AccessKit 语义映射、Win32 UIA、X11 AT-SPI、Web ARIA 隐藏
  镜像，以及同时启用 `wayland,a11y` 时的实验性 Wayland 主窗口与原生弹层独立
  AT-SPI 根；
  敏感字段脱敏和主要适配器生命周期已加固。Windows 真实 HWND 的 UIA
  自动化冒烟覆盖按钮/复选框/文本/密码/滑块；Linux 私有 session bus 中的
  AT-SPI 树/动作冒烟覆盖同一控件集；Web 无头冒烟同时检查序列化 DOM 与 Chrome
  AXTree，并在交互后复查值/焦点更新与敏感脱敏；Narrator/Orca/真人读屏器验收
  仍未执行。
- **工程设施**：13 crate（13/13 已发布，含实验性 Wayland 后端）、MSRV 1.92、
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
- Win32 / Linux/X11 / Wayland 自研引擎生产构造路径已接入私有
  `DirectWriteFontLocator` / `LinuxFontLocator` / `WaylandFontLocator`，目录只包含
  请求字族与 `FontPolicy` 回退字族，Wayland 经 `WaylandFontSystem` 与
  `SoftBackend::new_with_font_context` 使用同一 `FontContext`；构建失败时回退
  旧的 `resolve_font_face` / `register_platform_fallback_faces` 面级路径
  （保留只返路径的 `resolve_font_path` / `platform_fallback_paths` 兼容 API）；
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
  原生 Wayland 后端是实验性 opt-in：软渲染路径使用私有
  `WaylandFontLocator` / `WaylandFontSystem` 接入 `FontContext`、catalog 与
  styled family/language/weight 选面；基础建窗/首帧/seat/双窗口剪贴板与六形状
  光标、German XKB keymap/AltGr/CapsLock/dead-key，以及原生 `xdg_popup` 单弹层
  （configure/ack、首帧、`popup_done`、非法锚点回退 `InWindow`）与双弹层栈
  （同时创建、关闭栈顶保留底层）、按锚点包含关系建立的嵌套父链（父表面坐标换算、
  关闭重开子层不重建父层）与两层嵌套显式 grab（父层消费主表面 pointer serial，
  子层消费更新后的 keyboard serial）已做真实 Weston 冒烟；私有纯
  Rust XKB keymap 解析与本地 Compose 已接入，但剪贴板仅限 UTF-8 文本；指针光标
  已接入机会式 `wp_cursor_shape_v1`（v1 六种枚举、per-pointer device 生命周期与
  enter serial 重发），Weston 9 无该协议时回退客户端 Xcursor 主题/六种内置形状
  并通过现有 Weston 冒烟；支持 `wp_cursor_shape_v1` 的真实 compositor 路径、
  真实桌面 Xcursor 主题视觉与高 DPI/fractional 渲染仍未验证；
  `wp_presentation` feedback 已记录 clock id、
  presented/discarded、刷新周期与提交到呈现延迟，但仅用于诊断且未实现自适应帧
  调度；`zwp_text_input_v3` 已接入 preedit/commit、有界 surrounding-text、
  `delete_surrounding_text` 受控删除事务、保守 `set_content_type` 映射与状态
  去重以及完整 caret rectangle 投影（逻辑坐标换算、fail-closed 回退；协议无
  `Search` purpose，搜索控件回退 `Normal`/`None`）；`xdg_wm_base` v1..=6 的
  `xdg_toplevel.configure` 已解析 `activated`/`suspended` 两轴并去重上报
  `RawEvent::Lifecycle`，但真实桌面激活/挂起时序未验收。完整 IME
  （TSF 等）、非 Latin 布局、真实桌面多 group/多布局切换、真实 fractional
  compositor、真实 v3 `xdg_popup.reposition` compositor、真实桌面多弹层交互与
  GPU 仍未完成；已映射/重定位后按协议禁止补发 `xdg_popup.grab`（`invalid_grab`），
  当前只在首次映射前评估；
  主表面与每个原生弹层已各自跟踪 `wp_fractional_scale_v1` preferred scale 与所在
  输出整数 scale，弹层 scale 变化时原地重建软渲染目标与物理缓冲（crate 单测覆盖）；
  同尺寸几何移动在弹层 v3+ 且已映射时通过 `xdg_popup.reposition` 原地更新，
  旧版本或未映射层回退销毁重建（crate 单测覆盖准入策略）；主表面兄弟层要求无其他
  grabbing 弹层，嵌套层要求父层存活、身份匹配、已显式 grab 且为最顶层 grabbing
  弹层。`wl_touch` 已接入统一
  指针事件并在单测中验证多触点
  与 cancel 语义，但真实触摸硬件与手势未验收。Wayland 文件拖放仅实现接收端
  URI list + Copy-only 动作协商（v3 `set_actions` 与版本化 `finish`，无发送端
  API；真实 DnD 注入未验收）。Wayland AT-SPI 适配器已接入主
  surface 与每个原生 `xdg_popup` 的独立根（surface-local 物理像素 bounds、
  按 `keyboard_surface` 归属的 `wl_keyboard` 焦点、各自最新 `NodeIdMap` 动作
  回派、独立根未激活/快照失败时主树 fail-open），真实 GNOME/KDE/Orca 验收仍为
  **NOT VERIFIED**。
  Win32 文件对话框与 Toast 通知已完成 COM/WinRT
  配置自动化测试，但真实交互/显示未在本轮手工验收（桌面应用 Toast 需注册
  AppUserModelID）。

## 最终本地验证快照

以下是 2026-12-27 至 2026-12-28 当前 v0.17 未提交工作树在本机的**本轮直接验证**结果，与历史 Agent 报告、
0.16.0 发布快照及更早的 WSL/Weston 记录分开记录。所有构建/测试都使用独立非 C 盘
target（Windows 使用独立目录；最后一批源码变更后的 WSL 复验使用内存 tmpfs
独立 target 并关闭调试符号），未清理任何既有 target；本机
具体盘符和 target 绝对路径不写入仓库。在线刷新到 1695 条公告后暴露的
`RUSTSEC-2026-0724` 已通过固定 `nexaccess-unix 0.3.11`（`zbus 6.9.0`）端口解除，
旧 `zbus 5.19` 与 `zvariant` 家族已从锁文件清除；本地 `cargo deny` /
`cargo audit` 通过，但第三方固定端口的供应链复核与 GitHub 托管 CI 仍单列边界。

### 2026-12-28 收口追加验证（最新源码状态）

在禁用态契约矩阵补齐、`ContextMenu` 运行时禁用收口及 7 个带运行时 setter
控件的 `as_any_mut` 可达性修复后，重新直接执行：

| 检查 | 本轮结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 通过 |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | 通过 |
| `cargo test --locked --workspace --lib` | 3621 passed / 0 failed / 4 ignored |
| `cargo test --locked --workspace --lib --all-features` | 3943 passed / 0 failed / 4 ignored |
| `cargo test --locked -p y901-widgets --lib --features shaping` | 1255 passed / 0 failed / 1 ignored |
| `git diff --check` | 通过 |

该批次使用独立非 C 盘 target，未执行 target 清理；其余交叉目标 clippy、
集成/文档测试、fuzz、打包、SemVer、依赖审计与仓库门禁记录见下表，属于同一
累计工作树的前序批次，未把旧结果冒充为最后几个控件文件改动后的逐条重跑。

### 2026-12-28 字体文件缓存身份修复追加验证（最新源码状态）

在 `y901-backend-x11/src/font_locator.rs` 与
`y901-backend-wayland/src/font.rs` 的 Unix 文件戳中加入
`dev/ino/ctime/ctime_nsec` 身份，修复同长度、恢复 mtime 的文件替换仍复用
旧资源快照/旧 `FontResourceId` 的问题；X11 系统字体结构化签名同步纳入该
身份，替换后会使热刷新签名失效。新增两条回归测试，覆盖资源 ID、字节内容与
系统字体签名变化。

Win32 `DirectWriteFontLocator` 的生产目录刷新改为使用独立暂存资源缓存：
同一刷新内每个命中字体文件至少重新读取一次，size/last-write-time 仅用于该次
构建内的重复 face 去重；重读字节与旧快照相同时保留原 `FontResourceId`，内容
变化时分配新身份。新增四条 locator 回归测试，覆盖“元数据相同仍强制重读”、
“字节未变保持身份”、暂存 collection 刷新保持未变化资源身份，以及暂存刷新在
匹配元数据下重读真实 fixture 字节并推进 catalog revision。

本轮使用独立非 C 盘 target（`CARGO_PROFILE_DEV_DEBUG=0`、
`CARGO_INCREMENTAL=0`），未清理任何既有 target，未执行 Git 写操作：

| 检查 | 本轮结果 |
|---|---|
| Windows `cargo check/clippy --locked --workspace --all-targets`（默认与 all-features，`-D warnings`） | 通过（退出码 0） |
| Windows `cargo test --locked --workspace --lib` | 3630 passed / 0 failed / 4 ignored |
| Windows `cargo test --locked --workspace --lib --all-features` | 3953 passed / 0 failed / 4 ignored |
| Windows `cargo test --locked --workspace --tests` | 3653 passed / 0 failed / 4 ignored（21 个测试套件） |
| Windows `cargo test --locked --workspace --doc` | 17 passed / 0 failed |
| Win32 crate `--lib` 默认 / shaping | 401 passed / 424 passed，均 0 failed、2 ignored |
| WSL Ubuntu 22.04 `cargo check/clippy --locked --workspace --all-targets`（默认与 all-features，`-D warnings`，Xvfb `:98`） | 通过（退出码 0） |
| WSL `cargo test --locked --workspace --lib`（Xvfb `:98`） | 3607 passed / 0 failed / 11 ignored（含 X11 351、Wayland 131/9 ignored） |
| WSL `cargo test --locked --workspace --lib --all-features`（Xvfb `:98`） | 3925 passed / 0 failed / 11 ignored（含 X11 364、Wayland 140/9 ignored） |
| X11/Wayland 新增同长度同 mtime 替换用例各连续 5 次 | 5/5 + 5/5 通过 |
| Win32 locator 定向用例连续 5 次 | 5/5 通过（每次 17 passed） |
| `cargo fmt --all -- --check` / `git diff --check` | 通过 |

边界：以上为 WSL/Xvfb 与 Windows 本机自动化结果，不等于真实 X11/Wayland
桌面、Windows 真实字体文件替换、真实系统字体安装/替换、真实 GPU 或托管 CI
验收；Unix `ctime` 粒度极粗的文件系统上替换检测仍是 best-effort，真实桌面系统
字体替换仍为 **NOT VERIFIED**。

### Windows 本机（Windows 11 x86_64，rustc/cargo 1.92.0）

以下为本工作树验证矩阵：2026-12-28 恢复批次已重跑 Windows/WSL 源码验证及
UIA、SemVer、打包、依赖审计与基准 smoke；示例矩阵补齐后的最后一次复验重跑了
Windows 全量 check/clippy/测试、Linux/wasm32 交叉 clippy 与文档守卫。表中
真实 Chrome、Web release、fuzz、消费者等未在示例/文档补齐后重跑的项按同工作树
前序批次保留，不冒充最后批次新结果；`component_gallery` 与 `developer_tools`
只完成编译/clippy 与目录守卫，未做真实窗口手工验收。

| 检查 | 本轮结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo check --locked --workspace --all-targets` | 通过 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 通过 |
| `cargo check/clippy --locked --workspace --all-targets --all-features` | 通过（clippy 带 `-D warnings`） |
| `cargo test --locked --workspace --lib` | 3555 passed / 0 failed / 4 ignored |
| `cargo test --locked --workspace --all-features --lib` | 3877 passed / 0 failed / 4 ignored |
| `cargo test --locked --workspace --doc` | 通过（17 passed） |
| `cargo test --locked --workspace --tests` | 3578 passed / 0 failed / 4 ignored（含 21 个测试套件） |
| `RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps` | 通过（修正 2 处失效 intra-doc links 后） |
| shaping 分 crate lib | 最后批次重跑 render 616(1 ignored)、widgets 1189(1 ignored)、Win32 shaping 420(2 ignored)、facade `shaping,a11y,terminal,devtools` 111，均 0 failed |
| `y901-backend-web --lib --features webgl,web-editable-mirror` / Win32 默认 | 293 passed / 397 passed（2 ignored），均 0 failed |
| `y901-a11y --lib --features windows-uia`、`y901 --lib --features a11y` | 118 / 109 passed，均 0 failed |
| `y901-shell --test no_c_deps` | 通过（1 passed） |
| `scripts/uia-smoke.ps1`（真实 HWND/UIA） | 通过：按钮 Invoke、复选框 Toggle、文本 Value、滑块 RangeValue、密码脱敏 |
| `scripts/fuzz-smoke.ps1` 与 fuzz `cargo clippy --features fuzzing -- -D warnings` | 8 个 harness，5 tests passed / 通过 |
| wasm32：workspace all-targets check 与 clippy、Web/shell/facade feature matrix clippy、应用模板 native+wasm `--locked` | 全部通过 |
| Linux 交叉：workspace all-targets check 与 clippy、all-features clippy、shaping/a11y/wayland/desktop-debug 检查 | 全部通过 |
| Web release：`scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl` | 通过：`www/pkg` 1,618,270 / 1,835,008 B；`pkg-a11y` 1,956,122 / 2,202,010 B；`pkg-shaping` 2,256,320 / 2,621,440 B；`pkg-webgl` 1,733,990 / 1,992,294 B |
| Web 无头 Chrome 冒烟（真实 Chrome + dev DevTools 包） | 通过：Canvas2D 交互、WebGL2 交互、`a11y-form` 交互与 AXTree；真实硬件 GPU 像素/跨浏览器/系统 IME 仍为 **NOT VERIFIED** |
| `check-version-consistency.ps1` / `check-doc-consistency.ps1` / `check-architecture.ps1` | 通过（13 crate，46 条内部生产边） |
| `check-component-catalog.ps1` | 通过（45 个公开组件模块、45 行概览与 45 行七列质量矩阵、4 个当前官方示例；示例补齐后复跑） |
| `check-api-stability.ps1 -SelfTest` / 正式扫描 | 通过（13 个 crate、173 条公开模块/重导出路径、11 个非 `default` feature、24 个含 `#[doc(hidden)]` 的公开模块源文件） |
| `check-release-governance.ps1` | 通过（0.16.0；15 份发布入口文档；3 条 advisory ignore；2 处 `cargo-deny --all-features --locked`；2 处 workflow 门禁） |
| `check-feature-graph.ps1 -SelfTest` / `-RequireWasm` | 通过（自检通过；179 项检查，13 crate；完整 feature-key 白名单与 `FEATURES.md` §2 覆盖） |
| `check-doc-links.ps1` / `check-font-fixtures.ps1` | 通过（115 文件、726 链接 / 19 个 fixture 载荷） |
| `check-repo-hygiene.ps1` | 通过（15 content + 9 path 规则自检；424 tracked 文件与 452 tracked+untracked 文件均 0 finding） |
| `check-semver-bump.ps1`（独立 target） | 通过：12 个既有 crate 严格 API diff，1 个新 crate 无基线跳过；4 个 crate 的 0.15→0.16 破坏项由 minor 允许 |
| `check-packaging.ps1 -WorkDir <独立 target>` | 13/13 crate 可打包（离线；`-Online` 未在本轮执行） |
| `scripts/check-consumer.ps1 -PathRoot <worktree> -Offline` | 通过（5/5 下游检查；样例 match 已补 `SessionEvent::WindowStateFailed`） |
| `cargo deny --locked --all-features check` / `cargo audit ... -D warnings` | 通过：advisories/bans/licenses/sources ok；在线 RustSec 1695 条公告、172 个依赖、0 vulnerability；`RUSTSEC-2026-0724` 已由固定 `nexaccess-unix 0.3.11`（`zbus 6.9.0`）解除，仅保留 3 条维护性 ignore；托管 CI 未复核 |
| `cargo bench --locked -p y901 --bench framework --features shaping -- --smoke` | 通过（34 条基准 + 6 条内存指标） |
| `git diff --check` | 通过 |

### WSL Ubuntu 22.04.5 LTS（x86_64，rustc/cargo 1.92.0，Weston 9.0.0，libxkbcommon 1.4.0）

2026-12-28 恢复批次复验使用 WSL 内存 tmpfs 独立 target（关闭调试符号，不写
C 盘），与 Windows 构建隔离；该批次位于最终示例/文档补齐前，Linux 交叉
clippy 在补齐后另行通过。Xvfb 使用
`1280x1024x24 -nolisten tcp -noreset`：

| 检查 | 本轮结果 |
|---|---|
| `cargo check/clippy --locked --workspace --all-targets`（默认与 all-features，`-D warnings`） | 全部通过 |
| `cargo test --locked --workspace --lib`（Xvfb） | 3534 passed / 0 failed / 11 ignored（含 Wayland 130 passed / 9 ignored；X11 350 passed / 0 failed） |
| `cargo test --locked --workspace --all-features --lib`（Xvfb） | 3851 passed / 0 failed / 11 ignored |
| `cargo test --locked --workspace --tests`（Xvfb，含 lib 与 8 个集成套件） | 3557 passed / 0 failed / 11 ignored（含 22 个集成测试） |
| `y901-render --features shaping` / `y901-widgets --features shaping` | 616(1 ignored) / 1189(1 ignored)，均 0 failed |
| `y901-backend-x11 --features shaping,a11y` / `y901 --features shaping,a11y` | 363 / 110，均 0 failed |
| `cargo test --locked --workspace --doc` / 严格 rustdoc | 16 passed / 通过 |
| `scripts/wayland-smoke.sh`（真实 Weston 9，9 项） | 同工作树前序批次 9/9 通过：首帧、`xdg_popup`、双弹层栈、嵌套弹层、seat、剪贴板、指针光标形状、German keymap/dead-key、嵌套 grab |
| `scripts/atspi-smoke.sh`（私有 D-Bus + AT-SPI + Xvfb，固定 `nexaccess-unix` 端口） | 同工作树前序批次通过：AT-SPI 树、按钮/复选框/文本/滑块动作与密码脱敏 |

状态更新事务优化追加的直接验证（2026-12-27 21:15–21:25 UTC，仍使用独立 WSL
内存盘 target）：

| 检查 | 本轮结果 |
|---|---|
| `cargo test --locked --workspace --lib` | 3529 passed / 0 failed / 11 ignored |
| `cargo test --locked -p y901-ui --lib` | 677 passed / 0 failed / 0 ignored |
| `cargo test --locked -p y901 --test widget_layout_render` | 2 passed / 0 failed（含 `Button::set_selected` 局部重绘逐像素一致性） |
| `cargo check/clippy --locked --workspace --all-targets` | 全部通过（clippy 带 `-D warnings`） |
| `cargo clippy --locked -p y901-ui --all-targets -- -D warnings` | 通过 |
| `cargo clippy --locked -p y901 --bench framework -- -D warnings` | 通过 |
| `cargo clippy --locked -p y901 --test widget_layout_render -- -D warnings` | 通过 |
| `cargo bench --locked -p y901 --bench framework --features shaping` | 完整模式通过；优化前后对照见 [performance/BENCHMARKS.md](performance/BENCHMARKS.md) 第 3 节 |
| `cargo bench --locked -p y901 --bench framework --features shaping -- --smoke` | 通过（34 条基准 + 6 条内存指标） |
| `RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps` | 通过（13 crate 严格 rustdoc） |
| `cargo fmt --all -- --check` / `git diff --check` | 通过 |

缓存容量边界追加的直接验证（2026-12-27 21:47–21:58 UTC，仍使用独立 WSL
内存盘 target，关闭调试符号，未清理任何既有 target）：

| 检查 | 本轮结果 |
|---|---|
| `cargo test --locked -p y901-ui --lib` | 679 passed / 0 failed / 0 ignored |
| `cargo test --locked -p y901-render --lib --features shaping` | 615 passed / 0 failed / 1 ignored |
| `cargo check --locked -p y901-render`（无 shaping） | 通过 |
| `cargo test --locked --workspace --lib`（Xvfb `:98`） | 3532 passed / 0 failed / 11 ignored（13 个 crate；`y901-backend-win32` 在 Linux 为空） |
| `cargo test --locked --workspace --all-features --lib`（Xvfb `:98`） | 3849 passed / 0 failed / 11 ignored（13 个 crate） |
| `cargo check --locked --workspace --all-targets` | 通过 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 通过 |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | 通过 |
| `cargo check --locked -p y901-backend-win32 --all-targets --features shaping --target x86_64-pc-windows-msvc` | 通过（交叉编译检查，未运行 Windows 测试） |
| `cargo check/clippy --locked --workspace --all-targets --target wasm32-unknown-unknown` | 通过（clippy 带 `-D warnings`） |
| `RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps` | 通过（13 crate 严格 rustdoc） |
| `cargo fmt --all -- --check` / `git diff --check` | 通过 |

仓库卫生门禁追加的直接验证（2026-12-27 22:14 UTC，Windows PowerShell 7.7.0，
不触发 Rust 重构建；本机独立验证盘空间耗尽导致 WSL 暂不可用，未以历史 WSL
结果冒充本轮）：

| 检查 | 本轮结果 |
|---|---|
| `pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -SelfTest` | 通过（15 content rules，9 path rules） |
| `pwsh -NoProfile -File scripts/check-repo-hygiene.ps1` | 通过（424 文件：407 text、17 binary skipped、0 oversized、0 finding） |
| `pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -IncludeUntracked` | 通过（449 文件：430 text、19 binary skipped、0 oversized、0 finding） |

组件目录质量矩阵门禁追加的直接验证（2026-12-27 22:40 UTC，Windows PowerShell 7.7.0，
不触发 Rust 重构建）：

| 检查 | 本轮结果 |
|---|---|
| `pwsh -NoProfile -File scripts/check-component-catalog.ps1 -SelfTest` | 通过（模块提取、总览/矩阵正反例与 README 口径自检） |
| `pwsh -NoProfile -File scripts/check-component-catalog.ps1` | 通过（45 个公开模块、45 行总览、45 行七列矩阵、4 个当前官方示例、稳定级别 `Level 1 / Stable (0.x)`） |
| `pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -IncludeUntracked` | 通过（新增组件守卫后复跑：450 文件，431 text、19 binary skipped、0 finding） |

发布治理、Feature 契约与文档入口门禁追加的直接验证（2026-12-27 23:55 UTC，
Windows PowerShell 7.7.0，不触发 Rust 重构建；本机 D/E 盘已满、F 盘不足以承载
独立 Cargo target，且禁止使用 C 盘构建）：

| 检查 | 本轮结果 |
|---|---|
| `pwsh -NoProfile -File scripts/check-release-governance.ps1 -SelfTest` | 通过（版本文档标记、安全策略章节/渠道、advisory ignore、cargo-deny `--locked`、workflow 接线、release preflight、docs 索引正反例） |
| `pwsh -NoProfile -File scripts/check-release-governance.ps1` | 通过（`0.16.0`；15 份发布入口文档；3 条 advisory ignore 与 CI/Release 对齐；2 处 cargo-deny 步骤含 `--all-features --locked`；2 个 workflow 门禁；`SECURITY.md` 与 release preflight 一致） |
| `pwsh -NoProfile -File scripts/check-feature-graph.ps1 -SelfTest` / `-RequireWasm` | 通过（自检覆盖文档表漏项/未知项/重复项与宿主识别；正式扫描 179 项检查，13 crate；完整 feature-key 白名单消除隐式 `y901-a11y`，`docs/FEATURES.md` §2 覆盖显式 feature） |
| `cargo tree --locked --offline --target x86_64-unknown-linux-gnu`（默认 / `a11y` / `wayland`） | 通过（默认含 `y901-backend-x11`/`fontdb`；`a11y` 含 `nexaccess-unix`；`wayland` 含 `y901-backend-wayland`/`wayrs-client`；未编译，仅做依赖解析） |
| `cargo fmt --all -- --check` | 通过（不触发构建） |
| `pwsh -NoProfile -File scripts/check-component-catalog.ps1 -SelfTest` / 正式扫描 | 通过（45 个公开模块、45 行总览、45 行七列矩阵、4 个当前官方示例） |
| `pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -SelfTest` | 通过（15 content rules，9 path rules） |
| `pwsh -NoProfile -File scripts/check-repo-hygiene.ps1` / `-IncludeUntracked` | 通过（424 tracked；451 tracked+untracked：432 text、19 binary skipped、0 oversized、0 finding） |
| `check-version-consistency.ps1` / `check-doc-consistency.ps1` / `check-architecture.ps1` | 通过（13 crate，46 条内部生产边） |
| `check-doc-links.ps1` / `check-font-fixtures.ps1` | 通过（115 文件、722 链接 / 19 个 fixture 载荷） |
| `git diff --check` | 通过 |

本轮没有运行 Cargo 编译、测试、clippy 或 benchmark，也没有创建或清理任何 target；
`cargo metadata/tree` 只做依赖解析（Cargo 可能刷新既有 target 下的
`.rustc_info.json` 元数据缓存）。既有 Windows/WSL 构建记录仅作为历史验证保留，
不冒充本轮新结果。

本日此前 Linux 全量执行发现并修正了一个**仅测试代码**问题：
`crates/y901-backend-wayland/src/window.rs` 的
`ime_delete_captures_context_at_callback_and_latest_request_wins` 断言了过期修订号
1，与实现及契约（同一 `done` 批次后一条删除覆盖前一条，并绑定该回调到达时刷新
后的快照修订号 2）不符；已修正测试断言并重跑通过，未改动生产逻辑。

### 本轮仍未验证（NOT VERIFIED）

- GitHub 托管 CI（Windows/Linux/wasm32/deny/audit）未实际运行；以上仅为本机等价
  验证。
- Linux CI 的现代 libxkbcommon/Weston 14 环境未复验；本轮 WSL 为 Weston 9.0.0 /
  libxkbcommon 1.4.0。
- 真实 Microsoft Pinyin/日韩输入法、候选窗、TSF 真实属性链与高 DPI 运行
  （TSF 标准无 `GUID_PROP_COMPCLAUSE` 预定义属性，clause 保持为空）；真实浏览器
  Web `beforeinput` IME 行为；Wayland 真实输入法 content type/候选窗；
  `text/mapping.rs` 仍是私有 mapping/ownership 基础设施，生产 fallback 未完成。
- 真实 D3D11/WARP/EGL/WebGL GPU 像素、帧时间、设备上传/呈现与设备丢失恢复
  （Web 无头 Chrome 只验证了页面挂载、后端选择、交互与 AXTree，不替代像素对拍）。
- 长期常驻进程 RSS/分配器压力曲线、多窗口/多控件按实例累计的缓存上限，以及
  Win32 shaped 缓存预算测试在真实 Windows 上的运行（本轮仅完成
  `x86_64-pc-windows-msvc` 交叉编译检查）。
- Narrator/Orca/浏览器真人读屏器；物理触控/手写笔；真实 X11 桌面多显示器/DPI、
  GNOME/KDE Wayland 激活/挂起生命周期、三层以上真实嵌套交互/分数缩放与真实 Xcursor
  主题。
- 依赖替代供应链：`nexaccess-unix 0.3.11` 是第三方社区维护、精确固定的
  `accesskit_unix` 兼容端口（基于 `zbus 6.9.0`），不是 AccessKit 官方发布；
  本地门禁与自动化 AT-SPI 冒烟通过，但需持续复核来源/许可证/行为差异，并在
  官方支持 `zbus >= 6.9` 后评估回切。Orca 真人读屏器与真实 GNOME/KDE 会话验收
  仍为 **NOT VERIFIED**；GitHub 托管 CI 也尚未执行。
- Miri（MSVC 1.92 工具链不提供 `miri` component）、持续 libFuzzer campaign、
  macOS 后端与 1.0 API 冻结/发布签核。
- `component_gallery` 与 `developer_tools` 的真实窗口手工验收；本轮仅通过
  默认/devtools 编译、clippy 与目录守卫。

## 平台状态

| Tier | 平台 | 当前状态 |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | 参考平台；最后批次 Windows fmt/check/clippy（含 all-features）、3555/3877 lib tests、`--tests` 3578、doctest 17/rustdoc、render shaping 616、widgets shaping 1189、Win32 shaping 420、facade 111、Web 293 通过；同工作树前序批次还通过 shaping/a11y/no-C 与真实 HWND UIA 自动化冒烟；示例最后补齐后已重跑 check/clippy/测试与交叉 clippy，真实窗口与真实硬件 GPU、Narrator 仍为 **NOT VERIFIED** |
| T2 | Linux / X11 | 尽力支持；2026-12-28 恢复批次 WSL Ubuntu 22.04 Xvfb 下 lib tests 3534（含 Wayland 130/9 ignored、X11 350）、all-features 3851、`--tests` 3557、doctest 16、shaping/a11y 分 crate 616/1189/363/110、clippy 与 rustdoc 通过；最终示例/文档补齐后 Linux 交叉 clippy 通过；同工作树前序批次还通过 AT-SPI 与 Weston 9 smoke 9/9；生产构造路径已接入私有 `LinuxFontLocator` 与 `FontContext`；真实桌面硬件/多显示器/Orca 与 CI 现代 libxkbcommon/Weston 14 仍为 **NOT VERIFIED**；Wayland 默认经 XWayland |
| Experimental | Linux / 原生 Wayland | opt-in；Weston 9.0.0 下软渲染首帧/presentation feedback/seat/双窗口剪贴板/六形状光标回退/German keymap 与原生 `xdg_popup` 单弹层/双弹层栈/两层嵌套父链/两层嵌套 grab 共 9 项 smoke 重跑通过；软渲染经私有 `WaylandFontLocator` / `WaylandFontSystem` 接入 `FontContext`；`activated`/`suspended` 生命周期已映射并有单测，主表面兄弟层与显式嵌套层 grab（仅首次映射前）、v3+ 同尺寸 `xdg_popup.reposition` 与旧 compositor 重建回退、每弹层独立 fractional/output scale（原地重建软渲染目标）及接收端 Copy-only DnD 动作协商已接入并有单测；已映射/重定位后按协议禁止补发 grab（`invalid_grab`）；真实 GNOME/KDE 生命周期、三层以上真实嵌套交互、真实 v3 重定位 compositor、Orca、真实触摸硬件/手势、真实 fractional compositor/高 DPI 与完整 IME 未验证 |
| T3 | Web / wasm32 | 最后批次重跑 wasm32 workspace all-targets check/clippy；同工作树前序批次还通过 Web/shell/facade feature matrix clippy、release 四包体积门禁与真实 Chrome 的 Canvas2D/WebGL2/`a11y-form` 交互冒烟；真实硬件 GPU 像素、跨浏览器/系统 IME/物理输入/真人读屏器 **NOT VERIFIED** |
| 不支持 | macOS | 无后端；设计说明见 `docs/design/`，不承诺 |

详见 [PLATFORMS.md](PLATFORMS.md) 与 [ACCESSIBILITY.md](ACCESSIBILITY.md)。

## 验证命令

```powershell
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --lib
cargo test --locked --workspace --all-features --lib
cargo test --locked --workspace --doc
# 严格 rustdoc（PowerShell：$env:RUSTDOCFLAGS = '-D warnings'）
cargo doc --locked --workspace --no-deps
# 依赖/许可证/公告（deny.toml 已启用 all-features 建图）
cargo deny check
cargo audit --ignore RUSTSEC-2026-0192 --ignore RUSTSEC-2026-0206 --ignore RUSTSEC-2026-0441 -D warnings
cargo clippy --locked --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings
cargo clippy --locked --workspace --all-targets --target wasm32-unknown-unknown -- -D warnings
cargo clippy --locked --manifest-path fuzz/Cargo.toml --all-targets --features fuzzing -- -D warnings
pwsh -NoProfile -File scripts/check-version-consistency.ps1
pwsh -NoProfile -File scripts/check-release-governance.ps1 -SelfTest
pwsh -NoProfile -File scripts/check-release-governance.ps1
pwsh -NoProfile -File scripts/check-architecture.ps1
pwsh -NoProfile -File scripts/check-feature-graph.ps1 -SelfTest
pwsh -NoProfile -File scripts/check-feature-graph.ps1
pwsh -NoProfile -File scripts/check-doc-links.ps1
pwsh -NoProfile -File scripts/check-doc-consistency.ps1
pwsh -NoProfile -File scripts/check-component-catalog.ps1 -SelfTest
pwsh -NoProfile -File scripts/check-component-catalog.ps1
pwsh -NoProfile -File scripts/check-font-fixtures.ps1
pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -SelfTest
pwsh -NoProfile -File scripts/check-repo-hygiene.ps1
pwsh -NoProfile -File scripts/check-semver-bump.ps1
pwsh -NoProfile -File scripts/check-packaging.ps1 -WorkDir <独立 target 目录>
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
