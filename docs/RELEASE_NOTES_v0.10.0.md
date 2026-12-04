# Y901 v0.10.0 发布说明

> **状态：已于 2026-12-04 发布到 crates.io。** 12/12 crate 均为 `0.10.0`
> 且未 yank；tag `v0.10.0` 已推送，release commit `93b8f61`，tag object
> `165790dd`。发布日志 [publish-v0.10.0-2026-12-04.log](evidence/publish-v0.10.0-2026-12-04.log)、
> API 复核 [crates-io-v0.10.0-2026-12-04.log](evidence/crates-io-v0.10.0-2026-12-04.log)、
> [GitHub Release](https://github.com/901548/y901/releases/tag/v0.10.0)。

## 重点：FormField 表单字段包装

新增 `y901_widgets::FormField`，把“标签 + 输入控件 + 帮助文字 + 错误文字”
收口成一个通用组合控件：

- `.label(..)` / `.help_text(..)` / `.error(..)` / `.required(bool)` /
  `.invalid(bool)` 覆盖构造与运行时更新；空帮助/错误文案按清除处理；
- 标签、帮助与错误文字按实际宽度和 DPI 折行测量；错误显隐会改变字段高度，
  应用更新后调用 `mark_layout_dirty(id)` + `invalidate(id)` 即可；
- 点击标签行会把焦点交给第一个可聚焦后代（容器会继续向下查找），
  不改变输入控件自己的事件和焦点语义；
- 必填星号、错误色和帮助/错误文案均由字段自绘，不要求具体输入控件类型；
- 语义树新增顶层 `Semantics::required` / `Semantics::invalid`，并同步到
  AccessKit（`required` / `invalid`）与 ARIA（`aria-required` /
  `aria-invalid`）；
- `Widget::decorate_child_semantics` / `decorate_descendant_semantics` 允许
  包装容器在构建快照时给**第一个可聚焦后代**补充名称、描述与校验状态；语义
  可以穿过 `Flex` 等普通容器，读屏器聚焦输入框时也能拿到字段语义；子控件
  已显式提供的非空 label / required / invalid / description 优先；
- `UiTree::snapshot()` 与 `snapshot_json()` 共用这份投影，RPC `get_tree`
  现在也输出 `description` / `required` / `invalid`；
- 新增可运行示例 `cargo run -p y901-shell --example form_field`。

```rust
let email = FormField::new("form.email")
    .label("邮箱")
    .required(true)
    .help_text("用于接收登录通知")
    .error("格式不正确")
    .child(TextInput::new("form.email.input"));
```

边界：字段语义会穿过普通容器挂到第一个可聚焦后代；没有可聚焦后代时退回
第一个直接子控件。字段不实现业务校验，应用负责决定何时设置错误和无效态。

## 重点：Table v2 列宽拖拽、多键排序、行过滤与多选

`Table` 现在可以直接拖拽表头列边界调整宽度，不需要应用自己拼一个表格：

- 拖动相邻两列之间的边界时按**总宽不变**重分配：左列增加多少，右列就减少多少，
  纯 `Px` 表格不会因为拖动把右侧列挤出视口；
- `TableColumn::min_width()` / `max_width()` 设置边界，`not_resizable()` 锁定列；
  只有左右两列都允许调整时边界才可拖动；
- 表头边界使用 `Cursor::ResizeHorizontal`，并接入真实指针命中链、DPI 缩放和
  最小 2px 的物理命中区；
- `Alt+←` / `Alt+→` 提供键盘等价操作，和鼠标共用同一套夹取逻辑；
- `set_column_width()` / `column_widths()` / `reset_column_widths()` 支持保存、
  恢复与清除手工列宽；弹性列被手工改宽后变成显式宽度，其余弹性列继续吸收剩余空间；
- `column_resize_command()` 在拖拽或键盘调整真正改变宽度后发出
  `{"column","width","next_width"}`，应用可直接持久化；
- `.multi_sort(true)` 让表头点击和 `Enter` 追加 / 切换多列排序键；同一列仍按
  升序 → 降序 → 移除循环。`set_sort_keys()` / `sort_keys()` 可恢复和读取完整键链；
- `sort_command()` 保留主键字段，并新增按优先级排列的 `sort_keys` 数组，服务端
  排序可以直接复用；
- `set_visible_rows()` / `set_row_visible()` / `show_all_rows()` 提供程序化行过滤：
  应用把业务数据算成可见行下标，排序、选中、虚拟滚动和无障碍树都只处理可见行；
- 行过滤不改原始 `rows`，`selected_index()` 仍是数据下标；被过滤掉的选中行会被清空，
  `set_rows` 真正替换数据时会清除过滤；全部行隐藏时表头仍可排序；
- `visible_len()` / `row_visible()` / `row_filter_active()` 查询过滤结果，语义属性新增
  `visible_rows` 与 `filtered`；
- `visible_indices()` 返回按当前排序顺序排列的数据下标切片；`data_index_at()` /
  `display_index_of()` 提供显示位置与数据下标之间的双向换算，隐藏行和越界值返回
  `None`；
- `.multi_select(true)` 支持单击替换、`Ctrl+单击` 切换、`Shift+单击` 可见范围选择、
  `Ctrl+Shift+单击` 追加范围；键盘提供 `Space` 切换、`Ctrl+A` 全选可见行与
  `Shift+方向键/Home/End/PageUp/PageDown` 扩展范围；
- `select_many()` / `selected_indices()` / `is_selected()` / `selection_len()` /
  `anchor_index()` / `clear_selection()` / `set_multi_select()` 提供完整程序化 API；
  集合保存数据下标，排序不漂移，过滤隐藏行自动移除；
- `selected_index()` 仍表示活动行（键盘焦点 / 锚点）；Ctrl+取消选择后活动行可以
  不在集合里，完整集合以 `selected_indices()` 为准；
- 行选择命令保留 `row`，新增 `rows` 数组与 `selected_count`；无障碍虚拟行改用真实
  `selected` 状态，容器新增 `selected_count` / `multi_select` 语义；
- `UiEvent::MouseDown` / `MouseUp` 新增 `modifiers` 字段，Win32 / X11 / Web 都从
  原生事件读取 Ctrl / Shift / Alt，多选手势不依赖键盘事件先到达；
- 修复 Win32 `Space` 只产生 `WM_CHAR`、不产生框架按键事件的问题：现在
  `VK_SPACE` 映射为 `Key::Char(' ')`，并丢弃紧随的重复 `WM_CHAR(' ')`，
  按钮 / 复选框 / 表格的 Space 激活在桌面上真正可用，文本控件仍只插入一个空格；
- 拖拽期间返回 `Relayout` 只重排表格，`MouseUp` 不会误触发表头排序；
- 窗口变窄导致手工宽度总和超出行区域时按比例压缩，避免右侧列被静默裁掉。

## 重点：ListView 多选

`ListView` 不再只有单选，虚拟列表也能直接承担文件列表、任务列表等常见多选场景：

- `.multi_select(true)` 开启多选；单击替换、`Ctrl+单击` 切换、`Shift+单击`
  按锚点选择连续范围、`Ctrl+Shift+单击` 把范围并进现有集合；
- 键盘支持 `Space` 切换活动行、`Ctrl+A` 全选、
  `Shift+方向键/Home/End/PageUp/PageDown` 扩展范围；
- `select_many()` / `selected_indices()` / `is_selected()` / `selection_len()` /
  `anchor_index()` / `clear_selection()` 提供完整程序化 API；集合保存行下标，
  `select()` 始终是单选语义；
- `selected_index()` 仍是活动行，Ctrl+取消选择后它可以不在集合里；
- 新增 `on_selection_changed` 回调，一次拿到 `(活动行, 完整集合)`；旧
  `on_row_selected` 继续只报活动行；
- 可见虚拟行用 `Semantics::selected` 报真实状态，容器新增
  `selected_count` / `multi_select`；活动行滚出可见区时不再留下悬空的
  `active_descendant`。

## 重点：ListView 程序化行过滤

`ListView` 的多选不再受“数据下标必须等于显示下标”限制，应用可以把搜索、
标签或服务端结果算成可见行集合后直接交给控件：

- `set_visible_rows()` / `set_row_visible()` / `show_all_rows()` 提供程序化过滤；
  传入的是数据下标，越界或重复下标整次拒绝；
- `visible_len()` / `row_visible()` / `row_filter_active()` 查询过滤状态，
  `visible_indices()` 返回按显示顺序排列的可见数据下标；
- `data_index_at(display)` / `display_index_of(data)` 提供显示位置与数据下标
  双向换算；`visible_range()` 返回显示区间，绘制时用前者换算；
- `painter`、`row_labeler`、`row_height_provider` 继续接收数据下标，
  业务数据与虚拟化顺序解耦；
- 选中集合继续保存数据下标，过滤隐藏行会自动从集合、活动行、锚点与悬停状态
  中移除；全部隐藏时列表不可聚焦、内容高度归零；
- 无障碍虚拟项按显示顺序报 `posinset` / `setsize`，容器新增
  `visible_rows` 与 `filtered` 状态；`set_len()` 替换数据时清除旧过滤。
- 新增可运行示例 `cargo run -p y901-shell --example list_view`（512 行、实时
  搜索过滤、多选与状态栏）；`table` 示例也补上实时行过滤，演示过滤与多键排序
  共存。

## 重点：X11 原生弹层键盘抓取

0.9.0 的原生弹层只抓取指针，键盘输入仍留在主窗口。0.10.0 补齐键盘通路：

- 直接通过 X11 wire protocol 发送 `GrabKeyboard` / `UngrabKeyboard`，
  新增 opcode `31` / `32`，不引入 `libX11` / `xcb` / `xkbcommon` 链接依赖；
- 弹层事件掩码加入 `KeyPressMask` / `KeyReleaseMask`，按键由弹层连接读取后，
  把原始 keycode / state 回灌主窗口；
- keymap、Shift 列选择、IME 过滤与重复键判定复用主窗口同一条路径，
  主连接与弹层连接行为一致；
- 弹层 Esc 不触发主窗口全屏退出，而是作为普通按键交给控件（例如关闭菜单）。

## 指针与键盘双抓取恢复

- 指针和键盘各有独立退避状态：首次失败后 100ms 重试，间隔翻倍，封顶 2s；
- 任一路抓取被其他客户端占用时不销毁弹层，先退化为普通事件路径；
- 占用解除后两路自动重新抓取，并重置退避与失败计数；
- 抓取冲突只记录第一次和每 8 次失败，避免长期冲突刷屏；
- 弹层销毁顺序固定为 `UngrabKeyboard` → `UngrabPointer` → `FreeGC` →
  `DestroyWindow`，不会把抓取泄漏给后续窗口。

## 失焦残留按键修复

主窗口收到 `FocusOut` 时同时清空 `pressed_keys` 与 `last_release`。
Alt-Tab、原生弹层关闭等场景丢失 `KeyRelease` 后，重新聚焦的第一次按键
不会再被误判为 `repeat=true`。

## 重点：文本与数值输入事件

文本控件不再要求应用在 `Host::idle` 中每帧复制全文、比较字符串：

- `TextInput` / `TextArea` 新增 `.on_change(fn(&str))` 与
  `.change_command(Command)`；键入、粘贴、剪切、退格/删除、撤销/重做、
  IME 提交、Tab 缩进、自动缩进与 RPC/无障碍写入都会通知；
- 新增 `.on_submit(fn(&str))` 与 `.submit_command(Command)`；
  `TextInput` 在 `Enter` 提交且不插入换行，`TextArea` 在 `Ctrl+Enter` 提交、
  普通 `Enter` 仍插入换行；
- 命令参数统一为
  `{"text": String, "len": usize, "cursor": usize, "anchor": usize}`；
- 光标移动、选区变化、滚动与换行/行号/密码模式切换不会触发变化事件；
- 程序侧 `set_text()` / `clear()` 不触发回调，避免应用回写自身状态时收到伪事件；
- 自动重复的提交键不会连续发命令；
- 密码模式下回调与命令拿到原文（应用仍需要提交真实值），渲染、语义树与
  ARIA 镜像仍然打码。

```rust
let search = TextInput::new("search")
    .on_change(|text| println!("query = {text}"))
    .on_submit(|text| println!("submit = {text}"))
    .change_command(Command::app("search:changed", Json::Null))
    .submit_command(Command::app("search:submit", Json::Null));
```

`NumberInput` 也新增同一组事件 API，但语义按数值输入收口：

- `.on_change(fn(f64))` / `.change_command(Command)` 只在**已提交值**变化时触发；
  普通键入、退格与 `Esc` 只操作编辑缓冲，不会把半成品数字送给应用；
- `.on_submit(fn(f64))` / `.submit_command(Command)` 在 `Enter` 确认合法值时触发，
  即使值没有变化也确认；没有编辑缓冲时确认当前已提交值；失焦只提交值，
  不算显式提交；
- `↑` / `↓`、鼠标滚轮、RPC `step` / `set_value` 都会通知，命令参数统一为
  `{"value": f64}`；同一次步进若先采纳缓冲值，只发送最终值一次；
- 滚轮按方向每次步进一格，不把后端 `delta=120` 当成 120 步；`Shift+滚轮`
  与 `Shift+↑/↓` 一样 ×10，到达范围边界后仍消费事件、不把滚动传给页面；
- 程序侧 `set_value()` 不触发回调/命令，避免应用回写自身状态时收到伪事件；
- 原有 `.command(Command)` 保留为 `.change_command()` 的兼容别名，后调用者覆盖先调用者。

```rust
let retries = NumberInput::new("retries", 3.0)
    .on_change(|value| println!("retries = {value}"))
    .on_submit(|value| println!("confirm = {value}"))
    .change_command(Command::app("retries:changed", Json::Null))
    .submit_command(Command::app("retries:submit", Json::Null));
```

`ComboBox` 也补齐了选中变化事件：`.on_change(fn(usize))` 与
`.change_command(Command)`。弹层选择、闭合态键盘 `↑` / `↓` 和无障碍
`select` 动作共享同一通知出口；构造器预选与同值重选不触发。命令参数为
`{"index": usize}`，原有 `.command(Command)` 保留为兼容别名。

```rust
let priority = ComboBox::new("priority", vec!["低", "中", "高"])
    .on_change(|index| println!("priority index = {index}"))
    .change_command(Command::app("priority:changed", Json::Null));
```

## 重点：切换与选择控件的变化事件

`Checkbox`、`Switch`、`RadioGroup` 与 `Tabs` 现在共享统一的“真实变化”
事件约定：

- `Checkbox` / `Switch` 新增 `.change_command(Command)`，`Switch` 同时新增
  `.on_change(fn(bool))`；鼠标、`Space` / `Enter` 与无障碍 `click` / `toggle`
  共用同一出口，命令参数为切换后的 `bool`；
- `RadioGroup` / `Tabs` 新增 `.change_command(Command)`，`Tabs` 同时新增
  `.on_change(fn(usize))`；鼠标、方向键、`Home` / `End` 与无障碍 `select`
  共用同一出口，命令参数为 `{"index": usize}`；
- 构造器初始状态/初始页不通知；同值重选、越界动作与无变化按键保持静默；
  `Checkbox` / `Switch` 的长按空格或 `Enter` 不会重复切换；
- `RadioGroup::select()` / `Tabs::select()` 的程序化调用只在值真的变化时触发
  回调；因为没有 `EventCtx`，不会产生命令；
- `Tabs::selection()` 的 `Rc<Cell<usize>>` 继续保持只读观察约定；直接写入会
  绕过回调、命令与切换动画；
- `Switch` 原有 `.command(Command)` 保留为 `.change_command()` 的兼容别名，
  后调用者覆盖先调用者。

```rust
let remember = Checkbox::new("remember", "记住我", false)
    .on_change(|checked| println!("remember = {checked}"))
    .change_command(Command::app("login:remember", Json::Null));

let wifi = Switch::new("wifi", false)
    .label("Wi-Fi")
    .change_command(Command::app("settings:wifi", Json::Null));

let size = RadioGroup::new("size", vec!["小".into(), "中".into(), "大".into()], Some(1))
    .on_change(|index| println!("size = {index}"))
    .change_command(Command::app("settings:size", Json::Null));
```

## 重点：表单交互控件禁用态

`Checkbox`、`Switch`、`RadioGroup`、`Tabs`、`Slider` 与 `ComboBox` 都新增
`.disabled(bool)`，补齐此前只有 `Button` / 文本输入类控件才有的禁用能力：

- 禁用节点不进入 Tab / Shift+Tab 焦点顺序，鼠标、滚轮、键盘与无障碍动作
  全部忽略，不触发变化回调或命令；
- 控件仍在无障碍树中可见，顶层语义报告 `disabled=true`；`RadioGroup` 与
  `Tabs` 的虚拟子项也逐项报告禁用，读屏器能说明“此项不可用”；
- 渲染走主题的 `State::Disabled`，弱化标签、轨道、滑块、勾选框、下拉箭头
  与标签栏；选中位置仍然可辨认；
- `Tabs` 禁用后仍处理 `Tick`，因此既有过渡动画不会被冻结；
- 程序侧 `RadioGroup::select()`、`Tabs::select()` 与 `Slider::set_value()`
  仍可更新状态，便于应用锁定表单时回填或同步外部数据；
- 该能力是纯增量 API，既有控件构造方式与变化事件行为不变。

```rust
let remember = Checkbox::new("remember", "记住我", false).disabled(true);

let region = ComboBox::new("region", vec!["上海", "北京"])
    .selected(Some(0))
    .disabled(true);
```

## 重点：Slider 键盘与滚轮

`Slider` 补齐了完整的键盘与滚轮输入，不再只有鼠标拖拽和左右键：

- 方向键 `←` / `↓` 与 `→` / `↑` 按步进移动，`Shift` 组合键按 ×10 快进；
- `Home` / `End` 跳到 `0` / `1`，`PageDown` / `PageUp` 按 10% 移动；
- 鼠标位于滑杆上时滚轮按方向步进，`Shift+滚轮` 与 `Shift+方向键` 一致；
  `Ctrl` / `Alt` 组合键放行给应用，控件外与零增量不消费；
- 默认步进从 `0.05` 调整为 `0.01`，并新增 `.step(f32)` 自定义；非法值
  （NaN、无穷、非正数）被忽略，上限收敛为 `1.0`；
- 语义树的 `value_step` 与真实键盘/滚轮步进同源，修复了旧版语义步进
  `0.01`、键盘步进 `0.05` 的不一致；
- 到达 `0` / `1` 后仍消费键盘与滚轮事件，避免滑杆上的操作穿透到外层页面；
- `.on_change(fn(f32))` 只在值真正变化时触发，拖拽、键盘、滚轮、
  `set_value()` 与无障碍 `set_value` 动作共用同一个出口。

## 兼容性

- 本版新增 `Table` 列宽拖拽、多键排序、程序化行过滤与多选 API；`TableColumn` 仍为
  `#[non_exhaustive]`，既有构造器与字段不受影响；
- 本版新增 `ListView` 多选、选择集合回调与程序化行过滤 API，均为增量变化；
  未开启过滤时显示下标与数据下标相同，既有调用不需要迁移；
- 本版新增 `TextInput` / `TextArea` 的变更/提交回调与命令 API，均为增量变化；
  原有 `set_text()` / `text()` / 键盘行为不变；
- 本版新增 `NumberInput` 的变更/提交回调与 `.change_command()` / `.submit_command()`；
  原 `.command()` 继续可用，事件参数仍为 `{"value": f64}`，既有调用不需要迁移；
- 本版新增 `ComboBox` 的选中变化回调与 `.change_command()`；原 `.command()`
  继续可用，事件参数仍为 `{"index": usize}`，既有调用不需要迁移；
- 本版新增 `Checkbox` / `RadioGroup` / `Tabs` 的变化命令 API，以及 `Switch` /
  `Tabs` 的变化回调；均为增量变化，既有 `.command()` 与构造器行为不变；
- 本版新增 `Checkbox` / `Switch` / `RadioGroup` / `Tabs` / `Slider` /
  `ComboBox` 的 `.disabled(bool)`；禁用只关闭用户输入，程序侧状态更新
  与无障碍可见性不变；
- 本版新增 `FormField`、`Semantics::required` / `Semantics::invalid`、
  `Widget::decorate_child_semantics` 与 `decorate_descendant_semantics`；
  均为增量 API，`Semantics` 新字段默认 `None`，既有控件不需要迁移；
- `snapshot_json()` 新增 `description` / `required` / `invalid` 字段；
  既有消费者可忽略新键；
- `Slider` 的默认键盘步进由 `0.05` 改为 `0.01`。依赖旧步长做精确回放的应用
  可以显式调用 `.step(0.05)` 恢复；新增 `.step()` 为增量 API；
- **升级注意**：`UiEvent::MouseDown` / `MouseUp` 新增 `modifiers: Modifiers` 字段。
  下游若用结构体字面量构造这两个事件，需要补字段；若在 `match` 中逐字段解构，
  需要加 `..`（只读 `pos` / `button` 的代码通常已经用了 `..`，无需修改）；
- 新增 `native_popup_keyboard_grabbed_for_test()` 仅用于真 X server 回归测试；
- 版本号统一升到 `0.10.0`；下游把依赖版本改为 `0.10.0` 即可，
  不需要其他迁移步骤。

```toml
[dependencies]
y901 = "0.10.0"

# 可选终端扩展
y901 = { version = "0.10.0", features = ["terminal"] }
```

## CI 稳定性

GitHub `windows-latest` runner 没有真实 GPU。设备重建测试在 D3D11
`Present` 返回 `DXGI_ERROR_DEVICE_REMOVED (0x887A0005)` 时，现在通过
`skip_no_d3d` 写入 `y901-test-skips.txt` 并打印 `SKIP:`，不再 panic；
`Y901_FORCE_SOFT=1` 也走同一跳过路径。无 GPU 的 CI 继续用
`gate.ps1 -SkipGpu` 放行并留痕，有 GPU 的发布机仍执行完整设备重建断言。

## 验证

Windows（完整门禁）：

```text
1727 passed / 0 failed / 77 ignored / 231 targets
1804 passed / 0 failed with --include-ignored
208 binaries / 1797 tests
clippy 0 warning
pixel hash 0xF7455CCE7781A864 @ 400x220 未变
wasm 499,390 B
audit 在线刷新成功（stale=False），0 漏洞，7 条允许 warning
```

Linux（WSL2 / Ubuntu 22.04 + Xvfb + llvmpipe）：

```text
11/11 验收步骤 EXIT_0
1687 passed / 40 ignored / 231 targets
real_window 25 passed / 2 ignored
X11 clippy -D warnings PASS
```

Web（真实 Chrome / CDP）：

```text
21/21 smoke 步骤 PASS
WebGL2 多纹理批次 5 / 74 绘制
```

证据：

- Windows 门禁：`docs/evidence/gate-v0.10.0-form-field-nested-2026-12-04.log`
- Linux 全量：`docs/evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log`
- X11 真窗口：`docs/evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log`
- Web smoke：`docs/evidence/cross-platform/web-smoke-form-field-nested-2026-12-04.log`
- 键盘抓取首轮：`docs/evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log`
- X11 clippy：`docs/evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log`
- 发布就绪：`docs/evidence/release-readiness-v0.10.0-form-field-nested-2026-12-04.log`

### 发布后验证

- release commit `93b8f61`；annotated tag `v0.10.0`（tag object
  `165790dd`）已推送 `origin`。
- 12/12 crate 按依赖顺序上传成功，crates.io API 复核均为
  `max_version=0.10.0` / `yanked=false`。
- 仓库外临时 consumer 从 crates.io 解析 `y901 = "0.10.0"` 并编译通过；
  docs.rs `0.10.0` 页面 HTTP 200。
- GitHub Release [v0.10.0](https://github.com/901548/y901/releases/tag/v0.10.0)
  已创建，`isDraft=false` / `isPrerelease=false`。
- 证据：[publish-v0.10.0-2026-12-04.log](evidence/publish-v0.10.0-2026-12-04.log)、
  [crates-io-v0.10.0-2026-12-04.log](evidence/crates-io-v0.10.0-2026-12-04.log)、
  [github-release-v0.10.0-2026-12-04.log](evidence/github-release-v0.10.0-2026-12-04.log)、
  [downstream-consumer-v0.10.0-2026-12-04.log](evidence/downstream-consumer-v0.10.0-2026-12-04.log)、
  [docsrs-v0.10.0-2026-12-04.log](evidence/docsrs-v0.10.0-2026-12-04.log)。

## 发布状态

`0.10.0` 是最新已发布版本（2026-12-04，release commit `93b8f61`，
tag `v0.10.0`，crates.io 12/12 且未 yank，[GitHub Release](https://github.com/901548/y901/releases/tag/v0.10.0)
已创建）；`0.9.0` 是上一版。
发布顺序与 [CRATES_IO.md](CRATES_IO.md) 一致，下游 consumer 与 docs.rs
验证均通过。
