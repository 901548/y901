# Fault-injection self-tests for the release-gate guardrails.
#
# These tests intentionally execute only extracted pure functions. They never
# run cargo, a browser, or the full gate; injected strings/files model the
# failure modes that would otherwise be mistaken for a green release.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$failures = 0

function Check([string]$Name, [bool]$Ok, [string]$Detail = '') {
    if ($Ok) {
        Write-Host "[gate-audit2] ok: $Name"
    } else {
        Write-Host "[gate-audit2] FAIL: $Name $Detail"
        $script:failures++
    }
}

function Expect-Throws([string]$Name, [scriptblock]$Body) {
    try {
        & $Body | Out-Null
        Check $Name $false 'expected an exception'
    } catch {
        Check $Name $true
    }
}

function Get-FunctionText([string]$Path, [string]$Name) {
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile(
        $Path, [ref]$tokens, [ref]$errors
    )
    if ($errors.Count -gt 0) {
        throw "parse failed for ${Path}: $($errors[0].Message)"
    }
    $nodes = @($ast.FindAll({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
            $node.Name -eq $Name
    }, $true))
    if ($nodes.Count -ne 1) {
        throw "expected one function $Name in $Path, found $($nodes.Count)"
    }
    return $nodes[0].Extent.Text
}

function Import-Function([string]$Path, [string]$Name) {
    $text = Get-FunctionText $Path $Name
    # Invoke-Expression executes in this helper's local scope; qualify the
    # definition so the extracted function is visible to the test body.
    $text = [regex]::Replace(
        $text,
        '^\s*function\s+([A-Za-z0-9_-]+)',
        'function global:$1',
        1
    )
    Invoke-Expression $text
}

$gate = Join-Path $root 'scripts\gate.ps1'
$readiness = Join-Path $root 'scripts\check-release-readiness.ps1'
$include = Join-Path $root 'scripts\run-include-ignored.ps1'
$web = Join-Path $root 'scripts\web-smoke.ps1'
$inventory = Join-Path $root 'scripts\check-test-inventory.ps1'
$wasmBudget = Join-Path $root 'scripts\check-wasm-budgets.ps1'
$publish = Join-Path $root 'scripts\publish-crates.ps1'
$gateSource = [System.IO.File]::ReadAllText($gate)
$gateSourceNormalized = [regex]::Replace($gateSource, '\s+', ' ')
Check 'gate: wasm workspace all-targets check is wired' (
    $gateSourceNormalized.Contains(
        '& cargo check --workspace --target wasm32-unknown-unknown --all-targets'
    ) -and
    $gateSourceNormalized.Contains(
        'wasm32 workspace --all-targets check failed'
    )
)
$shellExe = if (Get-Command pwsh -ErrorAction SilentlyContinue) {
    (Get-Command pwsh).Source
} elseif (Get-Command powershell -ErrorAction SilentlyContinue) {
    (Get-Command powershell).Source
} else {
    throw 'no PowerShell executable available for script self-tests'
}

function Invoke-WasmBudgetScript([string]$RootPath, [string]$Bundles) {
    $out = & $shellExe -NoProfile -File $wasmBudget -Root $RootPath -RequiredBundle $Bundles 2>&1 | Out-String
    return [pscustomobject]@{
        ExitCode = [int]$LASTEXITCODE
        Output   = $out
    }
}

function Fail($Message) { throw "gate-fail: $Message" }
Import-Function $gate 'Assert-TestRan'

$validTest = @'
running 2 tests
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
'@
$noTest = @'
Compiling thing
Finished `dev` profile
'@
$zeroTest = @'
running 0 tests
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out
'@

try { Assert-TestRan 'valid' $validTest; Check 'tests: observed graph passes' $true }
catch { Check 'tests: observed graph passes' $false $_.Exception.Message }
Expect-Throws 'tests: missing graph is rejected' { Assert-TestRan 'none' $noTest }
Expect-Throws 'tests: zero-test target is rejected' { Assert-TestRan 'zero' $zeroTest }

Import-Function $gate 'Get-GateOutcome'
Import-Function $gate 'Get-GateNotReleasable'
Import-Function $gate 'Test-CiGateExit2Allowed'
Import-Function $gate 'Get-SkipMarkerSummary'
Import-Function $gate 'Test-Wasm32TargetInstalled'
Import-Function $gate 'Find-UnbookkeptSkipPrints'
Import-Function $gate 'Test-SkipMarkerWritable'
Import-Function $gate 'Get-TestBaselineMismatch'

$wasm = Get-GateOutcome -NotReleasable @('SKIP WEB/WASM') -AuditStale $false -AuditCacheDays $null
$gpu = Get-GateOutcome -NotReleasable @('SKIP GPU: 2 tests') -AuditStale $false -AuditCacheDays $null
$softwareReasons = @(Get-GateNotReleasable `
    -SkipTest $false `
    -SkipAudit $false `
    -GpuSkipped 2 `
    -WasmSkipped $false `
    -WebSmokeNonRelease 'SOFTWARE WEBGL: Web smoke non-release')
$software = Get-GateOutcome -NotReleasable $softwareReasons -AuditStale $false -AuditCacheDays $null
$stale = Get-GateOutcome -NotReleasable @() -AuditStale $true -AuditCacheDays $null
$cached = Get-GateOutcome -NotReleasable @() -AuditStale $false -AuditCacheDays 2.0
$ok = Get-GateOutcome -NotReleasable @() -AuditStale $false -AuditCacheDays $null
Check 'gate: wasm skip exits 2' ([int]$wasm.ExitCode -eq 2) $wasm.Message
Check 'CI verdict: GPU-only exit 2 passes' (Test-CiGateExit2Allowed -ExitCode 2 -Output $gpu.Message)
Check 'CI verdict: GPU + explicit software-WebGL exit 2 passes' (
    $software.Message -match 'SOFTWARE WEBGL: Web smoke non-release' -and
    (Test-CiGateExit2Allowed -ExitCode 2 -Output $software.Message)
) $software.Message
Check 'CI verdict: web/wasm exit 2 fails' (-not (Test-CiGateExit2Allowed -ExitCode 2 -Output $wasm.Message))
Check 'CI verdict: trailing mixed reasons fail' (-not (Test-CiGateExit2Allowed -ExitCode 2 -Output ($gpu.Message + '; SKIP ENV: 1')))
Check 'CI verdict: trailing cargo output after GPU verdict fails' (
    -not (Test-CiGateExit2Allowed -ExitCode 2 -Output ($gpu.Message + "`n" + 'Finished `dev` profile [unoptimized + debuginfo] target(s)'))
)
Check 'CI verdict: zero GPU count is not accepted' (
    -not (Test-CiGateExit2Allowed -ExitCode 2 -Output 'GATE NOT RELEASABLE (SKIP GPU: 0 tests)')
)
Check 'CI verdict: exit 0 is not the CI exception' (-not (Test-CiGateExit2Allowed -ExitCode 0 -Output 'GATE OK'))
Check 'gate: stale message is not strict OK' ($stale.Message -ne 'GATE OK') $stale.Message
Check 'gate: cached message is not strict OK' ($cached.Message -ne 'GATE OK') $cached.Message
Check 'gate: clean outcome is strict GATE OK' ($ok.Message -eq 'GATE OK' -and [int]$ok.ExitCode -eq 0)
Check 'gate: matching baseline passes' ((Get-TestBaselineMismatch -TestBaseline 1980 -NumbersBaseline 1980) -eq '')
Check 'gate: stale numbers baseline is rejected' (
    (Get-TestBaselineMismatch -TestBaseline 1980 -NumbersBaseline 1972) -match '1980.*1972'
)
Check 'wasm target detector: installed' (Test-Wasm32TargetInstalled 'wasm32-unknown-unknown')
Check 'wasm target detector: absent' (-not (Test-Wasm32TargetInstalled 'x86_64-pc-windows-msvc'))

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("y901-gate-audit2-" + [guid]::NewGuid().ToString('N'))
$crateDir = Join-Path $tempRoot 'crates\fake'
New-Item -ItemType Directory -Force -Path $crateDir | Out-Null
try {
    $badSource = Join-Path $crateDir 'bad.rs'
    [System.IO.File]::WriteAllText($badSource, 'fn f() { eprintln!("SKIP: no gpu"); }' + "`n")
    Check 'skip scan: console-only eprintln is rejected' (@(Find-UnbookkeptSkipPrints -Root $tempRoot).Count -eq 1)

    [System.IO.File]::WriteAllText($badSource, 'fn f() { println!("SKIP[GPU]: no gpu"); }' + "`n")
    Check 'skip scan: console-only println is rejected' (@(Find-UnbookkeptSkipPrints -Root $tempRoot).Count -eq 1)

    [System.IO.File]::WriteAllText($badSource, 'fn f() { let _ = write!(out, "\"skippedFrames\":"); }' + "`n")
    Check 'skip scan: lowercase skippedFrames is not a SKIP marker' (@(Find-UnbookkeptSkipPrints -Root $tempRoot).Count -eq 0)

    [System.IO.File]::WriteAllText($badSource, 'fn f() { let _ = write!(out, "\"SKIP[GPU]: no gpu"); }' + "`n")
    Check 'skip scan: uppercase write SKIP still requires bookkeeping' (@(Find-UnbookkeptSkipPrints -Root $tempRoot).Count -eq 1)

    [System.IO.File]::WriteAllText($badSource, 'fn f() { let p = "y901-test-skips.txt"; eprintln!("SKIP[GPU]: no gpu"); }' + "`n")
    Check 'skip scan: marker alongside console skip passes' (@(Find-UnbookkeptSkipPrints -Root $tempRoot).Count -eq 0)

    $categoryMarker = Join-Path ([System.IO.Path]::GetTempPath()) ("y901-skip-category-" + [guid]::NewGuid().ToString('N') + '.txt')
    [System.IO.File]::WriteAllText(
        $categoryMarker,
        "SKIP[GPU]: d3d`nSKIP[ENV]: font`nSKIP: legacy`n",
        [System.Text.UTF8Encoding]::new($false)
    )
    $categorySummary = Get-SkipMarkerSummary -Path $categoryMarker
    Check 'skip summary: GPU/ENV categories counted' ($categorySummary.Total -eq 2 -and $categorySummary.Gpu -eq 1 -and $categorySummary.NonGpu -eq 1)
    Check 'skip summary: legacy marker rejected' ($categorySummary.Malformed.Count -eq 1)
    Remove-Item -LiteralPath $categoryMarker -ErrorAction SilentlyContinue

    $marker = Join-Path ([System.IO.Path]::GetTempPath()) ("y901-marker-" + [guid]::NewGuid().ToString('N') + '.txt')
    Check 'skip marker: writable temp path' (Test-SkipMarkerWritable $marker)
    Check 'skip marker: probe cleaned up' (-not (Test-Path -LiteralPath $marker))
    $blocker = Join-Path $tempRoot 'blocker'
    [System.IO.File]::WriteAllText($blocker, 'not a directory' + "`n")
    $badMarker = Join-Path $blocker 'skip.txt'
    Check 'skip marker: unwritable path is rejected' (-not (Test-SkipMarkerWritable $badMarker))
} finally {
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
}

$realSkipFindings = @(Find-UnbookkeptSkipPrints -Root $root)
Check 'skip scan: repository crates have no unbookkept SKIP prints' `
    ($realSkipFindings.Count -eq 0) ($realSkipFindings -join ', ')

Import-Function $readiness 'Test-LinuxEvidenceText'
Import-Function $readiness 'Get-ReadinessOutcome'

$linuxOk = @'
=== 汇总 ===
HEAD=0123456789abcdef0123456789abcdef01234567
WORKTREE_DIRTY=0
EXIT_CHECK_X11=0
EXIT_CHECK_X11_SHAPING=0
EXIT_GOLDEN=0
EXIT_REAL_WINDOW=0
EXIT_SESSION_IGNORED=0
EXIT_SHAPED_X11=0
EXIT_SHAPED_WIDGETS=0
EXIT_CLIPPY_X11=0
EXIT_CLIPPY_X11_SHAPING=0
EXIT_STROKE=0
EXIT_SGR_REVERSE=0
EXIT_A11Y_ATSPI=0
EXIT_CHECK_X11_A11Y=0
EXIT_CLIPPY_WORKSPACE_LINUX=0
EXIT_UI_WIDGETS=0
EXIT_FULL_WORKSPACE=0
SKIP_COUNT=0
LINUX VERIFY: OK
'@
$linuxFailed = @'
EXIT_CHECK=1
LINUX VERIFY: FAILED
'@
$linuxIncomplete = @'
EXIT_CHECK=0
LINUX VERIFY: INCOMPLETE（降级）
'@
$linuxSkip = @'
EXIT_CHECK=0
SKIP_COUNT=1
LINUX VERIFY: OK
'@
$linuxTrailing = @'
LINUX VERIFY: OK
extra output
'@
$linuxTestFailed = @'
test result: FAILED. 0 passed; 1 failed; 0 ignored
EXIT_CHECK=0
LINUX VERIFY: OK
'@
$linuxNoStamp = @'
EXIT_CHECK_X11=0
EXIT_CHECK_X11_SHAPING=0
EXIT_GOLDEN=0
EXIT_REAL_WINDOW=0
EXIT_SESSION_IGNORED=0
EXIT_SHAPED_X11=0
EXIT_SHAPED_WIDGETS=0
EXIT_CLIPPY_X11=0
EXIT_CLIPPY_X11_SHAPING=0
EXIT_STROKE=0
EXIT_SGR_REVERSE=0
EXIT_A11Y_ATSPI=0
EXIT_CHECK_X11_A11Y=0
EXIT_CLIPPY_WORKSPACE_LINUX=0
EXIT_UI_WIDGETS=0
EXIT_FULL_WORKSPACE=0
SKIP_COUNT=0
LINUX VERIFY: OK
'@
$linuxMissingExit = $linuxOk -replace '(?m)^EXIT_SESSION_IGNORED=0\r?\n', ''
$linuxDuplicateExit = $linuxOk -replace '(?m)^EXIT_GOLDEN=0$', "EXIT_GOLDEN=0`nEXIT_GOLDEN=0"
Check 'Linux evidence: final OK accepted' ((Test-LinuxEvidenceText $linuxOk).Ok)
Check 'Linux evidence: FAILED rejected' (-not (Test-LinuxEvidenceText $linuxFailed).Ok)
Check 'Linux evidence: INCOMPLETE rejected' (-not (Test-LinuxEvidenceText $linuxIncomplete).Ok)
Check 'Linux evidence: nonzero EXIT rejected' (-not (Test-LinuxEvidenceText $linuxSkip).Ok)
Check 'Linux evidence: trailing output rejected' (-not (Test-LinuxEvidenceText $linuxTrailing).Ok)
Check 'Linux evidence: embedded test failure rejected' (-not (Test-LinuxEvidenceText $linuxTestFailed).Ok)
Check 'Linux evidence: missing HEAD is BLOCKED' ((Test-LinuxEvidenceText $linuxNoStamp).Blocked)
$missingExitVerdict = Test-LinuxEvidenceText $linuxMissingExit
Check 'Linux evidence: missing step matrix entry is rejected' (
    -not $missingExitVerdict.Ok -and -not $missingExitVerdict.Blocked
) $missingExitVerdict.Reason
$duplicateExitVerdict = Test-LinuxEvidenceText $linuxDuplicateExit
Check 'Linux evidence: duplicate step entry is rejected' (
    -not $duplicateExitVerdict.Ok -and -not $duplicateExitVerdict.Blocked
) $duplicateExitVerdict.Reason
$linuxNonzeroStep = $linuxOk -replace '(?m)^EXIT_STROKE=0$', 'EXIT_STROKE=1'
$nonzeroVerdict = Test-LinuxEvidenceText $linuxNonzeroStep
Check 'Linux evidence: well-formed log with nonzero step is rejected' (
    -not $nonzeroVerdict.Ok -and -not $nonzeroVerdict.Blocked -and $nonzeroVerdict.Reason -match 'EXIT_STROKE=1'
) $nonzeroVerdict.Reason
$linuxSkipCount = $linuxOk -replace '(?m)^SKIP_COUNT=0$', 'SKIP_COUNT=1'
$skipCountVerdict = Test-LinuxEvidenceText $linuxSkipCount
Check 'Linux evidence: well-formed log with a skip is rejected' (
    -not $skipCountVerdict.Ok -and -not $skipCountVerdict.Blocked
) $skipCountVerdict.Reason
$linuxDirty = $linuxOk -replace '(?m)^WORKTREE_DIRTY=0$', 'WORKTREE_DIRTY=1'
$dirtyVerdict = Test-LinuxEvidenceText $linuxDirty
Check 'Linux evidence: dirty worktree stamps are BLOCKED' (
    -not $dirtyVerdict.Ok -and $dirtyVerdict.Blocked
) $dirtyVerdict.Reason
$headMismatchVerdict = Test-LinuxEvidenceText $linuxOk -ExpectedHead 'deadbeefdeadbeefdeadbeefdeadbeefdeadbeef'
Check 'Linux evidence: HEAD mismatch is BLOCKED' (
    -not $headMismatchVerdict.Ok -and $headMismatchVerdict.Blocked
) $headMismatchVerdict.Reason

Check 'readiness: failures exit 1' ((Get-ReadinessOutcome -FailCount 1 -CriticalSkipCount 0).ExitCode -eq 1)
Check 'readiness: critical skip exits 2' ((Get-ReadinessOutcome -FailCount 0 -CriticalSkipCount 1).ExitCode -eq 2)
Check 'readiness: clean exits 0' ((Get-ReadinessOutcome -FailCount 0 -CriticalSkipCount 0).ExitCode -eq 0)
Check 'readiness: RequireReady blocks explicit BLOCKED' (
    (Get-ReadinessOutcome -FailCount 0 -CriticalSkipCount 0 -BlockedCount 1 -RequireReady $true).ExitCode -eq 2
)

Import-Function $readiness 'Test-AnnotatedTagAtHead'
Check 'tag: annotated tag at HEAD passes' (
    (Test-AnnotatedTagAtHead -TagType 'tag' -TagCommit 'abc' -HeadCommit 'abc').Ok
)
Check 'tag: lightweight tag is rejected' (
    -not (Test-AnnotatedTagAtHead -TagType 'commit' -TagCommit 'abc' -HeadCommit 'abc').Ok
)
Check 'tag: annotated tag at another commit is rejected' (
    -not (Test-AnnotatedTagAtHead -TagType 'tag' -TagCommit 'abc' -HeadCommit 'def').Ok
)

Import-Function $publish 'Get-PublicationDecision'
Check 'publish decision: yanked target fails' (
    (Get-PublicationDecision -Published $true -Yanked $true).Action -eq 'FAIL'
)
Check 'publish decision: published but not yanked is skipped' (
    (Get-PublicationDecision -Published $true -Yanked $false).Action -eq 'SKIP'
)
Check 'publish decision: absent target is published' (
    (Get-PublicationDecision -Published $false -Yanked $false).Action -eq 'PUBLISH'
)

Import-Function $include 'Get-IncludeIgnoredTestStats'
$stats = Get-IncludeIgnoredTestStats @'
running 2 tests
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
running 0 tests
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
'@
Check 'include-ignored: aggregate passed/targets' ($stats.Passed -eq 2 -and $stats.Targets -eq 2 -and $stats.ZeroTargets -eq 1)
Check 'include-ignored: no-result aggregate is zero' ((Get-IncludeIgnoredTestStats 'Finished `dev` profile').Passed -eq 0)
$failedStats = Get-IncludeIgnoredTestStats @'
test result: FAILED. 0 passed; 1 failed; 0 ignored
'@
Check 'include-ignored: failed aggregate is nonzero' ($failedStats.Failed -eq 1)

Import-Function $web 'Get-WebSmokeOutcome'
Check 'web: failures exit 1' ((Get-WebSmokeOutcome -FailCount 1 -SkipCount 0 -AllowSkip $false).ExitCode -eq 1)
Check 'web: skip is incomplete by default' ((Get-WebSmokeOutcome -FailCount 0 -SkipCount 1 -AllowSkip $false).ExitCode -eq 2)
Check 'web: allow-skip is explicitly non-release' (
    (Get-WebSmokeOutcome -FailCount 0 -SkipCount 1 -AllowSkip $true).Status -eq 'PASS (NON-RELEASE)'
)
Check 'web: no skip is pass' ((Get-WebSmokeOutcome -FailCount 0 -SkipCount 0 -AllowSkip $false).Status -eq 'PASS')

Import-Function $inventory 'Find-UnlistedInventoryBins'
Check 'inventory: observed new binary is rejected' (
    @(Find-UnlistedInventoryBins -InventoryBins @('known') -ObservedBins @('known', 'new')).Count -eq 1
)
Check 'inventory: known-only observations pass' (
    @(Find-UnlistedInventoryBins -InventoryBins @('known') -ObservedBins @('known')).Count -eq 0
)

Import-Function $wasmBudget 'Test-WasmBudgetValue'
Import-Function $wasmBudget 'Read-WasmBudget'
Check 'wasm budget: exact limit passes' (Test-WasmBudgetValue -Bytes 1024 -Budget 1024)
Check 'wasm budget: over limit fails' (-not (Test-WasmBudgetValue -Bytes 1025 -Budget 1024))
Check 'wasm budget: zero-byte artifact fails' (-not (Test-WasmBudgetValue -Bytes 0 -Budget 1024))
Check 'wasm budget: non-positive budget fails' (-not (Test-WasmBudgetValue -Bytes 0 -Budget 0))
$webBuildText = [System.IO.File]::ReadAllText((Join-Path $root 'scripts\web-build.ps1'))
$budgetCallNeedle = '($requiredBundles -join ' + "','" + ')'
Check 'wasm budget: web-build joins bundle list for child pwsh' (
    $webBuildText.Contains($budgetCallNeedle)
)
$releaseBudgetBranch = "if (`$Profile -eq 'release') {"
Check 'wasm budget: web-build hard-gates only the release profile' (
    $webBuildText.Contains($releaseBudgetBranch) -and
    $webBuildText.Contains('release wasm bundle budget failed')
)
Check 'wasm budget: dev build reports explicit release-budget skip' (
    $webBuildText.Contains('SKIP_RELEASE_BUDGET') -and
    $webBuildText.Contains('$bundleSizes -join')
)
$budgetTemp = Join-Path ([System.IO.Path]::GetTempPath()) ("y901-budget-" + [guid]::NewGuid().ToString('N') + '.txt')
[System.IO.File]::WriteAllText($budgetTemp, "bundle_budget_default=42`n", [System.Text.UTF8Encoding]::new($false))
$parsedBudget = Read-WasmBudget $budgetTemp
Check 'wasm budget: parser reads named key' ($parsedBudget['bundle_budget_default'] -eq 42)
Remove-Item -LiteralPath $budgetTemp -ErrorAction SilentlyContinue

$budgetRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("y901-budget-script-" + [guid]::NewGuid().ToString('N'))
try {
    $budgetDir = Join-Path $budgetRoot 'docs\evidence'
    $pkgDir = Join-Path $budgetRoot 'www\pkg'
    $shapingDir = Join-Path $budgetRoot 'www\pkg-shaping'
    New-Item -ItemType Directory -Force -Path $budgetDir, $pkgDir, $shapingDir | Out-Null
    [System.IO.File]::WriteAllText(
        (Join-Path $budgetDir 'wasm-size-budget.txt'),
        "bundle_budget_default=64`nbundle_budget_shaping=64`n",
        [System.Text.UTF8Encoding]::new($false)
    )
    $artifact = Join-Path $pkgDir 'y901_shell_bg.wasm'
    $shapingArtifact = Join-Path $shapingDir 'y901_shell_bg.wasm'

    [System.IO.File]::WriteAllBytes($artifact, (New-Object byte[] 64))
    [System.IO.File]::WriteAllBytes($shapingArtifact, (New-Object byte[] 64))
    $result = Invoke-WasmBudgetScript -RootPath $budgetRoot -Bundles 'default'
    Check 'wasm budget script: exact-limit artifact passes' ($result.ExitCode -eq 0) $result.Output

    $result = Invoke-WasmBudgetScript -RootPath $budgetRoot -Bundles 'default,shaping'
    Check 'wasm budget script: comma-separated bundle list passes' ($result.ExitCode -eq 0) $result.Output

    [System.IO.File]::WriteAllBytes($artifact, (New-Object byte[] 65))
    $result = Invoke-WasmBudgetScript -RootPath $budgetRoot -Bundles 'default'
    Check 'wasm budget script: over-limit artifact fails' (
        $result.ExitCode -eq 1 -and $result.Output -match 'over budget'
    ) $result.Output

    [System.IO.File]::WriteAllBytes($artifact, (New-Object byte[] 0))
    $result = Invoke-WasmBudgetScript -RootPath $budgetRoot -Bundles 'default'
    Check 'wasm budget script: zero-byte artifact fails' (
        $result.ExitCode -eq 1 -and $result.Output -match 'empty artifact'
    ) $result.Output

    Remove-Item -LiteralPath $artifact -ErrorAction Stop
    $result = Invoke-WasmBudgetScript -RootPath $budgetRoot -Bundles 'default'
    Check 'wasm budget script: missing artifact fails' (
        $result.ExitCode -eq 1 -and $result.Output -match 'artifact missing'
    ) $result.Output
} finally {
    Remove-Item -LiteralPath $budgetRoot -Recurse -Force -ErrorAction SilentlyContinue
}

$oldErrorAction = $ErrorActionPreference
$oldNativeCommandErrorAction = $PSNativeCommandUseErrorActionPreference
try {
    # This invocation is expected to fail parameter binding. Do not let
    # PowerShell 7 turn the child's stderr into a terminating NativeCommandError
    # before we can assert on the exit code and message.
    $ErrorActionPreference = 'Continue'
    $PSNativeCommandUseErrorActionPreference = $false
    $positionalOut = & $shellExe -NoProfile -File $wasmBudget -RequiredBundle 'default' 'a11y' 2>&1 | Out-String
    $positionalCode = [int]$LASTEXITCODE
} finally {
    $ErrorActionPreference = $oldErrorAction
    $PSNativeCommandUseErrorActionPreference = $oldNativeCommandErrorAction
}
Check 'wasm budget script: positional bundle misuse fails closed' (
    $positionalCode -ne 0 -and $positionalOut -match 'positional parameter'
) $positionalOut

$scriptFiles = @(Get-ChildItem (Join-Path $root 'scripts') -Filter '*.ps1' -File)
$parseProblems = @()
$badBom = @()
foreach ($file in $scriptFiles) {
    $tokens = $null
    $parseErrors = $null
    [System.Management.Automation.Language.Parser]::ParseFile(
        $file.FullName,
        [ref]$tokens,
        [ref]$parseErrors
    ) | Out-Null
    if ($parseErrors.Count -gt 0) {
        $parseProblems += ("{0}: {1}" -f $file.Name, $parseErrors[0].Message)
    }

    $bytes = [System.IO.File]::ReadAllBytes($file.FullName)
    $hasBom = ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)
    $hasNonAscii = $false
    foreach ($byte in $bytes) {
        if ($byte -gt 0x7F) { $hasNonAscii = $true; break }
    }
    if ($hasNonAscii -and -not $hasBom) {
        $badBom += $file.Name
    }
}
Check 'scripts: every PowerShell file parses' ($parseProblems.Count -eq 0) ($parseProblems -join '; ')
Check 'scripts: non-ASCII files have a UTF-8 BOM' ($badBom.Count -eq 0) ($badBom -join ', ')

if ($failures -gt 0) {
    Write-Host "[gate-audit2] $failures case(s) failed"
    exit 1
}
Write-Host '[gate-audit2] ok: all injected cases'
exit 0
