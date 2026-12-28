# 文本编辑指南（TEXT EDITING）

> 版本基线 / Version baseline: `0.16.0`

> 事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）。本文描述当前源码的文本编辑、光标、选区、撤销与 IME 契约；
> 文本 shaping 与字体见 [TEXT_PIPELINE.md](TEXT_PIPELINE.md)，国际化见
> [I18N.md](I18N.md)，平台验收边界见 [PLATFORMS.md](PLATFORMS.md)。

文本编辑由三层组成：

```text
TextBuffer（y901-ui）        纯逻辑：UTF-8 文本、光标、选区、撤销、字素移动
    ▲
TextInput / TextArea（y901-widgets）
    控件：绘制、命中、按键、剪贴板、IME preedit、滚动与折行
    ▲
TextMetrics / shaped layout（y901-ui + y901-render）
    度量：比例/shaped 行盒、视觉 caret stops、Bidi 视觉区间
```

`TextBuffer` 不依赖渲染，控件在事件阶段没有 `TextMetrics` 时只能做保守的近似
排版；真实 shaped 位置在下一次 `measure`/`render` 校准。

## 1. 文本缓冲区（TextBuffer）

`TextBuffer` 位于 `crates/y901-ui/src/text.rs`。

### 1.1 不变量

1. `cursor` 与 `anchor` 永远落在**扩展字素簇边界**（不只是 UTF-8 char 边界）；
   越界或簇内部偏移会被向下吸附。
2. `anchor == cursor` 表示无选区；`selection()` 返回规范化的 `(min, max)`。
3. 所有编辑先替换选区，再写入新文本；连续输入按时间窗合并为一步撤销。
4. 文本总量上限为 `MAX_TEXT_LEN = 16 MiB`；超限写入按 UTF-8 边界截断，
   不会产生非法字符串。

### 1.2 光标与选区 API

- `set_cursor(byte)`、`set_selection(anchor, cursor)`、`select_all()`、
  `clear_selection()`；
- `move_left/right(extend)`、`move_word_left/right(extend)`、
  `move_line_start/end(extend)` 与 `select_word_at(byte)`；
- `selected_text()`、`has_selection()`；
- 词移动与按词删除采用 UAX #29 `split_word_bounds` 词段：相邻词段保持独立
  （例如中文逐字词、`don't` 缩写以及 `29.3` 这类小数数值），连续空白、标点
  与 emoji 等非词段合并为一个分隔段；Ctrl+←/→ 与 Ctrl+Backspace/Delete
  会跨过紧邻分隔段。双击落在分隔段上时优先选择右侧词。仍不做语言相关词典
  分词或连字符断词。
- 逻辑行边界与 `wrap::paragraph_ranges` 共用同一组段落分隔符：LF、CR、CRLF、
  U+001C..=U+001E、U+0085、U+2028、U+2029。

移动与删除按字素簇进行：`e + ◌́`、Devanagari `कि`、emoji ZWJ/肤色/区域指示符
等按一个整体处理；阿拉伯语普通字母通常一字母一簇。

### 1.3 撤销、重做与事务

- 历史双上限：最多 200 步，且所有快照文本副本总字节不超过 4 MiB；
- 连续输入在 700 ms 窗口内合并为一步，光标移动/选区变化会打断合并；
- `undo()` / `redo()` / `can_undo()` / `can_redo()` / `undo_depth()` /
  `history_bytes()` / `clear_history()`；
- 事务 API：`begin_transaction()`、`commit_transaction()`、`abort_transaction()`、
  `in_transaction()`；事务可嵌套，提交时只入栈一个撤销步骤，中止恢复事务开始
  时的状态与选区。

### 1.4 编辑 API

`insert_str`、`insert_char`、`backspace`、`delete_forward`、
`delete_word_left/right`、`delete_selection`、`replace_text`、`cut`/`copy`/`paste`
（后两者在控件层通过 `Clipboard` 注入）均维护选区与撤销不变量。
`insert_str` 返回 `bool`，表示是否实际改变文本。

## 2. 控件：TextInput 与 TextArea

### 2.1 TextInput（单行）

`crates/y901-widgets/src/text_input.rs`：

- 单行编辑、光标闪烁、水平滚动跟随光标、占位提示、禁用态；
- `password(true)`：绘制、语义值和 IME 预编辑全部打码；`text()` 仍返回原文；
- 键盘：左右/Home/End、Ctrl/Word 移动、Shift 扩展选区、Ctrl+A、剪切/复制/
  粘贴、Enter 提交（不插入换行）、退格/Delete；粘贴中的换行会被规范化为单行；
- 指针：点击落点、Shift+点击扩展、拖拽选区、按平台双击时间窗选词；
- 提交/Ctrl+Enter/双击窗口等可覆盖；`on_change`、`on_submit`、
  `change_command`、`submit_command` 提供回调与命令出口；命令参数为
  `{"text","len","cursor","anchor"}`；
- 程序侧 `set_text`/`clear` 是外部同步，不触发 `on_change`，避免回写循环；
- `SearchField` 是 `TextInput` 的类型别名，复用同一编辑/IME/无障碍契约。

### 2.2 TextArea（多行）

`crates/y901-widgets/src/text_area.rs`：

- 多行、可选软换行（`wrap(bool)` + `wrap_mode(WrapMode)`：`Word` 按 UAX #14
  词边界、`Character` 只在字素簇边界硬切、`NoWrap` 等价于关闭软换行）、
  垂直/水平滚动、`rows` 影响默认高度；
- `tab_indents(bool)` 默认关闭：开启后 Tab 插入空格（`tab_width`），焦点离开
  改由 `Ctrl+Tab`；这是显式让权，应用需自行保证键盘可达性；
- 含字面 `\t` 的行按制表符拆成多个 shaped 分段：每个分段仍使用**段落级
  Bidi 解析**与真实 shaping，分段之间按**行内像素位置**推进到
  `tab_width × cell_w` 的整数倍制表位；命中、选区、折行与绘制共用同一组
  分段与制表位几何，`\t` 本身不交给后端绘制。换行后的续行会从可视行左缘
  重新计算制表位。只有不支持 shaped 契约的兼容度量后端才回退到逐字符
  cell 的制表位路径；
- `line_numbers(bool)`：左侧行号槽，续行不重复编号；点击/拖拽行号槽按完整
  逻辑行选择；
- `auto_indent(bool)`：回车继承当前行前导空格/制表符，不做语言感知缩进；
- 上下移动保持目标 x（`goal_x`），避免连续移动横向漂移；
- `Ctrl+Enter` 提交，普通 Enter 换行；同样支持回调与命令。

### 2.3 状态保持与重建

两个控件都支持保存/恢复控件状态（选区、滚动、撤销历史等），通过
`UiTree::save_widget_states` / `restore_widget_states` 与
`replace_root_with_widget_states` 接入。进行中的 IME `preedit` 现在随同一份
控件快照迁移，包括可选的预编辑光标与选区偏移；新控件会用恢复后的文本/组合串
和当前几何重新计算候选窗锚点。后端是否保持平台 composition 生命周期仍由平台
实现决定，不能把该迁移等同于真实 IME 验收。

## 3. 视觉映射、Bidi 与选区几何

### 3.1 逻辑字节与视觉停靠点

- 编辑 API 只接受**逻辑 UTF-8 字节偏移**；光标与选区在文本存储上始终是逻辑
  连续区间。
- shaped 行通过 `TextMetrics` 返回视觉停靠点（`TextCaret` / `VisualCaretStop`）。
  RTL 与混合 Bidi 行的 X 不随逻辑偏移单调变化，因此命中反查线性扫描并按
  视觉顺序比较。
- 左右方向键按**视觉相邻**移动，而不是按字节顺序；混合 Bidi 行中这能避免
  “按右键光标向左跳”的错误。Shift+方向键同样按视觉移动扩展选区。
- 点击命中遵循 shaped caret 位置；鼠标落在单词/行号槽时按控件规则扩展为
  词/行选区；Shift+点击不会错误地种下双击状态。
- 真实 Typography 后端发生严格 shaped 结构失败时，控件保持安全空布局与零宽
  几何，不回退 cell 度量或位置猜测；纯 ASCII legacy 与测试替身路径保持原
  兼容行为。失败布局不写入控件缓存。
- 近似排版只用于同帧编辑后的事件兜底；下一次 `render` 必须用真实
  `TextMetrics` 重新校准。布局表缓存的 DPI scale 与 `FontGeneration` 任一
  变化都会强制重排。

### 3.2 混合方向选区

- 一个逻辑选区在混合 Bidi 下可能对应多个不连续的视觉区间；控件返回每一段
  的矩形，而不是错误地画成一个连续大矩形。
- 跨软换行时，结合 shaped 行的绝对源码范围把选区切到各行。
- 选区变化与文本变化的脏区由 `selection_change_dirty_rects` /
  `text_dirty_rects` 等辅助函数计算；矩形选区（矩形选择模式）通过
  `rectangular_selection_ranges` 转成逻辑区间，再交给编辑操作替换。
- 一个 grapheme 被合法 shaping/Bidi 切成多个 fragment 时，选区仍覆盖完整源码
  范围；mapping 只允许合法 UTF-8 边界，不产生 grapheme 内部的 caret 停靠点。

## 4. IME 组合输入

### 4.1 事件契约

平台层发出：

```rust
RawEvent::Ime { text, composition, epoch }
RawEvent::ImePreedit { preedit: Composition, epoch }
RawEvent::ImeDelete { request: TextStoreDeleteRequest }
```

- `composition = true` → 运行时转成 `UiEvent::Compose(text)`：**预编辑**，控件
  只画临时覆盖层并更新候选窗锚点，不写入正文；
- `composition = false` → 运行时转成 `UiEvent::Text(text)`：**提交**，沿用正常
  插入路径并进入撤销历史；
- `ImePreedit` → 运行时转成 `UiEvent::ComposeSnapshot(preedit)`：**完整预编辑
  快照**，同时携带文本、可选 UTF-8 选区/光标以及可选的属性/子句区间；空快照表示结束并清除覆盖层与
  待处理候选窗请求。旧后端可继续使用只带文本的 `Ime { composition: true }`；
- `ImeDelete` → 运行时转成 `UiEvent::DeleteSurroundingText(request)`：平台侧基于
  最近一次只读快照构造的**受控删除事务**。请求携带完整文档中的 UTF-8 半开区间、
  修订号、折叠光标与平台世代；运行时在分发前丢弃过期世代，控件执行前再次核对
  修订号、正文长度、光标、UTF-8 与 UAX #29 字素边界，任一不匹配即 fail closed；
- `epoch` 是平台 IME 事实源的世代；运行时在分发前丢弃与当前世代不匹配的迟到
  事件（`Ime`、`ImePreedit` 与 `ImeDelete` 都检查），避免旧组合串或删除请求落到
  刚获得焦点的新控件。

### 4.2 控件行为

- `TextInput`/`TextArea` 的 `preedit` 使用公开值类型 `y901_ui::Composition`：
  它分离保存未提交文本、可选 UTF-8 选区、可选光标偏移以及规范化的
  `CompositionAttributeRange` / `CompositionClauseRange` 区间，并在
  `set` / `set_with_metadata` / `update` 时钳制、按 UAX #29 字素边界吸附；
  不会进入 `TextBuffer` 或撤销历史。区间端点统一为 UTF-8 字节偏移，写入时
  去掉空区间、确定性排序并去重；属性允许重叠，未知平台属性保守丢弃。
  `set` / `clear` 清空旧元数据，`update` 因文本可能变化也清空旧元数据；
  `set_with_metadata` 提供完整快照。`ComposeSnapshot` 按完整快照替换状态
  （`TextInput` / `TextArea` 经 `TextEdit::set_composition_with_metadata`
  写入，显式 `None` 会清空旧偏移），`TextInput` 在 CRLF/段落分隔符归一化成单行
  空格时把光标/选区/属性/子句都重映射到新串；状态快照会保留整个
  `Composition`。旧 `Compose(text)` 路径保持文本兼容，并把偏移置为 `None`。
- `NumberInput` 同样使用 `Composition` 保存 IME 预编辑：`ComposeSnapshot` 经
  `single_line_text` / `single_line_offset` 归一化单行并重映射选区、光标、属性
  与子句；活动 preedit 不写入数值缓冲、已提交值或撤销历史，提交后按数值规则
  过滤，状态快照保留完整 `Composition`。
- 空 `Compose` 字符串或空 `ComposeSnapshot` 结束组合并清除候选窗请求；提交时
  清空 `preedit` 再写入 buffer；
- 组合期间忽略导航、选区编辑与鼠标操作，防止在未提交字符串上移动光标；
- `preedit()` 只读预览；密码模式下显示为等长 `*`，语义也打码；
- preedit 以完整组合串做方向化 shaping；属性为空时保持整段绘制与统一 1.5px
  下划线，有属性时按 UAX #29 字素边界与 Bidi 视觉 run 分段：`Background` 填
  背景、`Foreground` 通过对同一 shaped 结果的剪辑分区重绘上色（不重新
  shaping/重排），`InputError`/`UnderlineError` 画主题错误色 2px 下划线，
  `TargetConverted`/`TargetNotConverted` 画 2px，`Converted`/`FixedConverted`
  画 1px。RTL 段按视觉 X 定位；密码模式先把属性端点重映射到等长 `*` 显示串，
  非法或越过字符边界的区间保守丢弃。`TextInput`、`TextArea` 与 `NumberInput`
  复用同一按属性分段绘制路径（`NumberInput` 不做密码重映射）；
- 候选窗锚点与绘制的 caret 跟随 preedit 可选光标；未提供光标时保持历史行为
  （落在完整 preedit 的视觉末端）。真实 shaped caret 不可用时退回同一份
  bidi/字宽近似几何，而不是跳到串尾；
- 候选窗位置通过 `EventCtx::set_ime_candidate(pos)` 暴露；需要显式清空时调用
  `clear_ime_candidate()`（仅 `ime_candidate = None` 不会清除树中待处理请求）。
  树层用 `UiTree::take_pending_ime()` 取走并交给平台后端；
- 控件的 `ime_anchor()` 使用与当前 DPI 一致的行高与 shaped caret 位置。
- 控件的 `ime_caret_rect()` 返回同一次布局确认的完整 caret 矩形（宽度为插入符
  宽度、高度为当前行高），未聚焦、未布局或几何无效时返回 `None`；滚动、换行、
  横向滚动与活动 preedit 光标变化都会更新矩形，且其底部与 `ime_anchor()` 的 y
  坐标一致。
- `TextInput` / `TextArea` / `NumberInput` 提供控制级只读 `TextStoreRevision` 与
  `text_store_snapshot(window, capabilities)`：窗口端点必须落在完整文档的 UTF-8
  与字素边界，选区必须完整落在窗口内；密码框（`TextInput`/`TextArea`）、禁用态、
  活动组合态、非完整线性选区（TextArea 矩形选区）与越界请求一律返回 `None`。
  修订号在已提交正文、选区或数值格式等状态变化时递增，瞬时 preedit 生命周期
  不推进修订号，供平台适配器丢弃过期异步请求。
- `Widget::ime_text_store_snapshot(capabilities)` 是默认 `None` 的只读钩子，
  `UiTree::focused_ime_text_store_snapshot(capabilities)` 只查询当前焦点控件。
  `TextInput`、`TextArea`、`NumberInput`、`RichTextEditor`、`Table` 的编辑单元格
  与 `CommandPalette` 查询框均返回包含完整选区（无选区时为末尾插入点）、两端
  吸附到字素簇边界、围绕选区截取且不超过 4000 UTF-8 字节的窗口；
  `RichTextEditor` 还要求窗口落在当前连续可编辑段落组内。完整选区本身超过
  4000 字节、无法构成合法窗口、密码/禁用态、活动组合态、只读代码块或越界请求
  均返回 `None`，不裁剪、不猜测。六类控件也都在同一帧发布与 `ime_anchor()` 底边
  一致的完整 `ime_caret_rect()`；编辑内容、选区、光标与活动 preedit 光标变化
  会刷新或失效对应几何，已提交内容/选区变化推进修订号（瞬时 preedit 生命周期
  不推进）。
- 删除/替换事务只在当前焦点控件仍匹配请求时执行。成功删除或替换会清空
  `preedit` 与待处理候选窗、写回已提交区间并推进修订号；preedit 本身不推进
  修订号，因此“组合开始前捕获、组合中执行”的请求只要正文与选区未变仍可按设计
  成功。`TextInput`/`TextArea`/`NumberInput`/`RichTextEditor` 将成功写回纳入
  撤销历史；`RichTextEditor` 只允许当前连续可编辑段落组内的区间，代码块、跨组
  与陈旧请求 fail closed。`CommandPalette` 删除/替换后重建过滤并要求 `Relayout`；
  `Table` 只更新当前编辑单元格缓冲、清除错误态且没有与独立文本控件相同的撤销
  历史。`NumberInput` 拒绝含行分隔符的替换，写回前按数值规则过滤候选文本，
  过滤后没有有效文本变化时整体拒绝，不静默删除原区间。所有请求在修订号/正文/
  选区/字素边界不匹配、控件未聚焦、密码/不可编辑或越界时拒绝；`TextArea` 还拒绝
  矩形选区状态。

### 4.3 平台接线与边界

平台元数据支持并不完整，边界如下：

- **Windows**：保留手写 IMM 绑定作为回退，并接入受限 TSF 适配层
  （`crates/y901-backend-win32/src/ime/tsf.rs` 与 `tsf_state.rs`）。
  IMM 路径覆盖 `WM_IME_*` 组合/提交、候选窗定位、失焦取消与来源世代隔离；
  `GCS_CURSORPOS` 把 UTF-16 光标位置换算为 UTF-8 字节偏移，`GCS_COMPATTR`/
  `GCS_COMPCLAUSE` 转换为 UTF-8 属性/子句区间。TSF 路径以
  `ITextStoreACP`/`ITfContextOwnerCompositionSink` 同步焦点控件的只读
  `TextStoreSnapshot`、caret rectangle、`screen_ext` 与商定会话，按
  owner/source/epoch 隔离主窗口和原生弹层，并把组合/提交转换为
  `ImePreedit` 与受控 `ImeReplace`；TSF 接管来源时抑制重复的 IMM 消息，初始化
  失败则回退 IMM32。`TsfDocument` 对锁、选区、revision、UTF-16/UTF-8 边界、
  帧过期与在途替换 fail closed；当前 TSF 预编辑只投影文本/光标/选区，属性/子句
  仍由 IMM/IBus/Web 路径提供。真实 Microsoft Pinyin/日韩输入法、候选窗、高 DPI
  与多显示器验收仍未执行（**NOT VERIFIED**）。
- **Linux/X11**：`ime` 模块基于 D-Bus 的 IBus 客户端（独立线程 + 非阻塞
  `try_recv`），失焦/切换 owner 时 reset；`UpdatePreeditText` 的字符光标位置
  换算为 UTF-8 字节偏移后通过 `ImePreedit` 发出，`HidePreeditText` 发出空快照；
  IBus 不可用或 D-Bus 不可达时降级为 `NoIme`，按键原样放行，行为与无 IME
  完全一致。`UpdatePreeditText` 与 `UpdatePreeditTextWithMode` 都会解析
  `IBusAttrList`：下划线/错误与前景/背景色按 Unicode 标量索引换算为 UTF-8
  区间；IBus 无独立子句表，子句保持为空。IBus 能力位已声明
  `SURROUNDING_TEXT`，帧边界把焦点控件的有界只读快照换算为相对窗口起点的
  Unicode 标量索引并通过 `SetSurroundingText` 提交；相同载荷去重、组合态保留
  旧上下文、焦点切换/FocusIn/FocusOut 清缓存后重发，非组合态失去快照时清空旧
  上下文。候选窗 `SetCursorLocation` 在锚点与焦点控件完整 caret 矩形底边一致
  且主窗口为 owner 时提交完整矩形（取整至少 1×1），宿主改写或几何非法时退回
  1×1 锚点。IBus `DeleteSurroundingText(offset, n_chars)` 按 Unicode 标量换算为
  UTF-8 字素边界请求并经 `RawEvent::ImeDelete` 发出，绑定当前世代与快照修订号。
  真实中文输入法运行验收为 **NOT VERIFIED**；X11 已支持死键/Compose
  （系统 Compose 表 + 内置西欧后备，IME 仍优先）与私有 XKB 多 group 布局切换
  （Xvfb 测试通过），真实桌面布局验收仍未完成。
- **Linux/Wayland（实验性）**：`zwp_text_input_v3` 在 `enable` 的同一批
  double-buffered 请求中提交 `set_surrounding_text`（窗口内 UTF-8 字节偏移、
  4000 字节上限、NUL 拒绝）、`set_cursor_rectangle` 与
  `set_text_change_cause`；IME 提交后的变化标记为 `InputMethod`，其他编辑/选区
  变化标记为 `Other`。`set_cursor_rectangle` 把物理像素锚点/完整 caret 矩形
  按窗口 scale 换算为 surface-local 逻辑坐标，宽高至少 1；锚点不匹配或几何
  非法时保留 1×1 锚点。活动组合态保留组合前上下文，组合完成后再发送新正文；焦点
  移到密码/禁用/非文本控件且无活动组合时清除旧上下文，`disable`/`Enter`/`Leave`
  丢弃缓存。`delete_surrounding_text(before_bytes, after_bytes)` 以 UTF-8 字节
  构造请求，只有可用快照、能力位允许且区间位于当前只读窗口与字素边界内才发出；
  callback 时绑定 `done` 的世代，同一 pending 请求被后续删除覆盖。真实
  compositor 与输入法运行验收为 **NOT VERIFIED**。
- **Web**：隐藏 `input`/`textarea` 承接浏览器 IME，支持 `composition` 与
  `web-editable-mirror` 下的可编辑镜像；`compositionupdate` 在组合串于当前
  代理值中唯一可定位且 DOM 选区端点有效时，把 UTF-16 选区换算为 preedit 相对
  UTF-8 偏移并通过 `ImePreedit`/`ComposeSnapshot` 发出。重复且无法由选区消歧
  的组合串、越界选区、代理对内部偏移或选区落在组合串之外时，只保留 preedit
  文本，不猜测光标/选区。提交/取消/失焦仍沿用既有生命周期。真实浏览器 IME
  选区语义、跨浏览器行为与读屏器验收为 **NOT VERIFIED**。

## 5. 无障碍与平台缺口

- 文本输入框提供可访问名称、值、只读/禁用/密码等语义；敏感字段在出口脱敏。
- 原生 AccessKit 出口已实现 selection/caret 映射：非敏感文本控件导出合成的
  `Role::TextRun` 子节点、字素级 `character_lengths`、`TextSelection` 与
  `SetTextSelection` 动作；平台动作按 UTF-8 字节偏移回派并在控件内吸附到字素
  边界。密码框不导出选区。
- Web 只读 ARIA 镜像不复制选区；Web 编辑焦点由隐藏原生输入代理持有。字符级
  选区几何（屏幕放大镜）与真实平台读屏器验收仍未完成。
- Linux Orca/AT-SPI、Windows Narrator/UIA、浏览器真实读屏器与 IME 验收均未在
  当前候选版本重跑，不能以单元测试代替。

## 6. 测试与验证入口

| 范围 | 源码/测试 |
|---|---|
| 缓冲区不变量、字素删除、撤销/事务 | `crates/y901-ui/src/text.rs` `tests` |
| IME `Composition` 吸附、更新与清零 | `crates/y901-ui/src/text.rs` `tests` |
| `TextStoreSnapshot` fail-closed、Wayland/IBus 删除请求与过期校验 | `crates/y901-ui/src/text_store.rs` `tests` |
| IME 世代过滤与删除事件路由 | `crates/y901-runtime/src/runtime.rs` `ime_*epoch*` |
| Win32 IMM 属性/子句转换 | `crates/y901-backend-win32/src/ime.rs` `ime_source_tests` |
| Win32 TSF 状态机与 IME 来源生命周期 | `crates/y901-backend-win32/src/ime/tsf_state.rs` `tests`、`window.rs` `ime_focus_cycle_tests` |
| IBus 属性列表与 surrounding/delete 解析 | `crates/y901-backend-x11/src/ime/ibus.rs` `tests` |
| Wayland surrounding/delete/caret 投影 | `crates/y901-backend-wayland/src/window.rs` `ime_*` / `surrounding_*` |
| 六类控件删除/替换事务、撤销与旧请求拒绝 | `text_input.rs`、`text_area.rs`、`command_palette.rs`、`table.rs`、`rich_text_editor.rs`、`number_input.rs` 的 `ime_delete_surrounding_text_*` / `ime_replace_text_range_*`（`number_input.rs` 另含 `ime_*` preedit/几何/状态回归） |
| preedit 属性分段绘制、RTL 视觉顺序与密码重映射 | `text_input.rs` `ime_preedit_attributes_*`、`masked_preedit_remaps_*`；`text_area.rs` `ime_preedit_attributes_*` |
| 折行、kinsoku、软换行几何 | `crates/y901-ui/src/wrap.rs`、`crates/y901-widgets/src/text_area.rs` `tests` |
| shaping/Bidi 光标、命中、选区 | `text_input.rs` / `text_area.rs` 的 `shaped_*`、`mixed_bidi_*`、`ime_*` 测试 |
| mapping 与布局验证 | `crates/y901-render/src/text/layout.rs`、`crates/y901-render/src/text/mapping.rs` |
| 鲁棒性 | `crates/y901-ui/tests/robustness.rs`、`crates/y901/tests/reconcile_event_robustness.rs` |

常用命令（独立 `CARGO_TARGET_DIR`）：

```powershell
cargo test -p y901-ui --lib text
cargo test -p y901-widgets --lib text_input
cargo test -p y901-widgets --lib text_area
cargo test -p y901-widgets --lib number_input
cargo test -p y901-ui --test robustness
```

## 7. 已知限制

- 不提供富文本/多样式 inline 编辑；`RichText` 只做显示与方向排版。
- 没有语言词典分词、拼写检查、语法高亮或代码补全。
- `TextBuffer` 本身不折行、不做 Bidi 重排；视觉结果依赖控件的 shaped 布局。
- 控件状态快照会迁移进行中的 `preedit`，但尚无独立的 IME composition
  事务层；后端取消/重启 composition 的平台语义仍需真实验收。
- Win32/X11 已产生 `Composition` 的光标/选区以及属性/子句区间，Web 仅在 DOM
  组合数据一致时投影文本/光标/选区；控制级只读 `TextStoreSnapshot` 与完整
  `ime_caret_rect()` 已实现；X11 IBus 与实验性 Wayland 已接入有界只读
  surrounding-text 与受控删除事务，并在锚点与 caret 底边匹配时投影完整 caret
  矩形（Win32 IMM 仍只提交锚点；TSF 适配通过 `GetTextExt`/`GetScreenExt` 投影
  当前 caret 窗口与屏幕矩形）；Win32 TSF `ITextStoreACP` 适配已实现并带单测，
  但 TSF 属性/子句、reconversion、完整文本服务语义与真实输入法运行时验收仍未
  完成。详见
  [design/ime-composition-metadata.md](design/ime-composition-metadata.md)。
- Web 只读 ARIA 镜像不提供字符级选区几何；真实平台读屏器验收未完成。

相关文档：[TEXT_PIPELINE.md](TEXT_PIPELINE.md)、[I18N.md](I18N.md)、
[LAYOUT.md](LAYOUT.md)、[COMPONENT_CATALOG.md](COMPONENT_CATALOG.md)、
[ACCESSIBILITY.md](ACCESSIBILITY.md)、[WINDOW_GUIDE.md](WINDOW_GUIDE.md)。
