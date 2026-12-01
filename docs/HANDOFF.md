# 交接文档（HANDOFF）

> 最后更新：**2026-12-01（Asia/Shanghai）** · `v0.7.1`（**已发布**）
> 交接人：上一轮 agent · 交接对象：接手的你
> **这份文档是唯一入口**：读完它 + 跑完 §4 的四条命令，你就掌握了全部当前情况。

---

## 1. 一页速览（数字都是实测，不是声称）

| 项 | 当前值 | 证据 |
|---|---|---|
| 版本 | `0.7.1`（12 个 crate 已发布且未 yank；tag `v0.7.1`） | crates.io API、`docs/evidence/numbers.txt` |
| Windows 测试 | **1548 passed / 0 failed / 71 ignored / 225 targets** | `pwsh -File scripts/test-count.ps1` |
| `--include-ignored` 全量 | **1619 passed / 0 failed** | `numbers.txt` 的 `include_ignored=` |
| Linux（X11 真 X 服务器 + workspace clippy） | **11 步全 EXIT_0**（golden **37** / real_window **23+2 ignored** / AT-SPI **59+1 doctest**；全量 **1507 passed / 35 ignored / 225 targets**） | `docs/evidence/cross-platform/linux-verify-2026-12-01.log` |
| 门禁 `scripts/gate.ps1` | **EXIT 0 / GATE OK**（fmt / 计数 / inventory / clippy / 像素哈希 / wasm 体积 / doc 数字 / audit；0 漏洞） | 2026-12-01 最终实跑 |
| wasm release 体积 | **498,774 B**（预算 1,048,576 B；基线 489,759 B） | gate 的 wasm 步骤 |
| 像素哈希 | `0xF7455CCE7781A864` @ `400x220`（**未变**） | `docs/evidence/hash-baseline.txt` |
| 发布就绪检查 | crates.io 凭据 / tag / 上传均为 **PASS**；人耳主观听感仍为 SKIP | `pwsh -File scripts/check-release-readiness.ps1` |
| 工作区 / 远端 | **工作区干净**；发布提交 `1da66ac` 已推送；tag `v0.7.1` 指向该提交 | `git status`、GitHub API |

**一句话结论**：Web 现在已有真实鼠标点击、可打印字符、Backspace、焦点隔离、CDP
单/双指触摸指针、真实 Ctrl+C/V 双向剪贴板回环、IME 组字/提交、
`keydown/repeat/keyup`、文件拖放元数据、隐藏 ARIA 镜像的 Chrome AXTree
验收，以及不碰原生 value/role 的 IME 焦点代理；桌面三端的按键释放/长按语义也已贯通。
`TextInput` 与 `TextArea` 都有真实的密码模式，隐藏 DOM / AXTree 验收覆盖单行与
多行敏感值；Tab / Shift+Tab 已在真实 Chrome 中完成框架内焦点遍历验收。
表格、TreeView、ListView、Tabs、ComboBox、MenuBar 与 ContextMenu / Dialog 的
方向键 / Enter / Esc 路径也已验证活动项、焦点代理、状态行与 AX 关系同步。
完整 workspace 与全量真实 Chrome smoke 均绿（含 Fullscreen API、可选 WebGL2 与
2D 逐像素对拍），
本轮修复**已提交并推送到 `origin/main`；`0.7.0` 的 12 个 crate 已上传，tag `v0.7.0`
与 GitHub Release 已创建，下游从 crates.io 拉包编译通过**。
实机 NVDA 播报已从 `speech.speak` 日志推进到“默认扬声器回环 + ASR”；
人耳主观听感（重音/停顿/自然度）
不在本轮机器证据范围内，也没有被冒充为 PASS。

### 交接重点：本轮发布准备提交包含的改动

- **2026-12-01 Web Fullscreen 真实现**：
  - `WasmWindow::set_fullscreen` 不再是默认空实现：进入调用
    `canvas.requestFullscreen()`，退出调用 `document.exitFullscreen()`；
    无用户手势或 `document.fullscreenEnabled=false` 时返回明确错误。
  - 异步 Promise 拒绝通过一次性 `catch` 写入线程本地状态，不留下 unhandled
    rejection；新增只读 `y901_fullscreen_probe()` 与 `y901_set_fullscreen(bool)`。
  - `www/fullscreen.html` + CDP `fullscreen` 模式成为 smoke 第十六步：先证明
    无手势调用被拒绝，再由真实按钮点击进入 canvas 全屏并退出。
    当前 smoke 共 17 步，原 WebGL2 改为第十七步。
  - 实测 `supported=True entered=True exited=True`，证据：
    `docs/evidence/cross-platform/web-smoke-2026-12-01-fullscreen.log`。
- **2026-12-01 表格当前单元格 Windows UIA 兜底**：
  - `Table` 新增 `active_cell_position()`；Windows UIA 未映射
    `active_descendant` 时，表格容器的 `description` 报
    “当前单元格：第 N 行，第 M 列”，只报位置、不复制单元格内容。
  - AccessKit Windows 把它映射成 UIA FullDescription 并可能发 PropertyChanged；
    这不是真正的 UIA active-descendant，也不证明 NVDA 会主动播报该变化。
  - `a11y_semantics` 覆盖初始位置、方向键移动和无活动格时清空描述。
- **2026-12-01 Web 可选 WebGL2 上屏（W1 收口）**：
  - 新增 `y901-backend-web/webgl` feature（默认 off）与 `src/webgl.rs`：
    手写 WebGL2 绑定、全屏 shader、RGBA8 纹理，`Full` / `Rects` 分别走
    `texImage2D` / `texSubImage2D`；`Skip` 不调用 GL。
  - 初始化失败自动回退 2D；运行期上下文丢失只停上传，不伪装成热切换。
  - `y901_renderer_probe()` 暴露实际渲染器与上传计划；真实 Chrome 实测
    `webgl2`、首帧 `full`、空帧 `skip`、输入帧 `rects:1`。
  - 新增 `www/webgl.html`、CDP `webgl` 模式与 `web-smoke.ps1` 第十七步；
    WebGL2 截图与同页 2D 基线逐像素一致（`diff_pixels=0`）。
- **2026-12-01 审计 16 项修复（Web 8 / X11 6 / Win32 2）**：
  - Web：密码框聚焦时隐藏 IME 桥切成 `type=password`，切换时清空旧值；Space
    强制进入 `KeyDown` 以激活按钮/复选框；Meta/⌘ 折叠为命令修饰键；AltGr/Option
    可打印字符只走 `input`；HiDPI 页模式滚轮只乘一次 dpr；window blur/focus
    按真实焦点判断；`compositionend` 后的重复 `input` 只吞一次；
    `pointercancel` 补发对应 `MouseUp` 并清理按下原点。
  - X11：只有 `WM_PROTOCOLS + WM_DELETE_WINDOW` 才关窗，`XdndLeave` 清理拖放态；
    滚轮/侧键只把 4/5 的 press 映射为 Wheel ±120，其余忽略；补
    `FocusChangeMask` 与 IME 焦点状态；用 pressed bitmap + 最近真实释放时间识别
    keyboard repeat；`TARGETS` 属性类型改为 `XA_ATOM`；XDND 落点用
    `TranslateCoordinates` 从根坐标换到客户区。
  - Win32：`WM_CHAR` 控制字符只消费状态、不插入正文；小键盘
    `VK_NUMPAD0..9` 不再产生 `Key`，字符只由 `WM_CHAR` 提交。
  - 证据：真实 Chrome smoke、X11 `real_window` 23 项、Linux 11 步全量、
    Windows 默认与 `--include-ignored` 全量均绿；见 §7。
- **2026-12-01 读屏器 UIA 验收修复**：
  - 根 `panel` 只对 `UiTree` 根导出为 `window`，焦点进入后代后 UIA 子树不再丢失；
    `focusable()` 且未禁用的节点统一补 `focus` 动作。
  - Checkbox / Switch 处理 AccessKit 折叠后的 `click` 动作（UIA Toggle）；
    Switch 的鼠标、键盘与读屏器切换共用同一动画/命令路径。
  - RadioGroup 导出虚拟 `radio` 子节点，点击项翻译成父控件的
    `select { index }`，读屏器可逐项选择。
  - `TextLabel` 新增 `.live(LiveRegion)`，演示状态行使用 `Polite`；NVDA 2026.2
    日志已出现「已保存 1 次」。
  - 证据：`docs/evidence/cross-platform/a11y-uia-windows-2026-12-01-action-smoke.log`、
    `docs/evidence/cross-platform/a11y-nvda-windows-2026-12-01.log`；
    局限见 `docs/A11Y_ACCEPTANCE.md`（语音事件日志不等于人耳/扬声器验收）。
- **2026-12-01 实机 NVDA 音频验收**：
  - 新增 `scripts/nvda-a11y-audio-smoke.ps1` + `scripts/nvda-loopback-record.py`
    + `scripts/nvda-a11y-asr.py`：真实 NVDA、UIA 动作、默认扬声器 WASAPI
    回环、NVDA speech 事件和可选 Whisper 转写一次跑完。
  - 实测 118 s 回环 `peak≈0.973 / RMS≈0.047 / non_silent=True`，Whisper
    `large-v3-turbo` 识别出标题、保存状态、复选框、开关、滑杆
    `0.50→0.75→0.80`、数值 `42→43→44`、备注、组合框、表格、树
    「设置→配置→网络」及完整 Tab 顺序。
  - 证据：`docs/evidence/cross-platform/a11y-nvda-audio-windows-2026-12-01.log`；
    WAV/ASR JSON 留在 `target/`，不入库。静态列表的浏览模式逐项朗读、
    初始 assertive 告警时序、人耳主观自然度仍未纳入。
- **2026-12-01 审查 P1 修复**：
  - `KeyRepeat` 进入控件行为：文本输入支持长按退格/删除/导航；列表、树、标签、
    表格、滑杆、下拉、菜单栏、数字输入、单选、滚动与分隔条支持长按导航；
    Enter/Space/Escape/字符等一次性动作不会被重复触发。新增
    `crates/y901-widgets/tests/key_repeat.rs`。
  - AccessKit 出口按 `Semantics::sensitive` 脱敏：敏感文本/数值只写固定占位，
    不再经 UIA / AT-SPI 泄漏原文或 `numeric_value`；min/max/step 保留。
  - 虚拟无障碍节点可接收动作：`Widget` 新增 `a11y_virtual_parent` /
    `a11y_virtual_event`，`UiTree::dispatch_to` 支持浮层真实控件与合成节点回退，
    `a11y_focus_target` 把虚拟 id 解析到真实容器。列表、树、标签、表格、
    下拉选项、菜单、菜单栏标题、对话框按钮均已接线，新增
    `crates/y901-widgets/tests/a11y_virtual_actions.rs`。
  - Web 第二根手指也调用 `setPointerCapture`，避免画布外抬起时
    `ignored_pointers` 残留。
- `y901-a11y` 新增 `A11yDispatch` / `route_action()`，Win32 与 X11 不再丢弃
  `Focus` / `Blur` / `Expand` / `Collapse` / `Scroll*` / `SetValue`。
- Web 用 `isSameNode` 精确判断焦点是否属于本实例 canvas，并为
  `keydown` / `paste` / `compositionend` / `input` 加焦点隔离。
- Web 同步剪贴板改用 `<textarea>` 保留换行，并在复制后还原
  `document.activeElement`，避免隐藏 IME input 失焦。
- wasm 演示页的 `TextInput` 注入同一个 `WidgetClipboard::system()`（此前是
  `NullClipboard`）；CDP 用真实 Ctrl 修饰键完成 Y901 ↔ 外部输入框双向复制粘贴。
  Web pointer 层只接受主指针，第二根手指不会产生第二套 MouseDown/Move/Up。
- `Slider` 处理 `set_value` 动作（越界 clamp，缺参数 `Ignored`），新增 3 条测试。
- Web canvas 增加 `ResizeObserver`：侧栏/分栏/折叠面板改变 CSS 尺寸时也会重建
  像素缓冲并重排；observer 与闭包同寿命，`dispose()` 时先 `disconnect()`。
- Web smoke 改用 Chrome 调试端口 + `scripts/web-cdp-probe.mjs`（Node 22+ 内置
  WebSocket）验证动态尺寸；`--dump-dom` 不推进 rAF / `ResizeObserver`。
- 新增 `y901_tree_probe()` + `www/interaction.html` + CDP `interaction` 模式：
  真实点击 TextInput、键入 `Z`、Backspace，断言
  `focused=true`、`admin → adminZ → admin`。
- 新增 `y901_text_input_probe(id)` + CDP `ime` 模式：`Input.imeSetComposition("ni")`
  后断言正文仍为 `admin`、`preedit=ni`；提交 `你` 后断言
  `admin你` 且预编辑串清空。
- CDP `focus` 模式在页面外部 `<input>` 与 canvas 间真实点击切换：
  外部框 `outside → outsideX` 时 Y901 保持 `admin`，点回后 Y901 可继续输入 `adminY`。
- `RawEvent::KeyDown` 增加 `repeat`，新增 `RawEvent::KeyUp`；`UiEvent` 增加
  `KeyRepeat` / `KeyUp`。Win32 取 `lParam` bit 30，Web 读
  `KeyboardEvent.repeat` 并挂 `keyup`；X11 用 256-bit pressed 表、最近真实
  release 时间与快速重按判定区分自动重复，不再固定 `repeat=false`。
- Web canvas 接 `dragenter/dragover/drop`：`FileDrop` 同时携带桌面的 `paths` 与浏览器的
  `files`（name/size/MIME）。浏览器不提供绝对路径，框架不构造伪路径。
- CDP 新增 `keys` / `drop` 模式：实测 `keyDown=1 keyRepeat=1 keyUp=1`，
  并拖入 3 个临时文件验证元数据与状态行。
- 新增 `www/a11y.html` 与 CDP `a11y` 模式：独立构建 `--features a11y`，
  读取隐藏 DOM 与 `Accessibility.getFullAXTree`。普通 textbox 的值改走文本内容，
  范围型角色才写 `aria-valuenow` / `aria-valuetext`；实测 42 个节点、
  `application/textbox/button`、`value=adminZ`，真实焦点仍在 `y901-ime`。
  当时 smoke 为 9 步，现已扩展为全量真实 Chrome smoke。`AriaNode` 新增公开
  `text` 字段，已并入 `0.7.0` 破坏窗口。
- 新增 Web 只读**焦点代理**：从 ARIA 镜像里找 `data-y901-focused=true` 的节点，
  把可访问名字与“角色/当前值”摘要写到 IME 桥的 `aria-label` / `aria-description`。
  **不写 `value`、不改 `role`、不调用额外 `focus()`**；敏感值只显示“已隐藏”。
  Chrome AXTree 实测真实焦点由空名字变为 `textbox/用户名`、描述 `当前值：adminZ`，
  原生 value 仍为空，镜像节点仍不抢焦点。
- 敏感值在 ARIA 出口统一脱敏：textbox 只写“敏感内容已隐藏”，范围型角色不写
  `aria-valuenow`；焦点代理先判 `sensitive`、不读取 text/数值。验收页 `pass-in`
  使用真实密码模式，Chrome 实测泄露计数 0，AX 镜像/焦点描述均为占位文本。
- `TextArea` 新增 `password(bool)` / `set_password(bool)`：正文和 IME 预编辑串
  逐码点画 `*`，`Semantics::value` / `state("text")` 同步打码并置 `sensitive`；
  软换行、光标、选区与点击命中统一按 `*` 宽度计算。新增 6 条控件测试。
- 验收页再放一个多行 `TextArea::password(true)`（已知明文两行）。Chrome 实测
  `secret-note=textbox/敏感备注 sensitive=True mirrorValue='敏感内容已隐藏'
  leak=0 AX='敏感内容已隐藏'`；单行与多行明文都没有进入隐藏 DOM / AXTree。
- 新增 Web Tab / Shift+Tab 焦点遍历验收：真实 Chrome 中
  `user-in → pass-in → port-in → secret-note → Shift+Tab → port-in`，每步
  `activeElement=y901-ime`、ARIA 镜像只有唯一焦点，IME 代理和 Chrome AX 焦点同步；
  单/多行敏感值只报“敏感内容已隐藏”。
- 新增 Web 表格方向键验收：表格补可访问名称“连接历史”；焦点代理解析
  `aria-activedescendant`，在 `aria-description` 报“表格；当前单元格：…”。
  真实 Chrome 的 Tab 路径到 `history` 后验证
  `ArrowRight / ArrowDown / Home / End` 的活动格序列 `r0c0 → r0c1 → r1c1 → r0c1 → r2c1`；
  ARIA 镜像、IME 代理与 Chrome AX `activedescendant` 每步同步。
- 新增 Web TreeView / ListView 验收：`ListView` 支持 `.row_labeler(...)`，可见项输出
  `posinset/setsize`；`TreeView` 输出 `aria-selected` 且两者无选中时不生成悬空活动项。
  `www/collections.html` + CDP `collections` 模式验证 TreeView 展开/折叠与
  `↑/↓/→/←/Home/End`、ListView `↑/↓/Home/End`，每步确认真实焦点在 `y901-ime`、
  镜像仅一个焦点、IME 代理报“当前树节点/当前列表项”，AX 目标角色分别为
  `treeitem` / `listitem`。
- 新增 Web Tabs 验收：标签栏支持显式可访问名称，方向键 `←/→` 与
  `Home/End` 都移动选区；选区变化返回 `Redraw`，修复“内部 `Cell` 已变但 Web 因无脏区
  不推帧、ARIA 镜像停在旧页签”的真实浏览器缺陷。`www/tabs.html` + CDP `tabs` 模式验证
  `tablist` / `tab`、活动后代、左右循环、`Home/End`，以及 IME 代理
  “标签栏；当前标签页：…”与 Chrome AX `activedescendant` 同步。
- `UiTree::push_popup` 打开浮层后自动把焦点交给其中第一个可聚焦控件；键盘 / 文本 /
  动作事件现在路由到浮层内持有焦点的控件，浮层指针事件统一走 `finish_dispatch`，
  不再丢关闭请求、焦点请求与命令。
- ComboBox 弹层声明 `listbox`，每个选项导出 `option` 虚拟子节点并报告
  `active_descendant` / `selected` / `highlighted`；MenuBar 菜单标题导出 `menuitem`。
  AccessKit / ARIA 映射同步补齐 `ListBox` / `ListBoxOption` / `listbox` / `option`。
- 修复 ComboBox 键盘选中不回写：弹层关闭恢复焦点时，`Focus(true)` 立即吸收共享选中值
  并发出命令，不再依赖 Web rAF 不会广播的 `Tick`。回归测试覆盖“不手动 Tick 也能得到
  `selected_index=2` 与恰好一条 `index:2` 命令”。
- Menu 的 Enter 改为 `commit_selection()`（回调、命令、关浮层一次完成）；新增
  `www/composites.html` + `y901_start_composites()` + CDP `composites` 模式，
  `scripts/web-smoke.ps1` 扩展为全量真实 Chrome smoke。
- Dialog 打开时自身进入焦点路径；方向键在按钮间循环，Enter/Space 提交，
  Escape 关闭但不误发按钮命令。`Semantics::modal` 同步到 ARIA `aria-modal` 与
  AccessKit `modal`；按钮导出为 `dlg#buttonN` 虚拟子节点并用
  `active_descendant` 标记当前项。Web 后端实测“对话框；当前按钮：确定/取消”
  与 Chrome AX 的 `button` 目标一致。
- 修复 Web 右键菜单打开即关闭：`contextmenu` 监听器不再在浏览器已投递
  `pointerdown/pointerup` 后重复合成右鼠标按下/释放。修复关闭浮层后
  `tree.focus()` 指向已卸载节点：`restore_focus` 现在可回到普通树节点或另一个
  仍在的浮层，否则显式清空焦点。新增 `www/overlays.html` + `y901_start_overlays()`
  + CDP `overlays` 模式，覆盖右键菜单与 Dialog 的 Enter/Esc/焦点陷阱。
- 修复 `UiTree::set_focus` 不标脏的框架缺陷：焦点实际变化后必须同时 `invalidate`
  旧节点与新节点。此前 Web 会因 Tab 遍历没有其它脏区来源而整帧 `Skipped`，
  像素焦点与 ARIA 镜像都停旧；新增 `focus_tab` 回归测试锁定。
- ARIA 镜像节点现在都有稳定、HTML 安全的 DOM `id`（`dom_id()` 对空格/`#`/中文做单射编码），
  并映射 `aria-activedescendant` / `aria-labelledby` / `aria-describedby`；悬空引用省略。
  Chrome 实测 42 个节点、42 个唯一 id，表格活动格指向
  `y901-a11y-history_u23_r0c0` 且目标在镜像容器内；Chrome AXTree 把它识别为
  `idref` 关系，目标角色 `cell`。真实点击“保存”后 AX 焦点为 `button/保存`，
  描述含“按钮”，IME 桥原生 value 仍为空。
- 交互 e2e 抓到并修复两个只在浏览器出现的缺陷：
  `putImageData` 脏区重载漏 `dx/dy`（首次局部刷新 TypeError），
  以及 `TextBuffer` 使用 `std::time::Instant::now()`（wasm 直接 panic）；
  后者改为 `web_time::Instant`。
- 验证（该轮当时）：`cargo test --workspace` **1546 passed** / 0 failed / 71 ignored / 225 targets；
  include-ignored **1617 passed**；`combo_box` 10/10；`menu_bar` 6/6；`focus_tab` 3/3；
  `tabs` 6/6；`y901-backend-web` 的 `a11y` feature 81 单测 + 6 binding golden 全绿；
  新 `dialog_keyboard` 4/4；workspace check/clippy 通过；wasm32 检查、重建与完整
  全量真实 Chrome smoke
  （渲染 / HiDPI / ResizeObserver / 剪贴板 / 真实 Ctrl+C/V / 单双指触摸 /
  真实交互 / ARIA AXTree / Tab 遍历 /
  表格与 TreeView/ListView/Tabs/ComboBox/MenuBar/ContextMenu/Dialog 键盘与焦点）通过。
- 公开事件 API 有破坏性变化（`RawEvent::KeyUp`、`KeyDown.repeat`、`FileDrop.files`）。
  `0.7.0` 尚未发布，这些变化并入同一破坏窗口；发布前必须重跑 semver 检查并更新发布说明。
- **动作映射约定**：AccessKit 没有 Toggle/Select 动作，`toggle` / `select` /
  `dismiss` / `close` 在语义层仍折叠成 `Click`。本轮已让 Checkbox / Switch 响应
  `click`、RadioGroup 用虚拟 radio 子节点回派 `select`；新增控件若只声明语义动作
  而不在 `a11y_virtual_event` / `click` 分支接线，读屏器仍会无效果。详见
  `docs/STATUS.md` 的“续四十七”与“续六十六”两节。

---

## 2. 历史轮次（2026-11-30）到底做了什么

按提交倒序。每条都写了「为什么」和「证据在哪」，因为这些是接手后最容易被误改的东西。

### `c1b7306` Linux 验收在 Windows 上一条命令跑完
- 新增 `scripts/wsl-linux-verify.ps1`：在 WSL 里跑 `scripts/linux-verify.sh`，日志写进
  `docs/evidence/cross-platform/linux-verify-<日期>.log`（**正是 `check-release-readiness.ps1` 认的命名**）。
- 删掉 `scripts/wsl-x11-count.sh`（写死 `DISPLAY=:99`，本机已失效，曾导致 `real_window` 12 条假失败）。
- 当时实测 9 步全 EXIT_0；当前已扩为 11 步，见 §4。

### `162accb` Linux 侧补上「把文件拖进窗口」（XDND 接收端）
- 新增 `crates/y901-backend-x11/src/xdnd.rs`（协议层：原子名、`parse_uri_list`、`percent_decode`、
  `XdndStatus`/`XdndFinished` 的 32 字节构造、`XdndEnter` 解析）。
- `window.rs`：启动时 intern 11 个原子 + 写 `XdndAware = 5`；四步状态机（Enter/Position/Drop/SelectionNotify）；
  推 `RawEvent::FileDrop`（落点用最后一次 Motion 的**客户区**坐标）。
- **顺带修掉一个会关窗的严重误判**：旧代码「任何 ClientMessage 都当关窗」，而 `XdndEnter` 也是 ClientMessage。
- `decode.rs` 新增 `SelectionNotify` 变体（事件码 31）。
- **注意**：某源的协议版本 < 5 时不发 `XdndFinished`（v5 才有的回执）。

### `8c2adf7` Web 剪贴板接通（原来是 no-op 占位）
- 新增 `crates/y901-backend-web/src/web_clipboard.rs`：thread-local 缓存 + 同步写。
- **时序是整个设计的关键**（写在模块文档里，别「优化」掉）：
  - 读 Ctrl+V：`paste` 事件在 `keydown` 默认动作里触发，**早于**框架把 `KeyDown` 排到下一帧派发 ⇒ 控件读缓存时内容已就位；
  - 写 Ctrl+C：`copy` 事件**早于**控件执行（那时它还没有选区文本）⇒ 必须在 `set_text` 里用
    临时 `input` + `select()` + `execCommand("copy")` **当场同步写**，失败回退 `writeText`。
- `y901-shell` 的 wasm 分支 `WasmClipboard` 把它接成 `Clipboard` trait；`wasm_entry.rs` 加了
  `y901_clipboard_probe()`（验收探针，不是业务 API）。

### `7e62f43` Web 首次端到端（真浏览器）
- 新增 `scripts/web-smoke.ps1` + `scripts/png-stats.py` + `www/smoke.html`。
- 三条断言：主页面 **PAINTED**（800×600 非背景像素 100%）、HiDPI（CSS 400×300 + dpr=2 → `canvas=800x600`）、
  剪贴板链路（合成 `paste` → 探针回读 `PASTED-8731`）。
- **做过反证**：把页面换成无 canvas 的空白页 → `VERDICT: BLANK` + EXIT 1。

### `7884d34` Web 后端三件「能感觉到」的事
- **指针捕获**：`mouse*` → Pointer Events + `setPointerCapture`（拖出画布仍收 move/up）；
  `pointercancel` 补一个 `MouseUp`（触摸被系统手势抢走时浏览器不发 `pointerup`）。
- **HiDPI**：读真实 `devicePixelRatio`；`canvas.width = CSS × dpr`，布局用设备像素，
  `soft.set_dpi_scale(dpr)`，指针/滚轮坐标 × dpr（`keys::pointer_pos`，含越界钳制）。
- **两级缓存上屏**（`present.rs` 重写）：Rust 侧 `Present::last` 逐像素比较出**真实脏窗口**；
  浏览器侧持久 `ImageData` 前缓冲只改脏窗口；静态界面 `UploadPlan::Skip`（零跨界调用）；
  脏面积 > 60% 或块数 > 16 退回整帧。
  **为什么用像素比较而不信 `UiTree` 脏区**：脏区是「组件声明自己变了」的意图，漏标一次就把旧像素永久留在屏幕上。

### `93cf8c9` / `b959ca6` / `286e663`（更早）
- Web 壳页面可用、绑定 getter 修正、`font_m3_prefetch` 时敏测试改成确定性断言；
- Linux 验收 9 → 10 步（整 workspace clippy）；Web 门禁加 wasm 编译 + 体积预算；
- 双平台路线图 `docs/PLAN_T2_T3_2026-11-30.md`。

---

## 3. 能力现状（诚实分级）

「✅ 已验证」= 有自动化断言或真环境实测；「🟡 写了没验」= 代码在但没端到端跑过；「❌ 缺」= 真没有。

| 能力 | T0 Windows | T1 macOS | T2 Linux/X11 | T3 Web | T4 HarmonyOS |
|---|---|---|---|---|---|
| 窗口 / 事件 / 渲染 | ✅ | ❌ 未开始 | ✅（Xvfb + 真窗口用例） | ✅（真 Chrome；可选 WebGL2 纹理上屏，默认 2D） | ❌ 未开始 |
| IME（中文） | ✅ | ❌ | ✅（IBus，非真机手验） | 🟡（CDP 组字 e2e 已过；OS 输入法与候选窗待手验） | ❌ |
| DPI / HiDPI | ✅ | — | ✅（XSettings/XRandR） | ✅（本机 dpr=2 实测） | — |
| 剪贴板 | ✅ | ❌ | ✅ | ✅（paste 事件 + execCommand；真实 Ctrl+C/V 双向回环已验，Firefox/权限场景待手验） | ❌ |
| 文件拖放 | ✅ `WM_DROPFILES` | ❌ | ✅ XDND 四步链路（Enter/Position/Drop/SelectionNotify）+ `XdndLeave` 真窗口集成测试 | ✅ 元数据 e2e（name/size/MIME；浏览器不提供绝对路径） | ❌ |
| 按键释放 / 长按重复 | ✅ `WM_KEYUP` + bit 30 | ❌ | ✅ `KeyRelease` + pressed bitmap / 真实释放时间识别 repeat | ✅ `keyup` + `KeyboardEvent.repeat` | ❌ |
| 多窗口 | ✅ `run_many` | ❌ | ✅ `run_many` | ❌ 单 canvas | ❌ |
| 无障碍 | ✅ UIA + 实机 NVDA 回环/ASR | ❌ | 🟡 AT-SPI（机器可验，**真人听读屏器仍缺**） | 🟡 ARIA 镜像 + 只读焦点代理 + Tab/Shift+Tab 与表格 / TreeView / ListView / Tabs / ComboBox / MenuBar 键盘遍历 + 单/多行敏感值脱敏已过 AXTree；真人读屏器 / 可编辑镜像 / 完整角色替换未做 | ❌ |
| 弹窗（独立 OS 窗口） | ❌ | ❌ | ❌ | ❌ | ❌ |

> **重要更正**（本轮发现并写进 PLAN）：弹窗被裁**不是 X11 单独缺** —— `y901-backend-win32`
> 源码里 popup 零命中，**三个后端都没有独立弹窗**。这是框架级缺口（每个弹窗要独立窗口 +
> 事件路由 + 焦点语义），别按「平台 bug」去修。

---

## 4. 怎么验证（四条命令，全部可本机跑）

```powershell
# ① Windows 门禁（~8 分钟；无 GPU 时加 -SkipGpu）
powershell -File scripts/gate.ps1                       # 期望 GATE EXIT=0

# ② Linux 验收（在 WSL 里，需要 xvfb；默认 11 步 X11/AT-SPI/clippy）
powershell -File scripts/wsl-linux-verify.ps1           # 期望 11 步全 EXIT_0 + LINUX VERIFY: OK
powershell -File scripts/wsl-linux-verify.ps1 -Full -IsolatedTarget  # 全量含 ui/widgets/workspace，重写 linux-numbers.txt

# ③ Web 端到端（真 Chrome 无头；需要 www/pkg 与 Node >= 22；当前 17 步）
powershell -File scripts/web-smoke.ps1                  # 期望全量 PASS：Fullscreen + WebGL2/2D 对拍 + 原有交互/ARIA/集合/浮层

# ④ 发布就绪
powershell -File scripts/check-release-readiness.ps1    # 期望自动项全 PASS；BLOCKED 只剩人/凭据/工作树项
```

重出 `www/pkg`（改动 wasm 侧代码之后必须跑，否则画布还是旧逻辑）：

```powershell
powershell -File scripts/web-build.ps1     # 构建 shell wasm + wasm-bindgen -> www/pkg
```

---

## 5. 欠账与已收口记录（按价值排序）

### 5.1 XDND 四步链路的集成测试（✅ 已完成）
- `crates/y901-backend-x11/tests/real_window.rs` 已有假拖放源：扮演 selection owner，
  在真实 X server（Xvfb）上走完 `Enter → Position → Drop → SelectionNotify`，断言
  产生 `RawEvent::FileDrop`，并回写 `XdndFinished`。
- 同时覆盖 `XdndLeave` 与无关 ClientMessage 不关窗；只有
  `WM_PROTOCOLS + WM_DELETE_WINDOW` 才产生 Close。
- 证据：`docs/evidence/cross-platform/x11-real-window-2026-12-01.log`、
  `docs/evidence/cross-platform/x11-xdnd-2026-12-01.log`。
- 剩余缺口只有**真实桌面文件管理器**（Nautilus/Thunar）手验，不是协议链路缺口。

### 5.2 真机手验清单（需要一台真 Linux 桌面）
- X11 真机：窗口管理器下的拖放（从 Nautilus/Thunar 拖入）、多显示器、HiDPI 双屏、IBus/fcitx5 候选窗。
- Web 真机：缩放手势与移动端触摸惯性、操作系统中文输入法与候选窗，以及 Firefox /
  权限拒绝 / 非安全上下文。真实 Ctrl+C/V 已由 `scripts/web-smoke.ps1` 的 CDP 键盘
  序列覆盖（Y901 ↔ 外部输入框双向回环），双指同时按下也不会产生第二套主指针事件；
  基础单触摸 tap/drag、基础点击、可打印字符/Backspace、焦点隔离、IME 组字/提交
  已有机器验收；Tab/Shift+Tab、表格 / TreeView / ListView / Tabs / ComboBox /
  MenuBar 键盘路径也已有机器验收；Fullscreen API 的进入/退出已在无头 Chrome
  验证，但 Firefox、权限策略拒绝与非安全上下文仍待手验。
- 无障碍：真实 NVDA + 回环 + ASR 已覆盖交互控件；静态列表浏览模式、
  初始告警播报时序、人耳主观自然度仍未覆盖。

### 5.3 弹窗（框架级，独立立项）
独立 OS 窗口 + 事件路由 + 焦点/关闭语义 + 三端各自的实现（win32/`override-redirect`/`popup`）。

---

## 6. 雷区清单（按「踩过的次数」排序）

### 6.1 工具与脚本
| 雷 | 症状 | 正确做法 |
|---|---|---|
| **PowerShell 5.1 `-File` 按 ANSI 解码** | 含中文的 `.ps1` 报一堆**误导性**语法错（如「`&&` 不是语句分隔符」） | 脚本存 **UTF-8 with BOM**（`web-build.ps1` / `web-smoke.ps1` / `wsl-linux-verify.ps1` 都是） |
| **`io.open(p,'w')` 立刻截断** | 后续校验抛异常 → 文件变 **0 字节**（STATUS.md、web-smoke.ps1 各一次） | 先写临时文件再 `os.replace`；或 `git checkout --` 恢复后重来 |
| `wsl -e bash -lc "..."` 吃引号 | 命令被截断，只输出 `---` | 用**单引号**包，或写 `.sh` 文件再 `wsl -e bash <file>`（`wsl-linux-verify.ps1` 采用后者） |
| `cargo` 输出走 stderr + `$ErrorActionPreference='Stop'` | 明明成功却抛 `NativeCommandError` | 临时 `$ErrorActionPreference='Continue'` 再查 `$LASTEXITCODE`（`gate.ps1` 顶部有注释） |
| WSL 与 Windows **共用** `F:\Y901\target` | 两侧同时 cargo 抢锁 | 别并行；脚本已先检查 `cargo/rustc` 进程 |
| `xvfb-run -a` 是硬要求 | 用 WSLg `DISPLAY=:0` → `CreateWindow BadValue`，**不稳定假失败** | 一律 `xvfb-run -a` |
| `/mnt/f` 是 9p | 编译偏慢（增量 3–7s） | 可 `-IsolatedTarget`（WSL 本地 target） |

### 6.2 代码与本仓约定
| 雷 | 说明 |
|---|---|
| **改 `#[test]` 数量必须同步文档数字** | `scripts/sync-doc-numbers.ps1`（无参=实测并重写 `numbers.txt` + 文档；`-Check`=只校验）。漏了门禁会红，且报错看着像「文档没同步」 |
| **改测试名/增删测试文件必须刷 inventory** | `powershell -File scripts/check-test-inventory.ps1 -Update`（逐名比对，不是只比总数） |
| **改手指定的 JS 绑定必须同步 golden** | `crates/y901-backend-web/tests/bindings_golden.rs` 锁 93 个 `js_name` 与 getter/setter/structural 计数；改了要手工更新（**这就是审阅点**） |
| wasm-bindgen 外部类型**不实现 `Clone`** | `state.canvas.clone()` 会沿 `Deref` 退化成 `JsValue`（运行时找不到方法）。持有 `JsValue`，用时 `unchecked_ref::<T>()` |
| **`--dump-dom` 不推进渲染帧** | Chrome 的 dump-dom + virtual-time 下 rAF 与 `ResizeObserver` 都不投递（最小页面实测 `n=0`）。动态尺寸验收必须用真实时间 CDP 探针 |
| `www/pkg` 是**构建产物**（gitignore） | 改 wasm 侧任何代码后跑 `scripts/web-build.ps1`，否则页面还是旧逻辑 |
| 页面 `?v=` 缓存参数 | `www/index.html` 里两处（js + wasm）都要改，否则浏览器用缓存 |
| Web 渲染策略是「整树重绘 + 局部上屏」 | 不要以为 `present` 的局部上传等于「局部渲染」；`render()` 仍 `soft.clear()` + `invalidate_all()` |
| 剪贴板/指针的**时序假设** | 两处都依赖「DOM 事件早于下一帧派发」，改事件循环/改成同步派发会破坏它们（模块文档有完整时序说明） |
| **`putImageData` 脏区重载是 7 个实参** | `(imageData, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH)`。漏掉 `dx/dy` 时 native 编译与首次整帧上传都正常，浏览器第一次局部刷新才报 `Overload resolution failed`；golden 已锁定 |
| **wasm 可达代码禁用 `std::time::Instant::now()`** | `wasm32-unknown-unknown` 会 panic `time not implemented on this platform`；统一用 `web_time::Instant`。宿主单测发现不了，必须靠 wasm/浏览器 e2e |
| **`sync-doc-numbers.ps1` 只同步当前计数，不动历史行** | 带 `Linux` / `历史` / `旧口径` / `当轮` / `<!-- counts-exempt -->` 的行会跳过自动改写；历史数字必须由人保留并加豁免标记，完整 sync 不会再把历史行改成当前值 |
| **行内键值已纳入校验** | `passed=` / `ignored=` / `targets=` / `include_ignored=` 的 `key=N` 形式由 `$inlineFields` 统一检查与改写；新增字段只需在表里加一行，避免“换个写法就漏检” |

---

## 7. 关键文件地图

| 关心的事 | 去哪里看 |
|---|---|
| 全部状态与历史决策 | `docs/STATUS.md`（**倒序**，最新在最上；本轮是「续六十七~七十」） |
| 双平台路线图 | `docs/PLAN_T2_T3_2026-11-30.md` |
| Web 后端设计与限制 | `docs/WASM.md`（D1–D6 决策、§3.3 尺寸监听、§3.6 剪贴板、§4 已知限制） |
| 五平台角色与约束 | `docs/PLATFORMS.md`、`docs/CROSS_PLATFORM_PLAN.md` |
| 数字权威 | `docs/evidence/numbers.txt`（Windows）、`linux-numbers.txt`（Linux 计数） |
| 本轮所有新增证据 | `docs/evidence/cross-platform/`：`web-smoke-2026-12-01-fullscreen.log`、`web-smoke-2026-12-01-full.log`、`x11-real-window-2026-12-01.log`、`x11-xdnd-2026-12-01.log`、`linux-verify-2026-12-01.log`、`linux-manual-probe-xvfb-2026-12-01.log/.png`、`a11y-uia-windows-2026-12-01-action-smoke.log`、`a11y-nvda-windows-2026-12-01.log`、`a11y-nvda-audio-windows-2026-12-01.log` |
| NVDA 实机音频验收 | `scripts/nvda-a11y-audio-smoke.ps1`（UIA + NVDA + 回环 + 可选 Whisper）；WAV/ASR JSON 在 `target/`，不提交 |
| Web smoke 的 CDP 探针 | `scripts/web-cdp-probe.mjs`（Node 22+ 内置 WebSocket；`title` / `interaction` / `webgl` / `fullscreen` / `focus` / `touch` / `ime` / `keys` / `drop` / `a11y` / `tab` / `table` / `collections` / `tabs` / `composites` / `overlays` 模式） |
| X11 拖放 | `crates/y901-backend-x11/src/xdnd.rs` + `window.rs` 的 `handle_xdnd` |
| Web 上屏 | `crates/y901-backend-web/src/present.rs`（两级缓存 + `damage_rects`）；`src/webgl.rs`（可选 WebGL2 纹理路径） |
| Web 剪贴板 | `crates/y901-backend-web/src/web_clipboard.rs` + `y901-shell/src/clipboard.rs` 的 wasm 分支；wasm 演示页通过 `WidgetClipboard::system()` 注入 |
| Web 真实交互 e2e | `www/interaction.html` + `y901_tree_probe()` / `y901_text_input_probe()` / `y901_event_probe()` / `y901_clipboard_probe()` + CDP `interaction` / `focus` / `touch` / `ime` / `keys` / `drop` 模式；`www/webgl.html` + `y901_renderer_probe()` + CDP `webgl` 模式 |
| 门禁各步 | `scripts/gate.ps1`（每步都有「为什么加这一步」的注释） |

---

## 8. 接手第一小时建议（按顺序）

1. `git status` + `git log --oneline -8`：确认工作树状态、看清最近 8 个提交。
2. `powershell -File scripts/gate.ps1`：确认你拿到的基线是绿的（~8 分钟，先跑起来）。
3. 读 `docs/STATUS.md` 最新四节（续六十九~七十二）+ 本文档 §3 能力表。
4. `powershell -File scripts/wsl-linux-verify.ps1`：确认 Linux 侧也能跑（默认 11 步）。
5. 挑 §5 里一项开工；`0.7.1` 已发布，下一轮修复按新版本号推进。

---

## 9. 发布状态（`0.7.1`）

`0.7.1` 已于 **2026-12-01** 发布；这是修复 crates.io README 相对链接 404 的
文档补丁版，无 Rust API 变更。发布提交 `1da66ac` 已推送，GitHub CI run
`46656271236` 全部成功。12 个 crate 均未 yank，tag `v0.7.1` 已推送，
GitHub Release 已创建，`check-consumer.ps1 -Version 0.7.1` 从 registry 拉包编译通过。
`人耳主观听感` 仍明确记为 SKIP，不冒充 PASS：

| 项 | 状态 | 需要什么 / 证据 |
|---|---|---|
| crates.io 凭据 | **PASS** | `cargo login` 已保存 |
| tag `v0.7.1` | **PASS** | annotated tag 已推送，指向 `1da66ac` |
| crates.io 上的 `0.7.1` | **PASS** | 12 个 crate 均返回 `0.7.1` 且 `yanked=false` |
| 下游 consumer | **PASS** | `check-consumer.ps1 -Version 0.7.1` 编译通过 |
| crates.io README 链接 | **PASS** | 中文说明指向 `blob/main/README.zh-CN.md`，不再落到 `crates/` 下 |
| 实机 NVDA 播报 | **PASS** | 真实进程 + 默认扬声器回环 + ASR，见 `a11y-nvda-audio-windows-2026-12-01.log` |
| 人耳主观听感 | **SKIP** | ASR 不能替代人耳对重音、停顿、自然度的判断 |

发布记录见 `docs/CRATES_IO.md`；`0.7.1` 修复说明见 `docs/RELEASE_NOTES_v0.7.1.md`；
GitHub Release：<https://github.com/901548/y901/releases/tag/v0.7.1>。
