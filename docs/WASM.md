# Y901 WASM 后端实现说明

> 本文设计与实现细节最初记录于 HEAD `2b1a0cd`，其历史决策表和实现状态未必反映当前源码。当前平台定位见 [`docs/PLATFORMS.md`](PLATFORMS.md)；无障碍现状以本文后附“无障碍现状”一节、CI 工作流和源码核对结果为准。
>
> **平台定位：Tier 3（演示/触达），不是产品级。** 默认非目标：产品级 WebGL/WebGPU
> 默认路径、高帧率整屏动画、IME 候选窗钉位、跨 canvas 共享运行时状态、独立 OS 弹窗。
> 同一页面现已支持多个 canvas / runtime 实例。可选 `webgl` feature 已提供与桌面后端
> 共用的 WebGL2 实例化场景与运行期上下文恢复（默认 off）。没有 WebGL2 上下文时回退
> Canvas2D；只有场景 shader / 资源编译失败时才保留同一上下文上的纹理上屏。
> FileDrop 只提供浏览器允许的文件元数据，
> 不提供绝对路径。DOM 无障碍树只在 `a11y` feature 下提供
> （隐藏 ARIA 镜像，已接入帧循环，并由真实无头 Chrome 的 AXTree 验证角色、名字、值与
> 动态更新、稳定 DOM id、`aria-activedescendant`、IME 桥上的单行/多行全文/选区代理与
> 只读焦点代理、
> 容器委托 `click` 激活真实控件和 Tab/Shift+Tab 焦点遍历，以及表格 / TreeView /
> ListView / Tabs / ComboBox / MenuBar 的键盘活动项与 Enter 提交；
> 默认 `a11y` 路径是只读镜像；显式 feature `web-editable-mirror` 已提供单行
> `TextInput` 与多行 `TextArea` 的 `contenteditable` 实验并通过真实 Chrome CDP，
> Firefox 159 / WebKit 27.2 的 DOM 编辑阶段也已通过。**真实 NVDA 默认代理与实验
> 镜像的“正文变化 + 播报”机器双断言均已验；人耳主观听感、完整角色替换、跨引擎
> 真实 IME composition 与真人读屏器走查仍未做**）。需要产品级
> Web 能力的项目不应选这个后端。分层说明见 [`docs/PLATFORMS.md`](PLATFORMS.md)。

## 1. 方案概述

`y901-backend-web` crate 把 `WindowBackend` 契约实现在浏览器 canvas 上，让同一套 `UiTree` / 组件 /
运行时在 wasm32 上跑起来。

- **渲染**：默认是 Canvas2D 路径：`SoftBackend` 产出 **BGRA、自上而下**的像素，
  `Present` **只换通道（BGRA→RGBA）** 后走 `putImageData`。可选 `webgl` feature 把同一棵
  `UiTree` 录制进与桌面后端共用的 96 字节实例场景，由 WebGL2 绘制 SDF 形状、渐变、
  字形图集和图片；字形覆盖度仍由 CPU 光栅化。两条主路径保持同一行序与坐标语义。
- **帧循环**：`requestAnimationFrame` 驱动，`run()` 立即返回。
- **输入**：鼠标 / 滚轮 / 键盘 / 中文输入法全部接线完成（见 §3.1）。
- **依赖**：只用 `wasm-bindgen`，**不用 `web-sys` / `js-sys`**；所有 DOM 类型手写在 `src/bindings.rs`。

## 2. 核心决策与实际状态

| # | 决策 | 现状 |
|---|---|---|
| **D1** | 复用 `y901-runtime` 的 `frame_step`，不另写循环 | ✅ 已实现（含 `dt`，见 §8.1） |
| **D2** | `run()` 立即返回，帧由 rAF 推进 | ✅ 已实现 |
| **D3** | 默认 Canvas2D `putImageData`，可选 WebGL2 实例化场景 | ✅ 已实现；**2026-11-30 起两级缓存 + 只上传脏窗口**；2026-12-03 起 `webgl` 走与 D3D11 / X11 GLES3 共用的 `GpuScene`，并支持上下文丢失后的资源重建与场景恢复（见 §3.2） |
| **D4** | DPI 强制 1.0 → **改为读真实 `devicePixelRatio`** | ✅ 2026-11-30：`canvas.width = CSS × dpr`、`soft.set_dpi_scale(dpr)`、指针坐标 × dpr（见 §3.3） |
| **D5** | IME 走隐藏 `<input>` / `<textarea>`，不做候选窗钉位 | ✅ 已实现；单行走 input，多行走 textarea；候选窗由浏览器绘制，我们不钉位 |
| **D6** | 只依赖 `wasm-bindgen`，绑定手写 | ✅ 已实现（`bindings.rs` 约 400 行）；绑定 golden test 已实现（见 §5） |

## 3. 关键数据通路

### 3.1 事件

**canvas 上**绑定：`pointerdown` / `pointermove` / `pointerup` / `pointercancel` / `contextmenu` /
`wheel`，以及 `dragenter` / `dragover` / `drop`。
**window 上**绑定：`keydown` / `keyup` / `composition*` / `input` / `paste` / `blur` / `focus` /
`resize`（DPR 与旧浏览器回退）。**canvas 自身 CSS 尺寸**由 `ResizeObserver` 观察。

**指针用 Pointer Events 而不是 Mouse Events**（2026-11-30 改）：`pointerdown` 时调
`canvas.setPointerCapture(pointerId)`，之后**拖出画布也能继续收到 move/up** ——
这正是 Win32 侧 `SetCapture` 解决的同一个坑（审计项 #29：拖出客户区松手 ⇒ 控件永久
`dragging`）。`pointercancel`（触摸被系统手势抢走）保存按下原点并补一个对应
`MouseUp`，同时清理 pressed 状态；否则同样留下永久拖拽态。事件坐标是 CSS 像素，
经 `keys::pointer_pos` 乘 dpr 并钳制到画布内。

**高频 `pointermove` 合并（2026-12-02）**：`pointermove` 回调不再无条件入队；
`push_pointer_move` 只在队尾也是 `RawEvent::MouseMove` 时更新坐标，遇到
`MouseDown` / `MouseUp` / 键盘等事件即停止合并，保证按钮操作顺序。真实 Chrome
在同一 JS task 内同步派发 **48 个** `pointermove`，Host 恰好收到 **1 个**
`MouseMove`。合并只发生在 DOM 队列边界，不做跨帧采样。

**同帧 `wheel` 合并（2026-12-02）**：`push_wheel` 只合并队尾连续、坐标与修饰键
完全相同的 `wheel`，并把 delta 直接累加；换坐标、换修饰键或遇到按钮 / 键盘事件
即保留各自顺序。真实 Chrome 在同一 JS task 内同步派发 **32 个** `wheel`，Host
只收到 **1 个**，合并 delta 为 `76.8000259399414`（等于 `1.2 × 32 × dpr`，dpr=2）。
**隐藏 `<input>` 上**绑定：`keydown` / `compositionstart` / `compositionupdate` / `compositionend` / `input`。

**`keyup` 与长按重复（2026-11-30 接入）**：`RawEvent::KeyDown` 带 `repeat: bool`，
新增 `RawEvent::KeyUp`；runtime 把它们翻成 `UiEvent::KeyRepeat` 与 `UiEvent::KeyUp`。
Web 直接读取 `KeyboardEvent.repeat`，并在 `keyup` 时同样检查“焦点属于本实例”与
“输入法组字中”两道闸门。可打印字符仍只由 `input` 提交，释放事件不会重复插入文本。

#### 文本输入：两条通路，互不重叠

| 输入 | 通路 | 说明 |
|---|---|---|
| **ASCII / 直接字符** | 浏览器写入活动隐藏代理（input / textarea）→ **`input` 事件** → `RawEvent::Ime { composition: false }` → `UiEvent::Text` | `keydown` 对可打印键**直接 return**，不产生 `Char` |
| **中文（IME 组字）** | `compositionstart/update/end` | `update` → `Compose`（画拼音）；`end` → `Text`（提交） |

**真实浏览器验收（2026-11-30）**：CDP `Input.imeSetComposition` 输入 `ni` 后，
只读探针确认 `TextInput.preedit == "ni"` 且正文仍是 `admin`；随后提交 `你`，
正文变成 `admin你`、`preedit` 清空。`scripts/web-smoke.ps1` 已把这条序列纳入固定断言。
仍未覆盖的是操作系统真实中文输入法与候选窗交互。

**全文/选区代理 B1 + B2（2026-12-06 已接线）**：隐藏代理不再只把 `input.value`
当成“本次插入的字符串”追加到旧正文。**B1** 对单行、非敏感、声明 `set_text` 的
`TextInput` 使用隐藏 `<input>`；**B2** 对多行非敏感 `TextArea` 使用独立的隐藏
`<textarea>`（`y901-ime-multiline`，实例 id 追加 `-multiline`）。两者都维护完整
代理状态：

- 帧末把控件全文、UTF-16 选区和方向写入活动隐藏代理；组字期间暂停回写，避免抹掉候选串；
- 非组字的 DOM `input` 与 `compositionend` 都读取同一次完整快照（text / anchor / cursor），
  下一帧通过 `UiEvent::Action { name: "set_text_selection" }` 原子写回控件；
- 快照边界接受空正文与反向选区，UTF-16 偏移按 grapheme cluster 吸附后再转为 UTF-8 字节；
- `multiline=true` 的 `TextArea` 走隐藏 `<textarea>`，接受换行与多行全文；敏感字段
  仍走 `type=password` 的隐藏 `<input>` 并清空旧值；无 `set_text` 的焦点不进入代理；
- 单行/多行切换时先把焦点迁到新代理，再给旧代理写 `aria-hidden=true`。不能反过来：
  Chrome 会拒绝隐藏仍持有真实焦点的旧代理；
- Chrome 对折叠选区常把 `selectionDirection` 规范化成 `forward`。框架只在端点不同时
  比较方向，避免对同一光标每帧重复 `setSelectionRange`。

真实 Chrome 验收：AltGr 按当前位置插入 `@`，控件与代理均为 `admin@`，光标 6/6；
IME 组字时控件正文仍为 `admin`、预编辑串为 `ni`，提交后正文与代理均为 `admin你`
（6/6），再次相同提交后为 `admin你你`（7/7）。同一轮 smoke 还确认密码框、
非文本焦点的隐藏 input 仍为空值。B2 的多行阶段在 `www/textarea.html` 中验证：
`第一行\n第二行` 以 UTF-16 7/7 写入隐藏 textarea；组字 `ni` 时正文不变、
候选位于 9/9，提交 `你` 后正文/代理为 `第一行\n第二行你`（8/8）；再插入换行
得到 9/9；`Ctrl+A` 代理选 0–9；替换为 `替换\n完成`（5/5）；切到单行
`after-in` 时 `activeElement=y901-ime`，切回 `note-in` 时
`activeElement=y901-ime-multiline` 且正文保留。同一页通过
`DOM.describeNode` 的 `backendNodeId` 调用 `Accessibility.getPartialAXTree`，
初始与替换后都确认代理为 `textbox`、名字“备注”、完整 value、
`multiline=true`、`focused=true`、`ignored=false`。证据
[`ime-b2-axtree-2026-12-06.log`](evidence/ime-b2-axtree-2026-12-06.log)、
[`web-smoke-2026-12-06-ime-b2-axtree.log`](evidence/cross-platform/web-smoke-2026-12-06-ime-b2-axtree.log)。

Firefox 159.0 与 WebKit 27.2 的 Playwright 矩阵也新增 TextArea 阶段：初始代理
7/7、追加文本、Enter 换行、`Ctrl+A` 0–9、替换 `替换\n完成`（5/5），以及
`y901-ime` ↔ `y901-ime-multiline` 的焦点、隐藏标志与正文保留均通过。该矩阵
不模拟真实 OS 输入法候选窗，组字验收仍以 Chrome CDP 为准。证据
[`web-cross-browser-2026-12-06-ime-b2.log`](evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log)。

**真实 NVDA 机器语音（2026-12-06）**：`scripts/nvda-web-smoke.ps1` 启动真实
非 headless Chrome 与真实 NVDA 2026.2，等待 `NVDA initialized` 后把 Chrome
带到前台，并运行既有 CDP `textarea` 探针。NVDA 的 `speech.speak` 日志实际
包含“备注 / 编辑框 / 多行 / 当前值：第一行 第二行你 / 第二行你”、
“切换目标 / 编辑框 / 当前值：tail / tail”与
“备注 / 编辑框 / 多行 / 当前值：替换 完成 / 完成 已选择”，脚本末行
`NVDA_WEB_SMOKE_OK`。同一轮还保留 AXTree value / `multiline` / `focused`
与 input↔textarea 往返断言。这是真实 NVDA 进程对真实 Chrome 焦点的机器语音
事件，**不是**人耳对重音、停顿、自然度的主观验收，也不是 Safari/macOS 或真实
OS 输入法候选窗验收。证据
[`a11y-nvda-web-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-2026-12-06.log)、
[`a11y-nvda-web-run-2026-12-06.log`](evidence/cross-platform/a11y-nvda-web-run-2026-12-06.log)。

**真实 NVDA 镜像双断言（2026-12-07）**：`scripts/web-cdp-probe.mjs` 新增
`nvda-editable-textarea` 与只读 `nvda-editable-read`。前者在
`textarea-editable.html` 聚焦“备注”、`Ctrl+End` 后键入 `nvda` 与中文标记
`镜`；后者不修改页面，只回读 UIA 焦点操作后的正文。`scripts/nvda-web-smoke.ps1
-Mirror` 自动使用 `www/pkg-a11y-editable`，在 CDP 键入后通过 Chrome UIA 查找
`ControlType.Edit` / 名称“备注”并调用真实 `SetFocus()`。实测 widget、镜像 DOM、
Chrome AX value 与只读回读均为 `第一行\n第二行nvda镜`；UIA
`found=true/focused=true/error=''`；NVDA `speech.speak` 实际出现
“备注 / 编辑框 / 多行 … / 镜”，末行 `NVDA_WEB_MIRROR_SMOKE_OK`。默认代理路径
同日改用 UIA `BoundingRectangle` 实际鼠标点击 + 真实 `NVDA+Tab` 读回
“当前值：替换 完成”，末行 `NVDA_WEB_SMOKE_OK`。CDP 合成键入本身未稳定产生
逐字 speech；镜像证据来自键入后的真实 UIA 焦点读回。仍不是 OS 输入法候选窗、
Safari/macOS 或人耳主观听感验收。证据
[`a11y-nvda-web-mirror-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log)、
[`a11y-nvda-web-2026-12-07.log`](evidence/cross-platform/a11y-nvda-web-2026-12-07.log)。

**ARIA 文本镜像可编辑语义 M5-A（2026-12-06）**：`y901-a11y::aria` 现在为
`textbox` 镜像写 `aria-readonly="false"`（禁用控件为 `true`），并显式写
`aria-multiline="true"`（多行）或 `"false"`（单行）。显式 false 是必要的：
Chrome 对任何 `contenteditable` 焦点面都可能推导出 `multiline=true`，单行实验
镜像若不写 false 会在 AXTree 中被读成多行。默认路径的真实 Chrome AXTree 断言
镜像为 `textbox`、正确 `multiline`、`readonly=false`、`focused=false`，而真实
焦点仍在隐藏 `#y901-ime-multiline`；初始与全选替换后都保持。**默认镜像仍是
不可聚焦的只读 DOM，不是 `contenteditable`，不接收输入**。实测 Chrome 会把
`div role=textbox` 的 AX value 换行折叠为空格，原生 `<textarea>` 保留 `\n`，
因此完整多行正文以原生代理为准。证据
[`web-smoke-2026-12-06-mirror-editable-semantics.log`](evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。

**M5-B 实验性单行/多行可编辑镜像（2026-12-07）**：新增默认关闭的
`web-editable-mirror` feature。非敏感、启用、未只读、声明 `set_text` 的单行
`TextInput` 或多行 `TextArea` 会写 `contenteditable="plaintext-only"`、显式
`aria-multiline`，多行再写 `white-space:pre-wrap`，并由镜像持有唯一真实焦点；
密码和不兼容焦点仍回退隐藏原生代理。输入通过 DOM Range → UTF-16 → Y901 UTF-8
grapheme 字节选区形成全文快照，交给 `set_text_selection`；框架写回时暂停内容
`MutationObserver`。单行把 CR/LF 归一化为空格；多行统一为 `\n`，保留空行与
末尾换行。多行文本以单文本节点 + `pre-wrap` 渲染；若正文以换行结尾，DOM
临时追加 U+200B 哨兵并写 `data-y901-tail-sentinel="1"`，捕获时只剥离这一个
带标记的末尾哨兵，避免误删正文内部或末尾合法输入的 U+200B，同时避免
Chromium 把尾随换行后的 caret 折回上一行。`beforeinput` 拒绝浏览器段落插入，
Enter 统一由框架 `KeyDown` 处理，避免双换行；浏览器原生粘贴/拖放、格式化与
原生 history 仍由实验边界拒绝默认路径——但 `Ctrl+V` 会先由窗口级 `paste` 把
`text/plain` 同步写入框架剪贴板缓存，再由控件插入一次，拖放/富文本仍不接受。

真实 Chrome 覆盖：单行 ASCII、Backspace、Unicode、真实 composition、全选替换、
Enter 禁换行、敏感值零泄漏、DOM 克隆/重排/注入/删除/清空恢复与 `dispose()`；
多行 `第一行\n第二行` 的 ASCII/Backspace、合法 U+200B 输入/删除、Enter 只产生
一个换行且后续字符落在新行、真实 composition `ni → 你`、`Ctrl+A` 全选后
`替换` + Enter + `完成`、
切到单行 `aria-multiline=false` 后 Enter 不换行、切回多行保持正文与换行、
`dispose()` 清理镜像与两个原生代理。真实外部 `Ctrl+C` / `Ctrl+V` 另验证单行
与多行镜像只粘贴一次；随后 `Ctrl+Z` / `Ctrl+Y` 由框架撤销栈回写正文、镜像与
AX value，浏览器原生 history 不执行第二遍。剪贴板入口把 Windows CRLF、CR 与
U+2028/U+2029 统一为 LF。Chrome AXTree 同时断言多行
`multiline=true`、单行 `multiline=false`。双实例还覆盖唯一镜像焦点、owner/文本
隔离、right 销毁后 left 恢复。实验产物 `www/pkg-a11y-editable` 不进入 release
wasm 预算矩阵。

2026-12-07 的 Playwright 矩阵让 Firefox 159.0 与 WebKit 27.2 通过同一单/双实例
及多行 DOM 编辑阶段：`plaintext-only` 焦点、单行 ASCII/Backspace/Unicode/
Enter 拒绝、多行 ASCII/Backspace/Enter 单换行/继续输入/Ctrl+A 替换、密码回退
与 `dispose()` 清理均 PASS；Playwright 无跨引擎真实 IME composition 原语，该
子项明确 SKIP，真实组字仍由 Chrome/CDP 覆盖。跨引擎真实 IME composition 与
真人读屏器走查仍未验收；真实 NVDA 镜像机器双断言已 PASS。证据
[`web-smoke-2026-12-07-final.log`](evidence/cross-platform/web-smoke-2026-12-07-final.log)、
[`web-smoke-2026-12-07-editable-mirror.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log)、
[`web-smoke-2026-12-07-editable-clipboard-undo.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)、
[`web-smoke-2026-12-07-default-clipboard-normalize.log`](evidence/cross-platform/web-smoke-2026-12-07-default-clipboard-normalize.log)、
[`web-smoke-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log)、
[`web-smoke-2026-12-07-full-textarea.log`](evidence/cross-platform/web-smoke-2026-12-07-full-textarea.log)、
[`web-cross-browser-2026-12-07-editable.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable.log)、
[`web-cross-browser-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log)。

> **证据口径**：`web-cross-browser-2026-12-07-editable.log` 是 0.11 旧日志，末尾的裸
> `PASS` 不再算发布级通过；同一份 JSON 明确写着
> `editable.composition.status=SKIP`。当前口径以
> `web-cross-browser-2026-12-07-editable-textarea.log` 的
> `PASS (NON-RELEASE; skipped optional stages)` 为准，且 `releasePass` 仍为
> `false`；两者都不证明跨引擎真实 IME composition 或真人读屏器验收。

**唯一的交叉点**：部分浏览器在 `compositionend` 之后会把同一串回写进 `input.value` 并再发一次
`input`。用 `last_committed` 记录已提交串，`input` 回调遇到相同串就丢弃（`input.rs` 的输入过滤
是其中的纯判定，带单测）。

**敏感控件 IME 桥（2026-12-01）**：每帧从 `semantics().sensitive` 同步隐藏 input 的
`type`。聚焦密码框时切到 `type=password` 并清空旧 `value`；离开后恢复 `type=text`
并再次清空。真实 Chrome 中组字 `ni` 不进入 AXTree，焦点节点只显示掩码。这只是
**浏览器无障碍树出口**的隔离：同源页面脚本仍可读取隐藏 input 的 `.value`，不是对抗
恶意同源脚本的安全边界。

**Web P1 生命周期与 DOM 所有权（2026-12-06）**：

- runtime 安装先原子预占 `(runtime_id, canvas_id)` 槽位，再创建 DOM / 树；`run` 或
  registry 注册失败会 dispose 本实例并释放槽位，`WasmState::drop` 是最后的幂等兜底。
- IME 桥用实例唯一的 `data-y901-ime-owner` 标识所有权，不用 id 猜归属。页面预置
  同 id 元素会被拒绝；外部删除桥节点后若插入同 id 空壳，框架摘掉抢占者 id，恢复
  仍持有事件监听器的缓存节点，并在框架原本持有焦点时恢复 `document.activeElement`。
- `#y901-a11y` 容器、`role="none"` 内容层与 live region 每帧校验拓扑和父子关系。
  容器或内容层被删除/替换时会复用缓存节点重挂；拓扑变化后重装委托 click，避免
  “DOM 恢复了但激活失效”。IME/ARIA 的事件仲裁使用 `isSameNode`，不比较 id。
- `web-build.ps1` / `web-smoke.ps1` 从 workspace `Cargo.lock` 读取 wasm-bindgen
  版本，只接受 `--version` 精确匹配的 CLI；显式 `WASM_BINDGEN` 版本不符直接失败，
  不做静默 fallback。

`y901_backend_web::ime_binding` 的 UTF-16 与字节偏移、选区吸附及 `ProxyKind`
已接入上面的全文代理；`ImeBindingState` 的 owner/epoch/echo 状态机仍是独立测试
合同，浏览器监听器继续使用桥自身的焦点/提交记账。**B1/B2 默认覆盖非敏感
`TextInput` 与 `TextArea` 的原生隐藏代理；它们本身不是可编辑 ARIA 镜像。**
显式启用 `web-editable-mirror` 后，`ProxyKind::Mirror` 会把一个合格单行
`TextInput` 或多行 `TextArea` 切到可编辑镜像，其余控件仍走原生代理。敏感
字段与非文本焦点仍不进入可编辑镜像；跨引擎真实 OS 输入法候选窗与真人读屏器
走查不在已验收边界内。真实 NVDA 镜像机器双断言已验，但它不是 OS 输入法
候选窗或真人走查。证据是 Chrome CDP 组字、Firefox/WebKit DOM 编辑与 NVDA
机器语音日志。

**键盘细节（2026-12-01，2026-12-12 修订）**：Meta/⌘ 在 DOM 层折叠为 `ctrl`，
Cmd+A/C/V/X/Z/Y 在非文本编辑焦点下走框架快捷键；文本编辑控件中
Ctrl+A/C/V 放行并转发，普通 Backspace/Delete 与 Ctrl+Backspace/Delete
阻止浏览器原生动作并转发，Ctrl/Cmd+X 与 Z/Y 也阻止浏览器原生动作：
剪切只由框架执行一次“复制选区 + 删除 + 一次撤销”，撤销/重做只执行框架栈。
Space 虽然是单字符，仍强制进入 `KeyDown`；作为按钮 / 复选框
激活键时，只有 UiTree 当前有焦点才同步 `preventDefault()`，无框架焦点时保留页面
默认滚动 / 激活行为。AltGr / macOS Option 的可打印字符只由 `input` 提交，
避免双写。`compositionend` 的去重标记只消费一次：下一个真实相同字符仍能进入。

**浏览器默认动作边界（2026-12-11）**：`keydown` 的默认动作在事件返回后立即执行，
而 `RawEvent` 要到下一帧才 dispatch，因此同步闸门只能依据 UiTree 当前可读取的
快捷键表、焦点、文本编辑角色与 Tab 消费结果。`crates/y901-backend-web/src/keys.rs`
的 `KeydownGate { prevent_default, forward }` 把结果明确分成三种组合；以下边界均在
Y901 已接管键盘（DOM 焦点属于本实例）时生效：

- **阻止并转发**：命中已注册快捷键的首次 `Key` 与 `KeyRepeat`；自动重复是否真正
  派发命令仍由 `Shortcut::repeat` 决定，默认动作不能借长按重复绕开。
- **阻止并转发**：文本编辑控件中的 Ctrl/Cmd+Z/Y。浏览器原生 undo/redo 会先改
  隐藏代理并产生 input 快照，随后框架又执行自己的撤销栈，实际消费两步历史；
  因此这里必须阻止默认，只让 `TextInput` / `TextArea` / `NumberInput` 的框架栈执行。
- **阻止并转发**：文本编辑控件中的 Ctrl/Cmd+X。`TextInput` / `TextArea` / `NumberInput`
  统一执行复制选区、删除与一次撤销记录；若放行原生 `cut`，浏览器和框架会各删
  一次、各写一次剪贴板，选区偏差时还可能产生第二条历史。
- **放行但仍转发**：文本编辑控件中的 Ctrl+A/C/V。保留浏览器原生全选/复制/
  粘贴链路；Ctrl+V 必须让 `paste` 到达隐藏代理后才有剪贴板缓存。
- **阻止并转发**：文本编辑控件中的普通 Backspace/Delete 与
  Ctrl+Backspace/Delete。框架只执行一次删字/按词删除；若放行原生动作，
  隐藏代理与框架会各删一次，DOM 快照还会污染撤销栈。
- **放行且不转发**：未注册的 `Alt+Left/Right` 与
  `Ctrl+PageUp/PageDown` 完整交给浏览器，避免控件与后退/前进或标签切换各执行
  一次。已注册的同一组合仍走上一类快捷键分支；浏览器接管范围只含这些精确修饰键
  组合，不扩大到其它 `Alt`/`Ctrl` 组合。
- 未被已注册快捷键（含显式注册的 Tab/Shift+Tab）接管时，Tab/Shift+Tab 由
  `UiTree::tab_route(shift, ctrl, pending_steps)` 得到 `Leave` / `Widget` /
  `Traverse`。只有 `Widget` 与 `Traverse` 阻止默认动作并转发；`Leave` 不阻止也
  不转发。`tab_consumed` 只是 `tab_route(...) != Leave` 的兼容包装；详见下一段
  “Tab / Shift+Tab 与出口契约”。
- `Ctrl+Home/End` 仅在文本编辑角色（`Role::is_text_editing()`，当前含
  `text_input` 与 `number_input`）下阻止默认动作；
  焦点在按钮、列表等未实现该语义的角色时放行，避免按键无响应。`TextInput`、
  `TextArea` 与 `NumberInput` 均实现文首/文末；本轮 `TextInput`、`NumberInput`
  补齐 Shift 扩选，`NumberInput` 的编辑缓冲改为 `TextBuffer`，支持光标、Delete
  与选区绘制，并与 `TextInput` / `TextArea` 共用按词删除边界、剪贴板与撤销栈。
  `NumberInput` 同样声明 `multiline=false` 与 `set_text`，Web 隐藏代理维护全文
  和选区；浏览器快照里的非数值字符会被过滤，光标按过滤后的偏移重映射。
- 其它键保持既有语义：UiTree 有焦点时方向键、Home/End、PageUp/PageDown、Space、
  Backspace/Delete 拦截；未命中注册快捷键且 UiTree 无焦点时保留页面默认滚动等
  行为；DOM 焦点在页面其它输入框时整套闸门不生效。

`crates/y901-backend-web/src/keys.rs` 的宿主机单测覆盖首次/重复快捷键、无焦点导航、
有焦点激活、文本编辑例外、Ctrl/Cmd+Z/Y 阻止默认并转发、
`Ctrl+Home/End` 角色边界、`Ctrl+Backspace/Delete` 阻止原生删字、
修饰导航不转发与 Tab 路由。

**同帧全文快照顺序（2026-12-11）**：浏览器保证 DOM `input` 早于同一批后续
`keydown`，但 `RawEvent::KeyDown` 到下一帧才派发。`keydown_handler` 因此先用
`try_borrow_mut` 同步消费 pending 全文快照，再依据最新正文/选区做默认动作闸门并
入队 KeyDown；借用冲突时安全放弃，由帧后 `apply_pending_ime_edit` 兜底。全量快照
入队时会清除尚未派发的旧 `RawEvent::Ime { composition:true }`，防止提交后的
preedit 回挂。已知非阻塞边界：同一 DOM 批内若在两个控制键之间插入快照，当前仍以
最后一次快照为准，较早排队的控制键可能看到更新后的正文；真实用户逐次按键通常
各自成批，严格 smoke 覆盖 Q+V、Q+A+C、Q+Z/Y 这些常见同批序列。

**文件拖放（2026-11-30 接入）**：canvas 的 `dragenter` / `dragover` 只调用
`preventDefault()` 声明合法落点；`drop` 读取 `DataTransfer.files`，把
`name / size / MIME` 填进 `DroppedFile`，再发 `RawEvent::FileDrop { paths: [], files, x, y }`。
浏览器安全模型不提供绝对路径，因此 `paths` 保持空，**不构造伪路径**。普通文本拖动的
`files.length == 0`，不会误报成文件拖放。

#### 坐标

**画面与 DOM 同向**：软缓冲自上而下、`ImageData` 自上而下、UI 树的 y 也自上而下，
所以 `offsetY` 直接就是 UI 的 y（`keys::to_ui_y` 只做越界钳制）：

```rust
// keys::to_ui_y(height, y_dom) = y_dom.clamp(0.0, height - 1.0)
```

> 历史坑：曾经 `present` 对整帧按行翻转（画面上下镜像），输入坐标只能跟着反向映射
> `height - 1 - y_dom` 才能点中。两层错误互相掩盖，页面其实是倒的。现已统一为自上而下。

**高度必须实时**（`WasmState.canvas_h: Rc<Cell<f32>>`，resize 时更新）；用安装时快照会导致
拉窗后点击命中错行。

#### 焦点

`mousedown` 时**先 `preventDefault()`**（阻止 canvas 抢回焦点）再把焦点给隐藏 `input`；
canvas 上设了 `tabindex="0"` 与 `outline: none`。`window` 的 `focus`/`blur` 已接线：`blur` 记下焦点是否还在隐藏 IME 代理上，
`focus` 仅当 `keys::should_refocus(interacted, had_focus)` 为真时才 `input.focus()`。
两者都先按 `focus_is_ours(canvas)` 判断真实焦点，不再无条件抢回页面外部输入框。
**不能无条件抢**：页面刚打开或用户正在地址栏时都不应抢焦点。

**真实浏览器焦点隔离验收（2026-11-30）**：页面同时放一个外部 `<input>`。自动化真实点击
外部框并键入 `X`，外部值变成 `outsideX`，Y901 的 TextInput 始终停在 `admin`；
再点回 canvas 键入 `Y`，Y901 恢复为 `adminY`。这验证了 window 级监听器不会误处理
页面其它输入框的事件，也验证了离开后再回来的焦点恢复路径。

**Tab / Shift+Tab 与出口契约（2026-11-30，2026-12-11 修订）**：Y901 接管键盘
（DOM 焦点属于本实例）后，Tab 在未被已注册快捷键分支接管时不再用单一布尔闸门
判断，而是由
`UiTree::tab_route(shift, ctrl, pending_steps)` 返回
`TabRoute { Leave, Widget, Traverse }`
（`crates/y901-ui/src/tree.rs:795`、`:3616`）。`tab_consumed` 现在只是
`tab_route(...) != Leave` 的兼容包装（`:3677`）。

- **`Leave`**：树没有不同目标可去。Web 不 `preventDefault()`、不把事件送入
  UiTree，完整交给浏览器页面顺序焦点。
- **`Widget`**：非 modal、焦点控件声明 `wants_tab()` 且不是 Ctrl+Tab；仍由 Web
  消费并转发，但树焦点不移动，也不增加 Tab 投影步数。
- **`Traverse`**：树内或当前浮层内存在不同目标；Web 阻止默认动作并转发，由框架
  移动焦点。模态打开且未按 Ctrl 时，Tab 直接走 `Traverse`（live/open modal root
  或 top modal popup）；已关闭或陈旧的 modal 不拦截。
- **边界与回绕**：未被 `Widget` 分支接管的普通 Tab/Shift+Tab 在非边界
  `Traverse`，在首/末项边界 `Leave`。`UiTree.tab_wrap` 默认 `true` 供桌面回绕；
  Web `install` 调用 `set_tab_wrap(false)`，因此到边界不会回绕。
  `UiEvent::Key` 与 `KeyRepeat` 使用同一路由。
- **浮层**：焦点在非模态浮层时按该浮层的焦点 id 投影，Tab/Shift+Tab 只在浮层内
  遍历，不会跳回主树或越过浮层边界。
- **Ctrl+Tab**：和其它 Tab 一样按 `tab_target_differs` 判断是否存在不同目标。单
  `TextArea` 开启 `tab_indents` 且浮层/树内没有第二个目标时，`Ctrl+Tab` 返回
  `Leave`，浏览器按其原生 Ctrl+Tab 语义处理，框架不再形成键盘陷阱；只有存在
  不同目标时才 `Traverse`。
- **同帧投影**：Web 的 `pending_tab_steps` 记录同帧已判定但尚未 dispatch 的净
  Tab 步数。`Traverse` 时 `+1/-1`，`Widget` 不改变；从倒数第二项 `save` 快速连按
  两次时，第一次投影到 `history`，第二次按 `pending=1` 直接 `Leave` 到
  `btn-refresh`，不会因树还停在 `save` 而回绕 `user-in`。
- **Web 出口事务**：`Leave` 时先 `set_focus(None)`。若返回 `Vetoed`（或清焦点
  失败），调用 `preventDefault()` 保持当前 DOM 焦点；成功后移除尚未派发的 Tab、
  清空投影、`canvas.focus()`，并校验 `activeElement` 确实落到 canvas。浏览器随后
  的默认 Tab 从 canvas 在页面中的实际位置继续，而不是从 body 末尾的隐藏代理开始。
- **焦点往返**：canvas 保持 `tabindex="0"`，隐藏 IME `<input>` / `<textarea>` 均为
  `tabindex="-1"`：只允许程序化聚焦，不成为页面 Tab 停靠点。Tab 从页面重新进入
  canvas 时，canvas `focus` 监听器把 DOM 焦点转交给当前代理（Mirror 优先，其次
  TextArea，其次 input），让可打印输入继续落到 `input` / composition 事件；Tab
  出口那一次用抑制标记避免监听器又把焦点抢回代理
  （`crates/y901-backend-web/src/lib.rs:2219`、`:2705`、`:3048`、`:3556`）。

真实 Chrome + NVIDIA RTX 4060 Laptop GPU WebGL2 的验收分两路：
`scripts/web-tab-exit-probe.ps1` 是独立探针（dev+devtools 包）；
严格 `scripts/web-smoke.ps1`（无 `-AllowSkip`）使用 release+devtools 包，
已真实 PASS：exit 0，末行 `WEB SMOKE: PASS`。20c 实际行：
`[web-smoke] Tab exit target=user-in exit=btn-refresh tree-focus=cleared path=pass-in->port-in->cancel->save->history last=history repeat=port-in->cancel->save keyRepeat=+2 rapid=save->btn-refresh rapidMs=2 reenter=y901-ime-dev tab-order=user-in->pass-in nav=unprevented host-keydown+0 popstate=1`

独立探针还覆盖 Shift+Tab 回到 IME 代理且不恢复旧焦点、再次 Tab 依次进入
`user-in` / `pass-in`，以及未注册 Alt+Left 与 Ctrl+PageUp 的
`defaultPrevented=false`、`hostEvents.keyDown` 增量 0 与 Alt+Left 同页
`popstate`。入口为 `scripts/web-tab-exit-probe.ps1`，输出
`TAB_EXIT_PROBE_EXIT` / `TAB_EXIT_RESULT`。树内 Tab 序列仍由既有正向
`user-in → pass-in → port-in → secret-note` 与 Shift+Tab 回归覆盖；每步隐藏 ARIA
镜像只有一个 `data-y901-focused=true`，IME 代理与 Chrome AX 焦点同步。首轮真机
验收发现 `UiTree::set_focus` 未把旧/新节点标脏，导致无控件事件时可整帧
`Skipped`、ARIA 镜像停旧；已在框架层修复并加回归测试。

**表格方向键与当前单元格（2026-11-30）**：焦点到 `Table` 后，
`ArrowRight / ArrowDown / Home / End` 沿用表格控件已有的键盘语义，移动活动列/选中行。
Web 焦点代理解析 `aria-activedescendant`，在焦点节点的子树内找到活动单元格，
把“表格；当前单元格：成功”等摘要写到 IME 桥的 `aria-description`。真实 Chrome 实测
`r0c0/2026-11-14 10:32 → r0c1/成功 → r1c1/失败 → r0c1/成功 → r2c1/成功`，
镜像表格的 AX `activedescendant` 与目标 `cell` 同步更新。敏感活动单元格只报
“敏感内容已隐藏”。

#### 光标形状

`mousemove` 记录 UI 坐标 → 每帧 `apply_pending` 里 `tree.cursor_at(pos)` → 映射到 CSS
（`pointer` / `text` / `ew-resize` / `ns-resize` / `grab` / `default`），用
`style.setProperty("cursor", css, "important")` 写入。**不能用 `setAttribute("style", …)`**：
那会整条覆盖内联样式，把页面 CSS 的 `width/height` 一并抹掉，resize 就此失效（踩过）。

### 3.2 呈现

**页面约定**：页面必须提供 `<canvas id="y901-canvas">`。wasm 分支通过
`document.get_element_by_id("y901-canvas")` 取它，**`create_runtime()` 签名不变**。
页面 CSS 负责尺寸（`width:100vw; height:100vh`），Rust 只写背存储尺寸与 `cursor`。

**多 canvas / 多 runtime（2026-12-01）**：旧约定继续保留；需要多个实例时使用：

- 演示/验收入口：`y901_start_on(canvas_id, instance_id)`；
- 业务入口：`y901_shell::create_runtime_on(canvas_id, instance_id)`（wasm32；`y901`
  顶层在 wasm 下同样 re-export）；
- 实例 id 非空且只允许 ASCII 字母、数字、`_`、`-`；同一页面内由这两个入口
  启动的 runtime id 与 canvas 均不可重复；
- 默认实例仍生成 `y901-ime` / `#y901-a11y`；`left` 实例生成
  `y901-ime-left` / `#y901-a11y-left`，ARIA 节点为
  `y901-a11y-left-*`，IDREF 只在本容器内解析；
- 每个实例独立持有事件队列、UI 树、rAF、IME、ARIA 镜像、Fullscreen 异步错误槽；
  浏览器剪贴板是 document 级共享资源；
- 按实例探针：`y901_text_input_probe_for` / `y901_event_probe_for` /
  `y901_renderer_probe_for` /
  `y901_fullscreen_probe_for` / `y901_set_fullscreen_for` /
  `y901_font_loaded_for` / `y901_font_fallback_loaded`（默认实例） /
  `y901_font_fallback_loaded_for`（按实例）；开发者 action 诊断入口为
  `y901_tree_action_for(instance_id, node_id, action_name, args_json)`；
- `y901_tree_probe*` / `y901_tree_action_for` / `y901_debug_*` 属于
  `devtools` feature，只存在于测试/调试构建。发布构建默认不导出这些入口，
  `scripts/web-build.ps1 -Profile release` 会硬断言它们不存在。
- 生命周期：`y901_dispose_instance(id)` 只拆一个实例并保留 canvas；
  `y901_dispose()` 拆当前页面全部实例。拆到最后一个实例时才重置剪贴板缓存。

`www/multi.html` 与 CDP `multi` 模式已在真实 Chrome 验证双实例独立输入、焦点分别落在
`y901-ime-left/right`、事件探针互不串计数、两份 ARIA 镜像的 ID/IDREF 命名空间正确、
重复 id/canvas 被拒绝、销毁左实例后右实例继续输入，以及左 canvas 以新 runtime id
重挂载。

**像素通路（Canvas2D 与 WebGL2 纹理回退）**：

1. `SoftBackend` 的缓冲是 **BGRA、自上而下**，与 `ImageData` 的行序一致，
   **不翻行**（只换通道 BGRA→RGBA）。
2. **两级缓存**（2026-11-30）：
   - 一级（Rust 侧 `Present::last_bgra`）：上一帧的 BGRA，用来和当前帧逐行比较；
   - 二级（浏览器侧 `Present::front: ImageData`）：canvas 当前显示的内容，作前缓冲。
   每帧：先在 BGRA 上 `damage_rects` 算出**真实脏窗口** → 只把脏窗口转换进
   复用 RGBA 缓冲 → 写进前缓冲并 `putImageData(img, 0, 0, x, y, w, h)`。
   下面的比较与跳帧规则属于 CPU 像素上屏；WebGL2 实例化主路径不经过这份 RGBA 缓冲。
   需要纹理上屏回退时，WebGL2 直接上传原始 BGRA，由片元着色器交换 R/B。
   像素完全没变（静态界面）返回 `UploadPlan::Skip`：**一个跨界调用都不发**。
   静态帧同时**零通道转换**；局部更新只转换脏矩形，只有首帧 / 尺寸变化 /
   大范围变化才整帧转换。
   脏面积 > 60% 或块数 > 16 退回整帧（分块开销不划算）。
   为何用像素比较而不是信 `UiTree` 的脏区：脏区是"组件声明自己变了"的意图，
   漏标一次就把旧像素永久留在屏幕上（合成器鬼影）；比较 800×600 约 0.2ms，
   比每帧 1.2MB 跨界拷贝低一个数量级。

> **绑定坑：脏区重载是 7 个实参。** `CanvasRenderingContext2D.putImageData` 的签名是
> `(imageData, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH)`。曾漏掉 `dx/dy` 只传 6 个参数：
> native 编译完全正常，浏览器却在**第一次局部刷新**时报
> `TypeError: Overload resolution failed`，随后 wasm panic 并永久占住状态借用。
> `bindings_golden.rs` 现在逐项锁定这 7 个参数。

**性能要点**：像素拷贝使用 `TypedArray.prototype.set`（**一次跨界调用**）。
旧实现逐字节写 `data[i] = v`，800×600×4 = **192 万次跨界调用**。
2D 回退的 BGRA→RGBA 交换使用 `chunks_exact(4)` 分块逐字节读写，让编译器
看到无越界歧义的固定 4 字节块。1920×1080×200 帧微基准中，宿主机
`rustc -O` 为 `0.703 → 0.690 ms/帧`，Node/V8 wasm32 为
`1.492 → 1.399 ms/帧`。32 位位运算版本在两边分别测得 `1.054` / `1.452 ms/帧`，
更慢，因此没有保留。完整输出见
[`web-bgra-swap-microbench-2026-12-02.log`](evidence/web-bgra-swap-microbench-2026-12-02.log)。

**重绘策略（2026-12-02 起）**：软光栅缓冲**跨帧保留**，按 `UiTree` 脏区局部化。

- `full` 脏区（首帧 / 尺寸变化 / 主题 / 字体 / 碎片超过上限）→ 整屏
  `SoftBackend::clear()` + 整树重绘，与旧路径逐像素一致。
- 局部脏区 → `SoftBackend::clear_rects(dirty.rects())` 只把脏矩形洗成清屏色，
  再由 `UiTree::render` 在同一组脏区裁剪内按完整绘制顺序重画相交节点。
  不再调用 `invalidate_all()`，不再整屏清屏。
- **为什么必须先清脏区**：局部重绘从上一帧像素出发；半透明遮罩 / 淡入膜若直接
  叠在旧像素上会二次混合，颜色比整帧渲染更深。内容移走露出的空白背景也需要
  清屏色覆盖，否则会留下旧块残影。
- `clear_rects` 同时重置裁剪 / 变换 / 透明度栈，保持“每帧起点干净”的防御语义。

CPU 上屏层仍逐像素比较真实画面，只上传真正变化的窗口；光栅化局部化与上屏局部化
是两层独立优化，互不替代。实例化场景在 `UiTree` 无脏区时直接跳过整帧，不做 GPU 提交。

**WebGL2 实例化场景**（feature `webgl`，默认 off）：

主路径使用 `y901_render::GpuScene` / `GpuCanvas`，与 Win32 D3D11、X11 EGL/GLES3 共用
同一份实例布局和 GLSL 语义。`UiTree::render` 把绘制调用录成 96 字节实例（6 个 `vec4`），
按字形图集与图片纹理切批，然后由 `WebGlRenderer::render_scene`：

- 增量上传 CPU 字形图集的脏矩形；图集重建或尺寸变化时整张 `texImage2D`；
- 上传新建 / 失效的图片纹理，并释放不再引用的纹理；
- 上传实例流，清屏后按提交顺序绘制 atlas / image 批次；关闭 depth，混合使用
  `ONE, ONE_MINUS_SRC_ALPHA`，由片元着色器完成 SDF 圆角/描边、渐变、图集覆盖率与图片采样；
- 返回 `SceneSubmitStats`。`instances` 是录制实例数，`instancesDrawn` / `batches`
  只统计真正绑定成功的提交；缺失图片纹理的批次会被跳过，不会伪造成功。

字形解析与覆盖度生成仍在 CPU；GPU 接管的是几何、渐变、纹理采样、混合与上屏。
`y901_renderer_probe()` 额外暴露 `webglSceneReady` / `webglSceneError` /
`webglSceneDisabled` / `gpuFrames` / `gpuInstances` / `gpuDrawnInstances` /
`gpuBatches` / `gpuAtlasBytes`。GPU 场景成功时 `lastUpload=full` 表示**整帧场景提交**，
不是旧路径的整张纹理扫描。

**回退是分层的**：

- 没有 WebGL2 上下文 → `Present::new` 构造 Canvas2D，`webglError` 记录原因；
- 上下文存在但场景 shader / program / VAO / buffer 创建失败 → 保留同一上下文的
  纹理上屏资源，`webglSceneDisabled=true`，CPU 全帧渲染后由 BGRA shader 交换通道上屏；
- 图片纹理或图集上传瞬态失败 → 本帧回退 CPU + 纹理上屏，但**不永久禁用**场景；
  下一帧置位全量图片重传并重新尝试实例化场景。图片上传先校验尺寸与字节长度，
  失败句柄不进入缓存；`release_images` 在图集上传前执行，失败帧也不会丢释放事件；
- 运行期上下文丢失 → 本帧立即回退 CPU + 纹理上屏；同一 canvas **不能**改绑 2D，所以
  `webglcontextrestored` 后仍在原 WebGL2 上下文上重建 shader / program / VAO / buffer /
  texture，清空上一帧缓存、重传全部图片纹理，并置 `pending_redraw`。恢复后的下一帧
  重新进入实例化场景；若场景资源本身已编译失败，则按上一项永久保留纹理上屏。

真实 Chrome + SwiftShader 验收只接受 `renderer=webgl2` 且场景已就绪；空闲帧必须
`gpuFrames` / `uploadedFrames` 均不增长；输入后重新进入 GPU 场景，实例、实际绘制实例、
批次与图集上传字节都必须非零。`WEBGL_lose_context` 丢失/恢复要求资源重建、恢复帧为
`full`，且恢复后回到场景。WebGL2 与 Canvas2D 的截图不再要求逐像素相等：GPU SDF /
gamma 抗锯齿与 CPU 光栅存在合理边缘差异，验收使用单通道容差 2、显著差异像素
不超过 3% 的有界比较，并人工确认画面完整。专项页面 `www/webgl-batches.html`
用红/蓝图片、字形图集与多个实心块强制产生至少 5 个批次；真实 Chrome 实测
`batches=5`、`drawn=74`，输入后文本 `admin -> adminZ`，WebGL2 与 2D 基线
显著差异 **1.3646%**。证据
[web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log)。

### 3.3 DPI

**2026-11-30 起读真实 `window.devicePixelRatio`**（此前恒 1.0，HiDPI 屏上文字发虚）：

| 量 | 单位 | 说明 |
|---|---|---|
| `clientWidth/Height` | CSS 像素 | 只用于算设备像素尺寸 |
| `canvas.width/height` | 设备像素 = CSS × dpr | 像素缓冲与 `tree.layout()` 的尺寸 |
| `soft.set_dpi_scale(dpr)` | — | 字号 × dpr ⇒ 物理像素栅格化（与 win32 / X11 同语义） |
| 指针 / 滚轮 | CSS 像素 × dpr | 与布局同一坐标系（`keys::pointer_pos`） |

异常值（0 / 负数 / NaN / ∞）统一退化为 1.0，尺寸至少 1×1
（`present::physical_size`，带单测）。DPI 或尺寸变化会 `clear_layout_cache()` + 重排 + 全窗标脏。

页模式滚轮（`deltaMode=2`）先按 **CSS 页高 = 设备像素高 / dpr** 换算，再统一乘一次
dpr；旧实现同时使用设备像素页高与后续 dpr 乘法，Retina 屏上一页会滚成两页。
同一帧内同坐标、同修饰键的连续 `wheel` 会在 DOM 队列累加 delta；真实 Chrome
实测 `32 → 1`，合并总量与逐事件乘 dpr 的期望值一致。

**元素自身尺寸变化用 `ResizeObserver`**（2026-11-30）：只监听 `window.resize` 无法覆盖
侧栏展开、分栏拖动、折叠面板等场景 —— window 没变，但 canvas 的
`clientWidth/clientHeight` 变了。observer 回调只把 `pending_resize` 置位；帧首
`apply_pending()` 再读 CSS 尺寸、乘 dpr、重建像素缓冲并重排，避免在 DOM 回调里借用
`WasmState`。observer 与回调 `Closure` 放在同一个 `ResizeObserverHandle` 里，
`dispose()` 时先 `disconnect()` 再释放闭包，防止拆 runtime 后触发
`closure invoked after dropped`。

### 3.4 节拍

`requestAnimationFrame` 回调里推进一帧，**`dt` 来自 rAF 回调的时间戳差值**（钳到 1..100 ms），
帧循环本身不取当前时间。桌面端用 `Instant` 差值，两条路径都通过 `frame_step(..., dt)` 显式传入。

**Tick 心跳（2026-12-02）**：rAF 每帧把 `dt` 累加到 `tick_elapsed_ms`，到期广播
`UiEvent::Tick`，Spinner / Skeleton / Tooltip / TextInput 光标等 `wants_tick()` 组件由此推进。
节拍与桌面共用 `y901_runtime::runtime::tick_period_ms`：有事件 / 动画工作、刚上屏或有
Tick 订阅者时 16ms（约 60fps），完全空闲时用 `Y901_IDLE_WAIT_MS`（默认 100ms）。
订阅者数量在 Tick 广播后才更新，因此新出现的动画最多等一个空闲周期；首帧有上屏工作，
会立刻种下订阅状态。调试快照同时暴露 `debug.ticks` / `debug.tickPeriodMs` /
`debug.tickElapsedMs` 与 `tree.tickSubscribers`，便于确认心跳没有停。

组件内部确实需要时间戳的地方（文本撤销合并、光标闪烁、双击判定、订阅节流等）统一使用
`web_time::Instant`：wasm 下走 `performance.now()`，native 下直接转发 `std`。
**不要在 wasm 可达代码里直接用 `std::time::Instant::now()`**：该目标会 panic
（`time not implemented on this platform`）。这个缺陷此前被编译检查和宿主单测同时漏过，
最终由真实键盘输入 e2e 抓到；`y901-ui/src/text.rs` 已改用 `web_time`。

### 3.5 字体

**不使用 `FontFace`**。流程是：

1. 页面 `fetch('./fonts/default.ttf?v=…')` 拿字节；
2. `y901_font_loaded(bytes)` → `MyFontEngine::new(bytes, 16.0, cell)`；
3. 用**引擎自己的度量**（`cell_width()` / `cell_height()`）算格子 → `soft.set_font(...)`；
4. **`tree.clear_layout_cache()`** → `tree.layout(...)` → `tree.invalidate_all()`。

第 4 步不能省：`UiTree::layout` 只在视口变化时失效布局缓存，换字体不改变视口，不手动清缓存就会
"布局按旧度量、绘制按新度量"（表现为表头错位、标签与输入框重叠）。

就绪前先出一帧**零字形占位**（`WasmFontEngine`），不阻塞首帧。解析失败会打印
`[y901] 字体解析失败（N 字节）：<reason>`，而不是静默失败。
构造 `WasmState` 时还会打印一次 `[y901][warning]` 日志，明确提示“字体尚未加载、当前字形
不可见”，并给出 `y901_font_loaded(_for)` / 回退字体入口；页面不应把首帧空白误判为
渲染管线故障。

回退字体通过 `y901_font_fallback_loaded(bytes)`（默认实例）或
`y901_font_fallback_loaded_for(instance_id, bytes)` 按实例安装。回退可以早于或晚于
主字体到达：安装前先用 `y901_render::font_engine::is_supported_font_data` 做
TTF/OTF/TTC face 0 解析校验。**坏回退不会进入缓存**：它在这里被拒绝并打印
`回退字体解析失败`，因此即使坏字体先于主字体到达，也不会污染后续主字体加载或
回退重建链。重复回退（与主字体或已有回退字节相同）会被识别并忽略，避免同一个
face 被重复 push。

尚无主字体时，合法回退先缓存并打印日志；主字体重载时用新字节重建
`MyFontEngine`，再按加载顺序重新 push 全部已缓存回退。主字体与回退共用同一套
`set_font` / 清布局缓存 / 重排 / 全量失效流程，避免布局与绘制度量分叉。

Text 2.0 的 shaping 验收包用
`pwsh scripts/web-build.ps1 -Profile release -Shaping -DevTools` 生成到
`www/pkg-shaping`；`www/shaped.html` 依赖语义树调试导出，所以验收包必须同时开
`devtools`。默认 `www/pkg` 不携带 `shaping` feature。构建脚本会尊重
`CARGO_TARGET_DIR`，多代理或 CI 可用独立 target 目录隔离构建缓存。

发布级体积门禁有两套**不可混用**的口径：

- **release cdylib**：`target/wasm32-unknown-unknown/release/y901_backend_web.wasm`，
  由 `scripts/gate.ps1` 按 `docs/evidence/wasm-size-budget.txt` 的 `budget` /
  `baseline` 检查；
- **用户下载的 wasm-bindgen bundle**：`www/pkg*` 下的 `y901_shell_bg.wasm`，由
  `scripts/check-wasm-budgets.ps1` 按 `bundle_budget_default` / `bundle_budget_a11y` /
  `bundle_budget_shaping` / `bundle_budget_webgl` 分别检查。参考应用的
  `examples/workbench/web/pkg-release/y901_workbench_bg.wasm` 使用同一脚本的
  `bundle_budget_workbench`，不能与主应用四个 bundle 共用预算。只有
  `scripts/web-build.ps1 -Profile release` 会在构建结束自动调用该检查并硬失败；
  默认 `dev` 仅供本地调试，会报告实际大小并打印 `SKIP_RELEASE_BUDGET` 警告，
  不套用 release 预算，因此不能作为发布证据。CI 的 `wasm-shaping-bundle` job
  使用 release 路径，并另外独立复查 `default,a11y,shaping,webgl`，避免只在构建脚本内部
  打印而无声通过。`web-smoke.ps1` 在构建 `www/pkg-webgl` 后也会强制检查
  `webgl` 预算；release bindgen 统一加 `--remove-name-section` /
  `--remove-producers-section`（dev 保留 name 段）。2026-12-12 起，
  `web-build.ps1` / `web-smoke.ps1` 在调用方未显式设置
  `CARGO_PROFILE_RELEASE_OPT_LEVEL` 时使用 `opt-level=z`，显式设置仍然优先。
  2026-12-12 同轮 release 实测：default **1,010,395 B**（预算 1,310,720）、
  a11y **1,175,332 B**（预算 1,572,864）、shaping **1,550,394 B**
  （预算 2,097,152）、webgl **1,065,999 B**（预算 1,245,184）。
  四个包均通过独立预算检查；WebGL 相比 `opt-level=3` 的 1,309,731 B
  回收 244,541 B，回到 `webgl` 预算内。
  `scripts/workbench-web-build.ps1` 使用 Workbench 自己的 `Cargo.lock`、
  release + `a11y`、相同的 `opt-level=z` 默认和 name/producers strip，再调用
  `check-wasm-budgets.ps1 -RequiredBundle workbench`。2026-12-09 初次实测
  1,413,367 B；2026-12-13 收紧 devtools probe/export 隔离并统一
  `opt-level=z` 后为 **1,405,540 / 1,835,008 B**。`gate.ps1 -ReleaseEvidence` 会执行该检查；
  默认框架 CI 的 `wasm-shaping-bundle` 只构建并复核四个主 bundle，不包含
  Workbench。`check-wasm-budgets.ps1 -SelfTest`
  覆盖解析、已知 artifact 与零/负/超限/精确边界，gate 每次都跑这一步。

`www/fonts/` 按仓库规则不入库。跑 `pwsh scripts/web-shaping-smoke.ps1` 前，需要把
主字体放到 `www/fonts/default.ttf`，并从
[notofonts/noto-fonts](https://github.com/notofonts/noto-fonts) 下载
`NotoSansArabic-Regular.ttf`、`NotoSansHebrew-Regular.ttf`、
`NotoSansDevanagari-Regular.ttf` 到同一目录（OFL-1.1；`www/fonts/OFL.txt` 记录了
固定 commit 与 SHA256）。脚本会同时验证主字体、三套回退字体、runtime 真实帧数、
上屏次数以及字体换装后 canvas 像素确实变化，缺素材时直接失败，不把“没跑”当通过。

坏回退回归使用 `www/shaped.html?font_error_regression=1`：页面在主字体前把
`[0,1,2,3]` 作为回退送入 `y901_font_fallback_loaded_for`，要求前置校验返回
`回退字体解析失败`，随后仍加载合法主字体和三套回退并出真实 shaped 帧。探针暴露
`invalidFallbackRejected` / `invalidFallbackError` / `primaryLoaded` /
`fallbackLoaded`。运行
`pwsh scripts/web-shaping-smoke.ps1 -FontErrorRegression`；普通模式继续要求
`consoleErrors=0`，回归模式只允许恰好一条包含“回退字体解析失败”的预期
console.error，其他 console.error 仍判失败。

字体加载成本与到达顺序用可选 `www/shaped.html?font_load_stats=1` 观测，默认关闭
时不读取额外计时或内存。开启后每个字体请求记录：文件字节数、基于
`performance.now()` 的 fetch / install 起止时间、`before_primary` /
`after_primary` / `primary` 相对顺序，以及请求前后和落帧后的
`renderCalls` / `uploadedFrames` 快照。`performance.memory` 只在浏览器实际提供
三个 heap 字段时记录为 `supported=true`；不可用时写 `supported=false` 与原因，
不会伪造成 0 或据此判 PASS。

`pwsh scripts/web-shaping-smoke.ps1 -FallbackFirstRegression` 使用现有
19.7 MB 主字体与三套回退素材（不新增仓库资产），要求至少一个回退在主字体
请求前完成安装、其余回退在主字体后到达，主字体最终生效、回退仍为 3/3、
canvas 有墨迹且 `consoleErrors=0`。测试只断言可重复的顺序与计数，不对耗时或
堆内存增长设置固定阈值；观测值随机器、缓存与 Chrome 版本变化。

**彩色字体边界（2026-12-06）**：字形图集仍保存单通道 coverage，软后端最终用
单一前景色做 alpha 混合。轮廓字形继续走 `ttf_parser::Face::outline_glyph`；
对没有轮廓的 CBDT/CBLC、sbix、EBLC/EBDT 内嵌位图，渲染层现在用纯 Rust `png`
解码 PNG/BGRA/灰度/单色位图并降采样为 alpha 剪影，避免整串 emoji 变成空白或 tofu。
但这仍然**不是彩色渲染**：彩色位图只取 alpha 通道，COLR/CPAL 分层字形和 SVG
字形仍没有回退。cmap coverage、hmtx advance 与非零行宽只证明“字体/字形被选中
并参与排版”，**不能证明已像素上屏**。

可选 `www/shaped.html?color_emoji=1` 做可证伪的双参考实验：

1. 浏览器 `FontFace` + Canvas 2D 用同一份 CBDT/CBLC 字体绘制 emoji，必须读到
   非灰度多色像素；
2. Y901 runtime 安装同一字体后，在 `title` 尾部绘制白色 ASCII 标记 `W`；
   标记相对基线 `W` 的 x 位移记录 glyph advance 对照；
3. 比较前后 canvas，只有真实出现多色像素才算支持。`role`/ARIA/布局状态不参与
   该判定，仅有 ink、`missing_glyph=0` 或 coverage 也不判 PASS。

运行方式：

```powershell
pwsh scripts/web-shaping-smoke.ps1 -ColorEmojiPixelRegression `
  -ColorEmojiFont F:\path\to\NotoColorEmoji.ttf
```

脚本把字体复制到 `target/` 下的临时静态目录，不写入 `www/` 或仓库。未指定路径时
读取 `$env:Y901_COLOR_EMOJI_FONT`，再尝试本地隔离 target 中的 Debian
`NotoColorEmoji.ttf`（CBDT/CBLC，`10,980,856 B`）。2026-12-06 的 Linux/X11 定向
证据已证明该 CBDT 位图字体能产生非空 alpha 墨迹（[linux-emoji-bitmap-targeted-2026-12-06.log](evidence/cross-platform/linux-emoji-bitmap-targeted-2026-12-06.log)）。
彩色判定的门槛仍是“是否出现多色像素”，因此不能把 alpha 剪影记成彩色支持。
2026-12-05 的 Chrome 证据
（`docs/evidence/cross-platform/web-color-emoji-pixel-2026-12-05.log`）中，参考
FontFace 为 `loaded=true`、`coverage=true`，48px advance `239.56px`（22px
`109.80px`），产生 `7,433` 个彩色像素、7 类颜色；Y901 观察到约 `96px` 的 emoji
advance 位移且 `missing_glyph=0`，但新增彩色像素为 `0`，因此按设计报告
`COLOR_EMOJI=UNSUPPORTED`。普通 shaping smoke 同时保持 `consoleErrors=0`。

### 3.6 剪贴板（2026-11-30 接通）

**难点**：桌面剪贴板是同步 API，浏览器的是 Promise + 权限 + 用户手势；而框架的
`Clipboard` trait（`y901-shell/src/clipboard.rs`）是同步的。

| 方向 | 机制 | 时序 |
|---|---|---|
| 读（Ctrl+V） | `window` 上 `paste` → `event.clipboardData.getData("text/plain")` → thread-local 缓存 | 事件在 `keydown` **默认动作**里触发，早于框架把 `KeyDown` 派发给控件（要排队到下一帧）⇒ 控件读缓存时内容已就位 |
| 写（Ctrl+C） | 控件 `set_text` → 临时 `textarea` + `select()` + `document.execCommand("copy")`；失败回退 `navigator.clipboard.writeText`；结束后恢复原焦点 | **必须同步**：`copy` 事件早于控件执行，此刻控件还没有选区文本可交 |
| 剪切（Ctrl+X） | 键盘路径：`keydown` 阻止默认，`TextInput` / `TextArea` / `NumberInput` 的框架分支复制选区、删除并记录一次撤销，`set_text` 同步写缓存与系统剪贴板。非键盘路径：`window` 上 `cut` → 删除前读取隐藏代理选区 → `store_cut` 更新缓存 + `clipboardData.setData("text/plain")`，不阻止原生删除 | 键盘路径只执行一次删除/写剪贴板；右键菜单等原生 cut 仍由浏览器删除并触发 `input` 全量快照 |

实现：`y901-backend-web::web_clipboard`（缓存 + 同步写 + 7 条宿主机单测），
`y901-shell::clipboard` 的 wasm 分支（`WasmClipboard`）把它接成 `Clipboard` trait。

**Ctrl+X 单一路由（2026-12-11）**：复核发现“原生 cut + 框架 Ctrl+X”仍有两套
删除与剪贴板写入逻辑，普通路径最终文本一致，但缓冲与 DOM 选区有偏差时可能出现
第二条历史或重复回调。现在文本编辑焦点下 Ctrl/Cmd+X 与 Z/Y 一样
`prevent_default=true, forward=true`，由 `TextInput` / `TextArea` 唯一执行
“复制选区 + 删除 + 记录一次撤销”；`WasmClipboard::set_text` 同时更新同步缓存并
尽力写系统剪贴板。窗口级 `cut` 监听保留，仅服务右键菜单等非键盘原生路径：它在
删除前按 UTF-16 selection 读取选中文本，更新缓存后通过
`ClipboardEvent.clipboardData.setData("text/plain")` 写纯文本，不阻止原生删除。
严格 smoke 的 `cut='' / cutClipboard=admin / pasteAfterCut=admin` 已在真实
Chrome 通过。

**真实 Ctrl+C/V 回环（2026-12-01）**：演示页的 wasm 分支现在为用户名 / 密码 / 端口
三个 `TextInput` 注入同一个 `WidgetClipboard::system()`；此前它们仍是默认
`NullClipboard`，所以只验证了后端缓存，真实 Ctrl+C 并不会调用系统剪贴板桥。
`scripts/web-cdp-probe.mjs` 用带 Ctrl 修饰键的 CDP 键盘序列让 Y901 全选复制，
再粘到页面外部 `<input>`；反向从外部复制 `EXTERNAL-901` 回 Y901。无头 Chrome 实测
`copied=admin external=admin clipboardIn=EXTERNAL-901`。

**非安全上下文 / 权限拒绝降级（2026-12-02）**：

- 非安全上下文用 Chrome `--host-resolver-rules=MAP y901.test 127.0.0.1` 构造
  `http://y901.test:<port>`。实测 `isSecureContext=false`、`navigator.clipboard`
  不存在、`execCommand` 仍可用；强制同步写失败后框架缓存仍更新，且没有
  `unhandledrejection`；恢复后真实 Ctrl+C/V 双向回环通过。
- 权限拒绝用 CDP 将 `clipboard-read` / `clipboard-write` 设为 `denied`，并等待
  瞬时用户激活过期，避免 `navigator.clipboard.writeText` 因 Ctrl+C 激活被放行。
  强制同步写失败后，`writeText` 真实返回 `NotAllowedError`；框架在
  `web_clipboard::write_out` 给返回的 `Promise` 挂一次性 `catch`，因此不会留下
  未处理拒绝。恢复 `execCommand` 后双向回环仍通过。
- `Clipboard::writeText` 的绑定返回类型已从 `JsValue` 改为 `Promise`；只 catch
  同步抛错会漏掉异步 reject。`bindings_golden` 锁定返回类型与 `promise.catch`。
- 边界：CDP 权限拒绝不是 OS 权限弹窗，也不能替代真实 Safari/macOS 或企业策略。

**跨浏览器矩阵（2026-12-01）**：新增可选的 Playwright 冒烟
`scripts/web-cross-browser.ps1` / `scripts/web-playwright-smoke.mjs`。Firefox 159.0
与 Playwright WebKit 27.2 都通过真实点击、`Z`、Unicode `测`、Backspace、
Tab / Shift+Tab、ARIA 镜像、密码 IME 桥、双实例隔离，以及 WebGL2
`WEBGL_lose_context` 丢失/恢复（`rebuilds=1`、恢复帧 `full`）。
Firefox 的 Ctrl+C/V 双向系统剪贴板回环通过；WebKit 只能通过反向粘贴
（外部 → Y901），框架写系统剪贴板这一方向明确 **SKIP**：在 rAF 回调内
`execCommand("copy")` 返回 `false`，`navigator.clipboard.writeText` 在不接受权限的
无头 MiniBrowser 中解析但不改系统剪贴板。Windows 上的 Playwright WebKit 是
MiniBrowser，**不是 Safari/macOS 验收**。
2026-12-06 B2 复跑时，Windows Playwright WebKit 27.2 的外写方向也完成了真实回环
（`clipboard=PASS/EXTERNAL-901`）；这更新的是该 MiniBrowser 环境下的可测行为，
不改变“Safari/macOS 未验”的结论。证据
[web-cross-browser-2026-12-06-ime-b2.log](evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log)。
2026-12-02 pointermove 与 wheel 合并后均复跑该矩阵，Firefox / WebKit 无回归；
滚轮合并后的证据为
[web-cross-browser-2026-12-02-wheel-fix.log](evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log)。
2026-12-03 起矩阵断言升级为当前 WebGL2 实例化场景：两端都要求
`webglSceneReady=true`、157 实例 / 1 批次、空闲 `gpuFrames` 与 `uploadedFrames`
零增长，并在 `WEBGL_lose_context` 丢失/恢复/重建后重新回到 GPU 场景；实测
Firefox `gpuFrames=5`、WebKit `gpuFrames=4`，真实输入后图集与绘制实例均为非零。
证据 [web-cross-browser-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-gpu-batches-final.log)。
全部 `www/*.html` 的 JS / WASM / 字体 URL 缓存戳同步升级为
`gpu-scene-20261203`，避免旧包命中浏览器缓存。

**可观测限制（如实记）**：
1. 用户没按过 Ctrl+V 之前，`get_text()` 返回 `Err`（浏览器不允许无手势读剪贴板）；
2. `execCommand` 已标记废弃（Chrome/Firefox/Safari 目前仍支持），失败时静默；
3. 非安全上下文（`file://` 或非 localhost 的 http）没有 `navigator.clipboard`，只剩 `execCommand`；
   2026-12-02 已在 `http://y901.test` 下自动验证该路径仍能双向回环。

**验收**：`www/smoke.html` 合成 `paste` 事件后调 `y901_clipboard_probe()` 回读缓存，
`scripts/web-smoke.ps1` 断言其等于 `PASTED-8731`；`interaction.html` 再用真实
Ctrl+C/V 做 Y901 ↔ 外部输入框的双向回环，并覆盖 Ctrl+X → Ctrl+V 的选区剪切
恢复（`cut='' / cutClipboard=admin / pasteAfterCut=admin`）。三条链路都已在
真实 Chrome 里跑通。

### 3.7 开发者调试（2026-12-02）

Web 端是给框架开发者用的，不只是验收截图。`www/debug.html` 把运行时内部状态
聚合到一个真实 canvas 旁边的诊断面板里：
完整构建、smoke 与常见故障见 [`runbooks/web.md`](runbooks/web.md)。

```powershell
# 调试页与树/action 探针需要 devtools；该产物不能作为发布包。
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -DevTools
python -m http.server 8080 --directory www
# 浏览器打开 http://127.0.0.1:8080/debug.html

# 发布构建：默认不包含 y901_tree_probe* / y901_debug_*，并执行体积预算。
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
```

`devtools` 是开发诊断面的唯一开关：原生 `DebugProbe` 与 Web 调试导出都由它控制。
普通业务页面不应依赖调试导出；需要自动化探针时请单独构建测试包。

页面固定挂载 runtime `dev` / canvas `dev-canvas`，默认开启按需阶段统计，并提供
刷新、复制 / 下载脱敏诊断包、关闭统计、销毁并重挂载按钮。语义树检查器按需加载
完整节点树（`y901_tree_probe_for(id)` → `UiTree::snapshot_json()`），并为每个
节点生成显式标签：`id:` / `role:` / `action:` / `state:` / `prop:` / `flag:`，
以及 `@focused` / `@disabled`。过滤框支持空格分隔 AND、`#id`、`role:button`、
`action:click`、`state:checked[=true]`、`prop:key[=value]`、`tag:...`；带空格的
值可用引号包裹，未识别的词仍走纯文本兜底。action / state / prop 标签可直接点击
过滤。原始树 JSON 始终保留；它不随 500ms 自动刷新重复序列化，避免大树把调试页
变成持续负载。点击节点行会在过滤框上方打开选择面板：列出该节点声明的 action、
JSON 参数框与最近一次派发结果；无参 action 直接点按钮，带参 action 先编辑 JSON。
浏览器 Console 也可直接调：

```js
const s = JSON.parse(y901_debug_snapshot_for('dev'));
const b = JSON.parse(y901_debug_bundle_for('dev')); // 脱敏诊断包
console.log(s.debug.lastFrame, s.debug.renderStats);
y901_debug_set_enabled_for('dev', false); // 恢复零采样开销
y901_debug_runtimes();                    // 当前页面全部 runtime/canvas 映射
y901_debug_clear_trace_for('dev');       // 只清最近事件/命令轨迹
y901Dev.tree();                          // 按需完整语义树，不属于统一快照 schema
y901Dev.queryTree('role:button state:checked'); // 字符串标签查询
y901Dev.queryTree({ role: 'button', tag: 'action:click' }); // 对象查询
y901Dev.filterTree('@focused');          // 直接驱动面板过滤
y901Dev.treeTags();                      // 当前已加载树的可查询标签
y901Dev.selectTree('save');              // 选中节点并显示其 action
y901Dev.dispatchTree('save', 'click');   // 只派发该节点显式声明的 action
y901Dev.lastAction();                    // 最近一次派发报告
y901Dev.trace();                         // 最近事件/命令轨迹（最多 64 条）
y901Dev.clearTrace();                    // 清空轨迹，保留累计计数
```

统一快照 `schemaVersion=1` 聚合：

| 字段 | 内容 |
|---|---|
| `instance` | runtime / canvas / DOM 实例 id、IME id、树与 host 是否安装、ARIA 是否启用 |
| `tree` | 节点数、焦点、Tab 顺序长度、viewport、当前脏区标志、`tickSubscribers` 订阅者数与快捷键诊断数据：`shortcuts`、`shortcutConflicts` |
| `tree.actionTrace` | action/event trace 状态与 `entries`：`enabled`、`capacity`、`entryCount`、`dropped`；默认关闭且不分配缓冲。每条 entry 的 `shortcut` 始终存在，形状与语义见下文 |
| `renderer` | `webgl2` / `2d` / `none`、最近上屏计划、上传帧数、canvas 尺寸与 dpr；启用 `webgl` 时另有场景就绪/禁用/错误、`gpuFrames` / `gpuInstances` / `gpuDrawnInstances` / `gpuBatches` / `gpuAtlasBytes`，以及 WebGL 上下文丢失/恢复/重建计数 |
| `debug.lastFrame` | 帧序号、rAF `dt`、是否有工作 / 重排 / 上屏、关窗请求、本帧错误、本帧原始输入计数 |
| `debug.input` | 自启动以来 DOM 监听器成功排入 `RawEvent` 队列的累计计数 |
| `debug.ticks` / `tickPeriodMs` / `tickElapsedMs` | 已广播 Tick 次数、最近节拍与距下次心跳的累计毫秒；有订阅者时应为 16ms 并持续推进 |
| `debug.renderStats` | 最近一帧 `RenderStats`：阶段耗时、脏区 / 像素 / 实例 / 批次计数、三态不可用原因 |
| `debug.profile` | 统计开启时的帧工作耗时分布，与原生 `Y901_PROFILE_JSON` 同 schema。`p50_us` / `p95_us` / `p99_us` 来自最近 4096 个样本，`window_frames` 是累计/报告窗口帧数，不是样本环大小。`long_frame_threshold_us` 固定为 `16700`，`long_frames` / `long_frame_ratio_ppm` 统计当前样本环中的长帧；空窗口时 `long_frames`、`long_frame_ratio_ppm`、分位数与 `max_us`、`max_frame` 均为 `null`。`max_frame` 含 `total_frame`、`present_stage` / `present_stage_us`、`slowest_stage` / `slowest_stage_us`；没有可分离阶段时 `slowest_stage=null` 并带 `slowest_stage.unavailable`，不伪造 0。Web 的 `present_stage` 是 `canvas_blit`；关闭统计时 `debug.profile` 为 `null`。超过 4096 帧后 `max_frame` 可能来自已淘汰旧帧，不能与当前环分位数视为同一窗口 |
| `renderer.atlasPressureSchemaVersion` / `atlasPressureLimits` | 128×128 图集压力回归的 schema 版本（当前 `3`）与参考阈值；与 `ATLAS_PRESSURE_JSON.limits` 同一来源，不是运行时自适应上限 |
| `hostEvents` | 演示 Host 实际收到的事件、命令、文件拖放，以及最近 64 条低频事件 / 命令轨迹（外部 Host 不会自动填这一组） |
| `fullscreen` | Fullscreen 支持、当前状态与异步拒绝原因 |
| `runtimes` | 当前页面所有 `runtimeId -> canvasId` |

`tree.shortcuts` 每项只暴露诊断索引 `index`、绑定标签 `binding`、`key`、
`modifiers`、`repeat`，以及命令身份 `command`：应用命令为
`{ kind: "app", name }`，节点命令为 `{ kind: "node", target, action }`。
`shortcutConflicts` 每项暴露冲突双方的索引 `first` / `second`、完整绑定
`binding`、两侧绑定 `firstBinding` / `secondBinding` 及 `key` / `modifiers`。
**命令参数（`Command::args`）不会进入 `shortcuts` 或诊断包**，因此这些字段不能
还原业务数据；索引只用于定位当前注册表，不是跨版本稳定的公开 API。`debug.html`
的 Shortcuts 卡片只渲染前 12 条绑定和前 8 对冲突，超出部分会明确提示，完整数组
仍保留在该快照的 `tree.shortcuts` / `tree.shortcutConflicts` 中。

`tree.actionTrace.entries[].shortcut` **始终存在**，为 `null` 或快捷键兜底诊断对象。
`index` 只用于与同一时刻的注册表对照；注册表增删或重排后，历史条目中的索引可能
失效或指向另一条绑定，不是跨版本、跨会话稳定的公开 API。详细语义、命令白名单与
隐私边界见下文“UI action/event trace”。

`y901Dev.tree()` **不在** `schemaVersion=1` 快照内：它每次调用都按需返回
`y901_tree_probe_for(id)` 的完整语义树，页面检查器与 Console 共用这份原始 JSON；
自动刷新只读统一快照，不会每 500ms 重新序列化大树。

**脱敏诊断包（`devtools`）**：`y901_debug_bundle()` / `y901_debug_bundle_for(id)`
与桌面 `DebugProbe::bundle_json` 使用同一 allowlist 和根字段：
`schemaVersion`、`generator`、`app`、`snapshot`、`privacy`、`frame`、`debug`、
`tree`、`renderStats`、`actionTrace`。Web 适配只把 `debug.lastFrame` /
`debug.renderStats` 映射到根级；`tree.actionTrace` 仍按安全字段提升到根级。
`privacy` 中 `textIncluded`、`clipboardIncluded`、`imeTextIncluded`、
`filePathsIncluded` 固定为 `false`，`inputTextRecorded` 由诊断构建如实标记为
`false`；未知字段、错误自由文本、action 参数和输入正文不会进入包。页面
“复制脱敏包 / 下载脱敏包”按钮调用该
入口；原始 `y901_debug_snapshot_for` 快照仍只用于页内检查，不应作为上报包。

`y901Dev.queryTree(query)` 接受字符串、对象或谓词；对象支持 id / role / label /
value / focused / disabled / action / state / prop / tag 字段，谓词可直接检查原始
节点。`y901Dev.filterTree(text)` 只接受字符串并同步驱动页面过滤；`treeView()` 返回
当前节点的 id / role / rect / label / value / action / 标签，供自动化断言直接消费。

**有界事件 / 命令轨迹**：调试页新增 `Recent trace` 卡片。每个演示 Host 实例
维护容量 64 的环形缓冲，记录 keydown / repeat / keyup、text / compose（只记字符数）、
wheel、mouse down / up、enter / leave、focus、resize、语义树 action，以及 Host 实际
收到的节点 / 应用命令；高频 `MouseMove` 与 `Tick` 不写入轨迹（累计计数仍可在
`hostEvents.mouseMove` / `debug.ticks` 查看），避免把有效事件冲掉。每条记录含单调
`seq`、`category`（`event` / `command`）、`name` 和截断到 180 字符的 `detail`；
`hostEvents.traceCapacity` 固定 64，`traceTotal` 是自实例创建以来的累计写入数。
`y901_debug_clear_trace_for(id)`（默认实例用 `y901_debug_clear_trace()`，页面上也有
清空按钮和 `y901Dev.clearTrace()`）只清空最近轨迹，不清累计事件计数、最近命令或
语义树；`y901Dev.trace()` 直接返回当前轨迹数组。真实 Chrome 第二十步 smoke 断言
`trace` 是数组、容量有效、真实滚轮进入 `event/wheel`、`save` action 进入
`command/save`；连续派发 `capacity + 12` 次合法 action 后轨迹仍稳定在 64 条，
最早条目被淘汰且 `seq` 连续单调；最后在清空后长度为 0。

**UI action/event trace（2026-12-06，2026-12-11 修订）**：统一快照的
`tree.actionTrace` 是另一条
独立的、容量 128 的环形轨迹，默认关闭（`enabled=false`、`capacity=0`），只有显式
调用 `y901_debug_set_action_trace_enabled(true)` / `..._for(instanceId, true)` 后才
分配缓冲并采集。关闭时不产生 entries，也不把快捷键诊断成本带入正常派发路径。
记录项只含递增 `seq`、事件类别、目标控件 id、命中的 action 名、结果 flags
与语义脱敏后的元数据，不保存 action 参数、text/compose 字符、命令 payload 或
`Semantics` value/description。宿主心跳 `UiEvent::Tick` 不写入该 trace：有动画
订阅者时 Tick 每 16ms 到达一次，128 条缓冲会在约 2 秒内把真实输入/action
冲掉；心跳请改看 `debug.ticks` / `tree.tickSubscribers`。

每条 entry 的 `shortcut` 字段始终存在，形状为 `null` 或：

```text
{
  index: number,
  binding: string,
  repeat: boolean,
  dispatched: boolean,
  suppressedReason: null | "repeatDisabled",
  command: null | { kind: "app", name } | { kind: "node", target, action }
}
```

`repeat` 表示该绑定是否允许长按重复，`dispatched` 表示本次是否派发命令；
`suppressedReason` 仅在抑制时非 `null`。

- `null`：该条目没有快捷键兜底结果，例如事件被焦点控件消费、没有快捷键，或未走到
  兜底。trace 关闭时不记录 entries；开启后只有经过快捷键兜底才可能得到非 `null`
  的 `shortcut`。
- `Key` 命中并派发命令：`dispatched=true`，`suppressedReason=null`。
- `KeyRepeat` 命中 `repeat=true` 的绑定：`dispatched=true`；`index` 为实际选中的
  绑定。
- `KeyRepeat` 键位匹配、但所有匹配绑定都不允许 repeat：`dispatched=false`，
  `suppressedReason="repeatDisabled"`；`index` 指向第一条键位匹配绑定。
- 快捷键派发顺序不变，仍按注册顺序第一匹配；trace 只记录结果，不改变命中或派发
  语义。

`index` 是事件发生时注册表顺序中的诊断索引，不是持久或稳定的业务标识。注册表
增删、重排或跨版本后，历史 entry 中的索引可能失效或指向另一条绑定，不能用于
跨会话关联，也不能把历史 entry 与之后获取的 `tree.shortcuts` 按索引直接关联。
`binding` 与 `command` 同样只用于诊断，不是业务稳定 API。

`shortcut.command` 只含身份字段，与 `tree.shortcuts.command` 使用同一白名单：
应用命令为 `{ kind: "app", name }`，节点命令为
`{ kind: "node", target, action }`。**`Command::args` 绝不进入该字段**，也不会进入
脱敏诊断包；桌面与 Web 共用该诊断包 allowlist，已同步 `shortcut` 字段。输入正文、
composition、剪贴板、文件路径及 `Semantics`
value/description 同样不在 action trace 的采集范围内。Web debug 的 UI trace 卡片
以 `textContent` 纯文本展示命中/抑制，例如
`shortcut Ctrl+S · dispatched · app:save` 与
`shortcut Ctrl+S · suppressed(repeatDisabled) · app:save`。该路径已由主严格
smoke 20b 覆盖：`scripts/web-cdp-probe.mjs` 的 `debug-trace` 在真实 Chrome 中发送
Ctrl+S 与 autoRepeat，`scripts/web-smoke.ps1` 将 20b 接入主严格 smoke；实测
`WEB SMOKE: PASS`、`FAIL_COUNT=0`、`SKIP_COUNT=0`（真实 Chrome + NVIDIA RTX 4060
WebGL2）。20b 证明的是事件层取消/派发与命令计数，不冒充真实 OS IME 或浏览器
保存页完成。

`y901_debug_clear_action_trace()` /
`..._for(instanceId)` 只重置该轨迹的序号与 dropped 计数，不关闭采样、不清语义树；
再次关闭采样会释放缓冲。旧 `hostEvents.trace` 已收窄为 metadata-only（detail 不再
包含参数/字符内容），两者都只用于诊断，不是业务稳定 API。真实 Chrome CDP 已断言
trace 开关/容量/清空、真实 `dispatchTree` 后 2 条 action 名出现、清空后不被 Tick
冲刷、注入 secret 与夹带字段不泄漏不派发，证据
[web-debug-action-trace-browser-2026-12-06-strict.log](evidence/cross-platform/web-debug-action-trace-browser-2026-12-06-strict.log)。

**可操作语义树**：`y901_tree_action_for(id, node, action, args_json)` 只接受目标
节点通过 `Semantics::action*` 显式声明的动作，并在进入控件前调用
`ActionSpec::validated_args(&args)`：无参动作只接受 `null` 或空对象；带参动作
必须恰好包含 `arg_name()` 一个键，且值的 JSON 类型匹配 `InputKind`。额外字段、
缺参、错类型与非法 JSON 都在派发前整次拒绝。合法动作
复用正常事件路径 `dispatch_to → drain_commands → Host::command`，因此按钮生成的
`save` 等 App 命令与真实点击完全一致；`UiTree::node_semantics(id)` 会同时搜索根树
与浮层，供诊断层校验声明。未知节点、未声明动作、缺参、错类型或非法 JSON 都返回
`ok=false` 报告，不派发、不产生命令、不抛异常；报告字段为
`result / handled / commands / commandCountBefore / commandCountAfter / lastCommand /
error`。Tabs 的 `select` 声明 `Number` 参数 `index` 并真正切换页签；ContextMenu
只有配置 `on_select` 时才暴露 `select`，且与菜单项共用同一回调。这是开发者诊断
入口，不是业务稳定 API。

真实 Chrome 的 Tabs / Overlays 探针进一步验证：缺少 `index` 或传入字符串
`index` 会在派发前被拒绝；合法 `index=1` 切换页签，并同步 IME 摘要与 Chrome AX
`activedescendant`；`ContextMenu.select(index=1)` 触发 `overlays.dialog.ok`。
证据 [web-param-action-2026-12-02.log](evidence/cross-platform/web-param-action-2026-12-02.log)
（19,555 B，`EXIT=0`，`ESC=0`，`U+FFFD=0`）。

**采样语义**：默认关闭时不读时钟、不保留阶段对象，只更新布尔帧观测与原始输入
计数；调用 `y901_debug_set_enabled_for(id, true)`（或页面按钮）后，Web 后端通过
`Collector::begin_frame_with(true)` 按帧强制采样，不依赖浏览器里不存在的
`Y901_RENDER_STATS` 环境变量。关闭时立即清空旧 `renderStats`，避免把上一轮样本
当成当前值，同时丢弃 `debug.profile` 的环形缓冲。阶段耗时单位是微秒；浏览器
计时器分辨率可能让极短的空闲帧显示为 `0`，这是真实测量分辨率，不是“没测到”
（“没测到”会输出 `null` 和原因）。

**边界**：`y901_debug_*` 是开发诊断 API，不承诺业务兼容性；`hostEvents` 只对
`y901_start*` 自带的演示 Host 有值。业务用 `create_runtime_on` 时应看
`debug.input`（DOM → 框架）与自己的 Host 日志，二者能区分“浏览器没收到事件”
和“框架收到了、业务没处理”。探针与调试页不替代真人读屏器验收。

## 4. 已知限制与债务

| 能力 | 状态 |
|---|---|
| `FileDrop` | ✅ 2026-11-30 接通 DOM `drop`：提供 `name / size / MIME` 元数据；**不提供绝对路径**，`paths` 为空。文本拖动不误报。 |
| 剪贴板 | ✅ 2026-12-06 B2 复跑：读走 `paste` 事件 → 缓存（同步可读）；写走 `execCommand("copy")` 同步路径，失败回退 `navigator.clipboard.writeText`。Chrome、Firefox 与 Windows Playwright WebKit 27.2 本次都用真实键盘完成了 Y901 ↔ 外部输入框双向回环（`clipboard=PASS/EXTERNAL-901`）。WebKit 仍是 MiniBrowser，不等于 Safari/macOS 验收；更早的 WebKit 外写 SKIP 只保留为历史环境记录。非安全上下文与 CDP 权限拒绝已由 Chrome smoke 第十九步覆盖，异步拒绝被 `Promise.catch` 接住且 `unhandledrejection=0`。**限制**：没人按 Ctrl+V 之前读不到系统里已有的内容；真实 Safari/macOS 与 OS 权限 UI 未验。详见 §3.6 |
| 多 canvas | ✅ 2026-12-01：同页多 runtime；每实例独立 IME / ARIA / 事件 / rAF / Fullscreen 错误槽，剪贴板共享。 `www/multi.html` + CDP `multi` 已过真实 Chrome；Firefox / WebKit 的 Playwright 矩阵也覆盖双实例隔离。独立 OS 弹窗仍不支持 |
| 开发者调试 | ✅ 2026-12-06：`www/debug.html` + `y901_debug_snapshot_for(id)` 聚合树、渲染器、原始输入、Host 事件、Fullscreen 与最近帧统计；`y901_debug_set_enabled_for(id, on)` 按需采样，关闭即清空旧样本。完整语义树可在页面内按需加载、生成显式标签，并按字符串 / 对象 / 谓词查询；保留原始 JSON。另有容量 64 的低频事件 / Host 命令环形轨迹（`hostEvents.trace` / `traceCapacity` / `traceTotal`），高频 `MouseMove` / `Tick` 不写入，`y901_debug_clear_trace_for(id)` 可按实例清空。UI action trace 默认关闭、容量 128，显式开关/清空；宿主心跳 `UiEvent::Tick` 不写入，避免动画订阅者把真实 action 冲掉。选中节点后可查看并派发其显式 action，走正常 `dispatch_to → drain_commands → Host` 链路；`y901Dev.dispatchTree` 与 `y901_tree_action_for` 会先按 `ActionSpec::validated_args` 做严格 schema 校验（无参只接受 null/空对象、带参恰好一个声明键），再对未知节点 / 未声明动作 / 缺参 / 错类型 / 夹带字段安全拒绝。Chrome smoke 覆盖 schema、runtime 列表、滚轮计数、轨迹容量 / 滚轮事件 / save 命令 / 清空、统计关闭 / 重开、`queryTree` 三种查询、`filterTree` / `role:` 过滤恢复、action 派发的命令增量与非法拒绝，以及 Tabs `select(index)` 与 ContextMenu / Overlay 带参 action。诊断 schema 不是业务稳定 API；外部 Host 不会自动产生 `hostEvents` |
| 全屏 | ✅ 2026-12-01：`set_fullscreen(true/false)` 走标准 Fullscreen API；进入必须由用户手势触发，无手势/不支持返回明确错误；异步 Promise 拒绝写入实例错误槽，可从 `y901_fullscreen_probe_for(id)` 读取。真实 Chrome smoke 验证无手势拒绝与进入/退出；Firefox 159 与 WebKit 27.2 MiniBrowser 也通过真实点击进入/退出，但这两种 Playwright 环境自动携带瞬时激活，无手势子项明确 SKIP。权限策略 / 非安全上下文 / 真实 Safari 待手验 |
| `Focus` 事件 | `EventCtx` 的焦点路径生效；`window` 的 `focus`/`blur` 已接线（`should_refocus` 两条件闸门） |
| 隐藏 ARIA 镜像 | ✅ 默认路径：真实 Chrome AXTree 暴露 `application` / `textbox` / `button`、名字与动态值，单/多行敏感值只报固定占位；非敏感 B1/B2 原生代理维护完整 AX value 与 UTF-16 选区；镜像不抢焦点。2026-12-02 起容器委托 `click` 可激活真实控件，Chrome 与 Firefox / WebKit 均验证命令 +1 且焦点不离开 IME 桥；2026-12-03 起 `treeitem` 支持一次默认激活中的展开/折叠；2026-12-13 起 `combobox` 折叠态只投 `click`，展开态追加已声明的 `collapse`，读屏器默认激活可真正收起 ComboBox / DatePicker，焦点代理同时播报 `已展开` / `已折叠`。2026-12-07 起可选 `web-editable-mirror` 让**一个非敏感单行 `TextInput` 或多行 `TextArea`**的镜像持有唯一焦点，真实 Chrome CDP 覆盖输入、composition、Enter 单换行、全选替换、合法 U+200B 保留、敏感回退、DOM 篡改恢复与 dispose；Firefox 159 / WebKit 27.2 通过单/双实例与多行 DOM 编辑阶段；真实 NVDA 镜像“正文变化 + 播报”机器双断言 PASS；默认 `a11y` 仍只读。跨引擎真实 IME composition、真人读屏器走查与完整角色替换仍未做 |
| 敏感 IME 桥 | ✅ 2026-12-01：密码控件聚焦时隐藏 input 切 `type=password` 并清空旧值，Chrome AXTree 不暴露组字串。**同源页面脚本仍可读 `.value`**；这是 DOM 语义，不是同源脚本防护 |
| `keyup` / 长按重复 | ✅ 2026-11-30：`RawEvent::KeyUp` + `KeyDown.repeat`；Web 读 `KeyboardEvent.repeat`，释放事件经焦点与组字闸门。`scripts/web-smoke.ps1` 的 `keys` 模式验证 `keydown → repeat → keyup`。 |
| Tick 心跳 | ✅ 2026-12-02：rAF 按 `dt` 累加，到期广播 `UiEvent::Tick`；节拍由 `y901_runtime::runtime::tick_period_ms` 与桌面共用（忙 / 有订阅者 16ms，空闲默认 100ms）。`www/ticks.html` + CDP `tick` 验证 250ms 内 Tick / 帧 / 上传持续增长，Spinner 与 Skeleton 的 canvas 像素摘要确实变化。 |
| Tab / Shift+Tab | ✅ 2026-11-30，2026-12-11 修订：`UiTree::tab_route` 返回 `Leave` / `Widget` / `Traverse`；未被 `wants_tab` 接管的普通 Tab 非边界遍历、边界放行浏览器，非模态浮层内只在浮层内遍历，单 `TextArea` 的 `Ctrl+Tab` 无不同目标时 `Leave`。Web 设 `tab_wrap=false` 且用 `pending_tab_steps` 处理同帧快速 Tab；`Key` / `KeyRepeat`、live/open modal 与 Vetoed 出口均有回归。严格 Chrome 20c 覆盖 `save` 快速双 Tab 直达 `btn-refresh`；树内序列 `user-in → pass-in → port-in → secret-note → port-in` 仍通过。 |
| 集合 / 标签键盘导航 | ✅ 2026-11-30：真实 Chrome 验证表格 `ArrowRight / ArrowDown / Home / End`、TreeView 展开/折叠与方向键、ListView 方向键与 `Home/End`、Tabs 左右循环与 `Home/End`；活动单元格/树项/列表项/页签、IME 焦点摘要与 Chrome AX `activedescendant` 同步。 |
| 复合控件键盘导航 | ✅ 2026-12-01，2026-12-13 修订：ComboBox 用 `Enter` 打开 `listbox`、`↑/↓` 移动 `option` 高亮、`Enter` 提交并回写值；展开态再执行一次 ARIA 默认激活会收起列表，焦点与当前值保持不变。MenuBar 用 `←/→` 移动菜单、`Enter` 打开 `menu`、`↑/↓` 移动 `menuitem`、`Enter` 提交。弹层打开后焦点进入其中，关闭后还给触发器；隐藏 ARIA 镜像、焦点代理描述与 Chrome AX `activedescendant` 每步同步。 |
| 字体格式 | 支持 TTF/OTF 的 outline 字形；**TTC 容器走 `ttf_parser` 的 face 0**（能读则正常使用），解析失败时会显式提示"导出单个 TTF/OTF"。**彩色字形限制**：CBDT/CBLC、sbix、EBLC/EBDT 位图可解码为单色 alpha 剪影，但不还原彩色；COLR/CPAL 与 SVG 彩色字形仍不支持。见 §3.5 的 `color_emoji` 像素回归 |
| 绑定 golden test | ✅ 已实现（`tests/bindings_golden.rs`，9 条断言锁住 128 个唯一 `js_name` 值、`getter=72` / `structural=10`、WebGL2 入口与九参数 `texSubImage2D`） |
| 拖拽移出画布 | ✅ 2026-11-30 修好（Pointer Capture + `pointercancel` 补 `MouseUp`） |
| 真实交互 e2e | ✅ 2026-12-01：Chrome 中真实点击 TextInput、键入 `Z`、Backspace，验证页面外部输入框焦点隔离，并走 CDP IME 组字 `ni → 你`；语义树与 TextInput 探针确认焦点、正文、预编辑串。CDP touchStart/Move/End 覆盖单触摸 tap/drag，并验证双指同时按下只产生一套主指针事件；真实 Ctrl+C/V 完成 Y901 ↔ 外部输入框双向回环。Firefox / WebKit 的 Playwright 矩阵另覆盖 `Z`、Unicode、Backspace、Tab/ARIA、多实例，以及当前 WebGL2 实例化场景、空闲零提交与上下文丢失/恢复。OS 输入法候选窗 / 缩放手势 / 移动端惯性仍需手验 |
| js_sys | 离线环境解析不到，因此 `Object` / `Reflect` 等均未使用，相关能力用手写绑定替代 |

**热重启 / 销毁**：单实例热重启先调用 `y901_dispose_instance(id)`（取消该实例的
rAF、断开 `ResizeObserver`、摘监听器、移除自己的隐藏 input/textarea 与 ARIA 容器）；
整页重载或测试清理调用 `y901_dispose()`。不销毁旧实例就向同一 canvas 再挂 runtime
会被注册表拒绝。

## 4.5 换字体（页面侧，不需重建）

页面用的字体是**运行时 `fetch` 的静态资源**，不编进 wasm，因此换字体不需要 `wasm-pack build`：

1. 把字体放到 `www/fonts/default.ttf`（文件名固定）；TTC 容器会取 **face 0**，
   若解析失败会打印 `（检测到 ttcf 文件头：这是 TTC 字体集容器）请导出单个 TTF/OTF 字重`；
2. 同步修改 `www/index.html` 里字体 URL 的版本参数：`fetch('./fonts/default.ttf?v=...')`
   —— **不改就会一直读浏览器缓存的旧字体**（这个坑已踩过）；
3. 刷新页面，Console 打印 `[y901] font swapped in`；失败会打印
   `[y901] 字体解析失败（N 字节）：<reason>`。

选字建议：`SimHei`（黑体）字形粗糙、字重单一，只适合验证渲染链路；看效果建议换
**微软雅黑 `msyh.ttc`**（TTC，需先导出单 face）、**思源黑体** 或 **Noto Sans CJK**。

**安全上限**：单个字形位图 **≤ 4096×4096 像素 / ≤ 16M 像素**（`raster::area_is_safe` 与
`font_engine::MAX_GLYPH_DIM`）。超限时拒绝光栅化并打印一行提示——包围盒来自字体文件里的坐标，
损坏或恶意字体可以写出巨大值，不拦会直接 OOM。

## 4.6 web 端宿主钩子的实现边界

`WindowBackend` 的默认实现让无需实现的钩子不会报错，web 端因此只覆盖真正需要的部分：
`wait_events` / `viewport` / `relayout` / `render` / `set_theme` / `set_fullscreen`。
以下钩子在桌面上有真实现；浏览器端部分是**受限实现**，部分**不生效**（已知差异，不是漏写）：

| 钩子 | 桌面行为 | web 现状 | 为何 |
|---|---|---|---|
| `set_fullscreen` | 切换真正全屏 | ✅ `canvas.requestFullscreen()` / `document.exitFullscreen()`；无手势返回明确错误，异步拒绝写入当前实例的探针 | 浏览器只允许在用户手势内进入全屏；同步 trait 不能等待 Promise，因此 `Ok(())` 仅表示请求已发出，最终状态用 `y901_fullscreen_probe_for(id)` 读 |
| `after_frame` 中的 `host.ime_position` | 把 IME 候选窗钉到光标 | **不消费** | 候选窗由浏览器自己绘制，不可钉位（设计决策 D5） |
| `after_frame` 中的 `host.take_font_request` | 动态换字体 | **不消费** | web 的字体路径是 `y901_font_loaded(bytes)`，由页面 fetch 驱动 |
| `after_frame` 中的 `host.take_snapshot_request` / `after_present` | 帧快照回读（验收用） | **不消费** | 浏览器侧直接截屏即可，无需框架中转 |

注意：`host.idle` 与 `host.command` 在 web 端**是消费的**（`MinimalHost` 就在
`wasm_entry.rs` 里处理 `save` / `cancel`），上表只列未消费的部分。

动态换字体仍应把 `take_font_request` 的请求转成一次页面侧 `fetch` →
`y901_font_loaded`，而不是在 Rust 里直接读字体文件。Fullscreen 的无手势拦截依赖
`navigator.userActivation.isActive`；旧浏览器缺这个 API 时会继续尝试，让 Promise
的拒绝进入同一条可观察错误通道。真实 Chrome smoke 会先证明无手势调用被拒绝，
再通过按钮点击进入全屏并退出。Playwright 的 `page.evaluate` 会自动提供瞬时激活，
所以 Firefox / WebKit 矩阵只验证按钮点击后的进入/退出，并把无手势拒绝标成 SKIP。

**桌面-only 示例（`multi_window`）**：WASM 下只保留带注释的显式空入口以参与
`--all-targets` 编译，不声明浏览器多窗口支持。多 canvas/多 runtime 是另一项能力，
不能当作 OS 多窗口。

**参考应用（`examples/workbench`）**：它是独立 Cargo 工程，不进入根
workspace 的 wasm `--all-targets` 口径，因此门禁单独执行
`cargo check --manifest-path examples/workbench/Cargo.toml --target
wasm32-unknown-unknown`。Web 入口不调用 `run_session`，而是复用主工作区构建
函数后走单窗口 `.run(...)`；多窗口按钮在该路径隐藏。构建与静态服务步骤见
[`examples/workbench/README.md`](../examples/workbench/README.md)。

> **体积口径**：`scripts/workbench-web-smoke.ps1` 构建的是 wasm32 `debug`
> （回退路径使用 `wasm-pack --dev`），当前
> `examples/workbench/web/pkg/y901_workbench_bg.wasm` 约 4.6 MB；该目录被
> `.gitignore` 忽略，且脚本不调用 `check-wasm-budgets.ps1`。因此 4.6 MB 只能
> 作为调试产物记录，**不是发布体积超预算证据**。Workbench 的发布体积由
> `scripts/workbench-web-build.ps1` 单独构建 `web/pkg-release`（release +
> `a11y`、workbench lock 匹配的 wasm-bindgen、去掉 name/producers 段），并按
> `bundle_budget_workbench` 硬门禁；2026-12-09 初次实测 1,413,367 B，
> 本轮收紧 probe/export 隔离后为 **1,405,074 / 1,835,008 B**。
> `gate.ps1 -ReleaseEvidence` 和手动 release 流程已接入该检查；默认框架 CI
> 的 `wasm-shaping-bundle` 不包含 Workbench。
> 2026-12-10 又在同一 `web/pkg-release` 上补了真实 Chrome release smoke：
> `index.html?profile=release` 的五个核心 ARIA DOM 节点、canvas 像素、单窗口工具栏
> 不存在、Ctrl+K 打开/关闭/焦点归还全部通过；探针只读 DOM，不调用
> `y901_tree_probe*` / `y901_debug_*` / renderer probe，并反向断言这些 devtools
> 导出与页面调试桥不存在。`gate.ps1 -WebSmoke -ReleaseEvidence` 已接入
> `scripts/workbench-web-smoke.ps1 -Profile release -SkipBuild`，静态守卫锁定
> 该口径；默认框架 CI 不包含 Workbench，不能写成 CI 已覆盖。
> 本地 `gate.ps1 -WebSmoke -ReleaseEvidence` 会在 release 构建后复用同一产物执行
> smoke，日志写到 `target/workbench-web-release-smoke.log`；PrePublish readiness
> 要求 gate 明示该步 PASS。
> 原生 Safari 另由 `.github/workflows/safari.yml` 在 `macos-15-intel` 上通过
> Apple `safaridriver` 执行 `scripts/web-safari-smoke.mjs`，检查 release ARIA、
> canvas、Ctrl+K 与焦点归还；该入口没有 SKIP。2026-12-10 仅完成探针
> `--self-test`，尚未取得 macOS CI 证据，不能写成 Safari 已通过。
> 体积证据 [wasm-budget-workbench-2026-12-09.log](evidence/wasm-budget-workbench-2026-12-09.log)；
> 交互证据 [workbench-web-release-smoke-2026-12-10.log](evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。

## 5. 测试与验证策略

1. **`hash-gate`**：桌面软后端的帧哈希必须等于基线 `0xF7455CCE7781A864`（`Y901_TEST_DPI_SCALE=1.0`）。
   它是"桌面零回归"的硬判据。
2. **wasm32 all-targets check**：门禁执行
   `cargo check --workspace --target wasm32-unknown-unknown --all-targets`，必须 exit 0。
   该口径覆盖 lib、bin、examples、tests、benches，不能只查 Web crate 的 lib。
   `y901-backend-win32` 的 `windows-sys` 依赖已限定到 `cfg(windows)`，因此
   workspace 检查不会再被桌面后端拖红。
   桌面-only 的 `multi_window` example 在 wasm 下只保留带注释的显式空入口：
   它参与 `--all-targets` 编译，但**不声明**浏览器多窗口可运行；WASM 仍是单
   page/canvas 契约。wasm 可达代码与 examples 里的时间戳统一使用
   `web_time::Instant`，native 才使用 `std::time::Instant`；不要在 wasm 分支直接
   写 `std::time::Instant::now()`。
   终端内核现在位于既有 `y901-extras` crate，且不是 `y901` 的默认依赖：
   - 默认门面：`cargo check -p y901 --target wasm32-unknown-unknown`；
   - 显式扩展：`cargo check -p y901 --features terminal --target wasm32-unknown-unknown`；
   - 默认依赖树守卫：不得出现 `y901-extras` / `portable-pty`。
   `y901-extras` 把 `portable-pty` / `crossbeam-channel` 放在
   `cfg(not(target_arch = "wasm32"))` 下，因此 wasm32 上 `TerminalWidget` 的
   Grid / VT / 选区 / 渲染可用；`attach_shell` 返回明确错误、`pump` 恒 false、
   `write` 空操作，宿主用 `feed_vt_for_test` 注入 VT 字节。
3. **纯函数单测**：事件映射与坐标映射（`keys.rs`：`to_ui_y` / `pointer_pos`）、
   通道交换与脏窗口比较/上屏计划（`present.rs`：`bgra_to_rgba` / `damage_rects` /
   `plan_upload` / `physical_size` / `copy_rect_into`）、以及脏区裁剪重绘逻辑
   （`tree.rs`，用记录型 `RenderCtx`，不需要 GPU）。
4. **native 不受影响**：`cargo check --workspace --all-targets` 与 `cargo test --workspace` 必须绿。
5. **绑定 golden test**：已实现（`crates/y901-backend-web/tests/bindings_golden.rs`）。
   native 下把 `bindings.rs` / `webgl.rs` 当**源码快照**断言：128 个唯一 `js_name` 值（含大小写）、
   `Date.now` 命名空间形态、各属性计数（getter/setter/constructor/indexing_setter/structural）、
   `GLOBAL_WINDOW` 必须是 `thread_local_v2` 静态。改名/删除会直接红。
   另有 1 条专门锁定 `putImageData` 脏区重载的 7 个参数，防止再次出现"native 能编、
   浏览器首次局部刷新才炸"的绑定错误；WebGL2 另有 2 条锁定上下文/类型/入口名与
   `texSubImage2D` 九实参顺序。当前 binding golden 共 9 条。
6. **浏览器端到端冒烟（2026-11-30 首次跑通）**：`scripts/web-smoke.ps1`
   构建 wasm → 起本地静态服务 → Chrome `--headless=new` 截图 → `scripts/png-stats.py`
   统计非背景像素（< 1% 判 BLANK）。另有一条 **HiDPI 断言**：`www/smoke.html` 用固定
   CSS 400×300，`--force-device-scale-factor=2` 下背存储必须是 800×600。
   同一次运行还断言 **元素尺寸变化**（把 CSS 改成 320×200 → 背存储 640×400）与
   **剪贴板链路**（合成 `paste` → 探针回读 `PASTED-8731`）。
   动态尺寸这一步不能再走 `--dump-dom`：该模式不推进 rAF / `ResizeObserver`（最小页面
   实测 `rAF=0`）。脚本改为启动 Chrome 调试端口，由 `scripts/web-cdp-probe.mjs` 用
   Node 22+ 内置 WebSocket 连原始 CDP，按真实时间等页面完成后再读 `document.title`；
   不引 puppeteer / playwright / npm 包。
   这补上了此前"只有编译、没有浏览器"的空白；**真伪已做反证**（把页面换成没有 canvas 的
   空白页 → `VERDICT: BLANK` + EXIT 1）。
   2026-12-01 增加第十六步：`www/fullscreen.html` 先证明无用户手势的
   `set_fullscreen(true)` 被明确拒绝，再真实点击按钮进入全屏，读
   `y901_fullscreen_probe()` 确认 `document.fullscreenElement` 指向 canvas，最后退出并
   确认清空；无头环境 `fullscreenEnabled=false` 时明确 SKIP。
   第十七步单独构建 `--features webgl` 的 `www/pkg-webgl`，真实 Chrome +
   SwiftShader 只认 `renderer=webgl2` 且 `webglSceneReady=true`。探针必须看到首帧
   `lastUpload=full`、真实输入后 `gpuFrames` / 实例 / 实际绘制实例 / 批次 /
   图集上传字节均非零；等待无脏区帧时 `gpuFrames` 与 `uploadedFrames` 都不得增长。
   随后用 `WEBGL_lose_context` 触发真实丢失/恢复：要求 lost/restored 事件、
   `webglRebuilds>=1`、恢复帧 `full`，并且输入后重新进入 GPU 场景。截图用
   `png-stats.py` 只做有界比较：单通道容差 2、显著差异像素 ≤3%。这是为了容纳
   GPU SDF / gamma 抗锯齿与 CPU 光栅的合理边缘差异，同时仍能抓住上下翻转、UV
   错位、空白画面和通道交换错误。环境没有 WebGL2 时明确 SKIP；
   `WEBGL_lose_context` 扩展缺失时本步失败，不冒充通过。
   第十八步打开 `www/multi.html`，同时挂载 left/right 两个 runtime：分别点击、输入、
   发方向键并核对实例探针；确认两份 ARIA 容器各 41 个节点、HTML id 唯一、
   `aria-activedescendant` 只指向本容器，重复 runtime id/canvas 明确报错；
   再销毁 left、验证 right 继续输入且 left 的 IME/ARIA 已移除，最后把 left canvas
   以 `left2` 重挂载并再次输入。实测
   `left='admin'->'adminZ' right='admin'->'adminY' ... remount='admin'->'adminX'`。
   第十九步先以 `http://y901.test` 验证非安全上下文：`navigator.clipboard` 缺失时
   `execCommand` 双向回环仍通过；再以 CDP 拒绝 `clipboard-read/write`，等到用户激活
   过期后验证 `writeText` 的 `NotAllowedError` 被接住，`unhandledrejection=0`。
   证据：[web-clipboard-degrade-2026-12-02.log](evidence/cross-platform/web-clipboard-degrade-2026-12-02.log)。
   同一 smoke 的指针突发断言证据：
   [web-pointer-coalesce-2026-12-02.log](evidence/cross-platform/web-pointer-coalesce-2026-12-02.log)；
   同帧滚轮断言（32→1、delta≈76.8）证据：
   [web-wheel-coalesce-2026-12-02.log](evidence/cross-platform/web-wheel-coalesce-2026-12-02.log)。
   第二十步打开 `www/debug.html`，通过真实 `y901_debug_snapshot_for('dev')` 读取统一
   快照：断言 `schemaVersion=1`、runtime / canvas 映射、渲染器 `2d`、语义树节点数、
   `total_frame` 与渲染计数器存在、runtime 列表包含 `dev`；再向 canvas 发真实滚轮，
   确认 `debug.input.wheel` 增加。随后调用 `y901_debug_set_enabled_for('dev', false)`，
   要求 `renderStats=null`，再开启并等待新样本。页面内打开节点检查器，确认
   `y901_tree_probe_for('dev')` 的节点数与 `UiTree` 摘要一致；标签集合非空，
   `queryTree` 的字符串 / 对象 / 谓词三种查询都命中根节点，`filterTree('#root')`
   与 `role:` 面板过滤命中，用不存在的 `role:` 必须得到 0 行，清空后恢复原行数。
   随后选中 `save` 节点，确认面板列出 `click` action 与参数框；API 派发和页面
   action 按钮都必须让 Host `commandCount` 恰增 1、`lastCommand=save`；向不存在的
   节点或未声明的 action 派发时返回 `ok=false`，且命令计数不变。轨迹断言要求
   `hostEvents.trace` 为数组、`traceCapacity=64`、真实滚轮出现在
   `event/wheel`、`save` action 出现在 `command/save`；页面清空按钮与
   `y901_debug_clear_trace_for('dev')` 都必须让轨迹长度归零；连续 76 次合法
   action 后轨迹长度必须保持 64、`seq` 连续单调。CDP 模式名为 `debug`。
   证据 [web-smoke-2026-12-02-trace.log](evidence/cross-platform/web-smoke-2026-12-02-trace.log)。
   第二十一步打开 `www/ticks.html`，读取 `debug.ticks` / `tickPeriodMs` 与
   `tree.tickSubscribers`：250ms 内 Tick、帧、`uploadedFrames` 都至少增长 5，
   有订阅者时节拍必须为 16ms；再对整张 canvas 做 FNV 摘要，前后必须不同，
   证明 Spinner / Skeleton 不只是计数在动，像素也确实变了。CDP 模式名为 `tick`。
   证据 [web-smoke-2026-12-02-web-tick.log](evidence/cross-platform/web-smoke-2026-12-02-web-tick.log)。
7. **真实点击 / 键盘 / IME e2e（2026-11-30，多行于 2026-12-06 补齐）**：`www/interaction.html` 暴露只读
   `y901_tree_probe()`，`scripts/web-cdp-probe.mjs` 的 `interaction` 模式按语义树坐标
   点击 canvas、发送 `Z` 与 Backspace，再断言：
   `focused=true`、`admin → adminZ → admin`。这条链路不做像素猜测，直接读框架的真实
   焦点与文本缓冲区；它先后抓到 `putImageData` 七参数错误和 wasm `Instant::now()` panic。
   `focus` 模式在页面外部 `<input>` 与 canvas 之间真实点击切换，确认外部输入不会串进
   Y901，点回来后仍能继续接收字符。`textarea` 模式另在 `www/textarea.html` 上
   验证多行隐藏 textarea：组字 `ni`、提交 `你`、插入换行、`Ctrl+A` 全选替换，
   逐项核对 TextArea 探针、代理 value/selection 以及单行/多行代理的
    `aria-hidden` 切换。全选替换还会在同页创建一个普通 DOM `<textarea>` 做
    `Input.insertText` 对照；普通控件与 Y901 代理都必须折叠到文末，探针不再用
    `ArrowRight` 规范选区，避免掩盖真实回归。证据
   [web-smoke-2026-12-06-ime-b2.log](evidence/cross-platform/web-smoke-2026-12-06-ime-b2.log)。
   `ime` 模式再用 `Input.imeSetComposition("ni")` 确认预编辑串进入控件，
   提交 `你` 后确认正文为 `admin你` 且预编辑串清空；探针是
   `y901_text_input_probe(id)`，只读 `TextInput::text()/preedit()/is_focused()`。
   `keys` 模式发送 `ArrowDown` 的真实按下、`autoRepeat` 与释放，确认
   `keydown / repeat / keyup` 都穿过 `RawEvent → UiEvent → Host`。
   `drop` 模式用 CDP `Input.dispatchDragEvent` 拖入 3 个真实临时文件，确认
   `DataTransfer.files` 的名字/大小/MIME 进入 Host，且状态行由演示 Host 更新。
   `touch` 模式用 `Input.dispatchTouchEvent` 发 touchStart / touchMove / touchEnd，
   确认指针事件经 `RawEvent → UiEvent → Host`，并验证 `user-in` 聚焦；
    事件探针同时记录 mouseDown / mouseMove / mouseUp；同一 JS task 内突发 48 个
    `pointermove` 时，Host 的 `MouseMove` 计数必须恰好为 1（实测 48 → 1）。
    随后再发双指触摸，断言增量仍只有一套 MouseDown / Move / Up（第二根手指被忽略）。
    `interaction` 模式还用
   带 Ctrl 修饰键的键盘序列验证真实 Ctrl+C/V 双向回环；`clipboardnonsecure` /
   `clipboarddenied` 模式覆盖非安全上下文与 CDP 权限拒绝。仍覆盖不到缩放手势、
   移动端惯性、OS 输入法候选窗、真实 Safari 与 OS 权限弹窗。
8. **ARIA 镜像 / Chrome AXTree e2e（2026-11-30）**：`www/a11y.html` 用独立
   `--features a11y` 构建加载页面。CDP `a11y` 模式先检查隐藏 DOM 的 42 个节点，
   再调 `Accessibility.enable` / `Accessibility.getFullAXTree`，断言
   `application`、名字为「用户名」的 `textbox`、名字为「保存」的 `button` 都存在；
   点击输入框并键入 `Z` 后，DOM 标记与 AXTree 值同步为 `adminZ`。真实
   `document.activeElement` 必须是 `y901-ime`，镜像节点不调用 `element.focus()`。
   `textbox` 的值通过文本内容暴露（`aria-valuetext` 对普通 textbox 无效）；
   范围型角色才用 `aria-valuenow` / `aria-valuetext`。焦点代理对非文本控件也做校验：
   点击“保存”后 AX 焦点名字为「保存」、描述含「按钮」；表格的
   `aria-activedescendant` 在 Chrome AXTree 中是 `idref` 关系，目标角色为 `cell`。
   验收页同时加入单行 `TextInput::password(true)` 与多行
   `TextArea::password(true)`；两个已知明文都不出现在隐藏 DOM 文本/可访问属性、
   AX 镜像值或 AX 焦点值中，多行字段镜像值与焦点都只报“敏感内容已隐藏”。
   2026-12-02 追加可操作性：容器上的委托 `click` 从 `event.target` 向上
   `closest("[data-y901-id]")`，目标 id 只入队，帧首通过 `UiTree::dispatch_to`
   发送 `click`。对 `#y901-a11y-save` 程序化点击后命令恰好 +1、
   `lastCommand=save`，`document.activeElement` 前后仍是 `y901-ime`，
   镜像唯一焦点仍是 `save`；Firefox / WebKit 也断言 `ariaActivate=save/1`。
   2026-12-03 扩展 `treeitem` 默认激活：语义动作清单写成
   `data-y901-actions`，有 `aria-expanded` 且声明对应动作时一次 click 追加
   `expand` / `collapse`。真实 Chrome 在折叠后的 `files#i0` 上实测
   `expand click → collapse click`、可见树项 **2→4→2**，`activeElement`
   始终是 `y901-ime`。不搬 DOM 焦点，也没有模拟浏览器不存在的独立
   focus / scroll / set_text AT 事件；仍不是真人读屏器验收。
9. **Tab / Shift+Tab e2e（2026-11-30）**：CDP `tab` 模式从真实点击后的 `user-in`
   出发，发送三次 Tab 与一次 Shift+Tab，断言焦点序列
   `user-in → pass-in → port-in → secret-note → port-in`。每步都要求：
   `document.activeElement.id == "y901-ime"`；ARIA 镜像只有一个焦点；IME 代理名字为
   当前控件标签；AX 焦点名字一致。B1/B2 起普通非敏感单行/多行控件维护原生
   value；本页单行 `port-in` 的隐藏 IME 与 AX value 都是 `8080`，密码 `pass-in`
   与多行敏感 `secret-note` 的 AX value 仍为空。敏感控件
   描述与镜像值只含“敏感内容已隐藏”且明文泄漏计数为 0。这是 smoke 的第十步。
   2026-12-11 的 20c 另覆盖边界 `Leave`、同帧快速双 Tab 的
   `pending_tab_steps` 投影、`KeyRepeat`、Shift+Tab 回入与未注册 Alt/Ctrl
   导航组合；backend-web 单测另覆盖 Vetoed 时保持 DOM 焦点。真实 Chrome 中
   `save → history → btn-refresh` 的投影不再回绕 `user-in`。
10. **表格方向键 e2e（2026-11-30）**：CDP `table` 模式沿真实 Tab 序列
    `user-in → pass-in → port-in → secret-note → cancel → save → history` 到表格，
    再发送 `ArrowRight / ArrowDown / Home / End`。每步断言活动单元格 id 与文本、
    `data-y901-focus-proxy=history`、IME 代理“表格；当前单元格：…”、
    Chrome AX `activedescendant` 指向对应 `cell`，并确认浏览器焦点仍是 `y901-ime`。
11. **TreeView / ListView 键盘导航 e2e（2026-11-30）**：CDP `collections` 模式在
    `www/collections.html` 中沿真实 Tab 路径进入两个控件。TreeView 验证
    `↓/↑/→/←/Home/End`、展开折叠后的可见项数量、`treeitem` 活动项与
    `aria-selected`；ListView 验证 `↓/Home/End`、`listitem` 活动项、可访问项名与
    `posinset/setsize`。每步确认真实焦点仍在 `y901-ime`，IME 代理描述为
    “树；当前树节点：…”/“列表；当前列表项：…”，Chrome AX
    `activedescendant` 指向对应角色。
12. **Tabs 键盘导航 e2e（2026-11-30）**：CDP `tabs` 模式在 `www/tabs.html` 中
    沿真实 Tab 路径进入“工作区视图”标签栏，验证 `→` 循环、`←` 回绕与
    `Home/End`；每步断言隐藏镜像的 `tablist` / `tab` 角色、活动页签 id 与文本、
    IME 代理“标签栏；当前标签页：…”以及 Chrome AX `activedescendant`。
    该轮同时修复“选区已变但事件返回 `Handled`、Web 无脏区不推帧”的缺陷。
    该轮结束时 smoke 为十三步。
13. **ComboBox / MenuBar 键盘导航 e2e（2026-12-01）**：CDP `composites` 模式在
    `www/composites.html` 中验证：ComboBox `Enter` 打开 `listbox` 后焦点进入
    `priority-list`，两次 `↓` 从“低”到“高”，`Enter` 提交后浮层关闭、焦点回到
    `priority`、值变“高”、状态行收到 `composites.priority`；MenuBar `Tab` 进入后
    `→` 从“文件”到“编辑”，`Enter` 打开菜单并聚焦首个 `menuitem`，`↓` 到“重做”，
    `Enter` 提交后状态行为“菜单：编辑 / 重做”。每步断言隐藏 ARIA 镜像的角色、
    活动后代 id 与 Chrome AX `activedescendant` 目标存在且角色正确。
14. **ContextMenu / Dialog 键盘与模态 e2e（2026-12-01）**：CDP `overlays` 模式在
    `www/overlays.html` 中验证右键打开菜单、`↓` 移动、`Enter` 提交和 `Esc` 关闭；
    Dialog 打开后焦点进入对话框并限制 Tab，`aria-modal=true`、活动按钮
    `dlg#button1`（确定）由镜像与 Chrome AX 同步，`←`/`→` 在“取消/确定”间切换，
    `Enter` 提交并恢复背景焦点，`Esc` / 外部点击路径不会误关模态框或丢失焦点。
    该轮同时修复 Web `contextmenu` 监听器二次合成鼠标事件导致菜单刚开即关，
    以及关闭最后一个浮层后 `tree.focus()` 悬空的问题。
    `scripts/web-smoke.ps1` 现为全量真实 Chrome smoke；上述新增回归与原有
    渲染 / ARIA / 集合 / 复合控件 / 浮层断言在同一次运行中执行。
15. **Firefox / WebKit 跨浏览器矩阵（2026-12-01，2026-12-06 加入 TextArea B2，2026-12-07 加入可编辑镜像）**：
    `scripts/web-cross-browser.ps1`
    自动重建默认 / `a11y` / `web-editable-mirror` / `webgl` 四个包、起静态服务，再让
    `scripts/web-playwright-smoke.mjs` 顺序运行 Playwright Firefox 159.0 与
    WebKit 27.2。每端都断言 canvas 非空、真实点击、文本 / Unicode / Backspace、
    Ctrl+C/V、Tab/Shift+Tab、ARIA 镜像、密码 IME 桥、多行 TextArea 隐藏代理
    （追加、Enter 换行、Ctrl+A 替换、input/textarea 往返）、
    Fullscreen 真实点击进入/退出（无手势子项因 Playwright 自动激活而 SKIP）、
    双实例隔离，以及当前 WebGL2 实例化场景的就绪、空闲零提交、真实输入和
    上下文丢失/恢复。2026-12-07 新增实验性可编辑镜像单/双实例与多行
    `TextArea` 阶段：两端都断言 `contenteditable="plaintext-only"` textbox
    焦点、两个原生代理隐藏且 value 为空、ASCII/Backspace/Unicode `insertText`、
    单行 Enter 拒绝/多行 Enter 单换行、合法 U+200B 保留、Ctrl+A 替换、密码回退、
    dispose，以及双实例 owner/文本隔离和 right 销毁后 left 恢复；单实例结果为
    `abc → ab → ab你 → 全选替换`，双实例 owner 为 `y901-left-1` /
    `y901-right-2`，多行结果为 `第一行\n第二行` → 尾随换行继续输入 →
    `替换\n完成`。Playwright 无跨引擎真实 IME composition
    原语，该子项 SKIP，真实组字仍由 Chrome/CDP 覆盖。2026-12-06 B2 复跑
    Firefox / WebKit 均 PASS，TextArea 断言为 `textarea=7->5`、切换
    `y901-ime/y901-ime-multiline`，证据见
    `docs/evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log`；
    2026-12-07 可编辑镜像证据见
    [`web-cross-browser-2026-12-07-editable-textarea.log`](evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log)；
    更早基线见
    `docs/evidence/cross-platform/web-cross-browser-2026-12-01.log`。2026-12-02
    追加 ARIA 节点激活断言：两端均为 `ariaActivate=save/1`，最新证据见
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log`；
    2026-12-03 当前场景复验见
    `docs/evidence/cross-platform/web-cross-browser-2026-12-03-gpu-batches-final.log`。

## 6. 阶段回顾（已完成的实现）

| 阶段 | 内容 | 状态 |
|---|---|---|
| **S1** | 骨架 + `present` 管线 + rAF 帧步 + 首次 layout + 字体换装 + 方向/度量修正 | ✅ |
| **S2** | 事件接线：鼠标 / 滚轮 / 键盘按下、释放与长按重复 / IME / 文件拖放 / 命令 / 光标 / 窗口与元素尺寸 | ✅ |
| **性能** | 局部脏区清屏/重绘 + 两级缓存 + 脏窗口上屏 + 脏区增量转换（2D 用 4 字节分块交换）+ 可选 WebGL2 实例化场景（共享 96 字节实例、增量图集/图片纹理、按纹理切批）+ 上下文恢复 | ✅（静态帧零绘制/零转换/零 GPU 提交；WebGL2 实例/批次/图集字节由探针实测，真实 Chrome 完成场景首帧、空闲跳过、输入重入、丢失/恢复与有界像素对拍；实机 GPU 时延与整屏动画手感待复测） |

## 7. 风险与对策（仍在生效的部分）

| 风险 | 对策 |
|---|---|
| 手写绑定写错 JS 名字 → 运行时才炸 | 已有 native golden test（源码快照断言）+ 真机逐项验证 |
| `putImageData` 的跨界成本 | 两级缓存 + 脏窗口局部上传；大块/碎片过多时回退整帧 |
| WebGL2 上下文 / 场景初始化失败 | 无上下文回退 Canvas2D；场景 shader/资源失败保留 WebGL2 纹理上屏并禁用实例场景；不伪造 `webgl2` 成功 |
| WebGL2 上下文丢失 | 本帧回退 CPU + 纹理上屏；恢复后在同一上下文重建全部 GPU 资源、重传图片纹理并回到实例场景；不在同一 canvas 上改绑 2D |
| 浏览器 IME 候选窗位置不可控 | 接受浏览器默认行为（D5），不钉位 |
| wasm 时间 API 缺失 | 统一 `web_time::Instant`，禁止 wasm 可达代码直接取 `std::time::Instant::now()` |
| rAF 在后台标签页暂停 | 接受（动画停住），不做补偿 |
| 缓存导致测的不是最新产物 | 页面 JS/字体 URL 都带 `?v=`；每次重建必须换值 |

## 无障碍现状

`crates/y901-backend-web/src/aria.rs` 在可选 `a11y` feature 下提供 `AriaMirror`。
`WasmState` 构造时创建/认领 `#y901-a11y`，只在真正上屏的帧发布；语义树指纹不变时跳过
DOM 重建。容器用 `clip:rect` + 1px 做“视觉隐藏但对 AT 可见”，不能用
`display:none` / `visibility:hidden`。

**已验证（2026-11-30，真实无头 Chrome）**：

- 隐藏 DOM：`role=application`，42 个语义节点；输入框 `role=textbox`、
  `aria-label=用户名`，按钮 `role=button`、`aria-label=保存`。
- 每个镜像节点都有稳定、HTML 安全的 `id`（`dom_id()` 对空格 / `#` / 中文做单射编码），
  因而 `aria-activedescendant` / `aria-labelledby` / `aria-describedby` 可以真正引用；
  指向本次不可见节点的悬空引用会被省略。实测 42 个节点得到 42 个唯一 id。
- Chrome AXTree：`application=True`、`textbox=True`、`button=True`；
  真实点击输入框并键入 `Z` 后，DOM 标记 `data-y901-focused=true`，
  AXTree 镜像 textbox 值从 `admin` 更新为 `adminZ`；表格的活动格
  `aria-activedescendant` 指向镜像内真实存在的 DOM id（目标
  `y901-a11y-history_u23_r0c0`、角色 `cell`）。
- 焦点边界：单行焦点为 `document.activeElement.id == "y901-ime"`，多行
  `TextArea` 为 `y901-ime-multiline`。隐藏镜像不抢焦点，因此 AXTree 中镜像节点
  本身不报 `focused`。
- **镜像节点激活（2026-12-02）**：容器上挂一个与语义树重建解耦的委托 `click`；
  从 `event.target` 向上找 `[data-y901-id]`，目标 id 入队，帧首转成
  `UiEvent::Action { name: "click" }` 投给真实控件。程序化点击 `save` 镜像节点后
  Host 命令恰好 +1，DOM 焦点与镜像焦点都不被搬走。Firefox / WebKit 也通过同一条
  断言（`ariaActivate=save/1`）。这证明的是 DOM/AX 激活路径，不是 NVDA / 讲述人 /
  VoiceOver / Orca 的实际驱动验收。
- **只读焦点代理**：真实焦点在 IME 桥时，把当前 Y901 节点的名字和“角色/当前值”摘要写到
  桥的 `aria-label` / `aria-description`。实测 AX 焦点为 `textbox/用户名`、
  description `当前值：adminZ`。代理自身**不写原生 `value`、不改 `role`、不额外
  `focus()`**；改 role 可能破坏输入法。B1/B2 的独立 IME 全文代理会让非敏感
  `TextInput` / `TextArea` 的 AX value 等于控件文本，这是原生 input/textarea 的
  真实值，不是焦点代理复制出来的。敏感与非文本控件仍保持空 value：聚焦
  “保存”后 AX 焦点为 `button/保存`，描述含“按钮”。
- 标准映射：普通 textbox 的可访问值来自文本内容，范围型角色才输出
  `aria-valuenow` / `aria-valuetext`；未设置的状态不写属性。
- **敏感值出口**：`sensitive=true` 的 textbox 只写固定占位“敏感内容已隐藏”；
  范围型角色不输出 `aria-valuenow`，`aria-valuetext` 也只写占位。焦点代理先判
  `sensitive`，不读取 `text` / `aria-valuetext` / `aria-valuenow`。
  验收页用真实单行密码 `hunter2` 与多行密码 `multiline-secret-42` /
  `second-line-9` 实测：隐藏 DOM 泄漏计数 0，AX 镜像值、AX 焦点值与焦点描述
  都只出现占位文本。
- **键盘焦点遍历**：Y901 接管键盘时，Tab / Shift+Tab 由
  `UiTree::tab_route` 分流：非边界 `Traverse`，到边界 `Leave`，焦点控件可
  `Widget`。非模态浮层只在自身焦点集合内遍历；单 `TextArea` 的 `Ctrl+Tab`
  没有不同目标时放行浏览器，不再形成键盘陷阱。Web 边界不回绕，并用
  `pending_tab_steps` 处理同帧快速 Tab；`KeyRepeat` 走同一路由。实测
  `user-in → pass-in → port-in → secret-note → port-in`，每一步真实焦点都留在
  `y901-ime`，ARIA 镜像唯一焦点、IME 代理与 AX 焦点同步。20c 另验证快速双 Tab
  从 `save` 投影到 `history` 后直接离开到 `btn-refresh`。首轮发现并修复了
  `UiTree::set_focus` 未标脏导致的整帧 `Skipped` / ARIA 镜像滞后。
- **表格键盘活动单元格**：表格有可访问名称“连接历史”；方向键 / Home / End 后，
  焦点代理会报“表格；当前单元格：…”，Chrome AX `activedescendant` 同步指向活动
  `cell`。敏感目标只报固定占位。
- **Tabs 键盘与活动页签**：标签栏有显式可访问名称；`←/→/Home/End` 改变选区时
  同时更新像素、`aria-selected`、活动后代和 IME 代理摘要
  “标签栏；当前标签页：…”。Chrome AX `activedescendant` 指向当前 `tab`；
  选区越界只钳到最后一个页签，不产生悬空引用。
- **ComboBox / MenuBar 键盘与活动项**：浮层打开时框架把焦点交给其中第一个可聚焦
  控件，键盘、文本和动作事件路由到该控件；关闭后焦点还给触发器。ComboBox 的
  `listbox` / 每个 `option` 与 MenuBar 的 `menubar` / `menuitem` 都进入隐藏镜像，
  活动后代随 `↑/↓` 改变。ComboBox 在关闭浮层恢复 `Focus(true)` 时立即吸收选中值，
  **不等待 Tick 心跳**，因此不会出现“界面显示已选、Host 却要再等一帧才收到命令”。
- **ContextMenu / Dialog 键盘与模态**：右键菜单按 `↓/↑` 在项目间移动，`Enter`
  提交、`Esc` 关闭并清理焦点；Dialog 打开时自身取得焦点，Tab 不能离开，
  `aria-modal`、活动按钮虚拟子节点与 Chrome AX 的目标角色/名字同步。
  `Escape` 关闭不误发按钮命令，按钮提交后焦点恢复到触发控件。
- `aria-roledescription` 的非 ASCII 值在 Chrome CDP 的 AX 属性里实测会乱码
  （DOM 属性本身正确），因此焦点代理把角色提示放进已验证的 `aria-description`。

分隔条映射（2026-12-13，真实无头 Chrome）：`Role::SPLITTER` 在 Web ARIA 镜像
中导出 `role=separator`，带 `aria-orientation` 与
`aria-valuenow` / `aria-valuemin` / `aria-valuemax` / `aria-valuetext`；声明
`click` / `step` / `set_value` 时输出对应动作。专用 `a11y-dock.html` 实测
三条分隔条进入 Chrome AXTree（左右 `vertical`、底部 `horizontal`）；默认激活
后 Dock 获得焦点，`aria-activedescendant` 指向对应分隔条，焦点代理播报
`分组；当前分隔条：左侧分隔条；垂直；当前值：200`。方向键调整后 DOM
`aria-valuenow` / `aria-valuetext`、焦点代理描述和 AX 活动后代同步更新
（左侧 200→216、底部 120→136），隐藏侧后该节点及其引用一并消失。边界：
Chrome AX 对 `separator` 只暴露 `orientation` 与 `settable`，不输出数值范围
属性，因此当前值/范围播报由焦点代理承担，不是 DOM 映射缺失。

`SplitView` 使用同一 `separator` 通路，但焦点由分隔条自身持有：左右分栏
导出 `vertical`、上下分栏导出 `horizontal`，值为 0..1 比例，步长 0.02，
声明 `click` / `step` / `set_ratio`。专用 `a11y-split.html` 已过真实无头
Chrome：默认激活后 `data-y901-focused` 为 `split-demo`，焦点代理播报
`分隔条；垂直；当前值：0.28`；`ArrowRight` 后 DOM 数值、AX（重新读取）与
代理描述同步为 `0.30`。`set_ratio=NaN/Inf`、非数字参数或已夹紧后的边界步进
都会返回 `Ignored`，由单元测试锁定。

`Slider` 同属范围型角色，ARIA 镜像导出 `aria-orientation=horizontal`、
0..1 范围和当前值，并声明 `click` / `set_value` / `step`。专用
`a11y-slider.html` 已过真实无头 Chrome：默认激活后 `data-y901-focused`
为 `slider-demo`，焦点代理播报 `滑块；水平；当前值：0.40`；`ArrowRight`
一次 5% 步进后 DOM 数值与代理描述同步为 `0.45`。合法但越界的有限
`set_value` 继续钳制到 0..1；NaN/Inf 或错误类型返回 `Ignored`。

`Checkbox` / `Switch` / `RadioGroup` 共用同一套状态通路：前两者导出
`checkbox` / `switch` 与 `aria-checked`，默认激活 `click` 后焦点归控件；
焦点代理按角色播报 `复选框；已勾选` 或 `开关；已打开`，不再把内部
`true` / `on` 混进描述。`RadioGroup` 导出 `radiogroup` + 3 个 `radio`，
虚拟子项的 `click` 在 `UiTree` 内翻译为 `select(index)`；组的
`active_descendant` 跟随选中项，专用 `a11y-toggles.html` 已验证焦点代理播报
`单选按钮组；当前单选按钮：每日构建`，Chrome AX 的 radio checked 状态同步
切换。三者的 DOM `aria-checked` 与 Chrome AX checked 都有独立断言。

复合容器的虚拟激活同样请求父控件焦点：Tabs、ListView、TreeView、Table 的
页签/行/项/单元格，以及 Accordion 头部和 DatePicker 展开/收起，都在动作成功
后回到控件；Slider / SplitView / NumberInput 的 `step` / `set_value`、
ComboBox 的 `collapse` 与 Dock 虚拟分隔条步进/设值也同一路径归焦。
Accordion 在状态未变化时仍移动活动头部；Web 焦点代理对活动 button 的
`aria-expanded` 播报 `已展开` / `已折叠`。专用 `a11y-composite-focus.html`
已过真实无头 Chrome：Tabs / TreeView / ListView / Table / Accordion 的虚拟
节点 DOM 默认激活后，父控件获得框架焦点标记；真实 DOM 焦点仍在隐藏
`y901-ime`，`aria-activedescendant`、焦点代理描述与 Chrome AXTree 同步。
Table 单元格、可排序列头、Accordion 头部可达；列头测试前先把焦点移到 Tabs，
禁用节测试同样先移焦，避免前置焦点掩盖归焦缺失。可排序虚拟列头必须同时
声明 `click` 与 `sort_column`，否则 Web 默认激活只投递 DOM `click`，无法
进入排序动作。

DatePicker 另由 `www/a11y-date-picker.html` + 第 13g 步覆盖：固定
`2026-12-13`、范围 `2026-12-01..2027-01-15`，禁用 `locked-date`。真实 Chrome
中展开后得到唯一 `grid`、7 个星期列头和活动日期格，隐藏焦点代理播报
`网格；当前单元格：2026-12-13`；`ArrowRight` 到 14 日，PageDown 保留日号
切到 `2027-01-14`，越界 `2027-01-16` 的 `aria-disabled` 点击不改变展开态、
当前值或焦点，PageUp 回到 `2026-12-14`。选择 `2026-12-20` 后弹层关闭、
焦点归还 combobox；再次默认激活收起日历，禁用控件点击仍为 no-op。
combobox 始终声明 `aria-haspopup="grid"`，展开时 `aria-controls` 引用同一棵
ARIA 树中的 `due-calendar`，收起后不输出悬空引用。日期格在 DOM 与 Chrome
AXTree 中都是 `gridcell`，探针按真实 AX 角色断言活动后代。上/下月按钮通过
`grid > row > gridcell > button` 虚拟节点导出，默认激活翻译为内部换月且不
提交日期，范围边界报禁用。相同的弹层关系字段也用于 ComboBox
（`aria-haspopup="listbox"`）和 MenuBar 虚拟菜单项（`aria-haspopup="menu"`）；
只有弹层在快照中真实存在时才输出 `aria-controls`。

**仍未做**：真实浏览器 + 真人读屏器（NVDA / 讲述人 / VoiceOver / Orca）走查；
完整角色替换、跨引擎真实 IME composition。真实 NVDA 对镜像路径的机器双断言
已于 2026-12-07 PASS；Firefox/WebKit 的单行 + 多行 DOM 编辑阶段已
通过；默认激活已覆盖 `click` 与 `treeitem` 的
`expand` / `collapse`，但文本编辑、独立 focus / scroll 与其它 AT 动作尚未映射；
窗口外浮层与跨显示器菜单仍需独立 OS 窗口能力。
`data-y901-focused` 是同步标记，不是标准 ARIA 焦点；
焦点代理是只读摘要，不会把原生 IME input 的 AX role 伪装成按钮/滑块。
自动验收入口是 `scripts/web-smoke.ps1` 第 9–15 步、`www/a11y.html`、
`www/a11y-form.html`、`www/a11y-dock.html`、`www/a11y-split.html`、
`www/a11y-slider.html`、`www/a11y-toggles.html`、
`www/a11y-composite-focus.html`、`www/a11y-date-picker.html`、
`www/ime-impostor.html`、
`www/collections.html`、`www/tabs.html`、`www/composites.html` 与
`www/overlays.html`（分别使用 `y901_start_a11y()` /
`y901_start_a11y_form()` / `y901_start_a11y_dock()` /
`y901_start_a11y_split()` /
`y901_start_a11y_slider()` /
`y901_start_a11y_toggles()` /
`y901_start_a11y_composite_focus()` /
`y901_start_a11y_date_picker()` /
`y901_start_collections()` / `y901_start_tabs()` /
`y901_start_composites()` / `y901_start_overlays()`）；
实验可编辑镜像另走 `scripts/web-editable-smoke.ps1`、`www/a11y-editable.html`
（`y901_start_a11y_editable()`）与 `www/textarea-editable.html`
（`y901_start_a11y_editable_textarea()`）；
真实 NVDA 回归走 `scripts/nvda-web-smoke.ps1`（默认代理）与
`scripts/nvda-web-smoke.ps1 -Mirror`（实验多行镜像）；
这些探针仅用于验收，不是业务 API。

## 8. 接口事实摘要

| 项 | 事实 | 出处 |
|---|---|---|
| host 参数类型 | `&mut dyn Host`（trait object） | `crates/y901-runtime/src/runtime.rs` |
| `Host` trait | `pub trait Host` | `crates/y901-runtime/src/lib.rs` |
| `RawEvent` 键盘变体 | `KeyDown { repeat }` / `KeyUp` / `SystemKeyDown` / `Char` / `Ime` | `crates/y901-runtime/src/lib.rs` |
| `RawEvent` 文件变体 | `FileDrop { paths, files, x, y }`；桌面通常填 `paths`，Web 填 `files` | 同上 |
| `translate()` | `KeyDown`（按 `repeat` 分 `Key`/`KeyRepeat`）、`KeyUp`、`SystemKeyDown` → 对应 `UiEvent`；`Char` → `Text`；`Ime{composition}` → `Compose`/`Text`；`FileDrop` → 带坐标与两组文件数据的 `UiEvent` | 同上 |
| 平台专属段 | 桌面：`wait_events` 阻塞与 profile 计时；Web：rAF 调度。**Tick 节拍两家共用** `runtime::tick_period_ms` | `runtime.rs`、`y901-backend-web/src/lib.rs` |

### 8.1 `frame_step` 签名（已实现）

```rust
pub fn frame_step<W: WindowBackend>(
    window: &mut W,
    tree: &mut UiTree,
    host: &mut dyn Host,
    events: &[RawEvent],
    dt: std::time::Duration,
) -> Result<FrameStats, String>;

pub struct FrameStats {
    pub had_work: bool,
    pub need_layout: bool,
    pub presented: bool,
    pub close_requested: bool,
}
```

- `dt` 是上一帧到本帧的时间步，由调用方提供（桌面 `Instant` 差值，wasm rAF 时间戳差值）。
  必须显式传：动画推进依赖真实 dt，若内部取 `Instant::now()` 则每帧 dt≈0、动画静止。
- `close_requested` 承接 `RawEvent::Close`；**wasm 侧忽略**该标记。
- 首帧日志与 profile 统计留在调用方，不进 `frame_step`。

### 8.2 `wait_events` 语义差异

wasm 侧**永不阻塞**：`wait_ms` 被忽略，返回当前队列（可能为空），节奏完全由 rAF 决定；
桌面侧可以阻塞等待消息。两者都返回 `Option<Vec<RawEvent>>`，`None` 在桌面上表示退出。
