# Y901 0.14 开发路线图（进行中）

> 状态：**发布候选，NON-RELEASE**。起点为 `0.13.1` 已发布后的 `main`（`717fddd`），
> 该起点工作树干净；最终 docs-only CI `48088888703` 重跑后 11/11 全绿。
> 当前 0.14 工作树有大量未提交改动，工作区版本已统一为 `0.14.0`，尚未上传
> crates.io、未创建 tag。
> 本文定义范围与验收；各里程碑状态只记录已经落盘的实现和证据，未完成验收不勾选。
> 主题：**Developer Experience & Production Hardening**
> （开发者体验与生产加固）

## 0. 结论先行

0.13 已经证明 Y901 能承载一个只依赖公开 API 的多窗口参考应用，并把性能、
打包、Web 预算、semver 与三平台门禁接进了 CI。继续按“再加一个控件”扩张，
收益已经明显下降；0.14 应该解决三类更会影响长期使用的问题：

1. **开发者看不清程序在做什么**：调试探针、Web debug 页面和 action trace 已存在，
   但桌面端没有常驻 inspector，布局/命中/焦点/脏区/事件时间线没有统一视图，
   release 包也没有把调试入口彻底剥离。
2. **真实设备验证仍靠人肉记忆**：真实 IME 候选窗、物理多显示器 DPI、真实窗口
   管理器与真人读屏器仍是手工项；现有脚本大多只能发合成消息或读机器树。
3. **Web 仍是 Tier 3**：Chrome 自动 smoke 与 Chrome headless 帧性能强制基线已通过，
   Chrome/Firefox/WebKit MiniBrowser 的 9 阶段矩阵也已 `releasePass=true`、`skips=[]`；
   但 composition 是 synthetic DOM，Safari/macOS、真实输入法与可编辑 ARIA 镜像
   仍未达到“可发布承诺”的门槛。

因此 0.14 的主线是：

> **先把开发者排查问题的路径做完整，再把真实设备与 Web 的验收从“手工说明”
> 变成可重复的门禁；最后只补被参考应用证明需要的 API 与组件。**

## 1. 起点与判定依据

### 1.1 已确认基线

| 项 | 0.13.1 发布后 |
|---|---|
| 版本 / MSRV | `0.13.1` / Rust `1.92` |
| Windows | 2305 passed / 0 failed / 101 ignored / 269 targets；inventory 232 / 2397 |
| Linux | 2230 passed / 0 failed / 44 ignored / 269 targets；15/15 步 `EXIT_0`、`SKIP_COUNT=0` |
| Web release 体积 | default 1,062,110 B；a11y 1,265,277 B；shaping 1,779,497 B；webgl 1,133,851 B，均在预算内 |
| 严格门禁 | 本机 `GATE OK`（`shaped_d3d` 实跑、真实 Chrome Web smoke、Win32 UIA 9/9） |
| 发布 | crates.io 12/12、docs.rs 12/12、独立 consumer、GitHub Release 均通过 |
| 最终 CI | `717fddd` 的运行 `48088888703` 11/11 全绿 |

### 1.2 现有能力不是短板

- 组件已覆盖输入、表单、容器、数据、菜单、浮层、反馈与文本等 37 个公开模块；
- 多窗口会话 API、Win32/X11 原生弹层、AccessKit UIA/AT-SPI 桥、Web ARIA 镜像
  与同页多 runtime 都已落地；
- `DebugProbe`、`www/debug.html`、action trace、`RenderStats`、`Y901_PROFILE`
  已能提供机器可读诊断；
- 渲染已有 1080p 帧基准、10k/50k 树操作、10k 布局、图集压力与 Web 体积预算。

0.14 不需要重写这些稳定路径，只需要把缺口补成可验收的产品能力。

### 1.3 真实缺口

| 缺口 | 0.13 现状 | 0.14 处置 |
|---|---|---|
| 桌面 Inspector | `native_debug` 只是等一帧输出 JSON 的 smoke | 新增常驻可视 inspector，覆盖树、rect、焦点、命中链、脏区与事件时间线 |
| 调试面隔离 | `desktop-debug` 默认关闭，但 `UiTree` debug API 与 Web debug 导出仍可能与生产包共存 | 新增 `devtools` feature；release wasm 导出表必须无调试符号 |
| 诊断包 | 日志分散在 `eprintln!`、Web console 与 JSON 快照 | 一键生成脱敏诊断包（版本、后端、DPI、焦点、统计、最近 trace） |
| 真实 IME | Win32 只发合成 `WM_IME_*`；X11 IBus 是 Xvfb 下的协议级验证 | 真实微软拼音 / IBus 候选窗与切焦清空验收，脚本 + 人工步骤并存 |
| 物理多显示器 | 只覆盖 `GetDpiForWindow` 与合成 `WM_DPICHANGED` | 100% / 150% 跨屏移动、弹层重建、命中与字体一致 |
| 真实 WM / 读屏器 | Xvfb 默认无窗口管理器（2026-12-10 已补 Openbox 自动套件）；完整桌面 WM 未验；NVDA 有机器语音，Narrator/Orca 仍未系统覆盖 | 保留 Openbox 自动套件；再补一个完整桌面 WM；Narrator/NVDA/Orca 读屏矩阵 |
| Web 发布门禁 | Chrome 158.0.8127.91、Firefox 159.0、WebKit 27.2 MiniBrowser 的自动矩阵已 `releasePass=true`、`skips=[]`；但 composition 为 synthetic DOM，WebKit 不是 Safari，Safari/macOS 与真实 OS IME 未验 | Chrome + Firefox + Safari 的 `releasePass=true` 矩阵（含真实 IME 与 Safari） |
| Web 真实 IME | 仅 Chrome/CDP 合成组字 | Chrome/Firefox/Safari 的 OS 中文输入法矩阵 |
| Web 性能 | Chrome headless 强制基线已通过：`powershell.exe` 5.1 `-Enforce` 退出码 0，`overall_status=PASS`，四组 `budget_within=true`；仍只覆盖 Chrome | 固定机器/浏览器版本并明确 Firefox/Safari 不在自动 perf 门禁内 |
| 可编辑 ARIA 镜像 | 默认关闭实验，跨引擎自动矩阵用 synthetic DOM composition 通过，真实 OS IME 仍未验 | 只在跨引擎 IME、Safari、真人读屏与 AX 值全部通过后评估转正 |
| 组件/API | Accordion、StatusBar、DockLayout、Timer/UiTask 缺失 | 只补参考应用实际需要的 2–3 项，并加统一质量线 |
| 文档真相 | Quickstart 仍写 0.12.0 / “no shaping engine”；README 组件表与示例数过时 | 0.14 M0 一次性修正，并加自动校验 |

## 2. 发布目标

0.14.0 只有在以下结果同时成立时才可发布：

1. **开发者可自查**：桌面与 Web 都能用同一套诊断 schema 解释“为什么命中这个节点、
   为什么这一帧慢、焦点在哪里”，且 release 包不包含可写调试入口；
2. **真实设备可复现**：IME、多显示器、完整桌面 WM 与读屏器的验收有明确机器配置、
   脚本、证据与人工步骤，不再把合成消息写成真实设备结论；
3. **Web 有发布门槛**：至少 Chrome、Firefox 与 Safari/macOS 的发布路径
   `releasePass=true`，无未解释 SKIP；Web 帧性能与体积都有预算；
4. **API 有边界**：新增组件/调度 API 只服务参考应用的真实需求，具备键盘、语义、
   禁用态、主题、缩放、示例与测试；
5. **文档不撒谎**：README、Quickstart、组件目录、版本号、示例数与实际代码一致，
   并由脚本校验。

## 3. 里程碑

### M0：文档真相与 DevTools 隔离（P0，3–5 个开发日）

目标：先让新接手的人和环境看到的事实与代码一致，并把调试入口从生产面切开。

> **状态（2026-12-09）**：自动验收完成。生产 release 四包
> `default=1,000,367 B` / `a11y=1,223,037 B` / `shaping=1,718,369 B` /
> `webgl=1,074,122 B` 全部在预算内且无 `y901_tree_probe*` / `y901_debug_*`；
> `-DevTools` 测试包与模板 `devtools` feature 可构建，Web/template/shaping/
> editable-mirror 四条真实 Chrome smoke 均为 PASS。

#### 工作项

- **文档真相修正**
  - `docs/QUICKSTART.md` 的安装版本、shaping 能力描述与 next steps 更新到 0.13/0.14 现状；
  - 根 `README.md` / `README.zh-CN.md` 的版本、组件表、示例数量与 feature 说明校正；
  - 新增 `docs/COMPONENT_CATALOG.md`，从源码导出组件清单、示例、键盘/语义/feature 组合；
  - `sync-doc-numbers.ps1` 或新脚本校验 README/Quickstart 中的版本与计数。
- **`devtools` feature**
  - `DebugProbe`、Web `y901_debug_*` / `y901_tree_probe*` 导出、可写调试动作统一受
    `devtools` feature 控制；
  - 生产构建默认不含调试符号；示例与 CI 显式开启；
  - 增加 release wasm 导出表断言，防止调试入口回流。
- **诊断 schema 统一**
  - 桌面 `DebugSnapshot`、Web debug snapshot、`RenderStats` 与 action trace 共用
    版本化字段；
  - 明确哪些字段允许包含文本、哪些必须脱敏；新增隐私回归。

#### 验收

- `check-doc-links.ps1`、`sync-doc-numbers.ps1 -Check` 通过；
- release wasm 导出表无 `y901_debug_*` / `y901_tree_probe*`；
- 关闭 `devtools` 时，示例仍可编译（调试示例按 feature 跳过）；
- 诊断 schema 的桌面/Web 字段对齐测试通过；
- 不改变默认应用依赖图、像素基线或 release 体积预算。

### M1：原生 Inspector 与诊断包（P0，2 周）

目标：让开发者不靠猜，能在运行中的应用里定位布局、命中、焦点和性能问题。

> **状态（2026-12-09，工作树未提交/未推送；M1 核心验收完成，发布仍不可）**：
> Inspector 控制面、最近帧时间线与 Win32 软/D3D11、X11 GPU/CPU overlay 已接线。
> 最近帧时间线包含 p99、最慢帧、慢帧标红、阶段三态、阶段占比和最近 action
> 脱敏摘要；边界修复已完成：关闭态无分配、Close/SessionEnd 复位、打开时强制
> 后端采样并在关闭后恢复 probe 原值。相关验证为 `y901-runtime` lib **127 passed**
> （feature 组整包 **172 passed**）、`inspector_overlay` **1 passed**。最终回归
> 矩阵 14/14 PASS（exit 0）：UI **477 passed/23 ignored**、shell lib **24**、Win32
> **174 passed/2 ignored**、X11 **35**。默认 `F12`、`Esc`/`F12` 关闭、
> 方向键/PageUp/PageDown/Home/End 浏览及滚轮滚动已落盘；打开时消费业务输入，
> 关闭后零遍历，不进入业务命中、
> 焦点或无障碍树。`F2` 或面板右上角 `Export JSON` 按钮触发同一份脱敏诊断包，
> `DebugProbe::bundle_json`、`set_diagnostic_sink`、`request_diagnostic_bundle`、
> `take_diagnostic_bundle` 可用；Inspector 只发出导出请求，具体写文件、复制到
> 系统剪贴板或上报仍由应用 sink 决定，示例 sink 已同时写临时文件并复制剪贴板。
> Win32 真实窗口视觉 smoke 原文 **`NATIVE INSPECTOR SMOKE: PASS`**：open delta
> **28.47%**（mean **10.89**）、close delta **0.00%**；F2 诊断包 JSON 通过
> schema/privacy 断言。
> X11 真实 Xvfb 的 CPU 与 llvmpipe GPU 两条路径均 **PASS**：open AE
> **231735 / 231836**，close AE **0**；
> 证据在 `artifacts/x11-inspector-20261209-084745-final/`。该证据是 Xvfb + llvmpipe，
> 不是完整桌面 WM 或物理 GPU 验收。
> Web parity：`bundle_from_snapshot_json` 共享 allowlist；`devtools` 导出
> `y901_debug_bundle` / `y901_debug_bundle_for`，生产 wasm 不导出；`debug.html`
> 的 copy/download 已改为脱敏包。真实 Chrome smoke **28 阶段 PASS**，bundle
> 断言 schema/privacy/secret 全部 PASS。生产 Web 四包为 `default=1,000,367 B` /
> `a11y=1,223,037 B` / `shaping=1,718,369 B` / `webgl=1,074,122 B`，预算与
> 无 debug 导出断言通过。
> M1 桌面与 Web 核心验收已完成；完整桌面 WM/物理 GPU/真人读屏和完整 release gate
>（GPU skip 问题）仍未完成，保持**未发布**，M1 发布判定仍不勾选。
> 环境事实：`H:\backup` 当前可用；构建与临时目录仍固定在 `F:\Y901\target*`，
> 不要把仓库产物迁移到其他盘。

#### 工作项

- **常驻 Inspector overlay（核心完成）**
  - 快捷键开关（默认 `F12`，可在 `Options` 覆盖）；
  - 树浏览：id、角色、label、rect、可见性、clip/overflow、focusable；
  - 选中节点显示：布局盒、父子链、命中链、焦点链、active descendant、脏区；
  - 面板自身不参与业务命中与语义树；关闭态无分配，Close/SessionEnd 复位；
    打开强制后端采样，关闭恢复 probe 原值。
- **事件与帧时间线**
  - 把输入事件 → action → command → 布局 → 绘制阶段对齐到同一时间轴；
  - 最近帧时间线展示 p99、最慢帧、慢帧标红、阶段三态
    （Measured / Unavailable / NotApplicable）、阶段占比和最近 action 脱敏摘要；
  - 数据量有上限，默认不记录输入正文。
- **诊断包（API 与 Inspector 按钮完成）**
  - 一键复制/导出脱敏 JSON：版本、后端、DPI、窗口/焦点、树快照、最近 trace、帧统计；
  - 明确排除文本、剪贴板、IME 原文、文件路径等敏感字段；
  - 桌面与 Web 使用同一 schemaVersion。

#### 验收

- Win32 与 X11 真窗口手动检查：选中任意控件，rect/命中链/焦点链与实际一致；
- Web debug 页面复用同一字段；Chrome smoke 覆盖开关、选中、导出与脱敏；
- 关闭 inspector 时帧统计与像素基线不变；
- 诊断包不含测试注入的秘密字符串；
- `devtools` 关闭的 release 构建无法打开 inspector。

### M2：Web 发布门禁（P0，2–3 周）

目标：把 Web 从“Chrome 能演示”推进到“可重复验收的 Tier 2/3 发布路径”。

> **状态（2026-12-09，工作树未提交/未推送；NON-RELEASE）**：Chrome perf
> 强制基线 **PASS**；自动跨浏览器矩阵 `releasePass=true`、`skips=[]`；
> 真实 OS IME、Safari/macOS 与物理 GPU 未完成；原生 Safari workflow 已落地，
> 但尚无 macOS CI 运行证据；M2 不可发布。
>
> - **跨浏览器矩阵**：Chrome `158.0.8127.91`（系统 channel）、Firefox `159.0`、
>   WebKit `27.2` MiniBrowser 均真实启动 9 阶段、0 FAIL；两个 composition
>   阶段由 DOM `CompositionEvent` 合成验证，`fullscreen.no-gesture` 在用户
>   激活失效后验证。三端 JSON `releasePass=true`、`skips=[]`。synthetic
>   composition 不是真实 OS IME，WebKit MiniBrowser 不等于 Safari/macOS。
> - **Chrome perf 强制基线**：新增 `www/perf.html`、`scripts/web-perf.ps1`、
>   `docs/runbooks/web-perf.md`。Chrome `158` headless、`dpr=1`、
>   `visibility=visible`、`900 samples`；`powershell.exe` 5.1 实跑 `-Enforce`
>   退出码 **0**，`overall_status=PASS`，四组 `budget_within=true`。最终数字：
>   800×600 2D `3.40/3.50/4.00 ms`、800×600 WebGL `0.20/0.30/0.60 ms`、
>   1920×1080 2D `10.30/11.30/11.60 ms`、1920×1080 WebGL
>   `0.20/0.30/0.80 ms`。脚本为 UTF-8 BOM，兼容 Windows PowerShell 5.1。
>   WebGL 是 GPU 异步工作耗时，不能直接等同真实帧率；默认模式仍为
>   `COLLECTED`，强制门禁结果来自已通过的 `-Enforce`。
> - **Gate 接入**：`gate.ps1 -WebPerf` 已作为 opt-in 接入，默认关闭；要求已有
>   `www/pkg*` DevTools 产物与系统 Chrome，失败会显式 `FAIL`。静态守卫 5 条
>   已覆盖 opt-in 开关、Web smoke 后执行、强制矩阵参数、完整日志和退出码传播。
> - **Workbench release 体积**：新增 `scripts/workbench-web-build.ps1`，使用
>   `examples/workbench/Cargo.lock` 匹配的 wasm-bindgen 构建 release + `a11y`
>   到独立 `web/pkg-release`，去掉 name/producers 段并按
>   `bundle_budget_workbench` 硬门禁。2026-12-09 初次实测 1,413,367 B，
>   2026-12-10 复测 **1,405,074 / 1,835,008 B**；`gate.ps1 -ReleaseEvidence`
>   已接入；默认框架 CI 的 `wasm-shaping-bundle` 不包含 Workbench。debug smoke
>   约 4.6 MB 仍只作调试记录。
> - **Workbench release smoke**：2026-12-10 新增 `workbench-release` CDP 模式，
>   直接在 `web/pkg-release` 上验证真实 ARIA DOM、canvas 像素、单窗口工具栏、
>   Ctrl+K 命令面板与焦点归还；不调用树/快照/renderer 探针，并断言
>   `y901_tree_probe*` / `y901_debug_*` 及页面调试桥均未进入发布包。静态守卫与
>   `gate.ps1 -WebSmoke -ReleaseEvidence` 已锁定 `-Profile release -SkipBuild`
>   路径，debug 与 release 两条 smoke 均为 PASS；默认框架 CI 不包含 Workbench。
>   构建 release 包后复用同一产物 smoke，固定日志
>   `target/workbench-web-release-smoke.log`，PrePublish readiness 要求显式
>   PASS 行。本机 `-SkipGpu` 实跑已确认
>   `[gate] ok: Workbench release Web smoke passed`；整门禁随后只因工作树未冻结、
>   numbers 不能绑定 `WORKTREE_DIRTY=0` 而停止，符合 NON-RELEASE 边界。证据
>   [workbench-web-release-smoke-2026-12-10.log](evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。
> - **边界**：headless；仅 Chrome 自动性能；WebGL 软件渲染会被拒绝；
>   Firefox/Safari 未纳入 perf 门禁；长帧计数/比例与最慢阶段已导出
>   （`long_frames` / `long_frame_ratio_ppm` / `max_frame.slowest_stage`）；
>   `p50=0` 包含无工作 rAF。

#### 工作项

- **跨浏览器发布矩阵（矩阵已落地，发布判定未完成）**
  - Chrome、Firefox、Safari/macOS 的默认/a11y/WebGL 路径；
  - `releasePass=true` 才允许进入发布证据；无未解释 SKIP；
  - Playwright WebKit 只能标为 WebKit，不得冒充 Safari。
  - 原生 Safari 已新增 `.github/workflows/safari.yml` 与
    `scripts/web-safari-smoke.mjs`：`macos-15-intel` + 系统 `safaridriver`
    驱动 release Workbench，校验 ARIA、canvas、Ctrl+K 与焦点归还；没有 SKIP
    分支。真实运行强制 commit / run id / run attempt；证据契约还校验 commit
    绑定 `GITHUB_SHA`、时间戳、数值 Safari 版本与 macOS 平台。探针本机
    `--self-test` 已通过，但尚无 CI 实跑证据，不能勾选验收。
- **真实 IME 矩阵**
  - Chrome/Firefox/Safari 上使用 OS 中文输入法，覆盖 preedit、commit、切焦清空、
    连续组字、Backspace、全选替换；
  - 候选窗由浏览器控制，不自绘、不钉位；失败或不可自动化时明确写入手工步骤。
- **Web 性能门禁（Chrome 强制基线已通过，gate opt-in 已接入，跨浏览器/IME 未完成）**
  - 800×600 与 1080p 场景记录 frame p50/p95/p99、长帧、上传/提交次数；
  - Workbench release 包单独设体积预算（已落地：`bundle_budget_workbench`，
    release + `a11y`，CI 与 `gate.ps1 -ReleaseEvidence` 双重检查）；
  - 预算按固定浏览器/机器类别设定，噪声阈值与重跑策略写清楚。
- **可编辑镜像决策**
  - 只有跨引擎真实 composition、Safari、真人读屏器、AX value 全部通过后，
    才评估把 `web-editable-mirror` 移出实验；
  - 未通过则保持默认关闭，并在 WASM.md 固化边界。

#### 验收

- Chrome + Firefox + Safari/macOS 的发布矩阵 `releasePass=true`；
- 真实 IME 矩阵有机器/人工证据，合成 CDP 组字不再单独冒充真实 IME；
- Web 帧性能与 Workbench release 体积进入 CI 或发布检查；
- 可编辑镜像的结论（转正或继续实验）有明确证据与文档；
- 默认 Web 路径体积不超预算，失败时有可读降级。

当前核对：Chrome perf 强制基线已 `PASS`；Chrome/Firefox/WebKit MiniBrowser
的 9 阶段自动矩阵已 `releasePass=true`、`skips=[]`，但 composition 为 synthetic
DOM、WebKit 不是 Safari，真实 OS IME、Safari/macOS 与物理 GPU 未完成。原生
Safari release 探针和 `macos-15-intel` workflow 已落地，本机
`node scripts/web-safari-smoke.mjs --self-test` 与
`node scripts/check-safari-evidence.mjs --self-test` 通过；前者的自检内置无依赖 mock W3C
WebDriver，覆盖会话、Ctrl+K、截图、DELETE 清理、非 Safari capability 拒绝与
会话创建失败负向路径。真实运行强制 40 位 commit、run id 与 run attempt，
失败会写出诊断 JSON。证据契约已升级为 commit 绑定 `GITHUB_SHA`、有效时间戳、
数值 Safari 版本、macOS 平台、完整 PNG chunk/CRC、最小尺寸、宽高与 SHA-256
校验，并重算 ARIA 节点、release 调试面、palette、canvas 与焦点链摘要；workflow
仍会校验真实 Safari 的 result JSON 与截图。
但仍未取得 macOS CI 的 `SAFARI_SMOKE_RESULT` 与截图。Workbench release 体积
预算已进入发布证据门禁（1,405,074 / 1,835,008 B），但 M2 仍不可发布，
上述验收项均不勾选为发布通过。

### M3：真实设备与平台加固（P1，2 周，允许部分人工）

目标：把“合成消息通过”升级为“真实设备可复现”，并固化脚本与证据格式。

> **状态（2026-12-10，NON-RELEASE）**：当前工作树 Win32/UIA 原生弹层
> **9/9 PASS**；真实 NVDA 音频/ASR 首次尝试因桌面锁屏（`LockApp`/`LogonUI`、
> Tab 焦点落到锁屏界面、回环静音）失败，不构成读屏证据。解锁后已在同一工作树
> 重跑 **PASS**：预检为 `Default` 输入桌面，NVDA 2026.2 驱动 36 个 UIA 后代，
> 默认 Realtek 扬声器回环 118 s（peak≈0.971、RMS≈0.047），Whisper 识别中文
> 17 段，末行 `NVDA_AUDIO_SMOKE_OK`；证据
> [a11y-nvda-audio-windows-2026-12-10.log](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-10.log)。
> 这仍是机器语音/ASR，不是人耳主观听感。已新增共享
> `scripts/interactive-desktop-preflight.ps1`，音频与 Web NVDA 脚本会在
> 构建或启动应用之前识别锁屏/安全桌面并 `SKIP[ENV]`。当前日志绑定脏工作树，
> 不能据此勾选发布项。该归档还产生于 provenance 加固前，缺少
> `HEAD`/`WORKTREE_DIRTY`/脚本/NVDA/demo/WAV 哈希；严格 readiness 现在会
> FAIL，发布模式还要求本机 WAV 存在且实际 SHA-256 匹配，必须在干净树重取。
> **Windows 真实微软拼音已完成真机验收与双 TextInput 复验**：
> `scripts/win32-ime-acceptance.ps1` 在 Session 1、DPI 120、微软拼音
> `10.0.26100.9278` 下用真实鼠标点击和 `SendInput` 通过候选窗可见/靠近、
> 预编辑隔离、A→B 清空、A→B→A、候选跟随、提交、全选替换和 Backspace，
> 末行 `WIN32_IME_SMOKE_OK`；同 HWND 切焦采用取消请求 + TSF 失焦/恢复 +
> IME 世代过滤的组合收口，脚本未隔离单一 API 的因果贡献。候选窗筛选已绑定
> 目标窗口 PID + UI 线程，实测 `SoPY_Comp` 与 `ime_acceptance` 同进程同线程
> （owner=0），不再接受全局同名窗口。A→B 的 B 已改为
> 专用 `ime_acceptance` 示例的第二个单行 `TextInput`，并断言切焦后 A、B 的
> UIA Value 都为空。证据
> [验收日志](evidence/cross-platform/win32-ime-acceptance-2026-12-10.log)、
> [结果 JSON](evidence/cross-platform/win32-ime-result-2026-12-10.json)。
> 这仍只覆盖单显示器 Win32 微软拼音，**Web OS IME 与物理多显示器仍未完成**。
> 当前 result JSON 缺少 `provenance.head`/`worktreeDirty`/脚本/exe 哈希，
> 严格 readiness 会拒绝；发布前必须在干净树重跑并生成新日期证据。
> Xvfb + Openbox
> **3.6.1** 自动全量已 `PASS`（私有 Xvfb + llvmpipe，默认 293 passed / 7 ignored，
> `session_runtime --ignored` 4/4），证据
> [x11-openbox-2026-12-10.log](evidence/cross-platform/x11-openbox-2026-12-10.log)；
> 但完整桌面 WM（GNOME/KDE 等物理桌面）仍未验，不能写成物理桌面/GPU 证据。
> 会话生命周期自动回归本轮进一步补齐：Win32 增加 `SessionExitGuard` 并补
> 旧空入口 no-op；Win32/X11 均有单窗口与双窗口 close veto 汇总测试，X11
> 新入口在真实 Xvfb 下实跑。聚焦结果 Win32 lib **195/2 ignored**、
> `session_runtime` **7/0**；X11 lib **169/0**、
> `session_runtime --include-ignored` **9/0**。X11 ignored 会话套件已接入
> `linux-verify.sh` 第 16 步（私有 Xvfb）；平台级 Abort/`on_exit` 计数已由
> Win32/X11 各一条回归覆盖，干净树外部设备证据仍未完成，不能据此勾选 M3 发布项。

#### 工作项

- **Windows 真实 IME**：微软拼音候选窗、A→B→A 快速切焦、弹层 IME 锚点
  （2026-12-10：单显示器微软拼音功能层 PASS，候选窗/切焦/锚点/提交已覆盖；
  但归档缺 release-grade provenance，必须干净树重取；弹层组合场景仍需单独记录证据）；
- **物理多显示器 DPI**：100% / 150% 跨屏移动，主窗与原生弹层重建、命中和字体一致；
- **真实窗口管理器**：Xvfb + Openbox 自动套件已 PASS（装饰、关闭、EWMH 聚焦、
  20 轮无 XID/grab/root children 泄漏）；仍需一个完整桌面 WM（GNOME/KDE 等）
  验证物理桌面下的装饰、全屏与输入法时序；
- **读屏器矩阵**：Narrator、NVDA、Orca 至少各一条“焦点/名称/值/动作/播报”路径；
  Web 端补真人走查步骤；
- **会话生命周期硬化**：Win32/X11 旧 `run_session` 空初始列表保持 no-op，其他
  后端 unsupported；空启动走 `run_session_with_handle`，回调在协调器线程同步执行，
  只能提交 `open`/`quit` 等请求，不能等待 `Opened`/`OpenFailed`，无同步请求即
  结束。事件队列 256 上限、丢最旧并累计 `dropped_events`，`Ended` 一次、
  `CloseVetoed` 可否决，`Abort` 绕过 Host 关闭裁决；2026-12-10 已补
  Win32 旧空入口 no-op、Win32/X11 单/双窗口 close veto 汇总、X11 新入口
  实跑与两端 `on_exit` 一次性守卫单测；X11 ignored 会话套件已接入 Linux
  CI 第 16 步，仍需补平台级 Abort/`on_exit` 调用计数；
- **跨窗口剪贴板/拖放**：先写契约再实现进程内 typed payload；若范围过大，
  只固化边界并移到 0.15。

#### 验收

- 每项证据记录机器型号、OS 版本、DPI、输入法/读屏器版本与操作步骤；
- 合成消息与真实设备结果分开标注，不得混写；
- 20 轮开关窗口无 XID、grab、线程或事件队列泄漏；
- 会话生命周期测试全部脚本化；
- 跨窗口 payload（若实现）有 A→B、取消、多格式与外部 OS 拖放回退测试。

### M4：API/组件收口与 0.14 发布（P1，2 周）

目标：只补参考应用证明需要的 API，并用同一质量线发布。

> **状态（2026-12-11，工作树未提交/未推送；发布候选）**：
> `Timer` / `UiTask` / `CancelToken` 已实现，native 与 Web 共用 tick 预算；
> `UiTask` 克隆会生成独立的本地取消令牌；事件处理期间新调度的非零延迟任务
> 不会被本帧 `dt` 回溯扣减，并由 `next_timer_wait_after` 保持完整 deadline；
> `StatusBar` / `Accordion` 已完成并实际接入 Workbench 主窗口与偏好设置；
> 新增 `ui_task` 可运行示例与 [`COOKBOOK.md`](COOKBOOK.md)；
> 窗口位置、最小/最大客户区尺寸与可缩放性已覆盖 `Options` 启动期构建器、
> `SessionHandle::update_window` 运行期增量更新、`SessionEvent::WindowUpdateFailed`
> 失败回写；Win32 使用 `WM_GETMINMAXINFO`/样式位并夹紧启动尺寸，X11 使用
> `WM_NORMAL_HINTS`/`ConfigureWindow`，Web 明确 unsupported；窗口属性提供
> `clear_position` / `clear_min_size` / `clear_max_size` 显式清除路径。workspace
> 默认 **2527 passed / 101 ignored / 271 targets**、`--include-ignored` **2628 passed**；
> inventory **233 binaries / 2619 tests**。Runtime lib 102、Win32 201（2 ignored）
> 窗口相关回归通过；wasm32 全量检查、workspace clippy、Workbench 与 Web 严格
> smoke 均通过；本机 `gate.ps1 -WebSmoke` 输出
> `GATE OK`，`shaped_d3d`、模板 smoke、像素哈希、rustdoc 与在线 audit 0
> vulnerabilities 全过；脏工作树仍使该结论不能作为发布证据。另行补跑
> Win32 A11y smoke 全部 PASS；此前强制 Web 帧性能门禁 `PASS (enforce=True)`
> （2D + WebGL，800x600 / 1920x1080，3 轮 600 帧，无长帧）。Linux/Xvfb
> 直接全量 workspace 测试（2026-12-11，Xvfb + llvmpipe；16 步封装脚本
> `EXIT_0`，`SKIP_COUNT=0`）为 **2445 passed / 48 ignored / 271 targets**，
> `real_window` **76+2 ignored**。
> 2026-12-10 又复跑默认 `perf-gate.ps1 -Offline` **9/9 PASS**，summary
> `ok=true`、`releaseReady=false`（仅因脏工作树）；shaped p95 约 1.18–1.21 ms，
> atlas 112 帧 reset 0、热集重光栅化 0。该结果仍不是干净树发布证据。
> 当前证据仍绑定脏工作树，不能作为发布证据；M2 跨浏览器自动矩阵已
> `releasePass=true`，但真实设备项完成前不进入发布判定。
> `DockLayout` 按风险规则明确移到 0.15。工作区版本已升到 `0.14.0`，但发布
> 判定保持未勾选。
> 本轮 Menu/Table 收口：MenuBar 只接受左键同标题按下/抬起，切换标题先关闭旧
> popup，`Esc` 与外部回焦会清理真实浮层；ContextMenu `select` 严格校验索引并
> 关闭浮层。Table 正文/表头按列裁剪，零宽列不绘制文字，宽列校验错误与编辑
> 缓冲分行显示。平台双击间隔已由 Win32 `GetDoubleClickTime` 与 X11
> `Net/DoubleClickTime` 自动注入 `UiTree`；`Table`、`TextInput` 与 `TextArea`
> 的显式 `double_click_window` 仍优先；Web 因浏览器不暴露系统双击时间继续
> 使用 400ms 兜底。TextInput/TextArea 在失焦或整体换文本时清理双击候选，
> 三者统一采用包含边界；平台非零值与显式覆盖均有真实事件链回归。
> 聚焦验证：widgets lib **424 passed / 1 ignored**、`text_editing` **16 passed**，
> `--all-targets`、fmt、clippy `-D warnings` 均通过；PowerShell 5.1 严格 Web
> smoke **`WEB SMOKE: PASS`**（退出码 0），证据
> [web-smoke-2026-12-09-ps51-final.log](evidence/cross-platform/web-smoke-2026-12-09-ps51-final.log)。
> 上述结果仍绑定脏工作树，不能作为发布证据。
> 本轮又补了 `component_gallery`（MenuBar / SplitView / RadioGroup / TooltipHost /
> ScrollView / ContextMenu）、session 关闭门禁与未消费属性更新的失败回写，以及
> layout 后焦点顺序与索引合并的一趟遍历；当轮 Windows 默认全量增至 2461，
> 当轮 `--include-ignored` 为 2562，inventory 为 233/2553。
> 2026-12-10 发布卫生收口：根/Workbench 锁文件升级已 yank 的 `serde` /
> `pin-project-lite` 补丁版本，清理 `deny.toml` 的过期豁免；独立 path consumer
> 首次实跑抓到 `WindowRequest::Update` 的旧构造形状，修复后 5/5 通过，并已接入
> CI packaging job。该结果绑定脏工作树，仍不改变 NON-RELEASE 判定。

#### 工作项

- **调度与状态**
  - [x] `Timer` / `UiTask` / `CancelToken`，native 与 Web 共用唤醒语义；
  - [x] 未完成任务维持 tick 预算，禁止忙轮询；不引入全局 Store 或插件 ABI。
- **窗口属性（实现与默认全量回归完成）**
  - [x] `Options` 增加位置、最小/最大尺寸、可调整性；`SessionHandle` 支持运行期增量更新；
  - [x] 启动期尺寸按 min/max 约束夹紧，非法零尺寸/反向约束同步拒绝；
  - [x] Win32/X11 真实后端接线，Web 明确 unsupported，并回写 `WindowUpdateFailed`；
  - [x] 三平台能力不一致时明确返回 unsupported。
- **组件**
  - [x] `StatusBar`（P1，低风险）；
  - [x] `Accordion`（P1，布局/焦点改动可控）；
  - `DockLayout` 明确移到 0.15；
  - [x] Table：Tab/Shift+Tab 进入相邻格、程序化提交命令队列、正文/表头按列裁剪、
    宽列错误与编辑缓冲分层；
  - [x] MenuBar/ContextMenu：左键同标题状态机、popup 替换/关闭、`Esc` 与外部
    回焦协调、严格索引校验；
  - [x] 系统双击间隔自动读取：Win32 读取 `GetDoubleClickTime`，X11 读取
    XSettings `Net/DoubleClickTime`，建树后注入 `UiTree`；`Table`、`TextInput`
    与 `TextArea` 未显式覆盖时跟随平台值，Web 与读取失败路径保持 400ms 兜底。
- **文档与生态**
  - [x] 组件 catalog、cookbook、0.14 迁移索引；
  - [x] consumer 矩阵从“prelude + create_runtime”扩到真实组件、shaping/a11y/terminal；
  - [x] Workbench 实际使用 `StatusBar` / `Accordion`，不允许“做完了但产品不用”。

#### 验收

- 新增 API 有 rustdoc、示例、键盘/语义/禁用/主题/缩放测试；
- 参考应用实际使用新增组件；
- native 与 Web 的 Timer 唤醒、取消、关窗清理测试通过；
- 组件质量线与 `missing_docs` / clippy / 像素/布局断言全部通过；
- 0.14.0 走完整发布流程：tag、crates.io 12/12、consumer、docs.rs、GitHub Release。

## 4. 非目标

- 不做 GPU 字形/SDF/MSDF 重写：当前 CPU 图集约 32ns/字形、碎片 0.7%，
  shaped p95 约 1.2–2.2ms，尚无瓶颈证据；
- 不重写 Skyline/MaxRects 或把布局 HashMap 改成平铺 Vec；
- 不为“统一三后端”强改 Win32 D3D11 或重做 vsync/Present；
- 不实现浏览器 OS 级多窗口/独立弹层；
- 不把 `contenteditable` 可编辑镜像设为默认发布路径；
- 不自绘或钉位 IME 候选窗；
- 不做动态插件 ABI；
- 不把 WebKit MiniBrowser 结果写成 Safari/macOS 验收。

## 5. 风险与依赖

| 风险 | 影响 | 处置 |
|---|---|---|
| 没有 macOS/Safari 硬件 | M2 无法 `releasePass=true` | 已新增 `macos-15-intel` + 原生 `safaridriver` workflow；必须在 CI 实跑取得证据，否则把 Safari 标为 BLOCKED，不伪造 PASS |
| 真实 IME 自动化脆弱 | M2/M3 不稳定 | 机器辅助 + 人工步骤并存，证据记录输入法版本与操作 |
| Inspector 自身影响布局/性能 | M1 数据失真 | 面板独立层级、关闭零开销、手动对拍 JSON |
| Web 帧预算受 CI 噪声影响 | 门禁误红 | 固定机器类别、p95/p99、连续三轮与噪声阈值 |
| `devtools` feature 波及示例/CI | 构建矩阵变复杂 | M0 先切干净，示例显式 feature，release 导出表断言 |
| DockLayout 迫使布局/焦点大改 | 0.14 失控 | 直接移到 0.15；0.14 只保留 StatusBar/Accordion |
| 真实设备验收依赖人工 | 发布节奏不可控 | 每项拆成“脚本可自动”与“必须人工”两段，人工项有清单与证据模板 |

## 6. 建议排期

按单人 + AI 辅助估算：

| 里程碑 | 工期 | 可并行度 |
|---|---|---|
| M0 文档真相与 DevTools 隔离 | 3–5 天 | 高 |
| M1 原生 Inspector 与诊断包 | 2 周 | 中 |
| M2 Web 发布门禁 | 2–3 周 | 中，依赖 macOS/IME 环境 |
| M3 真实设备与平台加固 | 2 周 | 低，人工占比较高 |
| M4 API/组件收口与发布 | 2 周 | 中 |

合计约 **9–11 周**。若 Safari/macOS 或真实 IME 环境不可用，M2 的对应项标为
BLOCKED，不阻塞 M0/M1/M3/M4 的自动部分，但 0.14.0 不得宣称 Web 发布级支持。

## 7. 发布判定

0.14.0 发布前必须同时满足：

- [x] M0 文档/目录/版本校验通过，release wasm 无调试导出；
- [ ] M1 桌面与 Web 核心验收已完成；完整桌面 WM/物理 GPU/真人读屏与完整 release gate
  （GPU skip 问题）仍未完成，故不勾选；
- [ ] M2 Chrome/Firefox/Safari 发布矩阵 `releasePass=true`（当前自动矩阵
  Chrome/Firefox/WebKit MiniBrowser 已执行 9 阶段、0 FAIL、`skips=[]`，
  `releasePass=true`；原生 Safari workflow 已落地但尚无 CI 证据；composition
  为 synthetic DOM，WebKit 不是 Safari，Safari/macOS、真实 OS IME 与物理 GPU
  仍未验，故不勾选）；
- [ ] M3 真实 IME/多显示器/WM/读屏器证据落盘，合成与真实分开
  （当前 Win32 IME/NVDA 旧归档没有发布级 provenance，必须在干净树重取）；
- [ ] M4 新增 API/组件进入参考应用，质量线与迁移文档通过；
- [ ] Windows 严格 gate `GATE OK`、Linux 16/16、性能门禁、打包、deny、semver 全过
  （semver 必须在 workspace 与内部 path 约束统一 bump 到 `0.14.0` 后重跑；
  同版本 `0.13.1` 的预期失败见 [MIGRATION_0.14.md](MIGRATION_0.14.md) §9；
  本机脏工作树已于 2026-12-10 跑出性能 9/9，但发布判定仍要求干净树）；
- [ ] crates.io 12/12、docs.rs、consumer、GitHub Release 与 tag 验证完成。

