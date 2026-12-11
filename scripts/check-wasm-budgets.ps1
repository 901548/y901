# Independent wasm budgets for the release cdylib and user-facing browser bundles.
#
# The cdylib budget is intentionally separate from the www/pkg* budgets:
# wasm-bindgen output has a different link/size path and must not be hidden
# behind the smaller backend-web artefact check.
# Positional binding is deliberately disabled: a caller that accidentally
# passes `-RequiredBundle default a11y` must fail instead of binding `a11y`
# to -Root and then reading a budget file under a directory that does not exist.
[CmdletBinding(PositionalBinding = $false)]
param(
    [string[]]$RequiredBundle = @('default'),
    [string]$Root = '',
    # Validate the budget parser/math without requiring built artifacts.
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
if ([string]::IsNullOrWhiteSpace($Root)) {
    $Root = Split-Path -Parent $PSScriptRoot
}
$budgetFile = Join-Path $Root 'docs\evidence\wasm-size-budget.txt'
if (-not (Test-Path -LiteralPath $budgetFile)) {
    Write-Host "[wasm-budget] FAIL: missing budget file: $budgetFile"
    exit 1
}

function Read-WasmBudget([string]$Path) {
    $budgets = @{}
    foreach ($line in [System.IO.File]::ReadAllLines($Path, [System.Text.UTF8Encoding]::new($false))) {
        $text = $line.Trim()
        if ($text -eq '' -or $text.StartsWith('#')) { continue }
        if ($text -match '^([A-Za-z0-9_]+)=(\d+)$') {
            $budgets[$matches[1]] = [long]$matches[2]
        }
    }
    return $budgets
}

function Test-WasmBudgetValue([long]$Bytes, [long]$Budget) {
    # A zero-byte artifact is not a small success: it means the build or
    # wasm-bindgen step produced nothing that a browser could load.
    return ($Budget -gt 0 -and $Bytes -gt 0 -and $Bytes -le $Budget)
}

function Get-WasmBundleNames([string[]]$Values) {
    return @(
        $Values |
            ForEach-Object { $_ -split ',' } |
            ForEach-Object { $_.Trim() } |
            Where-Object { $_ -ne '' }
    )
}

$artifacts = @{
    cdylib    = @{ Path = 'target\wasm32-unknown-unknown\release\y901_backend_web.wasm'; Key = 'budget'; Label = 'release cdylib' }
    default   = @{ Path = 'www\pkg\y901_shell_bg.wasm'; Key = 'bundle_budget_default'; Label = 'www/pkg' }
    a11y      = @{ Path = 'www\pkg-a11y\y901_shell_bg.wasm'; Key = 'bundle_budget_a11y'; Label = 'www/pkg-a11y' }
    shaping   = @{ Path = 'www\pkg-shaping\y901_shell_bg.wasm'; Key = 'bundle_budget_shaping'; Label = 'www/pkg-shaping' }
    webgl     = @{ Path = 'www\pkg-webgl\y901_shell_bg.wasm'; Key = 'bundle_budget_webgl'; Label = 'www/pkg-webgl' }
    workbench = @{ Path = 'examples\workbench\web\pkg-release\y901_workbench_bg.wasm'; Key = 'bundle_budget_workbench'; Label = 'workbench release bundle' }
}

if ($SelfTest) {
    $script:failures = 0
    function Check([string]$name, [bool]$ok) {
        if ($ok) {
            Write-Host "[wasm-budget] self-test ok: $name"
        } else {
            Write-Host "[wasm-budget] self-test FAIL: $name"
            $script:failures++
        }
    }
    Check 'zero bytes rejected' (-not (Test-WasmBudgetValue -Bytes 0 -Budget 100))
    Check 'negative budget rejected' (-not (Test-WasmBudgetValue -Bytes 10 -Budget -1))
    Check 'over budget rejected' (-not (Test-WasmBudgetValue -Bytes 101 -Budget 100))
    Check 'exact budget accepted' (Test-WasmBudgetValue -Bytes 100 -Budget 100)
    $matrix = @(Get-WasmBundleNames -Values @('default,a11y,shaping,webgl,workbench'))
    Check 'release bundle matrix parsed' (
        $matrix.Count -eq 5 -and ($matrix -join ',') -eq 'default,a11y,shaping,webgl,workbench'
    )
    $trimmed = @(Get-WasmBundleNames -Values @('default, a11y', '', ' webgl '))
    Check 'bundle list trims entries and drops blanks' (
        $trimmed.Count -eq 3 -and ($trimmed -join ',') -eq 'default,a11y,webgl'
    )
    Check 'workbench bundle is a known artifact' (
        $artifacts.ContainsKey('workbench') -and
        $artifacts['workbench'].Key -eq 'bundle_budget_workbench'
    )

    $tmp = [System.IO.Path]::GetTempFileName()
    try {
        [System.IO.File]::WriteAllText(
            $tmp,
            "# comment`nbudget=123`nbundle_budget_webgl=456`ninvalid line`n",
            [System.Text.UTF8Encoding]::new($false)
        )
        $parsed = Read-WasmBudget $tmp
        Check 'parser reads integer keys' ($parsed['budget'] -eq 123 -and $parsed['bundle_budget_webgl'] -eq 456)
        Check 'parser ignores comments/invalid lines' ($parsed.Count -eq 2)
    } finally {
        Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
    }
    if ($script:failures -gt 0) {
        Write-Host "[wasm-budget] self-test FAILED: $script:failures check(s)"
        exit 1
    }
    Write-Host '[wasm-budget] SELF-TEST: PASS (bundle list + workbench registration + parser + zero/negative/over/exact budget)'
    exit 0
}

$budgets = Read-WasmBudget $budgetFile
$requested = @(Get-WasmBundleNames -Values $RequiredBundle)
if ($requested.Count -eq 0) {
    Write-Host '[wasm-budget] FAIL: -RequiredBundle is empty'
    exit 1
}
Write-Host "[wasm-budget] required: $($requested -join ', ')"

$failures = 0
foreach ($name in $requested) {
    if (-not $artifacts.ContainsKey($name)) {
        Write-Host "[wasm-budget] FAIL: unknown bundle '$name' (known: $($artifacts.Keys -join ', '))"
        $failures++
        continue
    }
    $spec = $artifacts[$name]
    $path = Join-Path $Root $spec.Path
    if (-not (Test-Path -LiteralPath $path)) {
        Write-Host "[wasm-budget] FAIL: required $($spec.Label) artifact missing: $path"
        $failures++
        continue
    }
    if (-not $budgets.ContainsKey($spec.Key)) {
        Write-Host "[wasm-budget] FAIL: budget key '$($spec.Key)' missing from $budgetFile"
        $failures++
        continue
    }
    $bytes = (Get-Item -LiteralPath $path).Length
    $budget = [long]$budgets[$spec.Key]
    if (-not (Test-WasmBudgetValue -Bytes $bytes -Budget $budget)) {
        $reason = if ($bytes -le 0) {
            'empty artifact (0 bytes)'
        } elseif ($budget -le 0) {
            'non-positive budget'
        } else {
            'over budget'
        }
        Write-Host ("[wasm-budget] FAIL: {0} = {1:N0} B; budget {2:N0} B ({3}); {4}" -f $spec.Label, $bytes, $budget, $name, $reason)
        $failures++
    } else {
        Write-Host ("[wasm-budget] PASS: {0} = {1:N0} B / budget {2:N0} B ({3})" -f $spec.Label, $bytes, $budget, $name)
    }
}

if ($failures -gt 0) {
    Write-Host "[wasm-budget] FAILED: $failures required artifact/budget check(s)"
    exit 1
}
Write-Host '[wasm-budget] OK: all required wasm artifacts are within budget'
exit 0
