# Win32 Native Debug Probe Runbook

本文说明 Y901 原生桌面（当前以 Win32 为主）的进程内调试入口 `DebugProbe`。
它用于从后台线程请求**已完成帧**的统一诊断快照，不复制 `UiTree`，也不暴露
平台窗口句柄。

## 1. Feature 与 API

入口由 `desktop-debug` feature 控制，默认关闭。业务只使用 shell 门面：

```rust
use std::time::Duration;

use y901_shell::debug::DebugProbe;
use y901_shell::create_runtime;
use y901_runtime::Options;

let probe = DebugProbe::new();
probe.set_frame_stats_enabled(true);
probe.set_action_trace_enabled(true);

let background = probe.clone();
std::thread::spawn(move || {
    let snapshot = background.snapshot(Duration::from_secs(5))?;
    println!("{}", snapshot.json.dump());
    Ok::<(), y901_shell::debug::DebugError>(())
});

let options = Options::new("Y901 debug", 640, 320).debug_probe(probe);
create_runtime().run(host, build_tree, options)?;
```

没有绑定 probe 时，普通 `run_loop` 路径不会请求快照、序列化 JSON 或采集分阶段
统计；`DebugProbe` 的锁和条件变量只有在显式启用对应能力后才参与帧边界工作。

树级读取也是按需、一次性的：

```rust
// 完整语义树：主树 + 所有打开 popup；复用 snapshot_json 的脱敏。
let full_tree = probe.tree(Duration::from_secs(5))?;

// 只返回最小节点引用，不返回 label/value/description/state/props。
let buttons = probe
    .query(r#"role=button & label~="Save""#, 32, Duration::from_secs(5))
    .map_err(|error| error.to_string())?;
```

`tree` 不在 probe 内保留树副本：等待线程取走 JSON 后响应即删除。`query` 使用现有
`y901_ui::Query` 语法，遍历顺序固定为主树前序，然后按打开 popup 的 z-order 从底到顶。
调用方 `limit` 是硬上限；选择器中的 `limit=N` 只能进一步收紧，且最终不超过
`y901_ui::tree::DEBUG_QUERY_MAX_LIMIT`（4096）。敏感节点在匹配前把 `value`
替换为 `<redacted>`，查询是否命中不能用于推断真实值。

`limit=0` 在**选择器解析成功**后直接返回空结果；无效选择器仍然报
`InvalidSelector`，已关闭的 probe 仍然报 `Closed`。遍历成本另受
`y901_ui::tree::DEBUG_QUERY_MAX_VISITED`（16384 个节点）约束：即使命中很少，
查询也不会无限遍历整棵大树；达到预算后返回已遍历前缀的命中结果。popup 的
`z_index` 是**打开浮层**的开启顺序序号（0 最底），关闭但保留到下一次输入
sweep 的浮层不占序号，也不是平台原生表面索引。

### 生命周期与并发

- `DebugProbe::new()` 返回未绑定句柄；`Options::debug_probe(probe)` 在 runtime
  启动时绑定到**一个**窗口。
- 同一 probe 再次绑定另一个窗口会在 UI 线程得到
  `DebugError::AlreadyAttached`，runtime 启动失败。多窗口必须各用自己的 probe。
- `snapshot(timeout)` 可从任意后台线程调用。它等待一个**新** generation；
  多个并发请求可以共享同一次帧末采集。
- 不能在 UI 线程（例如 `build()`、窗口创建、`Host::idle`、控件事件回调）同步调用
  `snapshot`；否则返回 `DebugError::Reentrant`。平台后端会在 `build()` 前先标记
  UI 线程，因此这个保护也覆盖 attach 之前的阶段。正确做法是把 clone 交给后台线程。
- 平台标记 UI 线程后立即返回一个启动期 RAII 守卫。窗口创建、字体/后端初始化或
  `build()` 失败/panic unwind 时，守卫会 detach 并唤醒所有等待者；不会留下
  “已标记线程但永远到不了 attach”的半绑定 probe。`attach()` 成功后守卫放权给
  运行时 detach guard。
- 请求登记后会通过平台 waker 打断空闲等待。Win32 使用 `PostMessage(WM_NULL)`；
  X11 使用已有的 `woken` 标志（poll 切片最长 8ms）。因此默认 100ms 空闲等待
  不会让短 timeout 请求假超时。测试替身可通过 `WindowBackend::debug_waker`
  注入自己的 waker。
- 超大 `timeout` 无法用 `Instant::checked_add` 表示时返回 `DebugError::InvalidTimeout`，
  不会 panic。普通超时返回 `DebugError::Timeout`，并取消对应的 pending 请求。
- `tree` / `query` 的超时、关闭、UI 线程重入与 `snapshot` 相同。查询语法错误在登记
  UI 请求前返回 `DebugQueryError::InvalidSelector`，不会延迟到帧边界。
- runtime 退出时 guard 自动 detach。之后 probe 进入终态，`snapshot` 返回
  `DebugError::Closed`；`tree` / `query` 同样失败，且不能重新绑定。
- 超时请求会从内部队列取消；`snapshot` 超时后不会在下一帧继续发布无等待者的快照。
  若 UI 线程已经开始执行而结果迟到，结果会被丢弃，不会成为永久缓存。
- 每个帧边界最多执行 4 个树级只读请求；更多 `tree` / `query` 请求留到下一帧，
  避免大量后台查询在一帧内占满 UI 线程。
- `snapshot` 只在 pending request 存在时推进 `generation`。`generation` 是
  调试请求序号，不是帧号；`frame_id` 才是最近完成帧的 runtime 序号。
- UI 线程在序列化 JSON 前会捕获当前请求上界；序列化期间新登记的 `snapshot`
  一定等下一帧重新采集，不会收到早于登记时刻的旧样本。

## 2. 一次性示例

仓库示例：`crates/y901-shell/examples/native_debug.rs`。

```powershell
$env:CARGO_TARGET_DIR = 'target-agent-native-debug'
$env:CARGO_BUILD_JOBS = '1'
cargo build -p y901-shell --example native_debug `
  --features desktop-debug --offline
```

直接运行：

```powershell
target-agent-native-debug\debug\examples\native_debug.exe --stats --timeout-ms 20000
```

参数：

- `--stats`：请求分阶段 `RenderStats`，并等待 `debug.statsAvailable == true`。
- `--no-stats`：关闭 `RenderStats`，期望 `renderStats` 为 `null`。
- `--tree`：输出一次完整语义树，包含主树与打开 popup。
- `--query <expr>`：执行一次树查询；`--tree` 与 `--query` 互斥。
- `--limit N`：查询结果上限，只能与 `--query` 使用；默认 32。
- `--soft` / `--force-soft`：设置 `Y901_FORCE_SOFT=1`，不创建 D3D11 设备。
- `--timeout-ms N`：等待首帧快照的毫秒数；默认 20000，最大 86400000（约 24 小时）。

示例在前台跑正常平台事件循环，在后台等待一张 `frame.presented == true` 的
快照。得到目标快照后输出**单行 JSON**，然后以进程退出结束 smoke。这个退出方式
是有意的：前台线程通常已阻塞在平台事件循环内。

查询输出中 `query.limit` 与 `query.limitEffective` 都是叠加选择器
`limit=N` 和 4096 硬上限后的实际值；CLI 原始请求值只放在
`query.limitRequested`。

## 3. Smoke 脚本

```powershell
pwsh -NoProfile -File scripts/native-debug-smoke.ps1
pwsh -NoProfile -File scripts/native-debug-smoke.ps1 -Soft
pwsh -NoProfile -File scripts/native-debug-smoke.ps1 -NoBuild -TimeoutSec 30
```

默认行为：

- 构建到隔离目录 `target-agent-native-debug`，`CARGO_BUILD_JOBS=1`。
- 串行运行 stats-on、stats-off、完整树、脱敏查询、popup 查询和真实敏感值零命中
  查询，防止父进程继承的环境变量污染断言。
- 检查 `schemaVersion=1`、`generation>=1`、正 viewport、至少一张 presented
  帧、backend、action trace、stats 能力开关、`debug.profile` 与
  `atlasPressureLimits`。
- stats-on 要求 `renderStats` 是非空对象；stats-off 要求
  `debug.statsEnabled=false`、`debug.statsAvailable=false`、`renderStats=null`。
- 通过 example 注入的敏感 sentinel 验证 stdout/stderr、语义值/描述和 action
  args 没有进入快照。sentinel 不表示 node id 也安全，见 §6。
- 完整树必须包含打开的 `debug-popup`；查询结果只允许
  `id/role/rect/focused/sensitive/origin` 六个字段。
- `value~=redacted` 必须命中敏感节点，而 `value=<真实 sentinel>` 必须零命中。
- `-Soft` 强制软后端；默认运行允许 D3D11 不可用时自动回退，`backend` 字段会
  明确报告实际值。

脚本不会伪造 PASS：

- 非交互会话（`Environment.UserInteractive=false`）无法稳定创建真实窗口时，
  输出 `NATIVE DEBUG SMOKE: ENV UNAVAILABLE` 并 exit 2。
- 构建、超时、JSON 解析或断言失败时 exit 1。
- 全部通过时最后一行是 `NATIVE DEBUG SMOKE: PASS`。

### 3.1 原生 Inspector overlay（0.14 M1，核心验收完成，未发布）

Inspector 是 `devtools` 下的后端绘制 overlay，入口同时要求绑定
`DebugProbe` 与 `InspectorOptions`：`Options::debug_probe(probe)` +
`Options::inspector(...)`。示例：

```powershell
cargo run -p y901-shell --example native_inspector --features devtools
```

操作与边界：

- 默认 `F12` 打开/关闭；`Esc` 或 `F12` 关闭；`↑/↓`、`PageUp/PageDown`、
  `Home/End` 浏览，滚轮滚动；打开时 `F2` 或右上角 `Export JSON` 按钮请求导出
  脱敏诊断包。
- 导出按钮和 `F2` 共用同一条请求路径；点击按钮不会改变节点选择，也不会把
  点击泄漏给业务树。关闭/会话结束时未取走的导出请求会一起丢弃。极小视口下
  按钮、时间线、节点列表和详情区会夹在面板内且互不重叠。
- Inspector 位于业务树之外，不进入业务命中、焦点或无障碍树；打开时消费业务输入，
  关闭后不遍历业务树。面板显示树、rect、焦点链、命中链、脏区和帧时间线。
- 最近帧时间线显示 p99、最慢帧、慢帧标红、阶段三态（Measured / Unavailable /
  NotApplicable）、阶段占比和最近 action 脱敏摘要。
- 边界：关闭态无分配；Close/SessionEnd 复位；打开时强制后端采样，关闭后恢复
  probe 原值。
- 面板会刷新帧 p50/p95，因此打开期间画面持续变化，不应把它当成静态截图。
- Win32 软后端与 D3D11、X11 的 CPU 与 llvmpipe GPU 路径均已接线；X11 真 Xvfb
  的 CPU/GPU 两条路径均 PASS：open AE **231735 / 231836**，close AE **0**，
  证据在 `artifacts/x11-inspector-20261209-084745-final/`。这是 Xvfb + llvmpipe，
  不是真实 WM 或物理 GPU 验收。
- 面板只适合检查脱敏后的调试信息。不要把秘密放进会显示在 Inspector 中的
  id、label、description 或 action 名。

诊断包由 `DebugProbe` 在帧边界生成，只包含 allowlist 字段：

```rust
use std::sync::Arc;

probe.set_diagnostic_sink(Some(Arc::new(|bundle| {
    // bundle 已经脱敏：不含 label/value、文本输入、IME、剪贴板、路径或
    // action args。这里可以写文件、入队给后台上报线程，或复制到剪贴板。
    println!("{}", bundle.dump());
})));
```

打开 Inspector 后按 `F2` 或点击 `Export JSON` 即触发一次；也可以在后台线程调用
`probe.request_diagnostic_bundle()`，或在需要时同步调用
`probe.bundle_json(timeout, DiagnosticMeta { .. })`。同一帧的多次请求会合并。
`probe.take_diagnostic_bundle()` 可取走最近一份（取走语义）。
`native_inspector` 示例把包写到 `%TEMP%\y901-diagnostic-<pid>-<ms>.json`，并同时
复制到系统剪贴板；`Y901_NO_CLIPBOARD` 可禁用剪贴板写入。

Web parity 使用 `bundle_from_snapshot_json` 的共享 allowlist：`devtools` 构建
导出 `y901_debug_bundle` / `y901_debug_bundle_for`，生产 wasm 不导出这些符号；
`debug.html` 的 copy/download 已改为脱敏包。真实 Chrome smoke **28 阶段
PASS**，bundle 断言 schema/privacy/secret 全部 PASS。

相关验证：`y901-runtime --features desktop-debug --lib` **135 passed**、
`inspector_overlay` **1 passed**；`Export JSON` 请求清理和极小视口布局均有
定向回归。
最终回归矩阵 **14/14 PASS**（exit 0）：UI **477 passed/23 ignored**、shell lib
**24**、Win32 **174 passed/2 ignored**、X11 **35**。

自动视觉 smoke：

```powershell
powershell -NoProfile -File scripts/native-inspector-smoke.ps1
powershell -NoProfile -File scripts/native-inspector-smoke.ps1 -NoBuild -TimeoutSec 30
powershell -NoProfile -File scripts/native-inspector-smoke.ps1 -TargetDir target-agent-native-inspector
```

脚本默认构建到 `target-agent-native-inspector`，启动
`native_inspector.exe`，等待真实窗口后用 `PostMessage(WM_KEYDOWN/VK_F12)`
发送 `F12`（不依赖前台锁）；若窗口能置前则同时尝试置前；
通过 `PrintWindow`（失败时回退屏幕抓取）比较左侧面板区域，再发送一次 `F12`
确认关闭态恢复。底部时间线动画不计入左侧面板判定。`-NoBuild` 复用已有可执行文件；
`-TimeoutSec` 默认 30 秒。脚本会设置 `Y901_FORCE_SOFT=1`，使 GDI/PrintWindow
抓图稳定；这不改变 Inspector 代码路径，D3D11 接线由单元测试与手动运行覆盖。

本轮 Win32 实测原文：

```text
NATIVE INSPECTOR SMOKE: PASS
```

open delta **28.47%**（mean **10.89**），close delta **0.00%**，F2 诊断包 JSON 通过
schema/privacy 断言。

- 通过时输出 `NATIVE INSPECTOR SMOKE: PASS` 并 exit 0。
- 无交互桌面、无法取得前台焦点或截图不可用时输出 `SKIP[ENV]` 并 exit 0；
  非交互会话不能作为视觉验收证据。
- 构建、窗口创建、按键注入或视觉断言失败时 exit 1。

### 3.2 Win32 真实微软拼音 IME 验收（0.14 M3，PASS，未发布）

真实 TSF 验收入口：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/win32-ime-acceptance.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/win32-ime-acceptance.ps1 -NoBuild
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/win32-ime-acceptance.ps1 -OutputDir target-agent-win32-ime
```

前置条件：

- 必须处于可交互的普通桌面会话，不能锁屏或停留在 `Winlogon`/安全桌面；
- 系统必须安装微软拼音 TIP `{E7EA138E-69F8-11D7-A6EA-00065B844310}`；
- 脚本通过真实 `SendInput` 和真实鼠标点击切换 UIA Edit 控件，不合成
  `WM_IME_*`，也不接受 mock PASS；
- 启动前会构建 `ime_acceptance`。环境不满足时在构建前清理旧证据、写入带
  `HEAD` / `WORKTREE_DIRTY` / 脚本 SHA-256 的 `win32-ime-skip.json`，输出
  `SKIP[ENV]` 并 exit 0；这只表示未执行，不能作为验收证据。

脚本实测路径：

- 真实点击“备注”，用微软拼音产生 `SoPY_Comp` 候选窗，断言候选窗可见且靠近
  输入框；候选窗必须与目标窗口同 PID、同 UI 线程，当前机器实测 owner=0；
- 预编辑不得进入 UIA `Value`；焦点从“备注”切到另一个单行 `TextInput`
  “补充备注”后候选窗关闭，且 B 的 UIA `Value` 仍为空；再回到“备注”时
  预编辑为空；
- A→B→A 后仍可正常组合并提交“世界”；
- 候选窗随插入符移动，当前机器实测 `deltaX=40`；
- `Ctrl+A` 替换和 Backspace 各走一次真实提交路径。

通过时末行固定为：

```text
WIN32_IME_SMOKE_OK
```

证据文件写入 `target/win32-ime/`：`win32-ime-result.json`、
`win32-ime-acceptance.log`、`win32-ime-preedit.png` 与
`win32-ime-committed.png`。JSON 记录 OS、Session、DPI、输入法 CLSID/版本、
每项布尔断言、最终值、候选窗坐标及其目标 PID/UI 线程绑定；PNG 是真实屏幕抓图。
结果 JSON 还记录 `provenance.head` / `worktreeDirty`、脚本与构建 exe 的 SHA-256，
两张截图的 bytes/宽高/SHA-256；日志同时写入 `HEAD=`、`WORKTREE_DIRTY=`、
`SCRIPT_SHA256=` 与 `EXECUTABLE_SHA256=`。`check-release-readiness.ps1` 会校验
十项布尔断言、候选窗 PID/TID、这些 provenance/哈希、日志末行
`WIN32_IME_SMOKE_OK`，并按日期匹配归档的结果 JSON、日志和两张 PNG；
PNG 还会逐个 chunk 校验 CRC、IHDR/IEND 顺序与实际宽高。
缺少任一字段或截图哈希不符即 FAIL。
环境跳过则只会留下 `win32-ime-skip.json`；有效且绑定当前干净树的证据在
`check-release-readiness.ps1` 中为 **BLOCKED**，provenance 不完整或 HEAD/脏树
不符仍为 FAIL，不会把它当成 PASS。

**同 HWND 切焦的系统行为**：自定义控件共用顶层 HWND，Win32 不会因为控件级焦点
变化自动结束 TSF 组合。本轮端到端验收观察到：仅发取消请求时微软拼音可能接受
`ImmNotifyIME(NI_COMPOSITIONSTR, CPS_CANCEL)`，但候选窗仍留在屏幕上；实现因此
同时执行同线程 `SetFocus(NULL)` → `SetFocus(target)`，再推进 IME 世代并清空框架
镜像。当前脚本没有隔离“取消请求”和“焦点摘除/恢复”各自的因果贡献，所以这里只
记录组合行为，不把任一 API 单独写成充分条件。若恢复键盘焦点失败，后端保留
`ime_focus_restore_pending`，在后续事件/帧重试，而不是静默继续。该路径只处理同
HWND 内切焦；窗口级失焦仍由 `WM_KILLFOCUS` + IME owner 清理负责。

生产构建**不输出** IME 原始组合串或提交正文；静态守卫会扫描 `crates/` 下的
Rust 源，并拒绝重新引入 `Y901_IME_TRACE` / `[y901-ime]` 标记。验收日志中的
“世界”“你好”等内容是脚本固定测试夹具。

当前证据：[验收日志](../evidence/cross-platform/win32-ime-acceptance-2026-12-10.log)、
[结果 JSON](../evidence/cross-platform/win32-ime-result-2026-12-10.json)、
[预编辑截图](../evidence/cross-platform/win32-ime-preedit-2026-12-10.png)、
[提交截图](../evidence/cross-platform/win32-ime-committed-2026-12-10.png)。
这组已归档结果产生于 provenance/截图哈希加固之前，缺少新字段，因此仍是
**NON-RELEASE**；发布前必须在当前干净树上重跑脚本并重新归档。
该 PASS 只覆盖 Windows 10 25H2 build 26200.9711、Session 1、DPI 120、微软拼音
10.0.26100.9278 的单显示器路径；不代表 Web OS IME、Safari、物理多显示器、
完整桌面 WM 或真人读屏器验收。A→B 的 B 现在是 `ime_acceptance` 中的单行
`TextInput`“补充备注”：切焦后同时断言 A 和 B 的 UIA Value 都为空，因此覆盖
“旧组合串不落入另一个文本控件”的真机路径。runtime 的世代过滤另有定向单测。

## 4. JSON 摘要

顶层字段：

| 字段 | 含义 |
|---|---|
| `schemaVersion` | 当前为 `1`；调试 schema 不作为业务稳定契约 |
| `mode` | `snapshot` / `tree` / `query` |
| `generation` | 本次 probe 的单调快照序号 |
| `backend` | 实际上报的 `d3d11` 或 `soft` |
| `viewport` | 逻辑客户区 `{ width, height }` |
| `frame` | `id`、`elapsedUs`、`presented`、工作/布局/关闭标志 |
| `debug` | `statsEnabled`、`statsAvailable`、`actionTraceEnabled`、`profile` |
| `tree` | snapshot/query 模式为诊断摘要；tree 模式为完整 `snapshot_json()` |
| `diagnostics` | tree 模式保留原 `debug_snapshot_json()` 摘要 |
| `query` | query 模式的结果对象，含 `limit`、`count`、`nodes` |
| `renderStats` | 分阶段统计对象；未开启或本帧不可用时为 `null` |
| `atlasPressureSchemaVersion` | 图集压力字段 schema；当前为 `2` |
| `atlasPressureLimits` | 128×128 压力夹具的参考阈值（与测试同一来源） |

示例输出是单行；脚本从 stdout 中取最后一个以 `{` 开头的行后做 JSON 解析。
`frame.presented` 为 true 才表示已经过真实 present 路径。GPU 不可用而走软渲染
不是假通过，但调用方必须根据 `backend` 和操作日志说明原因。

`query.nodes[*]` 固定字段：

```json
{"id":"save","role":"button","rect":{"x":0,"y":0,"w":80,"h":24},
 "focused":false,"sensitive":false,"origin":{"kind":"main"}}
```

popup 节点的 `origin` 为 `{"kind":"popup","id":"menu","z":0}`，`z` 是打开 popup
中的视觉层序。输出不包含选择器原文，避免选择器里携带的敏感值被回显。

`statsAvailable` 要求后端真正接入强制统计能力并合并到本帧；只设置
`statsEnabled` 不代表统计一定有值。Win32 D3D11 与 CPU 软后端都支持本入口。

`debug.profile` 与 `Y901_PROFILE_JSON` 同 schema（`schema_version=1`）：
`p50_us` / `p95_us` / `p99_us` / `max_us` 是统计开启后的帧时分布，
`max_frame.total_frame` 与 `renderStats.stages.total_frame` 同名同义。
`max_frame.present_stage` 在 Win32 D3D11 / 软后端上是 `present_blocking`；
若没有可分离的上屏阶段则输出 `null` 与 `present_stage.unavailable` 原因。
关闭 probe 统计后 `debug.profile` 必须为 `null`，不会保留过期样本。

## 5. 隐私边界

`tree` 摘要是开发者诊断数据，不是完整的无障碍树导出。当前 trace/摘要约束：

- 不输出 Text/Composition 内容。
- 不输出 `Semantics.value` / `description`。
- 不输出 UI action args。
- `sensitive` 节点的敏感文本仍可能帮助定位问题，但**不要**把秘密放进 node id、
  action 名或其它诊断可见字段。
- 查询敏感节点的 `value` 只匹配 `<redacted>`；结果本身不含 value/label/state。
- `RenderStats` 只包含阶段耗时和计数器，不包含业务载荷。

`native_debug` 示例把 sentinel 写入敏感语义与 action args，并在
`SensitiveProbe` action trace 中走一次；smoke 会在完整 stdout/stderr 中检查它
不出现。新增诊断字段时必须保留这条守卫。

## 6. 定向验证

只验证 example 编译与 lint：

```powershell
$env:CARGO_TARGET_DIR = 'target-agent-native-debug'
$env:CARGO_BUILD_JOBS = '1'
cargo clippy -p y901-shell --example native_debug `
  --features desktop-debug --offline -- -D warnings
```

如果 clippy 被并行改动中的其它 crate 告警挡住，应报告准确的 `文件:行号` 和
lint 名；不要把 `-A` 覆盖当成绿色。

完整窗口 smoke：

```powershell
pwsh -NoProfile -File scripts/native-debug-smoke.ps1 -Soft
pwsh -NoProfile -File scripts/native-debug-smoke.ps1
```

实际运行时应至少成功一条真实后端路径。若只能运行 `-Soft`，报告必须写明
D3D11 不可用或显式选择软渲染的原因。
