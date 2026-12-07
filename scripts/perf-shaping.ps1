# shaped/Bidi 文本性能门禁。
#
# 用法：
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-shaping.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-shaping.ps1 -Quick -Strict
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-shaping.ps1 -SelfTest
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-shaping.ps1 -Strict -EvidenceDir target/perf-shaping-agent
#
# 退出码：
#   0 = 通过
#   1 = JSON 契约或严格 p95 预算失败
#   2 = release 构建失败，或基准进程没有产出任何可解析测量
#
# 默认证据写入 target/perf-shaping，不写受版本控制的 docs 目录。
[CmdletBinding()]
param(
    [switch]$Quick,
    [switch]$Strict,
    [switch]$SelfTest,
    [ValidatePattern('^[A-Za-z0-9._-]+$')]
    [string]$EvidenceName = 'perf-shaping-2026-12-07',
    [string]$EvidenceDir = 'target/perf-shaping'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$evidenceRoot = if ([System.IO.Path]::IsPathRooted($EvidenceDir)) {
    $EvidenceDir
} else {
    Join-Path $root $EvidenceDir
}
$logPath = Join-Path $evidenceRoot "$EvidenceName.log"
$jsonPath = Join-Path $evidenceRoot "$EvidenceName.json"

$script:ExpectedScenarios = @(
    'sized_no_clip',
    'sized_clip',
    'shaped_no_clip',
    'shaped_clip',
    'shaped_repeated_measure'
)
$script:ScenarioUnits = @{
    sized_no_clip             = 'us_per_frame'
    sized_clip                = 'us_per_frame'
    shaped_no_clip            = 'us_per_frame'
    shaped_clip               = 'us_per_frame'
    shaped_repeated_measure   = 'us_per_measure'
}
$script:DrawScenarios = @(
    'sized_no_clip',
    'sized_clip',
    'shaped_no_clip',
    'shaped_clip'
)

# 本机 2026-12-07 release 快速实测（7 轮）：shaped 两场景 p95 约 1.27–1.28ms，
# 重复度量约 0.164us。预算抓数量级回归，不做跨机器跑分承诺：
# - 绘制留约 3x 余量，覆盖宿主计划任务/杀软抖动；
# - 重复度量本身只有亚微秒级，留约 12x 余量以避开计时器粒度。
$script:StrictBudgets = @{
    shaped_no_clip          = 4000.0
    shaped_clip             = 4000.0
    shaped_repeated_measure = 2.0
}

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
    # 与 perf-frame-1080p 相同：单行 JSON 不能经过 Out-String 的控制台宽度折行。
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
        return [pscustomobject]@{
            Output   = $output
            ExitCode = [int]$process.ExitCode
        }
    } finally {
        Remove-Item -LiteralPath $stdoutPath, $stderrPath -Force -ErrorAction SilentlyContinue
    }
}

function Get-FiniteNumber {
    param([object]$Value)
    if ($null -eq $Value) { return $null }
    try {
        $number = [double]$Value
    } catch {
        return $null
    }
    if ([double]::IsNaN($number) -or [double]::IsInfinity($number)) {
        return $null
    }
    return $number
}

function Test-PerfRecord {
    param(
        [object]$Record,
        [System.Collections.Generic.List[string]]$Failures,
        [bool]$EnforceBudgets
    )
    if ($null -eq $Record) {
        $Failures.Add('record is null')
        return
    }

    $scenario = [string]$Record.scenario
    if ([string]::IsNullOrWhiteSpace($scenario)) {
        $Failures.Add('scenario missing/empty')
        return
    }
    if (-not $script:ScenarioUnits.ContainsKey($scenario)) {
        $Failures.Add("unknown scenario: $scenario")
        return
    }
    foreach ($field in @(
        'schemaVersion',
        'backend',
        'scenario',
        'unit',
        'samples',
        'min',
        'median',
        'p95',
        'max',
        'drawOps',
        'measureOps',
        'glyphsPerFrame',
        'glyphsPerMeasure',
        'glyphScope',
        'status'
    )) {
        if ($null -eq $Record.PSObject.Properties[$field]) {
            $Failures.Add("$scenario missing field: $field")
        }
    }
    if ($Record.schemaVersion -ne 1) {
        $Failures.Add("$scenario schemaVersion=$($Record.schemaVersion), expected=1")
    }
    if ($Record.backend -ne 'soft') {
        $Failures.Add("$scenario backend=$($Record.backend), expected=soft")
    }
    $expectedUnit = $script:ScenarioUnits[$scenario]
    if ($Record.unit -ne $expectedUnit) {
        $Failures.Add("$scenario unit=$($Record.unit), expected=$expectedUnit")
    }
    if ($Record.status -ne 'pass') {
        $Failures.Add("$scenario status=$($Record.status), expected=pass")
    }
    if ($null -eq $Record.samples -or [int]$Record.samples -le 0) {
        $Failures.Add("$scenario samples must be > 0")
    }

    $min = Get-FiniteNumber $Record.min
    $median = Get-FiniteNumber $Record.median
    $p95 = Get-FiniteNumber $Record.p95
    $max = Get-FiniteNumber $Record.max
    foreach ($pair in @(
        @('min', $min),
        @('median', $median),
        @('p95', $p95),
        @('max', $max)
    )) {
        if ($null -eq $pair[1] -or [double]$pair[1] -le 0.0) {
            $Failures.Add("$scenario $($pair[0]) must be finite and > 0")
        }
    }
    if ($null -ne $min -and $null -ne $median -and $null -ne $p95 -and $null -ne $max) {
        if (-not ($min -le $median -and $median -le $p95 -and $p95 -le $max)) {
            $Failures.Add(
                ("{0} percentiles not monotonic: min={1:N3} median={2:N3} p95={3:N3} max={4:N3}" -f
                    $scenario, $min, $median, $p95, $max)
            )
        }
    }

    $drawOps = [int]$Record.drawOps
    $measureOps = [int]$Record.measureOps
    $glyphsPerFrame = [int]$Record.glyphsPerFrame
    $glyphsPerMeasure = [int]$Record.glyphsPerMeasure
    if ($script:DrawScenarios -contains $scenario) {
        if ($drawOps -le 0) {
            $Failures.Add("$scenario drawOps=$drawOps, expected > 0")
        }
        if ($measureOps -ne 0) {
            $Failures.Add("$scenario measureOps=$measureOps, expected 0")
        }
        if ($glyphsPerFrame -le 0) {
            $Failures.Add("$scenario glyphsPerFrame=$glyphsPerFrame, expected > 0")
        }
    } else {
        if ($drawOps -ne 0) {
            $Failures.Add("$scenario drawOps=$drawOps, expected 0")
        }
        if ($measureOps -le 0) {
            $Failures.Add("$scenario measureOps=$measureOps, expected > 0")
        }
        if ($glyphsPerMeasure -le 0) {
            $Failures.Add("$scenario glyphsPerMeasure=$glyphsPerMeasure, expected > 0")
        }
    }
    if ([string]::IsNullOrWhiteSpace([string]$Record.glyphScope)) {
        $Failures.Add("$scenario glyphScope missing")
    }

    if ($EnforceBudgets -and $script:StrictBudgets.ContainsKey($scenario)) {
        $limit = [double]$script:StrictBudgets[$scenario]
        if ($null -ne $p95 -and $p95 -gt $limit) {
            $Failures.Add(("{0} p95={1:N3}us > budget {2:N3}us" -f $scenario, $p95, $limit))
        }
    }
}

function Test-ShapedOutput {
    param(
        [string]$Output,
        [bool]$EnforceBudgets
    )
    $failures = [System.Collections.Generic.List[string]]::new()
    $records = @{}
    $jsonLineCount = 0

    foreach ($line in ($Output -split "`r?`n")) {
        if ($line -notmatch '^SHAPED_TEXT_PERF_JSON=(.+)$') {
            continue
        }
        $jsonLineCount++
        $jsonText = $Matches[1].Trim()
        try {
            $record = $jsonText | ConvertFrom-Json
        } catch {
            $failures.Add("JSON parse failed: $_")
            continue
        }
        $scenario = [string]$record.scenario
        if ([string]::IsNullOrWhiteSpace($scenario)) {
            $failures.Add('JSON record has no scenario')
            continue
        }
        if ($records.ContainsKey($scenario)) {
            $failures.Add("duplicate JSON line for scenario: $scenario")
            continue
        }
        $records[$scenario] = $record
        Test-PerfRecord -Record $record -Failures $failures -EnforceBudgets:$EnforceBudgets
    }

    if ($jsonLineCount -eq 0) {
        $failures.Add('no SHAPED_TEXT_PERF_JSON lines found')
    }
    foreach ($scenario in $script:ExpectedScenarios) {
        if (-not $records.ContainsKey($scenario)) {
            $failures.Add("missing scenario: $scenario")
        }
    }

    return [pscustomobject]@{
        Failures     = $failures
        Records      = $records
        JsonLineCount = $jsonLineCount
    }
}

function New-SyntheticRecord {
    param(
        [string]$Scenario,
        [hashtable]$Override = @{}
    )
    $isMeasure = $Scenario -eq 'shaped_repeated_measure'
    $baseline = if ($isMeasure) {
        @{ min = 0.10; median = 0.20; p95 = 0.50; max = 0.80 }
    } else {
        @{ min = 10.0; median = 12.0; p95 = 15.0; max = 20.0 }
    }
    $record = [ordered]@{
        schemaVersion   = 1
        backend         = 'soft'
        scenario        = $Scenario
        unit            = $script:ScenarioUnits[$Scenario]
        samples         = 5
        min             = $baseline.min
        median          = $baseline.median
        p95             = $baseline.p95
        max             = $baseline.max
        drawOps         = if ($isMeasure) { 0 } else { 114 }
        measureOps      = if ($isMeasure) { 1 } else { 0 }
        glyphsPerFrame  = if ($isMeasure) { 0 } else { 7410 }
        glyphsPerMeasure = if ($isMeasure) { 65 } else { 0 }
        glyphScope      = 'synthetic'
        status          = 'pass'
    }
    foreach ($key in $Override.Keys) {
        $record[$key] = $Override[$key]
    }
    return $record
}

function New-SyntheticOutput {
    param(
        [string[]]$Omit = @(),
        [hashtable]$Overrides = @{}
    )
    $lines = [System.Collections.Generic.List[string]]::new()
    foreach ($scenario in $script:ExpectedScenarios) {
        if ($Omit -contains $scenario) {
            continue
        }
        $override = if ($Overrides.ContainsKey($scenario)) { $Overrides[$scenario] } else { @{} }
        $record = New-SyntheticRecord -Scenario $scenario -Override $override
        $json = $record | ConvertTo-Json -Compress -Depth 5
        $lines.Add("SHAPED_TEXT_PERF_JSON=$json")
    }
    return ($lines -join "`n")
}

function Assert-SelfTestFailure {
    param(
        [string]$Name,
        [string]$Output,
        [string]$ExpectedPattern
    )
    $result = Test-ShapedOutput -Output $Output -EnforceBudgets:$true
    if ($result.Failures.Count -eq 0) {
        throw "self-test: $Name unexpectedly passed"
    }
    $joined = $result.Failures -join ' | '
    if ($joined -notmatch $ExpectedPattern) {
        throw "self-test: $Name failed but did not mention '$ExpectedPattern': $joined"
    }
    Write-Host "SELF-TEST: failure path PASS: $Name"
}

function Invoke-SelfTest {
    $good = New-SyntheticOutput
    $goodResult = Test-ShapedOutput -Output $good -EnforceBudgets:$true
    if ($goodResult.Failures.Count -ne 0) {
        throw "self-test: good synthetic output failed: $($goodResult.Failures -join '; ')"
    }
    if ($goodResult.JsonLineCount -ne $script:ExpectedScenarios.Count) {
        throw "self-test: expected $($script:ExpectedScenarios.Count) JSON lines, got $($goodResult.JsonLineCount)"
    }

    Assert-SelfTestFailure 'missing scenario' (New-SyntheticOutput -Omit @('shaped_clip')) 'missing scenario'
    Assert-SelfTestFailure 'p95 over budget' (New-SyntheticOutput -Overrides @{
        shaped_no_clip = @{ p95 = [double]999999.0; max = [double]1000000.0 }
    }) 'p95=.*budget'
    Assert-SelfTestFailure 'percentiles not monotonic' (New-SyntheticOutput -Overrides @{
        shaped_clip = @{ p95 = [double]5.0 }
    }) 'monotonic'
    Assert-SelfTestFailure 'drawOps zero' (New-SyntheticOutput -Overrides @{
        sized_no_clip = @{ drawOps = 0 }
    }) 'drawOps'
    Assert-SelfTestFailure 'wrong unit' (New-SyntheticOutput -Overrides @{
        shaped_no_clip = @{ unit = 'us_per_measure' }
    }) 'unit='
    $missingField = $good -replace '"drawOps":114,', ''
    Assert-SelfTestFailure 'missing required field' $missingField 'missing field'
    Assert-SelfTestFailure 'no JSON lines' 'cargo test output without measurements' 'no SHAPED_TEXT_PERF_JSON'

    $duplicate = $good + "`n" + (($good -split "`r?`n")[0])
    Assert-SelfTestFailure 'duplicate JSON line' $duplicate 'duplicate JSON line'

    Write-Host 'SELF-TEST: PASS (good path + missing/duplicate/budget/monotonic/drawOps/unit/missing-field/no-json failures)'
    Write-Host 'SELF-TEST: exit 0; a real contract/budget failure exits 1, harness/build failure exits 2'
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
$envNames = @(
    'CARGO_BUILD_JOBS',
    'RUST_TEST_THREADS',
    'CARGO_TARGET_DIR',
    'CARGO_TERM_COLOR',
    'Y901_SHAPED_ROUNDS',
    'Y901_SHAPED_PER_ROUND',
    'Y901_SIZED_ROUNDS',
    'Y901_SIZED_PER_ROUND',
    'Y901_SHAPED_MEASURE_PER_ROUND'
)
foreach ($name in $envNames) {
    $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name)
}

$failures = [System.Collections.Generic.List[string]]::new()
$parsedJsonLines = 0
$scenarioRows = @()
$startedUtc = [DateTimeOffset]::Now

try {
    New-Item -ItemType Directory -Force -Path $evidenceRoot | Out-Null
    $env:CARGO_BUILD_JOBS = '2'
    $env:RUST_TEST_THREADS = '2'
    $env:CARGO_TERM_COLOR = 'never'
    foreach ($name in @(
        'Y901_SHAPED_ROUNDS',
        'Y901_SHAPED_PER_ROUND',
        'Y901_SIZED_ROUNDS',
        'Y901_SIZED_PER_ROUND',
        'Y901_SHAPED_MEASURE_PER_ROUND'
    )) {
        Remove-Item "Env:$name" -ErrorAction SilentlyContinue
    }
    if ($Quick) {
        $env:Y901_SHAPED_ROUNDS = '5'
        $env:Y901_SHAPED_PER_ROUND = '2'
        $env:Y901_SIZED_ROUNDS = '5'
        $env:Y901_SIZED_PER_ROUND = '4'
        $env:Y901_SHAPED_MEASURE_PER_ROUND = '100'
    }
    if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $env:CARGO_TARGET_DIR = Join-Path $root 'target\agent-perf-shaping'
    }

    $cpu = try {
        (Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1).Name
    } catch {
        'unknown-cpu'
    }
    $rustcVersion = try { ((& rustc --version) -join ' ').Trim() } catch { 'unavailable' }
    $cargoVersion = try { ((& cargo --version) -join ' ').Trim() } catch { 'unavailable' }

    Say '=== Y901 shaped/Bidi text benchmark ==='
    Say ("time      : {0:o}" -f $startedUtc)
    Say ("host      : {0}" -f [Environment]::MachineName)
    Say ("cpu       : {0}" -f $cpu)
    Say ("os        : {0}" -f [Environment]::OSVersion.VersionString)
    Say ("rustc     : {0}" -f $rustcVersion)
    Say ("cargo     : {0}" -f $cargoVersion)
    Say ("target    : {0}" -f $env:CARGO_TARGET_DIR)
    Say ("mode      : quick={0} strict={1}" -f $Quick, $Strict)
    Say 'offline   : yes (--offline)'
    Say 'jobs      : CARGO_BUILD_JOBS=2, RUST_TEST_THREADS=2, test-threads=1'
    if ($Quick) {
        Say 'samples   : rounds=5 shaped=2/frame sized=4/frame measure=100/call'
    } else {
        Say 'samples   : rounds=21 shaped=5/frame sized=20/frame measure=500/call'
    }
    Say ''

    Say '=== build release test binary ==='
    $buildArgs = @(
        'test', '-p', 'y901-render', '--release', '--features', 'shaping',
        '--test', 'soft_text_perf', '--offline', '--no-run'
    )
    $build = Invoke-NativeCapture -FilePath 'cargo' -Arguments $buildArgs
    Add-RawOutput $build.Output
    Say ("build exit={0}" -f $build.ExitCode)
    Say ''
    if ($build.ExitCode -ne 0) {
        $failures.Add("release build failed (exit $($build.ExitCode))")
        $exitCode = 2
    } else {
        Say '=== run benchmark ==='
        $runArgs = @(
            'test', '-p', 'y901-render', '--release', '--features', 'shaping',
            '--test', 'soft_text_perf', '--offline', '--',
            '--ignored', '--nocapture', '--test-threads=1'
        )
        $run = Invoke-NativeCapture -FilePath 'cargo' -Arguments $runArgs
        Add-RawOutput $run.Output
        Say ("run exit={0}" -f $run.ExitCode)
        Say ''

        $check = Test-ShapedOutput -Output $run.Output -EnforceBudgets:$Strict
        $parsedJsonLines = $check.JsonLineCount
        foreach ($failure in $check.Failures) {
            $failures.Add($failure)
        }
        if ($run.ExitCode -ne 0) {
            $failures.Insert(0, "benchmark process exit=$($run.ExitCode)")
        }
        foreach ($scenario in $script:ExpectedScenarios) {
            if ($check.Records.ContainsKey($scenario)) {
                $scenarioRows += $check.Records[$scenario]
            }
        }

        if ($failures.Count -eq 0) {
            $label = if ($Strict) { 'PASS（结构 + 严格 p95 预算）' } else { 'PASS（结构/收据）' }
            Say "RESULT: $label"
        } else {
            Say 'RESULT: FAIL'
            foreach ($failure in $failures) {
                Say ("  FAIL: {0}" -f $failure)
            }
            if ($parsedJsonLines -eq 0) {
                $exitCode = 2
            } else {
                $exitCode = 1
            }
        }
    }
} catch {
    Say ("HARNESS ERROR: {0}" -f $_)
    $failures.Add("harness error: $_")
    $exitCode = 2
} finally {
    $finishedUtc = [DateTimeOffset]::Now
    $budgetRows = [ordered]@{}
    foreach ($scenario in @('shaped_no_clip', 'shaped_clip', 'shaped_repeated_measure')) {
        $budgetRows[$scenario] = [ordered]@{
            metric = 'p95'
            unit   = 'us'
            limit  = [double]$script:StrictBudgets[$scenario]
        }
    }
    $evidence = [ordered]@{
        schemaVersion = 1
        kind          = 'y901.perf-shaping'
        measuredAt    = $startedUtc.ToString('o')
        finishedAt    = $finishedUtc.ToString('o')
        quick         = [bool]$Quick
        strict        = [bool]$Strict
        offline       = $true
        host          = [ordered]@{
            name  = [Environment]::MachineName
            cpu   = $cpu
            os    = [Environment]::OSVersion.VersionString
            rustc = $rustcVersion
            cargo = $cargoVersion
        }
        jsonLineCount = $parsedJsonLines
        scenarios     = @($scenarioRows)
        budgets       = $budgetRows
        overall       = [ordered]@{
            pass         = ($exitCode -eq 0)
            failureCount = $failures.Count
            failures     = @($failures)
        }
    }
    try {
        $evidence | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath $jsonPath -Encoding utf8
    } catch {
        Write-Host "EVIDENCE ERROR: $_"
    }
    foreach ($name in $savedEnv.Keys) {
        [Environment]::SetEnvironmentVariable($name, $savedEnv[$name])
    }
    try {
        Set-Content -LiteralPath $logPath -Value ($script:LogLines -join [Environment]::NewLine) -Encoding utf8
        Write-Host ("log       : {0}" -f $logPath)
        Write-Host ("json      : {0}" -f $jsonPath)
    } catch {
        Write-Host "LOG ERROR: $_"
    }
    Pop-Location
}

exit $exitCode
