<#
.SYNOPSIS
  Opt-in native popup A11y smoke for Win32.

.DESCRIPTION
  Runs selected ignored real-window tests from native_popup_win32 with the
  backend-win32 "a11y" feature enabled. Tests run one at a time with
  --test-threads=1, have a bounded overall timeout, and append their output to
  docs/evidence/a11y-smoke-YYYY-MM-DD.log.

  Exit codes:
    0 = PASS, or SKIP[ENV] because no interactive desktop/UIA is available
    1 = build failure, test failure, timeout, or evidence write failure

  This script is intentionally not part of the default gate. Use:
    pwsh -NoProfile -File scripts/a11y-smoke.ps1
    pwsh -NoProfile -File scripts/gate.ps1 -A11ySmoke

.PARAMETER TimeoutSec
  Overall wall-clock budget for build plus all selected tests.

.PARAMETER PerTestTimeoutSec
  Per-test wall-clock budget. The remaining overall budget is also enforced.

.PARAMETER EvidenceOut
  Evidence log path. Defaults to docs/evidence/a11y-smoke-YYYY-MM-DD.log.

.PARAMETER Online
  Omit --offline from cargo invocations.

.PARAMETER SelfTestSkip
  Exercise only the SKIP path and exit 0. This performs no cargo/test run and
  is not evidence that A11y works.
#>
[CmdletBinding()]
param(
    [ValidateRange(30, 1800)]
    [int]$TimeoutSec = 300,
    [ValidateRange(10, 300)]
    [int]$PerTestTimeoutSec = 90,
    [string]$EvidenceOut = '',
    [switch]$Online,
    [switch]$SelfTestSkip
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$stamp = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
$day = Get-Date -Format 'yyyy-MM-dd'

if (-not $EvidenceOut) {
    $kind = if ($SelfTestSkip) { 'selftest-' } else { '' }
    $EvidenceOut = Join-Path $root ("docs\evidence\a11y-smoke-$kind$day.log")
}

$script:log = [System.Collections.Generic.List[string]]::new()
$script:deadline = (Get-Date).AddSeconds($TimeoutSec)
$script:processCounter = 0
$script:cargoExe = $null
$script:scratch = Join-Path $root 'target\a11y-smoke'

$tests = @(
    'native_popup_window_geometry_input_focus_and_cleanup',
    'native_popup_a11y_independent_root_and_action_roundtrip',
    'native_popup_a11y_mount_failure_keeps_native_surface',
    'native_popup_a11y_bounds_are_surface_local',
    'native_popup_three_layers_z_order_focus_ime_and_incremental_close',
    'native_popup_keyboard_focus_and_ime_route_to_owner',
    'native_popup_ime_anchor_uses_popup_hwnd_and_defers_until_surface_ready',
    'native_popup_external_destroy_rebuilds_at_most_once_then_falls_back',
    'native_popup_external_destroy_rebuilds_only_the_lost_layer_once'
)

$evidenceHead = 'unknown'
$evidenceDirty = -1
if (Get-Command git -ErrorAction SilentlyContinue) {
    $headRaw = @(& git -C $root rev-parse HEAD 2>$null)
    if ($LASTEXITCODE -eq 0) {
        $evidenceHead = ($headRaw -join '').Trim()
        if (-not $evidenceHead) { $evidenceHead = 'unknown' }
    }
    $statusRaw = @(& git -C $root status --porcelain 2>$null)
    if ($LASTEXITCODE -eq 0) {
        $evidenceDirty = @($statusRaw | Where-Object { $_ -ne '' }).Count
    }
}

function Add-Log {
    param([string]$Text)
    $script:log.Add($Text)
}

function Show-Step {
    param([string]$Text)
    Write-Host "[a11y-smoke] $Text"
}

function Write-Evidence {
    $dir = Split-Path -Parent $EvidenceOut
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    [System.IO.File]::WriteAllLines(
        $EvidenceOut,
        $script:log,
        [System.Text.UTF8Encoding]::new($false)
    )
}

function Complete {
    param(
        [string]$Result,
        [int]$ExitCode
    )
    Add-Log "A11Y SMOKE: $Result"
    try {
        Write-Evidence
    } catch {
        Write-Host "[a11y-smoke] FAIL: evidence write failed: $($_.Exception.Message)"
        exit 1
    }
    Write-Host "[a11y-smoke] evidence: $EvidenceOut"
    Write-Host "[a11y-smoke] A11Y SMOKE: $Result"
    exit $ExitCode
}

function Stop-Skip {
    param([string]$Reason)
    Add-Log "SKIP[ENV]: $Reason"
    Show-Step "SKIP[ENV]: $Reason"
    Complete 'SKIP' 0
}

function Invoke-CargoStep {
    param(
        [string]$Name,
        [string[]]$Arguments,
        [int]$LimitSec
    )

    $remaining = [int][Math]::Floor(($script:deadline - (Get-Date)).TotalSeconds)
    if ($remaining -le 0) {
        return [pscustomobject]@{
            Name = $Name
            ExitCode = 124
            TimedOut = $true
            Seconds = 0
            Output = "overall timeout exhausted before $Name"
        }
    }

    $limit = [Math]::Min($LimitSec, $remaining)
    $script:processCounter++
    $safeName = $Name -replace '[^A-Za-z0-9_.-]', '_'
    $stdout = Join-Path $script:scratch ("{0}.{1}.out.log" -f $PID, $safeName)
    $stderr = Join-Path $script:scratch ("{0}.{1}.err.log" -f $PID, $safeName)

    $argText = ($Arguments | ForEach-Object {
        if ($_ -match '\s') { '"' + $_ + '"' } else { $_ }
    }) -join ' '
    Show-Step "running: $script:cargoExe $argText"
    Add-Log "RUN $Name"
    Add-Log "$script:cargoExe $argText"

    $started = Get-Date
    $proc = Start-Process -FilePath $script:cargoExe `
        -ArgumentList $Arguments `
        -NoNewWindow `
        -PassThru `
        -RedirectStandardOutput $stdout `
        -RedirectStandardError $stderr

    $timedOut = -not $proc.WaitForExit($limit * 1000)
    if ($timedOut) {
        Add-Log "TIMEOUT: $Name exceeded ${limit}s; stopping process tree $($proc.Id)"
        try {
            & taskkill.exe /PID $proc.Id /T /F 2>&1 | Out-Null
        } catch {
            Add-Log "WARN: taskkill failed: $($_.Exception.Message)"
        }
        [void]$proc.WaitForExit(5000)
    } else {
        $proc.WaitForExit()
    }

    $elapsed = [int]((Get-Date) - $started).TotalSeconds
    $out = ''
    if (Test-Path -LiteralPath $stdout) {
        $out += [System.IO.File]::ReadAllText($stdout)
    }
    if (Test-Path -LiteralPath $stderr) {
        if ($out -and -not $out.EndsWith("`n")) { $out += "`n" }
        $out += [System.IO.File]::ReadAllText($stderr)
    }
    $out = $out.TrimEnd()
    if ($out) {
        Add-Log "--- $Name output ---"
        Add-Log $out
        Add-Log "--- end $Name output ---"
    }

    $exitCode = if ($timedOut) { 124 } else { [int]$proc.ExitCode }
    Add-Log "RESULT $Name exit=$exitCode elapsed=${elapsed}s timeout=$timedOut"

    foreach ($path in @($stdout, $stderr)) {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }

    return [pscustomobject]@{
        Name = $Name
        ExitCode = $exitCode
        TimedOut = $timedOut
        Seconds = $elapsed
        Output = $out
    }
}

Add-Log '# Native popup A11y smoke'
Add-Log "date=$stamp"
Add-Log "HEAD=$evidenceHead"
Add-Log "WORKTREE_DIRTY=$evidenceDirty"
Add-Log "root=$root"
Add-Log "os=$([System.Environment]::OSVersion.VersionString)"
Add-Log "powershell=$($PSVersionTable.PSVersion) edition=$($PSVersionTable.PSEdition)"
Add-Log "user_interactive=$([Environment]::UserInteractive)"
Add-Log "timeout_sec=$TimeoutSec"
Add-Log "per_test_timeout_sec=$PerTestTimeoutSec"
Add-Log "online=$([bool]$Online)"
Add-Log 'command=cargo test -p y901-backend-win32 --features a11y --test native_popup_win32 -- --ignored --nocapture --test-threads=1 --exact <selected test>'
Add-Log "tests=$($tests -join ',')"

if ($SelfTestSkip) {
    Stop-Skip 'self-test requested; no cargo or real-window test was run'
}

if ($env:OS -ne 'Windows_NT') {
    Stop-Skip 'Win32/UIA smoke can only run on Windows'
}
if (-not [Environment]::UserInteractive) {
    Stop-Skip 'the current Windows session is not interactive'
}

$uiaDll = Join-Path $env:SystemRoot 'System32\UIAutomationCore.dll'
if (-not (Test-Path -LiteralPath $uiaDll)) {
    Stop-Skip "UIAutomationCore.dll is missing: $uiaDll"
}

try {
    if (-not ('Y901A11ySmokeNative' -as [type])) {
        Add-Type @'
using System;
using System.Runtime.InteropServices;

public static class Y901A11ySmokeNative {
    [DllImport("user32.dll", SetLastError = true)]
    public static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool CloseDesktop(IntPtr desktop);

    [DllImport("ole32.dll")]
    public static extern int CoInitializeEx(IntPtr reserved, uint coInit);

    [DllImport("ole32.dll")]
    public static extern void CoUninitialize();
}
'@
    }

    $desktop = [Y901A11ySmokeNative]::OpenInputDesktop(0, $false, 0x0101)
    if ($desktop -eq [IntPtr]::Zero) {
        $win32 = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        Stop-Skip "OpenInputDesktop failed (win32=$win32); no interactive input desktop"
    }
    [void][Y901A11ySmokeNative]::CloseDesktop($desktop)

    $hr = [Y901A11ySmokeNative]::CoInitializeEx([IntPtr]::Zero, 0x2)
    $comInitialized = ($hr -eq 0 -or $hr -eq 1)
    if (-not $comInitialized -and $hr -ne -2147417850) {
        Stop-Skip "CoInitializeEx failed (hr=$hr); COM/UIA is unavailable"
    }

    # Exit code 1 from CoInitializeEx (S_FALSE) means COM was already initialized
    # on this thread; RPC_E_CHANGED_MODE means it is initialized with another
    # apartment model. Both are still usable for a read-only UIA preflight.
    # The real acceptance signal is that the UIA client can see the desktop root.
    try {
        Add-Type -AssemblyName UIAutomationClient -ErrorAction Stop
        Add-Type -AssemblyName UIAutomationTypes -ErrorAction Stop
        $uiaRoot = [System.Windows.Automation.AutomationElement]::RootElement
        if ($null -eq $uiaRoot) {
            Stop-Skip 'UIA root element is unavailable; no UIA provider/desktop is registered'
        }
        Add-Log ("uia_root=ok class={0}" -f $uiaRoot.Current.ClassName)
    } catch {
        Stop-Skip "UIA client preflight failed: $($_.Exception.Message)"
    } finally {
        if ($comInitialized) {
            [Y901A11ySmokeNative]::CoUninitialize()
        }
    }
} catch {
    Stop-Skip "native/UIA preflight failed: $($_.Exception.Message)"
}

$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargo) {
    Add-Log 'FAIL: cargo is not on PATH'
    Complete 'FAIL' 1
}
$script:cargoExe = $cargo.Source

if (-not (Test-Path -LiteralPath $script:scratch)) {
    New-Item -ItemType Directory -Force -Path $script:scratch | Out-Null
}

$offlineArgs = @()
if (-not $Online) {
    $offlineArgs = @('--offline')
}

$buildArgs = @(
    'test',
    '-p', 'y901-backend-win32',
    '--features', 'a11y',
    '--test', 'native_popup_win32'
) + $offlineArgs + @('--no-run')

Show-Step 'building native_popup_win32 with a11y'
$build = Invoke-CargoStep -Name 'build' -Arguments $buildArgs -LimitSec $TimeoutSec
if ($build.ExitCode -ne 0) {
    Show-Step ('FAIL: build exit={0} timeout={1}' -f $build.ExitCode, $build.TimedOut)
    if ($build.Output) {
        ($build.Output -split "`r?`n" | Select-Object -Last 80) | ForEach-Object { Write-Host $_ }
    }
    Add-Log 'SUMMARY build=FAIL'
    Complete 'FAIL' 1
}
Add-Log 'SUMMARY build=PASS'

$passed = 0
$failed = 0
foreach ($testName in $tests) {
    $testArgs = @(
        'test',
        '-p', 'y901-backend-win32',
        '--features', 'a11y',
        '--test', 'native_popup_win32'
    ) + $offlineArgs + @(
        '--',
        '--ignored',
        '--nocapture',
        '--test-threads=1',
        '--exact',
        $testName
    )

    $result = Invoke-CargoStep -Name $testName -Arguments $testArgs -LimitSec $PerTestTimeoutSec
    $observed = (
        $result.Output -match ('(?m)^test ' + [regex]::Escape($testName) + ' \.\.\. ok\s*$') -and
        $result.Output -match '(?m)^test result: ok\. 1 passed; 0 failed'
    )

    if ($result.ExitCode -ne 0 -or -not $observed) {
        $failed++
        Show-Step ("FAIL: {0} exit={1} timeout={2}" -f $testName, $result.ExitCode, $result.TimedOut)
        if ($result.Output) {
            ($result.Output -split "`r?`n" | Select-Object -Last 80) | ForEach-Object { Write-Host $_ }
        }
        Add-Log "SUMMARY $testName=FAIL observed=$observed"
    } else {
        $passed++
        Show-Step ("PASS: {0} ({1}s)" -f $testName, $result.Seconds)
        Add-Log "SUMMARY $testName=PASS"
    }
}

Add-Log "SUMMARY passed=$passed failed=$failed selected=$($tests.Count)"
if ($failed -ne 0 -or $passed -ne $tests.Count) {
    Complete 'FAIL' 1
}
Complete 'PASS' 0
