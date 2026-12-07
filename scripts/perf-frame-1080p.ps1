# 1920x1080 全量/局部帧基准（M4 第一切片）。
# 0.13 M1：新增 static_frame（无脏区必须 Skipped）与跨轮 wall p95 稳定性检查。
#
# 用法：
#   pwsh -File scripts/perf-frame-1080p.ps1              # 60 帧/10 预热，结构门禁
#   pwsh -File scripts/perf-frame-1080p.ps1 -Quick       # 5 帧/2 预热
#   pwsh -File scripts/perf-frame-1080p.ps1 -Strict      # 结构门禁 + 本机预算
#   pwsh -File scripts/perf-frame-1080p.ps1 -Strict -Rounds 3 -MaxP95Spread 1.0
#   pwsh -File scripts/perf-frame-1080p.ps1 -SelfTest    # 只测阈值失败路径
#   pwsh -File scripts/perf-frame-1080p.ps1 -Strict -EvidenceName perf-frame-1080p-2026-12-06-r2
#
# 证据：
#   - Rounds=1：每个 backend 保留原有的 <name>-<backend>.json，perf-gate 路径不变；
#   - Rounds>1：每轮保留 <name>-<backend>-rN.json，并写 <name>-stability.json，
#     其中包含各 backend/scenario 的 p95 数组、spread、maxSpread 与 pass。
# 注意：frame JSON 已升到 schemaVersion=2；scripts/perf-gate.ps1 的
# Add-FrameJsonMetrics 必须同步接受 2，否则子脚本通过后仍会被判 JSON incomplete。
#
# 退出码：
#   0 = 通过（无 -Strict 时只做结构/收据门禁）
#   1 = 基准数据不合契约或严格阈值失败
#   2 = 构建/运行环境失败（包括没有产出 PERF_FRAME_JSON）
#
# 本脚本不伪造不可测阶段：compositor 永远是 unavailable，DWM 无完成回执；
# 计数分配器不混进计时进程（现有分配计数基准是独立二进制）。
[CmdletBinding()]
param(
    [switch]$Quick,
    [switch]$Strict,
    [switch]$SelfTest,
    [ValidateSet('all', 'd3d11', 'soft')]
    [string]$Only = 'all',
    # 同一 backend 的重复轮次；跨轮检查 wall p95 的相对离散度。
    [ValidateRange(1, 10)]
    [int]$Rounds = 1,
    # (max-p95 - min-p95) / median(p95) 的上限；仅看跨轮，不看单轮样本。
    [ValidateRange(0.0, 10.0)]
    # 三轮稳定性：p95 最大值达到 1ms 时，要求 (max-min)/median <= 该值；
    # 亚毫秒场景改用绝对抖动上限 MaxSmallP95DeltaUs，避免 0.1us→0.2us
    # 被算成 100% 回归。绝对 p95 预算仍然逐轮强制。
    [double]$MaxP95Spread = 1.00,
    [double]$MaxSmallP95DeltaUs = 500.0,
    # 证据文件名（不含目录/扩展名）；用于保留同日多轮结果，避免覆盖旧 JSON。
    [ValidatePattern('^[A-Za-z0-9._-]+$')]
    [string]$EvidenceName = 'perf-frame-1080p-2026-12-06',
    # 证据目录；默认保持原有 docs 位置。perf-gate 会把它重定向到 target，
    # 避免自动门禁运行时写入受版本控制的证据目录。
    [string]$EvidenceDir = 'docs/evidence/performance'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$evidenceRoot = if ([System.IO.Path]::IsPathRooted($EvidenceDir)) {
    $EvidenceDir
} else {
    Join-Path $root $EvidenceDir
}
$logPath = Join-Path $evidenceRoot "$EvidenceName.log"
$jsonBasePath = Join-Path $evidenceRoot $EvidenceName

$script:LogLines = [System.Collections.Generic.List[string]]::new()

function Say {
    param([string]$Text = '')
    $script:LogLines.Add($Text)
    Write-Host $Text
}

function Add-RawOutput {
    param([string]$Text)
    foreach ($line in ($Text -split "`r?`n")) {
        $script:LogLines.Add($line)
    }
}

function Invoke-NativeCapture {
    param(
        [string]$FilePath,
        [string[]]$Arguments
    )
    # 不用 `& exe 2>&1 | Out-String`：Out-String 默认按控制台宽度折行，
    # PERF_FRAME_JSON 是 >4KB 的单行，折行后无法 ConvertFrom-Json。
    # 用临时 stdout/stderr 文件可保留完整原始输出，也避免 PS5 把 cargo
    # 的 stderr 进度直接当成终止性错误。
    $stdoutPath = [System.IO.Path]::GetTempFileName()
    $stderrPath = [System.IO.Path]::GetTempFileName()
    $argString = ($Arguments | ForEach-Object {
        if ($_ -match '[\s"]') {
            '"' + ($_ -replace '"', '\"') + '"'
        } else {
            $_
        }
    }) -join ' '
    try {
        $process = Start-Process `
            -FilePath $FilePath `
            -ArgumentList $argString `
            -WorkingDirectory (Get-Location).Path `
            -RedirectStandardOutput $stdoutPath `
            -RedirectStandardError $stderrPath `
            -NoNewWindow `
            -Wait `
            -PassThru
        $stdout = [System.IO.File]::ReadAllText($stdoutPath, [System.Text.Encoding]::UTF8)
        $stderr = [System.IO.File]::ReadAllText($stderrPath, [System.Text.Encoding]::UTF8)
        $output = $stdout
        if ($stderr.Length -gt 0) {
            if ($output.Length -gt 0 -and -not $output.EndsWith("`n")) {
                $output += "`n"
            }
            $output += $stderr
        }
        return [pscustomobject]@{ Output = $output; ExitCode = [int]$process.ExitCode }
    } finally {
        Remove-Item -LiteralPath $stdoutPath, $stderrPath -Force -ErrorAction SilentlyContinue
    }
}

function Add-MaxFailure {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [object]$Value,
        [double]$Max,
        [string]$Label
    )
    if ($null -eq $Value) {
        $Failures.Add("$Label missing")
        return
    }
    $number = [double]$Value
    if ($number -gt $Max) {
        $Failures.Add(("{0}={1:N3} > {2:N3}" -f $Label, $number, $Max))
    }
}

function Add-MinFailure {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [object]$Value,
        [double]$Min,
        [string]$Label
    )
    if ($null -eq $Value) {
        $Failures.Add("$Label missing")
        return
    }
    $number = [double]$Value
    if ($number -lt $Min) {
        $Failures.Add(("{0}={1:N3} < {2:N3}" -f $Label, $number, $Min))
    }
}

function Get-Scenario {
    param([object]$Run, [string]$Name)
    $property = $Run.scenarios.PSObject.Properties[$Name]
    if ($null -eq $property) {
        return $null
    }
    return $property.Value
}

function Get-StageStatus {
    param([object]$Scenario, [string]$Stage)
    if ($null -eq $Scenario.stages -or $null -eq $Scenario.stages.$Stage) {
        return $null
    }
    return $Scenario.stages.$Stage.status
}

function Add-ExpectedStatus {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [object]$Scenario,
        [string]$ScenarioName,
        [string]$Stage,
        [string]$Expected
    )
    $actual = Get-StageStatus -Scenario $Scenario -Stage $Stage
    if ($actual -ne $Expected) {
        $Failures.Add("$ScenarioName stages.$Stage.status=$actual, expected=$Expected")
    }
}

# 预算不是跨机器承诺；full/partial 来自 2026-12-06 本机三轮 30 帧实测的
# p95 最大值，再留约 2x 余量。static_frame 在 2026-12-07 quick 实测 p95
# 约 0~0.1us：500us 仍能抓住“跳过路径偷偷做整窗渲染”，也远高于计时抖动。
# 目的只是抓“数量级回归/空跑”，不是跑分排名。
$StrictBudgets = @{
    d3d11 = @{
        full_refresh = @{
            wall_p95_us = 30000.0
            wall_p99_us = 60000.0
            command_gen_p95_us = 10000.0
            backend_submit_p95_us = 5000.0
            present_p95_us = 8000.0
            gpu_execute_p95_us = 20000.0
        }
        partial_dirty = @{
            wall_p95_us = 20000.0
            wall_p99_us = 40000.0
            command_gen_p95_us = 3000.0
            backend_submit_p95_us = 2000.0
            present_p95_us = 8000.0
            gpu_execute_p95_us = 10000.0
        }
        static_frame = @{
            wall_p95_us = 500.0
            wall_p99_us = 2000.0
        }
    }
    soft = @{
        full_refresh = @{
            wall_p95_us = 25000.0
            wall_p99_us = 50000.0
            cpu_raster_p95_us = 15000.0
            present_p95_us = 10000.0
        }
        partial_dirty = @{
            wall_p95_us = 25000.0
            wall_p99_us = 50000.0
            cpu_raster_p95_us = 15000.0
            present_p95_us = 10000.0
        }
        static_frame = @{
            wall_p95_us = 500.0
            wall_p99_us = 2000.0
        }
    }
}

function Test-PerfRun {
    param(
        [object]$Run,
        [bool]$EnforceBudgets
    )
    $failures = [System.Collections.Generic.List[string]]::new()
    if ($null -eq $Run) {
        $failures.Add('run is null')
        return $failures
    }
    if ($Run.schemaVersion -ne 2) {
        $failures.Add("schemaVersion=$($Run.schemaVersion), expected=2")
    }
    if ($Run.backend -notin @('d3d11', 'soft')) {
        $failures.Add("backend=$($Run.backend), expected d3d11|soft")
        return $failures
    }
    if ($Run.width -ne 1920 -or $Run.height -ne 1080) {
        $failures.Add("viewport=$($Run.width)x$($Run.height), expected 1920x1080")
    }
    if ([int]$Run.frames -lt 1 -or [int]$Run.warmup -lt 0) {
        $failures.Add("frames/warmup invalid: $($Run.frames)/$($Run.warmup)")
    }
    if ($null -eq $Run.coldStart) {
        $failures.Add('coldStart missing')
    } else {
        if (-not [bool]$Run.coldStart.presentBlockingMeasured) {
            $failures.Add('coldStart.presentBlockingMeasured must be true')
        }
        if ($Run.backend -eq 'd3d11') {
            if ([double]$Run.coldStart.atlasUploadBytes -le 0) {
                $failures.Add('d3d11 coldStart.atlasUploadBytes must be > 0')
            }
            if ($Run.coldStart.upload.status -ne 'measured') {
                $failures.Add("d3d11 coldStart.upload.status=$($Run.coldStart.upload.status), expected measured")
            }
            if ([double]$Run.coldStart.instanceDrawn -le 0) {
                $failures.Add('d3d11 coldStart.instanceDrawn must be > 0')
            }
        }
    }

    $scenarios = @{}
    foreach ($name in @('full_refresh', 'partial_dirty')) {
        $scenario = Get-Scenario -Run $Run -Name $name
        if ($null -eq $scenario) {
            $failures.Add("scenario $name missing")
            continue
        }
        $scenarios[$name] = $scenario
        if ([int]$scenario.frames -ne [int]$Run.frames) {
            $failures.Add("$name frames=$($scenario.frames), expected $($Run.frames)")
        }
        if ($null -eq $scenario.wallUs -or $null -eq $scenario.wallUs.backendStageSumLeWall) {
            $failures.Add("$name wallUs missing")
        } elseif (-not [bool]$scenario.wallUs.backendStageSumLeWall) {
            $failures.Add("$name backend stage sum exceeded wall time")
        }
        if ([int]$scenario.present.presentedFrames -ne [int]$scenario.frames) {
            $failures.Add("$name presentedFrames=$($scenario.present.presentedFrames), expected $($scenario.frames)")
        }
        if ([int]$scenario.present.skippedFrames -ne 0) {
            $failures.Add("$name skippedFrames=$($scenario.present.skippedFrames), expected 0")
        }
        if ((Get-StageStatus $scenario 'present_blocking') -ne 'measured') {
            $failures.Add("$name present_blocking must be measured")
        }
        # DWM / 合成器不可测不是失败，但绝不能被测成数字。
        if ((Get-StageStatus $scenario 'compositor') -ne 'unavailable') {
            $failures.Add("$name compositor must be unavailable, got $(Get-StageStatus $scenario 'compositor')")
        }
        if ($Run.backend -eq 'd3d11') {
            foreach ($stage in @('command_gen', 'backend_submit', 'gpu_execute')) {
                $status = Get-StageStatus $scenario $stage
                if ($status -eq 'not_applicable') {
                    $failures.Add("$name d3d11 stage $stage must not be not_applicable")
                }
            }
            if ((Get-StageStatus $scenario 'cpu_raster') -ne 'not_applicable') {
                $failures.Add("$name d3d11 cpu_raster must be not_applicable")
            }
        } else {
            Add-ExpectedStatus $failures $scenario $name 'cpu_raster' 'measured'
            Add-ExpectedStatus $failures $scenario $name 'command_gen' 'unavailable'
            Add-ExpectedStatus $failures $scenario $name 'backend_submit' 'not_applicable'
            Add-ExpectedStatus $failures $scenario $name 'gpu_execute' 'not_applicable'
        }
    }

    $static = Get-Scenario -Run $Run -Name 'static_frame'
    if ($null -eq $static) {
        $failures.Add('scenario static_frame missing')
    } else {
        $scenarios['static_frame'] = $static
        if ([int]$static.frames -ne [int]$Run.frames) {
            $failures.Add("static_frame frames=$($static.frames), expected $($Run.frames)")
        }
        if ($null -eq $static.wallUs -or $null -eq $static.wallUs.backendStageSumLeWall) {
            $failures.Add('static_frame wallUs missing')
        } elseif (-not [bool]$static.wallUs.backendStageSumLeWall) {
            $failures.Add('static_frame backend stage sum exceeded wall time')
        }
        if ([int]$static.present.presentedFrames -ne 0) {
            $failures.Add("static_frame presentedFrames=$($static.present.presentedFrames), expected 0")
        }
        if ([int]$static.present.skippedFrames -ne [int]$static.frames) {
            $failures.Add("static_frame skippedFrames=$($static.present.skippedFrames), expected $($static.frames)")
        }
        if ([int]$static.counters.flags.frame_skipped_frames -ne [int]$static.frames) {
            $failures.Add("static_frame frame_skipped_frames=$($static.counters.flags.frame_skipped_frames), expected $($static.frames)")
        }
        if ([int]$static.counters.flags.occluded_frames -ne 0) {
            $failures.Add("static_frame occluded_frames=$($static.counters.flags.occluded_frames), expected 0")
        }
        if ([int]$static.inputDirty.fullFrames -ne 0 -or [double]$static.inputDirty.areaPx.max -ne 0) {
            $failures.Add('static_frame must not produce input dirty regions')
        }
        if ([double]$static.backendDirty.damagedPixels.max -ne 0) {
            $failures.Add("static_frame backend damaged pixels max=$($static.backendDirty.damagedPixels.max), expected 0")
        }
        foreach ($counter in @(
            'dirty_rect_count',
            'damaged_pixels',
            'instance_pushed',
            'instance_drawn',
            'batch_count',
            'atlas_upload_bytes'
        )) {
            $value = $static.counters.PSObject.Properties[$counter].Value
            if ($null -eq $value -or [double]$value.max -ne 0) {
                $max = if ($null -eq $value) { 'missing' } else { $value.max }
                $failures.Add("static_frame counters.$counter.max=$max, expected 0")
            }
        }
        foreach ($stageProperty in @($static.stages.PSObject.Properties)) {
            $status = $stageProperty.Value.status
            if ($status -notin @('unavailable', 'not_applicable')) {
                $failures.Add("static_frame stages.$($stageProperty.Name).status=$status, expected unavailable|not_applicable")
            }
            if ([string]::IsNullOrWhiteSpace([string]$stageProperty.Value.reason)) {
                $failures.Add("static_frame stages.$($stageProperty.Name).reason missing")
            }
        }
        if ((Get-StageStatus $static 'present_blocking') -ne 'unavailable') {
            $failures.Add("static_frame present_blocking must be unavailable, got $(Get-StageStatus $static 'present_blocking')")
        }
    }

    if ($scenarios.ContainsKey('full_refresh') -and $scenarios.ContainsKey('partial_dirty')) {
        $full = $scenarios['full_refresh']
        $partial = $scenarios['partial_dirty']
        if ([int]$full.inputDirty.fullFrames -ne [int]$Run.frames) {
            $failures.Add("full_refresh inputDirty.fullFrames=$($full.inputDirty.fullFrames), expected $($Run.frames)")
        }
        if ([int]$partial.inputDirty.fullFrames -ne 0) {
            $failures.Add("partial_dirty inputDirty.fullFrames=$($partial.inputDirty.fullFrames), expected 0")
        }
        $viewportPx = [double]$Run.width * [double]$Run.height
        $partialInputRatio = [double]$partial.inputDirty.areaPx.median / $viewportPx
        if ($partialInputRatio -gt 0.05) {
            $failures.Add(("partial_dirty input dirty ratio={0:N4} > 0.0500" -f $partialInputRatio))
        }
        if ($Run.backend -eq 'd3d11') {
            $fullRatio = [double]$full.backendDirty.areaRatio.median
            $partialRatio = [double]$partial.backendDirty.areaRatio.median
            if ($fullRatio -lt 0.99) {
                $failures.Add(("full_refresh backend dirty ratio={0:N4} < 0.9900" -f $fullRatio))
            }
            if ($partialRatio -gt 0.05) {
                $failures.Add(("partial_dirty backend dirty ratio={0:N4} > 0.0500（局部脏区被升级成整窗）" -f $partialRatio))
            }
            if ([double]$full.counters.instance_drawn.median -le 0) {
                $failures.Add('full_refresh d3d11 instance_drawn median must be > 0')
            }
            if ([double]$partial.counters.instance_drawn.median -le 0) {
                $failures.Add('partial_dirty d3d11 instance_drawn median must be > 0')
            }
            if ($full.stages.command_gen.status -eq 'measured' -and $partial.stages.command_gen.status -eq 'measured' -and
                [double]$full.stages.command_gen.median -gt 0 -and
                [double]$partial.stages.command_gen.median -gt ([double]$full.stages.command_gen.median * 0.5)) {
                $failures.Add(("partial_dirty command_gen median={0:N1}us > 50% of full median={1:N1}us；局部剪枝可能失效" -f
                    [double]$partial.stages.command_gen.median, [double]$full.stages.command_gen.median))
            }
        } else {
            # SoftBackend 已支持按输入脏区局部重绘：full_refresh 仍须全窗，
            # partial_dirty 的受损面积必须接近输入脏区，不能悄悄升级成整窗。
            $fullBackendRatio = [double]$full.backendDirty.areaRatio.median
            $partialBackendRatio = [double]$partial.backendDirty.areaRatio.median
            if ($fullBackendRatio -lt 0.99) {
                $failures.Add(("soft full_refresh backend dirty ratio={0:N4} < 0.9900" -f $fullBackendRatio))
            }
            if ($partialBackendRatio -gt 0.05) {
                $failures.Add(("soft partial_dirty backend dirty ratio={0:N4} > 0.0500（局部脏区被升级成整窗）" -f $partialBackendRatio))
            }
        }
    }

    if ($EnforceBudgets -and $scenarios.Count -eq 3) {
        $budgetForBackend = $StrictBudgets[$Run.backend]
        foreach ($name in @('full_refresh', 'partial_dirty')) {
            $scenario = $scenarios[$name]
            $budget = $budgetForBackend[$name]
            Add-MaxFailure $failures $scenario.wallUs.median $budget.wall_p95_us "$name wall median_us"
            Add-MaxFailure $failures $scenario.wallUs.p95 $budget.wall_p95_us "$name wall p95_us"
            Add-MaxFailure $failures $scenario.wallUs.p99 $budget.wall_p99_us "$name wall p99_us"
            Add-MaxFailure $failures $scenario.stages.present_blocking.p95 $budget.present_p95_us "$name present_blocking p95_us"
            if ($Run.backend -eq 'd3d11') {
                Add-MaxFailure $failures $scenario.stages.command_gen.p95 $budget.command_gen_p95_us "$name command_gen p95_us"
                Add-MaxFailure $failures $scenario.stages.backend_submit.p95 $budget.backend_submit_p95_us "$name backend_submit p95_us"
                if ($scenario.stages.gpu_execute.status -eq 'measured') {
                    Add-MaxFailure $failures $scenario.stages.gpu_execute.p95 $budget.gpu_execute_p95_us "$name gpu_execute p95_us"
                }
            } else {
                Add-MaxFailure $failures $scenario.stages.cpu_raster.p95 $budget.cpu_raster_p95_us "$name cpu_raster p95_us"
            }
        }
        $staticBudget = $budgetForBackend['static_frame']
        $static = $scenarios['static_frame']
        Add-MaxFailure $failures $static.wallUs.median $staticBudget.wall_p95_us 'static_frame wall median_us'
        Add-MaxFailure $failures $static.wallUs.p95 $staticBudget.wall_p95_us 'static_frame wall p95_us'
        Add-MaxFailure $failures $static.wallUs.p99 $staticBudget.wall_p99_us 'static_frame wall p99_us'
    }

    return $failures
}

function Measure-P95Spread {
    param(
        [object[]]$Values,
        [double]$MaxP95Spread,
        [double]$MaxSmallP95DeltaUs,
        [string]$Label
    )
    $numbers = @($Values | ForEach-Object { [double]$_ })
    if ($numbers.Count -eq 0) {
        return [pscustomobject]@{
            Label        = $Label
            P95Us        = @()
            MinP95Us     = $null
            MedianP95Us  = $null
            MaxP95Us     = $null
            Spread       = $null
            Pass         = $false
            Failure      = "$Label has no p95 samples"
        }
    }
    $sorted = @($numbers | Sort-Object)
    $mid = [int][math]::Floor($sorted.Count / 2.0)
    $median = if (($sorted.Count % 2) -eq 0) {
        ([double]$sorted[$mid - 1] + [double]$sorted[$mid]) / 2.0
    } else {
        [double]$sorted[$mid]
    }
    $min = [double]$sorted[0]
    $max = [double]$sorted[$sorted.Count - 1]
    $spread = if ($sorted.Count -le 1 -or $max -eq $min) {
        0.0
    } elseif ($median -gt 0.0) {
        ($max - $min) / $median
    } else {
        $null
    }
    $delta = $max - $min
    $relative = $max -ge 1000.0
    if ($relative) {
        $pass = $null -ne $spread -and $spread -le $MaxP95Spread
        $failure = if ($null -eq $spread) {
            "$Label p95 spread is undefined because median=$median"
        } elseif (-not $pass) {
            ("{0} p95 spread={1:N4} > {2:N4} (p95=[{3}])" -f
                $Label,
                $spread,
                $MaxP95Spread,
                (@($numbers | ForEach-Object { $_.ToString('F1') }) -join ', '))
        } else {
            $null
        }
    } else {
        # 亚毫秒场景的 p95 贴近计时粒度；要求绝对抖动而非相对比例。
        $pass = $delta -le $MaxSmallP95DeltaUs
        $failure = if (-not $pass) {
            ("{0} small-p95 delta={1:N1}us > {2:N1}us (p95=[{3}])" -f
                $Label,
                $delta,
                $MaxSmallP95DeltaUs,
                (@($numbers | ForEach-Object { $_.ToString('F3') }) -join ', '))
        } else {
            $null
        }
    }
    return [pscustomobject]@{
        Label       = $Label
        P95Us       = @($numbers)
        MinP95Us    = $min
        MedianP95Us = $median
        MaxP95Us    = $max
        DeltaUs     = $delta
        Spread      = $spread
        Mode        = if ($relative) { 'relative' } else { 'absolute' }
        Pass        = $pass
        Failure     = $failure
    }
}

function Write-RunSummary {
    param([object]$Run)
    Say ("  backend={0} viewport={1}x{2} mode={3} frames={4} warmup={5}" -f
        $Run.backend, $Run.width, $Run.height, $Run.measurement.windowMode, $Run.frames, $Run.warmup)
    $upload = if ($Run.coldStart.upload.status -eq 'measured') {
        ("{0:N1}us" -f [double]$Run.coldStart.upload.value)
    } else {
        "unavailable($($Run.coldStart.upload.reason))"
    }
    Say ("  coldStart: wall={0:N0}us upload={1} bytes={2} instances={3} present_blocking={4}" -f
        [double]$Run.coldStart.wallUs, $upload, $Run.coldStart.atlasUploadBytes,
        $Run.coldStart.instanceDrawn, $Run.coldStart.presentBlockingMeasured)
    Say ("  allocations: {0} ({1})" -f $Run.allocations.status, $Run.allocations.reason)
    foreach ($name in @('full_refresh', 'partial_dirty', 'static_frame')) {
        $s = Get-Scenario -Run $Run -Name $name
        if ($null -eq $s) { continue }
        $presented = [int]$s.present.presentedFrames
        $skipped = [int]$s.present.skippedFrames
        $frameSkipped = [int]$s.counters.flags.frame_skipped_frames
        Say ("  {0}: wall median={1:N0}us p95={2:N0}us p99={3:N0}us | presented={4} skipped={5} frame_skipped={6} | input_dirty median={7:N0}px | backend_damage median={8:N0}px ratio={9:N4} | instances median={10:N0} | upload median={11:N0}B" -f
            $name,
            [double]$s.wallUs.median, [double]$s.wallUs.p95, [double]$s.wallUs.p99,
            $presented, $skipped, $frameSkipped,
            [double]$s.inputDirty.areaPx.median,
            [double]$s.backendDirty.damagedPixels.median,
            [double]$s.backendDirty.areaRatio.median,
            [double]$s.counters.instance_drawn.median,
            [double]$s.counters.atlas_upload_bytes.median)
        foreach ($stage in @('render_prepare', 'command_gen', 'cpu_raster', 'upload', 'backend_submit', 'present_blocking', 'gpu_execute', 'compositor')) {
            $st = $s.stages.$stage
            if ($null -eq $st) { continue }
            if ($st.status -eq 'measured') {
                Say ("    {0}: samples={1} median={2:N1}us p95={3:N1}us p99={4:N1}us" -f
                    $stage, $st.samples, [double]$st.median, [double]$st.p95, [double]$st.p99)
            } else {
                $reason = if ($null -ne $st.reason) { $st.reason } else { '' }
                Say ("    {0}: {1} {2}" -f $stage, $st.status, $reason)
            }
        }
    }
}

function Invoke-SelfTest {
    $failures = [System.Collections.Generic.List[string]]::new()
    Add-MaxFailure $failures 101.0 100.0 'synthetic_p95'
    if ($failures.Count -ne 1) {
        throw "self-test: expected one max-threshold failure, got $($failures.Count)"
    }
    $ok = [System.Collections.Generic.List[string]]::new()
    Add-MaxFailure $ok 99.0 100.0 'synthetic_p95'
    Add-MinFailure $ok 1.0 0.0 'synthetic_min'
    if ($ok.Count -ne 0) {
        throw "self-test: good threshold values reported failures: $($ok -join '; ')"
    }
    $ratioFailures = [System.Collections.Generic.List[string]]::new()
    Add-MaxFailure $ratioFailures (0.20 / 1.0) 0.05 'partial_dirty_ratio'
    if ($ratioFailures.Count -ne 1) {
        throw 'self-test: dirty-ratio failure path did not fail'
    }
    $staticBudget = [double]$StrictBudgets['soft']['static_frame']['wall_p95_us']
    $staticFailures = [System.Collections.Generic.List[string]]::new()
    Add-MaxFailure $staticFailures ($staticBudget + 1.0) $staticBudget 'synthetic_static_frame_wall_p95'
    if ($staticFailures.Count -ne 1) {
        throw 'self-test: static-frame budget failure path did not fail'
    }
    $stable = Measure-P95Spread -Values @(10000.0, 10000.0, 11000.0) -MaxP95Spread 1.0 -MaxSmallP95DeltaUs 500.0 -Label 'stable'
    if (-not $stable.Pass) {
        throw "self-test: stable p95 series unexpectedly failed: $($stable.Failure)"
    }
    $unstable = Measure-P95Spread -Values @(10000.0, 10000.0, 25000.0) -MaxP95Spread 1.0 -MaxSmallP95DeltaUs 500.0 -Label 'unstable'
    if ($unstable.Pass -or [string]::IsNullOrWhiteSpace([string]$unstable.Failure)) {
        throw 'self-test: p95 spread failure path did not fail with a reason'
    }
    $smallStable = Measure-P95Spread -Values @(0.1, 0.2, 0.2) -MaxP95Spread 1.0 -MaxSmallP95DeltaUs 500.0 -Label 'small-stable'
    if (-not $smallStable.Pass) {
        throw "self-test: small stable p95 series unexpectedly failed: $($smallStable.Failure)"
    }
    $smallUnstable = Measure-P95Spread -Values @(50.0, 60.0, 900.0) -MaxP95Spread 1.0 -MaxSmallP95DeltaUs 500.0 -Label 'small-unstable'
    if ($smallUnstable.Pass -or [string]::IsNullOrWhiteSpace([string]$smallUnstable.Failure)) {
        throw 'self-test: small absolute-jitter failure path did not fail with a reason'
    }
    Write-Host 'SELF-TEST: PASS (max/min/ratio/static-budget/relative-spread/small-jitter failure paths)'
    Write-Host 'SELF-TEST: exit 0; a real failure path exits 1, harness failure exits 2'
}

if ($SelfTest) {
    try {
        Invoke-SelfTest
        exit 0
    } catch {
        Write-Host "SELF-TEST: FAIL: $_"
        exit 1
    }
}

Push-Location $root
$exitCode = 0
$savedEnv = @{}
foreach ($name in @(
    'CARGO_BUILD_JOBS',
    'RUST_TEST_THREADS',
    'CARGO_TARGET_DIR',
    'CARGO_TERM_COLOR',
    'Y901_FORCE_SOFT',
    'Y901_PERF_QUICK',
    'Y901_PERF_FRAMES',
    'Y901_PERF_WARMUP',
    'Y901_HEADLESS',
    'Y901_SIMULATE_RENDER_FAIL'
)) {
    $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name)
}

try {
    $logDir = Split-Path -Parent $logPath
    New-Item -ItemType Directory -Force -Path $logDir | Out-Null

    $frames = if ($Quick) { 5 } else { 60 }
    $warmup = if ($Quick) { 2 } else { 10 }
    $env:CARGO_BUILD_JOBS = '2'
    $env:RUST_TEST_THREADS = '2'
    $env:CARGO_TERM_COLOR = 'never'
    $env:Y901_PERF_FRAMES = [string]$frames
    $env:Y901_PERF_WARMUP = [string]$warmup
    [Environment]::SetEnvironmentVariable('Y901_HEADLESS', $null)
    [Environment]::SetEnvironmentVariable('Y901_SIMULATE_RENDER_FAIL', $null)
    Remove-Item Env:Y901_FORCE_SOFT -ErrorAction SilentlyContinue
    if ($Quick) { $env:Y901_PERF_QUICK = '1' } else { [Environment]::SetEnvironmentVariable('Y901_PERF_QUICK', $null) }
    if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $env:CARGO_TARGET_DIR = Join-Path $root 'target\agent-perf-frame'
    }

    $cpu = try {
        (Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1).Name
    } catch {
        'unknown-cpu'
    }
    $gpu = try {
        ((Get-CimInstance Win32_VideoController -ErrorAction Stop | ForEach-Object Name) -join '; ')
    } catch {
        'unknown-gpu'
    }
    Say '=== Y901 1080p frame benchmark ==='
    Say ("time      : {0:o}" -f ([DateTimeOffset]::Now))
    Say ("cpu       : {0}" -f $cpu)
    Say ("gpu       : {0}" -f $gpu)
    Say ("os        : {0}" -f [Environment]::OSVersion.VersionString)
    Say ("rustc     : {0}" -f ((& rustc --version) -join ' '))
    Say ("cargo     : {0}" -f ((& cargo --version) -join ' '))
    Say ("target    : {0}" -f $env:CARGO_TARGET_DIR)
    Say ("mode      : quick={0} strict={1} only={2} frames={3} warmup={4} rounds={5} maxP95Spread={6:N4} maxSmallP95DeltaUs={7:N1}" -f
        $Quick, $Strict, $Only, $frames, $warmup, $Rounds, $MaxP95Spread, $MaxSmallP95DeltaUs)
    Say 'offline   : yes (--offline)'
    Say 'jobs      : CARGO_BUILD_JOBS=2, RUST_TEST_THREADS=2, test-threads=1'
    Say ''

    Say '=== build release test binary ==='
    $buildArgs = @(
        'test', '-p', 'y901-backend-win32', '--test', 'perf_frame_1080p',
        '--release', '--offline', '--no-run'
    )
    $build = Invoke-NativeCapture -FilePath 'cargo' -Arguments $buildArgs
    $buildOut = $build.Output
    $buildCode = $build.ExitCode
    Add-RawOutput $buildOut
    Say ("build exit={0}" -f $buildCode)
    Say ''
    if ($buildCode -ne 0) {
        Say 'PERF FRAME: HARNESS ERROR（构建失败；exit 2）'
        $exitCode = 2
    } else {
        $backends = switch ($Only) {
            'all' { @('d3d11', 'soft') }
            default { @($Only) }
        }
        $allFailures = [System.Collections.Generic.List[string]]::new()
        $missingJson = $false
        $stabilityBackends = [System.Collections.Generic.List[object]]::new()

        foreach ($backend in $backends) {
            if ($backend -eq 'soft') {
                $env:Y901_FORCE_SOFT = '1'
            } else {
                Remove-Item Env:Y901_FORCE_SOFT -ErrorAction SilentlyContinue
            }
            $runArgs = @(
                'test', '-p', 'y901-backend-win32', '--test', 'perf_frame_1080p',
                '--release', '--offline', 'bench_frame_1080p_full_and_partial',
                '--', '--ignored', '--nocapture', '--test-threads=1'
            )
            $roundRecords = [System.Collections.Generic.List[object]]::new()
            for ($round = 1; $round -le $Rounds; $round++) {
                $roundLabel = if ($Rounds -gt 1) {
                    "{0} round {1}/{2}" -f $backend, $round, $Rounds
                } else {
                    $backend
                }
                Say ("=== run {0} ===" -f $roundLabel)
                $nativeRun = Invoke-NativeCapture -FilePath 'cargo' -Arguments $runArgs
                $runOut = $nativeRun.Output
                $runCode = $nativeRun.ExitCode
                Add-RawOutput $runOut
                Say ("run exit={0}" -f $runCode)

                $jsonLine = ($runOut -split "`r?`n" | Where-Object { $_ -match '^PERF_FRAME_JSON=' } | Select-Object -Last 1)
                if ($runCode -ne 0 -or [string]::IsNullOrWhiteSpace($jsonLine)) {
                    Say ("MISSING JSON: backend={0} run_exit={1}（不伪造通过）" -f $roundLabel, $runCode)
                    $allFailures.Add("$roundLabel benchmark produced no PERF_FRAME_JSON (run exit $runCode)")
                    $missingJson = $true
                    Say ''
                    continue
                }

                $jsonText = $jsonLine.Substring('PERF_FRAME_JSON='.Length)
                try {
                    $run = $jsonText | ConvertFrom-Json
                } catch {
                    Say ("JSON PARSE ERROR: {0}" -f $_)
                    $allFailures.Add("$roundLabel JSON parse failed: $_")
                    $missingJson = $true
                    Say ''
                    continue
                }
                $backendMismatch = $run.backend -ne $backend
                if ($backendMismatch) {
                    Say ("BACKEND MISMATCH: expected backend={0}, JSON reported backend={1}" -f $backend, $run.backend)
                }
                $jsonPath = if ($Rounds -eq 1) {
                    "{0}-{1}.json" -f $jsonBasePath, $backend
                } else {
                    "{0}-{1}-r{2}.json" -f $jsonBasePath, $backend, $round
                }
                $run | ConvertTo-Json -Depth 40 | Set-Content -LiteralPath $jsonPath -Encoding utf8
                Say ("json     : {0}" -f $jsonPath)
                Write-RunSummary $run

                $roundRecords.Add([pscustomobject]@{
                    Round   = $round
                    Path    = $jsonPath
                    P95ByScenario = @{
                        full_refresh = [double]$run.scenarios.full_refresh.wallUs.p95
                        partial_dirty = [double]$run.scenarios.partial_dirty.wallUs.p95
                        static_frame = [double]$run.scenarios.static_frame.wallUs.p95
                    }
                })

                $failures = Test-PerfRun -Run $run -EnforceBudgets:$Strict
                if ($backendMismatch) {
                    $failures.Insert(0, "expected backend=$backend, JSON reported backend=$($run.backend)")
                }
                if ($failures.Count -eq 0) {
                    $label = if ($Strict) { 'PASS（结构 + 严格预算）' } else { 'PASS（结构/收据）' }
                    Say ("RESULT[{0}]: {1}" -f $roundLabel, $label)
                } else {
                    Say ("RESULT[{0}]: FAIL" -f $roundLabel)
                    foreach ($failure in $failures) {
                        Say ("  FAIL: {0}" -f $failure)
                        $allFailures.Add("${roundLabel}: $failure")
                    }
                }
                Say ''
            }

            $scenarioStability = [ordered]@{}
            $definedSpreads = [System.Collections.Generic.List[double]]::new()
            $smallDeltas = [System.Collections.Generic.List[double]]::new()
            $backendPass = $roundRecords.Count -eq $Rounds
            foreach ($scenarioName in @('full_refresh', 'partial_dirty', 'static_frame')) {
                $values = @($roundRecords | ForEach-Object { $_.P95ByScenario[$scenarioName] })
                $point = Measure-P95Spread -Values $values -MaxP95Spread $MaxP95Spread -MaxSmallP95DeltaUs $MaxSmallP95DeltaUs -Label "$backend/$scenarioName"
                $scenarioPass = $point.Pass -and $values.Count -eq $Rounds
                if ($values.Count -ne $Rounds) {
                    $allFailures.Add(("{0}/{1} stability has {2}/{3} p95 samples" -f
                        $backend, $scenarioName, $values.Count, $Rounds))
                }
                if (-not $point.Pass -and -not [string]::IsNullOrWhiteSpace([string]$point.Failure)) {
                    $allFailures.Add($point.Failure)
                }
                $scenarioStability[$scenarioName] = [ordered]@{
                    p95Us       = @($point.P95Us)
                    minP95Us    = $point.MinP95Us
                    medianP95Us = $point.MedianP95Us
                    maxP95Us    = $point.MaxP95Us
                    deltaUs     = $point.DeltaUs
                    spread      = $point.Spread
                    mode        = $point.Mode
                    pass        = $scenarioPass
                }
                if ($point.Mode -eq 'relative' -and $null -ne $point.Spread) {
                    $definedSpreads.Add([double]$point.Spread)
                }
                if ($point.Mode -eq 'absolute') {
                    $smallDeltas.Add([double]$point.DeltaUs)
                }
                if (-not $scenarioPass) {
                    $backendPass = $false
                }
            }
            $maxSpread = if ($definedSpreads.Count -gt 0) {
                [double](($definedSpreads | Measure-Object -Maximum).Maximum)
            } else {
                $null
            }
            $maxSmallDelta = if ($smallDeltas.Count -gt 0) {
                [double](($smallDeltas | Measure-Object -Maximum).Maximum)
            } else {
                $null
            }
            $stabilityBackends.Add([ordered]@{
                backend       = $backend
                rounds        = $Rounds
                samples       = $roundRecords.Count
                maxP95Spread  = $MaxP95Spread
                maxSmallP95DeltaUs = $MaxSmallP95DeltaUs
                maxSpread     = $maxSpread
                maxSmallDeltaUs = $maxSmallDelta
                pass          = $backendPass
                scenarios     = $scenarioStability
                rawRuns       = @($roundRecords | ForEach-Object { $_.Path })
            })
            Say ("stability[{0}]: rounds={1} maxSpread={2} pass={3}" -f
                $backend,
                $Rounds,
                $(if ($null -eq $maxSpread) { 'undefined' } else { "{0:N4}" -f $maxSpread }),
                $backendPass)
            Say ''
        }

        $stabilityPass = @($stabilityBackends | Where-Object { -not [bool]$_.pass }).Count -eq 0
        $stabilitySpreads = @($stabilityBackends | ForEach-Object {
            if ($null -ne $_.maxSpread) { [double]$_.maxSpread }
        })
        $stabilityGlobalMax = if ($stabilitySpreads.Count -gt 0) {
            [double](($stabilitySpreads | Measure-Object -Maximum).Maximum)
        } else {
            $null
        }
        $stabilitySmallDeltas = @($stabilityBackends | ForEach-Object {
            if ($null -ne $_.maxSmallDeltaUs) { [double]$_.maxSmallDeltaUs }
        })
        $stabilityGlobalSmallDelta = if ($stabilitySmallDeltas.Count -gt 0) {
            [double](($stabilitySmallDeltas | Measure-Object -Maximum).Maximum)
        } else {
            $null
        }
        $stabilityPath = Join-Path $evidenceRoot "$EvidenceName-stability.json"
        $stabilityDoc = [ordered]@{
            schemaVersion = 1
            kind          = 'y901.perf-frame-stability'
            generatedAtUtc = [DateTime]::UtcNow.ToString('o')
            stability = [ordered]@{
                rounds       = $Rounds
                maxP95Spread = $MaxP95Spread
                maxSmallP95DeltaUs = $MaxSmallP95DeltaUs
                maxSpread    = $stabilityGlobalMax
                maxSmallDeltaUs = $stabilityGlobalSmallDelta
                pass         = $stabilityPass
                backends     = @($stabilityBackends)
            }
        }
        $stabilityDoc | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $stabilityPath -Encoding utf8
        Say ("stability: rounds={0} maxP95Spread={1:N4} maxSpread={2} pass={3}" -f
            $Rounds,
            $MaxP95Spread,
            $(if ($null -eq $stabilityGlobalMax) { 'undefined' } else { "{0:N4}" -f $stabilityGlobalMax }),
            $stabilityPass)
        Say ("stability json: {0}" -f $stabilityPath)
        if (-not $stabilityPass) {
            $allFailures.Add('cross-round p95 stability failed')
        }
        Say ''

        if ($missingJson) {
            $exitCode = 2
        } elseif ($allFailures.Count -gt 0) {
            $exitCode = 1
        }

        Say '=== summary ==='
        foreach ($line in $allFailures) {
            Say ("FAIL {0}" -f $line)
        }
        if ($exitCode -eq 0) {
            Say 'PERF FRAME: PASS'
        } elseif ($exitCode -eq 2) {
            Say 'PERF FRAME: HARNESS ERROR/RUN UNAVAILABLE（exit 2；见上方日志）'
        } else {
            Say 'PERF FRAME: FAILED（exit 1）'
        }
        Say ("log       : {0}" -f $logPath)
    }
} catch {
    Say ("HARNESS ERROR: {0}" -f $_)
    $exitCode = 2
} finally {
    foreach ($name in $savedEnv.Keys) {
        [Environment]::SetEnvironmentVariable($name, $savedEnv[$name])
    }
    $logDir = Split-Path -Parent $logPath
    if (Test-Path -LiteralPath $logDir) {
        Set-Content -LiteralPath $logPath -Value ($script:LogLines -join [Environment]::NewLine) -Encoding utf8
    }
    Pop-Location
}

exit $exitCode
