param(
    # Do not overwrite the frozen 0.11 evidence by default. Pass -LogName
    # when archiving a release-specific run.
    [string]$LogName = 'test-workspace-include-ignored-current.log',
    [int]$MinPassed = -1
)

$ErrorActionPreference = 'Continue'

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$env:CARGO_BUILD_JOBS = '2'
$env:RUST_TEST_THREADS = '2'

function Test-SkipMarkerWritable {
    param([string]$Path)
    try {
        $dir = Split-Path -Parent $Path
        if ($dir -and -not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Force -Path $dir -ErrorAction Stop | Out-Null
        }
        $probe = "$Path.probe"
        [System.IO.File]::WriteAllText($probe, "probe`n", [System.Text.UTF8Encoding]::new($false))
        Remove-Item -LiteralPath $probe -ErrorAction Stop
        if (Test-Path -LiteralPath $Path) {
            Remove-Item -LiteralPath $Path -ErrorAction Stop
        }
        return $true
    } catch {
        Write-Host "[include-ignored] FAIL: skip marker is not writable: $Path ($($_.Exception.Message))"
        return $false
    }
}

function Get-IncludeIgnoredTestStats {
    param([string]$Output)
    $passed = 0
    $failed = 0
    $targets = 0
    $zeroTargets = 0
    foreach ($m in [regex]::Matches(
        $Output,
        '(?m)^\s*test result: (?:ok|FAILED)\.\s+(\d+) passed;\s+(\d+) failed(?:;\s+(\d+) ignored)?'
    )) {
        $targets++
        $p = [int]$m.Groups[1].Value
        $f = [int]$m.Groups[2].Value
        $passed += $p
        $failed += $f
        if ($p -eq 0) { $zeroTargets++ }
    }
    return [pscustomobject]@{
        Targets     = $targets
        Passed      = $passed
        Failed      = $failed
        ZeroTargets = $zeroTargets
    }
}

function Get-IncludeIgnoredMinimum {
    param([string]$Root, [int]$Override)
    if ($Override -ge 0) { return $Override }
    $numbers = Join-Path $Root 'docs\evidence\numbers.txt'
    if (Test-Path -LiteralPath $numbers) {
        foreach ($line in [System.IO.File]::ReadAllLines($numbers, [System.Text.UTF8Encoding]::new($false))) {
            if ($line -match '^\s*include_ignored\s*=\s*(\d+)\s*$') {
                return [int]$matches[1]
            }
        }
    }
    return -1
}

$skipLog = Join-Path ([System.IO.Path]::GetTempPath()) 'y901-test-skips.txt'
$log = Join-Path $root (Join-Path 'docs\evidence' $LogName)

New-Item -ItemType Directory -Force -Path (Split-Path -Parent $log) | Out-Null
if (-not (Test-SkipMarkerWritable $skipLog)) {
    exit 1
}

& cargo test --workspace --offline --no-fail-fast -- --include-ignored *>&1 |
    Tee-Object -FilePath $log
$code = $LASTEXITCODE
if (-not (Test-Path -LiteralPath $log)) {
    Write-Host "[include-ignored] FAIL: cargo/Tee-Object did not produce evidence log: $log"
    exit 1
}

$stats = Get-IncludeIgnoredTestStats ([System.IO.File]::ReadAllText($log))
$skips = 0
if (Test-Path $skipLog) {
    $skipLines = @(Get-Content $skipLog | Where-Object { $_.Trim() -ne '' })
    $malformed = @($skipLines | Where-Object { $_.Trim() -notmatch '^SKIP\[(GPU|ENV)\]:' })
    if ($malformed.Count -gt 0) {
        Write-Host ("[include-ignored] FAIL: unclassified SKIP marker(s): " + ($malformed -join ' | '))
        exit 1
    }
    $skips = $skipLines.Count
}
$minimum = Get-IncludeIgnoredMinimum -Root $root -Override $MinPassed

$summary = ("INCLUDE_IGNORED=$code SKIPS=$skips PASSED=$($stats.Passed) FAILED=$($stats.Failed) TARGETS=$($stats.Targets) ZERO_TARGETS=$($stats.ZeroTargets) MIN=$minimum")
Write-Host $summary
Add-Content -Path $log -Value $summary

if ($code -ne 0 -or
    $stats.Failed -gt 0 -or
    $stats.Targets -le 0 -or
    $stats.Passed -le 0 -or
    ($minimum -gt 0 -and $stats.Passed -lt $minimum) -or
    $skips -gt 0) {
    Write-Host '[include-ignored] FAIL: 结果不是可发布的完整 ignored 轮（检查 exit/failed/targets/passed/min/skips）'
    exit 1
}
exit 0
