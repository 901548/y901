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
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
pwsh -NoProfile -File scripts/web-smoke.ps1
```

`web-build.ps1` 重建 `www/pkg`；`web-smoke.ps1` 依赖本机 Chrome/Edge 和已安装的 wasm
工具。默认 `-Profile dev` 只服务本地调试：脚本会报告实际大小并打印
`SKIP_RELEASE_BUDGET` 警告，不执行 release bundle hard budget；发布/CI 必须使用
`-Profile release`，默认及启用的 `-A11y` / `-Shaping` 产物都会经过
`check-wasm-budgets.ps1` 硬门禁。模板的 `wasm-pack` 构建是独立的 `web/pkg`，
不要与 `www/pkg` 混用。
`web-template-smoke.ps1` 会按模板自己的 `Cargo.lock` 选择匹配版本的
`wasm-bindgen`，构建模板 wasm，启动静态服务器与 headless Chrome，验证默认
runtime 注册、`quit` 后 registry 清空、rAF 停止且 `#y901-ime` 被删除。

发布门禁同时覆盖两套 Web 证据：

```powershell
pwsh -NoProfile -File scripts/gate.ps1 -WebSmoke
```

该模式严格要求 `web-smoke.ps1` 末行 `WEB SMOKE: PASS`，并追加模板生命周期 smoke
的 `[template-smoke] PASS`；不会把缺少浏览器或 wasm 工具当成通过。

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

本地构建可用 `pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -A11y`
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
