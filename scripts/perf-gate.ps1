# 一条命令复跑性能基准（本地与 CI 用同一套）。
#
# 为什么需要它：性能数字散在几个墙钟断言与 `--nocapture` 打印里，
# 而 `docs/PERFORMANCE.md` 的数字是**手工复测**留下的 —— 换台机器、隔几周，
# 就没人能快速回答"现在还是这个数吗"。这个脚本把"当时怎么测的"固化成可执行文件，
# 输出里带机器信息，便于把结果贴进文档。
#
# 用法：
#   powershell -NoProfile -File scripts/perf-gate.ps1              # 默认项（不含 1080p frame）
#   powershell -NoProfile -File scripts/perf-gate.ps1 -Only grid   # 只跑一项
#   powershell -NoProfile -File scripts/perf-gate.ps1 -Only stats  # 打印分阶段统计 JSON
#   powershell -NoProfile -File scripts/perf-gate.ps1 -Only frame -FrameQuick
#   powershell -NoProfile -File scripts/perf-gate.ps1 -Only shaping
#   powershell -NoProfile -File scripts/perf-gate.ps1 -Only atlas
#   powershell -NoProfile -File scripts/perf-gate.ps1 -NoEnforce   # 只测不断言（看数字）
#   powershell -NoProfile -File scripts/perf-gate.ps1 -SkipGpu     # CI 无 GPU：允许 SKIP[GPU]，结果不可发布
#   powershell -NoProfile -File scripts/perf-gate.ps1 -SelfTest    # 只测汇总/失败分类
#
# 退出码：0 = 全部通过；1 = 有代码/性能失败；2 = 只有依赖/网络失败。
# 每次运行都会写稳定 JSON（默认 target/perf-gate-summary.json）。
#
# **默认强制阈值**：墙钟断言只有在 `Y901_PERF_GATE=1` 时生效（`0`/空值表示关闭），
# 而共享 CI runner 的墙钟不可靠 —— 所以本脚本**默认设 Y901_PERF_GATE=1**
# （这是"想当门禁"的语义）。要纯粹看数字就加 `-NoEnforce`；它会移除继承的
# `Y901_PERF_GATE`，确保子进程不会因父 shell 的残留值继续断言。
#
# 每个基准的"是否 #[ignore]"不同（grid_perf 是普通测试，其余有的是 ignore），
# 所以一律用 `--include-ignored` 而不是 `--ignored`：后者会把非 ignore 的用例过滤掉，
# 结果是"跑了 0 个用例却 PASS"——那正是本仓库最忌讳的假绿。
param(
    [ValidateSet('all', 'grid', 'layout', 'dirty', 'soft', 'stats', 'tree', 'shaping', 'atlas', 'frame', 'frame1080p')]
    [string]$Only = 'all',
    [switch]$NoEnforce,
    # 1080p frame 子脚本的短跑模式（5 帧/2 预热）；默认 false = 60 帧/10 预热。
    # 只影响显式 `-Only frame` / `-Only frame1080p`，默认 `all` 仍不包含 frame。
    [switch]$FrameQuick,
    # shaped/bidi 与图集压力子脚本的短跑模式；默认 `all` 会包含两项。
    [switch]$ShapingQuick,
    [switch]$AtlasQuick,
    # 强制只用本地缓存（不联网）。
    #
    # 默认**不**强制：本脚本会先试 `--offline`（本地最快），一旦发现是
    # "依赖没下载"就自动联网重试。CI runner 首次运行时 registry 缓存是冷的，
    # 写死 `--offline` 会让 4 项基准一起红，看起来像性能退化 ——
    # 真实发生过一次（Perf gate run 45174360573，全部报 `failed to download`）。
    [switch]$Offline,
    # CI 的 windows runner 没有硬件 GPU。允许 D3D11 stats 以 SKIP[GPU] 留痕，
    # 但这不是"通过"：summary 会写 skipped、releaseReady=false，最终行是
    # `PERF GATE NOT RELEASABLE (SKIP GPU: N)`，只有 CI 包装层可显式接受。
    [switch]$SkipGpu,
    # 稳定 JSON 摘要路径；相对路径按仓库根目录解析。
    [string]$JsonPath = 'target\perf-gate-summary.json',
    # 只测汇总与失败分类，不跑 cargo。故意把期望退出码写错时自测必须失败。
    [switch]$SelfTest
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

if ($NoEnforce) {
    Remove-Item Env:Y901_PERF_GATE -ErrorAction SilentlyContinue
} else {
    $env:Y901_PERF_GATE = '1'
}

$jsonPathFull = if ([System.IO.Path]::IsPathRooted($JsonPath)) {
    $JsonPath
} else {
    Join-Path $root $JsonPath
}

function Get-PerfGateExitCode {
    param([object[]]$Results)
    $failed = @($Results | Where-Object { [int]$_.Code -ne 0 })
    if ($failed.Count -eq 0) { return 0 }
    $codeFailures = @($failed | Where-Object { -not [bool]$_.Dependency })
    if ($codeFailures.Count -gt 0) { return 1 }
    return 2
}

function Get-PerfGateTestStats {
    param([string]$Output)

    $passed = 0
    $failed = 0
    $targets = 0
    foreach ($m in [regex]::Matches($Output, 'test result:\s+\w+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed')) {
        $passed += [int]$m.Groups[1].Value
        $failed += [int]$m.Groups[2].Value
        $targets++
    }
    return [pscustomobject]@{
        Passed  = $passed
        Failed  = $failed
        Targets = $targets
    }
}

function Get-PerfGateCargoTestOutcome {
    param(
        [int]$CargoExitCode,
        [string]$Output,
        [bool]$Dependency
    )

    $stats = Get-PerfGateTestStats -Output $Output
    if ($CargoExitCode -ne 0) {
        if ($Dependency) {
            return [pscustomobject]@{
                Status   = 'dependency'
                Code     = 2
                Dependency = $true
                Reason   = 'cargo failure matched the dependency/network classifier'
                TestStats = $stats
            }
        }
        return [pscustomobject]@{
            Status   = 'fail'
            Code     = 1
            Dependency = $false
            Reason   = "cargo exited $CargoExitCode"
            TestStats = $stats
        }
    }
    if ($stats.Targets -lt 1 -or $stats.Passed -lt 1) {
        return [pscustomobject]@{
            Status   = 'fail'
            Code     = 1
            Dependency = $false
            Reason   = "test result contained zero tests (passed=$($stats.Passed), targets=$($stats.Targets))"
            TestStats = $stats
        }
    }
    if ($stats.Failed -ne 0) {
        return [pscustomobject]@{
            Status   = 'fail'
            Code     = 1
            Dependency = $false
            Reason   = "test result contained failures (failed=$($stats.Failed))"
            TestStats = $stats
        }
    }
    return [pscustomobject]@{
        Status   = 'pass'
        Code     = 0
        Dependency = $false
        Reason   = ''
        TestStats = $stats
    }
}

function Get-PerfGateStatsOutcome {
    param(
        [int]$CargoExitCode,
        [string]$Output,
        [bool]$HasMeasurementJson,
        [bool]$HasSkipMarker,
        [bool]$Dependency,
        [bool]$AllowGpuSkip = $false,
        [string]$SkipKind = ''
    )

    $testOutcome = Get-PerfGateCargoTestOutcome `
        -CargoExitCode $CargoExitCode `
        -Output $Output `
        -Dependency $Dependency
    if ($testOutcome.Status -ne 'pass') {
        return $testOutcome
    }
    if (-not $HasMeasurementJson) {
        if ($HasSkipMarker) {
            if (-not $AllowGpuSkip -or $SkipKind -ne 'GPU') {
                $reason = if ($SkipKind -eq 'ENV') {
                    'tests produced no measurement JSON and wrote SKIP[ENV]; -SkipGpu cannot accept environment skips'
                } else {
                    'tests produced no measurement JSON and wrote an unclassified SKIP marker; pass -SkipGpu only for a SKIP[GPU] marker'
                }
                return [pscustomobject]@{
                    Status   = 'fail'
                    Code     = 1
                    Dependency = $false
                    Skipped  = $false
                    SkipKind = $SkipKind
                    Reason   = $reason
                    TestStats = $testOutcome.TestStats
                }
            }
            return [pscustomobject]@{
                Status   = 'skip'
                Code     = 2
                Dependency = $true
                Skipped  = $true
                SkipKind = 'GPU'
                Reason   = 'tests passed but produced no measurement JSON (GPU SKIP allowed by -SkipGpu)'
                TestStats = $testOutcome.TestStats
            }
        }
        return [pscustomobject]@{
            Status   = 'fail'
            Code     = 1
            Dependency = $false
            Skipped  = $false
            Reason   = 'tests passed but produced no measurement JSON'
            TestStats = $testOutcome.TestStats
        }
    }
    return $testOutcome
}

function Get-PerfGateReleaseReady {
    param(
        [int]$ExitCode,
        [int]$CurrentDirty,
        [string]$CurrentHead,
        [bool]$Enforced
    )

    return (
        $ExitCode -eq 0 -and
        $CurrentDirty -eq 0 -and
        -not [string]::IsNullOrWhiteSpace($CurrentHead) -and
        $Enforced
    )
}

function Get-PerfGateFrameOutcome {
    param(
        [int]$ChildExitCode,
        [bool]$JsonComplete
    )
    switch ($ChildExitCode) {
        0 {
            if ($JsonComplete) {
                return [pscustomobject]@{
                    Status         = 'pass'
                    Code           = 0
                    Dependency     = $false
                    Classification = 'pass'
                }
            }
            return [pscustomobject]@{
                Status         = 'fail'
                Code           = 1
                Dependency     = $false
                Classification = 'child_exit_0_but_json_incomplete'
            }
        }
        1 {
            return [pscustomobject]@{
                Status         = 'fail'
                Code           = 1
                Dependency     = $false
                Classification = 'child_exit_1_contract_or_budget_failure'
            }
        }
        2 {
            return [pscustomobject]@{
                Status         = 'dependency'
                Code           = 2
                Dependency     = $true
                Classification = 'child_exit_2_environment_harness_or_no_gpu'
            }
        }
        default {
            return [pscustomobject]@{
                Status         = 'fail'
                Code           = 1
                Dependency     = $false
                Classification = "unexpected_child_exit_$ChildExitCode"
            }
        }
    }
}

function Get-ChildEvidenceCompleteness {
    param(
        [object]$Document,
        [string]$ExpectedKind
    )
    if ($null -eq $Document) { return $false }
    if ([string]$Document.kind -ne $ExpectedKind) { return $false }
    if ($null -eq $Document.overall -or -not [bool]$Document.overall.pass) { return $false }
    switch ($ExpectedKind) {
        'y901.perf-shaping' {
            return ([int]$Document.jsonLineCount -ge 1 -and @($Document.scenarios).Count -ge 5)
        }
        'y901.perf-atlas' {
            return (
                [int]$Document.sourceSchemaVersion -eq 3 -and
                $null -ne $Document.testResult -and
                [int]$Document.testResult.Passed -ge 1 -and
                [int]$Document.testResult.Failed -eq 0
            )
        }
        default { return $true }
    }
}

function Invoke-PerfGateSelfTest {
    $pass = [pscustomobject]@{ Name = 'pass'; Code = 0; Dependency = $false }
    $performanceFailure = [pscustomobject]@{ Name = 'perf'; Code = 1; Dependency = $false }
    $dependencyFailure = [pscustomobject]@{ Name = 'dependency'; Code = 1; Dependency = $true }
    $cases = @(
        @{ Label = 'all pass'; Results = @($pass); Expected = 0 },
        @{ Label = 'performance failure'; Results = @($pass, $performanceFailure); Expected = 1 },
        @{ Label = 'dependency failure only'; Results = @($pass, $dependencyFailure); Expected = 2 },
        @{ Label = 'mixed failure stays performance failure'; Results = @($performanceFailure, $dependencyFailure); Expected = 1 }
    )
    foreach ($case in $cases) {
        $actual = Get-PerfGateExitCode -Results $case.Results
        if ($actual -ne $case.Expected) {
            throw "self-test: $($case.Label) exit=$actual expected=$($case.Expected)"
        }
    }

    $perfPassOutput = "running 2 tests`ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`n"
    $perfZeroOutput = "running 0 tests`ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`n"
    $perfFailedOutput = "running 2 tests`ntest result: FAILED. 1 passed; 1 failed; 0 ignored`n"
    $perfStats = Get-PerfGateTestStats -Output $perfPassOutput
    if ($perfStats.Passed -ne 2 -or $perfStats.Failed -ne 0 -or $perfStats.Targets -ne 1) {
        throw 'self-test: perf test result parser'
    }
    $passOutcome = Get-PerfGateCargoTestOutcome -CargoExitCode 0 -Output $perfPassOutput -Dependency $false
    if ($passOutcome.Status -ne 'pass' -or $passOutcome.Code -ne 0) {
        throw 'self-test: valid perf test output was rejected'
    }
    $zeroOutcome = Get-PerfGateCargoTestOutcome -CargoExitCode 0 -Output $perfZeroOutput -Dependency $false
    if ($zeroOutcome.Status -ne 'fail' -or $zeroOutcome.Code -ne 1) {
        throw 'self-test: zero-test perf output was accepted'
    }
    $failedOutcome = Get-PerfGateCargoTestOutcome -CargoExitCode 0 -Output $perfFailedOutput -Dependency $false
    if ($failedOutcome.Status -ne 'fail') {
        throw 'self-test: failed perf test result was accepted'
    }
    $dependencyOutcome = Get-PerfGateCargoTestOutcome -CargoExitCode 1 -Output 'failed to download dependency' -Dependency $true
    if ($dependencyOutcome.Status -ne 'dependency' -or $dependencyOutcome.Code -ne 2) {
        throw 'self-test: dependency failure was not classified'
    }
    $statsNoJson = Get-PerfGateStatsOutcome -CargoExitCode 0 -Output $perfPassOutput -HasMeasurementJson $false -HasSkipMarker $false -Dependency $false
    if ($statsNoJson.Status -ne 'fail') {
        throw 'self-test: stats without measurement JSON was accepted'
    }
    $statsSkipDenied = Get-PerfGateStatsOutcome -CargoExitCode 0 -Output $perfPassOutput -HasMeasurementJson $false -HasSkipMarker $true -Dependency $false -AllowGpuSkip $false
    if ($statsSkipDenied.Status -ne 'fail' -or $statsSkipDenied.Code -ne 1) {
        throw 'self-test: skipped stats without -SkipGpu was not rejected'
    }
    $statsSkip = Get-PerfGateStatsOutcome -CargoExitCode 0 -Output $perfPassOutput -HasMeasurementJson $false -HasSkipMarker $true -Dependency $false -AllowGpuSkip $true -SkipKind 'GPU'
    if ($statsSkip.Status -ne 'skip') {
        throw 'self-test: skipped stats with -SkipGpu was not classified as skip'
    }
    if (-not $statsSkip.Skipped) {
        throw 'self-test: allowed GPU skip was not marked as skipped'
    }
    if ($statsSkip.SkipKind -ne 'GPU') {
        throw 'self-test: allowed GPU skip lost its skip kind'
    }
    $envSkipDenied = Get-PerfGateStatsOutcome -CargoExitCode 0 -Output $perfPassOutput -HasMeasurementJson $false -HasSkipMarker $true -Dependency $false -AllowGpuSkip $true -SkipKind 'ENV'
    if ($envSkipDenied.Status -ne 'fail' -or $envSkipDenied.Code -ne 1) {
        throw 'self-test: SKIP[ENV] was accepted by -SkipGpu'
    }
    $statsJson = Get-PerfGateStatsOutcome -CargoExitCode 0 -Output $perfPassOutput -HasMeasurementJson $true -HasSkipMarker $false -Dependency $false
    if ($statsJson.Status -ne 'pass') {
        throw 'self-test: stats with measurement JSON was rejected'
    }
    if (-not (Get-PerfGateReleaseReady -ExitCode 0 -CurrentDirty 0 -CurrentHead 'abc' -Enforced $true)) {
        throw 'self-test: clean enforced run was not release-ready'
    }
    if (Get-PerfGateReleaseReady -ExitCode 0 -CurrentDirty 1 -CurrentHead 'abc' -Enforced $true) {
        throw 'self-test: dirty run was marked release-ready'
    }
    if (Get-PerfGateReleaseReady -ExitCode 0 -CurrentDirty 0 -CurrentHead 'abc' -Enforced $false) {
        throw 'self-test: NoEnforce run was marked release-ready'
    }
    if (Get-PerfGateReleaseReady -ExitCode 1 -CurrentDirty 0 -CurrentHead 'abc' -Enforced $true) {
        throw 'self-test: failed run was marked release-ready'
    }

    $frameCases = @(
        @{ Label = 'frame pass'; Exit = 0; Json = $true; Status = 'pass'; Dependency = $false; Overall = 0 },
        @{ Label = 'frame budget failure'; Exit = 1; Json = $true; Status = 'fail'; Dependency = $false; Overall = 1 },
        @{ Label = 'frame env/no-GPU dependency'; Exit = 2; Json = $false; Status = 'dependency'; Dependency = $true; Overall = 2 },
        @{ Label = 'frame exit 0 with missing JSON is contract failure'; Exit = 0; Json = $false; Status = 'fail'; Dependency = $false; Overall = 1 },
        @{ Label = 'frame unexpected exit is failure'; Exit = 7; Json = $true; Status = 'fail'; Dependency = $false; Overall = 1 }
    )
    foreach ($case in $frameCases) {
        $outcome = Get-PerfGateFrameOutcome -ChildExitCode $case.Exit -JsonComplete $case.Json
        $actual = Get-PerfGateExitCode -Results @([pscustomobject]@{
            Code       = $outcome.Code
            Dependency = $outcome.Dependency
        })
        if ($outcome.Status -ne $case.Status -or [bool]$outcome.Dependency -ne [bool]$case.Dependency -or $actual -ne $case.Overall) {
            throw "self-test: $($case.Label) status=$($outcome.Status) dependency=$($outcome.Dependency) exit=$actual"
        }
    }
    $envOutcome = Get-PerfGateFrameOutcome -ChildExitCode 2 -JsonComplete $false
    if ($envOutcome.Status -eq 'fail') {
        throw 'self-test: environment/no-GPU exit 2 was misclassified as performance failure'
    }

    $shapedGood = [pscustomobject]@{
        kind          = 'y901.perf-shaping'
        jsonLineCount = 5
        scenarios     = @(1, 2, 3, 4, 5)
        overall       = [pscustomobject]@{ pass = $true }
    }
    $atlasGood = [pscustomobject]@{
        kind                = 'y901.perf-atlas'
        sourceSchemaVersion = 3
        testResult          = [pscustomobject]@{ Passed = 1; Failed = 0 }
        overall             = [pscustomobject]@{ pass = $true }
    }
    if (-not (Get-ChildEvidenceCompleteness -Document $shapedGood -ExpectedKind 'y901.perf-shaping')) {
        throw 'self-test: complete shaped evidence was rejected'
    }
    if (-not (Get-ChildEvidenceCompleteness -Document $atlasGood -ExpectedKind 'y901.perf-atlas')) {
        throw 'self-test: complete atlas evidence was rejected'
    }
    $shapedMissingScenario = [pscustomobject]@{
        kind          = 'y901.perf-shaping'
        jsonLineCount = 4
        scenarios     = @(1, 2, 3, 4)
        overall       = [pscustomobject]@{ pass = $true }
    }
    if (Get-ChildEvidenceCompleteness -Document $shapedMissingScenario -ExpectedKind 'y901.perf-shaping') {
        throw 'self-test: shaped evidence with missing scenarios was accepted'
    }
    $atlasWrongSchema = [pscustomobject]@{
        kind                = 'y901.perf-atlas'
        sourceSchemaVersion = 2
        testResult          = [pscustomobject]@{ Passed = 1; Failed = 0 }
        overall             = [pscustomobject]@{ pass = $true }
    }
    if (Get-ChildEvidenceCompleteness -Document $atlasWrongSchema -ExpectedKind 'y901.perf-atlas') {
        throw 'self-test: atlas evidence with schema v2 was accepted'
    }

    $path = Join-Path ([System.IO.Path]::GetTempPath()) ("y901-perf-gate-selftest-{0}.json" -f [guid]::NewGuid().ToString('N'))
    try {
        $summary = [ordered]@{
            schemaVersion = 1
            ok            = $false
            worktreeClean = $false
            releaseReady  = $false
            exitCode      = 2
            results       = @(
                [ordered]@{ name = 'dependency'; status = 'dependency'; code = 1 },
                [ordered]@{ name = 'frame'; kind = 'frame-1080p'; status = 'dependency'; code = 2; metrics = @('classification=child_exit_2_environment_harness_or_no_gpu') }
            )
        }
        [System.IO.File]::WriteAllText($path, (($summary | ConvertTo-Json -Depth 6) + "`n"), (New-Object System.Text.UTF8Encoding($false)))
        $roundTrip = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
        if ($roundTrip.schemaVersion -ne 1 -or $roundTrip.exitCode -ne 2 -or
            $roundTrip.worktreeClean -ne $false -or $roundTrip.releaseReady -ne $false -or
            $roundTrip.results[0].status -ne 'dependency' -or
            $roundTrip.results[1].kind -ne 'frame-1080p' -or
            $roundTrip.results[1].status -ne 'dependency') {
            throw 'self-test: JSON round-trip changed the summary contract'
        }
    } finally {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }
    Write-Host '[self-test] PASS: exit 0 / 1 / 2 + child mapping + test-count/stats-JSON/release-ready contracts + JSON round-trip'
}

if ($SelfTest) {
    try {
        Invoke-PerfGateSelfTest
        Pop-Location
        exit 0
    } catch {
        Write-Host "[self-test] FAIL: $_"
        Pop-Location
        exit 1
    }
}

$machine = try { (Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1).Name } catch { 'unknown-cpu' }
$rustcVersion = ((& rustc --version) -join ' ')
$currentHead = ''
$currentDirty = -1
if (Get-Command git -ErrorAction SilentlyContinue) {
    $currentHead = ((& git rev-parse HEAD 2>$null) -join '').Trim()
    $currentDirty = @(& git status --porcelain 2>$null).Count
}
$worktreeClean = ($currentDirty -eq 0)
$enforced = (-not $NoEnforce)
Write-Host "=== Y901 perf gate ==="
Write-Host "cpu      : $machine"
Write-Host "os       : $([System.Environment]::OSVersion.VersionString)"
Write-Host "rustc    : $rustcVersion"
Write-Host "enforce  : $(if ($NoEnforce) { 'no（只测数字；已清除 Y901_PERF_GATE）' } else { 'yes（Y901_PERF_GATE=1）' })"
Write-Host "clean    : $(if ($worktreeClean) { 'yes' } else { 'no（not release-ready）' })"
Write-Host "json     : $jsonPathFull"
Write-Host ""

$results = @()

# "这次失败到底是不是性能问题"——必须区分开：
# 依赖下载失败/工具链问题都**不是**性能退化，但退出码一样是 1，
# 混在一起报就会误导人（上一次 Perf gate 红就是这么来的）。
$networkPattern = 'failed to download|Unable to update|no matching package named|offline mode|spurious network|Couldn''t resolve hostname|failed to fetch|Connection refused|timed out|network failure|registry index'

function Invoke-Bench([string]$name, [string]$package, [string]$test, [string]$filter = '') {
    Write-Host "=== $name ==="
    $started = [DateTime]::UtcNow
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    $base = @('test', '-p', $package, '--test', $test, '--release')
    $tail = @('--', '--include-ignored', '--nocapture')
    if ($filter) { $tail += $filter }

    # 先离线（本地命中缓存最快、断网也不会卡），不在 `-Offline` 时再允许联网重试。
    $attempts = @(, @('--offline'))
    if (-not $Offline) { $attempts += , @() }

    $out = ''
    $code = 1
    for ($i = 0; $i -lt $attempts.Count; $i++) {
        $cargoArgs = $base + $attempts[$i] + $tail
        $out = & cargo @cargoArgs 2>&1 | Out-String
        $code = $LASTEXITCODE
        if ($code -eq 0) { break }
        if ($out -notmatch $networkPattern) { break }
        # 只有"后面还有一次联网尝试"时才说这句（`-Offline` 下不该出现）
        if ($i + 1 -lt $attempts.Count) { Write-Host "  （依赖下载失败，改为联网重试）" }
    }
    if ($code -ne 0 -and $out -match $networkPattern) {
        Write-Host "  !! 这次失败是**依赖/网络**问题，不是性能退化。"
    }
    # 只打印带含语义数字的行：这些基准都把结果 eprintln! 出来。
    # 同时滤掉 PowerShell 把 cargo 的 stderr 当异常回显时插入的那一堆噪声行
    # （`At F:\…char:12`、`CategoryInfo`、`+ CategoryInfo` …），它们不带信息只有干扰。
    $noise = '^\s*(cargo(\.exe)?\s*:\s*)?(Compiling|Finished|Running|warning|Downloaded|Downloading|Blocking)|CategoryInfo|FullyQualifiedErrorId|^\s*At [A-Z]:|^\s*\+ |^\s*所在位置|^\s*\+ CategoryInfo'
    $lines = ($out -split "`n") | Where-Object { $_ -match '\d' -and $_ -notmatch $noise }
    $metrics = @($lines | ForEach-Object { $_.Trim() })
    foreach ($l in $metrics) { Write-Host "  $l" }
    if ($code -ne 0) {
        ($out -split "`n" | Select-Object -Last 12) | ForEach-Object { Write-Host "  $_" }
    }
    $stopwatch.Stop()
    $dependency = ($code -ne 0 -and $out -match $networkPattern)
    $testOutcome = Get-PerfGateCargoTestOutcome -CargoExitCode $code -Output $out -Dependency $dependency
    $metrics += "cargo_code=$code"
    $metrics += "test_passed=$($testOutcome.TestStats.Passed) test_failed=$($testOutcome.TestStats.Failed) test_targets=$($testOutcome.TestStats.Targets)"
    if ($testOutcome.Reason) { $metrics += "contract=$($testOutcome.Reason)" }
    $script:results += [pscustomobject]@{
        Name        = $name
        Kind        = 'cargo-test'
        Code        = $testOutcome.Code
        Dependency  = $testOutcome.Dependency
        Status      = $testOutcome.Status
        Skipped     = $false
        StartedUtc  = $started.ToString('o')
        DurationMs  = [math]::Round($stopwatch.Elapsed.TotalMilliseconds, 1)
        Metrics     = $metrics
    }
    Write-Host ""
}

# 分阶段统计（RenderStats）：**不是阈值基准**，而是把"一帧的各阶段耗时"打成 JSON 行，
# 便于贴进 docs/PERFORMANCE.md 或跨机器比较。因此：
# - 用 `--nocapture` 抓 eprintln 出的 JSON 行；
# - 不设墙钟阈值（阈值会随机器漂移，硬编码只会制造假红）；
# - 没有测量 JSON、或 cargo/test 契约不通过时**不得算 PASS**。
function Invoke-Stats([string]$name, [string]$package, [string]$test, [string]$envName, [string]$envValue) {
    Write-Host "=== $name ==="
    $started = [DateTime]::UtcNow
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    $prev = [Environment]::GetEnvironmentVariable($envName)
    [Environment]::SetEnvironmentVariable($envName, $envValue)
    try {
        $out = & cargo test -p $package --test $test --release --offline -- --nocapture --test-threads=1 2>&1 | Out-String
        $code = $LASTEXITCODE
    } finally {
        [Environment]::SetEnvironmentVariable($envName, $prev)
    }
    # JSON 行以 `{` 开头、`"frame"` 打头（render_stats::write_json 的固定形状）。
    $json = @(($out -split "`n") | Where-Object { $_ -match '^\s*\{\s*"frame"' })
    $skip = @(($out -split "`n") | Where-Object { $_ -match 'SKIP\[(GPU|ENV)\]:' })
    $hasJson = ($json.Count -gt 0)
    $hasSkip = ($skip.Count -gt 0)
    $skipKind = if (@($skip | Where-Object { $_ -match 'SKIP\[ENV\]:' }).Count -gt 0) {
        'ENV'
    } elseif (@($skip | Where-Object { $_ -match 'SKIP\[GPU\]:' }).Count -gt 0) {
        'GPU'
    } else {
        ''
    }
    $metrics = @()
    if (-not $hasJson) {
        Write-Host "  （没有 JSON 行：本机可能没有可用设备，或用例按约定留痕跳过）"
        if ($hasSkip) {
            $metrics = @($skip | ForEach-Object { $_.Trim() })
        } else {
            $metrics = @(
                $out -split "`r?`n" |
                    Where-Object { -not [string]::IsNullOrWhiteSpace($_) } |
                    Select-Object -Last 12 |
                    ForEach-Object { "output=$($_.Trim())" }
            )
        }
        foreach ($l in $metrics) { Write-Host "  $l" }
    } else {
        $metrics = @($json | ForEach-Object { $_.Trim() })
        foreach ($l in $metrics) { Write-Host "  $l" }
    }
    $stopwatch.Stop()
    $dependency = ($code -ne 0 -and $out -match $networkPattern)
    $statsOutcome = Get-PerfGateStatsOutcome `
        -CargoExitCode $code `
        -Output $out `
        -HasMeasurementJson $hasJson `
        -HasSkipMarker $hasSkip `
        -Dependency $dependency `
        -AllowGpuSkip ([bool]$SkipGpu) `
        -SkipKind $skipKind
    $metrics += "cargo_code=$code measurement_json=$hasJson skip_marker=$hasSkip"
    $metrics += "test_passed=$($statsOutcome.TestStats.Passed) test_failed=$($statsOutcome.TestStats.Failed) test_targets=$($statsOutcome.TestStats.Targets)"
    if ($statsOutcome.Reason) { $metrics += "contract=$($statsOutcome.Reason)" }
    $script:results += [pscustomobject]@{
        Name       = $name
        Kind       = 'stats'
        Code       = $statsOutcome.Code
        Dependency = $statsOutcome.Dependency
        Status     = $statsOutcome.Status
        Skipped    = [bool]$statsOutcome.Skipped
        SkipKind   = [string]$statsOutcome.SkipKind
        StartedUtc = $started.ToString('o')
        DurationMs = [math]::Round($stopwatch.Elapsed.TotalMilliseconds, 1)
        Metrics    = $metrics
    }
    Write-Host ""
}

function Format-PerfMetricNumber {
    param([object]$Value)
    if ($null -eq $Value) { return 'missing' }
    return ([double]$Value).ToString('F1', [System.Globalization.CultureInfo]::InvariantCulture)
}

function Add-FrameJsonMetrics {
    param(
        [string]$Path,
        [string]$ExpectedBackend,
        [System.Collections.Generic.List[string]]$Metrics
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        $Metrics.Add("backend=$ExpectedBackend json=missing path=$Path")
        return $false
    }
    try {
        $run = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    } catch {
        $Metrics.Add("backend=$ExpectedBackend json=parse-error path=$Path error=$_")
        return $false
    }

    $complete = $true
    if ($run.schemaVersion -ne 2) {
        $Metrics.Add("backend=$ExpectedBackend schemaVersion=$($run.schemaVersion) expected=2")
        $complete = $false
    }
    if ($run.backend -ne $ExpectedBackend) {
        $Metrics.Add("backend=$ExpectedBackend json_backend=$($run.backend) mismatch")
        $complete = $false
    }
    $windowMode = if ($null -ne $run.measurement) { $run.measurement.windowMode } else { 'missing' }
    $Metrics.Add("backend=$ExpectedBackend frames=$($run.frames) warmup=$($run.warmup) windowMode=$windowMode")

    $scenarioProperties = @($run.scenarios.PSObject.Properties)
    if ($scenarioProperties.Count -eq 0) {
        $Metrics.Add("backend=$ExpectedBackend scenarios=missing")
        $complete = $false
    }
    foreach ($requiredScenario in @('full_refresh', 'partial_dirty', 'static_frame')) {
        if ($null -eq $run.scenarios.PSObject.Properties[$requiredScenario]) {
            $Metrics.Add("backend=$ExpectedBackend scenario=$requiredScenario missing")
            $complete = $false
        }
    }
    foreach ($scenarioProperty in $scenarioProperties) {
        $scenario = $scenarioProperty.Value
        $stageP95 = [System.Collections.Generic.List[string]]::new()
        if ($null -ne $scenario.stages) {
            foreach ($stageProperty in @($scenario.stages.PSObject.Properties)) {
                if ($stageProperty.Value.status -eq 'measured') {
                    $stageP95.Add(("{0}_p95_us={1}" -f
                        $stageProperty.Name,
                        (Format-PerfMetricNumber $stageProperty.Value.p95)))
                }
            }
        }
        $stages = if ($stageP95.Count -gt 0) { $stageP95 -join ',' } else { 'none' }
        $Metrics.Add(("backend={0} scenario={1} presented={2} skipped={3} wall_p95_us={4} wall_p99_us={5} stages={6}" -f
            $ExpectedBackend,
            $scenarioProperty.Name,
            $scenario.present.presentedFrames,
            $scenario.present.skippedFrames,
            (Format-PerfMetricNumber $scenario.wallUs.p95),
            (Format-PerfMetricNumber $scenario.wallUs.p99),
            $stages))
    }
    return $complete
}

function Add-FrameLogMetrics {
    param(
        [string]$Path,
        [System.Collections.Generic.List[string]]$Metrics
    )
    $Metrics.Add("log=$Path")
    if (-not (Test-Path -LiteralPath $Path)) {
        $Metrics.Add('log=missing')
        return
    }
    $lines = @(Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)
    $interesting = @($lines | Where-Object {
        $_ -match '^(RESULT\[|FAIL |MISSING JSON|HARNESS ERROR|PERF FRAME:)'
    } | Select-Object -Last 24)
    if ($interesting.Count -eq 0) {
        $interesting = @($lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Last 8)
    }
    foreach ($line in $interesting) {
        $Metrics.Add("log_line=$($line.Trim())")
    }
}

function Add-ChildJsonMetrics {
    param(
        [string]$Path,
        [string]$ExpectedKind,
        [System.Collections.Generic.List[string]]$Metrics
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        $Metrics.Add("kind=$ExpectedKind json=missing path=$Path")
        return $false
    }
    try {
        $document = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    } catch {
        $Metrics.Add("kind=$ExpectedKind json=parse-error path=$Path error=$_")
        return $false
    }

    $complete = Get-ChildEvidenceCompleteness -Document $document -ExpectedKind $ExpectedKind
    $Metrics.Add(("kind={0} pass={1} measuredAt={2}" -f
        $document.kind,
        $document.overall.pass,
        $document.measuredAt))
    if ($ExpectedKind -eq 'y901.perf-shaping') {
        $Metrics.Add(("jsonLineCount={0} scenarios={1}" -f
            $document.jsonLineCount,
            @($document.scenarios).Count))
        foreach ($scenario in @($document.scenarios)) {
            $Metrics.Add(("scenario={0} p50_us={1} p95_us={2} drawOps={3} measureOps={4}" -f
                $scenario.scenario,
                (Format-PerfMetricNumber $scenario.median),
                (Format-PerfMetricNumber $scenario.p95),
                $scenario.drawOps,
                $scenario.measureOps))
        }
    } elseif ($ExpectedKind -eq 'y901.perf-atlas') {
        $Metrics.Add(("sourceSchemaVersion={0} passed={1} failed={2}" -f
            $document.sourceSchemaVersion,
            $document.testResult.Passed,
            $document.testResult.Failed))
        $Metrics.Add(("uploads batches={0} reset={1} rects={2} bytes={3} hotPixelMismatches={4} maxDirtyPerFrame={5}" -f
            $document.atlas.uploadBatches,
            $document.atlas.resetBatches,
            $document.atlas.atlasUpdates,
            $document.atlas.uploadBytes,
            $document.atlas.hotPixelMismatches,
            $document.atlas.maxDirtyRectsPerFrame))
    }
    return $complete
}

function Invoke-ChildPerf {
    param(
        [string]$Name,
        [string]$ScriptName,
        [string]$ExpectedKind,
        [string]$EvidenceFolder,
        [switch]$Quick
    )
    Write-Host "=== $Name ==="
    $started = [DateTime]::UtcNow
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    $scriptPath = Join-Path $PSScriptRoot $ScriptName
    $evidenceDir = Join-Path $root "target\$EvidenceFolder"
    $evidenceName = "$EvidenceFolder-$([DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-fff'))"
    $metrics = [System.Collections.Generic.List[string]]::new()
    $metrics.Add("quick=$([bool]$Quick) strict=$(-not $NoEnforce)")
    $metrics.Add("evidenceDir=$evidenceDir")
    $metrics.Add("evidenceName=$evidenceName")

    $jsonComplete = $false
    $code = 2
    $childOutput = ''
    if (-not (Test-Path -LiteralPath $scriptPath)) {
        $metrics.Add("dependency_note=missing child script: $scriptPath")
    } else {
        $childParams = @{
            EvidenceDir  = $evidenceDir
            EvidenceName = $evidenceName
        }
        $commandParts = @($scriptPath, '-EvidenceDir', $evidenceDir, '-EvidenceName', $evidenceName)
        if (-not $NoEnforce) {
            $childParams.Strict = $true
            $commandParts += '-Strict'
        }
        if ($Quick) {
            $childParams.Quick = $true
            $commandParts += '-Quick'
        }
        $metrics.Add("command=$($commandParts -join ' ')")
        try {
            $childOutput = & $scriptPath @childParams 2>&1 | Out-String
            $code = [int]$LASTEXITCODE
        } catch {
            $childOutput = "HARNESS ERROR: $_"
            $code = 2
        }

        $jsonPath = Join-Path $evidenceDir "$evidenceName.json"
        $jsonComplete = Add-ChildJsonMetrics -Path $jsonPath -ExpectedKind $ExpectedKind -Metrics $metrics
        Add-FrameLogMetrics -Path (Join-Path $evidenceDir "$evidenceName.log") -Metrics $metrics
    }

    $outcome = Get-PerfGateFrameOutcome -ChildExitCode $code -JsonComplete $jsonComplete
    $metrics.Insert(0, "classification=$($outcome.Classification) child_exit=$code jsonComplete=$jsonComplete")
    if ($code -eq 2) {
        $metrics.Insert(1, 'dependency_note=exit 2 is environment/harness/build failure; classified as dependency, not performance regression')
    }
    if ($outcome.Status -ne 'pass' -and -not [string]::IsNullOrWhiteSpace($childOutput)) {
        $tail = @($childOutput -split "`r?`n" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Last 12)
        foreach ($line in $tail) {
            $metrics.Add("child_output=$($line.Trim())")
        }
    }

    $stopwatch.Stop()
    $script:results += [pscustomobject]@{
        Name       = $Name
        Kind       = $ExpectedKind
        Code       = $outcome.Code
        Dependency = $outcome.Dependency
        Status     = $outcome.Status
        Skipped    = $false
        StartedUtc = $started.ToString('o')
        DurationMs = [math]::Round($stopwatch.Elapsed.TotalMilliseconds, 1)
        Metrics    = @($metrics)
    }
    foreach ($line in $metrics) { Write-Host "  $line" }
    $label = if ($outcome.Status -eq 'pass') { 'PASS' } elseif ($outcome.Status -eq 'dependency') { 'ERROR' } else { 'FAIL' }
    Write-Host ("{0,-6} {1}" -f $label, $Name)
    Write-Host ""
}

function Invoke-Frame1080p([string]$name) {
    Write-Host "=== $name ==="
    $started = [DateTime]::UtcNow
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    $scriptPath = Join-Path $PSScriptRoot 'perf-frame-1080p.ps1'
    $expectedBackends = @('d3d11', 'soft')
    $evidenceDir = Join-Path $root 'target\perf-gate-frame'
    $evidenceName = "perf-gate-frame-$([DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-fff'))"
    $metrics = [System.Collections.Generic.List[string]]::new()
    $metrics.Add("quick=$([bool]$FrameQuick) strict=$(-not $NoEnforce) backends=$($expectedBackends -join ',')")
    $metrics.Add("evidenceDir=$evidenceDir")
    $metrics.Add("evidenceName=$evidenceName")

    $jsonComplete = $false
    $code = 2
    $childOutput = ''
    if (-not (Test-Path -LiteralPath $scriptPath)) {
        $metrics.Add("dependency_note=missing child script: $scriptPath")
    } else {
        $frameParams = @{
            Only         = 'all'
            EvidenceDir  = $evidenceDir
            EvidenceName = $evidenceName
        }
        $commandParts = @($scriptPath, '-Only', 'all', '-EvidenceDir', $evidenceDir, '-EvidenceName', $evidenceName)
        if (-not $NoEnforce) {
            $frameParams.Strict = $true
            $commandParts += '-Strict'
        }
        if ($FrameQuick) {
            $frameParams.Quick = $true
            $commandParts += '-Quick'
        }
        $metrics.Add("command=$($commandParts -join ' ')")
        try {
            $childOutput = & $scriptPath @frameParams 2>&1 | Out-String
            $code = [int]$LASTEXITCODE
        } catch {
            $childOutput = "HARNESS ERROR: $_"
            $code = 2
        }

        $jsonComplete = $true
        foreach ($backend in $expectedBackends) {
            $jsonPath = "{0}-{1}.json" -f (Join-Path $evidenceDir $evidenceName), $backend
            $backendComplete = Add-FrameJsonMetrics -Path $jsonPath -ExpectedBackend $backend -Metrics $metrics
            if (-not $backendComplete) { $jsonComplete = $false }
        }
        Add-FrameLogMetrics -Path (Join-Path $evidenceDir "$evidenceName.log") -Metrics $metrics
    }

    $outcome = Get-PerfGateFrameOutcome -ChildExitCode $code -JsonComplete $jsonComplete
    $metrics.Insert(0, "classification=$($outcome.Classification) child_exit=$code jsonComplete=$jsonComplete")
    if ($code -eq 2) {
        $metrics.Insert(1, 'dependency_note=exit 2 is environment/harness/no-GPU; classified as dependency, not performance regression')
    }
    if ($outcome.Status -ne 'pass' -and -not [string]::IsNullOrWhiteSpace($childOutput)) {
        $tail = @($childOutput -split "`r?`n" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Last 12)
        foreach ($line in $tail) {
            $metrics.Add("child_output=$($line.Trim())")
        }
    }

    $stopwatch.Stop()
    $script:results += [pscustomobject]@{
        Name       = $name
        Kind       = 'frame-1080p'
        Code       = $outcome.Code
        Dependency = $outcome.Dependency
        Status     = $outcome.Status
        Skipped    = $false
        StartedUtc = $started.ToString('o')
        DurationMs = [math]::Round($stopwatch.Elapsed.TotalMilliseconds, 1)
        Metrics    = @($metrics)
    }
    foreach ($line in $metrics) { Write-Host "  $line" }
    $label = if ($outcome.Status -eq 'pass') { 'PASS' } elseif ($outcome.Status -eq 'dependency') { 'ERROR' } else { 'FAIL' }
    Write-Host ("{0,-6} {1}" -f $label, $name)
    Write-Host ""
}

if ($Only -in @('all', 'stats')) {
    # D3D11 与 `--force-soft` 各跑一次：两条路径的可测阶段不同（能力表不同）。
    Invoke-Stats 'render_stats（D3D11 分阶段统计 JSON）' 'y901-backend-win32' 'render_stats_enabled' 'Y901_RENDER_STATS' '1'
    Invoke-Stats 'render_stats（--force-soft 分阶段统计 JSON）' 'y901-backend-win32' 'render_stats_soft' 'Y901_RENDER_STATS' '1'
}

if ($Only -in @('all', 'grid'))   { Invoke-Bench 'grid_perf（10k 网格布局；release 预算 6ms）' 'y901-ui' 'grid_perf' }
if ($Only -in @('all', 'layout')) { Invoke-Bench 'layout_bench（10k 布局；release 预算 20ms）' 'y901-ui' 'layout_bench' }
if ($Only -in @('all', 'dirty'))  { Invoke-Bench 'dirty_strategy_bench（脏区合并）' 'y901-render' 'dirty_strategy_bench' }
if ($Only -in @('all', 'soft'))   { Invoke-Bench 'soft_fill_rate_1280x800（软光栅填充率）' 'y901-backend-win32' 'soft_backend' 'soft_fill_rate' }
if ($Only -in @('all', 'tree'))   { Invoke-Bench 'tree_ops_bench（10k/50k 命中/焦点/语义）' 'y901-ui' 'tree_ops_bench' }
if ($Only -in @('all', 'shaping')) {
    Invoke-ChildPerf 'shaped/bidi text（800x600 整帧绘制 + 重复 measure）' 'perf-shaping.ps1' 'y901.perf-shaping' 'perf-gate-shaping' -Quick:$ShapingQuick
}
if ($Only -in @('all', 'atlas')) {
    Invoke-ChildPerf 'atlas pressure（热集/冷集/上传批次）' 'perf-atlas.ps1' 'y901.perf-atlas' 'perf-gate-atlas' -Quick:$AtlasQuick
}
if ($Only -in @('frame', 'frame1080p')) {
    Invoke-Frame1080p 'frame-1080p（D3D11/Soft full + partial + static；子脚本 Strict）'
}

Write-Host "=== 汇总 ==="
$failed = @($results | Where-Object { $_.Code -ne 0 })
$skipped = @($results | Where-Object { [bool]$_.Skipped }).Count
$gpuSkipped = @($results | Where-Object { [bool]$_.Skipped -and [string]$_.SkipKind -eq 'GPU' }).Count
$dependencyErrors = @($results | Where-Object { $_.Dependency }).Count
foreach ($r in $results) {
    # 依赖/网络导致的失败标成 ERROR，不冒充"性能退化"
    $label = if ($r.Skipped) { 'SKIP' } elseif ($r.Code -eq 0) { 'PASS' } elseif ($r.Dependency) { 'ERROR' } else { 'FAIL' }
    Write-Host ("{0,-6} {1}" -f $label, $r.Name)
}

$exitCode = Get-PerfGateExitCode -Results $results
$releaseReady = Get-PerfGateReleaseReady `
    -ExitCode $exitCode `
    -CurrentDirty $currentDirty `
    -CurrentHead $currentHead `
    -Enforced $enforced
if ($skipped -gt 0) { $releaseReady = $false }
$summary = [ordered]@{
    schemaVersion    = 1
    kind             = 'y901.perf-gate'
    generatedAtUtc   = [DateTime]::UtcNow.ToString('o')
    head             = $currentHead
    worktreeDirty    = $currentDirty
    worktreeClean    = $worktreeClean
    machine         = $machine
    os              = [System.Environment]::OSVersion.VersionString
    rustc           = $rustcVersion
    enforce         = $enforced
    only            = $Only
    offlineOnly     = [bool]$Offline
    ok              = ($exitCode -eq 0)
    releaseReady    = $releaseReady
    exitCode        = $exitCode
    dependencyErrors = $dependencyErrors
    skipped         = $skipped
    results         = @($results | ForEach-Object {
        [ordered]@{
            name       = $_.Name
            kind       = $_.Kind
            status     = $_.Status
            code       = $_.Code
            dependency = $_.Dependency
            skipped    = [bool]$_.Skipped
            skipKind   = [string]$_.SkipKind
            startedUtc = $_.StartedUtc
            durationMs = $_.DurationMs
            metrics    = @($_.Metrics)
        }
    })
}
$jsonDir = Split-Path -Parent $jsonPathFull
if (-not [string]::IsNullOrWhiteSpace($jsonDir)) {
    New-Item -ItemType Directory -Force -Path $jsonDir | Out-Null
}
[System.IO.File]::WriteAllText($jsonPathFull, (($summary | ConvertTo-Json -Depth 8) + "`n"), (New-Object System.Text.UTF8Encoding($false)))
Write-Host "JSON: $jsonPathFull"

Pop-Location
if ($exitCode -ne 0) {
    if ($exitCode -eq 2 -and $skipped -gt 0 -and $gpuSkipped -eq $skipped -and $dependencyErrors -eq $skipped) {
        Write-Host "PERF GATE NOT RELEASABLE (SKIP GPU: $skipped)"
        exit 2
    }
    if ($dependencyErrors -gt 0) {
        Write-Host "PERF GATE: FAILED —— 其中 $dependencyErrors 项是**依赖/环境/GPU 不可用**，不是性能退化。"
        Write-Host "           网络依赖先跑一次 `cargo fetch`；frame dependency 见 JSON metrics 的 dependency_note。"
    } else {
        Write-Host "PERF GATE: FAILED（$($failed.Count) 项）"
    }
    exit $exitCode
}
if ($releaseReady) {
    Write-Host "PERF GATE: OK (release-ready)"
} else {
    Write-Host "PERF GATE: OK (NOT release-ready: dirty worktree, unknown HEAD, -NoEnforce, or GPU skip)"
}
exit 0
