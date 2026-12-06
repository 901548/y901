$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $repo
$targetDir = if ($env:Y901_CARGO_TARGET_DIR) {
    [System.IO.Path]::GetFullPath($env:Y901_CARGO_TARGET_DIR)
} else {
    Join-Path $repo 'target\win32-soft-retry-evidence'
}
$env:CARGO_TARGET_DIR = $targetDir
$env:CARGO_BUILD_JOBS = '1'

$logPath = Join-Path $repo 'docs/evidence/win32-soft-local-dirty-gdi-p1-2026-12-06.log'
$jsonPath = Join-Path $repo 'docs/evidence/win32-soft-local-dirty-gdi-p1-2026-12-06.json'
$log = [System.Collections.Generic.List[string]]::new()

function Invoke-Captured {
    param(
        [string]$Label,
        [scriptblock]$Command
    )
    $output = & $Command 2>&1
    $exitCode = $LASTEXITCODE
    $text = ($output | ForEach-Object { "$_" }) -join "`r`n"
    $log.Add("")
    $log.Add("===== $Label =====")
    $log.Add($text)
    if ($exitCode -ne 0) {
        throw "$Label failed with exit code $exitCode"
    }
    return $text
}

function Get-ResultSummary {
    param([string]$Text)
    $results = @()
    foreach ($line in ($Text -split "`r?`n")) {
        if ($line -match '^test result:\s+\S+\s+(\d+) passed;\s+(\d+) failed;\s+(\d+) ignored;.*?(\d+) filtered out') {
            $results += [ordered]@{
                passed      = [int]$matches[1]
                failed      = [int]$matches[2]
                ignored     = [int]$matches[3]
                filtered    = [int]$matches[4]
                source_line = $line.Trim()
            }
        }
    }
    return $results
}

$head = (git rev-parse HEAD).Trim()
$dirtyEntriesAtStart = @(git status --porcelain).Count
$scopeStatus = @(
    git status --short -- `
        crates/y901-backend-win32/src/window.rs `
        crates/y901-backend-win32/src/popup_surface.rs `
        crates/y901-backend-win32/tests/render_stats_soft.rs `
        crates/y901-runtime/src/window.rs `
        crates/y901-runtime/tests/present_retry_loop.rs `
        scripts/win32-soft-retry-evidence.ps1 `
        docs/evidence/win32-soft-local-dirty-gdi-p1-2026-12-06.log `
        docs/evidence/win32-soft-local-dirty-gdi-p1-2026-12-06.json
)

$hashFiles = @(
    'crates/y901-backend-win32/src/window.rs',
    'crates/y901-backend-win32/src/popup_surface.rs',
    'crates/y901-backend-win32/tests/render_stats_soft.rs',
    'crates/y901-runtime/src/window.rs',
    'crates/y901-runtime/tests/present_retry_loop.rs'
)
$hashes = [ordered]@{}
foreach ($file in $hashFiles) {
    $hashes[$file] = (Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash
}

$rects = @(
    [ordered]@{ l = 0; t = 1; r = 8; b = 3 },
    [ordered]@{ l = 0; t = 5; r = 8; b = 8 },
    [ordered]@{ l = 2; t = 3; r = 5; b = 5 },
    [ordered]@{ l = 6; t = 3; r = 8; b = 5 }
)
$framePixels = 8 * 8
$writtenPixels = ($rects | ForEach-Object { ($_.r - $_.l) * ($_.b - $_.t) } | Measure-Object -Sum).Sum
$outsidePixels = $framePixels - $writtenPixels
if ($writtenPixels -ne 50 -or $outsidePixels -ne 14) {
    throw "region count script drifted: written=$writtenPixels outside=$outsidePixels"
}
$regionLine = "[win32-soft] region script: framebuffer=8x8 written=$writtenPixels outside_sentinel=$outsidePixels"

$targetedText = Invoke-Captured 'targeted backend present tests' {
    cargo test -p y901-backend-win32 --lib present_sync_tests --offline -- --nocapture
}
$backendLibText = Invoke-Captured 'backend lib tests' {
    cargo test -p y901-backend-win32 --lib --offline
}
$runtimeText = Invoke-Captured 'runtime tests' {
    cargo test -p y901-runtime --tests --offline
}
$realWindowText = Invoke-Captured 'real-window soft integration' {
    cargo test -p y901-backend-win32 --test render_stats_soft --offline -- --nocapture
}
$clippyBackendText = Invoke-Captured 'backend clippy' {
    cargo clippy -p y901-backend-win32 --lib --tests --offline -- -D warnings
}
$clippyRuntimeText = Invoke-Captured 'runtime clippy' {
    cargo clippy -p y901-runtime --lib --tests --offline -- -D warnings
}
$fmtBackendText = Invoke-Captured 'backend fmt check' {
    cargo fmt -p y901-backend-win32 -- --check
}
$fmtRuntimeText = Invoke-Captured 'runtime fmt check' {
    cargo fmt -p y901-runtime -- --check
}
$diffCheckText = Invoke-Captured 'scoped diff check' {
    git diff --check -- crates/y901-backend-win32/src/window.rs crates/y901-backend-win32/src/popup_surface.rs crates/y901-backend-win32/tests/render_stats_soft.rs crates/y901-runtime/src/window.rs crates/y901-runtime/tests/present_retry_loop.rs
}

# Tests and tooling may create worktree entries. Record the final state only
# after every command has completed so the evidence matches what remains.
$dirtyEntries = @(git status --porcelain).Count

$targetedResults = @(Get-ResultSummary $targetedText)
$backendLibResults = @(Get-ResultSummary $backendLibText)
$runtimeResults = @(Get-ResultSummary $runtimeText)
$realWindowResults = @(Get-ResultSummary $realWindowText)
$targetedPassed = ($targetedResults | ForEach-Object { [int]$_.passed } | Measure-Object -Sum).Sum
$backendLibPassed = ($backendLibResults | ForEach-Object { [int]$_.passed } | Measure-Object -Sum).Sum
$backendLibFailed = ($backendLibResults | ForEach-Object { [int]$_.failed } | Measure-Object -Sum).Sum
$backendLibIgnored = ($backendLibResults | ForEach-Object { [int]$_.ignored } | Measure-Object -Sum).Sum
$runtimePassed = ($runtimeResults | ForEach-Object { [int]$_.passed } | Measure-Object -Sum).Sum
$runtimeFailed = ($runtimeResults | ForEach-Object { [int]$_.failed } | Measure-Object -Sum).Sum
$realWindowPassed = ($realWindowResults | ForEach-Object { [int]$_.passed } | Measure-Object -Sum).Sum
$realWindowLines = @(
    ($realWindowText -split "`r?`n") |
        Where-Object { $_ -match '^\[stats-soft\].*(局部帧|全量参照帧)' }
)
$unitRegionLines = @(
    ($targetedText -split "`r?`n") |
        Where-Object { $_ -match '^\[win32-soft\] 区域统计' }
)

$header = @(
    '# Win32 soft local dirty GDI P1/P2 evidence',
    "Date: $((Get-Date).ToString('o'))",
    "HEAD=$head",
    "WORKTREE_DIRTY_AT_START=$dirtyEntriesAtStart",
    "WORKTREE_DIRTY_AFTER_TESTS=$dirtyEntries",
    "Target=$targetDir",
    'Jobs=1',
    'Offline=yes',
    'No commit/tag/push=yes',
    'Scope=crates/y901-backend-win32/src/window.rs, popup_surface.rs, tests/render_stats_soft.rs, crates/y901-runtime/src/window.rs, crates/y901-runtime/tests/present_retry_loop.rs',
    '',
    '===== relevant status ====='
) + $scopeStatus + @(
    '',
    '===== hashes ====='
) + @(
    $hashes.GetEnumerator() | ForEach-Object { "$($_.Value)  $($_.Key)" }
) + @(
    '',
    '===== script-computed region counts =====',
    $regionLine,
    'Rect sources: test full_width_and_non_contiguous_rects_keep_outside_sentinels',
    '',
    '===== retry policy =====',
    'MAX_SOFT_PRESENT_RETRIES=3 (defer failures 1..=3; 4th consecutive failure is fatal)',
    'Backoff=16ms,32ms,64ms; wait_events caps the next idle wait to retry_at',
    'Transient error classes=GetDC null, StretchDIBits GDI_ERROR/0',
    'Fatal classes=dimension/overflow/buffer-length/source-range contract violations and D3D present errors',
    '',
    '===== popup GDI coverage =====',
    'NOT EXERCISED: popup_surface soft GDI `?` failure-to-overlay fallback has no executing test in this change.',
    'The branch was only statically inspected; do not treat that code path as acceptance-covered.',
    '',
    '===== unit region output ====='
) + $unitRegionLines + @(
    '',
    '===== real-window pixel output ====='
) + $realWindowLines + @(
    '',
    '===== result summary =====',
    "targeted passed=$targetedPassed failed=$((($targetedResults | ForEach-Object { [int]$_.failed } | Measure-Object -Sum).Sum))",
    "backend_lib passed=$backendLibPassed failed=$backendLibFailed ignored=$backendLibIgnored",
    "runtime passed=$runtimePassed failed=$runtimeFailed",
    "real_window passed=$realWindowPassed failed=$((($realWindowResults | ForEach-Object { [int]$_.failed } | Measure-Object -Sum).Sum))",
    'clippy_backend=PASS clippy_runtime=PASS fmt_backend=PASS fmt_runtime=PASS diff_check=PASS'
)

$finalLog = [System.Collections.Generic.List[string]]::new()
$finalLog.AddRange([string[]]$header)
$finalLog.AddRange([string[]]$log)
[System.IO.File]::WriteAllLines($logPath, $finalLog, [System.Text.UTF8Encoding]::new($false))

$evidence = [ordered]@{
    schema = 'y901.evidence.win32-soft-present-retry/v2'
    generated_at = (Get-Date).ToString('o')
    provenance = [ordered]@{
        head = $head
        worktree_dirty = $dirtyEntries
        worktree_dirty_at_start = $dirtyEntriesAtStart
        target_dir = $targetDir
        cargo_build_jobs = 1
        offline = $true
        commit_tag_push = $false
        source_hashes = $hashes
    }
    region_assertions = [ordered]@{
        computed_by_script = $true
        framebuffer = '8x8'
        rects = $rects
        written_pixels = $writtenPixels
        outside_sentinel_pixels = $outsidePixels
        unit_output = $unitRegionLines
        real_window_pixel_checks = $realWindowLines
    }
    retry_policy = [ordered]@{
        transient_failures_deferred = 3
        fatal_on_consecutive_failure = 4
        backoff_ms = @(16, 32, 64)
        wait_cap_uses_retry_deadline = $true
        run_loop_continues_on_transient_failure = $true
        repaint_request_consumed_by_after_frame = $true
    }
    tests = [ordered]@{
        targeted_present = $targetedResults
        backend_lib = $backendLibResults
        runtime = $runtimeResults
        real_window_soft = $realWindowResults
    }
    checks = [ordered]@{
        clippy_backend = 'pass'
        clippy_runtime = 'pass'
        fmt_backend = 'pass'
        fmt_runtime = 'pass'
        scoped_diff_check = 'pass'
    }
    coverage_limits = [ordered]@{
        popup_gdi_failure_to_overlay_executed = $false
        popup_gdi_failure_to_overlay_note = 'Static inspection only; execution evidence is not claimed.'
        real_window_method = 'GetDC + BitBlt + GetDIBits, not external screen capture'
        alpha_asserted = $false
        presenter_direct_path = 'Presenter::present returns Err and requests full redraw; it does not own UiTree retry state'
    }
}

[System.IO.File]::WriteAllText(
    $jsonPath,
    ($evidence | ConvertTo-Json -Depth 12),
    [System.Text.UTF8Encoding]::new($false)
)

Write-Output "WROTE $logPath"
Write-Output "WROTE $jsonPath"
Write-Output "HEAD=$head WORKTREE_DIRTY_AT_START=$dirtyEntriesAtStart WORKTREE_DIRTY_AFTER_TESTS=$dirtyEntries"
Write-Output $regionLine
