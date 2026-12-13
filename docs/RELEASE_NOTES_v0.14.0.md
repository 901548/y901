# Y901 v0.14.0 发布说明

> **状态：已于 2026-12-14 发布。** 12/12 crate 已上传 crates.io，均为
> `0.14.0` 且 `yanked=false`；`v0.14.0` annotated tag、tag 提交 CI 与
> Safari/macOS artifact 均已验证。MSRV 保持 Rust `1.92`。
>
> 已知元数据问题：crates.io 的 `0.14.0` 包内 README 在上传前冻结，仍写着
> “0.13.1 是最新版本 / 0.14.0 尚未上传”。crates.io 版本元数据不可原地修改；
> 仓库 README 已修正，后续 patch 版本会刷新 crate 页面快照。该问题不影响
> 安装、API、编译或运行时行为。

0.14 的主题是 **Developer Experience & Production Hardening**。本版没有扩大
平台承诺：Windows/D3D11 仍是 Tier 1，Linux/X11 仍是 Tier 2，浏览器仍是
Tier 3。重点是让开发者能解释程序行为，把真实设备与 Web 验收变成可重复门禁，
并只补参考应用实际需要的新 API。

## 主线一：调试面隔离与诊断

- 新增 `devtools` feature。`DebugProbe`、Web `y901_debug_*` /
  `y901_tree_probe*` 导出与可写调试动作默认不进入 release 包；示例和测试
  显式开启。release wasm 导出表有自动断言，防止调试符号回流。
- 新增常驻桌面 Inspector，覆盖控件树、rect、焦点、命中链、脏区与事件
  时间线，并可导出 JSON；与 Web debug snapshot、`RenderStats`、action trace
  共用版本化诊断 schema。
- Web debug 的 action trace 增加快捷键结果诊断：每条 entry 的 `shortcut` 以纯文本
  呈现命中或 `repeatDisabled` 抑制，命令字段沿用身份白名单，不包含 `Command::args`；
  `debug-trace` 与 20b 已接入真实 Chrome 主严格 smoke，验证事件层派发/取消与命令计数。
- `UiTree` 新增只读 `debug_inspect_nodes` / `debug_query_nodes` 查询路径，
  对敏感控件文本做脱敏，查询本身不修改焦点、脏区或浮层状态。
- 增加一键脱敏诊断包（版本、后端、DPI、焦点、渲染统计与最近 trace），
  方便用户附在 issue 中。

## 主线二：一次性任务与窗口属性

- 新增 `UiTask` / `Timer` / `CancelToken`：任务只保存命令与相对延迟，由共享
  帧时钟推进，native 与 Web 使用同一语义；支持单任务取消与显式共享取消令牌。
- `UiTree::begin_frame` / `end_frame` 让事件处理期间新调度的任务不会被子帧
  `dt` 回溯扣减；`next_timer_remaining` / `next_timer_wait_after` 供自定义
  事件循环计算最近唤醒时间，未到期任务不忙轮询。
- `Options` 与 `SessionHandle::update_window` 支持窗口位置、客户区最小/最大
  尺寸与可缩放性；启动期夹紧非法尺寸，运行期增量更新，失败通过
  `SessionEvent::WindowUpdateFailed` 回写。Win32/X11 已接线，Web 明确返回
  unsupported。
- 窗口会话收尾加固：控制接收端退出时关闭接受闸门并排空队列，迟到 focus /
  属性更新会明确回写失败；`run_loop` 每轮帧循环 panic 后仍执行
  `tree.end_frame` 与最终 Tick/命令清理，再恢复原始 panic，收尾二次 panic
  不会 abort。窗口属性更新 panic 统一由外层边界收尾，避免 final Tick 重复。
- Win32 读取 `GetDoubleClickTime`，X11 读取 XSettings `Net/DoubleClickTime`
  并注入 `UiTree`；`Table`、`TextInput`、`TextArea` 未显式覆盖时跟随平台值，
  Web 与读取失败路径保持 400ms 兜底。

## 主线三：组件与交互收口

- 新增 `StatusBar`：左右分组、分隔符、禁用态、DPI 缩放、`status` 语义与
  polite live region；Workbench 已实际使用。
- 新增 `Accordion`：单开/多开、键盘导航、禁用分组、`expanded` 语义、
  IME 无关的纯文本正文与按宽折行；Workbench 偏好设置已实际使用。
- 新增 `DockLayout`：左/中/右/底四区停靠、可拖拽 1px 分隔条与 4px 命中
  扩展、指针捕获、`F6` 分隔条循环与方向键调整；`DockState` 可保存/恢复
  请求尺寸并在当前容器约束下重新夹紧。运行期可通过
  `hide_side` / `show_side` / `set_side_visible` 或
  `set_left_visible` / `set_right_visible` / `set_bottom_visible` 动作显隐面板；
  隐藏面板保留对象与请求尺寸，但离开布局、绘制、命中、焦点遍历和语义树。
  结构变化后的焦点由 `UiTree` 统一校正：隐藏当前聚焦面板会清空框架焦点并
  发布无焦点语义快照；面板重新挂回时补发它错过的 `Focus(false)`，避免控件
  内部焦点环、IME 组合态或键盘门控残留。布局整体被跳过时也会做轻量焦点检查。
  每条可见分隔条还作为独立 `splitter` 虚拟节点导出（AccessKit `Splitter`、
  Web ARIA `separator`），携带方向、当前值、允许范围与 16px 步长，并声明
  `click` / `step` / `set_value`；默认激活会把焦点请求回 Dock，
  `active_descendant` 跟随当前活动分隔条，读屏器可逐条发现并调整面板。
  Web 专用页 `a11y-dock.html` 已过真实无头 Chrome：三条 `separator` 进入
  AXTree，方向/名字正确，默认激活后的 Dock 焦点、活动后代与方向键调整
  （左侧 200→216、底部 120→136）同步；Chrome AX 对 `separator` 不导出
  数值范围，当前值由焦点代理播报。
  它不是可自由拆分的完整 Dock 管理器，标签页、浮层状态与完整工作区序列化
  仍由应用管理。
- `SplitView` 补齐独立无障碍契约：分隔条导出 `splitter` / Web
  `separator`，方向随分栏轴（左右 `vertical`、上下 `horizontal`），
  携带 0..1 比例、2% 步长与 `click` / `step` / `set_ratio` 动作；默认激活
  聚焦分隔条，`step` 按抽象 ±1 换算 2%，`set_ratio` 与键盘/拖拽共用最小
  尺寸夹紧，NaN/Inf/类型错误返回 `Ignored`。专用 `a11y-split.html` 已过
  真实无头 Chrome：分隔条进入 AXTree 且方向正确，默认激活后镜像焦点为
  `split-demo`，焦点代理播报 `分隔条；垂直；当前值：0.28`，方向键调整后
  `aria-valuenow`/`aria-valuetext` 与代理描述同步到 `0.30`。
- `Slider` 补齐 Web 无障碍契约：导出水平方向，声明 `click` 聚焦，
  `set_value` 拒绝 NaN/Inf，`step` 拒绝非数字/非有限 `delta`；有限越界值
  仍按既有规则钳制。专用 `a11y-slider.html` 已过真实无头 Chrome：滑杆以
  `role=slider`、`aria-orientation=horizontal`、0..1 范围进入 AXTree；
  默认激活后镜像焦点为 `slider-demo`，焦点代理播报
  `滑块；水平；当前值：0.40`；方向键一次 5% 步进后 DOM 数值、AX 与代理
  描述同步为 `0.45`。
- `Checkbox` / `Switch` / `RadioGroup` 补齐 Web 默认激活契约：读屏器
  `click` / `toggle` / 虚拟项 `select` 与鼠标一样把焦点交给控件；
  `RadioGroup` 的选中项同时成为 `active_descendant`。焦点代理按角色播报
  `复选框；已勾选`、`开关；已打开`、`单选按钮组；当前单选按钮：每日构建`，
  不再重复内部 `true` / `on`。专用 `a11y-toggles.html` 已过真实无头 Chrome：
  三者的 DOM `aria-checked` 与 Chrome AX checked 在默认激活后同步翻转。
- Tabs / ListView / TreeView / Table / Accordion / DatePicker 的读屏虚拟动作
  统一请求父控件焦点，与鼠标激活路径一致；Slider / SplitView / NumberInput
  的 `step` / `set_value`、ComboBox 的 `collapse` 与 Dock 虚拟分隔条
  步进/设值同样归焦。Accordion 在目标展开态未变化时仍移动活动头部并归焦；
  Web 焦点代理对活动 button 的 `aria-expanded` 播报 `已展开` / `已折叠`。
  专用 `a11y-composite-focus.html` 已过真实无头 Chrome：Tabs / TreeView /
  ListView / Table / Accordion 的虚拟节点默认激活后父控件获得框架焦点标记，
  真实 DOM 焦点仍在隐藏 `y901-ime`；活动后代、焦点代理与 Chrome AX 同步。
  列头与禁用节测试都先把焦点移到 Tabs，确保断言能抓住归焦缺失，禁用节不动作、
  不抢焦。该验收还暴露并修复了 Table 可排序虚拟列头只声明 `sort_column`
  的问题：现在同时声明 `click` 与 `sort_column`，DOM 默认激活可先进入控件
  `click` 路径，再由 `a11y_virtual_event` 翻译成带列参数的排序动作。
- `DatePicker` 补齐专用 Web 无障碍验收：新增 `a11y-date-picker.html`、
  `y901_start_a11y_date_picker()` 与 CDP `a11y-date-picker` 模式，接入严格
  `web-smoke.ps1` 第 13g 步。真实无头 Chrome 验证 combobox 折叠态、默认
  激活展开唯一 `grid`、7 个星期 `columnheader`、活动日期格与焦点代理
  `网格；当前单元格：…`；`ArrowRight` 从 13 日到 14 日，PageDown 保留日号
  到 `2027-01-14`，越界 `2027-01-16` 的 `aria-disabled` 激活不改变弹层、
  焦点或当前值，PageUp 回到 `2026-12-14`；选择 `2026-12-20` 后弹层关闭并
  归还焦点，再次默认激活收起日历，禁用 `locked-date` 点击为 no-op。
  combobox 固定报 `aria-haspopup="grid"`，展开时 `aria-controls` 引用同一棵
  ARIA 树里的日历根；日期格在 DOM 与 Chrome AX 中都是 `gridcell`。通用
  `Semantics::has_popup` / `Semantics::controls` 同时接入 ARIA 与 AccessKit
  两条出口，并过滤悬空引用。上/下月按钮也以
  `grid > row > gridcell > button` 虚拟节点导出，读屏器可见“上个月”“下个月”；
  默认激活只换月、不提交日期，范围边界自动禁用。该关系同时推广到
  ComboBox（`has_popup=Listbox`）与 MenuBar 虚拟菜单项（`has_popup=Menu`）。
  `ContextMenu` 在菜单项非空时也固定暴露 `has_popup=Menu`，并通过
  `Menu::watch_open` 在菜单挂载时声明 `controls`、提交或 `Esc` 关闭后清空。
  `pkg-a11y` 构建检查同时要求该入口导出存在。
- `Table` 补齐 Tab/Shift+Tab 相邻格编辑、程序化提交命令队列、正文/表头
  按列裁剪、零宽列处理、宽列错误与编辑缓冲分层，以及可注入的双击进入编辑
  间隔；编辑单元格提供 IME 候选锚点。
- `TextInput` / `TextArea` 在失焦或整体替换文本时清理 IME 组合串与双击候选；
  空提交只清预编辑串，不产生伪变更事件；密码框空值仍导出 UIA ValuePattern，
  但绝不导出明文或掩码占位。
- `TextInput` / `TextArea` 新增 `Ctrl+Backspace` / `Ctrl+Delete` 按词删除，
  与 `Ctrl+←/→` 共用 UAX #29 字素簇边界；组合重音、emoji ZWJ 等不会被拆开。
  IME 组字中删除键及其 `Ctrl` 组合只交给输入法，不触碰已提交正文、撤销栈或
  revision。Web 键盘闸门同步阻止隐藏代理原生的 `Ctrl+Backspace/Delete`，
  只转发框架一次，避免 DOM 与编辑缓冲双删。严格真实 Chrome smoke
  （NVIDIA RTX 4060 Laptop GPU / WebGL2，无 `-AllowSkip`）新增断言：
  `wordDeleteLeft='alpha beta  ' wordDeleteRight='beta  '`，末行
  `WEB SMOKE: PASS`。
- `NumberInput` 编辑缓冲改用 `TextBuffer`，支持光标、Delete 与选区绘制；
  `TextInput` / `NumberInput` 补齐 Ctrl+Home/End 文首/文末与 Shift 扩选；
  `NumberInput` 新增 `Clipboard` 注入、`Ctrl+A/C/X/V/Z/Y`、按词移动与
  `set_text_selection` 全文快照，Web 隐藏代理可维护数值框正文与选区；
  前导负号移到开头时选区/光标偏移同步重映射；鼠标点击按真实字形宽度定位
  光标，左键拖拽扩展选区，双击全选，多字符输入/粘贴整批过滤后只产生一个
  撤销步骤。
- `TextInput` / `TextArea` / `NumberInput` 支持 `Shift+点击` 从当前锚点扩展
  选区；拖拽继续从原锚点扩展，且 Shift+点击不会触发或污染双击选词/全选。
  Web `keydown` 只在文本编辑角色阻止 Ctrl+Home/End 默认动作。
- `NumberInput` 的无障碍角色从普通 `text_input` 拆为 `number_input`：
  AccessKit 映射 `SpinButton`、Web ARIA 映射 `spinbutton`，范围与步长照旧导出；
  主题仍走 `text_input` 色槽，像素不变。新增 `Role::is_text_editing()` 统一
  Web / Win32 的键盘与 IME 闸门，避免后续新增文本控件时漏掉某个后端。
  无 `.range()` 的数值框不再伪造 `0..0` RangeValue。Web 默认隐藏 IME 焦点代理
  仍为原生 textbox（不改 role 以保护输入法），`spinbutton` 在 ARIA 镜像 /
  可编辑镜像路径生效。
- 无障碍动作与角色收口：AccessKit 通用 `Click` 现在按节点声明的默认激活动作
  回派（`dismiss` / `close` / `retry` / `action` / `open` / `toggle`），虚拟行与
  菜单标题仍保留 `click` 交给父容器翻译；`text_input` 出口按语义细化为
  `MultilineTextInput` / `PasswordInput`，声明 `step` 的数值框与滑杆导出
  `Increment` / `Decrement`。ARIA 补齐 `radiogroup` / `tooltip`，
  `TooltipHost` 不再把内部 id 读成控件名字。`ComboBox` / `DatePicker` 现在
  声明 `expand` / `collapse` 并驱动真实弹层生命周期；Web 默认激活在节点没有
  `click` 时回退到 `dismiss` / `close` / `retry` / `action` / `open` /
  `toggle` / `select` 中优先级最高的已声明动作，`slider` 不再接受空 `click`。
  `TooltipHost` 在焦点进入子树时立即显示提示、失焦收起，提示文本同时导出为
  可访问描述，气泡本体标记 `aria-live=polite`。
  Web 隐藏 ARIA 镜像继续区分展开态：`combobox` 折叠时只投 `click`，已展开且
  声明 `collapse` 时追加 `collapse`，因此读屏器对 ComboBox / DatePicker 的
  默认激活可以真正收起弹层，折叠态也不会重复打开。隐藏 IME 焦点代理的描述
  同步包含 `已展开` / `已折叠`；真实焦点角色仍保持原生 textbox，不以角色播报
  换取输入法风险。
  `NumberInput` 的文本 ValuePattern `SetValue` 现在会立即解析并提交，
  越界值按既有契约钳制，非法文本被拒绝且不通知；浏览器全文镜像仍走
  `set_text_selection`，不会误提交编辑草稿。
  边界：AccessKit 的 `Increment` / `Decrement` 目前不会被 Windows UIA /
  AT-SPI 适配器直接暴露为独立增减接口；真实数值修改仍走 `SetValue` 与
  `SmallChange`，框架保留这两个动作供未来适配器使用。
- `MenuBar` 只接受左键同标题按下/抬起，切换标题先关闭旧浮层；`ContextMenu`
  与无访问动作严格校验索引。`Group` / `Status` 语义角色与主题槽位已补齐。

## 主线四：真实设备与 Web 门禁

- 新增 Win32 微软拼音真机验收脚本：真实鼠标与 `SendInput`、候选窗 PID/TID
  绑定、切焦清空、提交、候选跟随、Ctrl+A 与 Backspace；证据 JSON 记录
  HEAD、脏树、脚本/可执行文件哈希与截图 SHA-256。
- 新增 Xvfb + Openbox 自动套件，覆盖真实窗口管理器下的移动、缩放、外部失焦、
  指针与 XDND；X11 `set_ime()` 在安装前收到 `FocusIn` 的缺口已修复。
- NVDA 音频/ASR 验收脚本增加交互桌面预检与 SKIP provenance；锁屏或安全桌面
  下清理旧证据并明确写出 `SKIP`，不启动 NVDA、Chrome 或录音。
- 新增原生 Safari release 门禁：`macos-15-intel` + `safaridriver` 加载
  Workbench release，检查 ARIA、无调试导出、canvas 像素、Ctrl+K 与焦点归还；
  无 SKIP 分支，缺少会话即失败。证据 JSON 与截图由独立 checker 校验。
- Web 键盘可用性修复：`UiTree` 新增 `TabRoute { Leave, Widget, Traverse }` 与
  `tab_route(shift, ctrl, pending_steps)`，`tab_consumed` 改为
  `tab_route(...) != Leave` 的兼容包装。未被 `Widget` 分支接管的普通
  Tab/Shift+Tab 在树内非边界遍历、到边界放行浏览器；非模态浮层内只在浮层内
  遍历；单 `TextArea` 的 `Ctrl+Tab` 无不同目标时 `Leave`，不再键盘陷阱。
  `Key` 与 `KeyRepeat` 同路由，modal 只认 live/open 状态。`tab_wrap` 默认
  `true`，Web 安装设 `false`，并用
  `pending_tab_steps` 投影同帧快速 Tab：从倒数第二项 `save` 连续两次 Tab 直接离开到
  `btn-refresh`，不回绕 `user-in`。`Leave` 先清框架焦点，Vetoed 时阻止默认并保持
  DOM 焦点，成功才移除未派发 Tab、把焦点放回 canvas 并校验 `activeElement`。
  Web `keydown` 仍用 `KeydownGate { prevent_default, forward }`：未注册
  Alt+Left/Right 与 Ctrl+PageUp/PageDown 不阻止也不转发，文本编辑
  Ctrl+A/C/V 保留原生全选/剪贴板动作；普通 Backspace/Delete、
  Ctrl+Backspace/Delete 与 Ctrl/Cmd+X/Z/Y 阻止原生删字/cut/undo/redo，
  只转发框架执行一次；隐藏 IME 代理为
  `tabindex="-1"`，canvas 重新获焦时转交当前代理。验收入口：
  `scripts/web-tab-exit-probe.ps1` 输出 `TAB_EXIT_PROBE_EXIT` /
  `TAB_EXIT_RESULT`，严格 `scripts/web-smoke.ps1` 的 20c 不允许 SKIP。无
  `-AllowSkip` 的严格 web-smoke 已在真实 Chrome + NVIDIA RTX 4060 Laptop GPU
  WebGL2 上 exit 0，末行 `WEB SMOKE: PASS`；20c 覆盖 `repeat` 与快速双 Tab 投影，
  已真实 PASS。仍为 `0.14.0` NON-RELEASE；该修复仍是候选工作树证据，不改变发布
  判定。
- Web 文本编辑 Ctrl+X 单一路由修复：复核发现“原生 cut + 框架 Ctrl+X”仍有
  两套删除与剪贴板写入逻辑，缓冲与 DOM 选区偏差时可能出现第二条历史或重复
  回调。文本编辑焦点下 Ctrl/Cmd+X 现在阻止原生 cut，由 `TextInput` /
  `TextArea` 唯一执行复制选区、删除和一次撤销记录；窗口级 `cut` 监听仅保留
  给右键菜单等非键盘原生路径。严格 smoke 的
  `cut='' / cutClipboard=admin / pasteAfterCut=admin` 已在真实 Chrome +
  NVIDIA RTX 4060 WebGL2 上 PASS。TextArea 全选替换另加同页普通 DOM
  `textarea` 对照，证明 `Input.insertText` 会折叠选区；原先的 `ArrowRight`
  规范化步骤已删除，替换后直接断言光标与选区。
- Web 文本编辑撤销与同帧快照收尾：文本编辑焦点下 Ctrl/Cmd+Z/Y 阻止浏览器
  原生 undo/redo，只转发框架撤销栈；`keydown_handler` 在排入 KeyDown 前同步
  消费更早的 pending 全文快照，帧后 apply 作为纯 input/IME 批次兜底；全量快照
  入队时淘汰旧 composition preedit 事件。同帧 `Q → Ctrl+V`、
  `Q → Ctrl+A → Ctrl+C`、`Q → Ctrl+Z` 与 Ctrl+Y 重做已在真实 Chrome 严格
  smoke 中通过。`y901-backend-web --lib` **131 passed**，
  `y901-widgets --lib` **452 passed / 1 ignored**。同一 DOM 批内两个控制键之间
  插入快照时仍以最后一次快照为准，真实逐次按键通常各自成批；Safari
  Meta/repeat 与真实 OS IME 仍未验收。
- `check-release-readiness.ps1` 现在校验 NVDA、Win32 IME 与 Safari 证据的
  provenance、哈希、PNG chunk/CRC 与语义摘要；缺字段或绑定旧工作树直接 FAIL，
  环境 SKIP 显示 BLOCKED 而不是 PASS。

## 主线五：事务边界与故障恢复

- Win32/D3D11：`Map` / `ResizeBuffers` 失败保留原始 HRESULT，设备丢失能触发
  正确重建；交换链重建事务化，最小化 `WM_SIZE(0,0)` 不推进 viewport 或
  pending resize；全屏退出约束失败会回滚样式、矩形与全屏状态。
- X11：`ConfigureWindow` 错误按请求序号归因，旧异步错误不再误回滚新 DPI；
  运行期 `resize` 会真正重建 drawable、软缓冲、MIT-SHM 段与 GPU surface；
  尺寸提示与 ConfigureWindow 同批确认，传输失败进入不确定状态并安全关闭。
- 会话：Close veto 引入内部 close token，区分普通关闭、当前 quit 与旧 quit；
  普通/旧 quit 的否决不会清掉新 quit；`CloseVetoed` 先于它授权的 `Opened`
  发布。
- 软渲染：直通 alpha source-over 在非不透明目标改用严格
  `out_a = sa + da*(1-sa)` / 预乘合成公式，透明目标不再被错误地整块覆盖；
  不透明目标继续走原无除法快路径，像素基线与热路径性能保持不变。
- 测试基础设施：Win32 失败注入按 HWND 多槽隔离，避免并行用例互相覆盖；
  X11 根窗口 `Xft.dpi` 用例串行化。新增 12 项回归（D3D11 HRESULT/重建、
  close-veto 顺序、全屏/最小化/移动失败事务），另新增 3 项软渲染 alpha 回归。

## 主线六：比例文本管线与 bidi 光标

- 新增 `TextLayoutEngine` 行盒契约与 `CellGridEngine` 兼容策略。默认构建继续
  使用 `0.5em × 1em` 单元格与既有像素基线；终端路径保留，不因比例排版上线而
  删除或改变语义。
- 新增 `ProportionalEngine`（`shaping` feature）：rustybuzz 整形、UAX #14
  断行、UAX #29 字素簇、段落级 Bidi P2/P3 与视觉 run、`line_height` 策略与
  LRU 行盒缓存；后端提供真实 shaped advance 后，kerning、连字与 RTL /
  复杂脚本重排进入控件几何。
- `TextLabel` / `Button` / `TextInput` / `TextArea` 改为消费行盒；
  `Table` / `TreeView` 使用 shaped advance 与方向化单行绘制；`RichText`
  保留跨样式 span 切行，但方向解析与 shaping 来自段落级 Bidi。Flex / Grid
  支持两遍布局与 `height_for_width`；`Grid` 的 `Auto` 列在超宽时从
  max-content 按可压缩量收缩到子项真实 min-content。
- shaped bidi 光标：`TextInput` / `TextArea` 普通 `Left` / `Right` 按视觉
  caret 停靠点序列导航，保留 run 边界同一逻辑偏移的两个视觉停靠点；同一 X
  的不同逻辑边界逐个可达，精确重复位置跳过。`Home` / `End` 到视觉行端点，
  跨软换行按视觉边缘进出。空 run 行回退为整行方向化绘制。纯 LTR、cell、
  密码路径与 `Ctrl+Left/Right` 逻辑词移动保持原语义。
- 三端按同一契约消费行盒：Win32（软渲染 + D3D11）、X11 与 Web 的 shaped
  绘制、命中与选区都读取 `LaidOutText`。`LaidOutText::to_json()` /
  `LineBox::to_json()` 提供 `y901.text-layout/1` 结构化导出，用于跨端比较
  行范围、基线、宽度、方向与 caret 表。契约、缓存规则与当前缺口见
  [TEXT_PIPELINE.md](TEXT_PIPELINE.md)。

## 兼容性与迁移

0.14 是 pre-1.0 的 minor 版本，按仓库约定允许破坏。完整迁移点见
[MIGRATION_0.14.md](MIGRATION_0.14.md)，主要包括：

- 调试导出默认关闭，依赖 `DebugProbe` / Web debug 导出的工程必须显式启用
  `devtools`；
- `SessionError`、`WindowRequest`、`SessionEvent`、`WindowControlAction`
  新增变体，穷尽 `match` 需要补齐分支；
- 自定义 `WindowControlSource` 应实现带 token 的失败回写，否则会话层无法
  回滚 pending 属性；
- `UiTask` 克隆会创建独立的任务级取消令牌，显式 `with_cancel_token`
  传入的共享令牌仍在克隆间共享；
- `TextMetrics` 新增 `baseline_offset`、`font_revision`、
  `shaped_line_full` 与 `shaped_line_full_directional`，均带默认实现；
  自定义控件应改用 `TextLayoutEngine` 行盒而不是“字符数 × 单元格宽”，
  第三方后端应覆盖新钩子才能进入比例路径。

## 发布与验证状态（2026-12-14）

代码与证据已在干净树冻结。以下为本机实际运行结果；最终 `v0.14.0` 提交的
CI 会在同一棵代码树上再跑一遍：

- Windows 默认全量测试 **2797 passed / 0 failed / 101 ignored / 271 targets**，
  `--include-ignored` **2898 passed**，inventory **233 binaries / 2888 tests**；
  `numbers.txt` 绑定 `HEAD=fb274a7`、`WORKTREE_DIRTY=0`，后续到 tag 的提交仅改
  `docs/` 与 README（仓库证据脚本会做 code-equivalence 校验）。
- Linux（Xvfb + llvmpipe）**2715 passed / 0 failed / 48 ignored / 271 targets**，
  `scripts/linux-verify.sh` **16/16 步 `EXIT_0`**、`SKIP_COUNT=0`、
  `LINUX VERIFY: OK`；`linux-numbers.txt` 绑定 `HEAD=640e74a0`、
  `WORKTREE_DIRTY=0`。
- 严格门禁 `gate.ps1 -Online -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence`
  输出 **`GATE OK`**，无 GPU skip；真实 Chrome 严格 smoke 末行
  **`WEB SMOKE: PASS`**，Workbench release smoke、Win32 UIA **9/9** 与
  enforced Web perf（2D + WebGL2，`overall: PASS (enforce=True)`）全部通过，
  `cargo deny` 报 **0 vulnerabilities**。
- Firefox **159.0** 与 WebKit **27.2** MiniBrowser 跨浏览器矩阵均
  `releasePass=true`、`skips=[]`；WebKit 是 Windows MiniBrowser，不冒充
  Safari/macOS。产物 bundle 哈希
  `d14ddfbfc627bebcfdf214949ad26c790b48654227f5ef95085ac8edf002a1e3`。
- Win32 微软拼音真机 **`WIN32_IME_SMOKE_OK`**：10 项 provenance checks、
  候选窗 PID/TID 绑定、切焦清空、提交、候选跟随、Ctrl+A 与 Backspace 全过；
  结果 JSON、日志与两张 PNG 已归档，HEAD 与脚本/可执行文件哈希均可复验。
- NVDA **2026.2** 扬声器回环 + ASR **`NVDA_AUDIO_SMOKE_OK`**：WAV 非静音，
  `large-v3-turbo`（CUDA）转录包含 Y901 的按钮、复选框、开关、滑块、
  数值框、表格与快捷键播报；WAV/脚本/NVDA/demo 哈希已绑定。
- `check-packaging.ps1 -Online` **12/12** crate 可打包；
  `cargo semver-checks check-release --workspace --baseline-rev v0.13.1`
  exit 0，输出 `no semver update required`。

Safari/macOS 的发布证据只能来自 tag 提交上的 GitHub Actions
`Safari Web` artifact；本机不把 Windows WebKit 结果写成 Safari PASS。
发布后回验：

- crates.io registry API **12/12** crate 均为 `0.14.0` 且 `yanked=false`；
- docs.rs **12/12** 页面 HTTP 200，且构建状态为 `All builds succeeded`；
- 仓库外独立 consumer 从 registry 解析 `y901 = "0.14.0"`，prelude、
  `shaping`、`a11y` 与 `terminal` 四项检查全部通过；
- annotated tag `v0.14.0` 指向发布代码与证据提交 `9ef3b952`；tag 提交 CI
  `49120936385` 全绿，Safari/macOS run `49120936300/1` 成功；
- GitHub Release `v0.14.0` 已创建并验证 `draft=false`、`prerelease=false`。

证据：[publish](evidence/publish-v0.14.0-2026-12-14.log)、
[registry](evidence/crates-io-v0.14.0-2026-12-14.log)、
[docs.rs](evidence/docsrs-v0.14.0-2026-12-14.log)、
[consumer](evidence/downstream-consumer-v0.14.0-2026-12-14.log)、
[GitHub Release](evidence/github-release-v0.14.0-2026-12-14.log)、
[CI](evidence/ci-49120936385-2026-12-14.log)、
[Safari](evidence/cross-platform/safari-web-evidence-v0.14.0-2026-12-14.log)。

物理多显示器、Narrator/Orca/VoiceOver 与真实 macOS 人工检查仍为
**NOT RUN**，不计入本版已通过项。人耳对读屏自然度的主观听感仍是唯一允许
保留的 SKIP。
