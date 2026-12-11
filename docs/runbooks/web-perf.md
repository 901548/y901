# Web 帧性能门禁

`scripts/web-perf.ps1` 采集 Y901 Web 后端的帧工作耗时证据。它使用系统
Chrome 的原生 CDP；本机没有 Playwright 时不引入 npm 依赖，也不修改现有
`www/ticks.html` 验收页。

> **900 样本 `-Enforce` 历史验证（2026-12-09，NON-RELEASE）**：新增 `www/perf.html`、
> `scripts/web-perf.ps1` 与本 runbook。Chrome `158` headless、`dpr=1`、
> `visibility=visible`、`900 samples`；历史四组如下。`powershell.exe` 5.1
> 实跑 `-Enforce` 退出码 **0**，`overall_status=PASS`，四组
> `budget_within=true`。脚本以 UTF-8 BOM 保存，兼容 Windows PowerShell 5.1
> 的 `-File` 解码。
>
> 当前工作树的 `target/web-perf/summary.json` 是后续 600 帧 `COLLECTED`
> 采样（仅 2D 组合），不能作为复核下面 900 样本表格的当前证据。发布前需
> 重新执行 `-Enforce`，并归档 `summary.json`、raw JSON 和日志。

| 场景 | renderer | p95 | p99 | max |
|---|---|---:|---:|---:|
| 800×600 | 2D | 3.40 ms | 3.50 ms | 4.00 ms |
| 800×600 | WebGL | 0.20 ms | 0.30 ms | 0.60 ms |
| 1920×1080 | 2D | 10.30 ms | 11.30 ms | 11.60 ms |
| 1920×1080 | WebGL | 0.20 ms | 0.30 ms | 0.80 ms |

WebGL 的读数来自 GPU 异步工作耗时，不能直接等同真实帧率；`p50=0` 包含无工作
的 rAF 帧。默认模式仍为 `COLLECTED`；上面的四组数字来自 900 样本历史
`-Enforce` 结果。以上结果不构成 Safari、真实 IME 或物理 GPU 的发布证据。

## 运行

门禁：`pwsh -NoProfile -File scripts/gate.ps1 -WebSmoke -WebPerf` 会在 Web smoke 后以 `-Enforce` 复用已有 DevTools 产物执行同矩阵，缺 Chrome 或产物时直接 FAIL，不会静默跳过。

```powershell
# 默认：两尺寸、900 帧、120 帧 warmup、3 轮，只采集不硬失败
pwsh -NoProfile -File scripts/web-perf.ps1

# 使用已有 debug wasm 产物，快速采集一轮
pwsh -NoProfile -File scripts/web-perf.ps1 `
  -Sizes 800x600,1920x1080 `
  -Frames 600 -WarmupFrames 120 -Runs 1 -SkipBuild

# 开启初始预算门禁
pwsh -NoProfile -File scripts/web-perf.ps1 -Enforce

# 可选：未来启用长帧比例预算（ppm，默认 -1 表示不参与预算）
pwsh -NoProfile -File scripts/web-perf.ps1 -Enforce -LongFrameBudgetPpm 50000

# gate opt-in：需要已有 www/pkg* DevTools 产物，推荐与 WebSmoke 同跑
pwsh -NoProfile -File scripts/gate.ps1 -WebSmoke -WebPerf

# 干净缓存机器
pwsh -NoProfile -File scripts/web-perf.ps1 -Online
```

`gate.ps1 -WebPerf` 是 opt-in，默认关闭。它要求现有 `www/pkg*` DevTools 产物
和系统 Chrome，并在 Web smoke 步骤之后以 `-SkipBuild -Enforce` 调用本脚本；
缺少前置、预算失败或缺少 `[web-perf] overall: PASS (enforce=True)` 都会显式
`FAIL`，不会静默 SKIP。

默认会调用：

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release -DevTools
```

性能页依赖 `y901_debug_set_enabled_for`、`y901_debug_snapshot_for`、
`y901_renderer_probe_for` 等开发者导出，因此必须使用 `-DevTools` 构建。
生产 wasm 不导出这些符号。`-SkipBuild` 适合已经有对应 debug 包的本地迭代。

`-Sizes` 支持 `WIDTHxHEIGHT`，默认覆盖 800x600 与 1920x1080。窗口大小通过
CDP `Emulation.setDeviceMetricsOverride` 固定在页面导航前，`dpr=1`。每轮使用
全新 Chrome profile，并传入：

- `--disable-background-timer-throttling`
- `--disable-backgrounding-occluded-windows`
- `--disable-renderer-backgrounding`
- `--disable-features=CalculateNativeWinOcclusion,IntensiveWakeUpThrottling`

不传 `--virtual-time-budget`，不手工推进或合成帧。

## 采样口径

1. `www/perf.html?renderer=2d` 加载 `./pkg`；`?renderer=webgl` 加载
   `./pkg-webgl`。
2. 页面运行真实 `ticks` 场景（Spinner / Skeleton 连续动画），先做 warmup。
3. 关闭 debug stats，等待 2 个 rAF，确认旧 profile / renderStats 已清空。
4. 重新开启 debug stats；同一 JS task 内确认 `samples=0`、
   `window_frames=0` 后开始正式采样。
5. 等待指定 rAF 帧数，期间不反复读取诊断快照；结束后只取一次快照。
6. 校验 `debug.profile.samples`、画布背存储/CSS/viewport 尺寸、`dpr=1`、
   `visibilityState=visible`、`hidden=false`，以及上传/呈现/渲染计数。

`debug.profile` 字段：

- `samples`：当前 4096 样本环内的样本数；
- `window_frames`：自 profile 启动或上次 `report()` 以来的累计/报告窗口帧数，
  不是样本环大小；silent Web profile 不会按 report 重置；
- `p50_us` / `p95_us` / `p99_us`：最近 4096 个样本的整帧工作耗时，单位微秒；
- `max_us` / `max_frame`：桌面 `report()` 输出后重置，silent Web profile 不重置；
  超过 4096 帧后 max 可能来自已淘汰旧帧，不能与当前环分位数视为同一窗口；
- `long_frame_threshold_us`：长帧阈值，固定 `16700` 微秒；
- `long_frames`：当前 4096 样本环内严格大于阈值的帧数；
- `long_frame_ratio_ppm`：长帧比例，单位 ppm；空窗口时为 `null`；
- `max_frame`：最慢帧的 `had_work` / `need_layout` / `presented` /
  `total_frame` / `present_stage` / `present_stage_us` /
  `slowest_stage` / `slowest_stage_us`；没有可分离统计时
  `slowest_stage` 为 `null` 并带 `slowest_stage.unavailable` 原因。

这些分位数**不包含**等待下一帧的空闲时间。Web 的 `canvas_blit` 只是最接近的
上屏阶段，不能冒充原生 `present_blocking`；浏览器合成发生在 rAF 之后，wasm
侧不可观测。

长帧同样只按**帧工作耗时**统计，不等于浏览器 rAF 掉帧、显示器刷新缺失或
端到端交互延迟。比例分母是当前 4096 个样本，不是无限增长的运行帧数；
空窗口时 `long_frames` 与 `long_frame_ratio_ppm` 都输出 `null`，不伪造 0；
`window_frames` 也不等同于样本环大小。
最慢阶段来自同一最慢帧的真实 `RenderStats`，排除总和、GPU 异步执行和合成器；
仅开启 `Y901_PROFILE` 而未启用阶段统计时会明确显示 unavailable。

## 预算与输出

`-Enforce` 使用跨轮次中位数比较初始宽松预算：

| 尺寸 | p95 | p99 | max |
|---|---:|---:|---:|
| 800x600 | 8.0 ms | 12.0 ms | 25.0 ms |
| 1920x1080 | 12.0 ms | 16.7 ms | 33.4 ms |

长帧比例默认只报告，不进入 `-Enforce`。需要试验单独预算时可显式传
`-LongFrameBudgetPpm`（0..1000000，`-1` 为关闭）；脚本仍按每轮比例取中位数，
并且只在 `-Enforce` 下让超限导致失败。正式基线稳定前不要把该参数放进默认门禁。

**900 样本 `-Enforce` 历史验证（非当前 target 证据）**：`powershell.exe` 5.1
执行 `-Enforce`，退出码 **0**，`overall_status=PASS`，四组
`budget_within=true`。脚本保存为 UTF-8 BOM，Windows PowerShell 5.1 可直接以
`-File` 运行；发布前需重新跑该命令并归档证据。

不传 `-Enforce` 时仍显示 would-pass / over，但数据有效即退出 0。数据缺失、
页面 hidden、尺寸/DPR/样本不足、请求 renderer 与实际包不一致，始终退出 1。

输出：

- `target/web-perf/summary.json`：中位数、预算、环境、原始文件索引；每次运行
  会覆盖，发布证据需另存归档副本；
- `target/web-perf/<size>-<renderer>-run<N>.json`：每轮原始测量；
- `target/web-perf/<run>.node.log`：CDP runner 输出；
- 控制台表：耗时、长帧数/比例、最慢阶段，以及样本/上传/呈现/渲染/跳过计数；
  WebGL 另列 GPU 帧与图集上传。

每份 raw 证据包含 Chrome 版本、UA、headless 标记、GPU/`SystemInfo` 可用性、
请求与实际 renderer、画布像素/CSS 尺寸、DPR、visibilityState、采样数、
profile、计数器增量与校验结果。

## 不能伪造的边界

- **headless 不是可见窗口。** 它能检查 CPU 侧帧工作与画布上屏路径，但不等于
  真实用户桌面的 GPU 调度、合成器和显示器时序。
- **后台标签页不得作为门禁。** 即使关闭了节流，数据仍只接受
  `visibilityState=visible` 且 `hidden=false` 的样本，否则直接失败。
- **virtual time / 合成帧不得作为门禁。** 本脚本不生成帧、不推进虚拟时间；
  页面必须由真实 rAF 连续驱动。
- **WebGL 软件渲染不能冒充 GPU。** SwiftShader、llvmpipe、WARP 或
  Microsoft Basic Render 会在证据中标记；`-Enforce -Renderers webgl` 默认
  拒绝软件渲染。`-AllowSoftwareWebgl` 只能用于功能排障，不能声称真实 GPU 通过。
- **CI 机器差异。** 初始预算刻意宽松；发布门禁应固定机器类别、Chrome 主版本、
  预热/轮次，并使用中位数。单轮极值只能作诊断。
- **浏览器覆盖范围有限。** 本脚本只覆盖系统 Chrome。Firefox 与 Safari 需要
  各自的真实浏览器矩阵；Windows Playwright WebKit 是 MiniBrowser，不是
  Safari/macOS 验收。
- **长帧计数是诊断项。** `long_frames` / `long_frame_ratio_ppm` 已导出，
  但默认不参与硬门禁；只有显式设置 `-LongFrameBudgetPpm` 才进入 `-Enforce`。
  它们是工作耗时指标，不是 rAF 掉帧率。
- **`p50=0` 不是“零成本渲染”。** 它包含没有实际工作的 rAF 帧，必须结合
  `samples/window_frames`、上传/呈现/渲染计数一起解释。

## 相关文件

- `www/perf.html`
- `scripts/web-perf.ps1`
- `crates/y901-runtime/src/profile.rs`
- `crates/y901-backend-web/src/lib.rs`
- `crates/y901-shell/src/wasm_entry.rs`
