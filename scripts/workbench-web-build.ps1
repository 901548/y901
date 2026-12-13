<#
.SYNOPSIS
  Build the workbench Web release bundle and enforce its independent wasm budget.

.DESCRIPTION
  examples/workbench is an independent Cargo project with its own Cargo.lock.
  This script builds the wasm32 release artifact with the a11y feature, runs a
  version-matched wasm-bindgen, removes debug-only wasm sections, and then
  checks examples/workbench/web/pkg-release/y901_workbench_bg.wasm against
  bundle_budget_workbench in docs/evidence/wasm-size-budget.txt.

  The debug bundle produced by scripts/workbench-web-smoke.ps1 is deliberately
  kept separate and is not release-size evidence.

.EXAMPLE
  pwsh -NoProfile -File scripts/workbench-web-build.ps1
  pwsh -NoProfile -File scripts/workbench-web-build.ps1 -Online
#>
[CmdletBinding()]
param(
    [switch]$Online
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Browser bundles compete on download size, not native release throughput.
# Match scripts/web-build.ps1 so the independent Workbench project does not
# silently regress to Cargo's native release optimization level. An explicit
# caller override still wins.
if ([string]::IsNullOrWhiteSpace($env:CARGO_PROFILE_RELEASE_OPT_LEVEL)) {
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = 'z'
}

$workbenchRoot = Join-Path $root 'examples\workbench'
$manifest = Join-Path $workbenchRoot 'Cargo.toml'
$lockPath = Join-Path $workbenchRoot 'Cargo.lock'
$outDir = Join-Path $workbenchRoot 'web\pkg-release'
$cargoOffline = if ($Online -or $env:Y901_ONLINE -eq '1') { @() } else { @('--offline') }
$targetDir = if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    Join-Path $root 'target\workbench-web-release'
} else {
    [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
}

if (-not (Test-Path -LiteralPath $manifest)) {
    throw "workbench manifest missing: $manifest"
}
if (-not (Test-Path -LiteralPath $lockPath)) {
    throw "workbench Cargo.lock missing: $lockPath"
}

. (Join-Path $PSScriptRoot 'wasm-bindgen-resolver.ps1')
$bindgenSelection = Resolve-WorkspaceWasmBindgen `
    -Root $root `
    -LockPath $lockPath `
    -ExplicitPath $env:WASM_BINDGEN
Write-Host ("[workbench-web] wasm-bindgen {0} (version {1}, workbench lock {2})" -f `
    $bindgenSelection.Path, $bindgenSelection.Version, $bindgenSelection.ExpectedVersion)

$savedTarget = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = $targetDir
    Write-Host "[workbench-web] build wasm32 release + a11y -> $targetDir"
    $cargoArgs = @(
        'build',
        '--manifest-path', $manifest,
        '--locked',
        '--target', 'wasm32-unknown-unknown',
        '--release',
        '--features', 'a11y'
    ) + $cargoOffline
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $cargoOut = & cargo @cargoArgs 2>&1 | Out-String
    $cargoCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($cargoCode -ne 0) {
        Write-Host $cargoOut
        throw "workbench wasm32 release build failed (exit $cargoCode)"
    }
    Write-Host '[workbench-web] cargo build finished'

    $wasm = Join-Path $targetDir 'wasm32-unknown-unknown\release\y901_workbench.wasm'
    if (-not (Test-Path -LiteralPath $wasm)) {
        throw "workbench release wasm missing: $wasm"
    }
    if (Test-Path -LiteralPath $outDir) {
        Remove-Item -LiteralPath $outDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    Write-Host "[workbench-web] wasm-bindgen -> $outDir"
    $bindgenArgs = @(
        '--target', 'web',
        '--out-dir', $outDir,
        '--no-typescript',
        '--remove-name-section',
        '--remove-producers-section',
        $wasm
    )
    $ErrorActionPreference = 'Continue'
    $bindgenOut = & $bindgenSelection.Path @bindgenArgs 2>&1 | Out-String
    $bindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($bindgenCode -ne 0) {
        Write-Host $bindgenOut
        throw "workbench wasm-bindgen failed (exit $bindgenCode)"
    }

    $bundleWasm = Join-Path $outDir 'y901_workbench_bg.wasm'
    $bundleJs = Join-Path $outDir 'y901_workbench.js'
    if (-not (Test-Path -LiteralPath $bundleWasm)) {
        throw "workbench release bundle wasm missing: $bundleWasm"
    }
    if (-not (Test-Path -LiteralPath $bundleJs)) {
        throw "workbench release bundle JS missing: $bundleJs"
    }
    $releaseJs = [IO.File]::ReadAllText($bundleJs)
    $releaseWasm = [Text.Encoding]::ASCII.GetString(
        [IO.File]::ReadAllBytes($bundleWasm)
    )
    $forbiddenReleasePrefixes = @(
        'y901_debug_',
        'y901_tree_probe',
        'y901_tree_action',
        'y901_renderer_probe',
        'y901_event_probe',
        'y901_clipboard_probe',
        'y901_text_input_probe',
        'y901_text_area_probe'
    )
    $releaseJsExports = @(
        [regex]::Matches($releaseJs, 'export function ([A-Za-z0-9_]+)') |
            ForEach-Object { $_.Groups[1].Value }
    )
    foreach ($prefix in $forbiddenReleasePrefixes) {
        $leakedExport = $releaseJsExports |
            Where-Object {
                $_.StartsWith($prefix, [System.StringComparison]::Ordinal)
            } |
            Select-Object -First 1
        if ($leakedExport) {
            throw "workbench release JS 仍导出调试入口：$leakedExport"
        }
        if ($releaseWasm.Contains($prefix)) {
            throw "workbench release wasm 仍包含调试入口字符串：$prefix"
        }
    }
    $bytes = (Get-Item -LiteralPath $bundleWasm).Length
    Write-Host ("[workbench-web] release bundle = {0:N0} B" -f $bytes)

    $budgetRunner = if (Get-Command pwsh -ErrorAction SilentlyContinue) { 'pwsh' } else { 'powershell' }
    & $budgetRunner -NoProfile -File (Join-Path $PSScriptRoot 'check-wasm-budgets.ps1') `
        -RequiredBundle workbench
    if ($LASTEXITCODE -ne 0) {
        throw "workbench release wasm budget failed (exit $LASTEXITCODE)"
    }
    Write-Host '[workbench-web] PASS: release bundle has no debug exports and is within its independent budget'
} finally {
    $env:CARGO_TARGET_DIR = $savedTarget
}
