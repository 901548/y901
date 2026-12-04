# 交接文档（HANDOFF）

> 最后更新：**2026-12-04（Asia/Shanghai）** · `0.10.0` 已发布到 crates.io，release commit、tag 与 `main` 已推送
> 交接人：上一轮 agent · 交接对象：接手的你
> **这份文档是唯一入口**：读完它 + 跑完 §4 的前四条命令（第⑤条跨浏览器为可选），
> 你就掌握了全部当前情况。

---

## 1. 一页速览（数字都是实测，不是声称）

| 项 | 当前值 | 证据 |
|---|---|---|
| 版本 | **`0.10.0` 已发布**（crates.io 12/12、tag `v0.10.0`、release commit `93b8f61`、tag object `165790dd`）；`0.9.0` 是上一版，12 个 crate 均未 yank | `Cargo.toml`、`Cargo.lock`、crates.io API |
| 发布证据 | `PUBLISH: OK（0.10.0）`；12/12 crate 均为 `max_version=0.10.0` / `yanked=false`；GitHub Release 已创建；外部 consumer 编译通过；docs.rs 文档可用 | `docs/evidence/publish-v0.10.0-2026-12-04.log`、`docs/evidence/crates-io-v0.10.0-2026-12-04.log`、`docs/evidence/github-release-v0.10.0-2026-12-04.log`、`docs/evidence/downstream-consumer-v0.10.0-2026-12-04.log`、`docs/evidence/docsrs-v0.10.0-2026-12-04.log` |
| Windows 测试 | **1727 passed / 0 failed / 77 ignored / 231 targets**；inventory **208 binaries / 1797 tests** | `docs/evidence/numbers.txt`、`docs/evidence/test-inventory.txt`（2026-12-04 sync 实测） |
| `--include-ignored` 全量 | **1804 passed / 0 failed** | `docs/evidence/numbers.txt`（2026-12-04 sync 实测） |
| Linux（X11 真 X 服务器 + workspace clippy） | **11 步全 EXIT_0**（real_window **25+2 ignored**，含指针与键盘抓取；全量 **1687 passed / 40 ignored / 231 targets**；golden **37** / AT-SPI **63+1 doctest** / X11 GPU **4/4** / protocol-resize **10/10**） | `docs/evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log`、`linux-x11-native-popup-keyboard-2026-12-04.log` |
| Web 跨浏览器 | **Firefox 159.0 与 WebKit 27.2 均 PASS**：真实交互、Tab/ARIA、ARIA 节点激活、Fullscreen、多实例，以及当前 WebGL2 实例化场景（157 实例 / 1 批次、空闲零 GPU 提交、丢失/恢复后重新进入场景）；WebKit 仅“框架写系统剪贴板”明确 SKIP（MiniBrowser，不是 Safari；无手势拒绝仅 Chrome/CDP 覆盖） | `docs/evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log` |
| Web 完整 Chrome smoke | **21 步 PASS + 多纹理批次专项**（含高频 pointermove 48→1、同帧 wheel 32→1、脏区增量 BGRA→RGBA 转换、Web 局部光栅化、Web Tick 心跳 / Spinner-Skeleton 像素变化、ARIA 节点委托 click 激活真实控件、treeitem 默认激活直接展开/折叠且不抢 IME 焦点、开发者统一调试快照 / 按需帧统计 / 语义树标签与查询 API / 显式 action 派发与非法拒绝、trace 清空、Tabs `select(index)` 与 ContextMenu / Overlay 带参 action、非安全上下文剪贴板降级、CDP 权限拒绝、多实例、Fullscreen、WebGL2 场景与有界像素对拍；`webgl-batches.html` 实测 5 批次 / 74 绘制） | `docs/evidence/cross-platform/web-smoke-form-field-nested-2026-12-04.log` |
| 门禁 `scripts/gate.ps1` | **EXIT 0 / GATE OK**（fmt / 计数 / inventory / clippy / 像素哈希 / wasm 体积 / rustdoc / doc 数字；audit 在线刷新成功（`stale=False`），0 漏洞，7 条允许的 warning：6 条 unmaintained + `pin-project-lite` yanked） | `docs/evidence/gate-v0.10.0-form-field-nested-2026-12-04.log` |
| wasm release 体积 | **499,390 B**（`y901-backend-web` 门禁产物；预算 1,048,576 B，基线 489,759 B。工作树 `www/pkg` bundle 为 810,462 B，`pkg-a11y` 为 1,011,638 B，`pkg-webgl` 为 905,387 B，均不是同一预算口径） | gate 的 wasm 步骤 / `scripts/web-build.ps1` |
| 像素哈希 | `0xF7455CCE7781A864` @ `400x220`（**未变**） | `docs/evidence/hash-baseline.txt` |
| 发布结果 | **`0.10.0` 已发布**（release commit `93b8f61`，tag `v0.10.0`，12/12 crate 在 crates.io 为 `0.10.0` 且未 yank；[GitHub Release](https://github.com/901548/y901/releases/tag/v0.10.0)）；发布前自动项全 PASS；下游 consumer 与 docs.rs 验证通过 | `docs/evidence/publish-v0.10.0-2026-12-04.log`、`docs/evidence/crates-io-v0.10.0-2026-12-04.log`、`docs/evidence/github-release-v0.10.0-2026-12-04.log`、`docs/evidence/downstream-consumer-v0.10.0-2026-12-04.log`、`docs/evidence/docsrs-v0.10.0-2026-12-04.log`、`docs/evidence/release-readiness-v0.10.0-form-field-nested-2026-12-04.log` |
| `0.10.0` 发布执行 | **已完成**：工作区提交、annotated tag、crates.io 上传、下游 consumer 与 docs.rs 验证均完成 | `93b8f61`、`v0.10.0`、上述发布证据 |
| 打包检查 | **12/12 crate 可打包**；`y901-extras` 19 files / 185.8 KiB（压缩 57.5 KiB） | `docs/evidence/packaging-tree-aria-final-2026-12-03.log` |
| 事件派发分配 | 键盘 / 悬停 / 空白处 / 有焦点 MouseMove 均 **0.00 次/事件**（100 节点树，1000 次） | `docs/evidence/perf-dispatch-alloc-zero-2026-12-02.log`（814 B） |
| 光标命中 | 10k 叶子 `cursor_at` **6.7µs avg / 6.5µs p50 / 7.1µs p95**（优化前 39.0µs）；浮层遮挡与祖先链回归通过 | `docs/evidence/perf-cursor-popup-chain-2026-12-02.log`（460 B） |
| TextArea 大文档 | 20k 逻辑行 / 60,001 可视行，全量重排三轮中位数 **4.3653ms**（首轮 6.5257ms，再降 33.1%）；行定位 16–18ns | `docs/evidence/perf-textarea-large-document-final2-2026-12-03.log` |
| 软渲染文字 | sized 整屏：无裁剪 **1.362ms → 0.920ms（−32.5%）**，带裁剪 **1.365ms → 0.924ms（−32.3%）**；shaped **32.880ms → 1.044ms（−96.8%，31.5×）** / **33.525ms → 1.051ms（−96.9%，31.9×）**；单次 shaped 度量 **0.259ms → 0.067µs（约 3,800×）** | `docs/evidence/perf-soft-text-glyphcache-2026-12-03-run1..5.log`、`perf-shaped-text-glyphcache-2026-12-03-run1..5.log`、`perf-shaped-measure-*-single-2026-12-03-runs.log` |
| Win32 原生弹层 | 实验性首切片：默认窗口内 Overlay 不变；最上层非模态越界浮层使用 owner-owned、不抢焦点、无重复无障碍 HWND 的独立表面，鼠标回灌同一棵树，失焦关闭，失败回退；开启动画一致，真实 `ComboBox` 越界项可点击回写 | `docs/evidence/native-popup-win32-2026-12-03.log` |
| X11 原生弹层 | 实验性：最上层非模态越界浮层使用独立 `override-redirect` 窗口、独立 X11 连接与软光栅器；打开后同时 `GrabPointer` + `GrabKeyboard`，弹层内外鼠标与按键都回灌同一棵树；按键复用主窗口 keymap / IME / repeat，弹层 Esc 不触发全屏退出；两路抓取冲突各自按 100ms→2s 退避重试、外部释放后自动恢复，关闭时先释放键盘与指针；主窗口失焦关闭，失败回退窗口内 Overlay；仍无独立键盘焦点与独立无障碍窗口 | `docs/evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log`、`docs/evidence/cross-platform/linux-verify-listview-filter-2026-12-04.log` |
| 工作区 / 远端 | `0.10.0` 已提交为 release commit `93b8f61` 并推送 `origin/main`；annotated tag `v0.10.0` 已推送；发布后文档记录随本轮收尾提交 | `git log`、`git ls-remote` |

**一句话结论**：Web 现在已有真实鼠标点击、可打印字符、Backspace、焦点隔离、CDP
单/双指触摸指针、真实 Ctrl+C/V 双向剪贴板回环、IME 组字/提交、
`keydown/repeat/keyup`、文件拖放元数据、隐藏 ARIA 镜像的 Chrome AXTree
验收，以及不碰原生 value/role 的 IME 焦点代理；镜像节点还支持由容器委托
`click` 激活对应的真实控件，`treeitem` 在一次默认激活中额外完成
`expand` / `collapse`（其他角色不会二次切换），三浏览器均验证命令只发一次且
焦点仍留在 IME 桥；语义树 action 在派发前按 `ActionSpec` 校验参数，缺参或错类型
不会产生命令。桌面三端的按键释放/长按语义也已贯通。
`TextInput` 与 `TextArea` 都有真实的密码模式，隐藏 DOM / AXTree 验收覆盖单行与
多行敏感值；Tab / Shift+Tab 已在真实 Chrome 中完成框架内焦点遍历验收。
表格、TreeView、ListView、Tabs、ComboBox、MenuBar 与 ContextMenu / Dialog 的
方向键 / Enter / Esc 路径也已验证活动项、焦点代理、状态行与 AX 关系同步。
完整 workspace 与全量真实 Chrome smoke 均绿（含 Fullscreen API、可选 WebGL2
实例化场景、空闲零 GPU 提交、`WEBGL_lose_context` 丢失/恢复），
Firefox / WebKit 的可选 Playwright 矩阵也已跑通真实输入、Tab/ARIA、多实例与
WebGL2 恢复；WebKit 唯一明确 SKIP 是框架写系统剪贴板（Windows MiniBrowser 限制），
Web 已改为保留帧缓冲：局部脏区先清屏再只重绘相交节点，上屏前在 BGRA 上比较、
只转换并上传真实变化矩形（静态帧零绘制、零通道转换），
真实 Chrome 21 步 smoke 的 WebGL2/2D 截图改用有界像素比较（单通道容差 2、
显著差异 ≤3%），因为 GPU SDF/gamma 抗锯齿与 CPU 光栅存在合理边缘差异；
**v0.8 Web 改动已随 `0.8.0` 发布；12 个 crate 均未 yank，tag 与 GitHub Release
已推送，下游可从 crates.io 拉包编译**。
实机 NVDA 播报已从 `speech.speak` 日志推进到“默认扬声器回环 + ASR”；
人耳主观听感（重音/停顿/自然度）
不在本轮机器证据范围内，也没有被冒充为 PASS。

### 2026-12-04 v0.10.0 正式发布（已完成）

- release commit `93b8f61`；annotated tag `v0.10.0`（tag object
  `165790dd`）已推送。12/12 crate 按依赖顺序上传成功，crates.io API 复核均为
  `max_version=0.10.0` / `yanked=false`。
- 仓库外 consumer 从 crates.io 解析 `y901 = "0.10.0"` 并编译通过；
  docs.rs `0.10.0` 页面 HTTP 200。
- GitHub Release [v0.10.0](https://github.com/901548/y901/releases/tag/v0.10.0)
  已创建，`isDraft=false` / `isPrerelease=false`。
- 发布前最终门禁保持 `GATE OK`：Windows 1727 passed / 0 failed / 77 ignored /
  231 targets，clippy 0 warning，像素哈希 `0xF7455CCE7781A864` 未变，
  wasm **499,390 B**；Linux 11/11 步 `EXIT_0`；Web Chrome smoke 21/21 PASS。
- 证据：[publish-v0.10.0-2026-12-04.log](evidence/publish-v0.10.0-2026-12-04.log)、
  [crates-io-v0.10.0-2026-12-04.log](evidence/crates-io-v0.10.0-2026-12-04.log)、
  [github-release-v0.10.0-2026-12-04.log](evidence/github-release-v0.10.0-2026-12-04.log)、
  [downstream-consumer-v0.10.0-2026-12-04.log](evidence/downstream-consumer-v0.10.0-2026-12-04.log)、
  [docsrs-v0.10.0-2026-12-04.log](evidence/docsrs-v0.10.0-2026-12-04.log)。

### 2026-12-04 FormField 表单字段包装与穿透容器投影（工作树）

- 新增 `y901_widgets::FormField`：标签、帮助文字、错误文字、必填与无效态
  组合为一个通用包装控件；支持 DPI 缩放、窄宽度折行、动态错误显隐与运行时
  `set_label` / `set_help_text` / `set_error` / `clear_error` / `set_required` /
  `set_invalid`；
- 点击标签行聚焦第一个可聚焦后代（可穿过普通容器）；错误态使用错误色，
  必填星号与帮助/错误文字参与真实布局；
- `Semantics` 新增顶层 `required` / `invalid`，AccessKit 映射
  `set_required` / `set_invalid`，ARIA 输出 `aria-required` / `aria-invalid`；
  `hash_semantics`、订阅 patch 与 `snapshot_json()` 均已同步新字段；
- 新增 `Widget::decorate_child_semantics` 与 `decorate_descendant_semantics`：
  包装容器可把字段名、描述与校验状态投影到第一个可聚焦后代，可穿过 `Flex`
  等普通容器；子控件显式语义优先，`snapshot()` 与 `snapshot_json()` 共用
  同一份投影；
- `y901` 门面 prelude 已导出 `FormField`；新增可运行示例
  `cargo run -p y901-shell --example form_field`；
- 新增 8 条 FormField 集成测试（含两层 `Flex` 的 `snapshot()` / RPC 投影）、
  2 条无障碍 required/invalid 单测与 1 条 FormField doctest；新增 1 个测试目标；
- Windows 默认全量 **1727 passed / 0 failed / 77 ignored / 231 targets**，
  `--include-ignored` **1804 passed**；inventory **208 binaries / 1797 tests**。<!-- counts-exempt -->
  证据 [gate-v0.10.0-form-field-nested-2026-12-04.log](evidence/gate-v0.10.0-form-field-nested-2026-12-04.log)、
  [test-include-ignored-form-field-nested-2026-12-04.log](evidence/test-include-ignored-form-field-nested-2026-12-04.log)；
  inventory 见门禁的 test-inventory 步骤。
- Linux 完整 11 步验收全 `EXIT_0`：**1687 passed / 40 ignored / 231 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **63 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-form-field-nested-2026-12-04.log](evidence/cross-platform/linux-verify-form-field-nested-2026-12-04.log)。
- Web 真实 Chrome smoke **21 步 PASS**：ARIA 镜像 / 节点激活、Web Tick、WebGL2
  场景、剪贴板降级与开发者调试接口均通过；证据
  [web-smoke-form-field-nested-2026-12-04.log](evidence/cross-platform/web-smoke-form-field-nested-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / test / inventory / clippy 0 warning /
  像素哈希 `0xF7455CCE7781A864` / wasm **499,390 B** / rustdoc / doc 数字全部通过；
  audit 在线刷新成功（`stale=False`），0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-form-field-nested-2026-12-04.log](evidence/gate-v0.10.0-form-field-nested-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）与 Linux 证据新鲜度均通过；仅剩
  工作区提交、`v0.10.0` tag 与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-form-field-nested-2026-12-04.log](evidence/release-readiness-v0.10.0-form-field-nested-2026-12-04.log)。

### 2026-12-04 切换与选择控件统一变化事件（工作树）

- `Checkbox` / `Switch` 补齐 `.change_command(Command)`，`Switch` 新增
  `.on_change(fn(bool))`；鼠标、键盘与无障碍动作共用同一出口，命令参数为
  `bool`，长按不重复切换；
- `RadioGroup` / `Tabs` 补齐 `.change_command(Command)`，`Tabs` 新增
  `.on_change(fn(usize))`；鼠标、方向键、`Home` / `End` 与无障碍 `select`
  命令参数为 `{"index": usize}`，同值重选与越界动作静默；
- 构造器初始状态不通知；程序化 `select()` 只触发真实变化的回调，不产生输入
  命令；`Tabs::selection()` 保持只读观察约定，直接写 `Rc<Cell>` 会绕过通知；
- 新增 5 条单测，并扩展虚拟标签/单选项集成断言；
  `cargo test -p y901-widgets --lib` 为 **239 passed / 0 failed / 1 ignored**。<!-- counts-exempt -->
- Windows 全量 **1705 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1782 passed**；inventory **206 binaries / 1776 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1665 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-change-events-2026-12-04.log](evidence/cross-platform/linux-verify-change-events-2026-12-04.log)。<!-- counts-exempt -->
- Windows 完整门禁 `GATE OK`：fmt / test / inventory / clippy 0 warning /
  像素哈希 `0xF7455CCE7781A864` / wasm **499,390 B** / rustdoc / doc 数字全部通过；
  advisory 刷新失败后使用 0.6 天缓存库，0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-change-events-2026-12-04.log](evidence/gate-v0.10.0-change-events-2026-12-04.log)。
- Web 真实 Chrome smoke **21 步 PASS**：含 Tabs 键盘 / ARIA、ARIA 节点委托激活、
  焦点代理、Web Tick 与 WebGL2 场景恢复。证据
  [web-smoke-change-events-2026-12-04.log](evidence/cross-platform/web-smoke-change-events-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、`cargo semver-checks`
  （基线 `v0.9.0`）与 Linux 证据新鲜度均通过；仅剩工作区提交、`v0.10.0` tag
  与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-change-events-2026-12-04.log](evidence/release-readiness-v0.10.0-change-events-2026-12-04.log)。

### 2026-12-04 表单交互控件统一禁用态（工作树）

- `Checkbox` / `Switch` / `RadioGroup` / `Tabs` / `Slider` / `ComboBox`
  新增 `.disabled(bool)` 与 `Widget::is_disabled()`；
- 禁用节点退出 Tab / Shift+Tab；鼠标、滚轮、键盘、`KeyRepeat` 与无障碍
  `Action` 全部忽略，不触发回调或变化命令；
- 顶层语义保持可见并报告 `disabled=true`，`RadioGroup` / `Tabs` 的虚拟
  子项逐项报告禁用；渲染使用 `State::Disabled`；
- `Tabs` 仍处理 `Tick`，过渡动画不会被冻结；程序侧 `select()` /
  `set_value()` 仍可更新状态，便于应用回填或同步外部数据；
- 新增 11 条集成测试，覆盖语义、输入拒绝、Tab 跳过、虚拟子项、程序化更新、
  `Tabs` 动画与主题配色；`cargo test -p y901-widgets --test disabled_controls`
  为 **11 passed / 0 failed**。<!-- counts-exempt -->
- Windows 默认全量 **1716 passed / 0 failed / 77 ignored / 230 targets**，
  `--include-ignored` **1793 passed**；inventory **207 binaries / 1787 tests**。<!-- counts-exempt -->
  证据 [test-count-disabled-controls-2026-12-04.log](evidence/test-count-disabled-controls-2026-12-04.log)、
  [test-include-ignored-disabled-controls-2026-12-04.log](evidence/test-include-ignored-disabled-controls-2026-12-04.log)、
  [test-inventory-disabled-controls-2026-12-04.log](evidence/test-inventory-disabled-controls-2026-12-04.log)。
- Linux 完整 11 步验收全 `EXIT_0`：**1676 passed / 40 ignored / 230 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-disabled-controls-2026-12-04.log](evidence/cross-platform/linux-verify-disabled-controls-2026-12-04.log)。
- Web 真实 Chrome smoke **21 步 PASS**：禁用态回归覆盖的 Tab / ARIA 路径、Web Tick、
  WebGL2 场景、剪贴板降级与开发者调试接口均通过。证据
  [web-smoke-disabled-controls-2026-12-04.log](evidence/cross-platform/web-smoke-disabled-controls-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / test / inventory / clippy 0 warning /
  像素哈希 `0xF7455CCE7781A864` / wasm **499,390 B** / rustdoc / doc 数字全部通过；
  advisory 刷新失败后使用 0.6 天缓存库，0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-disabled-controls-2026-12-04.log](evidence/gate-v0.10.0-disabled-controls-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）与 Linux 证据新鲜度均通过；仅剩
  工作区提交、`v0.10.0` tag 与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-disabled-controls-2026-12-04.log](evidence/release-readiness-v0.10.0-disabled-controls-2026-12-04.log)。

### 2026-12-04 Slider 键盘与滚轮（工作树）

- `Slider` 默认步进从 `0.05` 调整为 `0.01`，新增 `.step(f32)`：只接受有限且
  大于 `0` 的值，非法值忽略，上限收敛为 `1.0`；
- 键盘支持 `←` / `↓` 减一步、`→` / `↑` 加一步，`Shift` 组合键按 ×10；
  `Home` / `End` 跳到两端，`PageDown` / `PageUp` 按 10% 移动；`Ctrl` / `Alt`
  组合键放行给应用；到达边界仍返回 `Handled`，避免焦点/事件漂移；
- 滚轮只在指针位于控件内且增量非零时处理，正值增加、负值减少；
  `Shift+滚轮` 与 `Shift+方向键` 一致；控件外、零增量与 `Ctrl` / `Alt`
  组合键放行，边界仍消费滚轮避免穿透页面；
- 语义树 `value_step` 直接使用 `.step()`，修复旧版“语义步进 0.01、键盘步进
  0.05”的不一致；`.on_change(fn(f32))` 只在值真正变化时触发，鼠标拖拽、
  键盘、滚轮、`set_value()` 与无障碍 `set_value` 动作共用同一出口；
- 新增 3 条单测；`cargo test -p y901-widgets --lib` 为
  **234 passed / 0 failed / 1 ignored**。<!-- counts-exempt -->
- Windows 全量 **1700 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1777 passed**。
- inventory **206 binaries / 1771 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1660 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-slider-input-2026-12-04.log](evidence/cross-platform/linux-verify-slider-input-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / inventory / clippy 0 warning / 像素哈希
  `0xF7455CCE7781A864` / wasm **499,390 B** / doc 数字 / audit 全部通过；证据
  [gate-v0.10.0-slider-input-2026-12-04.log](evidence/gate-v0.10.0-slider-input-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）均通过；仅剩工作区提交、`v0.10.0` tag
  与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-slider-input-2026-12-04.log](evidence/release-readiness-v0.10.0-slider-input-2026-12-04.log)。

### 2026-12-04 NumberInput 滚轮 + ComboBox 选中事件（工作树）

- `NumberInput` 补齐路线图承诺的滚轮步进：指针在输入框内且控件启用时，每个
  滚轮事件按方向步进一次，`Shift+滚轮` ×10；不要求先聚焦，也不把
  `delta=120` 当作 120 步。边界仍消费事件，避免滚动穿透页面；控件外、
  禁用与零增量放行。
- 滚轮复用 `nudge()`：编辑态先采纳缓冲再步进，`.on_change(fn(f64))` /
  `.change_command(Command)` 只收到最终值一次。
- `ComboBox` 新增 `.on_change(fn(usize))` / `.change_command(Command)`：
  弹层回传、键盘 `↑` / `↓`、无障碍 `select` 与鼠标选择共用一个选中出口；
  回调和命令各恰好一次，参数为 `{"index": usize}`。构造器预选与同值重选
  不通知；`.command()` 保留为兼容别名。
- 新增 5 条单测；`cargo test -p y901-widgets --lib` 为
  **231 passed / 0 failed / 1 ignored**，Windows 全量
  **1697 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1774 passed**，inventory **206 binaries / 1768 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1657 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-number-input-wheel-combo-events-2026-12-04.log](evidence/cross-platform/linux-verify-number-input-wheel-combo-events-2026-12-04.log)。

### 2026-12-04 NumberInput 已提交值事件（工作树）

- 新增 `.on_change(fn(f64))` / `.change_command(Command)`：只在已提交值真正变化时
  通知，覆盖 `Enter`、失焦提交、`↑` / `↓` 步进与 RPC `set_value` / `step`。
  普通键入、退格、`Esc` 与非法/空缓冲只改编辑缓冲，不会送出半成品数字。
- 新增 `.on_submit(fn(f64))` / `.submit_command(Command)`：`Enter` 确认时触发；
  有缓冲时必须合法，无缓冲时确认当前值；即使值没变也确认。失焦只提交值变化，
  不算显式提交；自动重复的
  `Enter` 被重复键规则吞掉。
- 原 `.command(Command)` 保留为 `.change_command()` 的兼容别名；命令参数统一为
  `{"value": f64}`。程序侧 `set_value()` 不触发回调/命令，RPC / 无障碍
  `set_value` 仍然通知。
- 修正步进粒度：一次 `↑` / `↓` 若先采纳编辑缓冲再步进，只通知最终值一次；
  旧路径可能先发中间值再发最终值。
- 新增 5 条单测，`cargo test -p y901-widgets --lib` 为
  **226 passed / 0 failed / 1 ignored**；Windows 全量为
  **1692 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1769 passed**，inventory **206 binaries / 1763 tests**。
- Linux 完整 11 步验收全 `EXIT_0`：**1652 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  workspace clippy 0 warning。证据
  [linux-verify-input-events-2026-12-04.log](evidence/cross-platform/linux-verify-input-events-2026-12-04.log)。

### 2026-12-04 TextInput / TextArea 变更与提交事件（工作树）

- 两个文本控件新增 `.on_change(fn(&str))` / `.change_command(Command)`：
  在事件处理完成后统一通知真实文本变化；覆盖键入、粘贴、剪切、退格/删除、
  撤销/重做、IME 提交、Tab 缩进、自动缩进与 RPC/无障碍写入。
- 新增 `.on_submit(fn(&str))` / `.submit_command(Command)`：
  `TextInput` 按 `Enter` 提交且不插入换行；`TextArea` 按 `Ctrl+Enter` 提交，
  普通 `Enter` 仍插入换行；自动重复的提交键被重复键规则吞掉。
- 命令参数统一为 `{"text", "len", "cursor", "anchor"}`，应用可在
  `Host::command` 中直接消费全文，不再需要每帧复制并比较输入框文本。
- 通知边界只跟随真实编辑：光标移动、选区变化、滚动与换行/行号/密码模式
  切换不触发；程序侧 `set_text()` / `clear()` 不触发，避免应用回写自身状态
  时收到伪事件；密码模式回调拿到原文，渲染与语义仍打码。
- 实现使用独立的 `text_epoch`：事件主体在一次性闭包中执行，返回后比较计数，
  再统一回调/发命令。这样所有编辑路径共享一个通知出口，`version` 因显示模式
  变化而递增时不会被误判成文本变化。
- 新增 6 条单测，覆盖回调/命令参数、光标移动不触发、Enter 与 Ctrl+Enter
  分流、撤销、RPC 写入与程序侧回写不回声；`cargo test -p y901-widgets --lib`
  定向全绿。
- Windows 全量 **1687 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1764 passed**，inventory **206 binaries / 1758 tests**。<!-- counts-exempt -->
- 完整门禁 `GATE OK (CACHED DB 0.5d; offline audit)`，证据
  [gate-v0.10.0-text-events-2026-12-04.log](evidence/gate-v0.10.0-text-events-2026-12-04.log)。
- `list_view.rs` / `table.rs` 示例的实时过滤改为 `change_command` 驱动，应用在
  `Host::command` 中拿到全文，不再在 `idle` 里复制并比较搜索框文本。

**0.9.0 发布重点（历史）**：终端已整体并入既有 **`y901-extras`**，没有新增
`y901-terminal`。默认 `y901` 是通用 GUI 门面，`cargo tree -p y901 -e normal`
不含 `y901-extras` / `portable-pty` / `crossbeam-channel` / `filedescriptor`；
只有启用 `terminal`（兼容别名 `extras`）后才暴露 `y901::terminal` 与
`y901::extras`。`y901-core` 只保留 `IntervalSet` 与 `char_width`，渲染层不再引用
终端 `Grid`。结构测试、CI 与门禁共同守卫这条边界。0.9.0 发布时 Windows 计数是
**1692 passed / 0 failed / 77 ignored / 229 targets**，`--include-ignored`
**1769 passed**，inventory **206 binaries / 1763 tests**。
当时 Linux 全量 **1652 passed / 40 ignored / 229 targets**、11 步 `EXIT_0`，`real_window`
**25+2 ignored**；
`y901-render --features shaping --lib` 定向 **142 passed / 1 ignored**；真实 Chrome
21 步 smoke 与 WebGL2/2D 对拍也已在终端拆分后复跑通过；完整 Windows 门禁
`GATE OK`（在线 advisory DB，0 漏洞），像素哈希与 wasm 体积均稳定；Firefox / WebKit
矩阵 PASS；12/12 个 crate 打包检查通过。

### 2026-12-04 Table v2 列宽拖拽（工作树）

- 表头相邻列边界可拖拽，按总宽不变重分配；`Cursor::ResizeHorizontal` 接入真实
  命中链，支持指针捕获、DPI 缩放和最小/最大宽度。
- `TableColumn` 新增 `resizable` / `min_width` / `max_width` 字段与 builder；
  `Table` 新增 `set_column_width()` / `column_widths()` / `reset_column_widths()` /
  `column_resize_command()`。命令参数为 `{"column","width","next_width"}`（逻辑像素）。
- `Alt+←` / `Alt+→` 提供键盘等价操作；零位移点击不改变列宽、不触发排序。
  手工列宽在窄窗口下按比例压缩，避免右侧列静默消失。
- 新增 5 条表格单测（含 `Alt` 键盘路径）与 1 条真实 `UiTree` 光标命中测试；
  `crates/y901-shell/examples/table.rs` 已展示调用方式。

### 2026-12-04 Table v2 多键排序（工作树）

- `.multi_sort(true)` 让表头点击与 `Enter` 追加 / 切换排序键；同列按升序 → 降序 →
  移除循环，完全相等的行保持原顺序。
- `set_sort_keys()` / `sort_keys()` / `clear_sort()` 提供完整键链读写；越界、不可排序
  或重复键会整次拒绝。关闭多键手势时只保留主键，避免隐藏排序继续生效。
- `sort_command()` 继续用 `column` / `descending` 描述主键，并新增按优先级排列的
  `sort_keys` 数组；表头为每个排序列画方向三角和优先级序号。
- 新增 6 条表格单测，覆盖稳定多键比较、非法键链、表头循环、命令链路、`Enter`
  追加和语义 `sort_keys`。
- Windows 完整门禁 `GATE OK`：**1659 passed / 0 failed / 77 ignored / 229 targets**，
  `--include-ignored` **1736 passed**，inventory **206 binaries / 1730 tests**；
  证据 [gate-v0.10.0-multisort-final2-2026-12-04.log](evidence/gate-v0.10.0-multisort-final2-2026-12-04.log)。
- Linux 完整 11 步验收全 `EXIT_0`：**1620 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**；证据
  [linux-verify-multisort-2026-12-04.log](evidence/cross-platform/linux-verify-multisort-2026-12-04.log)。<!-- counts-exempt -->

### 2026-12-04 Table v2 程序化行过滤（工作树）

- `Table` 新增 `set_visible_rows()` / `set_row_visible()` / `show_all_rows()` /
  `row_visible()` / `visible_len()` / `row_filter_active()`；应用计算数据行下标，
  控件不持有业务谓词。
- 过滤只影响可见集合、焦点导航、虚拟滚动与无障碍虚拟行，不改 `rows`；多键排序在
  可见行上继续生效。被过滤掉的选中行从集合移除，`set_rows()` 真正换数据时清除旧过滤。
- 全部行隐藏是合法状态：表头仍可点击 / `Enter` 排序；`set_visible_rows(空集合)`
  表示空结果，`show_all_rows()` 恢复全部。语义属性新增 `visible_rows` / `filtered`。
- `visible_indices()` 返回当前排序与过滤后的数据下标切片；`data_index_at()` /
  `display_index_of()` 做显示位置与数据下标双向换算，隐藏行和越界值返回 `None`。
- 新增 5 条表格测试，覆盖几何、键盘导航、非法集合、单行开关归一化、排序保留、
  数据刷新清过滤与零可见行排序。

### 2026-12-04 Table v2 多选（历史阶段）

- `Table` 新增 `multi_select(true)` / `set_multi_select()` / `select_many()` /
  `selected_indices()` / `is_selected()` / `selection_len()` / `anchor_index()` /
  `clear_selection()`。选择集合保存数据下标，排序不漂移，过滤隐藏行自动移除。
- 指针手势：单击替换、`Ctrl+单击` 切换、`Shift+单击` 按**可见顺序**选择锚点到目标、
  `Ctrl+Shift+单击` 追加范围。键盘手势：`Space` 切换活动行、`Ctrl+A` 全选可见行、
  `Shift+方向键/Home/End/PageUp/PageDown` 扩展范围。
- `selected_index()` 保持活动行语义（焦点 / 锚点）；Ctrl+取消选择后活动行可以不在
  集合里，与桌面文件列表一致。`select()` 仍是单选入口，关闭多选会收缩集合。
- 选择命令保留 `row`，新增 `rows` 数组与 `selected_count`；无障碍虚拟行改用
  `Semantics::selected` 报真实状态，容器新增 `selected_count` / `multi_select`。
- `UiEvent::MouseDown` / `MouseUp` 新增 `modifiers` 字段；Win32 / X11 / Web 都从
  原生事件读取修饰键，Ctrl/Shift+点击不依赖键盘事件先到达。下游结构体字面量需补
  字段，逐字段 `match` 需加 `..`。
- 顺带修复 Win32 Space：`VK_SPACE` 现在映射为 `Key::Char(' ')`，并丢弃紧随的重复
  `WM_CHAR(' ')`。按钮 / 复选框 / 表格的 Space 键盘激活在桌面上真正可用，文本控件
  仍只插入一个空格。
- 新增 5 条表格多选测试与 1 条 Win32 Space 回归测试；全量 workspace 实测
  **1670 passed / 0 failed / 77 ignored / 229 targets**，<!-- counts-exempt -->
  `--include-ignored` **1747 passed**，inventory **206 binaries / 1741 tests**。<!-- counts-exempt -->
  `crates/y901-shell/examples/table.rs` 已展示多选。
- Linux 完整 11 步验收全 `EXIT_0`：**1630 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  X11 GPU **4/4**，protocol/resize **10/10**。证据
  [linux-verify-table-multiselect-2026-12-04.log](evidence/cross-platform/linux-verify-table-multiselect-2026-12-04.log)。

### 2026-12-04 ListView 多选（历史阶段）

- `ListView` 新增 `.multi_select(true)` / `set_multi_select()` / `select()` /
  `select_many()` / `selected_indices()` / `is_selected()` / `selection_len()` /
  `anchor_index()` / `clear_selection()`。集合保存行下标，与活动行分离。
- 指针手势：单击替换、`Ctrl+单击` 切换、`Shift+单击` 按锚点选择连续范围、
  `Ctrl+Shift+单击` 追加范围；键盘支持 `Space` 切换活动行、`Ctrl+A` 全选、
  `Shift+方向键/Home/End/PageUp/PageDown` 扩展范围。
- `selected_index()` 仍是活动行；Ctrl+取消选择后它可以不在集合里。完整集合用
  `selected_indices()` 读取。`select()` 始终是单选语义，关闭多选会收缩到活动行。
- 新增 `on_selection_changed` 回调 `(活动行, 完整集合)`；旧 `on_row_selected`
  继续只报活动行。可见虚拟行改用 `Semantics::selected` 报真实状态，容器新增
  `selected_count` / `multi_select`；活动行滚出可见区后清除悬空的
  `active_descendant`。
- 新增 5 条 ListView 多选单测，覆盖 API 拒绝语义、指针修饰键、键盘手势、
  回调/无障碍状态与活动项可见性；不新增测试目标。
- Windows 全量实测 **1675 passed / 0 failed / 77 ignored / 229 targets**，<!-- counts-exempt -->
  `--include-ignored` **1752 passed**，inventory **206 binaries / 1746 tests**。<!-- counts-exempt -->
- Linux 完整 11 步验收全 `EXIT_0`：**1635 passed / 40 ignored / 229 targets**，<!-- counts-exempt -->
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  X11 GPU **4/4**，protocol/resize **10/10**。证据
  [linux-verify-listview-multiselect-2026-12-04.log](evidence/cross-platform/linux-verify-listview-multiselect-2026-12-04.log)。

### 2026-12-04 ListView 程序化行过滤（工作树）

- `ListView` 新增 `set_visible_rows()` / `set_row_visible()` / `show_all_rows()`；
  传入数据下标，越界或重复下标整次拒绝，空集合表示全部隐藏。
- 过滤只改变显示顺序：内部维护 `order[display] = data` 与可见行前缀和，
  `visible_range()` 返回显示区间，`data_index_at()` / `display_index_of()`
  提供双向换算；`painter` / `row_labeler` / `row_height_provider` 仍接收数据下标。
- 选中集合、活动行、Shift 锚点与悬停行始终使用数据下标；被过滤隐藏的行会自动
  从这些派生状态中移除。全部隐藏时列表不可聚焦、内容高度归零；`set_len()`
  表示数据被替换，会清除旧过滤掩码。
- 无障碍虚拟项按显示顺序报 `posinset` / `setsize`，容器语义新增
  `visible_rows` / `filtered`；活动行按数据 id 保持 `active_descendant`，
  滚出可见区或隐藏后不会留下悬空引用。
- 新增 6 条 ListView 单测，覆盖显示/数据下标与几何、非法集合与单行开关归一化、
  选择清理、指针/键盘可见顺序、语义位置与动态行高。Windows 全量
  **1681 passed / 0 failed / 77 ignored / 229 targets**，`--include-ignored`
  **1758 passed**，inventory **206 binaries / 1752 tests**。
- Linux 完整 11 步验收全 `EXIT_0`：**1641 passed / 40 ignored / 229 targets**，
  `real_window` **25 + 2 ignored**，golden **37 passed**，AT-SPI **61 + 1 doctest**，
  X11 GPU **4/4**，protocol/resize **10/10**。WSL + llvmpipe 必须设置
  `LIBGL_ALWAYS_SOFTWARE=1`，否则 D3D12 EGL 退出会 SIGSEGV。证据
  [linux-verify-listview-filter-2026-12-04.log](evidence/cross-platform/linux-verify-listview-filter-2026-12-04.log)。
- Windows 完整门禁 `GATE OK`：fmt / inventory / clippy（0 warning）/ 像素哈希
  `0xF7455CCE7781A864` / wasm **499,390 B** / doc 数字全部通过；audit 在在线
  advisory DB 刷新失败后使用 0.5 天缓存库，0 漏洞、7 条允许 warning。证据
  [gate-v0.10.0-listview-filter-2026-12-04.log](evidence/gate-v0.10.0-listview-filter-2026-12-04.log)。
- `0.10.0` 发布就绪自动项全部 PASS：packaging 12/12、`cargo deny`、
  `cargo semver-checks`（基线 `v0.9.0`）均通过；仅剩工作区提交、`v0.10.0` tag
  与 crates.io 上传三项授权阻塞。证据
  [release-readiness-v0.10.0-listview-filter-2026-12-04.log](evidence/release-readiness-v0.10.0-listview-filter-2026-12-04.log)。
- 新增 `crates/y901-shell/examples/list_view.rs`：虚拟列表、实时搜索过滤、多选
  与状态栏；`table.rs` 示例补上实时行过滤，演示过滤与多键排序共存。README 的
  示例索引与数量已同步，`docs/FRAMEWORK.md` 增加 `row_labeler` 与示例入口。
- 修复 Linux 并行全量时 `present_after_resize_paints_the_new_area` 的跨 X 客户端
  像素回读时序抖动：由单次 `GetImage` 改为有限重试，同时保留“最终必须画上”的
  断言；单测反复运行与完整 Linux 11 步复跑均通过。

### 2026-12-04 X11 原生弹层键盘抓取

- 新增 `GrabKeyboard` / `UngrabKeyboard`（opcode 31 / 32）的协议编码与
  `Connection::grab_keyboard` / `ungrab_keyboard`。原生弹层的事件掩码加入
  `KeyPressMask` / `KeyReleaseMask`；弹层连接收到按键后不自行维护焦点，而是把
  keycode / state 通过 `PopupInput::Key` 交回主窗口。
- 主窗口抽出 `filter_ime_key` 与 `map_key_event`，主连接和弹层连接共用同一套
  keymap、IME 过滤、重复键判定与 `RawEvent` 映射。弹层按键显式禁止触发
  borderless fullscreen 的 Esc 退出逻辑，菜单里的 Esc 仍交给控件关闭菜单。
- 指针与键盘各自持有独立的抓取退避状态：成功后重置，失败后 100ms 起、每次翻倍、
  封顶 2s；只打印第 1 次和每 8 次失败。任一路冲突都不销毁弹层，外部释放后
  自动恢复；关闭时先 `UngrabKeyboard`，再 `UngrabPointer`。
- 主窗口 `FocusOut` 会清空 `pressed_keys` 与 `last_release`，防止失焦期间
  丢失 KeyRelease 后把重新聚焦的第一次按键误判为自动重复；真 X11 焦点用例
  已断言首次按下为 `repeat=false`。
- 真 Xvfb 用例覆盖：打开后两路抓取都被持有、观察连接无法抢走任一路、合成
  `KeyPress('a')` / `KeyRelease('a')` 回灌为主窗口 `KeyDown` / `KeyUp`、关闭后
  两路抓取都可重新取得；冲突用例同时抢占两路，释放后两路都自动恢复。
- 完整 `real_window` 为 **25 passed / 2 ignored**；WSL X11
  `clippy --all-targets -- -D warnings` 通过；Linux 完整验收 11/11 步 `EXIT_0`。
  证据
  [linux-x11-native-popup-keyboard-2026-12-04.log](evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log)、
  [linux-verify-table-resize-2026-12-04.log](evidence/cross-platform/linux-verify-table-resize-2026-12-04.log)、
  [clippy-x11-native-popup-keyboard-2026-12-04.log](evidence/clippy-x11-native-popup-keyboard-2026-12-04.log)、
  [linux-x11-focus-key-reset-2026-12-04.log](evidence/cross-platform/linux-x11-focus-key-reset-2026-12-04.log)、
  [clippy-x11-focus-key-reset-2026-12-04.log](evidence/clippy-x11-focus-key-reset-2026-12-04.log)。

### 2026-12-03 X11 原生弹层指针抓取（历史）

- 原生弹层在独立 X11 连接上调用 `GrabPointer`，只抓
  `ButtonPress` / `ButtonRelease` / `PointerMotion`，键盘与 IME 焦点仍留在主窗口。
  弹层窗口内外的指针事件都被换算回主窗口客户区，因此菜单外点击、拖出表面后的
  释放仍进入同一棵 `UiTree`。
- `XGrabPointer` 的完成状态按协议区分：`Success` 才记录为已抓取；
  `AlreadyGrabbed` / `NotViewable` / 其它状态只打印诊断并继续显示弹层，
  不把原生表面整体回退成 Overlay。销毁时先 `UngrabPointer`，再释放 GC 与窗口。
- 真 Xvfb 用例新增两条断言：观察连接无法抢走弹层抓取；弹层关闭后可重新取得
  抓取。另新增“抓取冲突仍显示”降级用例和弹层外负坐标回灌断言；
  `real_window` 为 **25 passed / 2 ignored**，X11 `clippy --all-targets -- -D warnings`
  通过。
- 完整 Linux 验收 11/11 步 `EXIT_0`，当时全量 **1606 passed / 40 ignored /
  229 targets**。<!-- counts-exempt --> 证据
  [linux-x11-native-popup-grab-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-grab-2026-12-03.log)、
  [linux-clippy-x11-native-popup-grab-2026-12-03.log](evidence/cross-platform/linux-clippy-x11-native-popup-grab-2026-12-03.log)。

### 2026-12-04 X11 原生弹层抓取冲突自动恢复（历史；指针与键盘已在键盘抓取记录中统一实现）

- 抓取失败不再永久停留在“未抓取”状态：首次重试间隔 100ms，之后每次翻倍，
  封顶 2s；`poll()` 在未持有抓取且重试到期时先调用 `try_grab_pointer()`，
  再读取弹层事件。成功抓取后清除重试截止时间、把退避重置为 100ms，并在
  曾失败后打印“重新取得指针”。
- 冲突可能长期存在，诊断日志只记录第 1 次和每 8 次失败，避免每 2s 刷屏；
  弹层在此期间照常显示并接收自身窗口事件，不回退成窗口内 Overlay。
- 真 Xvfb 用例 `native_popup_degrades_when_pointer_is_already_grabbed`
  已扩展：外部连接先抓取时弹层仍显示并跳过全局抓取；外部释放后循环
  `poll(0)` + 10ms sleep，断言弹层自动恢复抓取，且观察连接再次抓取必须得到
  `AlreadyGrabbed`。
- 2026-12-04 的 9 步 Linux 快速复验（WSL2 + Xvfb + llvmpipe，
  `-IsolatedTarget`）全部 `EXIT_0`，`real_window` **25 passed / 2 ignored**；
  该轮不是完整 11 步，不替换全量计数。证据
  [linux-verify-2026-12-04.log](evidence/cross-platform/linux-verify-2026-12-04.log)。

### 2026-12-03 X11 原生弹层首切片（历史；指针与键盘 grab 均已补齐）

- `PopupHosting::NativeWhenClipped` 在 X11 走独立 `override-redirect` 顶层窗口：
  独立连接、GC 与 `SoftBackend`，不参与窗口管理器，也不复制第二棵控件 / 语义树。
  只有最上层、非模态且自然摆放越出客户区的浮层才进入这条路径；默认 Overlay、
  模态框与其它浮层不变。
- 位置用 `TranslateCoordinates` 从主窗口客户区换算到根窗口；`Expose` 与移动 /
  缩放驱动重绘。鼠标移动 / 按下 / 释放 / 滚轮换算回客户区坐标后进入同一事件
  队列；主窗口失焦由 `after_frame` 调 `close_native_popups()`，不误关窗口内
  Overlay。主连接空闲等待时按 ≤8ms 切片轮询弹层连接；同步失败销毁表面并回退
  Overlay。
- 该切片当时把真 X server 测试扩展为 **24 passed / 2 ignored**，覆盖独立窗口身份、
  位置、鼠标回灌、失焦关闭和资源清理；弹层模块另有 2 条单元测试。
  `gpu_scene_x11` 合入后 **4/4**，X11 `clippy --all-targets -- -D warnings` 通过。
  当时 Linux 全量为 **1603 passed / 40 ignored / 229 targets**、11/11 步 `EXIT_0`。
- 该切片当时没有 `XGrabPointer` / `XGrabKeyboard`、独立键盘焦点或独立
  无障碍窗口；窗口外点击关闭依赖主窗口 `FocusOut`；跨窗口拖拽与同时多个原生
  浮层未覆盖。`XGrabPointer` 与 `XGrabKeyboard` 现已补齐；Web 仍无独立
  OS 弹层。证据
  [linux-x11-native-popup-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-2026-12-03.log)、
  [linux-clippy-x11-native-popup-2026-12-03.log](evidence/cross-platform/linux-clippy-x11-native-popup-2026-12-03.log)、
  [linux-x11-native-popup-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-native-popup-gpu-2026-12-03.log)。

### 2026-12-03 Web ARIA treeitem 默认激活（历史）

- `data-y901-actions` 现在由公共 ARIA 映射写出，保留语义动作声明顺序；它让
  Web 委托能区分“树项显式声明 expand/collapse”与“角色看起来可展开”的猜测。
- 容器委托仍先投 `click`，虚拟行 / 单元格由控件 `a11y_virtual_event` 翻译；
  仅 `treeitem` 且 `aria-expanded` + 显式 `expand` / `collapse` 时追加动作。
  `aria-disabled` 节点完全忽略。DOM 焦点不搬离 IME 桥。
- `y901-a11y` 58 passed；`y901-backend-web --features a11y` 109 lib + 8 golden；
  workspace 1643 passed / 1720 include-ignored / inventory 206 binaries /
  1714 tests。真实 Chrome 的 `collections` 步骤实测
  `expand click → collapse click`、可见项 2→4→2、`activeElement=y901-ime`；
  证据
  [web-smoke-tree-aria-final-2026-12-03.log](evidence/cross-platform/web-smoke-tree-aria-final-2026-12-03.log)。
- 边界没变：浏览器 DOM 没有独立 focus / expand / scroll / set_text AT 动作事件，
  本轮只扩展了 treeitem 的默认激活，不冒充真人读屏器或可编辑镜像验收。
- Linux 复验：WSL2 + Xvfb + llvmpipe（`LIBGL_ALWAYS_SOFTWARE=1`）11/11 步
  `EXIT_0`，当轮全量 **1600 passed / 40 ignored / 229 targets**（X11 弹层合入后
  为 **1603 passed / 40 ignored / 229 targets**）；
  `gpu_scene_x11` **4/4**、`protocol_and_resize` **10/10**。Firefox / WebKit
  矩阵复验 PASS，但 treeitem 默认展开/折叠仍只有 Chrome/CDP 覆盖。证据
  [linux-verify-2026-12-03.log](evidence/cross-platform/linux-verify-2026-12-03.log)、
  [linux-x11-tree-aria-gpu-2026-12-03.log](evidence/cross-platform/linux-x11-tree-aria-gpu-2026-12-03.log)、
  [web-cross-browser-2026-12-03-tree-aria-final.log](evidence/cross-platform/web-cross-browser-2026-12-03-tree-aria-final.log)。

### 2026-12-03 三平台 GPU 场景（历史）

- Win32 设备丢失修复：D3D11 图片纹理现在保留 CPU RGBA 阴影、原 `TextureId`
  与引用计数；`Gfx::rebuild` 只释放旧 GPU 句柄，然后在新设备上按原 id 恢复。
  普通 `Image` 与 `from_texture` 共享纹理都无需重新上传；恢复失败会在后续帧重试。
  新增 2 条真实设备重建回归，证据
  [win32-image-device-rebuild-2026-12-03.log](evidence/win32-image-device-rebuild-2026-12-03.log)。
- `y901-render::GpuScene` / `GpuCanvas` 现在同时服务 Windows D3D11、Linux/X11
  EGL/GLES3 与 Web WebGL2：96 字节实例、图集/图片按纹理切批，字段布局与
  D3D11 一致；字体解析和字形覆盖度仍由 CPU 光栅化进共享图集。
- X11 通过运行期 `dlopen` 使用系统 EGL/GLES3，首帧惰性初始化；surface resize
  重建，GPU 提交失败在本帧丢弃 GPU 状态并整窗回退 `SoftBackend` +
  MIT-SHM/PutImage。WSLg 的 Mesa D3D12 默认禁用（`Y901_ALLOW_WSL_D3D12=1`
  可显式放行）；真实 Xvfb + llvmpipe 的 `gpu_scene_x11` 已通过。
- Web 的 `webgl` feature 已从“纹理上屏”升级为实例化场景。无 WebGL2 上下文 →
  Canvas2D；场景 shader/资源失败 → 保留同一上下文的 BGRA 纹理上屏；运行期
  上下文丢失 → 本帧 CPU + 纹理上屏，恢复后重建资源、重传图片纹理并回到场景。
- X11/Web 的实例缓冲上传已改为零拷贝：直接借用 `GpuInstance` 的 96 字节连续
  `repr(C)` 布局上传，不再逐实例展开到临时 `Vec<f32>`；批次遍历改用无分配的
  `batches_iter`，不再每帧创建批次 `Vec`。真实 Chrome smoke 与 WSL Xvfb +
  llvmpipe `gpu_scene_x11` 均保持像素一致；证据
  [web-smoke-2026-12-03-batch-iter.log](evidence/web-smoke-2026-12-03-batch-iter.log)、
  [linux-x11-batch-iter-2026-12-03.log](evidence/cross-platform/linux-x11-batch-iter-2026-12-03.log)。
- Win32 批次规划与脏区遍历也不再每帧分配：`build_batches` 写入复用
  `Vec<Batch>`，纯函数 `plan_batches` 用单测钉死 gap → image → gap 顺序、
  零长度标记与容量复用；`render_batched_timed` 直接借用 `self.dirty`，不再
  `clone` 成临时 Vec。`Y901_NO_IMAGE_BATCH` 与 `Y901_GAMMA_AB` /
  `Y901_SCISSOR_TEST` / `Y901_SNAPSHOT` 改为 `OnceLock` 进程级缓存。X11 批次
  统计复用同一次 `batches_iter`，不再为计数收集 Vec。Windows **1643 passed**
  / `--include-ignored` **1720 passed**；Linux 全量 **1598 passed**，11/11 步
  `EXIT_0`。证据
  [win32-hotpath-reuse-2026-12-03.log](evidence/win32-hotpath-reuse-2026-12-03.log)、
  [linux-verify-hotpath-reuse-llvmpipe-2026-12-03.log](evidence/cross-platform/linux-verify-hotpath-reuse-llvmpipe-2026-12-03.log)。
- 全部 `www/*.html` 的 JS / WASM / 字体 URL 缓存戳统一为
  `gpu-scene-20261203`，避免已访问过旧包的浏览器继续命中旧 WASM。
- 探针新增 `webglSceneReady` / `webglSceneError` / `webglSceneDisabled` /
  `gpuFrames` / `gpuInstances` / `gpuDrawnInstances` / `gpuBatches` /
  `gpuAtlasBytes`，以及上下文丢失/恢复/重建计数。GPU 统计在成功出口保留真实
  值，CPU `finish()` 不再把它们清零。
- 最新真实 Chrome smoke **PASS**：`gpuFrames=5 instances=157 drawn=157
  batches=1 atlasBytes=616 lost=1 restored=1 rebuilds=1`；恢复前后截图显著差异
  **1.70%**、WebGL2/2D **1.92%**；专项页 `webgl-batches.html` 实测
  `batches=5 drawn=74`，多纹理 WebGL2/2D 差异 **1.3646%**（单通道容差 2、
  阈值 3%）。证据
  [web-smoke-2026-12-03-gpu-batches-final.log](evidence/cross-platform/web-smoke-2026-12-03-gpu-batches-final.log)。
  X11 定向证据
  [linux-x11-gpu-batches-final-2026-12-03.log](evidence/cross-platform/linux-x11-gpu-batches-final-2026-12-03.log)。
- X11 EGL current 生命周期修复：`eglTerminate` 后调用可选
  `eglReleaseThread`（缺失时回退 `eglMakeCurrent(NO_*)`）；每帧提交先绑定
  本窗口 context/surface，资源析构前切回自身。新增连续重建 5 窗口与双窗口
  像素隔离回归，Xvfb + llvmpipe 下 4/4 通过。
- Web 图片/图集上传瞬态失败不再禁用场景；下一帧请求全量图片重传。片元
  shader 编译失败会清理已创建的顶点 shader；图片尺寸/长度与纹理句柄在缓存前
  校验，`release_images` 前移到图集上传之前。
事件热路径又完成一轮：命中路径、`EventCtx::target` 与 `EventCtx.focus` 均改用
`UiTree` 复用缓冲，删除 `dispatch` 中重复的目标 id，并把同一坐标的命中扫描
从两次合并为一次；分配基准已从鼠标 6 次/事件降到 **0 次/事件**，有焦点场景
同样为零。`cursor_at` 进一步从全树递归改为“稠密命中 + 祖先链”：10k 节点
实测 **39.0µs → 6.7–7.3µs avg**，并收紧为不让被遮挡的兄弟节点贡献光标。
浮层子树也改从视觉最上层浮层的根做单趟递归，修复“子节点默认光标无法继承
浮层祖先”的缺口，同时保持遮挡兄弟失效。
`TextArea` 新增显式 `auto_indent(true)`（回车继承前导空格/制表符）与
`line_numbers(true)` / `set_line_numbers(bool)`（逻辑行编号、续行不重复、槽宽随位数
增长、正文/光标/IME/命中共享偏移）；行号槽支持单击选中完整逻辑行、拖拽跨行扩选，
选区包含行尾换行符（末行没有则止于文末），续行位置也映射回所属逻辑行。
`PageUp/PageDown` 按可视高度整页移动（Shift 扩选），`Ctrl+Home/End` 跳到文首/文末
（Shift 扩选）。
`wrap(false)` 关闭软换行后进入 `scroll_x` 水平滚动，`Shift+滚轮` 可横滚；
光标、点击、选区与 IME 候选点共用同一偏移。
同一帧“编辑 → 点击/方向键”先用缓存格宽重排，下一次渲染再用真实 `TextMetrics`
校准；渲染时不再每帧克隆整份编辑文本。
`rev_snapshot` 增加容量预分配与空计数器快路径，11k 节点实测从 17.8ms 降到
约 10.5ms；ignored 性能用例改为三轮最快值，阈值仍能区分 O(n²)。数字同步脚本
在 `--include-ignored` 并行失败时自动单线程重试，仍失败则中止且不写入半截计数。
`TextArea` 大文档路径又完成一轮可量化优化：光标行定位改为按行尾二分，
20k 逻辑行 / 60,001 可视行的单次定位从 **8.648µs** 降到 **16ns**；
单轮 ASCII 字符宽度缓存把重复 `measure_text` 查询收敛为“不同字符数”，
同一基准全量重排从 **13.7769ms** 降到 **6.5257ms（2.11×）**。二分按 `end`
定位以保持软换行点/换行符归上一行的语义，并用逐字节对拍锁定；比例字体
`i=4px` / `W=16px` 回归防止宽度缓存错误合并。可视行表同时复用容量。
二轮继续把词边界回退从“重新逐字符量宽”改为复用 `since_break_w`，并为纯 ASCII
逻辑行加入字节快路径；同一基准正式三轮中位数为 **4.3653ms**（4.2851 / 4.3653 /
4.5321ms），较首轮 **6.5257ms** 再降 **33.1%**。非 ASCII 行仍走完整 UTF-8
字符路径；比例字体 6 段断行回归锁定回退边界与宽度累计。
软渲染文字路径也完成一轮：`MyFontEngine` 增加 `char → GlyphKey` 与
`char → advance（字体单位）` 的 256 槽原子直映射缓存，`push_fallback` 时使缺字
键失效；sized 绘制把裁剪换算到字形外、按行切片贴图，并修正粗体右侧裁剪的切片
边界。800×600 / 8,664 字符基准从 **4.456ms**（无裁剪）降到 **1.358ms**
（−69.5%），带裁剪 **5.252ms → 1.370ms**（−73.9%）。
二轮把覆盖率→像素 LUT 按前景/透明度缓存，并让 sized 与 shaped 共用
“裁剪换算一次、按行切片”的字形贴图函数；shaped 路径不再逐像素查裁剪栈、
查图集或调用 `pack`。shaped 文本另加 64 槽有界布局缓存（完整文本 + 字号
位模式），绘制与 `measure_text` 共用成功结果；缺字体/塑形失败仍回退 cell。
三轮再加 x86_64 SSSE3 行混合：只对不透明底、普通字重的 4 像素组向量化，
非 SSSE3 / 粗体 / 部分透明目标一律回退标量；LUT 改为原地借用，裁剪区间在
一次文本绘制内复用。四轮继续收掉字形缓存热命中一次哈希查询、比例字体路径
一次无用 `cell_span` 查询与每字符一次含 mip 的 `GlyphInfo` 复制。
最终 sized 为无裁剪 **0.920ms**、带裁剪 **0.924ms**；shaped 整屏从
**32.880ms** 降到 **1.044ms**（无裁剪，−96.8%，31.5×），带裁剪
**33.525ms → 1.051ms**（−96.9%，31.9×）；单次 shaped 度量保持
**0.067µs**。SIMD 透明组的临时删除只用于测上界，已恢复；新增全裁剪区间/
溢出/粗体回退对拍与 0..=255 覆盖率逐值对拍。

**已交付（`0.8.0`）**：Web 同页多 canvas / 多 runtime 已实现并完成真实 Chrome
验收；DOM 层已加入高频 `pointermove` 队尾合并（连续 move 只保留最新坐标，按钮 /
键盘事件顺序不变），以及同帧 `wheel` 队尾合并（同坐标、同修饰键累加 delta，
不跨按钮或键盘事件），真实 Chrome 分别验证 48→1 与 32→1。旧单实例入口与 DOM id
不变；新增 `y901_start_on` /
`y901_shell::create_runtime_on`、实例级探针与 `y901_dispose_instance`。
`www/multi.html` + CDP `multi` 覆盖双实例输入、ARIA 命名空间、事件探针、
重复挂载拒绝、单实例销毁与 canvas 重挂载。完整 smoke 已扩为二十一步并全绿，
其中 WebGL2 步骤还覆盖运行期上下文丢失/恢复：资源重建、恢复帧整帧上传、
恢复前后截图逐像素一致。证据见
`docs/evidence/cross-platform/web-smoke-2026-12-01-webgl-context-recovery.log`；
跨浏览器矩阵新增 `scripts/web-cross-browser.ps1` /
`scripts/web-playwright-smoke.mjs`；pointermove 合并后复跑 Firefox / WebKit，证据见
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log`；
wheel 合并后再次复跑，证据见
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log`；
Firefox / WebKit MiniBrowser 的 Fullscreen 真实点击进入/退出已纳入矩阵；
Playwright `page.evaluate` 自带瞬时激活，因此“无手势拒绝”子项明确为 SKIP，
仍由 Chrome/CDP 覆盖；
`multi` 事件探针的迟到 `keyup` 竞态已修复（先等本实例 `keyUp` 落账再抓
ArrowDown 基线，严格增量断言不变），定向 5/5 与最终完整 smoke 均通过，证据见
`docs/evidence/cross-platform/web-smoke-2026-12-01-multi.log`；
第十九步新增非安全上下文与剪贴板权限拒绝降级验收：`y901.test` 主机映射下
`navigator.clipboard` 缺失时 `execCommand` 双向回环通过；CDP 拒绝
`clipboard-read/write` 并等到用户激活过期后，`writeText` 的
`NotAllowedError` 被 Promise `catch` 接住，`unhandledrejection=0`。证据见
`docs/evidence/cross-platform/web-clipboard-degrade-2026-12-02.log`；
Promise 修复后 Firefox 159.0 / WebKit 27.2 跨浏览器矩阵复跑无回归，证据见
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-clipboard-fix.log`；
最新一轮把 ARIA 镜像节点接到容器委托 `click`：动作在 DOM 回调只入队，帧首转成
`UiEvent::Action` 后投给真实控件；Chrome 19 步 smoke 与 Firefox/WebKit
`ariaActivate=save/1` 均通过，证据见
`docs/evidence/cross-platform/web-aria-activation-2026-12-02.log` 与
`docs/evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log`；
随后新增开发者调试面：`www/debug.html`、`y901_debug_snapshot_for(id)`、
`y901_debug_set_enabled_for(id, on)` 与 `y901_debug_runtimes()`。统一快照聚合
实例 / 树摘要 / 渲染器 / 原始输入 / Host 事件 / Fullscreen / 最近帧阶段统计；
帧统计默认关闭，按需采样且关闭即清空旧样本。调试页又补上懒加载、可过滤的语义树
检查器：`y901_tree_probe_for(id)` 只在展开或手动刷新时序列化完整树，并为节点生成
`id:` / `role:` / `action:` / `state:` / `prop:` / `flag:` 标签；过滤支持空格 AND、
`#id`、`@focused`、`role:`、`action:`、`state:`、`prop:`、`tag:` 与引号值，
同时保留纯文本兜底。Console 提供 `queryTree`（字符串 / 对象 / 谓词）、
`filterTree`、`treeTags` 与 `treeHelp`；过滤器不匹配时 0 行、清空后恢复
25/25 行。进一步补上可操作语义树：点击节点后列出其显式 action，参数用 JSON 编辑，
页面按钮与 `y901Dev.dispatchTree` 都走
`dispatch_to → drain_commands → Host::command`；底层诊断导出
`y901_tree_action_for(id, node, action, args_json)` 对未知节点 / 未声明动作 / 非法
参数返回 `ok=false`，不产生副作用。真实 Chrome 实测 action 的 Host 命令恰增 1，
非法请求被拒绝且计数不变。完整 smoke 扩为二十步，证据见
`docs/evidence/cross-platform/web-debug-devtools-2026-12-02.log`；
随后补上 `ActionSpec::validate_args` 与控件声明/处理器对齐：Tabs 的 `select`
声明并消费 `index`，ContextMenu 的 `select` 真正回调菜单项动作，Alert /
EmptyState / ErrorState 的动作走与按钮相同的命令路径。真实 Chrome 新增 Tabs
缺参/错类型拒绝、合法 `index=1` 切页，以及 Overlays 带参 action 断言；证据见
`docs/evidence/cross-platform/web-param-action-2026-12-02.log`（19,555 B，
`EXIT=0`、`ESC=0`、`U+FFFD=0`）。
随后补上 Web Tick 心跳：rAF 按 `dt` 累加并广播 `UiEvent::Tick`，节拍与桌面共用
`tick_period_ms`；Spinner / Skeleton 不再停在首帧。`www/ticks.html` + CDP `tick`
验证 250ms 内 Tick / 帧 / 上传持续增长且 canvas 像素摘要变化，完整 smoke
扩为二十一步，证据见
`docs/evidence/cross-platform/web-smoke-2026-12-02-web-tick.log`（19,646 B，
`EXIT=0`、`ESC=0`、`U+FFFD=0`）。
工作树又给调试面补上容量 64 的有界事件 / 命令轨迹：`hostEvents.trace` 记录
低频键盘 / 文本 / 滚轮 / 鼠标按钮 / 焦点 / resize / action 与真实 Host 命令，
高频 `MouseMove` / `Tick` 只保留累计计数；每条带 `seq` / `category` / `name` /
截断后的 `detail`，`traceTotal` 为累计写入数。`y901_debug_clear_trace_for(id)`
与 `www/debug.html` 的清空按钮只清轨迹，不动计数或语义树。真实 Chrome 21 步
smoke 复跑 PASS（连续 `capacity + 12` 次合法 action 后仍为 64 条、`seq` 连续；
`trace-cap=64 trace-evict=OK trace-clear=OK`），证据见
`docs/evidence/cross-platform/web-smoke-2026-12-02-trace.log`（19,750 B，
`EXIT=0`、`ESC=0`、`U+FFFD=0`）；该改动当时尚未发布，现已并入 `0.9.0`
正式发布。
完整门禁同期 **GATE OK**（1578 passed / 0 failed / 71 ignored，clippy 0 警告，
像素哈希不变，audit 0 漏洞），日志 `target/gate-2026-12-02-trace.log`；
文档 / 脚本收尾后的 `-SkipTest` 快速门禁各检查项也全过。
紧接着优化上屏通道：WebGL2 路径直接上传原始 BGRA，由片元着色器交换 R/B，
CPU `pixel_convert` 为 0。2D 回退先尝试 32 位位运算，但宿主机与 Node/V8
wasm32 两边实测都更慢，已撤回为 `chunks_exact(4)` 分块逐字节交换；
1080p×200 帧微基准宿主机 **0.703 → 0.690ms/帧**，wasm32 **1.492 →
1.399ms/帧**，证据 `docs/evidence/web-bgra-swap-microbench-2026-12-02.log`
（1,081 B）。真实 Chrome 21 步 smoke 复跑 PASS，WebGL2 与 2D、以及上下文
恢复前后均 `diff_pixels=0`；Firefox 159 / WebKit 27.2 矩阵也通过两者的
WebGL2 丢失/恢复与重建。证据分别为
`docs/evidence/cross-platform/web-smoke-2026-12-02-bgra-swizzle.log` 与
`web-cross-browser-2026-12-02-bgra-swizzle.log`。`www/debug.html` 另修掉了
自动刷新覆盖“trace 已清空”状态反馈的竞态；所有页面缓存戳统一为
`bgra-swizzle-20261202`。最终完整门禁 **GATE OK (CACHED DB 0.7d; offline audit)**：
1578 passed / 0 failed / 71 ignored，clippy 0 警告，像素哈希不变，audit 0 漏洞；
日志 `target/gate-2026-12-02-bgra-final.log`（5,395 B）。
Windows 默认测试 **1578**、`--include-ignored` **1649**；Linux 全量 **1537**；<!-- counts-exempt -->
Windows 门禁与 Linux 11 步全量复验均已通过。发布说明草稿已写入
[`RELEASE_NOTES_v0.8.0.md`](RELEASE_NOTES_v0.8.0.md)，明确标注“尚未发布”；
版本升级、提交、打 tag 与 crates.io 上传仍未执行。

### 交接重点：本轮发布准备提交包含的改动

- **2026-12-02 Web Tick 心跳**：
  - `y901-runtime::runtime::tick_period_ms()` 成为桌面与 Web 共用的 Tick 节拍：
    有工作 / 刚上屏 / 有订阅者 16ms，完全空闲用 `Y901_IDLE_WAIT_MS`；
    桌面等待逻辑也把订阅者算忙，避免 Tick 标脏后白等 100ms。
  - Web rAF 循环按 `dt` 累加并广播 `UiEvent::Tick`；Spinner、Skeleton、Tooltip、
    `TextInput` 光标与 Tabs 过渡不再停在首帧。
  - 调试快照新增 `debug.ticks` / `tickPeriodMs` / `tickElapsedMs` 与
    `tree.tickSubscribers`；新增 `www/ticks.html`、`y901_start_ticks()` 与
    CDP `tick` 模式。
  - 默认 workspace **1578 passed / 0 failed / 71 ignored / 225 targets**；
    `--include-ignored` **1649 passed / 0 failed**；inventory **203 binaries /
    1643 tests**。
  - 真实 Chrome 二十一步 smoke **PASS**（19,646 B），Tick 步骤实测
    `subscribers=2 ticks=+16 frames=+16 uploads=+16 period=16ms` 且像素摘要变化；
    证据 `docs/evidence/cross-platform/web-smoke-2026-12-02-web-tick.log`。
- **2026-12-02 Web 局部光栅化**：
  - `SoftBackend::clear_rects()` 只清脏矩形到清屏色，并重置逐帧状态栈；
  - `WasmWindow::render` 局部帧不再 `invalidate_all()` + 整屏 `clear()`，
    改为“清脏区 + `tree.render` 局部重绘”；full 帧语义不变；
  - 新增 3 条测试，其中 1 条锁定“局部清屏 + 局部重绘 == 全量清屏 + 整树重绘”，
    覆盖块塌缩后暴露背景的场景；
  - 完整 workspace **1573 passed / 0 failed / 71 ignored / 225 targets**；
    `--include-ignored` **1644 passed / 0 failed**；inventory **203 binaries / 1638 tests**；
  - 真实 Chrome 二十步 smoke **PASS**，WebGL2 与 2D 仍 `diff_pixels=0`；证据
    `docs/evidence/cross-platform/web-smoke-2026-12-02-partial-raster.log`；
  - 完整门禁 **GATE OK**，像素哈希不变，wasm release **499,390 B**，在线审计 0 漏洞
    （6 条允许的 unmaintained 警告）。
- **2026-12-02 Web 脏区增量 BGRA→RGBA 转换**：
  - `Present::last` 改为 `last_bgra`；先比较 BGRA 脏区，再按 `UploadPlan`
    转换。`Skip` 零转换，`Rects` 只转换脏矩形，`Full` 才整帧转换。
  - 2D 与 WebGL2 共用同一份转换缓冲和上传计划；新增 4 条宿主机单测。
  - 完整 workspace **1570 passed / 0 failed / 71 ignored / 225 targets**；
    `--include-ignored` **1641 passed / 0 failed**；inventory **203 binaries / 1635 tests**。<!-- counts-exempt -->
    真实 Chrome 二十步 smoke
    **PASS**，WebGL2 与 2D 仍 `diff_pixels=0`；证据
    `docs/evidence/cross-platform/web-smoke-2026-12-02-dirty-convert.log`。
    完整门禁 **GATE OK**，像素哈希不变，wasm release **499,390 B**，在线审计 0 漏洞。
- **2026-12-02 Action 参数契约与控件声明对齐**：
  - `ActionSpec::validate_args(&args)` 区分无参 / 带参动作：无参保持兼容；带参要求
    `args` 是对象、含 `arg_name()` 键且类型匹配 `InputKind`，额外键允许存在。
    `y901_tree_action_for` 在 `dispatch_to` 前调用它，缺参 / 错类型 / 非法 JSON
    返回 `ok=false` 且不产生命令。
  - Tabs `select` 声明并消费 `index`；ContextMenu 只有配置 `on_select` 时才暴露
    `select`，并与菜单项共用回调；Alert / EmptyState / ErrorState 的动作改走与
    按钮相同的命令路径；Checkbox / Switch 同时接受 `click` / `toggle`。
  - 定向新增 8 条测试；默认 **1566 passed / 0 failed / 71 ignored / 225 targets**，
    `--include-ignored` **1637 passed / 0 failed**，inventory **203 binaries /
    1631 tests**。真实 Chrome 20 步 smoke 覆盖 Tabs 带参切页与 Overlay 带参
    action，证据 `docs/evidence/cross-platform/web-param-action-2026-12-02.log`
    （19,555 B，`EXIT=0`，`ESC=0`，`U+FFFD=0`）。
- **2026-12-02 Linux 全量复验**：
  - WSL2 + Xvfb 跑 `scripts/wsl-linux-verify.ps1 -Full`，11/11 步 `EXIT_0`；
    全量 **1532 passed / 0 failed / 35 ignored / 225 targets**；golden **37**、
    real_window **23+2 ignored**、AT-SPI **59+1 doctest**。
  - 证据 `docs/evidence/cross-platform/linux-verify-2026-12-02.log`
    （7,683 B，`EXIT=0`，`ESC=0`，`U+FFFD=0`）；`docs/evidence/linux-numbers.txt`
    已由脚本写回 Linux 计数 1532。
- **2026-12-02 Web 开发者统一调试面**：
  - `www/debug.html` 提供实例 / 树摘要 / 渲染器 / Fullscreen / 原始输入 /
    演示 Host 事件 / 最近帧阶段统计的统一快照；控制台 API 为
    `y901_debug_snapshot_for(id)`、`y901_debug_set_enabled_for(id, on)` 与
    `y901_debug_runtimes()`。快照 `schemaVersion=1`，明确是开发诊断面，
    不承诺业务稳定 API。
  - 语义树检查器懒加载 `y901_tree_probe_for(id)` → `UiTree::snapshot_json()`，
    为节点生成 `id:/role:/action:/state:/prop:/flag:` 与 `@focused/@disabled`
    标签；过滤支持空格 AND、`role:button`、`state:checked`、`prop:key=value`、
    `tag:...` 与引号值。action / state / prop 标签可点击过滤，保留原始 JSON。
  - Console 提供 `y901Dev.queryTree()`（字符串 / 对象 / 谓词）、
    `filterTree(string)`、`treeTags()`、`treeHelp()`；`treeView()` 也返回标签。
    自动刷新不重复序列化完整树，销毁并重挂载会清空旧视图。
  - 选中节点后面板显示 role / label / value / action 按钮与 JSON 参数框；
    `y901Dev.selectTree(id)` / `selectedTree()` / `dispatchTree(node, action, args)`
    / `lastAction()` 可驱动同一路径。`UiTree::node_semantics(id)` 搜索根树与浮层，
    `y901_tree_action_for` 只放行节点显式声明的动作，并复用正常命令与 Host 路由。
  - 帧统计默认关闭；开启后通过 `Collector::begin_frame_with(true)` 逐帧采样，
    关闭立即丢弃旧样本。`debug.input` 统计的是已经进入 `RawEvent` 队列的
    DOM 原始事件；`hostEvents` 只对 `y901_start*` 自带的演示 Host 有效。
  - 定向测试：`y901-backend-web` **79 lib + 8 golden**；
    `--features a11y` **97 + 8**；`--features webgl` **82 + 8**，均 0 failed。
    完整 Chrome smoke 扩为 **20 步 PASS**，第二十步验证 schema、runtime 列表、
    滚轮原始输入计数、统计关闭清空与重开采样，以及节点树标签、`queryTree`
    三种查询、`filterTree`、`role:` 过滤、过滤 0 行与清空恢复；再选中 `save`，
    验证 action 按钮存在、API / 页面按钮各只让 Host 命令 +1、非法节点 / 动作
    被拒绝且命令计数不变。实测 `panel:root`、25 节点 / 25 行、84 标签、
    `tree-query=12/12`、`tree-action=save:click/redraw`、`tree-ui-action=+1`。
  - 证据：`docs/evidence/cross-platform/web-debug-devtools-2026-12-02.log`
    （19,124 B）。
    这不是业务稳定契约，也不是 NVDA / 讲述人 / VoiceOver / Orca 真人读屏验收。
- **2026-12-02 Web ARIA 镜像可操作化**：
  - `AriaMirror` 在容器上挂长期存活的委托 `click`，从 `event.target` 向上
    `closest("[data-y901-id]")` 后只入队；`WasmRuntime::tick()` / rAF 在
    `frame_step` 前把动作转成 `UiEvent::Action { name: "click" }` 投给真实控件。
  - 手写绑定新增 `removeEventListener` / `Event.target` / `Element.getAttribute` /
    `Element.closest`；`dispose()` 先摘监听器再移除容器。当时只映射 `click`，
    不搬 DOM 焦点、不做文本编辑。
  - 定向测试 79 lib + 8 golden；`--features a11y` 97 + 8；`--features webgl`
    82 + 8，均全绿。
  - Chrome 程序化点击 `#y901-a11y-save` 后命令恰好 +1、`lastCommand=save`，
    `activeElement` 前后都是 `y901-ime`，镜像焦点唯一为 `save`；完整 smoke
    仍为 19 步 PASS。Firefox 159.0 / WebKit 27.2 均为 `ariaActivate=save/1`。
  - 证据：`docs/evidence/cross-platform/web-aria-activation-2026-12-02.log`、
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-aria-activation.log`。
    这不是真人读屏器验收，也未实现可编辑镜像或完整角色替换。
- **2026-12-02 Web 同帧 wheel 合并**：
  - `push_wheel` 只合并队尾连续、坐标与修饰键完全相同的 `Wheel`，delta 直接累加；
    换坐标、换修饰键或遇到按钮 / 键盘事件即停止合并，队列顺序不变。
  - 新增 2 条宿主测试；`y901-backend-web` 定向测试 78 lib + 8 golden 全绿，
    `--features a11y` 94 + 8、`--features webgl` 81 + 8 全绿。
  - 真实 Chrome 同一 task 同步派发 32 个 `wheel`，Host 恰好收到 1 个，
    合并 delta 为 `76.8000259399414`（≈ `1.2 × 32 × dpr`）；完整 smoke 仍为
    19 步 PASS，证据
    `docs/evidence/cross-platform/web-wheel-coalesce-2026-12-02.log`。
  - 合并后 Firefox 159.0 / WebKit 27.2 跨浏览器矩阵复跑无回归，证据
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-wheel-fix.log`。
- **2026-12-02 Web 高频 pointermove 合并**：
  - `push_pointer_move` 只合并队尾连续的 `RawEvent::MouseMove`，并更新为最新坐标；
    遇到 `MouseDown` / `MouseUp` / 键盘事件即停止合并，按钮操作顺序不变。
  - 新增 2 条宿主测试；`y901-backend-web` 定向测试 76 lib + 8 golden 全绿。
  - 真实 Chrome 同一 task 同步派发 48 个 `pointermove`，Host 恰好收到 1 个
    `MouseMove`；完整 smoke 仍为 19 步 PASS，证据
    `docs/evidence/cross-platform/web-pointer-coalesce-2026-12-02.log`。
  - 合并后 Firefox 159.0 / WebKit 27.2 跨浏览器矩阵复跑无回归，证据
    `docs/evidence/cross-platform/web-cross-browser-2026-12-02-pointer-fix.log`。
  - 仅合并 DOM 队列，不做跨帧采样；`cursor_at` 仍按实际派发移动做 O(n) 命中。
- **2026-12-02 Web 剪贴板降级收口**：
  - `navigator.clipboard.writeText` 现在返回 `Promise` 并挂一次性 `catch`；
    权限拒绝不会再留下 unhandled rejection。内部缓存仍先于系统写更新。
  - `clipboardnonsecure` 模式用 `http://y901.test` 验证无 `navigator.clipboard`
    时只剩 `execCommand`，强制同步失败不影响缓存，恢复后双向回环通过。
  - `clipboarddenied` 模式用 CDP 将 read/write 权限设为 denied，等待瞬时用户
    激活过期后验证真实 `NotAllowedError`；随后恢复 `execCommand` 完成真实回环。
  - 完整 smoke 十九步 PASS，证据
    `docs/evidence/cross-platform/web-clipboard-degrade-2026-12-02.log`。
    真实 Safari/macOS 与 OS 权限弹窗仍未验收。
- **2026-12-01 Web Fullscreen 真实现**：
  - `WasmWindow::set_fullscreen` 不再是默认空实现：进入调用
    `canvas.requestFullscreen()`，退出调用 `document.exitFullscreen()`；
    无用户手势或 `document.fullscreenEnabled=false` 时返回明确错误。
  - 异步 Promise 拒绝通过一次性 `catch` 写入线程本地状态，不留下 unhandled
    rejection；新增只读 `y901_fullscreen_probe()` 与 `y901_set_fullscreen(bool)`。
  - `www/fullscreen.html` + CDP `fullscreen` 模式成为 smoke 第十六步：先证明
    无手势调用被拒绝，再由真实按钮点击进入 canvas 全屏并退出。
    发布时 smoke 共 17 步，原 WebGL2 为第十七步；当前工作树已有第十八步多实例
    与第十九步剪贴板降级验收、第二十步开发者调试验收，完整 smoke 共 20 步。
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
  - 初始化失败自动回退 2D；运行期上下文丢失后不热切 2D，而是监听
    `webglcontextrestored`，重建 shader / program / VAO / buffer / texture，
    强制整帧上传并让静态界面重新出帧。
  - `y901_renderer_probe()` 暴露实际渲染器与上传计划；真实 Chrome 实测
    `webgl2`、首帧 `full`、空帧 `skip`、输入帧 `rects:1`。
  - 新增 `www/webgl.html`、CDP `webgl` 模式与 `web-smoke.ps1` 第十七步；
    WebGL2 截图与同页 2D 基线逐像素一致（`diff_pixels=0`）；2026-12-01
    追加 `WEBGL_lose_context` 实测 `lost=1 restored=1 rebuilds=1`，
    恢复帧 `full`，恢复前后截图 `diff_pixels=0`。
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
- **两级缓存上屏**（`present.rs` 重写）：Rust 侧 `Present::last_bgra` 逐像素比较出**真实脏窗口**；
  只在脏区做 BGRA→RGBA 转换，浏览器侧持久 `ImageData` 前缓冲只改脏窗口；静态界面
  `UploadPlan::Skip`（零通道转换、零跨界调用）；脏面积 > 60% 或块数 > 16 退回整帧。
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
| 窗口 / 事件 / 渲染 | ✅ | ❌ 未开始 | ✅（Xvfb + 真窗口用例；运行期 EGL/GLES3 实例化场景 + CPU 回退） | ✅（真 Chrome / Firefox / WebKit；可选 WebGL2 实例化场景 + 2D/纹理分层回退，默认 2D） | ❌ 未开始 |
| IME（中文） | ✅ | ❌ | ✅（IBus，非真机手验） | 🟡（CDP 组字 e2e 已过；OS 输入法与候选窗待手验） | ❌ |
| DPI / HiDPI | ✅ | — | ✅（XSettings/XRandR） | ✅（本机 dpr=2 实测） | — |
| 剪贴板 | ✅ | ❌ | ✅ | ✅ Chrome / Firefox 真实双向回环；WebKit MiniBrowser 外写 **SKIP**、外部粘贴通过；权限 / 真实 Safari 未验 | ❌ |
| 文件拖放 | ✅ `WM_DROPFILES` | ❌ | ✅ XDND 四步链路（Enter/Position/Drop/SelectionNotify）+ `XdndLeave` 真窗口集成测试 | ✅ 元数据 e2e（name/size/MIME；浏览器不提供绝对路径） | ❌ |
| 按键释放 / 长按重复 | ✅ `WM_KEYUP` + bit 30 | ❌ | ✅ `KeyRelease` + pressed bitmap / 真实释放时间识别 repeat | ✅ `keyup` + `KeyboardEvent.repeat` | ❌ |
| 多窗口 | ✅ `run_many` | ❌ | ✅ `run_many` | ✅ 同页多 canvas / runtime；Web 独立 OS 弹窗仍 ❌ | ❌ |
| 无障碍 | ✅ UIA + 实机 NVDA 回环/ASR | ❌ | 🟡 AT-SPI（机器可验，**真人听读屏器仍缺**） | 🟡 ARIA 镜像 + 容器委托 click 激活真实控件 + 只读焦点代理 + Tab/Shift+Tab 与表格 / TreeView / ListView / Tabs / ComboBox / MenuBar 键盘遍历 + 单/多行敏感值脱敏已过 AXTree；真人读屏器 / 可编辑镜像 / 完整角色替换未做 | ❌ |
| 弹窗（独立 OS 窗口） | 🟡 实验性原生表面 | ❌ | 🟡 实验性 `override-redirect` 表面 | ❌ | ❌ |

> **2026-12-04 更新**：Win32 与 X11 已各有实验性原生弹层首切片；窗口内 Overlay
> 仍是默认，Web 仍没有独立 OS 弹层。两者都只承载最上层非模态越界浮层，不复制
> 控件 / 焦点 / 语义树；X11 已实现指针与键盘 grab，弹层内外的鼠标与按键都回灌
> 主树，按键复用主窗口 keymap / IME / repeat；独立键盘焦点与独立无障碍窗口仍未
> 实现。更复杂的跨窗口拖拽和多原生浮层仍需单独立项。

---

## 4. 怎么验证（前四条必跑，第⑤条可选）

```powershell
# ① Windows 门禁（~8 分钟；无 GPU 时加 -SkipGpu）
powershell -File scripts/gate.ps1                       # 期望 GATE EXIT=0

# ② Linux 验收（在 WSL 里，需要 xvfb；默认 11 步 X11/AT-SPI/clippy）
powershell -File scripts/wsl-linux-verify.ps1 -IsolatedTarget           # 期望 11 步全 EXIT_0 + LINUX VERIFY: OK
powershell -File scripts/wsl-linux-verify.ps1 -Full -IsolatedTarget    # 全量含 ui/widgets/workspace，重写 linux-numbers.txt；WSL 默认强制 llvmpipe

# ③ Web 端到端（真 Chrome 无头；需要 www/pkg 与 Node >= 22；当前 21 步）
powershell -File scripts/web-smoke.ps1                  # 期望全量 PASS：非安全上下文/权限拒绝降级 + 多实例 + Fullscreen + WebGL2/2D 对拍 + 上下文恢复 + 原有交互/ARIA/集合/浮层 + 开发者调试

# ④ 发布就绪
powershell -File scripts/check-release-readiness.ps1    # 期望自动项全 PASS；BLOCKED 只剩人/凭据/工作树项

# ⑤ 可选跨浏览器（Playwright；不进入 Rust gate）
powershell -File scripts/web-cross-browser.ps1          # Firefox 全 PASS；WebKit 除外写剪贴板 SKIP 外 PASS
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
- Web 真机：缩放手势与移动端触摸惯性、操作系统中文输入法与候选窗，以及真实
  Safari/macOS 与 OS 权限弹窗。真实 Ctrl+C/V 已由 `scripts/web-smoke.ps1` 的 CDP 键盘
  序列覆盖（Y901 ↔ 外部输入框双向回环），双指同时按下也不会产生第二套主指针事件；
  基础单触摸 tap/drag、基础点击、可打印字符/Backspace、焦点隔离、IME 组字/提交
  已有机器验收；Tab/Shift+Tab、表格 / TreeView / ListView / Tabs / ComboBox /
  MenuBar 键盘路径也已有机器验收；Fullscreen API 的进入/退出已在无头 Chrome、
  Firefox 与 WebKit MiniBrowser 验证；“无手势进入必须拒绝”仅在 Chrome/CDP
  覆盖，Playwright 因自动激活记为 SKIP。非安全上下文与 CDP 剪贴板权限拒绝已由
  `web-clipboard-degrade-2026-12-02.log` 自动覆盖；OS 权限 UI 与真实 Safari 仍待手验。
- 无障碍：真实 NVDA + 回环 + ASR 已覆盖交互控件；静态列表浏览模式、
  初始告警播报时序、人耳主观自然度仍未覆盖。

### 5.3 弹窗（✅ Win32 / X11 实验性首切片）
- 默认仍是 `UiTree::popups` 的窗口内 Overlay。开启
  `PopupHosting::NativeWhenClipped` 后，只有最上层、非模态且越出客户区的浮层
  请求平台表面；控件、焦点、命中与语义树只有一份。
- Win32：owner-owned、`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，鼠标回灌、失焦
  关闭、失败回退，真实 `ComboBox` 越界点击回写已验。
- X11：独立 `override-redirect` 窗口 + 独立连接 / GC / 软光栅器，
  `TranslateCoordinates` 定位、`GrabPointer` 指针抓取、`GrabKeyboard` 键盘抓取、
  弹层内外鼠标与按键回灌、两路抓取冲突后 100ms→2s 退避重试与外部释放后自动恢复、
  失焦关闭与资源清理已在 Xvfb 真服务器验证；弹层关闭会先 `UngrabKeyboard`，
  再 `UngrabPointer`。按键交回主窗口后复用同一套 keymap、IME 与重复键判定。
  合入当轮 `real_window` 25+2 ignored，Linux 全量为 1608 passed（历史记录）。
- 剩余缺口：独立键盘焦点、独立无障碍窗口、跨窗口拖拽、多个同时原生浮层；
  Web 仍只能使用窗口内 Overlay。

---

## 6. 雷区清单（按「踩过的次数」排序）

### 6.1 工具与脚本
| 雷 | 症状 | 正确做法 |
|---|---|---|
| **PowerShell 5.1 `-File` 按 ANSI 解码** | 含中文的 `.ps1` 报一堆**误导性**语法错（如「`&&` 不是语句分隔符」） | 脚本存 **UTF-8 with BOM**（`web-build.ps1` / `web-smoke.ps1` / `wsl-linux-verify.ps1` 都是） |
| **`io.open(p,'w')` 立刻截断** | 后续校验抛异常 → 文件变 **0 字节**（STATUS.md、web-smoke.ps1 各一次） | 先写临时文件再 `os.replace`；或 `git checkout --` 恢复后重来 |
| `wsl -e bash -lc "..."` 吃引号 | 命令被截断，只输出 `---` | 用**单引号**包，或写 `.sh` 文件再 `wsl -e bash <file>`（`wsl-linux-verify.ps1` 采用后者） |
| `cargo` 输出走 stderr + `$ErrorActionPreference='Stop'` | 明明成功却抛 `NativeCommandError` | 临时 `$ErrorActionPreference='Continue'` 再查 `$LASTEXITCODE`（`gate.ps1` 顶部有注释） |
| WSL 与 Windows **共用** `F:\Y901\target` | 先是 cargo 抢锁；更隐蔽的是两边原生 rlib 写进同一 `target/debug`，Windows 随后报 `E0461 expected x86_64-pc-windows-msvc`（本轮真实踩到） | **一律加 `-IsolatedTarget`**，Linux 用 `/tmp/y901-target`；执行 `cargo clean` 后重跑 Windows 门禁 |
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
| 页面 `?v=` 缓存参数 | `www/*.html` 的**每个** `y901_shell.js` / `y901_shell_bg.wasm` 引用都要带同一版 `?v=`；`webgl.html` 用 `cacheTag` 同时拼动态 JS import 与 wasm |
| Web 渲染策略是「局部清屏 + 局部重绘 + 局部上屏」 | 静态帧零绘制 / 零转换 / 零上传；局部帧 `clear_rects()` 后直接 `tree.render()`，full 帧才整屏清屏 + 整树重绘；不要退回无条件 `invalidate_all()` |
| 剪贴板/指针的**时序假设** | 两处都依赖「DOM 事件早于下一帧派发」，改事件循环/改成同步派发会破坏它们（模块文档有完整时序说明） |
| **`putImageData` 脏区重载是 7 个实参** | `(imageData, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH)`。漏掉 `dx/dy` 时 native 编译与首次整帧上传都正常，浏览器第一次局部刷新才报 `Overload resolution failed`；golden 已锁定 |
| **wasm 可达代码禁用 `std::time::Instant::now()`** | `wasm32-unknown-unknown` 会 panic `time not implemented on this platform`；统一用 `web_time::Instant`。宿主单测发现不了，必须靠 wasm/浏览器 e2e |
| **`sync-doc-numbers.ps1` 只同步当前计数，不动历史行** | 带 `Linux` / `历史` / `旧口径` / `当轮` / `<!-- counts-exempt -->` 的行会跳过自动改写；历史数字必须由人保留并加豁免标记，完整 sync 不会再把历史行改成当前值 |
| **行内键值已纳入校验** | `passed=` / `ignored=` / `targets=` / `include_ignored=` 的 `key=N` 形式由 `$inlineFields` 统一检查与改写；新增字段只需在表里加一行，避免“换个写法就漏检” |

---

## 7. 关键文件地图

| 关心的事 | 去哪里看 |
|---|---|
| 全部状态与历史决策 | `docs/STATUS.md`（**倒序**，最新在最上；当前最新是「续一百三十三」） |
| 双平台路线图 | `docs/PLAN_T2_T3_2026-11-30.md` |
| Web 后端设计与限制 | `docs/WASM.md`（D1–D6 决策、§3.3 尺寸监听、§3.6 剪贴板、§3.7 开发者调试、§4 已知限制） |
| 五平台角色与约束 | `docs/PLATFORMS.md`、`docs/CROSS_PLATFORM_PLAN.md` |
| 数字权威 | `docs/evidence/numbers.txt`（Windows）、`linux-numbers.txt`（Linux 计数） |
| 本轮所有新增证据 | `docs/evidence/` 下按 `2026-12-03` / `2026-12-04` 检索（Windows 门禁 / 打包 / 发布就绪 / 正式发布 / 字形缓存性能）；Windows 最终为 `gate-v0.10.0-form-field-nested-2026-12-04.log` 与 `release-readiness-v0.10.0-form-field-nested-2026-12-04.log`；0.9.0 发布为 `publish-v0.9.0-2026-12-04.log` 与 `crates-io-v0.9.0-2026-12-04.log`；X11 最终为 `linux-verify-form-field-nested-2026-12-04.log`、`linux-x11-native-popup-keyboard-2026-12-04.log`、`clippy-x11-native-popup-keyboard-2026-12-04.log`、`linux-x11-focus-key-reset-2026-12-04.log`、`clippy-x11-focus-key-reset-2026-12-04.log`，历史指针专项为 `linux-x11-native-popup-grab-2026-12-03.log` 与 `linux-x11-native-popup-gpu-2026-12-03.log`；Web 最终为 `web-smoke-form-field-nested-2026-12-04.log`、`web-cross-browser-2026-12-03-tree-aria-final.log` 与 `web-feature-tests-tree-aria-final-2026-12-03.log`；历史证据保留用于追溯 |
| NVDA 实机音频验收 | `scripts/nvda-a11y-audio-smoke.ps1`（UIA + NVDA + 回环 + 可选 Whisper）；WAV/ASR JSON 在 `target/`，不提交 |
| Web smoke 的 CDP 探针 | `scripts/web-cdp-probe.mjs`（Node 22+ 内置 WebSocket；`title` / `interaction` / `webgl` / `fullscreen` / `multi` / `debug` / `clipboardnonsecure` / `clipboarddenied` / `focus` / `touch` / `ime` / `keys` / `drop` / `a11y` / `tab` / `table` / `collections` / `tabs` / `composites` / `overlays` 模式） |
| X11 拖放 | `crates/y901-backend-x11/src/xdnd.rs` + `window.rs` 的 `handle_xdnd` |
| Web 上屏 | `crates/y901-backend-web/src/present.rs`（两级缓存 + `damage_rects`）；`src/webgl.rs`（可选 WebGL2 实例化场景；失败时保留同一上下文的 BGRA 纹理上屏） |
| Web 剪贴板 | `crates/y901-backend-web/src/web_clipboard.rs` + `y901-shell/src/clipboard.rs` 的 wasm 分支；wasm 演示页通过 `WidgetClipboard::system()` 注入 |
| Web 真实交互 e2e | `www/interaction.html` + `y901_tree_probe()` / `y901_text_input_probe()` / `y901_event_probe()` / `y901_clipboard_probe()` + CDP `interaction` / `focus` / `touch` / `ime` / `keys` / `drop` 模式；`www/webgl.html` + `y901_renderer_probe()` + CDP `webgl` 模式；`www/multi.html` + 实例级探针 + CDP `multi` 模式；`www/debug.html` + `y901_debug_snapshot_for()` / `y901_debug_set_enabled_for()` / `y901_debug_runtimes()` / `y901_tree_probe_for()` / `y901_tree_action_for()` + CDP `debug` 模式 |
| Web 跨浏览器 | `scripts/web-cross-browser.ps1` + `scripts/web-playwright-smoke.mjs`（Playwright Firefox/WebKit；可选依赖，不进 Rust gate） |
| 门禁各步 | `scripts/gate.ps1`（每步都有「为什么加这一步」的注释） |

---

## 8. 接手第一小时建议（按顺序）

1. `git status` + `git log --oneline -8`：确认工作树状态、看清最近 8 个提交。
2. `powershell -File scripts/gate.ps1`：确认你拿到的基线是绿的（~8 分钟，先跑起来）。
3. 读 `docs/STATUS.md` 最新几节（续一百三十三~一百三十四）+ 本文档 §3 能力表。
4. `powershell -File scripts/wsl-linux-verify.ps1 -IsolatedTarget`：确认 Linux 侧也能跑（默认 11 步）。
5. 挑 §5 里一项开工；当前已发布基线是 `0.10.0`，下一版从 `0.11.0` 开始。

---

## 9. 发布状态（`0.10.0`）

`0.10.0` 已于 **2026-12-04** 发布。发布提交 `93b8f61` 已推送 `main`；
annotated tag object 为 `165790dd`，指向同一发布提交。
`人耳主观听感` 仍明确记为 SKIP，不冒充 PASS：

| 项 | 状态 | 需要什么 / 证据 |
|---|---|---|
| crates.io 凭据 | **PASS** | `cargo login` 已保存 |
| tag `v0.10.0` | **PASS** | annotated tag object `165790dd`，指向 `93b8f61` |
| crates.io 上的 `0.10.0` | **PASS** | 12 个 crate 均返回 `0.10.0` 且 `yanked=false` |
| 下游 consumer | **PASS** | `check-consumer.ps1 -Version 0.10.0` 编译通过 |
| docs.rs | **PASS** | `https://docs.rs/y901/0.10.0/` 返回 200 |
| GitHub Release | **PASS** | <https://github.com/901548/y901/releases/tag/v0.10.0> |
| 实机 NVDA 播报 | **PASS** | 真实进程 + 默认扬声器回环 + ASR，见 `a11y-nvda-audio-windows-2026-12-01.log` |
| 人耳主观听感 | **SKIP** | ASR 不能替代人耳对重音、停顿、自然度的判断 |

发布记录见 `docs/CRATES_IO.md`；本版说明见 `docs/RELEASE_NOTES_v0.10.0.md`；
上一版说明见 `docs/RELEASE_NOTES_v0.9.0.md`。
