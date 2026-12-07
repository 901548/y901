# Static guard for the Web smoke online/offline contract.
#
# These checks intentionally do not run cargo, wasm-bindgen, or Chrome. They
# lock the wiring that keeps local verification offline by default while
# allowing an explicit CI/release run to remove the cargo --offline flag.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Read-Text([string]$relative) {
    return [System.IO.File]::ReadAllText(
        (Join-Path $root $relative),
        [System.Text.UTF8Encoding]::new($false)
    )
}

function Parse-Script([string]$relative) {
    $path = Join-Path $root $relative
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile(
        $path,
        [ref]$tokens,
        [ref]$errors
    )
    if ($errors.Count -gt 0) {
        $errors | ForEach-Object {
            Write-Host "[web-smoke-online] FAIL: $relative parse error: $($_.Message)"
        }
        exit 1
    }
    return $ast
}

function Get-Parameters($ast) {
    if ($null -eq $ast.ParamBlock) { return @() }
    return @(
        $ast.ParamBlock.Parameters |
            ForEach-Object { $_.Name.VariablePath.UserPath }
    )
}

function Get-CargoOfflineLiterals($ast, [string]$relative) {
    $found = @()
    $commands = @(
        $ast.FindAll({
            param($node)
            $node -is [System.Management.Automation.Language.CommandAst]
        }, $true)
    )
    foreach ($command in $commands) {
        if ($command.GetCommandName() -ne 'cargo') { continue }
        foreach ($element in $command.CommandElements) {
            if ($element -is [System.Management.Automation.Language.StringConstantExpressionAst] -and
                $element.Value -eq '--offline') {
                $found += "${relative}:$($element.Extent.StartLineNumber)"
            }
        }
    }
    return @($found)
}

function Check([string]$name, [bool]$ok, [string]$detail = '') {
    if ($ok) {
        Write-Host "[web-smoke-online] ok: $name"
    } else {
        Write-Host "[web-smoke-online] FAIL: $name$detail"
        $script:failures++
    }
}

$script:failures = 0
$webText = Read-Text 'scripts/web-smoke.ps1'
$buildText = Read-Text 'scripts/web-build.ps1'
$crossText = Read-Text 'scripts/web-cross-browser.ps1'
$templateText = Read-Text 'scripts/web-template-smoke.ps1'
$gateText = Read-Text 'scripts/gate.ps1'
$resolverText = Read-Text 'scripts/wasm-bindgen-resolver.ps1'
$probeText = Read-Text 'scripts/web-cdp-probe.mjs'

$webAst = Parse-Script 'scripts/web-smoke.ps1'
$templateAst = Parse-Script 'scripts/web-template-smoke.ps1'
$gateAst = Parse-Script 'scripts/gate.ps1'

$webParams = Get-Parameters $webAst
$templateParams = Get-Parameters $templateAst
Check 'web-smoke declares -Online' ($webParams -contains 'Online')
Check 'web-template-smoke declares -Online' ($templateParams -contains 'Online')

$webOffline = @(Get-CargoOfflineLiterals $webAst 'scripts/web-smoke.ps1')
$templateOffline = @(Get-CargoOfflineLiterals $templateAst 'scripts/web-template-smoke.ps1')
Check 'web-smoke cargo commands do not hardcode --offline' ($webOffline.Count -eq 0) (
    " -> $($webOffline -join ', ')"
)
Check 'web-template-smoke cargo commands do not hardcode --offline' ($templateOffline.Count -eq 0) (
    " -> $($templateOffline -join ', ')"
)

Check 'web-smoke has explicit default-offline flag' (
    $webText -match '\$cargoOffline\s*=\s*if\s*\(\$Online\)' -and
    $webText -match "@\('--offline'\)"
)
Check 'web-template-smoke has explicit default-offline flag' (
    $templateText -match '\$cargoOffline\s*=\s*if\s*\(\$Online\)' -and
    $templateText -match "@\('--offline'\)"
)
Check 'web-smoke resolves wasm-bindgen against Cargo.lock' (
    $webText.Contains("wasm-bindgen-resolver.ps1") -and
    $webText.Contains('Resolve-WorkspaceWasmBindgen') -and
    $webText.Contains('$bindgenSelection.ExpectedVersion')
)
Check 'web-build resolves wasm-bindgen against Cargo.lock' (
    $buildText.Contains("wasm-bindgen-resolver.ps1") -and
    $buildText.Contains('Resolve-WorkspaceWasmBindgen') -and
    $buildText.Contains('$bindgenSelection.ExpectedVersion')
)
Check 'explicit wasm-bindgen version mismatch is a hard failure' (
    $resolverText.Contains('WASM_BINDGEN') -and
    $resolverText.Contains('ExplicitPath') -and
    -not ($resolverText -match 'if\s*\(\$actual\s+-ne\s+\$expected\)\s*\{[^}]*continue')
)
Check 'release bundles strip wasm name/producers sections' (
    $buildText -match '\$bindgenStripArgs\s*=\s*if\s*\(\$Profile\s+-eq\s+.release.\)' -and
    $buildText.Contains('--remove-name-section') -and
    $buildText.Contains('--remove-producers-section') -and
    $webText.Contains('--remove-name-section') -and
    $webText.Contains('--remove-producers-section') -and
    $crossText.Contains('--remove-name-section') -and
    $crossText.Contains('--remove-producers-section')
)
Check 'web-smoke enforces the independent WebGL wasm budget' (
    $webText.Contains("check-wasm-budgets.ps1") -and
    $webText.Contains('-RequiredBundle webgl')
)
Check 'web-smoke locks ARIA topology recovery assertions' (
    $webText.Contains('$probe.topologyRecovery') -and
    $webText.Contains('$probe.contentRecovery') -and
    $webText.Contains('sameContainer') -and
    $webText.Contains('allNodesWrapped') -and
    $webText.Contains('$contentRecovery.click.activeId')
)
Check 'web-smoke locks same-id IME focus recovery assertions' (
    $webText.Contains('$probe.imeReplacement') -and
    $webText.Contains('oldWasFocused') -and
    $webText.Contains('activeIsOldNode') -and
    $webText.Contains('impostorHasReservedId')
)
Check 'web-smoke locks same-id IME installation transaction rollback' (
    $webText.Contains('ime-impostor.html') -and
    $webText.Contains('$probe.firstStart') -and
    $webText.Contains('$failedState.runtimeCount') -and
    $webText.Contains('$failedState.ariaPresent') -and
    $webText.Contains('$recovered.currentOwner') -and
    $probeText.Contains("mode === 'ime-impostor'") -and
    $probeText.Contains('runImeImpostorMode')
)
Check 'web-cdp-probe activates the page target' (
    $probeText.Contains("await send('Page.bringToFront');")
)
Check 'web-smoke disables background throttling for CDP probes' (
    $webText.Contains("'--disable-background-timer-throttling'") -and
    $webText.Contains("'--disable-backgrounding-occluded-windows'") -and
    $webText.Contains("'--disable-renderer-backgrounding'")
)
Check 'web-smoke retries a timed-out HiDPI probe' (
    $webText.Contains('$probe.timedOut') -and
    $webText.Contains("-Name 'dpi-retry'") -and
    $webText.Contains('-TimeoutMs 30000')
)

Check 'gate forwards -Online to web-smoke' (
    $gateText.Contains('if ($Online) { $webArgs += ''-Online'' }') -and
    $gateText.Contains('& powershell @webArgs')
)
Check 'gate forwards -Online to template smoke' (
    $gateText.Contains('if ($Online) { $templateArgs += ''-Online'' }') -and
    $gateText.Contains('& powershell @templateArgs')
)
Check 'gate runs this online/offline guard' (
    $gateText.Contains('test-web-smoke-online.ps1')
)

# The gate parameter itself must remain the only source of the Online switch.
$gateParams = Get-Parameters $gateAst
Check 'gate declares -Online' ($gateParams -contains 'Online')

if ($script:failures -gt 0) {
    Write-Host "[web-smoke-online] $($script:failures) check(s) failed"
    exit 1
}
Write-Host '[web-smoke-online] ok: online/offline static contract'
exit 0
