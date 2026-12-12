# Y901 v0.14.0 发布说明（候选）

> **状态：发布候选，尚未上传 crates.io，tag 未创建。** 工作区版本已统一为
> `0.14.0`，MSRV 保持 Rust `1.92`。本文记录本版内容与当前证据边界；发布
> 是否完成以 [STATUS.md](STATUS.md)、[ACCEPTANCE.md](ACCEPTANCE.md) 和
> [CRATES_IO.md](CRATES_IO.md) 为准。候选阶段不得把脏工作树证据写成发布结论。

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
- `Table` 补齐 Tab/Shift+Tab 相邻格编辑、程序化提交命令队列、正文/表头
  按列裁剪、零宽列处理、宽列错误与编辑缓冲分层，以及可注入的双击进入编辑
  间隔；编辑单元格提供 IME 候选锚点。
- `TextInput` / `TextArea` 在失焦或整体替换文本时清理 IME 组合串与双击候选；
  空提交只清预编辑串，不产生伪变更事件；密码框空值仍导出 UIA ValuePattern，
  但绝不导出明文或掩码占位。
- `NumberInput` 编辑缓冲改用 `TextBuffer`，支持光标、Delete 与选区绘制；
  `TextInput` / `NumberInput` 补齐 Ctrl+Home/End 文首/文末与 Shift 扩选。
  Web `keydown` 只在文本编辑角色阻止 Ctrl+Home/End 默认动作。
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
  Ctrl+A/C/V/Backspace/Delete 保留原生动作；Ctrl/Cmd+X/Z/Y 阻止原生
  cut/undo/redo 并转发框架栈，避免双执行；隐藏 IME 代理为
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
  caret X 导航，保留 run 边界同一逻辑偏移的两个视觉停靠点；`Home` / `End`
  到视觉行端点，跨软换行按视觉边缘进出。纯 LTR、cell、密码路径与
  `Ctrl+Left/Right` 逻辑词移动保持原语义。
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

## 当前证据边界

0.14 候选已经通过 Windows 默认全量测试、Linux 16 步、Xvfb + Openbox、
Win32/UIA、真实 Chrome Web smoke、Workbench release smoke、fmt/clippy、
在线与离线 `cargo deny` 以及 `cargo semver-checks`。干净候选树的计数与
真机证据已经归档；以下项目在创建 tag 前仍需按发布顺序完成，本文不把
候选写成已发布结论：

2026-12-12 最新干净候选树 Windows 复验快照（比例文本管线与 bidi 回归后）：
**2713 passed / 0 failed / 101 ignored / 271 targets**，`--include-ignored`
**2814 passed**；Linux 干净候选树复验为 **2631 passed / 0 failed /
48 ignored / 271 targets**（`HEAD=7bc7b73`、`WORKTREE_DIRTY=0`），
`scripts/linux-verify.sh` **16/16 步 `EXIT_0`**；`gate.ps1 -WebSmoke -Online`
返回 **`GATE OK`**，真实 Chrome 严格 smoke 末行 **`WEB SMOKE: PASS`**
（真实 GPU WebGL2）；inventory 为 **233 binaries / 2619 tests**，
`perf-gate.ps1 -Offline` **9/9 PASS**
（[summary](evidence/performance/perf-gate-summary-2026-12-11-0.14.json)、
[log](evidence/performance/perf-gate-2026-12-11-0.14.log)）。

- 最终文档提交的 CI 与 Safari/macOS artifact 重跑；
- 严格 `check-release-readiness.ps1 -Online -RequireReady -PrePublish`；
- `check-packaging.ps1 -Online`、独立 consumer 与发布性能门禁；
- annotated `v0.14.0` tag、crates.io 12/12 上传与 GitHub Release。

Windows 严格 gate、NVDA 音频/ASR、Win32 微软拼音 provenance、Linux
`WORKTREE_DIRTY=0` 的 16/16 与 Safari artifact 校验已经归档；物理多显示器、
完整桌面 WM 与 docs.rs 发布后检查仍是 0.14 的已知验收边界。

发布完成后，本文件的状态段、证据表与 [STATUS.md](STATUS.md) 必须一起更新；
不得只改版本号或只改本文件就宣布发布。
