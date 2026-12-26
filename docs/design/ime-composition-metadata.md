# IME 组合区间元数据：设计记录

> 状态：**已实现**组合属性与子句元数据模型、Win32 IMM / X11 IBus 填充、
> `TextInput` / `TextArea` 控制级只读 `TextStoreSnapshot` 与完整
> `ime_caret_rect`，以及按属性分段的覆盖层绘制（背景、前景色与语义下划线，
> 含 RTL 视觉顺序和密码模式偏移重映射）。X11 IBus 与实验性 Wayland
> `zwp_text_input_v3` 已接入有界只读 surrounding-text（组合态保护、字符/字节
> 索引转换与焦点切换清理），并把与锚点匹配的完整 caret 矩形投影到候选窗
> 协议（X11 `SetCursorLocation`、Wayland `set_cursor_rectangle`）。**未接入**
> Win32 TSF 文本服务与平台 TextStore 读写，**未实现** Web 属性投影。真实平台
> 输入法运行验收仍为 **NOT VERIFIED**。
> 相关：[TEXT_EDITING.md](../TEXT_EDITING.md)、[API_STABILITY.md](../API_STABILITY.md)。

## 1. 问题与边界

`Composition` 已能保存预编辑文本、UAX #29 吸附后的选区/光标，但平台输入法
还会给出：

- Win32 `GCS_COMPATTR`：逐字符语义属性（输入、已转换、候选目标、错误等）；
- Win32 `GCS_COMPCLAUSE`：UTF-16 code unit 边界组成的候选子句；
- IBus `IBusAttrList`：下划线/错误下划线以及前景/背景色，索引按 Unicode 标量计。

这些信息是预编辑覆盖层的辅助语义，不是正文，也不能影响 `TextBuffer`、撤销历史
或提交文本。值模型、平台来源解析和覆盖层分段绘制彼此独立：绘制只读规范化后的
属性并装饰现有 shaped preedit，不引入 TSF 或 surrounding-text，也不重新 shaping
或改变提交文本。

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
- 新增只读快照 `attributes()` 与 `clauses()`，以及根 re-export
  `y901_ui::{CompositionAttribute, CompositionAttributeRange, CompositionClauseRange}`。
- `TextInput` 在单行分隔符归一化时把属性/子句端点通过 `single_line_offset`
  重映射到归一化串；`TextArea` 原样保留。两者都把完整 `Composition` 放入控件
  状态快照。
- `TextInput` / `TextArea` 暴露 `text_store_revision()` 与 fail-closed 的
  `text_store_snapshot(window, capabilities)`：仅接受完整字素边界窗口、包含完整
  选区的窗口与合法线性选区，密码框、禁用态、活动组合态、越界窗口或非字素边界
  一律返回 `None`；`TextArea` 还拒绝矩形选区。快照只表示控制级只读文档事实，
  不提供写入口，也不等同于平台 TextStore 已接线。
- `Widget::ime_caret_rect()` 在两个文本控件上返回与主窗口坐标一致的完整 caret
  矩形；未布局、未聚焦或几何无效时返回 `None`，并随滚动、换行和活动 preedit
  光标更新。X11 IBus 与实验性 Wayland 会在帧边界把与 `ime_anchor()` 底边匹配
  的完整矩形投影为 `SetCursorLocation` / `set_cursor_rectangle`；锚点被宿主
  改写、缺失矩形或尺寸非法时保持 1×1 锚点。Win32 IMM 仍只提交锚点，TSF
  文本服务未接入。
- `Widget::ime_text_store_snapshot(capabilities)` 是带默认 `None` 实现的只读
  钩子；`UiTree::focused_ime_text_store_snapshot(capabilities)` 只查询当前焦点
  控件。`TextInput` / `TextArea` 返回包含完整选区、两端吸附到字素簇边界且不超过
  4000 UTF-8 字节的窗口；密码/禁用态、活动组合态、非完整线性选区（TextArea
  矩形选区）与非法窗口一律返回 `None`。快照偏移始终是完整正文的 UTF-8 字节
  坐标，不提供写入口。
- 该类型是 post-0.15.0 未发布新增面；旧调用方无需改动，因为既有构造与更新方法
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

### 4.3 Web

浏览器 `compositionupdate` 不暴露属性/子句列表；Web 继续发送文本、可选光标/
选区，不伪造属性。DOM 歧义时仍退回文本-only。

### 4.4 Wayland `zwp_text_input_v3`

- 与 `set_content_type` / `enable` / `set_cursor_rectangle` 同一批双缓冲请求
  提交 `set_surrounding_text(text, cursor, anchor)`；索引与值模型同为窗口内
  UTF-8 字节偏移，文本超过 4000 字节或含 NUL 时 fail closed。
- 内容/选区变化时发送 `set_text_change_cause`（IME 提交后的变化为
  `InputMethod`，其他编辑/选区/鼠标变化为 `Other`）；活动组合态保留组合前
  上下文，组合完成后再发送新正文，避免截断输入法状态。
- `set_cursor_rectangle` 使用 surface-local 逻辑坐标：物理像素的锚点/完整
  caret 矩形按窗口 scale 换算，宽高至少 1；仅当锚点与 caret 底边匹配时投影
  完整矩形，其余情况保留 1×1 锚点。
- 焦点移到不支持 surrounding-text 的控件（密码、禁用或非文本）且无活动组合
  时清除旧上下文并 commit；`disable` / `Enter` / `Leave` 会丢弃缓存，下一次
  `enable` 的同一 commit 重发 surrounding-text。

## 5. 覆盖层绘制

`TextInput` 与 `TextArea` 共用覆盖层绘制路径；它只消费当前 `Composition` 和
已 shaped 的显示串，不修改正文、选区、撤销历史或平台组合生命周期。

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
- `crates/y901-backend-x11/src/ime/ibus.rs`：真实序列化形状的 `IBusText`/
  `IBusAttrList`/`IBusAttribute` 提取、标量索引换算、错误/颜色映射与非法区间丢弃；
  surrounding-text 窗口内字符索引换算、选区方向保留与不可编辑/未协商能力时
  fail closed。
- `crates/y901-backend-wayland/src/window.rs`：`set_surrounding_text` 的窗口内
  UTF-8 字节偏移、4000 字节上限、NUL 拒绝与不可编辑/未协商能力时 fail closed。
- `crates/y901-widgets/src/text_input.rs` / `text_area.rs`：快照替换、单行分隔符
  重映射、控件状态往返保留、只读 `TextStoreSnapshot` fail-closed 规则与
  `ime_caret_rect` 的布局/滚动/preedit 跟踪；按属性分段绘制的
  背景/错误下划线/前景裁剪、RTL 视觉坐标和密码显示串重映射均断言最终渲染结果。
  `table.rs` 与 `command_palette.rs` 的编辑单元格/查询框也发布同帧
  `ime_caret_rect()`，并在文本、光标或组合生命周期变化时推进只读
  `TextStoreSnapshot` 修订号；长文本窗口有界、组合态与禁用表格 fail closed。

真实 Windows 输入法与真实 Linux IBus 的运行时显示、候选窗和焦点生命周期仍属于
人工/平台验收，不由这些单元测试替代。

## 7. 后续边界

- Win32 TSF 文本服务生命周期、属性接口与 `ITfContext` TextStore 读写；IMM32
  兼容层没有 surrounding-text API，因此 Win32 platform surrounding-text 仍未接入。
- X11/IBus 与 Wayland 的完整 caret rectangle 投影只在单元测试层验证坐标换算与
  fail-closed 规则，尚缺真实输入法与 compositor 的候选窗/尺寸验收；Win32 IMM
  仍只提交 `SetCursorPos` 锚点。
- Web 属性投影与跨浏览器 IME e2e。
- 真实 Windows 输入法、Linux IBus 与浏览器 IME 的像素/交互验收。
