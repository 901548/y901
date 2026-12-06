# Native desktop debug probe smoke test.
#
# Builds the `native_debug` example with `desktop-debug`, then runs the snapshot,
# full-tree and query modes.  Each run must print one parseable JSON document
# after a presented frame and must not leak the sentinel embedded in action
# args / sensitive semantics.
#
# Usage:
#   pwsh -NoProfile -File scripts/native-debug-smoke.ps1 -Soft
#   pwsh -NoProfile -File scripts/native-debug-smoke.ps1 -NoBuild -TimeoutSec 30

[CmdletBinding()]
param(
    [switch]$Soft,
    [switch]$NoBuild,
    [int]$TimeoutSec = 30,
    [string]$TargetDir = 'target-agent-native-debug'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$sentinel = 'Y901_NATIVE_DEBUG_SENTINEL_7f39'
$failures = [System.Collections.Generic.List[string]]::new()

function Add-Failure {
    param([string]$Message)
    $failures.Add($Message)
    Write-Host "[native-debug] FAIL: $Message"
}

function Get-JsonDocument {
    param([string]$Text, [string]$Label)
    $lines = @($Text -split "`r?`n" | Where-Object { $_.TrimStart().StartsWith('{') })
    if ($lines.Count -eq 0) {
        throw "$Label produced no JSON line"
    }
    try {
        return ($lines[-1] | ConvertFrom-Json)
    } catch {
        throw "$Label JSON parse failed: $_"
    }
}

function Invoke-NativeDebugRun {
    param([string]$Label, [string[]]$ExtraArgs)

    $stdoutFile = New-TemporaryFile
    $stderrFile = New-TemporaryFile
    $runArgs = @('--timeout-ms', ([string]($TimeoutSec * 1000))) + $ExtraArgs
    Write-Host "[native-debug] run $Label ..."
    try {
        $process = Start-Process `
            -FilePath $script:exePath `
            -ArgumentList $runArgs `
            -WorkingDirectory $root `
            -RedirectStandardOutput $stdoutFile.FullName `
            -RedirectStandardError $stderrFile.FullName `
            -NoNewWindow `
            -PassThru
        if (-not $process.WaitForExit($TimeoutSec * 1000)) {
            try { $process.Kill() } catch {}
            throw "$Label timed out after $TimeoutSec seconds"
        }
        $stdout = [System.IO.File]::ReadAllText(
            $stdoutFile.FullName,
            [System.Text.Encoding]::UTF8
        )
        $stderr = [System.IO.File]::ReadAllText(
            $stderrFile.FullName,
            [System.Text.Encoding]::UTF8
        )
        if ($process.ExitCode -ne 0) {
            throw "$Label exited $($process.ExitCode): $stderr"
        }
        if ($stderr.Trim().Length -gt 0) {
            Write-Host "[native-debug] $Label stderr: $($stderr.Trim())"
        }
        return [pscustomobject]@{
            Label = $Label
            Stdout = $stdout
            Stderr = $stderr
            Json = Get-JsonDocument -Text $stdout -Label $Label
        }
    } finally {
        Remove-Item -LiteralPath $stdoutFile.FullName, $stderrFile.FullName `
            -Force -ErrorAction SilentlyContinue
    }
}

function Test-NativeDebugJson {
    param(
        [object]$Run,
        [bool]$ExpectStats,
        [string]$Mode,
        [string]$Label
    )

    $json = $Run.Json
    if ($null -eq $json) {
        Add-Failure "$Label did not produce a JSON object"
        return
    }
    if ([int]$json.schemaVersion -ne 1) {
        Add-Failure "$Label schemaVersion=$($json.schemaVersion), expected 1"
    }
    if ($json.mode -ne $Mode) {
        Add-Failure "$Label mode=$($json.mode), expected $Mode"
    }
    if ($null -eq $json.generation -or [int]$json.generation -lt 1) {
        Add-Failure "$Label generation missing or < 1"
    }
    if ($json.backend -notin @('d3d11', 'soft')) {
        Add-Failure "$Label backend=$($json.backend), expected d3d11|soft"
    }
    if ($null -eq $json.viewport -or
        [int]$json.viewport.width -le 0 -or
        [int]$json.viewport.height -le 0) {
        Add-Failure "$Label viewport must have positive width/height"
    }
    if ($null -eq $json.frame) {
        Add-Failure "$Label frame object missing"
    } else {
        if ([int]$json.frame.id -lt 1) {
            Add-Failure "$Label frame.id must be >= 1"
        }
        if ($json.frame.presented -ne $true) {
            Add-Failure "$Label frame.presented must be true"
        }
    }
    if ($null -eq $json.debug) {
        Add-Failure "$Label debug object missing"
    } else {
        if ($json.debug.actionTraceEnabled -ne $true) {
            Add-Failure "$Label debug.actionTraceEnabled must be true"
        }
        if ($ExpectStats) {
            if ($json.debug.statsEnabled -ne $true) {
                Add-Failure "$Label debug.statsEnabled must be true"
            }
            if ($json.debug.statsAvailable -ne $true) {
                Add-Failure "$Label debug.statsAvailable must be true"
            }
            if ($null -eq $json.debug.profile) {
                Add-Failure "$Label debug.profile must be present when stats are enabled"
            } else {
                if ([int]$json.debug.profile.schema_version -ne 1) {
                    Add-Failure "$Label debug.profile.schema_version must be 1"
                }
                if ([int]$json.debug.profile.samples -lt 1) {
                    Add-Failure "$Label debug.profile.samples must be >= 1"
                }
                if ($null -eq $json.debug.profile.max_frame) {
                    Add-Failure "$Label debug.profile.max_frame must not be null"
                } elseif ($json.debug.profile.max_frame.present_stage -ne 'present_blocking') {
                    Add-Failure "$Label debug.profile.max_frame.present_stage must be present_blocking"
                }
            }
        } else {
            if ($json.debug.statsEnabled -ne $false) {
                Add-Failure "$Label debug.statsEnabled must be false"
            }
            if ($json.debug.statsAvailable -ne $false) {
                Add-Failure "$Label debug.statsAvailable must be false"
            }
            if ($null -ne $json.debug.profile) {
                Add-Failure "$Label debug.profile must be null when stats are disabled"
            }
        }
    }

    if ([int]$json.atlasPressureSchemaVersion -ne 2) {
        Add-Failure "$Label atlasPressureSchemaVersion must be 2"
    }
    if ($null -eq $json.atlasPressureLimits) {
        Add-Failure "$Label atlasPressureLimits object missing"
    } else {
        foreach ($field in @(
                'max_hot_phase_rerasterization_rects',
                'max_after_cold_hot_recovery_rects_per_frame',
                'max_evictions_per_frame',
                'max_dirty_rects_per_frame',
                'full_atlas_dirty_frame_margin')) {
            if ($null -eq $json.atlasPressureLimits.$field) {
                Add-Failure "$Label atlasPressureLimits.$field missing"
            }
        }
    }

    $hasRenderStats = $json.PSObject.Properties.Name -contains 'renderStats'
    if (-not $hasRenderStats) {
        Add-Failure "$Label renderStats field missing"
    } elseif ($ExpectStats) {
        if ($null -eq $json.renderStats) {
            Add-Failure "$Label renderStats must be an object when enabled"
        }
    } elseif ($null -ne $json.renderStats) {
        Add-Failure "$Label renderStats must be null when disabled"
    }

    if ($Mode -eq 'tree') {
        if ($null -eq $json.tree -or
            [string]::IsNullOrWhiteSpace([string]$json.tree.id)) {
            Add-Failure "$Label full tree root id missing"
        }
        $popups = @($json.tree.popups)
        if ($popups.Count -lt 1) {
            Add-Failure "$Label full tree must include the open popup"
        } elseif (-not (@($popups | ForEach-Object id) -contains 'debug-popup')) {
            Add-Failure "$Label full tree popup debug-popup missing"
        }
        if ($null -eq $json.diagnostics -or
            $null -eq $json.diagnostics.actionTrace) {
            Add-Failure "$Label diagnostics.actionTrace missing in tree mode"
        }
        if (-not $Run.Stdout.Contains('<redacted>')) {
            Add-Failure "$Label full tree must retain sensitive redaction"
        }
    } elseif ($null -eq $json.tree) {
        Add-Failure "$Label tree object missing"
    } else {
        $trace = $json.tree.actionTrace
        if ($null -eq $trace -or $trace.enabled -ne $true) {
            Add-Failure "$Label tree.actionTrace must be enabled"
        } elseif ([int]$trace.entryCount -lt 1) {
            Add-Failure "$Label trace must contain the sentinel probe event"
        }
    }

    if ($Mode -eq 'query') {
        if ($null -eq $json.query) {
            Add-Failure "$Label query object missing"
        } else {
            $nodes = @($json.query.nodes)
            if ([int]$json.query.count -ne $nodes.Count) {
                Add-Failure "$Label query.count=$($json.query.count), nodes=$($nodes.Count)"
            }
            if ([int]$json.query.limit -lt $nodes.Count) {
                Add-Failure "$Label query returned more nodes than limit"
            }
            $required = @('id', 'role', 'rect', 'focused', 'sensitive', 'origin')
            foreach ($node in $nodes) {
                $names = @($node.PSObject.Properties.Name)
                foreach ($name in $required) {
                    if ($names -notcontains $name) {
                        Add-Failure "$Label query node missing $name"
                    }
                }
                foreach ($name in $names) {
                    if ($required -notcontains $name) {
                        Add-Failure "$Label query node leaks disallowed field $name"
                    }
                }
            }
        }
    }

    $combined = $Run.Stdout + $Run.Stderr
    if ($combined.Contains($sentinel)) {
        Add-Failure "$Label leaked sensitive sentinel"
    }

    if ($Soft -and $json.backend -ne 'soft') {
        Add-Failure "$Label requested soft but backend=$($json.backend)"
    }
    if ($json.backend -eq 'soft') {
        Write-Host "[native-debug] $Label backend=soft (explicit/fallback; renderStats source is SoftBackend)"
    } else {
        Write-Host "[native-debug] $Label backend=$($json.backend)"
    }
}

if (-not [Environment]::UserInteractive) {
    Write-Host 'NATIVE DEBUG SMOKE: ENV UNAVAILABLE (UserInteractive=false; real window cannot be validated)'
    exit 2
}

$targetRoot = if ([System.IO.Path]::IsPathRooted($TargetDir)) {
    $TargetDir
} else {
    Join-Path $root $TargetDir
}
$script:exePath = Join-Path $targetRoot 'debug\examples\native_debug.exe'
$env:CARGO_TARGET_DIR = $targetRoot
$env:CARGO_BUILD_JOBS = '1'
$env:RUST_TEST_THREADS = '1'
$env:CARGO_TERM_COLOR = 'never'
Remove-Item Env:Y901_RENDER_STATS -ErrorAction SilentlyContinue
if ($Soft) {
    $env:Y901_FORCE_SOFT = '1'
} else {
    Remove-Item Env:Y901_FORCE_SOFT -ErrorAction SilentlyContinue
}

Push-Location $root
try {
    if (-not $NoBuild) {
        Write-Host "[native-debug] building example into $targetRoot ..."
        $buildArgs = @(
            'build', '-p', 'y901-shell', '--example', 'native_debug',
            '--features', 'desktop-debug', '--offline'
        )
        $buildOutput = & cargo @buildArgs 2>&1
        $buildCode = $LASTEXITCODE
        $buildOutput | ForEach-Object { Write-Host $_ }
        if ($buildCode -ne 0) {
            Add-Failure "build failed with exit code $buildCode"
        }
    }
    if ($failures.Count -eq 0 -and -not (Test-Path -LiteralPath $script:exePath)) {
        Add-Failure "example executable missing: $script:exePath"
    }

    if ($failures.Count -eq 0) {
        $statsArgs = @('--stats')
        $plainArgs = @('--no-stats')
        if ($Soft) {
            $statsArgs += '--soft'
            $plainArgs += '--soft'
        }
        $statsRun = Invoke-NativeDebugRun -Label 'stats-on' -ExtraArgs $statsArgs
        Test-NativeDebugJson -Run $statsRun -ExpectStats $true `
            -Mode 'snapshot' -Label 'stats-on'

        $plainRun = Invoke-NativeDebugRun -Label 'stats-off' -ExtraArgs $plainArgs
        Test-NativeDebugJson -Run $plainRun -ExpectStats $false `
            -Mode 'snapshot' -Label 'stats-off'

        $treeRun = Invoke-NativeDebugRun -Label 'tree' `
            -ExtraArgs @('--tree', '--no-stats')
        Test-NativeDebugJson -Run $treeRun -ExpectStats $false `
            -Mode 'tree' -Label 'tree'

        $redactedQuery = Invoke-NativeDebugRun -Label 'query-redacted' `
            -ExtraArgs @('--query', 'value~=redacted', '--limit', '8', '--no-stats')
        Test-NativeDebugJson -Run $redactedQuery -ExpectStats $false `
            -Mode 'query' -Label 'query-redacted'
        $redactedIds = @($redactedQuery.Json.query.nodes | ForEach-Object id)
        if ($redactedIds -notcontains 'sensitive-sentinel') {
            Add-Failure 'query-redacted must match the sensitive node via its redacted value'
        }

        $popupQuery = Invoke-NativeDebugRun -Label 'query-popup' `
            -ExtraArgs @('--query', 'id=debug-popup', '--limit', '1', '--no-stats')
        Test-NativeDebugJson -Run $popupQuery -ExpectStats $false `
            -Mode 'query' -Label 'query-popup'
        $popupNodes = @($popupQuery.Json.query.nodes)
        if ($popupNodes.Count -ne 1 -or
            $popupNodes[0].origin.kind -ne 'popup' -or
            $popupNodes[0].origin.id -ne 'debug-popup') {
            Add-Failure 'query-popup must return popup origin debug-popup'
        }

        $secretValue = 'Y901_NATIVE_DEBUG_SENTINEL_7f39'
        $secretQuery = Invoke-NativeDebugRun -Label 'query-real-secret' `
            -ExtraArgs @('--query', "value=$secretValue", '--limit', '8', '--no-stats')
        Test-NativeDebugJson -Run $secretQuery -ExpectStats $false `
            -Mode 'query' -Label 'query-real-secret'
        if ([int]$secretQuery.Json.query.count -ne 0) {
            Add-Failure 'query-real-secret must not match sensitive raw value'
        }
    }
} catch {
    Add-Failure "harness error: $_"
} finally {
    Pop-Location
}

if ($failures.Count -gt 0) {
    Write-Host "NATIVE DEBUG SMOKE: FAIL ($($failures.Count) issue(s))"
    exit 1
}

Write-Host 'NATIVE DEBUG SMOKE: PASS'
exit 0
