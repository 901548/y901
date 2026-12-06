# Self-test for Test-GateReleaseOutput in check-release-readiness.ps1.
#
# The reviewer case is important: cargo prints "Finished `dev` profile ..."
# on successful builds. That must not make the release gate look degraded.
$ErrorActionPreference = 'Stop'
$readiness = Join-Path $PSScriptRoot 'check-release-readiness.ps1'
$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    $readiness,
    [ref]$tokens,
    [ref]$parseErrors
)
if ($parseErrors.Count -gt 0) {
    $parseErrors | ForEach-Object { Write-Host $_.Message }
    Write-Host '[test-gate-release-output] FAIL: readiness script does not parse'
    exit 1
}

$functions = @(
    $ast.FindAll({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
            $node.Name -eq 'Test-GateReleaseOutput'
    }, $true)
)
if ($functions.Count -ne 1) {
    Write-Host "[test-gate-release-output] FAIL: expected one Test-GateReleaseOutput, found $($functions.Count)"
    exit 1
}
Invoke-Expression $functions[0].Extent.Text

$normalDev = @'
[gate] running tests ...
   Compiling y901-core v0.11.0
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.23s
GATE OK
'@
$stale = @'
[gate] running tests ...
GATE OK (DEV: STALE AUDIT)
'@
$cached = @'
[gate] running tests ...
GATE OK (CACHED DB 2.0d; offline audit)
'@
$notReleasable = @'
[gate] SKIP[ENV]: WEB/WASM not verified
GATE NOT RELEASABLE (SKIP WEB/WASM: wasm32 target not installed)
'@

$cases = @(
    @{ Name = 'normal dev-profile output'; Exit = 0; Text = $normalDev; Ok = $true },
    @{ Name = 'DEV stale conclusion'; Exit = 0; Text = $stale; Ok = $false },
    @{ Name = 'CACHED conclusion'; Exit = 0; Text = $cached; Ok = $false },
    @{ Name = 'not-releasable conclusion'; Exit = 2; Text = $notReleasable; Ok = $false },
    @{ Name = 'exit 2 even with GATE OK text'; Exit = 2; Text = $normalDev; Ok = $false },
    @{ Name = 'trailing output after GATE OK'; Exit = 0; Text = "GATE OK`nextra line"; Ok = $false }
)

$failures = 0
foreach ($case in $cases) {
    $result = Test-GateReleaseOutput -ExitCode $case.Exit -Output $case.Text
    if ([bool]$result.Ok -eq [bool]$case.Ok) {
        Write-Host "[test-gate-release-output] ok: $($case.Name) -> Ok=$($result.Ok)"
    } else {
        Write-Host "[test-gate-release-output] FAIL: $($case.Name) expected Ok=$($case.Ok), got Ok=$($result.Ok); $($result.Reason)"
        $failures++
    }
}

if ($failures -gt 0) {
    Write-Host "[test-gate-release-output] $failures case(s) failed"
    exit 1
}
Write-Host "[test-gate-release-output] ok: $($cases.Count) cases"
exit 0
