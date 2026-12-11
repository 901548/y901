<#
.SYNOPSIS
  采集 Y901 Web（Canvas2D / 可选 WebGL2）的帧工作耗时门禁证据。

.DESCRIPTION
  使用系统 Chrome 的真实 CDP，不引 Playwright / Puppeteer / npm 依赖。
  每组（尺寸 × renderer × 轮次）启动全新的 headless Chrome：

  - 固定 viewport（默认 800x600、1920x1080），deviceScaleFactor=1；
  - 关闭后台 timer / occluded window / renderer 节流；
  - 连续运行 ticks 场景，先 warmup，再关闭并重开 debug stats 清空 profile；
  - 采集 600..1200 帧，样本不超过 4096；
  - 记录 debug.profile 的 p50/p95/p99/max、长帧计数/比例、最慢帧阶段，
    以及上传/呈现计数；
  - 每轮输出 raw JSON，多轮取中位数；
  - 长帧比例默认只作诊断；`-LongFrameBudgetPpm` 是保留的可选预算入口；
  - `-Enforce` 才让预算失败返回非零；默认只采集并显示 would-pass。

  这是 Web 帧工作耗时门禁，不是端到端视觉/交互 smoke，也不替代
  `scripts/web-smoke.ps1`。headless、后台标签页、virtual time 与合成帧
  都不能被冒充为真实前台 GPU 验收。

.EXAMPLE
  pwsh -NoProfile -File scripts/web-perf.ps1 `
    -Sizes 800x600,1920x1080 -Frames 900 -WarmupFrames 120 -Runs 3

.EXAMPLE
  pwsh -NoProfile -File scripts/web-perf.ps1 `
    -SkipBuild -Frames 600 -Runs 1

.EXAMPLE
  pwsh -NoProfile -File scripts/web-perf.ps1 -Enforce -Renderers 2d
#>
[CmdletBinding()]
param(
    [string[]]$Sizes = @('800x600', '1920x1080'),
    [ValidateRange(600, 1200)]
    [int]$Frames = 900,
    [ValidateRange(1, 600)]
    [int]$WarmupFrames = 120,
    [ValidateRange(1, 9)]
    [int]$Runs = 3,
    [string[]]$Renderers = @('2d'),
    [int]$LongFrameBudgetPpm = -1,
    [switch]$Enforce,
    [switch]$Online,
    [switch]$SkipBuild,
    [switch]$AllowSoftwareWebgl
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($LongFrameBudgetPpm -lt -1 -or $LongFrameBudgetPpm -gt 1000000) {
    throw "LongFrameBudgetPpm 必须在 -1（关闭）或 0..1000000 之间"
}

$root = Split-Path -Parent $PSScriptRoot
$targetRoot = [IO.Path]::GetFullPath((Join-Path $root 'target'))
$outDir = [IO.Path]::GetFullPath((Join-Path $targetRoot 'web-perf'))
$targetPrefix = $targetRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) +
    [IO.Path]::DirectorySeparatorChar
if (-not $outDir.StartsWith($targetPrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw "拒绝在 target 之外写性能证据：$outDir"
}
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$utf8 = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = $utf8
$OutputEncoding = $utf8

function Write-Step([string]$Message) {
    Write-Output "[web-perf] $Message"
}

function Test-PathInsideTarget([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    return $full.StartsWith($targetPrefix, [StringComparison]::OrdinalIgnoreCase)
}

function Remove-TargetPath([string]$Path) {
    if (-not (Test-PathInsideTarget $Path)) {
        throw "拒绝清理 target 之外的路径：$Path"
    }
    Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction SilentlyContinue
}

function Get-FreeTcpPort {
    $listener = [System.Net.Sockets.TcpListener]::new(
        [System.Net.IPAddress]::Loopback,
        0
    )
    try {
        $listener.Start()
        return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
    } finally {
        $listener.Stop()
    }
}

function Get-Median([double[]]$Values) {
    if ($null -eq $Values -or $Values.Count -eq 0) {
        return $null
    }
    $sorted = @($Values | Sort-Object)
    $mid = [int][Math]::Floor($sorted.Count / 2)
    if (($sorted.Count % 2) -eq 1) {
        return [double]$sorted[$mid]
    }
    return ([double]$sorted[$mid - 1] + [double]$sorted[$mid]) / 2.0
}

function Get-RunNumber($Run, [string]$Path) {
    $value = $Run
    foreach ($part in $Path.Split('.')) {
        if ($null -eq $value) { return $null }
        $property = $value.PSObject.Properties[$part]
        if ($null -eq $property) { return $null }
        $value = $value.$part
    }
    if ($null -eq $value) { return $null }
    return [double]$value
}

function Get-MedianPath($Runs, [string]$Path) {
    $values = @(
        foreach ($run in $Runs) {
            $value = Get-RunNumber $run $Path
            if ($null -ne $value) { $value }
        }
    )
    return Get-Median ([double[]]$values)
}

function Get-ConsensusStage($Runs) {
    $stages = @(
        foreach ($run in $Runs) {
            $maxFrame = $run.measurement.profile.max_frame
            if ($null -eq $maxFrame -or $null -eq $maxFrame.slowest_stage) {
                '<unavailable>'
            } else {
                [string]$maxFrame.slowest_stage
            }
        }
    )
    if ($stages.Count -eq 0) { return $null }
    $unique = @($stages | Select-Object -Unique)
    if ($unique.Count -ne 1) { return 'mixed' }
    if ($unique[0] -eq '<unavailable>') { return $null }
    return $unique[0]
}

function Format-Ms($Microseconds) {
    if ($null -eq $Microseconds) { return 'n/a' }
    return ('{0:F2}' -f ([double]$Microseconds / 1000.0))
}

function Format-MedianNumber($Value) {
    if ($null -eq $Value) { return 'n/a' }
    return ([double]$Value).ToString(
        '0.#####',
        [System.Globalization.CultureInfo]::InvariantCulture
    )
}

$sizeSpecs = @()
$seenSizes = @{}
$sizeInputs = @(
    foreach ($item in $Sizes) {
        foreach ($part in ([string]$item).Split(',')) {
            if (-not [string]::IsNullOrWhiteSpace($part)) { $part.Trim() }
        }
    }
)
foreach ($spec in $sizeInputs) {
    if ($spec -notmatch '^([1-9][0-9]{2,4})x([1-9][0-9]{2,4})$') {
        throw "非法尺寸 '$spec'，应为 WIDTHxHEIGHT，例如 800x600"
    }
    $width = [int]$Matches[1]
    $height = [int]$Matches[2]
    $key = "$width`x$height"
    if ($seenSizes.ContainsKey($key)) { continue }
    $seenSizes[$key] = $true
    $sizeSpecs += [pscustomobject]@{
        Name = $key
        Width = $width
        Height = $height
    }
}
if ($sizeSpecs.Count -eq 0) { throw '至少需要一个 -Sizes' }

$rendererInputs = @(
    foreach ($item in $Renderers) {
        foreach ($part in ([string]$item).Split(',')) {
            if (-not [string]::IsNullOrWhiteSpace($part)) { $part.Trim() }
        }
    }
)
$invalidRenderers = @($rendererInputs | Where-Object { $_ -notin @('2d', 'webgl') })
if ($invalidRenderers.Count -gt 0) {
    throw "非法 renderer：$($invalidRenderers -join ', ')；只允许 2d、webgl"
}
$rendererList = @($rendererInputs | Select-Object -Unique)
if ($rendererList.Count -eq 0) { throw '至少需要一个 -Renderers' }

$budgets = @{
    '800x600' = [pscustomobject]@{
        P95Us = 8000
        P99Us = 12000
        MaxUs = 25000
    }
    '1920x1080' = [pscustomobject]@{
        P95Us = 12000
        P99Us = 16700
        MaxUs = 33400
    }
}

if ($Enforce) {
    foreach ($size in $sizeSpecs) {
        if (-not $budgets.ContainsKey($size.Name)) {
            throw "没有为 $($size.Name) 定义初始预算，不能 -Enforce"
        }
    }
}

$chromeCandidates = @()
if ($env:ProgramFiles) {
    $chromeCandidates += Join-Path $env:ProgramFiles 'Google\Chrome\Application\chrome.exe'
}
if (${env:ProgramFiles(x86)}) {
    $chromeCandidates += Join-Path ${env:ProgramFiles(x86)} 'Google\Chrome\Application\chrome.exe'
}
if ($env:LOCALAPPDATA) {
    $chromeCandidates += Join-Path $env:LOCALAPPDATA 'Google\Chrome\Application\chrome.exe'
}
$chrome = $chromeCandidates |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
    Select-Object -First 1
if (-not $chrome) { throw '找不到系统 Chrome，无法执行 Web 帧性能采集' }

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) { throw '找不到 Node.js；CDP 采集需要 Node 22+ 内置 WebSocket' }
$py = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $py) { throw '找不到 python，无法启动 www 静态服务' }

$needsWebgl = $rendererList -contains 'webgl'
if (-not $SkipBuild) {
    $buildRunner = if (Get-Command pwsh -ErrorAction SilentlyContinue) {
        'pwsh'
    } else {
        'powershell'
    }
    $buildArgs = @(
        '-NoProfile',
        '-File',
        (Join-Path $PSScriptRoot 'web-build.ps1'),
        '-Profile',
        'release',
        '-DevTools'
    )
    if ($needsWebgl) { $buildArgs += '-WebGl' }
    if ($Online) { $buildArgs += '-Online' }
    Write-Step "构建 debug wasm：$buildRunner $($buildArgs -join ' ')"
    & $buildRunner @buildArgs
    if ($LASTEXITCODE -ne 0) {
        throw "web-build.ps1 失败（exit $LASTEXITCODE）"
    }
}

$requiredExports = @(
    'y901_start_ticks',
    'y901_debug_set_enabled_for',
    'y901_debug_snapshot_for',
    'y901_renderer_probe_for',
    'y901_font_loaded_for'
)
foreach ($renderer in $rendererList) {
    $pkgDir = if ($renderer -eq 'webgl') { 'www\pkg-webgl' } else { 'www\pkg' }
    $dts = Join-Path $root "$pkgDir\y901_shell.d.ts"
    $wasmPath = Join-Path $root "$pkgDir\y901_shell_bg.wasm"
    if (-not (Test-Path -LiteralPath $dts -PathType Leaf) -or
        -not (Test-Path -LiteralPath $wasmPath -PathType Leaf)) {
        throw "缺少 $pkgDir 的 wasm 产物；先运行 web-build.ps1 -DevTools，或去掉 -SkipBuild"
    }
    $dtsText = [IO.File]::ReadAllText($dts)
    foreach ($name in $requiredExports) {
        if ($dtsText -notmatch [Regex]::Escape($name)) {
            throw "$dts 缺少 debug 导出 $name；请用 -DevTools 构建"
        }
    }
}

$runnerPath = Join-Path $outDir 'cdp-runner.mjs'
$runnerSource = @'
import { writeFile } from 'node:fs/promises';

const [
  portRaw,
  url,
  widthRaw,
  heightRaw,
  framesRaw,
  warmupRaw,
  renderer,
  timeoutRaw,
  outPath,
  runId,
] = process.argv.slice(2);

const port = Number(portRaw);
const width = Number(widthRaw);
const height = Number(heightRaw);
const frames = Number(framesRaw);
const warmupFrames = Number(warmupRaw);
const frameTimeoutMs = Math.max(30000, Number(timeoutRaw));
const commandTimeoutMs = Math.max(60000, frameTimeoutMs * 2 + 30000);

if (!Number.isInteger(port) || port <= 0 ||
    !Number.isInteger(width) || width <= 0 ||
    !Number.isInteger(height) || height <= 0 ||
    !Number.isInteger(frames) || frames < 1 ||
    !Number.isInteger(warmupFrames) || warmupFrames < 0 ||
    !['2d', 'webgl'].includes(renderer) ||
    !outPath) {
  console.error('PERF_ERROR=参数不完整');
  process.exit(2);
}
if (typeof WebSocket === 'undefined') {
  console.error('PERF_ERROR=Node 需要 >= 22（全局 WebSocket 不可用）');
  process.exit(2);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const diagnostics = [];

function diagnostic(text) {
  diagnostics.push(String(text).slice(0, 500));
  if (diagnostics.length > 30) diagnostics.shift();
}

async function findPageTarget() {
  const deadline = Date.now() + 15000;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      if (response.ok) {
        const targets = await response.json();
        const page = targets.find((target) => target.type === 'page');
        if (page) return page;
      }
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(100);
  }
  throw new Error(`找不到 Chrome page target：${lastError || 'timeout'}`);
}

function connect(webSocketDebuggerUrl) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(webSocketDebuggerUrl);
    const pending = new Map();
    let nextId = 1;
    let opened = false;
    let closed = false;

    const failPending = (error) => {
      for (const entry of pending.values()) {
        if (entry.timer) clearTimeout(entry.timer);
        entry.reject(error);
      }
      pending.clear();
    };

    const send = (method, params = {}) => new Promise((done, fail) => {
      if (closed || ws.readyState !== 1) {
        fail(new Error(`CDP WebSocket 未连接：${method}`));
        return;
      }
      const id = nextId++;
      const timer = setTimeout(() => {
        if (pending.delete(id)) {
          fail(new Error(`CDP 命令超时：${method}（${commandTimeoutMs}ms）`));
        }
      }, commandTimeoutMs);
      timer.unref?.();
      pending.set(id, { resolve: done, reject: fail, timer });
      try {
        ws.send(JSON.stringify({ id, method, params }));
      } catch (error) {
        pending.delete(id);
        clearTimeout(timer);
        fail(error);
      }
    });

    ws.addEventListener('message', (event) => {
      let message;
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (message.method === 'Runtime.exceptionThrown') {
        const details = message.params?.exceptionDetails;
        diagnostic(
          `exception: ${
            details?.exception?.description ?? details?.text ?? 'unknown'
          }`
        );
      } else if (message.method === 'Runtime.consoleAPICalled') {
        const text = (message.params?.args ?? [])
          .map((arg) => arg.value ?? arg.description ?? '')
          .join(' ');
        if (message.params?.type === 'warning' ||
            message.params?.type === 'error') {
          diagnostic(`console.${message.params.type}: ${text}`);
        }
      }
      if (!message.id || !pending.has(message.id)) return;
      const entry = pending.get(message.id);
      pending.delete(message.id);
      if (entry.timer) clearTimeout(entry.timer);
      if (message.error) {
        entry.reject(new Error(message.error.message));
      } else {
        entry.resolve(message.result);
      }
    });

    ws.addEventListener('error', () => {
      if (closed) return;
      closed = true;
      failPending(new Error('CDP WebSocket 连接失败'));
      if (!opened) reject(new Error('CDP WebSocket 连接失败'));
    });

    ws.addEventListener('close', () => {
      closed = true;
      failPending(new Error('CDP WebSocket 已关闭'));
      if (!opened) reject(new Error('CDP WebSocket 在连接前关闭'));
    });

    ws.addEventListener('open', () => {
      opened = true;
      resolve({
        send,
        close: () => ws.close(),
      });
    });
  });
}

async function evaluate(send, expression) {
  const result = await send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails) {
    const details = result.exceptionDetails;
    throw new Error(
      details.exception?.description ??
        details.exception?.value ??
        details.text ??
        'Runtime.evaluate 抛异常'
    );
  }
  if (!result.result || !Object.hasOwn(result.result, 'value')) {
    throw new Error('Runtime.evaluate 没有返回值');
  }
  return result.result.value;
}

function numberOrNull(value) {
  return Number.isFinite(value) ? value : null;
}

function summarizeSystemInfo(info) {
  const gpu = info?.gpu;
  if (!gpu) return { available: false, devices: [] };
  const devices = (gpu.devices ?? []).map((device) => {
    const aux = device.auxAttributes ?? {};
    return {
      vendorId: numberOrNull(device.vendorId),
      deviceId: numberOrNull(device.deviceId),
      vendorString: device.vendorString ?? null,
      deviceString: device.deviceString ?? null,
      driverVendor: device.driverVendor ?? null,
      driverVersion: device.driverVersion ?? null,
      glRenderer: aux.glRenderer ?? null,
      glVendor: aux.glVendor ?? null,
      glVersion: aux.glVersion ?? null,
    };
  });
  return {
    available: true,
    featureStatus: gpu.featureStatus ?? null,
    devices,
  };
}

function detectSoftwareRenderer(webgl, gpuSummary) {
  const renderers = [];
  if (webgl?.unmaskedRenderer) renderers.push(webgl.unmaskedRenderer);
  if (webgl?.renderer) renderers.push(webgl.renderer);
  for (const device of gpuSummary.devices ?? []) {
    if (device.glRenderer) renderers.push(device.glRenderer);
    if (device.deviceString) renderers.push(device.deviceString);
  }
  const text = renderers.filter(Boolean).join(' | ');
  const match = text.match(
    /swiftshader|llvmpipe|softpipe|microsoft basic render|(?:^|\W)warp(?:\W|$)/i
  );
  const hardware = text.match(
    /nvidia|geforce|quadro|amd|radeon|intel|arc graphics|apple|metal renderer|qualcomm|adreno|arm|mali|powervr|imagination|videocore|vivante/i
  );
  return {
    software: Boolean(match),
    // `known` means the renderer was positively identified as software or a
    // recognized GPU. A non-empty but unrecognized string is still unknown and
    // must not pass a release/hardware gate.
    known: Boolean(match) || Boolean(hardware),
    reason: match ? match[0] : null,
    rendererText: text || null,
  };
}

function counterDelta(before, after, key) {
  const a = before?.[key];
  const b = after?.[key];
  return Number.isFinite(a) && Number.isFinite(b) ? b - a : null;
}

const target = await findPageTarget();
const connection = await connect(target.webSocketDebuggerUrl);
const send = connection.send;
let runResult = null;
let failure = null;

try {
  await send('Page.enable');
  await send('Runtime.enable');
  await send('Log.enable').catch(() => {});

  let browserVersion = null;
  try {
    browserVersion = await send('Browser.getVersion');
  } catch (error) {
    diagnostic(`Browser.getVersion: ${error?.message ?? error}`);
  }

  let systemInfo = null;
  let systemInfoError = null;
  try {
    systemInfo = await send('SystemInfo.getInfo');
  } catch (error) {
    systemInfoError = error?.message ?? String(error);
  }
  const gpuSummary = summarizeSystemInfo(systemInfo);

  await send('Page.bringToFront');
  await send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false,
    screenWidth: width,
    screenHeight: height,
    screenOrientation: { type: 'landscapePrimary', angle: 90 },
  });

  const navigation = await send('Page.navigate', { url });
  if (navigation.errorText) {
    throw new Error(`Page.navigate 失败：${navigation.errorText}`);
  }

  const bootStateExpression = `(() => {
    const api = window.y901Perf;
    const canvas = document.getElementById('y901-canvas');
    return {
      perfPresent: Boolean(api),
      ready: Boolean(api && api.ready),
      error: api ? String(api.error || '') : '',
      title: document.title,
      readyState: document.readyState,
      canvasWidth: canvas ? canvas.width : 0,
      canvasHeight: canvas ? canvas.height : 0,
      dpr: window.devicePixelRatio,
      visibilityState: document.visibilityState,
    };
  })()`;

  let bootState = null;
  const bootDeadline = Date.now() + 60000;
  while (Date.now() < bootDeadline) {
    try {
      bootState = await evaluate(send, bootStateExpression);
      if (bootState?.error) throw new Error(bootState.error);
      if (bootState?.ready) break;
    } catch (error) {
      if (bootState?.error) throw error;
      // 导航切换 execution context 时可能短暂失败，继续等。
    }
    await sleep(100);
  }
  if (!bootState?.ready) {
    throw new Error(
      `性能页未就绪：title=${bootState?.title ?? 'n/a'} ` +
      `readyState=${bootState?.readyState ?? 'n/a'} ` +
      `error=${bootState?.error ?? 'none'}`
    );
  }

  const measurementExpression = `(async () => {
    const api = window.y901Perf;
    if (!api || !api.ready) throw new Error('window.y901Perf 未就绪');
    const warmup = await api.waitFrames(${warmupFrames}, ${frameTimeoutMs});
    const before = await api.beginMeasurement();
    const sampled = await api.waitFrames(${frames}, ${frameTimeoutMs});
    const capture = await api.captureMeasurement(before);
    return { warmup, sampled, capture };
  })()`;
  const measured = await evaluate(send, measurementExpression);
  const finalDocument = await evaluate(send, `(() => ({
    title: document.title,
    visibilityState: document.visibilityState,
    hidden: document.hidden,
    hasFocus: document.hasFocus(),
    dpr: window.devicePixelRatio,
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
  }))()`);

  let layoutMetrics = null;
  let layoutMetricsError = null;
  try {
    layoutMetrics = await send('Page.getLayoutMetrics');
  } catch (error) {
    layoutMetricsError = error?.message ?? String(error);
  }

  const capture = measured.capture;
  const profile = capture.profile;
  const errors = [];
  const warnings = [];
  const beforeCounters = capture.countersBefore ?? {};
  const afterCounters = capture.countersAfter ?? {};
  const coreCounters = [
    'uploadedFrames',
    'presentCalls',
    'renderCalls',
    'skippedFrames',
  ];
  const counts = {};
  for (const key of coreCounters) {
    const before = numberOrNull(beforeCounters[key]);
    const after = numberOrNull(afterCounters[key]);
    const delta = numberOrNull(counterDelta(beforeCounters, afterCounters, key));
    counts[key] = { before, after, delta };
    if (before === null || after === null) {
      errors.push(`renderer probe 缺少计数 ${key}`);
    } else if (delta === null || delta < 0) {
      errors.push(`renderer probe 计数 ${key} 增量非法：${delta}`);
    }
  }
  for (const key of [
    'gpuFrames',
    'gpuInstances',
    'gpuDrawnInstances',
    'gpuBatches',
    'gpuAtlasBytes',
    'gpuAtlasUploads',
  ]) {
    if (Number.isFinite(beforeCounters[key]) &&
        Number.isFinite(afterCounters[key])) {
      counts[key] = {
        before: beforeCounters[key],
        after: afterCounters[key],
        delta: counterDelta(beforeCounters, afterCounters, key),
      };
    }
  }

  const framesDelta = Number(capture.debugFramesAfter) -
    Number(measured.capture.before.debugFrames);
  if (!Number.isFinite(framesDelta) || framesDelta < Math.ceil(frames * 0.95)) {
    errors.push(`debug.frames 增量不足：${framesDelta}/${frames}`);
  }
  if (Number(measured.sampled?.frames) !== frames) {
    errors.push(`采样等待帧数错误：${measured.sampled?.frames}/${frames}`);
  }

  if (!profile) {
    errors.push('debug.profile 缺失');
  } else {
    for (const key of ['p50_us', 'p95_us', 'p99_us', 'max_us']) {
      if (!Number.isFinite(profile[key])) {
        errors.push(`debug.profile.${key} 不是有限数值`);
      }
    }
    if (!Number.isInteger(profile.samples) || profile.samples <= 0) {
      errors.push(`debug.profile.samples 非法：${profile.samples}`);
    } else {
      if (profile.samples < Math.ceil(frames * 0.95)) {
        errors.push(
          `debug.profile.samples 不足：${profile.samples}/${frames}`
        );
      }
      if (profile.samples > 4096) {
        errors.push(`debug.profile.samples 超过 4096：${profile.samples}`);
      }
    }
    if (!Number.isInteger(profile.window_frames) ||
        profile.window_frames < profile.samples) {
      errors.push(
        `debug.profile.window_frames 非法：${profile.window_frames}`
      );
    }
    if (profile.long_frame_threshold_us !== 16700) {
      errors.push(
        `debug.profile.long_frame_threshold_us 不是 16700：` +
        `${profile.long_frame_threshold_us}`
      );
    }
    if (profile.samples === 0) {
      if (profile.long_frames !== null ||
          profile.long_frame_ratio_ppm !== null) {
        errors.push('空 profile 的 long_frames/ratio 必须为 null');
      }
    } else {
      if (!Number.isInteger(profile.long_frames) ||
          profile.long_frames < 0 ||
          profile.long_frames > profile.samples) {
        errors.push(
          `debug.profile.long_frames 非法：${profile.long_frames}`
        );
      } else if (!Number.isInteger(profile.long_frame_ratio_ppm) ||
                 profile.long_frame_ratio_ppm < 0 ||
                 profile.long_frame_ratio_ppm > 1_000_000) {
        errors.push(
          `debug.profile.long_frame_ratio_ppm 非法：` +
          `${profile.long_frame_ratio_ppm}`
        );
      } else {
        const expectedPpm = Math.round(
          profile.long_frames * 1_000_000 / profile.samples
        );
        if (Math.abs(profile.long_frame_ratio_ppm - expectedPpm) > 1) {
          errors.push(
            `long_frame_ratio_ppm 与 long_frames/samples 不一致：` +
            `${profile.long_frame_ratio_ppm} vs ${expectedPpm}`
          );
        }
      }
    }
    const maxFrame = profile.max_frame;
    if (maxFrame === null) {
      if (profile.samples > 0) {
        errors.push('有样本时 debug.profile.max_frame 不得为 null');
      }
    } else if (!maxFrame || typeof maxFrame !== 'object') {
      errors.push('debug.profile.max_frame 不是对象');
    } else {
      const stage = maxFrame.slowest_stage;
      const stageUs = maxFrame.slowest_stage_us;
      const stageReason = maxFrame['slowest_stage.unavailable'];
      if (stage === null) {
        if (stageUs !== null ||
            typeof stageReason !== 'string' ||
            stageReason.length === 0) {
          errors.push(
            'slowest_stage 为 null 时必须同时给出 null 耗时和非空 unavailable 原因'
          );
        }
      } else if (typeof stage !== 'string' ||
                 !Number.isFinite(stageUs) ||
                 stageUs < 0) {
        errors.push(
          `slowest_stage/耗时非法：${stage}/${stageUs}`
        );
      } else if (['total_frame', 'gpu_execute', 'compositor'].includes(stage)) {
        errors.push(`slowest_stage 不得使用排除阶段：${stage}`);
      }
    }
  }

  if (!capture.renderStats) {
    warnings.push('debug.renderStats 不可用；只报告 profile 分布');
  }
  if (capture.before.clearedProfileSamples !== 0 ||
      capture.before.clearedWindowFrames !== 0) {
    errors.push('关闭/重开 stats 后 profile 没有按契约归零');
  }

  const canvasState = capture.canvas;
  if (canvasState.innerWidth !== width ||
      canvasState.innerHeight !== height) {
    errors.push(
      `viewport 不是 ${width}x${height}：` +
      `${canvasState.innerWidth}x${canvasState.innerHeight}`
    );
  }
  if (canvasState.clientWidth !== width ||
      canvasState.clientHeight !== height) {
    errors.push(
      `canvas CSS 尺寸不是 ${width}x${height}：` +
      `${canvasState.clientWidth}x${canvasState.clientHeight}`
    );
  }
  if (canvasState.devicePixelRatio !== 1) {
    errors.push(`devicePixelRatio 不是 1：${canvasState.devicePixelRatio}`);
  }
  if (canvasState.width !== Math.round(width * canvasState.devicePixelRatio) ||
      canvasState.height !== Math.round(height * canvasState.devicePixelRatio)) {
    errors.push(
      `canvas 背存储尺寸错误：${canvasState.width}x${canvasState.height}`
    );
  }
  if (canvasState.visibilityState !== 'visible' || canvasState.hidden) {
    errors.push(
      `采集期间页面不可见：visibilityState=${canvasState.visibilityState} ` +
      `hidden=${canvasState.hidden}`
    );
  }
  if (finalDocument.visibilityState !== 'visible' || finalDocument.hidden) {
    errors.push(
      `结束时页面不可见：visibilityState=${finalDocument.visibilityState} ` +
      `hidden=${finalDocument.hidden}`
    );
  }

  const rendererName = String(capture.renderer ?? '');
  if (renderer === '2d') {
    if (capture.rendererProbe?.webglFeature === true ||
        rendererName.toLowerCase().includes('webgl')) {
      errors.push(`请求 2d 但加载了 WebGL bundle：${rendererName}`);
    }
  } else {
    if (capture.rendererProbe?.webglFeature !== true) {
      errors.push('请求 webgl 但 wasm 没有 webgl feature');
    }
    if (!rendererName.toLowerCase().includes('webgl')) {
      errors.push(`请求 webgl 但实际 renderer=${rendererName}`);
    }
    if (capture.rendererProbe?.webglSceneReady !== true) {
      errors.push(
        `WebGL 实例化场景未就绪：${capture.rendererProbe?.webglSceneError ?? 'n/a'}`
      );
    }
    if (!capture.webgl?.available) {
      errors.push(`无法读取 WebGL 上下文：${capture.webgl?.error ?? 'n/a'}`);
    }
  }

  if ((counts.presentCalls?.delta ?? 0) <= 0) {
    errors.push('presentCalls 在采样窗口内没有增长');
  }
  if ((counts.renderCalls?.delta ?? 0) <= 0) {
    errors.push('renderCalls 在采样窗口内没有增长');
  }
  if ((counts.uploadedFrames?.delta ?? 0) <= 0) {
    warnings.push('uploadedFrames 在采样窗口内没有增长');
  }
  if (!browserVersion?.product) {
    errors.push('Browser.getVersion 没有返回 product');
  }
  if (!capture.fontFixtureLoaded) {
    warnings.push(
      '小型 OFL 字体夹具未加载；字形可能走零字形占位' +
      (capture.fontFixtureError ? `：${capture.fontFixtureError}` : '')
    );
  }

  const software = detectSoftwareRenderer(capture.webgl, gpuSummary);
  if (renderer === 'webgl' && software.software) {
    warnings.push(`WebGL 使用软件渲染：${software.reason}`);
  } else if (renderer === 'webgl' && !software.known) {
    warnings.push('无法确认 WebGL 是否为真实 GPU 渲染');
  }

  runResult = {
    schema_version: 1,
    kind: 'y901-web-perf-run',
    run_id: runId,
    collected_at_utc: new Date().toISOString(),
    requested: {
      width,
      height,
      renderer,
      frames,
      warmup_frames: warmupFrames,
    },
    launch: {
      headless: true,
      chrome_mode: 'headless=new',
      background_timer_throttling_disabled: true,
      occluded_windows_backgrounding_disabled: true,
      renderer_backgrounding_disabled: true,
      virtual_time_used: false,
      synthetic_frames: false,
      stats_reopened_after_warmup: true,
    },
    environment: {
      browser: browserVersion,
      user_agent: capture.userAgent,
      secure_context: capture.secureContext,
      system_info_available: gpuSummary.available,
      system_info_error: systemInfoError,
      gpu: gpuSummary,
      software_renderer: software,
      diagnostics,
    },
    measurement: {
      warmup: measured.warmup,
      sampled: measured.sampled,
      wall_ms: capture.wallMs,
      before: capture.before,
      debug_frames_after: capture.debugFramesAfter,
      debug_frames_delta: framesDelta,
      profile,
      render_stats: capture.renderStats,
      last_frame: capture.lastFrame,
      renderer: capture.renderer,
      renderer_probe: capture.rendererProbe,
      counters: counts,
      canvas: canvasState,
      final_document: finalDocument,
      layout_metrics: layoutMetrics,
      layout_metrics_error: layoutMetricsError,
      webgl: capture.webgl,
      font_fixture_loaded: capture.fontFixtureLoaded,
      font_fixture_error: capture.fontFixtureError || null,
      title: finalDocument.title,
    },
    validation: {
      ok: errors.length === 0,
      errors,
      warnings,
    },
  };
  await writeFile(outPath, `${JSON.stringify(runResult, null, 2)}\n`, 'utf8');
  console.log(
    `PERF_RUN=${runId} ok=${errors.length === 0} ` +
    `errors=${errors.length} warnings=${warnings.length}`
  );
} catch (error) {
  failure = error;
  console.error(`PERF_ERROR=${error?.stack ?? error}`);
} finally {
  try {
    send('Browser.close').catch(() => {});
  } catch {
    // Browser.close 的连接可能先于回包关闭。
  }
  await sleep(100);
  try {
    connection.close();
  } catch {
    // 已关闭。
  }
}

if (failure) process.exit(1);
if (!runResult) process.exit(1);
'@
[IO.File]::WriteAllText($runnerPath, $runnerSource, $utf8)

# ---- 静态服务 ----
$serverPort = Get-FreeTcpPort
$serverOut = Join-Path $outDir 'http-server.stdout.log'
$serverErr = Join-Path $outDir 'http-server.stderr.log'
$server = Start-Process -FilePath $py `
    -ArgumentList '-m', 'http.server', "$serverPort", '--bind', '127.0.0.1' `
    -WorkingDirectory (Join-Path $root 'www') `
    -RedirectStandardOutput $serverOut `
    -RedirectStandardError $serverErr `
    -PassThru -WindowStyle Hidden

try {
    $serverReady = $false
    for ($i = 0; $i -lt 80; $i++) {
        if ($server.HasExited) {
            throw "静态服务提前退出（exit $($server.ExitCode)），见 $serverErr"
        }
        try {
            $response = Invoke-WebRequest `
                -Uri "http://127.0.0.1:$serverPort/perf.html" `
                -UseBasicParsing `
                -TimeoutSec 1
            if ($response.StatusCode -eq 200) {
                $serverReady = $true
                break
            }
        } catch {
            Start-Sleep -Milliseconds 100
        }
    }
    if (-not $serverReady) { throw "静态服务未就绪，见 $serverErr" }

    $comboResults = @()
    $runSequence = 0
    foreach ($size in $sizeSpecs) {
        foreach ($renderer in $rendererList) {
            $runObjects = @()
            for ($runIndex = 1; $runIndex -le $Runs; $runIndex++) {
                $runSequence += 1
                $runId = "$($size.Name)-$renderer-run$runIndex"
                $rawPath = Join-Path $outDir "$runId.json"
                $profilePath = Join-Path $outDir "chrome-profile-$runId"
                Remove-TargetPath $profilePath
                New-Item -ItemType Directory -Force -Path $profilePath | Out-Null

                $chromeOut = Join-Path $outDir "$runId.chrome.stdout.log"
                $chromeErr = Join-Path $outDir "$runId.chrome.stderr.log"
                $chromeArgs = @(
                    '--headless=new',
                    '--no-first-run',
                    '--no-default-browser-check',
                    '--no-sandbox',
                    '--hide-scrollbars',
                    '--mute-audio',
                    '--disable-background-timer-throttling',
                    '--disable-backgrounding-occluded-windows',
                    '--disable-renderer-backgrounding',
                    '--disable-features=CalculateNativeWinOcclusion,IntensiveWakeUpThrottling',
                    '--disable-ipc-flooding-protection',
                    '--remote-debugging-port=0',
                    '--remote-allow-origins=*',
                    '--force-device-scale-factor=1',
                    "--window-size=$($size.Width),$($size.Height)",
                    "--user-data-dir=$profilePath",
                    '--no-proxy-server',
                    'about:blank'
                )

                Write-Step (
                    "采集 $($size.Name) renderer=$renderer " +
                    "run=$runIndex/$Runs frames=$Frames warmup=$WarmupFrames"
                )
                $chromeProc = Start-Process -FilePath $chrome `
                    -ArgumentList $chromeArgs `
                    -RedirectStandardOutput $chromeOut `
                    -RedirectStandardError $chromeErr `
                    -PassThru -WindowStyle Hidden
                try {
                    $devtoolsFile = Join-Path $profilePath 'DevToolsActivePort'
                    $debugPort = 0
                    for ($i = 0; $i -lt 150; $i++) {
                        if ($chromeProc.HasExited) {
                            throw (
                                "Chrome 提前退出（exit $($chromeProc.ExitCode)），" +
                                "见 $chromeErr"
                            )
                        }
                        if (Test-Path -LiteralPath $devtoolsFile) {
                            $first = Get-Content `
                                -LiteralPath $devtoolsFile `
                                -TotalCount 1 `
                                -ErrorAction SilentlyContinue
                            if ($first -and [int]::TryParse($first, [ref]$debugPort)) {
                                break
                            }
                        }
                        Start-Sleep -Milliseconds 100
                    }
                    if ($debugPort -le 0) {
                        throw "Chrome 调试端口未就绪，见 $chromeErr"
                    }

                    $url = (
                        "http://127.0.0.1:$serverPort/perf.html" +
                        "?renderer=$renderer&run=$runId"
                    )
                    $nodeArgs = @(
                        $runnerPath,
                        "$debugPort",
                        $url,
                        "$($size.Width)",
                        "$($size.Height)",
                        "$Frames",
                        "$WarmupFrames",
                        $renderer,
                        '180000',
                        $rawPath,
                        $runId
                    )
                    $nodeOutput = & $node @nodeArgs 2>&1 | Out-String
                    $nodeCode = $LASTEXITCODE
                    $nodeLog = Join-Path $outDir "$runId.node.log"
                    [IO.File]::WriteAllText($nodeLog, $nodeOutput, $utf8)
                    if ($nodeCode -ne 0) {
                        throw "CDP 采集失败（exit $nodeCode），见 $nodeLog"
                    }
                    if (-not (Test-Path -LiteralPath $rawPath -PathType Leaf)) {
                        throw "CDP 采集没有写出 $rawPath，见 $nodeLog"
                    }

                    $runObject = [IO.File]::ReadAllText($rawPath) |
                        ConvertFrom-Json
                    if (-not [bool]$runObject.validation.ok) {
                        $details = @($runObject.validation.errors) -join '；'
                        throw "性能数据校验失败：$details（raw=$rawPath）"
                    }
                    if ($renderer -eq 'webgl' -and
                        $Enforce) {
                        $gpuKnown = [bool]$runObject.environment.software_renderer.known
                        $gpuSoftware =
                            [bool]$runObject.environment.software_renderer.software
                        if (-not $gpuKnown) {
                            throw (
                                "WebGL renderer 无法识别为真实 GPU，不能作为硬件门禁：" +
                                "$($runObject.environment.software_renderer.rendererText) " +
                                "（raw=$rawPath）"
                            )
                        }
                        if ($gpuSoftware) {
                            throw (
                                "WebGL 使用软件渲染，不能作为硬件门禁：" +
                                "$($runObject.environment.software_renderer.reason) " +
                                "（raw=$rawPath；-AllowSoftwareWebgl 仅用于非 -Enforce 采集）"
                            )
                        }
                    }
                    $runObjects += $runObject
                } finally {
                    if (-not $chromeProc.HasExited) {
                        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
                    }
                    Wait-Process `
                        -Id $chromeProc.Id `
                        -Timeout 3 `
                        -ErrorAction SilentlyContinue
                    for ($retry = 0; $retry -lt 5; $retry++) {
                        try {
                            Remove-TargetPath $profilePath
                            break
                        } catch {
                            Start-Sleep -Milliseconds 200
                        }
                    }
                }
            }

            $budget = if ($budgets.ContainsKey($size.Name)) {
                $budgets[$size.Name]
            } else {
                $null
            }
            $median = [pscustomobject]@{
                p50_us = Get-MedianPath $runObjects 'measurement.profile.p50_us'
                p95_us = Get-MedianPath $runObjects 'measurement.profile.p95_us'
                p99_us = Get-MedianPath $runObjects 'measurement.profile.p99_us'
                max_us = Get-MedianPath $runObjects 'measurement.profile.max_us'
                long_frame_threshold_us =
                    Get-MedianPath $runObjects 'measurement.profile.long_frame_threshold_us'
                long_frames =
                    Get-MedianPath $runObjects 'measurement.profile.long_frames'
                long_frame_ratio_ppm =
                    Get-MedianPath $runObjects 'measurement.profile.long_frame_ratio_ppm'
                slowest_stage = Get-ConsensusStage $runObjects
                samples = Get-MedianPath $runObjects 'measurement.profile.samples'
                window_frames =
                    Get-MedianPath $runObjects 'measurement.profile.window_frames'
                debug_frames_delta =
                    Get-MedianPath $runObjects 'measurement.debug_frames_delta'
                uploaded_frames =
                    Get-MedianPath $runObjects 'measurement.counters.uploadedFrames.delta'
                present_calls =
                    Get-MedianPath $runObjects 'measurement.counters.presentCalls.delta'
                render_calls =
                    Get-MedianPath $runObjects 'measurement.counters.renderCalls.delta'
                skipped_frames =
                    Get-MedianPath $runObjects 'measurement.counters.skippedFrames.delta'
                gpu_frames =
                    Get-MedianPath $runObjects 'measurement.counters.gpuFrames.delta'
                gpu_atlas_uploads =
                    Get-MedianPath $runObjects 'measurement.counters.gpuAtlasUploads.delta'
            }

            $budgetChecks = @()
            $budgetWithin = $null
            if ($null -ne $budget) {
                $budgetChecks = @(
                    [pscustomobject]@{
                        metric = 'p95'
                        actual_us = $median.p95_us
                        budget_us = [double]$budget.P95Us
                        within = $median.p95_us -le $budget.P95Us
                    },
                    [pscustomobject]@{
                        metric = 'p99'
                        actual_us = $median.p99_us
                        budget_us = [double]$budget.P99Us
                        within = $median.p99_us -le $budget.P99Us
                    },
                    [pscustomobject]@{
                        metric = 'max'
                        actual_us = $median.max_us
                        budget_us = [double]$budget.MaxUs
                        within = $median.max_us -le $budget.MaxUs
                    }
                )
                $budgetWithin = -not ($budgetChecks |
                    Where-Object { -not [bool]$_.within })
            }
            $longFrameWithin = $null
            if ($LongFrameBudgetPpm -ge 0) {
                $longFrameWithin = (
                    $null -ne $median.long_frame_ratio_ppm -and
                    $median.long_frame_ratio_ppm -le $LongFrameBudgetPpm
                )
            }

            $firstRun = $runObjects[0]
            $status = if ($Enforce) {
                if ($budgetWithin -and
                    ($null -eq $longFrameWithin -or $longFrameWithin)) {
                    'PASS'
                } else {
                    'FAIL'
                }
            } else {
                'COLLECTED'
            }
            $comboResults += [pscustomobject]@{
                size = $size.Name
                width = $size.Width
                height = $size.Height
                renderer = $renderer
                runs = $Runs
                raw_files = @(
                    $runObjects | ForEach-Object {
                        Join-Path $outDir "$($_.run_id).json"
                    }
                )
                median = $median
                budget_us = $budget
                budget_checks = $budgetChecks
                budget_within = $budgetWithin
                long_frame_budget_ppm = $LongFrameBudgetPpm
                long_frame_within = $longFrameWithin
                status = $status
                environment = [pscustomobject]@{
                    browser_product = $firstRun.environment.browser.product
                    browser_revision = $firstRun.environment.browser.revision
                    renderer = $firstRun.measurement.renderer
                    headless = $firstRun.launch.headless
                    device_pixel_ratio =
                        $firstRun.measurement.canvas.devicePixelRatio
                    visibility_state =
                        $firstRun.measurement.canvas.visibilityState
                    canvas_width = $firstRun.measurement.canvas.width
                    canvas_height = $firstRun.measurement.canvas.height
                    software_renderer =
                        $firstRun.environment.software_renderer.software
                    software_renderer_known =
                        $firstRun.environment.software_renderer.known
                    software_renderer_reason =
                        $firstRun.environment.software_renderer.reason
                    gpu_renderer = $firstRun.environment.software_renderer.rendererText
                }
            }
        }
    }

    $overallStatus = if ($Enforce) {
        if ($comboResults | Where-Object { $_.status -ne 'PASS' }) {
            'FAIL'
        } else {
            'PASS'
        }
    } else {
        'COLLECTED'
    }

    $summary = [ordered]@{
        schema_version = 1
        kind = 'y901-web-perf-summary'
        generated_at_utc = [DateTime]::UtcNow.ToString('o')
        enforce = [bool]$Enforce
        config = [ordered]@{
            sizes = @($sizeSpecs.Name)
            frames = $Frames
            warmup_frames = $WarmupFrames
            runs = $Runs
            renderers = @($rendererList)
            allow_software_webgl = [bool]$AllowSoftwareWebgl
            long_frame_budget_ppm = $LongFrameBudgetPpm
        }
        evidence = [ordered]@{
            root = $outDir
            summary = (Join-Path $outDir 'summary.json')
            chrome = $chrome
            node = $node
            static_server = "python -m http.server (127.0.0.1:$serverPort)"
            cdp_runner = $runnerPath
        }
        methodology = [ordered]@{
            frame_duration_unit = 'us'
            profile_scope = '每帧实际工作耗时，不含等待下一帧的空闲时间'
            long_frame_threshold_us = 16700
            long_frame_scope = '当前 4096 样本窗口内严格大于阈值的工作耗时帧；不等于 rAF 掉帧'
            long_frame_budget = '默认诊断；仅显式设置 -LongFrameBudgetPpm 时参与 -Enforce'
            clearing = 'warmup 后关闭并重开 debug stats，profile 从 0 开始'
            runs_aggregation = '每个指标跨轮次取中位数'
            virtual_time_used = $false
            synthetic_frames_used = $false
            headless = $true
        }
        limitations = @(
            'Chrome headless 的前台/GPU/合成器路径不等同于可见窗口或真实用户机器',
            '后台标签页、virtual time 与手工合成帧不得作为本门禁证据',
            '本脚本只覆盖 Chrome/CDP；Firefox 与 Safari 需独立真实浏览器矩阵',
            'Windows Playwright WebKit MiniBrowser 不是 Safari/macOS 验收',
            'WebGL 若落入 SwiftShader/WARP 等软件渲染，不能冒充真实 GPU 通过',
            '长帧比例默认只采集；未显式设置 -LongFrameBudgetPpm 时不构成预算通过'
        )
        combos = @($comboResults)
        overall_status = $overallStatus
    }

    $summaryPath = Join-Path $outDir 'summary.json'
    [IO.File]::WriteAllText(
        $summaryPath,
        ($summary | ConvertTo-Json -Depth 100),
        $utf8
    )

    $timingRows = @(
        foreach ($combo in $comboResults) {
            $median = $combo.median
            $budgetText = if ($null -eq $combo.budget_within) {
                'none'
            } elseif ($combo.budget_within) {
                'within'
            } else {
                'over'
            }
            [pscustomobject]@{
                Size = $combo.size
                Renderer = $combo.renderer
                Runs = $combo.runs
                'p50 ms' = Format-Ms $median.p50_us
                'p95 ms' = Format-Ms $median.p95_us
                'p99 ms' = Format-Ms $median.p99_us
                'max ms' = Format-Ms $median.max_us
                'Long frames' = Format-MedianNumber $median.long_frames
                'Long ppm' = Format-MedianNumber $median.long_frame_ratio_ppm
                'Slowest stage' = if ($null -eq $median.slowest_stage) {
                    'n/a'
                } else {
                    [string]$median.slowest_stage
                }
                Budget = $budgetText
                Status = $combo.status
            }
        }
    )
    $counterRows = @(
        foreach ($combo in $comboResults) {
            $median = $combo.median
            [pscustomobject]@{
                Size = $combo.size
                Renderer = $combo.renderer
                Samples = if ($null -eq $median.samples) {
                    'n/a'
                } else {
                    [int]$median.samples
                }
                'Window frames' = if ($null -eq $median.window_frames) {
                    'n/a'
                } else {
                    [int]$median.window_frames
                }
                Upload = if ($null -eq $median.uploaded_frames) {
                    'n/a'
                } else {
                    [int]$median.uploaded_frames
                }
                Present = if ($null -eq $median.present_calls) {
                    'n/a'
                } else {
                    [int]$median.present_calls
                }
                Render = if ($null -eq $median.render_calls) {
                    'n/a'
                } else {
                    [int]$median.render_calls
                }
                Skip = if ($null -eq $median.skipped_frames) {
                    'n/a'
                } else {
                    [int]$median.skipped_frames
                }
            }
        }
    )
    $gpuRows = @(
        foreach ($combo in $comboResults) {
            if ($combo.renderer -ne 'webgl') { continue }
            [pscustomobject]@{
                Size = $combo.size
                Renderer = $combo.renderer
                'GPU frames' = if ($null -eq $combo.median.gpu_frames) {
                    'n/a'
                } else {
                    [int]$combo.median.gpu_frames
                }
                'Atlas uploads' =
                    if ($null -eq $combo.median.gpu_atlas_uploads) {
                        'n/a'
                    } else {
                        [int]$combo.median.gpu_atlas_uploads
                    }
            }
        }
    )
    Write-Output ''
    Write-Output ($timingRows | Format-Table -AutoSize | Out-String -Width 160)
    Write-Output ($counterRows | Format-Table -AutoSize | Out-String -Width 160)
    if ($gpuRows.Count -gt 0) {
        Write-Output ($gpuRows | Format-Table -AutoSize | Out-String -Width 160)
    }
    Write-Step "summary: $summaryPath"
    Write-Step "overall: $overallStatus (enforce=$([bool]$Enforce))"

    if ($Enforce -and $overallStatus -ne 'PASS') {
        exit 1
    }
    exit 0
} finally {
    if ($null -ne $server -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
}
