# Y901 WASM 后端实现说明

> 本文设计与实现细节最初记录于 HEAD `2b1a0cd`，其历史决策表和实现状态未必反映当前源码。当前平台定位见 [`docs/PLATFORMS.md`](PLATFORMS.md)；无障碍现状以本文后附“无障碍现状”一节、CI 工作流和源码核对结果为准。
>
> **平台定位：Tier 3（演示/触达），不是产品级。** 默认非目标：产品级 WebGL/WebGPU
> 默认路径、高帧率整屏动画、IME 候选窗钉位、单 canvas 多窗口。可选 `webgl`
> feature 已提供 WebGL2 纹理上屏（默认 off，初始化失败回退 2D）。FileDrop 只提供浏览器允许的文件元数据，
> 不提供绝对路径。DOM 无障碍树只在 `a11y` feature 下提供
> （隐藏 ARIA 镜像，已接入帧循环，并由真实无头 Chrome 的 AXTree 验证角色、名字、值与
> 动态更新、稳定 DOM id、`aria-activedescendant`、IME 桥上的只读焦点代理和
> Tab/Shift+Tab 焦点遍历，以及表格 / TreeView / ListView / Tabs / ComboBox / MenuBar
> 的键盘活动项与 Enter 提交；
> **真人读屏器验收、完整角色替换与可编辑镜像仍未做**）。需要产品级
> Web 能力的项目不应选这个后端。分层说明见 [`docs/PLATFORMS.md`](PLATFORMS.md)。

## 1. 方案概述

`y901-backend-web` crate 把 `WindowBackend` 契约实现在浏览器 canvas 上，让同一套 `UiTree` / 组件 /
运行时在 wasm32 上跑起来。

- **渲染**：`SoftBackend` 产出 **BGRA、自上而下**的像素，`Present` **只换通道（BGRA→RGBA）**。
  默认走 `putImageData`；可选 `webgl` feature 走 WebGL2 纹理上传与全屏绘制。两条路径行序一致。
- **帧循环**：`requestAnimationFrame` 驱动，`run()` 立即返回。
- **输入**：鼠标 / 滚轮 / 键盘 / 中文输入法全部接线完成（见 §3.1）。
- **依赖**：只用 `wasm-bindgen`，**不用 `web-sys` / `js-sys`**；所有 DOM 类型手写在 `src/bindings.rs`。

## 2. 核心决策与实际状态

| # | 决策 | 现状 |
|---|---|---|
| **D1** | 复用 `y901-runtime` 的 `frame_step`，不另写循环 | ✅ 已实现（含 `dt`，见 §8.1） |
| **D2** | `run()` 立即返回，帧由 rAF 推进 | ✅ 已实现 |
| **D3** | 默认 `putImageData`，可选 WebGL2 | ✅ 已实现；**2026-11-30 起两级缓存 + 只上传脏窗口**；2026-12-01 增加默认 off 的 `webgl` feature（见 §3.2） |
| **D4** | DPI 强制 1.0 → **改为读真实 `devicePixelRatio`** | ✅ 2026-11-30：`canvas.width = CSS × dpr`、`soft.set_dpi_scale(dpr)`、指针坐标 × dpr（见 §3.3） |
| **D5** | IME 走隐藏 `<input>`，不做候选窗钉位 | ✅ 已实现；候选窗由浏览器绘制，我们不钉位 |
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
**隐藏 `<input>` 上**绑定：`keydown` / `compositionstart` / `compositionupdate` / `compositionend` / `input`。

**`keyup` 与长按重复（2026-11-30 接入）**：`RawEvent::KeyDown` 带 `repeat: bool`，
新增 `RawEvent::KeyUp`；runtime 把它们翻成 `UiEvent::KeyRepeat` 与 `UiEvent::KeyUp`。
Web 直接读取 `KeyboardEvent.repeat`，并在 `keyup` 时同样检查“焦点属于本实例”与
“输入法组字中”两道闸门。可打印字符仍只由 `input` 提交，释放事件不会重复插入文本。

#### 文本输入：两条通路，互不重叠

| 输入 | 通路 | 说明 |
|---|---|---|
| **ASCII / 直接字符** | 浏览器写入隐藏 input → **`input` 事件** → `RawEvent::Ime { composition: false }` → `UiEvent::Text` | `keydown` 对可打印键**直接 return**，不产生 `Char` |
| **中文（IME 组字）** | `compositionstart/update/end` | `update` → `Compose`（画拼音）；`end` → `Text`（提交） |

**真实浏览器验收（2026-11-30）**：CDP `Input.imeSetComposition` 输入 `ni` 后，
只读探针确认 `TextInput.preedit == "ni"` 且正文仍是 `admin`；随后提交 `你`，
正文变成 `admin你`、`preedit` 清空。`scripts/web-smoke.ps1` 已把这条序列纳入固定断言。
仍未覆盖的是操作系统真实中文输入法与候选窗交互。

**唯一的交叉点**：部分浏览器在 `compositionend` 之后会把同一串回写进 `input.value` 并再发一次
`input`。用 `last_committed` 记录已提交串，`input` 回调遇到相同串就丢弃（`input.rs` 的输入过滤
是其中的纯判定，带单测）。

**敏感控件 IME 桥（2026-12-01）**：每帧从 `semantics().sensitive` 同步隐藏 input 的
`type`。聚焦密码框时切到 `type=password` 并清空旧 `value`；离开后恢复 `type=text`
并再次清空。真实 Chrome 中组字 `ni` 不进入 AXTree，焦点节点只显示掩码。这只是
**浏览器无障碍树出口**的隔离：同源页面脚本仍可读取隐藏 input 的 `.value`，不是对抗
恶意同源脚本的安全边界。

**键盘细节（2026-12-01）**：Meta/⌘ 在 DOM 层折叠为 `ctrl`，Cmd+A/C/V/Z 走框架
快捷键；Space 虽然是单字符，但强制进入 `KeyDown` 并 `preventDefault()`，让按钮 /
复选框可被键盘激活；AltGr / macOS Option 的可打印字符只由 `input` 提交，避免双写。
`compositionend` 的去重标记只消费一次：下一个真实相同字符仍能进入。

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
canvas 上设了 `tabindex="0"` 与 `outline: none`。`window` 的 `focus`/`blur` 已接线：`blur` 记下焦点是否还在隐藏 input 上，
`focus` 仅当 `keys::should_refocus(interacted, had_focus)` 为真时才 `input.focus()`。
两者都先按 `focus_is_ours(canvas)` 判断真实焦点，不再无条件抢回页面外部输入框。
**不能无条件抢**：页面刚打开或用户正在地址栏时都不应抢焦点。

**真实浏览器焦点隔离验收（2026-11-30）**：页面同时放一个外部 `<input>`。自动化真实点击
外部框并键入 `X`，外部值变成 `outsideX`，Y901 的 TextInput 始终停在 `admin`；
再点回 canvas 键入 `Y`，Y901 恢复为 `adminY`。这验证了 window 级监听器不会误处理
页面其它输入框的事件，也验证了离开后再回来的焦点恢复路径。

**框架内 Tab / Shift+Tab（2026-11-30）**：焦点属于本实例时，`keydown` 把 Tab 翻译成
`UiEvent::Key` 并 `preventDefault()`，浏览器不会把真实焦点从 `y901-ime` 带走；
`UiTree` 按现有焦点序列移动焦点。真实 Chrome 实测正向
`user-in → pass-in → port-in → secret-note`，再 `Shift+Tab` 回到 `port-in`；
每步隐藏 ARIA 镜像只有一个 `data-y901-focused=true`，IME 代理与 Chrome AX 焦点同步。
首轮真机验收发现 `UiTree::set_focus` 未把旧/新节点标脏，导致无控件事件时可整帧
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

**像素通路**：

1. `SoftBackend` 的缓冲是 **BGRA、自上而下**，与 `ImageData` 的行序一致，
   **不翻行**（只换通道 BGRA→RGBA）。
2. **两级缓存**（2026-11-30）：
   - 一级（Rust 侧 `Present::last`）：上一帧的 RGBA，用来和当前帧逐行比较；
   - 二级（浏览器侧 `Present::front: ImageData`）：canvas 当前显示的内容，作前缓冲。
   每帧：`bgra_to_rgba` 进复用缓冲 → `damage_rects` 算出**真实脏窗口** →
   只把脏窗口写进前缓冲并 `putImageData(img, 0, 0, x, y, w, h)`。
   像素完全没变（静态界面）返回 `UploadPlan::Skip`：**一个跨界调用都不发**。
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

**重绘策略**：渲染仍是"清屏 + 整树重绘"（软光栅器只有整帧缓冲），**局部化只发生在上屏层**。
这样既避开了"清屏后只绘制脏区"造成的画面丢失，又拿到了"只上传变动窗口"的收益。

**可选 WebGL2 路径**（feature `webgl`，默认 off）：

`SoftBackend` 仍是唯一像素来源。`WebGlRenderer` 只把 RGBA 缓冲上传为纹理，
再用一个覆盖全屏的三角形带绘制（`NEAREST`、`CLAMP_TO_EDGE`、关闭 blend/depth），
像素内容与 2D 路径完全一致。上传复用同一份 `UploadPlan`：

- 首帧 / 尺寸变化 → `texImage2D`（`Full`）；
- 像素未变 → `Skip`，一个 GL 调用都不发；
- 局部变化 → `texSubImage2D`，用 `UNPACK_ROW_LENGTH` + `UNPACK_SKIP_PIXELS` /
  `UNPACK_SKIP_ROWS` 从整帧缓冲取矩形，不额外复制脏块。

上下文 / shader / program / VAO 任一初始化失败时在构造期回退 2D，原因由
`Present::webgl_error()` 暴露。运行期上下文丢失后**不能**在同一 canvas 上改绑 2D
（canvas 的上下文类型不可更换），因此只停止上传并清空上一帧缓存；下一帧会再次尝试
整帧上传，但不保证恢复，也不宣称热切换。
验收页 `www/webgl.html` 与 `y901_renderer_probe()` 只在真实 `renderer=webgl2` 时通过；
`web-smoke.ps1` 还把 WebGL2 截图与同页 2D 基线逐像素比较。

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

### 3.6 剪贴板（2026-11-30 接通）

**难点**：桌面剪贴板是同步 API，浏览器的是 Promise + 权限 + 用户手势；而框架的
`Clipboard` trait（`y901-shell/src/clipboard.rs`）是同步的。

| 方向 | 机制 | 时序 |
|---|---|---|
| 读（Ctrl+V） | `window` 上 `paste` → `event.clipboardData.getData("text/plain")` → thread-local 缓存 | 事件在 `keydown` **默认动作**里触发，早于框架把 `KeyDown` 派发给控件（要排队到下一帧）⇒ 控件读缓存时内容已就位 |
| 写（Ctrl+C） | 控件 `set_text` → 临时 `textarea` + `select()` + `document.execCommand("copy")`；失败回退 `navigator.clipboard.writeText`；结束后恢复原焦点 | **必须同步**：`copy` 事件早于控件执行，此刻控件还没有选区文本可交 |

实现：`y901-backend-web::web_clipboard`（缓存 + 同步写 + 5 条宿主机单测），
`y901-shell::clipboard` 的 wasm 分支（`WasmClipboard`）把它接成 `Clipboard` trait。

**真实 Ctrl+C/V 回环（2026-12-01）**：演示页的 wasm 分支现在为用户名 / 密码 / 端口
三个 `TextInput` 注入同一个 `WidgetClipboard::system()`；此前它们仍是默认
`NullClipboard`，所以只验证了后端缓存，真实 Ctrl+C 并不会调用系统剪贴板桥。
`scripts/web-cdp-probe.mjs` 用带 Ctrl 修饰键的 CDP 键盘序列让 Y901 全选复制，
再粘到页面外部 `<input>`；反向从外部复制 `EXTERNAL-901` 回 Y901。无头 Chrome 实测
`copied=admin external=admin clipboardIn=EXTERNAL-901`。

**可观测限制（如实记）**：
1. 用户没按过 Ctrl+V 之前，`get_text()` 返回 `Err`（浏览器不允许无手势读剪贴板）；
2. `execCommand` 已标记废弃（Chrome/Firefox/Safari 目前仍支持），失败时静默；
3. 非安全上下文（`file://` 或非 localhost 的 http）没有 `navigator.clipboard`，只剩 `execCommand`。

**验收**：`www/smoke.html` 合成 `paste` 事件后调 `y901_clipboard_probe()` 回读缓存，
`scripts/web-smoke.ps1` 断言其等于 `PASTED-8731`；`interaction.html` 再用真实
Ctrl+C/V 做 Y901 ↔ 外部输入框的双向回环。两条链路都已在无头 Chrome 里跑通。

## 4. 已知限制与债务

| 能力 | 状态 |
|---|---|
| `FileDrop` | ✅ 2026-11-30 接通 DOM `drop`：提供 `name / size / MIME` 元数据；**不提供绝对路径**，`paths` 为空。文本拖动不误报。 |
| 剪贴板 | ✅ 2026-12-01：读走 `paste` 事件 → 缓存（同步可读）；写走 `execCommand("copy")` 同步路径，失败回退 `navigator.clipboard.writeText`。真实 Ctrl+C/V 已用 CDP 键盘序列完成 Y901 ↔ 外部输入框双向回环。**限制**：没人按 Ctrl+V 之前读不到系统里已有的内容；Firefox / 权限拒绝 / 非安全上下文待手验。详见 §3.6 |
| 多窗口 | 不支持（一个页面一个 canvas / 一个 runtime） |
| 全屏 | ✅ 2026-12-01：`set_fullscreen(true/false)` 走标准 Fullscreen API；进入必须由用户手势触发，无手势/不支持返回明确错误；异步 Promise 拒绝可从 `y901_fullscreen_probe()` 读取。真实 Chrome smoke 验证进入与退出；Firefox / 权限策略 / 非安全上下文待手验 |
| `Focus` 事件 | `EventCtx` 的焦点路径生效；`window` 的 `focus`/`blur` 已接线（`should_refocus` 两条件闸门） |
| 隐藏 ARIA 镜像 | ✅ 2026-11-30 真实 Chrome AXTree：42 个 `[data-y901-id]` 节点，暴露 `application` / `textbox` / `button`、名字「用户名/保存」与动态值 `adminZ`，单/多行敏感值只报固定占位。真实焦点仍在 `y901-ime`，镜像**不抢焦点**；真人浏览器读屏器验收未做 |
| 敏感 IME 桥 | ✅ 2026-12-01：密码控件聚焦时隐藏 input 切 `type=password` 并清空旧值，Chrome AXTree 不暴露组字串。**同源页面脚本仍可读 `.value`**；这是 DOM 语义，不是同源脚本防护 |
| `keyup` / 长按重复 | ✅ 2026-11-30：`RawEvent::KeyUp` + `KeyDown.repeat`；Web 读 `KeyboardEvent.repeat`，释放事件经焦点与组字闸门。`scripts/web-smoke.ps1` 的 `keys` 模式验证 `keydown → repeat → keyup`。 |
| Tab / Shift+Tab | ✅ 2026-11-30：keydown 拦截浏览器默认焦点跳转，`UiTree` 在框架内遍历；真实 Chrome 验证 `user-in → pass-in → port-in → secret-note → port-in`，每步 `active=y901-ime`、ARIA 镜像焦点唯一。 |
| 集合 / 标签键盘导航 | ✅ 2026-11-30：真实 Chrome 验证表格 `ArrowRight / ArrowDown / Home / End`、TreeView 展开/折叠与方向键、ListView 方向键与 `Home/End`、Tabs 左右循环与 `Home/End`；活动单元格/树项/列表项/页签、IME 焦点摘要与 Chrome AX `activedescendant` 同步。 |
| 复合控件键盘导航 | ✅ 2026-12-01：ComboBox 用 `Enter` 打开 `listbox`、`↑/↓` 移动 `option` 高亮、`Enter` 提交并回写值；MenuBar 用 `←/→` 移动菜单、`Enter` 打开 `menu`、`↑/↓` 移动 `menuitem`、`Enter` 提交。弹层打开后焦点进入其中，关闭后还给触发器；隐藏 ARIA 镜像与 Chrome AX `activedescendant` 每步同步。 |
| 字体格式 | 支持 TTF/OTF；**TTC 容器走 `ttf_parser` 的 face 0**（能读则正常使用），解析失败时会显式提示"导出单个 TTF/OTF" |
| 绑定 golden test | ✅ 已实现（`tests/bindings_golden.rs`，8 条断言锁住 93 个 `js_name` 值、属性计数、WebGL2 入口与九参数 `texSubImage2D`） |
| 拖拽移出画布 | ✅ 2026-11-30 修好（Pointer Capture + `pointercancel` 补 `MouseUp`） |
| 真实交互 e2e | ✅ 2026-12-01：Chrome 中真实点击 TextInput、键入 `Z`、Backspace，验证页面外部输入框焦点隔离，并走 CDP IME 组字 `ni → 你`；语义树与 TextInput 探针确认焦点、正文、预编辑串。CDP touchStart/Move/End 覆盖单触摸 tap/drag，并验证双指同时按下只产生一套主指针事件；真实 Ctrl+C/V 完成 Y901 ↔ 外部输入框双向回环。OS 输入法候选窗 / 缩放手势 / 移动端惯性仍需手验 |
| js_sys | 离线环境解析不到，因此 `Object` / `Reflect` 等均未使用，相关能力用手写绑定替代 |

**热重启**：单页单 runtime。要重启必须先调用 `y901_dispose()`（取消 rAF、断开
`ResizeObserver`、摘监听器、移除隐藏 input、清全局 `STATE`），否则旧帧循环会与新实例同时向
同一 canvas 推像素，并且每次重启多一个隐藏 input。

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
| `set_fullscreen` | 切换真正全屏 | ✅ `canvas.requestFullscreen()` / `document.exitFullscreen()`；无手势返回明确错误，异步拒绝写入探针 | 浏览器只允许在用户手势内进入全屏；同步 trait 不能等待 Promise，因此 `Ok(())` 仅表示请求已发出，最终状态用 `y901_fullscreen_probe()` 读 |
| `after_frame` 中的 `host.ime_position` | 把 IME 候选窗钉到光标 | **不消费** | 候选窗由浏览器自己绘制，不可钉位（设计决策 D5） |
| `after_frame` 中的 `host.take_font_request` | 动态换字体 | **不消费** | web 的字体路径是 `y901_font_loaded(bytes)`，由页面 fetch 驱动 |
| `after_frame` 中的 `host.take_snapshot_request` / `after_present` | 帧快照回读（验收用） | **不消费** | 浏览器侧直接截屏即可，无需框架中转 |

注意：`host.idle` 与 `host.command` 在 web 端**是消费的**（`MinimalHost` 就在
`wasm_entry.rs` 里处理 `save` / `cancel`），上表只列未消费的部分。

动态换字体仍应把 `take_font_request` 的请求转成一次页面侧 `fetch` →
`y901_font_loaded`，而不是在 Rust 里直接读字体文件。Fullscreen 的无手势拦截依赖
`navigator.userActivation.isActive`；旧浏览器缺这个 API 时会继续尝试，让 Promise
的拒绝进入同一条可观察错误通道。真实 Chrome smoke 会先证明无手势调用被拒绝，
再通过按钮点击进入全屏并退出。

## 5. 测试与验证策略

1. **`hash-gate`**：桌面软后端的帧哈希必须等于基线 `0xF7455CCE7781A864`（`Y901_TEST_DPI_SCALE=1.0`）。
   它是"桌面零回归"的硬判据。
2. **wasm32 check**：`cargo check -p y901-shell --target wasm32-unknown-unknown` 必须 exit 0。
   （`--workspace` + wasm32 **不能**通过：`y901-backend-win32` 没有 cfg 守卫，这是既有情况。）
   单入口 `y901` 曾经也构建不了 wasm32：它经 `y901-extras → portable-pty → filedescriptor`
   拖进一条在 wasm32 上编译不过的链（`cannot find type RawFileDescriptor`）。
   **现已按 target 门控修好**（`crates/y901-extras/Cargo.toml` 把 `portable-pty` /
   `crossbeam-channel` 放进 `cfg(not(target_arch = "wasm32"))`），
   `cargo check -p y901 --target wasm32-unknown-unknown` 现在 exit 0，CI 已固定校验
   （含 `--features a11y` 与"PTY 仍在宿主机依赖树里"的反向守卫）。
   wasm32 上 `TerminalWidget` 依然可用，只是 `attach_shell` 返回明确错误、`pump` 恒 false、
   `write` 空操作；宿主用 `feed_vt_for_test` 注入 VT 字节。
3. **纯函数单测**：事件映射与坐标映射（`keys.rs`：`to_ui_y` / `pointer_pos`）、
   通道交换与脏窗口比较/上屏计划（`present.rs`：`bgra_to_rgba` / `damage_rects` /
   `plan_upload` / `physical_size` / `copy_rect_into`）、以及脏区裁剪重绘逻辑
   （`tree.rs`，用记录型 `RenderCtx`，不需要 GPU）。
4. **native 不受影响**：`cargo check --workspace --all-targets` 与 `cargo test --workspace` 必须绿。
5. **绑定 golden test**：已实现（`crates/y901-backend-web/tests/bindings_golden.rs`）。
   native 下把 `bindings.rs` / `webgl.rs` 当**源码快照**断言：93 个 `js_name` 值（含大小写）、
   `Date.now` 命名空间形态、各属性计数（getter/setter/constructor/indexing_setter/structural）、
   `GLOBAL_WINDOW` 必须是 `thread_local_v2` 静态。改名/删除会直接红。
   另有 1 条专门锁定 `putImageData` 脏区重载的 7 个参数，防止再次出现"native 能编、
   浏览器首次局部刷新才炸"的绑定错误；WebGL2 另有 2 条锁定上下文/类型/入口名与
   `texSubImage2D` 九实参顺序。当前 binding golden 共 8 条。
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
   SwiftShader 只认 `renderer=webgl2`，并用 `png-stats.py` 把 WebGL2 截图与同页 2D
   基线逐像素比较（实测 `diff_pixels=0`）；环境没有 WebGL2 时明确 SKIP，不冒充通过。
7. **真实点击 / 键盘 / IME e2e（2026-11-30）**：`www/interaction.html` 暴露只读
   `y901_tree_probe()`，`scripts/web-cdp-probe.mjs` 的 `interaction` 模式按语义树坐标
   点击 canvas、发送 `Z` 与 Backspace，再断言：
   `focused=true`、`admin → adminZ → admin`。这条链路不做像素猜测，直接读框架的真实
   焦点与文本缓冲区；它先后抓到 `putImageData` 七参数错误和 wasm `Instant::now()` panic。
   `focus` 模式在页面外部 `<input>` 与 canvas 之间真实点击切换，确认外部输入不会串进
   Y901，点回来后仍能继续接收字符。
   `ime` 模式再用 `Input.imeSetComposition("ni")` 确认预编辑串进入控件，
   提交 `你` 后确认正文为 `admin你` 且预编辑串清空；探针是
   `y901_text_input_probe(id)`，只读 `TextInput::text()/preedit()/is_focused()`。
   `keys` 模式发送 `ArrowDown` 的真实按下、`autoRepeat` 与释放，确认
   `keydown / repeat / keyup` 都穿过 `RawEvent → UiEvent → Host`。
   `drop` 模式用 CDP `Input.dispatchDragEvent` 拖入 3 个真实临时文件，确认
   `DataTransfer.files` 的名字/大小/MIME 进入 Host，且状态行由演示 Host 更新。
   `touch` 模式用 `Input.dispatchTouchEvent` 发 touchStart / touchMove / touchEnd，
   确认指针事件经 `RawEvent → UiEvent → Host`，并验证 `user-in` 聚焦；
   事件探针同时记录 mouseDown / mouseMove / mouseUp。随后再发双指触摸，断言增量
   仍只有一套 MouseDown / Move / Up（第二根手指被忽略）。`interaction` 模式还用
   带 Ctrl 修饰键的键盘序列验证真实 Ctrl+C/V 双向回环。仍覆盖不到缩放手势、
   移动端惯性、OS 输入法候选窗，以及 Firefox / 权限拒绝场景。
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
9. **Tab / Shift+Tab e2e（2026-11-30）**：CDP `tab` 模式从真实点击后的 `user-in`
   出发，发送三次 Tab 与一次 Shift+Tab，断言焦点序列
   `user-in → pass-in → port-in → secret-note → port-in`。每步都要求：
   `document.activeElement.id == "y901-ime"`；ARIA 镜像只有一个焦点；IME 代理名字为
   当前控件标签；AX 焦点名字一致且原生 value 仍为空；敏感控件描述与镜像值只含
   “敏感内容已隐藏”且明文泄漏计数为 0。这是 smoke 的第十步。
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

## 6. 阶段回顾（已完成的实现）

| 阶段 | 内容 | 状态 |
|---|---|---|
| **S1** | 骨架 + `present` 管线 + rAF 帧步 + 首次 layout + 字体换装 + 方向/度量修正 | ✅ |
| **S2** | 事件接线：鼠标 / 滚轮 / 键盘按下、释放与长按重复 / IME / 文件拖放 / 命令 / 光标 / 窗口与元素尺寸 | ✅ |
| **性能** | 整树重绘 + 两级缓存 + 脏窗口上屏 + 批量拷贝；可选 WebGL2 纹理上屏 | ✅（WebGL2 已由真实 Chrome + 2D 对拍验收；实机手感待复测） |

## 7. 风险与对策（仍在生效的部分）

| 风险 | 对策 |
|---|---|
| 手写绑定写错 JS 名字 → 运行时才炸 | 已有 native golden test（源码快照断言）+ 真机逐项验证 |
| `putImageData` 的跨界成本 | 两级缓存 + 脏窗口局部上传；大块/碎片过多时回退整帧 |
| WebGL2 初始化失败 / 上下文丢失 | 初始化失败自动回退 2D；运行期丢失停止上传、清空上一帧缓存，不在同一 canvas 上改绑 2D，也不宣称热切换 |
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
- 焦点边界：`document.activeElement.id == "y901-ime"`。隐藏镜像不抢焦点，
  因此 AXTree 中镜像节点本身不报 `focused`。
- **只读焦点代理**：真实焦点在 IME 桥时，把当前 Y901 节点的名字和“角色/当前值”摘要写到
  桥的 `aria-label` / `aria-description`。实测 AX 焦点为 `textbox/用户名`、
  description `当前值：adminZ`。代理**不写原生 `value`、不改 `role`、不额外 `focus()`**：
  value 会让下次按键接到旧内容后面，改 role 可能破坏输入法；敏感节点只报“已隐藏”。
  非文本控件不会复制原生 value：聚焦“保存”后 AX 焦点为 `button/保存`，
  描述含“按钮”。
- 标准映射：普通 textbox 的可访问值来自文本内容，范围型角色才输出
  `aria-valuenow` / `aria-valuetext`；未设置的状态不写属性。
- **敏感值出口**：`sensitive=true` 的 textbox 只写固定占位“敏感内容已隐藏”；
  范围型角色不输出 `aria-valuenow`，`aria-valuetext` 也只写占位。焦点代理先判
  `sensitive`，不读取 `text` / `aria-valuetext` / `aria-valuenow`。
  验收页用真实单行密码 `hunter2` 与多行密码 `multiline-secret-42` /
  `second-line-9` 实测：隐藏 DOM 泄漏计数 0，AX 镜像值、AX 焦点值与焦点描述
  都只出现占位文本。
- **键盘焦点遍历**：Tab / Shift+Tab 由框架处理并阻止浏览器默认跳转。实测
  `user-in → pass-in → port-in → secret-note → port-in`，每一步真实焦点都留在
  `y901-ime`，ARIA 镜像唯一焦点、IME 代理与 AX 焦点同步。首轮发现并修复了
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
  **不依赖 Web 的 rAF 帧步广播 `Tick`**，因此不会出现“界面显示已选、Host 却收不到命令”。
- **ContextMenu / Dialog 键盘与模态**：右键菜单按 `↓/↑` 在项目间移动，`Enter`
  提交、`Esc` 关闭并清理焦点；Dialog 打开时自身取得焦点，Tab 不能离开，
  `aria-modal`、活动按钮虚拟子节点与 Chrome AX 的目标角色/名字同步。
  `Escape` 关闭不误发按钮命令，按钮提交后焦点恢复到触发控件。
- `aria-roledescription` 的非 ASCII 值在 Chrome CDP 的 AX 属性里实测会乱码
  （DOM 属性本身正确），因此焦点代理把角色提示放进已验证的 `aria-description`。

**仍未做**：真实浏览器 + 真人读屏器（NVDA / 讲述人 / VoiceOver / Orca）验收；
完整角色替换与可编辑镜像；窗口外浮层与跨显示器菜单仍需独立 OS 窗口能力。
`data-y901-focused` 是同步标记，不是标准 ARIA 焦点；
焦点代理是只读摘要，不会把原生 IME input 的 AX role 伪装成按钮/滑块。
自动验收入口是 `scripts/web-smoke.ps1` 第 9–15 步、`www/a11y.html`、
`www/collections.html`、`www/tabs.html`、`www/composites.html` 与
`www/overlays.html`（分别使用 `y901_start_a11y()` /
`y901_start_collections()` / `y901_start_tabs()` / `y901_start_composites()` /
`y901_start_overlays()`）；
这些探针仅用于验收，不是业务 API。

## 8. 接口事实摘要

| 项 | 事实 | 出处 |
|---|---|---|
| host 参数类型 | `&mut dyn Host`（trait object） | `crates/y901-runtime/src/runtime.rs` |
| `Host` trait | `pub trait Host` | `crates/y901-runtime/src/lib.rs` |
| `RawEvent` 键盘变体 | `KeyDown { repeat }` / `KeyUp` / `SystemKeyDown` / `Char` / `Ime` | `crates/y901-runtime/src/lib.rs` |
| `RawEvent` 文件变体 | `FileDrop { paths, files, x, y }`；桌面通常填 `paths`，Web 填 `files` | 同上 |
| `translate()` | `KeyDown`（按 `repeat` 分 `Key`/`KeyRepeat`）、`KeyUp`、`SystemKeyDown` → 对应 `UiEvent`；`Char` → `Text`；`Ime{composition}` → `Compose`/`Text`；`FileDrop` → 带坐标与两组文件数据的 `UiEvent` | 同上 |
| 桌面专属段 | `wait_events` 阻塞、profile 计时、Tick 节拍 | `runtime.rs` |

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
