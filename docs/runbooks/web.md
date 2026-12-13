# Web / wasm32 Runbook

本文覆盖浏览器中的 Y901 Web 后端（wasm32 + Canvas2D，可选 WebGL2）。Web 当前是
Tier 3：适合演示、触达和机器验收，不是产品级 Web 承诺。详细设计见
[`docs/WASM.md`](../WASM.md)。

## 1. 环境

- Rust **1.92+**，并安装 `wasm32-unknown-unknown` target。
- `wasm-pack`（推荐），或与 `wasm-bindgen` 版本匹配的 CLI。
- 任意静态 HTTP server；不要直接双击 `index.html` 用 `file://` 打开。
- 浏览器需要支持 Canvas2D；只有需要验证 `webgl` feature 时才要求 WebGL2。
- Web 不需要 C/C++ 编译器；wasm-bindgen 只负责 JS 胶水和 DOM 绑定。

安装工具：

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
```

## 2. 构建模板的 Web 入口

模板的共享页面在 `templates/y901-app/src/lib.rs`，浏览器入口导出为 `start()`，
页面在 `templates/y901-app/web/index.html`。

```bash
cd templates/y901-app
wasm-pack build --target web --out-dir web/pkg
python3 -m http.server 8000 --directory web
```

模板已包含 `LICENSE`、`LICENSE-MIT`、`LICENSE-APACHE`；复制成独立应用时请保留，
否则 `wasm-pack` 会再次提示缺少许可证文件。

Windows PowerShell 可用：

```powershell
python -m http.server 8000 --directory web
```

然后打开 `http://127.0.0.1:8000/`。页面必须通过 HTTP(S) 提供：
`web/pkg/` 的相对模块路径和 `.wasm` MIME 类型都依赖 server。

模板的 Web `Quit` 按钮会调用 `y901_dispose()` 停止当前 runtime；最终退出页面使用浏览器
标签页/窗口关闭。桌面模板的 Quit 是进程退出。若 `dispose` 发生在 rAF 回调或其它已借用
runtime 的同步栈内，Web 入口会先登记销毁请求，再用 `queueMicrotask` 在当前帧收尾：
runtime 从 registry 移除、rAF 停止、隐藏 IME 桥删除，canvas 本身保留。

## 3. 检查与测试

只编译检查（不需要浏览器）：

```bash
cargo check --manifest-path templates/y901-app/Cargo.toml \
  --target wasm32-unknown-unknown --offline
```

仓库模板检查（Windows）：

```powershell
pwsh -NoProfile -File scripts/check-template.ps1
pwsh -NoProfile -File scripts/web-template-smoke.ps1
```

仓库模板检查（Linux/WSL）：

```bash
bash scripts/check-template.sh
```

这两个命令默认都是完整检查，必须同时通过 native 和 wasm32。PowerShell 的
`-SkipWasm` 与 shell 的 `SKIP_WASM=1` 只做宿主检查，会打印
`TEMPLATE NOT FULLY VERIFIED` 并返回 2；Web 交付证据必须使用完整检查。
冷缓存环境用 `ONLINE=1 bash scripts/check-template.sh`；默认脚本是离线检查。

仓库已有的 Web 验收使用真实 Chrome、CDP 和 `www/` 页面：

```powershell
# 发布包：无调试导出，执行 wasm 体积门禁。
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
# 调试包：www/debug.html、语义树/action 探针和所有 smoke fixture 需要它。
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -DevTools
pwsh -NoProfile -File scripts/web-smoke.ps1
```

`web-build.ps1` 重建 `www/pkg`；`web-smoke.ps1` 依赖本机 Chrome/Edge 和已安装的 wasm
工具。默认 `-Profile dev` 只服务本地调试：脚本会报告实际大小并打印
`SKIP_RELEASE_BUDGET` 警告，不执行 release bundle hard budget；发布/CI 必须使用
`-Profile release`，默认及启用的 `-A11y` / `-Shaping` 产物都会经过
`check-wasm-budgets.ps1` 硬门禁。模板的 `wasm-pack` 构建是独立的 `web/pkg`，
不要与 `www/pkg` 混用。

参考应用 `examples/workbench` 的 Web release 体积也不能用它的 debug smoke
产物判断。单独执行：

```powershell
pwsh -NoProfile -File scripts/workbench-web-build.ps1
```

该脚本用 Workbench 自己的 `Cargo.lock` 选择 `wasm-bindgen`，构建
release + `a11y` 到 `examples/workbench/web/pkg-release`，去掉 name/producers
段后检查 `bundle_budget_workbench`（当前实测 **1,405,074 / 1,835,008 B**，
renderer/event/tree/debug/clipboard/text probe 在 release JS/WASM 中均不存在）。
`gate.ps1 -ReleaseEvidence` 会执行同一路径；默认框架 CI 的
`wasm-shaping-bundle` 不包含 Workbench。它和
`scripts/workbench-web-smoke.ps1` 的 debug 4.6 MB 产物是两条不同口径。

release 包的真实浏览器交互验收直接复用该产物：

```powershell
pwsh -NoProfile -File scripts/workbench-web-smoke.ps1 -Profile release -SkipBuild
```

它从 `index.html?profile=release` 加载 `web/pkg-release`，通过真实 ARIA DOM /
canvas / Ctrl+K 验证首帧、命令面板和焦点归还；不调用语义树、debug snapshot 或
renderer 探针，并要求 devtools 导出与页面调试桥都不存在。
`gate.ps1 -WebSmoke -ReleaseEvidence` 在独立预算复查后执行这一步；默认框架
CI 不包含 Workbench。证据
[workbench-web-release-smoke-2026-12-10.log](../evidence/cross-platform/workbench-web-release-smoke-2026-12-10.log)。

本地发布门禁同时覆盖该步骤：

```powershell
pwsh -NoProfile -File scripts/gate.ps1 -WebSmoke -ReleaseEvidence
```

`gate.ps1` 在 release 构建后执行 `-Profile release -SkipBuild`，完整日志固定为
`target/workbench-web-release-smoke.log`，缺少 release/PASS 标记直接失败。
`check-release-readiness.ps1 -PrePublish` 会单列 Workbench release smoke 的
PASS/FAIL，不能由主 Web smoke 或 debug workbench smoke 代替。

`-DevTools` 会显式启用 `y901/devtools`，让 `www/debug.html` 与 Web smoke 的
`y901_tree_probe*` / `y901_debug_*` 可用；该模式打印 `SKIP_RELEASE_BUDGET`，
不能作为发布证据。生产 release 路径会反向断言这些导出不存在。
`web-template-smoke.ps1` 会按模板自己的 `Cargo.lock` 选择匹配版本的
`wasm-bindgen`，构建模板 wasm，启动静态服务器与 headless Chrome，验证默认
runtime 注册、`quit` 后 registry 清空、rAF 停止且 `#y901-ime` 被删除。

发布门禁可覆盖 Web smoke/模板生命周期与强制 Web perf：

```powershell
# 推荐组合：严格 Web smoke + 强制 2D/WebGL perf
pwsh -NoProfile -File scripts/gate.ps1 -WebSmoke -WebPerf

# 仅 Web smoke
pwsh -NoProfile -File scripts/gate.ps1 -WebSmoke
```

`-WebSmoke` 严格要求 `web-smoke.ps1` 末行 `WEB SMOKE: PASS`，并追加模板生命周期
smoke 的 `[template-smoke] PASS`；不会把缺少浏览器或 wasm 工具当成通过。
`-ReleaseEvidence` 只接受严格 `WEB SMOKE: PASS`。普通无 GPU CI 若显式设置
`Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL=1`，smoke 必须输出
`WEB SMOKE: PASS (NON-RELEASE; ... WebGL 非硬件渲染 ...)`；gate 只在这种情况下
接受软件 WebGL，并把最终结论写成
`GATE NOT RELEASABLE (SKIP GPU: ...; SOFTWARE WEBGL: Web smoke non-release)`。
缺少显式许可、没有软件 WebGL 说明或 `-ReleaseEvidence` 模式下出现该标记都会失败。
`-WebPerf` 是 **opt-in、默认关闭**，要求已有 `www/pkg*` DevTools 产物和系统
Chrome；`gate.ps1` 会在 Web smoke 之后以 `-SkipBuild -Enforce` 调用
`web-perf.ps1`，覆盖 800x600/1920x1080 的 2D/WebGL 路径。缺少前置、预算失败，
或输出中没有 `[web-perf] overall: PASS (enforce=True)` 时都会显式 `FAIL`，不会
静默 SKIP。建议与 `-WebSmoke` 一起运行。

### 3.1 跨浏览器矩阵（自动矩阵 PASS，M2 仍 NON-RELEASE）

```powershell
pwsh -NoProfile -File scripts/web-cross-browser.ps1 -Browsers chromium,firefox,webkit
```

该矩阵使用 Playwright 驱动系统 Chrome、Firefox 与 WebKit MiniBrowser；Playwright
是可选依赖，不进入 Rust gate。2026-12-09 的本轮结果为：

- Chrome **158.0.8127.91**（系统 channel）、Firefox **159.0**、WebKit
  **27.2** MiniBrowser 均真实启动 **9 阶段、0 FAIL**；
- 三端 JSON 均为 `PASS`、`releasePass=true`、`skips=[]`；分组 SKIP 文件
  `SKIP_TOTAL=0`；
- `editable.composition` / `editable-textarea.composition` 由 DOM
  `CompositionEvent` 合成验证，`fullscreen.no-gesture` 在
  `navigator.userActivation.isActive=false` 后验证。

自动矩阵通过不等于 M2 发布通过：synthetic DOM composition 不是真实 OS IME，
WebKit MiniBrowser 不是 Safari/macOS；真实 Safari、OS 输入法、物理 GPU 与
[手工验收](web-manual-acceptance.md) 仍需单独执行。

### 3.1.1 原生 Safari release 门禁（已接入 CI，尚未取得运行证据）

`scripts/web-safari-smoke.mjs` 直接通过 W3C WebDriver 驱动 Apple 的
`/usr/bin/safaridriver`，加载 `examples/workbench/web` 的 release 构建，检查：

- 五个核心 ARIA 节点存在，且单窗口工具栏不存在；
- release bundle 不暴露 `y901_tree_probe*` / `y901_tree_action*` /
  `y901_debug_*` / `y901_renderer_probe*` / `y901_event_probe*` /
  `y901_clipboard_probe*` / `y901_text_input_probe*` / `y901_text_area_probe*`
  调试导出或页面桥；
- canvas 出现真实、非空且多色的界面像素；
- 真实点击 canvas 后，Ctrl+K 打开命令面板，`dialog > textbox + listbox > option`
  ARIA 结构正确，再按 Ctrl+K 关闭并把焦点归还给打开前控件。

入口是 `.github/workflows/safari.yml`，固定使用 `macos-15-intel`。该镜像上的
Safari 27.2 原生 WebDriver 会话已验证可用；`macos-26-intel` 当前存在
Safari 27.2 更新后无法创建空 WebDriver 会话的 upstream 回归，不能作为门禁。
Apple Silicon 的 `macos-26` 也是备选，但本仓库暂不依赖隐式镜像标签。

本地自检（任何平台，不需要 Safari）：

```bash
node scripts/web-safari-smoke.mjs --self-test
```

自检除了静态服务器与结果判定，还会启动一个无依赖的 mock W3C WebDriver，
完整跑一遍会话创建、execute/sync、canvas 点击、Ctrl+K 动作、截图与 DELETE
清理；另有一条“会话创建失败必须非零退出并写失败 JSON”的负向用例。它证明的是
探针协议链和失败边界，不证明真实 Safari。

macOS 实跑：

```bash
sudo /usr/bin/safaridriver --enable
COMMIT="$(git rev-parse HEAD)"
node scripts/web-safari-smoke.mjs --start-driver \
  --driver-command /usr/bin/safaridriver \
  --commit "$COMMIT" \
  --run-id "local-$(date +%s)" \
  --run-attempt 1 \
  --output-dir target/web-safari
node scripts/check-safari-evidence.mjs \
  --dir target/web-safari \
  --expected-head "$COMMIT"
```

该入口**没有 SKIP 模式**：Safari 会话创建失败、ARIA 不匹配、canvas 为空或
焦点未归还都会非零退出。真实运行必须提供 40 位 commit（`--commit` 或
`GITHUB_SHA`）、非空 run id 与 run attempt；失败（包括 provenance 不满足）
会在清理旧证据后写出 `safari-workbench-failure.json` 并返回非零。
`--allow-non-release-session` 只供自检里的 mock 会话使用，不能产出被证据
校验器接受的发布证据。截至 2026-12-10，本机只完成探针 `--self-test`；
尚未取得 macOS CI 的 `SAFARI_SMOKE_RESULT` 与截图，因此 Safari/macOS 仍是
`NOT RUN`，不能写成发布通过。

macOS workflow 在 smoke 之后调用 `scripts/check-safari-evidence.mjs
--require-release` 检查证据契约：`safari-workbench-result.json` 必须是
`profile=release` / `executionSource=github-actions` / `browserName` 为 Safari
（大小写不敏感），`debugSurfaceAbsent`、`focusReturned` 与 Ctrl+K 开合标记必须
为真；`commit` 必须是 40 位十六进制并匹配当前 HEAD（`--expected-head`），
`runId` / `runAttempt` 必须是非零十进制 GitHub run 标识，并且 `--require-release`
模式要求 `--expected-run-id` / `--expected-run-attempt` 必填（可由
`GITHUB_RUN_ID` / `GITHUB_RUN_ATTEMPT` 提供），再与 result JSON 逐项比对；
`generatedAt` 必须是 24 小时内的有效时间戳。
`browserVersion` 必须是数值 Safari 版本且不得来自 mock，`platformName` 必须
报告 macOS，失败标记不得残留；两张
`safari-workbench-*.png` 必须是结构完整的 PNG（IHDR/IDAT/IEND、chunk CRC），
尺寸至少 320x200，且 `screenshots.initial/final` 的字节数、宽高与 SHA-256
必须同时匹配实际文件；两张截图尺寸必须一致。result JSON 还须包含五个核心
ARIA 节点及其预期 `role`（`application`/`table`/`dialog`/`group`/`dialog`）、
`aria-hidden` 不得为真，以及 release 调试面、palette/listbox、canvas 像素与
焦点链的原始摘要，校验器会重算这些断言。smoke 每次启动前会清理旧结果，避免
上一次的成功 JSON 被当成本次证据。

该契约本身可在任何平台自检，包括 Chrome/mock、缺图、非 PNG、CRC 损坏、
哈希/尺寸不符、run id/attempt 缺失或不匹配、ARIA 节点缺失、错误 role、
aria-hidden 节点、调试导出泄漏与陈旧失败标记等负向用例：

```bash
node scripts/check-safari-evidence.mjs --self-test
```

只有契约检查通过后，artifact 才可作为 Safari 发布证据候选。
workflow 还会把本次 Safari 实际加载的 `examples/workbench/web` 复制到
evidence artifact 的 `bundle/` 目录；CI 与本机 readiness 都用
`--artifact-bundle-root` 对该副本重算哈希。这样校验的是 macOS runner
真正测试过的字节，而不是要求 Windows/Linux 重建出与 macOS 完全相同的
wasm（Rust 的 wasm codegen 与路径元数据不保证跨宿主逐字节一致）。
artifact 必须同时包含 `bundle/index.html`、`bundle/pkg-release/**`；
缺失或哈希不符仍直接 FAIL。
`check-release-readiness.ps1` 也会从 `target/web-safari`、
`target/safari-web-evidence` 或 `docs/evidence/cross-platform/safari-web-evidence`
寻找 `safari-workbench-result.json`，并以当前 HEAD 运行同一 checker 的
`--require-release --max-age-hours 24` 模式，同时传入显式的 run id/attempt；
本机若拿不到 run 身份必须传 `-ExpectedRunId` / `-ExpectedRunAttempt`，否则
readiness 直接 FAIL。本机 smoke 的 `executionSource=local` 结果不能冒充发布
证据，缺少 CI artifact 时 readiness 直接报 FAIL，而不是把 CI job 的绿色当成
Safari 验收。

### 3.2 Web 帧性能

说明与完整采样口径见 [web-perf.md](web-perf.md)。入口和默认采集命令为：

```powershell
pwsh -NoProfile -File scripts/web-perf.ps1
```

性能页 `www/perf.html` 使用开发者导出读取 `debug.profile`；脚本
`scripts/web-perf.ps1` 固定 Chrome `158` headless、`dpr=1`、
`visibility=visible`、`900 samples`。下表是更早已验证的 900 样本
`-Enforce` 结果；当前工作树的 `target/web-perf/summary.json` 是后续
600 帧 `COLLECTED` 采样（仅 2D 组合），不能用于复核该表。发布前需重新
执行 `-Enforce` 并归档 summary/raw 证据。

| 场景 | renderer | p95 | p99 | max |
|---|---|---:|---:|---:|
| 800×600 | 2D | 3.40 ms | 3.50 ms | 4.00 ms |
| 800×600 | WebGL | 0.20 ms | 0.30 ms | 0.60 ms |
| 1920×1080 | 2D | 10.30 ms | 11.30 ms | 11.60 ms |
| 1920×1080 | WebGL | 0.20 ms | 0.30 ms | 0.80 ms |

2D/WebGL 四组均 `budget_within=true`，WebGL 侧 p95 均 `<=0.30 ms`。WebGL
读数是 GPU 异步工作耗时，不能直接等同真实帧率。默认模式是 `COLLECTED`；
`powershell.exe` 5.1 实跑 `-Enforce` 已通过（退出码 0、
`overall_status=PASS`），也可通过 `gate.ps1 -WebPerf` 接入门禁。

边界：headless 不等同可见窗口；自动性能只覆盖 Chrome，Firefox/Safari 未纳入
perf 门禁；WebGL 软件渲染会被拒绝；长帧字段
`long_frame_threshold_us`、`long_frames`、`long_frame_ratio_ppm` 已导出，
完整口径见 [web-perf.md](web-perf.md)；`p50=0` 包含无工作 rAF
的帧，不能解释为“每帧都有零耗时工作”。

### 3.3 手动验收（M2 必需，当前未执行）

真实 OS 中文输入法、真实 Safari/macOS、可见窗口中的物理 GPU 和真实桌面窗口
管理器仍不能由当前自动矩阵证明。统一登记表、执行步骤、证据模板和
`releasePass` 判定见
**[web-manual-acceptance.md](web-manual-acceptance.md)**。

截至 2026-12-09，该表中的必需项均为 `NOT RUN`（未执行），因此即使 Chrome
`web-smoke` 与强制 Web perf 已通过，也不得把 M2 写成发布通过；WebKit
MiniBrowser、CDP 合成组字和 headless GPU 读数都不能替代这些人工行。

## 4. 日志和证据

| 位置 | 内容 |
|---|---|
| `docs/evidence/cross-platform/web-smoke-*.log` | 真实浏览器 smoke、CDP 和事件断言 |
| `docs/evidence/cross-platform/web-build-*.log` | wasm 构建与产物信息 |
| `docs/evidence/wasm-size-budget.txt` | wasm 体积基线 |
| `templates/y901-app/web/pkg/` | 模板生成物，已由模板 `.gitignore` 忽略 |

归档命令示例：

```powershell
$log = 'docs/evidence/cross-platform/web-smoke-' + (Get-Date -Format yyyy-MM-dd) + '.log'
pwsh -NoProfile -File scripts/web-smoke.ps1 2>&1 | Tee-Object -FilePath $log
```

失败时保留完整浏览器/CDP 输出，不要只看最后一个 `PASS`。

## 5. 调试快照 / action trace

这一节所有 Web 调试 API 都要求用 `-DevTools` 构建的 `www/pkg*`。默认生产包故意
不导出 `y901_tree_probe*` / `y901_tree_action_for` / `y901_debug_*`；页面报
“不是函数”时先检查构建模式，不要通过放宽发布包来绕过。

- 语义树、焦点和控件 value：在页面脚本（或 [www/debug.html](../../www/debug.html)
  这类已把模块导出挂到 `window` 的调试页）调用 `y901_tree_probe()`；多实例页面用
  `y901_tree_probe_for(instanceId)`。它内部只读 `UiTree::snapshot_json()`。
- 统一开发者快照：在页面脚本调用 `y901_debug_snapshot()`；多实例用
  `y901_debug_snapshot_for(instanceId)`。返回 JSON 包含 instance/tree/renderer/
  fullscreen/hostEvents/debug/runtimes 摘要，字段是诊断 schema，不承诺业务兼容。
  浏览器 console 可直接导出：

  ```js
  const snapshot = JSON.parse(y901_debug_snapshot());
  console.log(JSON.stringify(snapshot.tree, null, 2));
  ```

  `tree` 保留 Web 兼容字段 `focusOrderLen`、`tickSubscribers`、`dirtyFull`、
  `dirtyRects`，并合并 `schemaVersion`、`nodeCount`、`focus`、`hovered`、
  `viewport`、`dirty.{full,rectCount,area}`、`popups[]`、`nativeStack`、
  `actionTrace`、`duplicateIds[]`、`semanticRevision.{count,max,nonZero}`。
  其中 `popups[]` 含 `id/z/native/modal/rect/focus`；`nativeStack` 含
  generation、hosting、owner 与模态/可见层摘要。这些都是按需调用的只读诊断
  字段，不是业务稳定契约。
- UI action/event trace：`tree.actionTrace` 默认 `enabled=false` 且 entries 为空。
  页面可通过显式 WASM API 开启，多实例同样有 `_for` 入口：

  ```js
  y901_debug_set_action_trace_enabled(true);             // 默认实例
  y901_debug_set_action_trace_enabled_for('dev', true);  // 指定实例
  y901_debug_clear_action_trace_for('dev');              // 划新时间线

  const trace = JSON.parse(y901_debug_snapshot()).tree.actionTrace;
  console.log(JSON.stringify(trace, null, 2));
  ```

  该 trace 有界、显式开启，只含事件类别、目标 id、action 名、结果 flags、
  命令数量与前后焦点；不记录 Text/Composition 内容、action args 或
  Semantics value/description。宿主心跳 `UiEvent::Tick` 不写入 trace：有动画
  订阅者时 Tick 每 16ms 到达一次，写入 128 条环形缓冲会在约 2 秒内冲掉真实
  action；心跳请改看 `debug.ticks` / `tree.tickSubscribers`。
  `debug_snapshot_json()` 不会推进或改写 trace。
  [www/debug.html](../../www/debug.html) 已提供开启、关闭和清空控件；页面自动
  刷新默认关闭，避免每 500ms 全量快照干扰手工排查，需要时再勾选。
- 旧 host trace：`y901_debug_snapshot()` 的 `hostEvents.trace` 是宿主侧最近
  事件/命令元数据，容量有上限，始终开启。它只记录 Action/Command 的
  name/target/顶层参数形状，Text/Composition 只记录字符数；`Key::Char` 与
  `Key::Unknown` 不记录字符载荷，因此不会回显 action/command args 或可打印
  字符。复现前可调用 `y901_debug_clear_trace()`（多实例用
  `y901_debug_clear_trace_for(instanceId)`）清空它；它与上面的 UI action trace
  是两套独立缓冲。
- 需要分阶段渲染统计时显式开启 `y901_debug_set_enabled(true)`；它只影响后续采样，
  不是每帧自动序列化。开启后 `debug.profile` 同时可用：它与原生
  `Y901_PROFILE_JSON` 同 schema（`schema_version=1`），包含
  `p50_us` / `p95_us` / `p99_us` / `max_us` 与 `max_frame`。Web 的
  `max_frame.present_stage` 是 `canvas_blit`，不冒充原生
  `present_blocking`。关闭统计后 `debug.profile` 立即变回 `null`。
- `renderer.atlasPressureSchemaVersion` / `renderer.atlasPressureLimits` 报告
  128×128 图集压力回归的参考阈值，与 `ATLAS_PRESSURE_JSON.limits` 同一来源；
  它们是回归门限，不是当前实例的自适应上限。

先看浏览器 Console/Network，再看快照中的 `tree.focus`、`tree.dirty`、
`tree.popups`、`tree.nativeStack`、`renderer` 与 `hostEvents.trace`；不要只凭
截图判断控件状态。

### 5.1 无障碍（ARIA）镜像

Web 后端用可选 `a11y` feature 把语义树发布成隐藏 ARIA 镜像；它不抢真实焦点，
真实输入由隐藏 `#y901-ime`（单行）或 `#y901-ime-multiline`（多行）承接。
专用验收入口：

- [`www/a11y.html`](../../www/a11y.html)：基础角色、名字、值、焦点代理、表格与
  复合控件键盘路径。
- [`www/a11y-form.html`](../../www/a11y-form.html)：FormField required / invalid
  焦点代理、alert live region、敏感文案不泄漏，以及同一语义帧的 DOM freshness 修复。
- [`www/a11y-dock.html`](../../www/a11y-dock.html)：Dock 三条 `separator` 的
  方向/名字、默认激活后的 Dock 焦点与 `aria-activedescendant`、方向键调整后的
  数值和焦点代理播报同步。
- [`www/a11y-split.html`](../../www/a11y-split.html)：`SplitView` 单个
  `separator` 的方向/比例/动作、默认激活后的分隔条焦点，以及方向键从
  0.28 步进到 0.30 时的 `aria-valuenow`、Chrome AX 与焦点代理同步。
- [`www/a11y-slider.html`](../../www/a11y-slider.html)：`Slider` 的
  `slider` 角色、水平方向、0..1 范围、默认激活后的滑杆焦点，以及方向键
  从 0.40 步进到 0.45 时的 `aria-valuenow`、Chrome AX 与焦点代理同步。
- [`www/a11y-toggles.html`](../../www/a11y-toggles.html)：`Checkbox` / `Switch` /
  `RadioGroup` 的 `checkbox` / `switch` / `radio` 角色与 checked 状态、默认激活
  后的控件焦点、按角色播报的 `已勾选` / `已打开` / `当前单选按钮`，以及单选
  虚拟子项 `click → select(index)` 的活动后代与 Chrome AX 同步。
- [`www/a11y-composite-focus.html`](../../www/a11y-composite-focus.html)：
  Tabs / TreeView / ListView / Table / Accordion 虚拟节点的默认激活与父控件
  框架焦点标记、活动后代和 Chrome AX 同步；覆盖可排序表头默认激活路径、
  禁用手风琴节 no-op 与 Table 活动单元格定位/排序联动。真实 DOM 焦点始终
  留在隐藏 `y901-ime` 代理。`click + sort_column` 的动作声明由 widget 单测
  锁定，13f 锁定真实浏览器默认激活行为。
- [`www/a11y-date-picker.html`](../../www/a11y-date-picker.html)：
  DatePicker 的 combobox 折叠态、默认激活展开为 `grid`、7 个星期
  `columnheader`、活动日期格、焦点代理 `网格；当前单元格：…`，以及
  `ArrowRight` / PageUp / PageDown、越界日期 no-op、选择后关闭和焦点归还。
  combobox 固定暴露 `aria-haspopup="grid"`，展开时 `aria-controls` 指向
  当前快照里的日历根，收起后该属性消失；日期格在 DOM 与真实 Chrome AX 中
  都是 `gridcell`。上/下月按钮作为 `grid > row > gridcell > button` 虚拟节点
  暴露，真实点击只换月、不提交日期，边界时禁用。禁用控件不得打开弹层或
  抢焦。严格 smoke 第 13g 步锁定该路径；第 14 步同时锁定 ComboBox 的
  `listbox` 与 MenuBar 菜单项的 `menu` 弹层关系。

本地构建可用 `pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -A11y -DevTools`
（发布/证据使用 `-Profile release`）；`scripts/web-smoke.ps1` 会自行构建
`www/pkg-a11y` 并读取真实 Chrome AXTree。自动检查只证明 DOM/ARIA/AX 投影，
**不等于** NVDA / 讲述人 / VoiceOver / Orca 的人耳主观验收；后者见
[`docs/A11Y_ACCEPTANCE.md`](../A11Y_ACCEPTANCE.md)。

文本输入的镜像节点会声明 `aria-readonly="false"`，多行节点再声明
`aria-multiline="true"`；禁用控件声明 `aria-readonly="true"`。这只是语义，
不是 `contenteditable`：真实焦点仍在隐藏原生 IME 代理，镜像 `focused=false`。
Chrome AXTree 会把镜像 `div role=textbox` 的 value 换行折叠为空格，完整多行
正文仍以原生 `<textarea>` 为准。当前 smoke 同时断言镜像与原生代理两条 AX
路径，证据
[`web-smoke-2026-12-06-mirror-editable-semantics.log`](../evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。

### 5.2 真实 NVDA + Chrome 机器语音

Windows 上可进一步验证“真实读屏器是否对真实浏览器焦点产生语音事件”：

```powershell
powershell -NoProfile -File scripts/nvda-web-smoke.ps1
```

脚本会：

- 启动专用 profile 的真实非 headless Chrome（强制开启渲染器无障碍）与真实
  NVDA 2026.2；
- 等 NVDA 日志出现 `NVDA initialized`，把 Chrome 强制带到前台；
- 运行现有 CDP `textarea` 探针，读取真实 NVDA `speech.speak` 日志；
- 断言“备注 / 编辑框 / 多行 / 当前值”“切换目标 / 当前值：tail”
  “替换 完成 / 已选择”等播报，末行必须是 `NVDA_WEB_SMOKE_OK`；
- 只关闭命令行包含专用 profile 路径的 Chrome 进程，不碰用户浏览器。

证据默认写到
`docs/evidence/cross-platform/a11y-nvda-web-<日期>.log`；运行过程日志写到同目录
`a11y-nvda-web-run-<日期>.log`（用 `-EvidenceOut` / `-Log` 可覆盖）。

**边界**：这是真实 NVDA 机器语音事件，不是人耳对重音、停顿、自然度的主观验收；
也不是 Safari/macOS 或真实 OS 输入法候选窗验收。当前可编辑焦点面仍是隐藏原生
`<input>` / `<textarea>` 代理，ARIA 镜像仍为只读结构。Web 仍是 Tier 3。

## 6. 常见故障

| 现象 | 原因 | 处理 |
|---|---|---|
| `Failed to fetch dynamically imported module` | `web/pkg` 未生成或路径错误 | 在模板目录重新 `wasm-pack build --target web --out-dir web/pkg` |
| `WebAssembly.instantiateStreaming failed` | server 返回错误 MIME | 使用声明 `application/wasm` 的 server，或 `python -m http.server` 的静态服务 |
| `canvas id ...` / runtime 创建失败 | 页面没有 `id="y901-canvas"` | 模板页面必须保留该 id；多实例使用 `create_runtime_on` |
| 修改 Rust 后浏览器还是旧画面 | `pkg` 或浏览器缓存 | 重新构建并强制刷新；检查生成的 JS/wasm 时间戳 |
| 缺字/emoji 方块 | 系统字体或字体回退链缺失 | 检查浏览器加载的字体和 shaped 测试；先不要用截图掩盖缺字 |
| `Quit` 后页面还在 | Web 退出是 runtime dispose，不是关闭标签页 API | 关闭标签页/窗口完成退出；不要把 dispose 当成浏览器进程退出 |
| 移动端拖拽中断 | 缺少 `touch-action: none` | 检查 canvas CSS；模板已设置该属性 |

平台总体状态见 [`docs/PLATFORMS.md`](../PLATFORMS.md) 和
[`docs/WASM.md`](../WASM.md)。
