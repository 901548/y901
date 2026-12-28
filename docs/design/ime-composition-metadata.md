# IME 组合区间元数据：设计记录

> 状态：**已实现**组合属性与子句元数据模型、Win32 IMM / X11 IBus 填充、
> `TextInput` / `TextArea` / `NumberInput` / `RichTextEditor` 控制级只读
> `TextStoreSnapshot` 与完整
> `ime_caret_rect`，以及按属性分段的覆盖层绘制（背景、前景色与语义下划线，
> 含 RTL 视觉顺序和密码模式偏移重映射）。X11 IBus 与实验性 Wayland
> `zwp_text_input_v3` 已接入有界只读 surrounding-text（组合态保护、字符/字节
> 索引转换与焦点切换清理），并把与锚点匹配的完整 caret 矩形投影到候选窗
> 协议（X11 `SetCursorLocation`、Wayland `set_cursor_rectangle`）。六条现有
> 可编辑路径（`TextInput`、`TextArea`、`CommandPalette`、`Table` 编辑单元格、
> `RichTextEditor`、`NumberInput`）已实现 revision/epoch/字素边界校验的受控
> `DeleteSurroundingText` / `ReplaceTextRange` 事务。
> Win32 已接入受限 TSF `ITextStoreACP` 适配层，并具备
> `TsfCompositionMetadata` 的 display attribute 投影、clause 值模型与 sink
> `OnAttrsChange`/`OnLayoutChange`/`OnStatusChange` 通知模型；COM 侧已在同步只读
> edit session 内有界读取 `GUID_PROP_ATTRIBUTE` 并解析 display attributes（含
> 私有 `fBoldLine`/`crLine` 与经 `GetSysColor` 解析的系统颜色）。TSF 标准预定义
> 属性中没有 `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，
> 因此 TSF clause 读取保持为空、不伪造；公共
> `CompositionAttribute` 尚无下划线粗细/颜色变体；IMM32 兼容层仍解析
> `GCS_COMPCLAUSE`。
> Web 已通过 `beforeinput` 实现受控 surrounding-delete（fail-closed、revision/
> epoch/字素边界校验，并抑制下一帧前重复请求）；**未实现** Web 属性投影。
> 真实平台输入法运行验收仍为 **NOT VERIFIED**。
> 相关：[TEXT_EDITING.md](../TEXT_EDITING.md)、[API_STABILITY.md](../API_STABILITY.md)。

## 1. 问题与边界

`Composition` 已能保存预编辑文本、UAX #29 吸附后的选区/光标，但平台输入法
还会给出：

- Win32 `GCS_COMPATTR`：逐字符语义属性（输入、已转换、候选目标、错误等）；
- Win32 `GCS_COMPCLAUSE`：UTF-16 code unit 边界组成的候选子句；
- IBus `IBusAttrList`：下划线/错误下划线以及前景/背景色，索引按 Unicode 标量计。

这些信息是预编辑覆盖层的辅助语义，不是正文，也不能影响 `TextBuffer`、撤销历史
或提交文本。值模型、平台来源解析和覆盖层分段绘制彼此独立：属性装饰本身只读
规范化后的属性并装饰现有 shaped preedit，不重新 shaping 或改变提交文本；
surrounding-text 与删除事务是独立的控制级/平台契约。

## 2. 冻结的数据契约

```rust
pub enum CompositionAttribute {
    Input,
    TargetConverted,
    Converted,
    TargetNotConverted,
    InputError,
    FixedConverted,
    Underline,
    UnderlineError,
    Foreground(u32),
    Background(u32),
}

pub struct CompositionAttributeRange {
    pub start: usize,
    pub end: usize,
    pub attribute: CompositionAttribute,
}

pub struct CompositionClauseRange {
    pub start: usize,
    pub end: usize,
}
```

不变量：

1. 区间偏移统一为 `Composition::text()` 的 UTF-8 字节偏移，不是 UTF-16 code
   unit、字符索引或 UTF-16 字节偏移。
2. 写入 `Composition` 时，所有端点先钳制到文本末尾，再按 UAX #29 扩展字素簇
   边界吸附；空区间被删除，输出按 `(start, end, attribute)` 确定性排序并去重。
3. 属性区间允许重叠（例如下划线与前景色），调用方不得假定互不相交；子句区间
   只表示平台来源，不承诺语言学正确性。
4. 每次 `set` / `set_with_metadata` / `clear` 都是完整快照。`update` 可能改变
   文本，因此会清空旧的属性与子句区间，绝不把上一份文本的区间挂到新文本上。
5. 不认识的平台属性码保守丢弃，不猜测为已知语义；空文本快照等价于 `clear`。

## 3. API 与兼容性

- 保留 `Composition::set`、`update`、`clear`、`selection`、`cursor` 的既有语义。
- 新增完整快照入口：
  `Composition::set_with_metadata(text, selection, cursor, attributes, clauses)`。
- 复用编辑会话的调用方通过
  `TextEdit::set_composition_with_metadata(text, selection, cursor, attributes, clauses)`
  提交完整组合快照；`TextInput` / `TextArea` 的 `ComposeSnapshot` 路径均经由
  该入口更新状态，不再绕过 `TextEdit` 直接写 `Composition`。
- `NumberInput` 同样在 `ComposeSnapshot` 中经 `single_line_text` /
  `single_line_offset` 归一化单行并重映射元数据，但其数值过滤发生在提交或受控
  写回阶段；`RichTextEditor` 直接保存完整组合快照，在代码块或不可组合位置
  fail closed。
- 新增只读快照 `attributes()` 与 `clauses()`，以及根 re-export
  `y901_ui::{CompositionAttribute, CompositionAttributeRange, CompositionClauseRange}`。
- `TextInput` 与 `NumberInput` 在单行分隔符归一化时把属性/子句端点通过
  `single_line_offset` 重映射到归一化串；`TextArea` 原样保留。
  `TextInput`/`TextArea`/`NumberInput`/`RichTextEditor` 都把完整 `Composition`
  放入控件状态快照。
- `TextInput` / `TextArea` / `NumberInput` / `RichTextEditor` 暴露
  `text_store_revision()` 与 fail-closed 的 `text_store_snapshot(window, capabilities)`：
  仅接受完整字素边界窗口、包含完整选区的窗口与合法线性选区，密码框、禁用态、
  活动组合态、越界窗口或非字素边界一律返回 `None`；`TextArea` 还拒绝矩形选区，
  `RichTextEditor` 进一步限制在当前连续可编辑段落组内。快照只表示控制级只读文档
  事实，不等同于平台 TextStore 已接线。
- 新增 `TextStoreCapabilities::delete_surrounding_text`、
  `TextStoreDeleteRequest::{from_wayland, from_ibus, matches_buffer}`、
  `TextStoreReplaceRequest`、`RawEvent::ImeDelete` / `ImeReplace` 与
  `UiEvent::DeleteSurroundingText` / `ReplaceTextRange`。请求只携带经过校验的
  绝对 UTF-8 半开区间、修订号、折叠光标、文档长度与平台世代，不携带正文；控件
  执行写回前必须再次匹配当前修订号、正文、选区与字素边界，任何过期或无法证明
  安全的请求都 fail closed。瞬时 preedit 不推进修订号，因此组合开始前捕获的快照
  在组合期间仍可用于删除/替换；不可编辑、密码、非折叠选区或未声明能力时构造
  请求直接返回 `None`。
- `Widget::ime_caret_rect()` 在 `TextInput` / `TextArea` / `NumberInput` /
  `RichTextEditor` / `Table` 编辑单元格 / `CommandPalette` 查询框上返回与主窗口
  坐标一致的完整 caret 矩形；未布局、未聚焦或几何无效时返回 `None`，并随滚动、
  换行和活动 preedit 光标更新。X11 IBus 与实验性 Wayland 会在帧边界把与
  `ime_anchor()` 底边匹配的完整矩形投影为 `SetCursorLocation` /
  `set_cursor_rectangle`；锚点被宿主改写、缺失矩形或尺寸非法时保持 1×1 锚点。
  Win32 IMM 仍只提交锚点；TSF 适配通过 `GetTextExt`/`GetScreenExt` 提供当前
  caret 窗口与屏幕矩形，真实候选窗/多显示器验收仍未完成。
- `Widget::ime_text_store_snapshot(capabilities)` 是带默认 `None` 实现的只读
  钩子；`UiTree::focused_ime_text_store_snapshot(capabilities)` 只查询当前焦点
  控件。`TextInput` / `TextArea` / `NumberInput` / `RichTextEditor` / `Table`
  编辑单元格 / `CommandPalette` 查询框返回包含完整选区、两端吸附到字素簇边界且
  不超过 4000 UTF-8 字节的窗口；`RichTextEditor` 还限制在当前连续可编辑段落组
  内。密码/禁用态、活动组合态、非完整线性选区（TextArea 矩形选区）、只读代码块
  与非法窗口一律返回 `None`。快照偏移始终是完整正文的 UTF-8 字节坐标；写回仅
  通过上述受控删除/替换事务，不提供无校验的任意范围写入。
- 该类型是 `0.16.0` 新增面；旧调用方无需改动，因为既有构造与更新方法
  保持签名不变。

## 4. 平台映射

### 4.1 Win32 IMM

- `GCS_COMPATTR` 字节码映射：
  `0x00 Input`、`0x01 TargetConverted`、`0x02 Converted`、
  `0x03 TargetNotConverted`、`0x04 InputError`、`0x05 FixedConverted`。
- 属性数组兼容 UTF-16 code unit 长度与 Unicode 标量长度两种口径；代理对按首项
  属性作为一个 UTF-8 区间，不拆分字符；相邻同属性段合并。
- `GCS_COMPCLAUSE` 的 UTF-16 边界按数值排序、去重、钳制，再生成相邻 UTF-8
  字节区间；少于两个有效边界时为空。
- `ImeState::clear`、新组合串、提交与 `WM_IME_ENDCOMPOSITION` 都会清除旧属性/
  子句，避免陈旧元数据跨事件存活。

### 4.2 X11 IBus

- `UpdatePreeditText` 与 `UpdatePreeditTextWithMode` 都解析 `IBusText` 的
  `IBusAttrList`；容错接受直接数值字段与 `Variant` 包裹字段。
- IBus 属性类型 `1` 为下划线、`2` 前景色、`3` 背景色；下划线值 `4` 映射
  `UnderlineError`，其余非零值映射 `Underline`。索引从 Unicode 标量换算为
  UTF-8 字节偏移。未知类型、拒绝的区间与越界退化区间被忽略。
- IBus 没有与 Win32 `GCS_COMPCLAUSE` 对应的独立子句表，因此 `clauses` 保持为空。
- 能力位声明 `SURROUNDING_TEXT`；帧边界从焦点控件读取只读快照并通过
  `InputContext.SetSurroundingText(text, cursor, anchor)` 发送。值模型的 UTF-8
  字节偏移在平台边界换算为相对窗口起点的 **Unicode 标量索引**并保留选区方向；
  相同载荷去重，组合态、窗口不可用或不可编辑时 fail closed。控件焦点切换
  （Reset）、窗口 FocusIn/FocusOut 会清掉缓存并在下一帧重新发送最新上下文；
  非组合态失去快照时发送空上下文，避免旧控件文本残留到密码/非文本控件。
  候选窗定位仍走 `SetCursorLocation`；当 `Host::ime_position` 返回的锚点与焦点
  控件完整 caret 矩形底边一致且主窗口为 owner 时投影完整矩形，否则退回 1×1。
- `DeleteSurroundingText(offset, n_chars)` 按 Unicode 标量换算为完整文档的
  UTF-8 字素边界，经 `TextStoreDeleteRequest::from_ibus` 绑定当前世代并发出
  `RawEvent::ImeDelete`；陈旧修订号、非折叠选区或越界请求在信号解析/控件写回
  阶段 fail closed。

### 4.3 Web

浏览器 `compositionupdate` 不暴露属性/子句列表；Web 继续发送文本、可选光标/
选区，不伪造属性。DOM 歧义时仍退回文本-only。

普通 hidden `<input>`/`<textarea>` 代理还监听 `beforeinput`：当焦点控件导出可编辑
且声明 `delete_surrounding_text` 的快照、DOM 值与有界窗口一致、折叠 DOM caret
与快照光标精确匹配且不越过未验证窗口边缘时，将 `deleteContentBackward`/
`deleteContentForward`、按词与软换行删除意图映射为经 revision/epoch/UTF-8 与
UAX #29 字素边界校验的 `TextStoreDeleteRequest`；仅构造成功后 `preventDefault()`
并排入下一帧，其余情形放行浏览器默认行为。下一帧前相同 revision/epoch/光标/
区间的重复请求会去重，因此同一帧内连续快速删除可能只合并处理一次（已知取舍）。

### 4.4 Wayland `zwp_text_input_v3`

- 与 `set_content_type` / `enable` / `set_cursor_rectangle` 同一批双缓冲请求
  提交 `set_surrounding_text(text, cursor, anchor)`；索引与值模型同为窗口内
  UTF-8 字节偏移，文本超过 4000 字节或含 NUL 时 fail closed。
- `set_content_type` 在首次启用时先于 `enable` 发送，随后仅在焦点控件映射变化
  或 disable 后重新 enable 时重发并提交。映射是保守的：敏感语义→
  `Password`/`SensitiveData`，`NumberInput`→`Number`，显式多行文本→
  `Multiline`，其余 `Normal`/`None`；当前协议无 `Search` purpose，搜索控件
  回退 `Normal`/`None`，不伪造未知枚举。
- 内容/选区变化时发送 `set_text_change_cause`（IME 提交后的变化为
  `InputMethod`，其他编辑/选区/鼠标变化为 `Other`）；活动组合态保留组合前
  上下文，组合完成后再发送新正文，避免截断输入法状态。
- `set_cursor_rectangle` 使用 surface-local 逻辑坐标：物理像素的锚点/完整
  caret 矩形按窗口 scale 换算，宽高至少 1；仅当锚点与 caret 底边匹配时投影
  完整矩形，其余情况保留 1×1 锚点。
- 焦点移到不支持 surrounding-text 的控件（密码、禁用或非文本）且无活动组合
  时清除旧上下文并 commit；`disable` / `Enter` / `Leave` 会丢弃缓存，下一次
  `enable` 的同一 commit 重发 surrounding-text。
- `delete_surrounding_text(before_bytes, after_bytes)` 以 UTF-8 字节参数构造
  请求，仅在快照可编辑且声明删除能力时发出；callback 时使用同一 `done` 世代，
  最新 pending 请求覆盖旧请求，`disable`/`Enter`/`Leave` 丢弃待发删除。

### 4.5 Win32 TSF

- `ime/tsf_metadata.rs` 定义与 `TF_ATTR_*`、`TF_LS_*`、`TF_CT_*` 常量对齐的
  纯值模型，把 `TsfDisplayAttribute` 映射为语义属性、下划线与颜色；
  `TsfDisplayAttribute` 保留 `fBoldLine`/`crLine`，COM 读取边界将合法
  `TF_CT_SYSCOLOR` 索引经 `GetSysColor` 解析为 RGB24，非法索引 fail closed。
- `TsfCompositionMetadata::project` 以当前实际插入的 UTF-16 区间裁剪属性/子句，
  拒绝或收缩落在代理对内部分割边界，再换算为 `Composition` 的 UTF-8 字节区间；
  组合文本替换时由 `TsfDocument` 重新投影，避免旧区间挂到新文本上。
- `TsfDocument` 将几何变化与可编辑→只读状态变化去重，并在锁释放、sink 未被
  抑制后发出 `OnLayoutChange(TS_LC_CHANGE, TSF_VIEW_COOKIE)` /
  `OnStatusChange`；组合属性出现、变化、清空或结束时按受影响 ACP 并集范围发出
  `OnAttrsChange(..., [GUID_PROP_ATTRIBUTE])`，且仅在 sink mask 含
  `TS_AS_ATTR_CHANGE` 时调用。`tsf.rs` 的 fake-sink 测试覆盖锁内延迟、稳定
  view cookie、属性变更 mask 与状态去重。
- `ime/tsf_display.rs` 在同步只读 edit session（`TF_ES_SYNC | TF_ES_READ`）中
  读取 `GUID_PROP_ATTRIBUTE`：经 `ITfProperty::EnumRanges` 枚举当前组合范围内的
  属性段（上限 128 段），接受 `VT_EMPTY` 空段与 `VT_I4` GUID atom，始终调用
  `VariantClear`，再经 `ITfCategoryMgr` / `ITfDisplayAttributeMgr` 解析并校验
  `TF_DISPLAYATTRIBUTE`（含 `fBoldLine` / `crLine`）；任何失败、越界、重叠或
  超限都 fail closed 为空 metadata。`TsfComStore::OnUpdateComposition` 用新范围
  （或 composition range）读取并在替换组合文本时随 `TsfDocument` 重新投影。
- 当前边界：TSF clause 读取仍为空（TSF 标准无 `GUID_PROP_COMPCLAUSE` 预定义属性，
  子句边界不能仅由显示属性范围可靠恢复，不伪造该属性）；IMM32 兼容层保留 `GCS_COMPCLAUSE`
  解析。公共 `CompositionAttribute` 尚无下划线粗细/颜色变体，因此
  `fBoldLine` / `crLine` 保留在私有 metadata 中参与变更检测但不伪造公共投影；
  `FindNextAttrTransition` 因没有通用 ACP 属性索引而返回“未找到”空结果，
  `RequestAttrsAtPosition` / `RequestAttrsTransitioningAtPosition` 返回空查询。
  任何属性读取失败都只产生空 metadata，不影响组合文本提交。

## 5. 覆盖层绘制

`TextInput`、`TextArea`、`NumberInput` 与 `RichTextEditor` 共用覆盖层绘制路径；
它只消费当前 `Composition` 和已 shaped 的显示串，不修改正文、选区、撤销历史或
平台组合生命周期。

- 属性为空时保持原有整段绘制与统一 1.5px 下划线；有属性时按 UAX #29 字素
  边界和 Bidi 视觉 run 切成绘制段，优先使用 shaped caret/visual caret 的
  真实 X，缺少 shaped 停靠点时按 run 内实测宽度缩放到 run 边界。
- 前景色与背景色按 `0x00RRGGBB` 解释。背景先填充到完整行高；前景通过裁剪
  同一份 shaped 结果的视觉区间并用目标颜色重绘实现，不重新 shaping、不改变
  字形顺序或排版宽度；所有 clip push/pop 成对。
- 下划线语义：`InputError` / `UnderlineError` 使用主题错误色与 2px；
  `TargetConverted` / `TargetNotConverted` 使用默认色与 2px；
  `Converted` / `FixedConverted` 使用默认色与 1px；其余（含 `Input` /
  `Underline` 或无下划线属性）保持默认 1.5px。重叠属性按错误、强调、细线优先，
  相邻同色同宽区间合并。
- RTL 段按视觉 X 映射：逻辑首字在视觉右端；混合方向文本按各视觉 run 分别计算，
  不把逻辑字节顺序误当成屏幕顺序。
- 密码模式先按字符显示为等长 `*`，再把原始 UTF-8 属性端点经字符映射到显示串；
  仅保留两端都落在合法字符边界的区间，因此不会泄露原文属性位置。

## 6. 测试与验证

- `crates/y901-ui/src/text.rs`：属性/子句规范化、清空、排序、去重、重叠保留与
  全字节偏移不 panic。
- `crates/y901-backend-win32/src/ime.rs`：UTF-16/标量属性口径、代理对、相邻合并、
  未知属性、子句排序钳制与 `clear` 清空。
- `crates/y901-backend-win32/src/ime/tsf_display.rs`：VARIANT 解码与
  `VariantClear`、display attribute/颜色转换与非法值拒绝、范围越界/重叠/128 段
  上限 fail closed。
- `crates/y901-backend-x11/src/ime/ibus.rs`：真实序列化形状的 `IBusText`/
  `IBusAttrList`/`IBusAttribute` 提取、标量索引换算、错误/颜色映射与非法区间丢弃；
  surrounding-text 窗口内字符索引换算、选区方向保留与不可编辑/未协商能力时
  fail closed；`DeleteSurroundingText` 参数提取、世代绑定与请求构造。
- `crates/y901-backend-wayland/src/window.rs`：`set_surrounding_text` 的窗口内
  UTF-8 字节偏移、4000 字节上限、NUL 拒绝与不可编辑/未协商能力时 fail closed；
  `delete_surrounding_text` callback/`done` 世代与最新 pending 覆盖。
- `crates/y901-ui/src/text_store.rs` 与 `crates/y901-runtime/src/runtime.rs`：
  快照 fail-closed、Wayland/IBus 区间换算、修订号/字素边界复验、跨控件旧请求
  拒绝，以及运行时 IME 世代过滤。
- `crates/y901-widgets/src/text_input.rs` / `text_area.rs` / `number_input.rs` /
  `rich_text_editor.rs`：快照替换、单行分隔符重映射、控件状态往返保留、只读
  `TextStoreSnapshot` fail-closed 规则与 `ime_caret_rect` 的布局/滚动/preedit
  跟踪；按属性分段绘制的背景/错误下划线/前景裁剪、RTL 视觉坐标和密码显示串
  重映射均断言最终渲染结果（`NumberInput` 额外覆盖数值过滤、禁用/状态恢复
  fail-closed，`RichTextEditor` 覆盖代码块与跨组拒绝）。
  `table.rs` 与 `command_palette.rs` 的编辑单元格/查询框也发布同帧
  `ime_caret_rect()`，在已提交文本或光标变化时推进只读 `TextStoreSnapshot`
  修订号，活动 preedit 变化只使上一帧坐标缓存失效；长文本窗口有界、组合态与
  禁用表格 fail closed。
  六类控件均有 `ime_delete_surrounding_text_*` / `ime_replace_text_range_*`
  回归，覆盖成功删除、旧修订号拒绝、字素簇边界、活动组合取消、撤销/过滤重建
  差异；`RichTextEditor` 另覆盖代码块/跨组拒绝，`NumberInput` 另覆盖行分隔符
  拒绝、过滤后无变化整体拒绝与 preedit 状态迁移。

真实 Windows 输入法与真实 Linux IBus 的运行时显示、候选窗和焦点生命周期仍属于
人工/平台验收，不由这些单元测试替代。

## 7. 后续边界

- Win32 TSF 适配已覆盖 `ITextStoreACP` 文档锁、选区、文本读写、组合 sink、
  owner/source/epoch 隔离与原生弹层生命周期，并接入有界的
  `GUID_PROP_ATTRIBUTE` 读取器、display attribute 投影与 clause 值模型/裁剪、
  系统颜色解析与 sink 通知模型；但 TSF clause 来源仍为空（TSF 标准无
  `GUID_PROP_COMPCLAUSE` 预定义属性，且不能仅由显示属性范围可靠恢复）、公共下划线粗细/颜色投影、reconversion 与完整
  `ITfTextInputProcessor` 服务仍未实现，真实 TSF 输入法下的属性链端到端验证
  仍为 **NOT VERIFIED**；IMM32 兼容层仍作为回退。现有控制级删除事务与受控
  `ImeReplace` 不等同于任意平台 TextStore 读写。
- X11/IBus 与 Wayland 的完整 caret rectangle 投影只在单元测试层验证坐标换算与
  fail-closed 规则，尚缺真实输入法与 compositor 的候选窗/尺寸验收；Win32 IMM
  仍只提交 `SetCursorPos` 锚点，TSF 候选窗与多显示器定位也尚未真机验收。
- Web 属性投影与跨浏览器 IME e2e；Web surrounding-delete 仅有单测/伪状态
  覆盖，真实浏览器输入法行为仍未验收。
- 真实 Windows 输入法、Linux IBus 与浏览器 IME 的像素/交互验收。
