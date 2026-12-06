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
