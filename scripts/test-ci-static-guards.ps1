# Static self-tests for the CI / release-gate wiring.
#
# These intentionally do not run cargo or a browser. They lock the textual
# contracts that prevent the reviewed false-green paths from coming back.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Read-Text([string]$relative) {
    return [System.IO.File]::ReadAllText((Join-Path $root $relative), [System.Text.UTF8Encoding]::new($false))
}

$failures = 0
function Check([string]$name, [bool]$ok, [string]$detail = '') {
    if ($ok) {
        Write-Host "[ci-static] ok: $name"
    } else {
        Write-Host "[ci-static] FAIL: $name${detail}"
        $script:failures++
    }
}

$ci = Read-Text '.github/workflows/ci.yml'
$ciScopeMatch = [regex]::Match(
    $ci,
    '(?m)^\s*Y901_CI_SCOPE:\s*"?([A-Za-z0-9_-]+)"?\s*$'
)
$ciScope = $ciScopeMatch.Groups[1].Value
$frameworkOnlyCi = $ciScope -eq 'framework-only'

function CheckIntegration([string]$name, [bool]$ok, [string]$detail = '') {
    if ($frameworkOnlyCi) {
        Write-Host "[ci-static] policy-skip: $name（Y901_CI_SCOPE=framework-only；由 gate.ps1/release 流水线覆盖）"
        return
    }
    Check $name $ok $detail
}

function Between([string]$text, [string]$start, [string]$end) {
    $i = $text.IndexOf($start, [System.StringComparison]::Ordinal)
    if ($i -lt 0) { return '' }
    $j = $text.IndexOf($end, $i + $start.Length, [System.StringComparison]::Ordinal)
    if ($j -lt 0) { return $text.Substring($i) }
    return $text.Substring($i, $j - $i)
}

$windowsGate = Between $ci '  windows-gate:' '  linux-x11:'
$linuxX11 = Between $ci '  linux-x11:' '  packaging:'
$packaging = Between $ci '  packaging:' '  dependency-policy:'
$textShaping = Between $ci '  text-shaping:' '  a11y-bridge:'
$packagingScript = Read-Text 'scripts/check-packaging.ps1'
$packagingArgsLine = [regex]::Match(
    $packagingScript,
    '(?m)^\s*\$cargoArgs = @\(''package''.*$'
).Value
$versionConsistency = Read-Text 'scripts/check-version-consistency.ps1'
$semver = Between $ci '- name: cargo semver-checks' '  wasm-shaping-bundle:'
$zeroC = Between $ci '- name: zero-C guard' '- name:'
$wasmJobStart = $ci.IndexOf('  wasm-shaping-bundle:', [System.StringComparison]::Ordinal)
$wasmJob = if ($wasmJobStart -ge 0) { $ci.Substring($wasmJobStart) } else { '' }

Check 'CI declares an explicit scope' ($ciScope -eq 'framework-only' -or $ciScope -eq 'full')
Check 'CI declares the framework-only gate policy' $frameworkOnlyCi
CheckIntegration 'windows gate runs strict Web smoke' ($windowsGate -match '-WebSmoke')
CheckIntegration 'windows gate keeps -SkipGpu' ($windowsGate -match '-SkipGpu')
CheckIntegration 'windows gate allows software WebGL only for the no-GPU runner' (
    $windowsGate -match 'Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL:\s*"?1"?'
)
CheckIntegration 'windows gate accepts only GPU/software-WebGL non-release reasons' (
    $windowsGate -match 'SKIP GPU: \[1-9\]\[0-9\]\* tests' -and
    $windowsGate -match 'SOFTWARE WEBGL: Web smoke non-release' -and
    $windowsGate -match 'CI 判定成功但不可发布'
)
CheckIntegration 'windows gate ignores non-verdict trailer lines' (
    $windowsGate -match '\$verdicts = @\(' -and
    $windowsGate -match '\^GATE \(OK\|NOT RELEASABLE\)'
)
CheckIntegration 'windows gate captures the Write-Host information stream' (
    $windowsGate -match '\*>&1\s*\|\s*Tee-Object'
)
CheckIntegration 'windows gate installs workspace wasm-bindgen 0.2.129' ($windowsGate -match 'wasm-bindgen-cli@0\.2\.129')
CheckIntegration 'windows gate installs template wasm-bindgen 0.2.130' ($windowsGate -match 'wasm-bindgen-cli@0\.2\.130')
CheckIntegration 'windows gate exports WASM_BINDGEN for web-smoke' ($windowsGate -match 'WASM_BINDGEN=')
CheckIntegration 'windows gate exports template WASM_BINDGEN' ($windowsGate -match 'Y901_TEMPLATE_WASM_BINDGEN=')
CheckIntegration 'windows gate uploads the full Web smoke log' (
    $windowsGate -match 'target/web-smoke\.log' -and
    $windowsGate -match '-WebSmoke'
)
CheckIntegration 'windows gate uploads the Workbench release smoke log' (
    $windowsGate -match 'target/workbench-web-release-smoke\.log'
)
CheckIntegration 'windows gate verifies both wasm-bindgen versions' (
    $windowsGate -match 'expected wasm-bindgen 0\.2\.129' -and
    $windowsGate -match 'expected wasm-bindgen 0\.2\.130'
)
CheckIntegration 'windows gate fetches developer-template dependencies' ($windowsGate -match 'cargo fetch --manifest-path templates/y901-app/Cargo\.toml')
CheckIntegration 'windows gate fetches wasm dependencies' (
    $windowsGate -match 'cargo fetch --target wasm32-unknown-unknown' -and
    $windowsGate -notmatch 'cargo fetch --workspace'
)
if ($frameworkOnlyCi) {
    Check 'framework-only CI does not invoke the full gate' (
        $windowsGate -notmatch '(?m)^\s*\./scripts/gate\.ps1'
    )
    Check 'framework-only CI has no Web smoke step or artifact' (
        $ci -notmatch '(?i)-WebSmoke|web-smoke\.ps1|target/web-smoke\.log'
    )
    Check 'framework-only CI has no Workbench release step' (
        $ci -notmatch '(?i)workbench-web-(?:build|smoke)\.ps1'
    )
    Check 'framework-only CI has no template wasm-bindgen' (
        $ci -notmatch 'wasm-bindgen-cli@0\.2\.130'
    )
    Check 'framework-only packaging job has no consumer smoke' (
        $packaging -notmatch 'check-consumer\.ps1'
    )
}
Check 'linux gate installs CJK fonts' ($linuxX11 -match 'fonts-noto-cjk')
Check 'linux gate installs EGL/GLES software runtime' (
    $linuxX11 -match 'libegl1' -and
    $linuxX11 -match 'libgles2' -and
    $linuxX11 -match 'libgl1-mesa-dri'
)
Check 'linux gate forces llvmpipe for the no-GPU runner' ($linuxX11 -match 'LIBGL_ALWAYS_SOFTWARE:\s*"1"')
Check 'shaping job installs CJK fonts' ($textShaping -match 'fonts-noto-cjk')
CheckIntegration 'packaging job compiles a separate path consumer' (
    $packaging -match 'check-consumer\.ps1' -and
    $packaging -match '-PathRoot' -and
    $packaging -match '-WorkDir'
)
$consumerWorkflow = Read-Text '.github/workflows/consumer.yml'
Check 'consumer workflow compiles a published crate' (
    $consumerWorkflow -match 'check-consumer\.ps1' -and
    $consumerWorkflow -notmatch '(?i)-PathRoot' -and
    $consumerWorkflow -notmatch '(?i)-Offline' -and
    $consumerWorkflow -match 'workflow_dispatch:' -and
    $consumerWorkflow -match 'schedule:' -and
    $consumerWorkflow -match 'windows-latest' -and
    $consumerWorkflow -match 'ubuntu-latest'
)
Check 'packaging verifies packaged tarballs instead of --no-verify' (
    $packagingArgsLine -ne '' -and
    $packagingArgsLine -notmatch '--no-verify'
)
Check 'packaging verification build uses an isolated target directory' (
    $packagingScript.Contains('CARGO_TARGET_DIR') -and
    $packagingScript.Contains("Join-Path `$tmp 'target'") -and
    $packagingScript.Contains('previousTargetDir')
)
Check 'version consistency covers workbench manifest and lock' (
    $versionConsistency -match 'examples\\workbench\\Cargo\.toml' -and
    $versionConsistency -match 'examples\\workbench\\Cargo\.lock'
)
Check 'version consistency rejects a missing workspace crate in Cargo.lock' (
    $versionConsistency -match '缺少 workspace crate'
)

Check 'semver-checks has no check-semver-bump fallback' ($semver -notmatch 'check-semver-bump\.ps1')
Check 'semver-checks compares every published workspace crate' ($semver -notmatch '--exclude\s+y901-a11y')
Check 'semver-checks has explicit audited bootstrap' ($semver -match 'Y901_SEMVER_BOOTSTRAP')
Check 'semver-checks fails when baseline is missing' ($semver -match 'cannot run: no v\* baseline tag' -and $semver -match 'exit 1')
Check 'semver-checks runs the tool directly' ($semver -match 'cargo semver-checks check-release' -and $semver -notmatch 'if cargo semver-checks')
Check 'semver-checks enables pipefail' ($semver -match 'set -euo pipefail')

$webBuild = Read-Text 'scripts/web-build.ps1'
$wasmBudget = Read-Text 'scripts/check-wasm-budgets.ps1'
$workbenchWebBuild = Read-Text 'scripts/workbench-web-build.ps1'
$workbenchWebSmoke = Read-Text 'scripts/workbench-web-smoke.ps1'
$webCdpProbe = Read-Text 'scripts/web-cdp-probe.mjs'
$safariWorkflow = Read-Text '.github/workflows/safari.yml'
$safariSmoke = Read-Text 'scripts/web-safari-smoke.mjs'
$safariEvidence = Read-Text 'scripts/check-safari-evidence.mjs'
$pngEvidence = Read-Text 'scripts/png-evidence.mjs'
$workbenchIndex = Read-Text 'examples/workbench/web/index.html'
Check 'CI builds default/a11y/shaping/webgl in one wasm snapshot' (
    $wasmJob -match 'web-build\.ps1 -Profile release -A11y -Shaping -WebGl'
)
Check 'CI independently re-checks all four release bundle budgets' (
    $wasmJob -match 'check-wasm-budgets\.ps1 -RequiredBundle [^\r\n]*default,a11y,shaping,webgl'
)
CheckIntegration 'CI builds the Workbench release Web bundle' (
    $wasmJob -match 'workbench-web-build\.ps1\s+-Online'
)
CheckIntegration 'CI installs the Workbench wasm-bindgen 0.2.130' (
    $wasmJob -match 'wasm-bindgen-cli@0\.2\.130'
)
CheckIntegration 'CI independently re-checks the Workbench release budget' (
    $wasmJob -match 'check-wasm-budgets\.ps1 -RequiredBundle workbench'
)
CheckIntegration 'CI runs Workbench release Web smoke without rebuilding' (
    $wasmJob -match 'workbench-web-smoke\.ps1 -Profile release -SkipBuild'
)
Check 'Workbench Web build resolves the independent Cargo.lock' (
    $workbenchWebBuild -match 'Resolve-WorkspaceWasmBindgen' -and
    $workbenchWebBuild -match '-LockPath \$lockPath'
)
Check 'Workbench Web build uses release wasm-bindgen stripping' (
    $workbenchWebBuild -match '--remove-name-section' -and
    $workbenchWebBuild -match '--remove-producers-section'
)
Check 'Workbench Web build enforces its independent budget' (
    $workbenchWebBuild -match 'check-wasm-budgets\.ps1' -and
    $workbenchWebBuild -match '-RequiredBundle workbench'
)
Check 'Workbench release bundle rejects debug exports in JS and wasm' (
    $workbenchWebBuild -match '\$forbiddenReleasePrefixes = @\(' -and
    $workbenchWebBuild -match 'export function \(\[A-Za-z0-9_\]\+\)' -and
    $workbenchWebBuild -match '\$_.StartsWith\(\$prefix' -and
    $workbenchWebBuild -match '\$releaseWasm\.Contains\(\$prefix\)' -and
    $workbenchWebBuild -match 'y901_clipboard_probe' -and
    $workbenchWebBuild -match 'y901_text_input_probe' -and
    $workbenchWebBuild -match 'y901_text_area_probe' -and
    $workbenchWebBuild -match 'PASS: release bundle has no debug exports'
)
Check 'Workbench release smoke selects the release-only probe mode' (
    $workbenchWebSmoke -match '\$probeMode = if \(\$Profile -eq ''release''\) \{ ''workbench-release'' \}'
)
Check 'Workbench release smoke rejects leaked debug exports and bridges' (
    $workbenchWebSmoke -match 'debugExportsAbsent' -and
    $workbenchWebSmoke -match 'debugBridgesAbsent'
)
$workbenchReleaseProbe = Between `
    $webCdpProbe `
    'async function runWorkbenchReleaseMode' `
    'async function main()'
Check 'Workbench release probe never calls devtools-only exports' (
    $workbenchReleaseProbe -match 'WORKBENCH_DEBUG_EXPORTS' -and
    $workbenchReleaseProbe -notmatch 'window\.y901TreeProbe\s*\(' -and
    $workbenchReleaseProbe -notmatch 'window\.y901DebugSnapshot\s*\(' -and
    $workbenchReleaseProbe -notmatch 'window\.y901DebugBundle\s*\(' -and
    $workbenchReleaseProbe -notmatch 'window\.y901RendererProbe\s*\('
)
Check 'Workbench release probe scans debug export namespaces dynamically' (
    $workbenchReleaseProbe -match "startsWith\('y901_debug_'\)" -and
    $workbenchReleaseProbe -match "startsWith\('y901_tree_probe'\)" -and
    $workbenchReleaseProbe -match "startsWith\('y901_tree_action'\)"
)
Check 'Workbench page only mounts debug bridges that exist' (
    $workbenchIndex -match "typeof workbench\[exportName\] !== 'function'"
)
Check 'Safari workflow pins a known-good Intel macOS image' (
    $safariWorkflow -match 'runs-on: macos-15-intel' -and
    $safariWorkflow -match 'expected macos-15-intel x86_64 runner'
)
Check 'Safari workflow enables native safaridriver' (
    $safariWorkflow -match 'sudo /usr/bin/safaridriver --enable' -and
    $safariWorkflow -match '/usr/bin/safaridriver --version'
)
Check 'Safari workflow runs release smoke without a skip fallback' (
    $safariWorkflow -match 'node scripts/web-safari-smoke\.mjs' -and
    $safariWorkflow -match '--start-driver' -and
    $safariWorkflow -notmatch '(?i)allow.?skip|skip.?safari'
)
Check 'Safari workflow verifies its evidence contract' (
    $safariWorkflow -match 'Verify Safari evidence contract' -and
    $safariWorkflow -match 'node scripts/check-safari-evidence\.mjs' -and
    $safariWorkflow -match '--expected-head "\$GITHUB_SHA"'
)
Check 'Safari workflow binds smoke output to the current commit and run' (
    $safariWorkflow -match '--commit "\$GITHUB_SHA"' -and
    $safariWorkflow -match '--run-id "\$GITHUB_RUN_ID"' -and
    $safariWorkflow -match '--run-attempt "\$GITHUB_RUN_ATTEMPT"'
)
Check 'Safari evidence checker enforces release/Safari/non-mock contract' (
    $safariEvidence -match "result\.profile !== 'release'" -and
    $safariEvidence -match "toLowerCase\(\) !== 'safari'" -and
    $safariEvidence -match "\^mock" -and
    $safariEvidence -match 'does not match expected HEAD' -and
    $safariEvidence -match 'platformName is not macOS' -and
    $safariEvidence -match 'debugSurfaceAbsent must be true' -and
    $safariEvidence -match 'focusReturned must be true' -and
    $safariEvidence -match 'requiredNodes' -and
    $safariEvidence -match 'paletteAria'
)
Check 'Safari evidence checker verifies PNG structure, dimensions and hashes' (
    $safariEvidence -match 'inspectPng' -and
    $safariEvidence -match 'screenshots\.' -and
    $safariEvidence.Contains('screenshots.${label}.sha256') -and
    $safariEvidence.Contains('screenshots.${label}.width') -and
    $safariEvidence -match 'failure marker exists'
)
Check 'Safari PNG parser validates chunk CRCs and IHDR/IEND ordering' (
    $pngEvidence -match 'CRC mismatch' -and
    $pngEvidence -match 'IHDR is not the first chunk' -and
    $pngEvidence -match 'IEND is missing' -and
    $pngEvidence -match 'createHash\(.sha256.\)'
)
Check 'Safari smoke clears stale evidence before a run' (
    $safariSmoke -match 'for \(const stale of \[' -and
    $safariSmoke -match 'safari-workbench-result\.json' -and
    $safariSmoke -match 'await rm\(resolve\(outputDir, stale\)'
)
Check 'Safari smoke drives native Safari, not Playwright WebKit' (
    $safariSmoke -match "browserName: 'safari'" -and
    $safariSmoke -notmatch '(?i)(?:from|require\()\s*[''"]playwright' -and
    $safariSmoke -match 'safaridriver'
)
Check 'Safari smoke validates release ARIA, canvas and Ctrl+K focus return' (
    $safariSmoke -match 'y901WorkbenchReady' -and
    $safariSmoke -match 'workbench\.palette' -and
    $safariSmoke -match 'nonBackground' -and
    $safariSmoke -match 'focusReturned' -and
    $safariSmoke -match 'SAFARI_SMOKE_RESULT='
)
Check 'Safari smoke self-test exercises the full W3C WebDriver chain' (
    $safariSmoke -match 'createMockSafariDriver' -and
    $safariSmoke -match 'runMockWebDriverSelfTest' -and
    $safariSmoke -match 'POST /session/mock-session/actions' -and
    $safariSmoke -match 'DELETE /session/mock-session'
)
Check 'Safari smoke self-test requires a non-zero session-failure path' (
    $safariSmoke -match 'failSession' -and
    $safariSmoke -match 'mock SafariDriver cannot create a session' -and
    $safariSmoke -match 'safari-workbench-failure\.json'
)
Check 'Safari smoke self-test feeds mock evidence into the contract checker' (
    $safariSmoke -match 'check-safari-evidence\.mjs' -and
    $safariSmoke -match 'mock Safari evidence unexpectedly satisfied the release contract' -and
    $safariSmoke -match 'browserVersion is a mock'
)
Check 'Safari smoke rejects a non-Safari WebDriver capability' (
    $safariSmoke -match 'WebDriver session is not Safari' -and
    $safariSmoke -match "browserName: 'chrome'"
)
$node = (Get-Command node -ErrorAction SilentlyContinue).Source
$safariSelfTestCode = 127
$safariEvidenceSelfTestCode = 127
if ($node) {
    & $node 'scripts/web-safari-smoke.mjs' '--self-test' | Out-Null
    $safariSelfTestCode = $LASTEXITCODE
    & $node 'scripts/check-safari-evidence.mjs' '--self-test' | Out-Null
    $safariEvidenceSelfTestCode = $LASTEXITCODE
}
Check 'Safari smoke dependency-free self-test passes' ($safariSelfTestCode -eq 0)
Check 'Safari evidence contract self-test passes' ($safariEvidenceSelfTestCode -eq 0)
Check 'web-build exposes the WebGl release bundle' (
    $webBuild -match '\[switch\]\$WebGl' -and
    $webBuild.Contains('www\pkg-webgl')
)
Check 'web-build includes webgl in the release budget set' (
    $webBuild -match '\$requiredBundles \+= ''webgl'''
)
Check 'web-build exposes an explicit devtools fixture build' (
    $webBuild -match '\[switch\]\$DevTools' -and
    $webBuild -match "'--features', 'devtools'"
)
Check 'web-build rejects devtools exports in production bundles' (
    $webBuild -match 'Assert-NoDevToolsExports' -and
    $webBuild -match 'y901_tree_probe'
)
$webBuildDevProbes = Between $webBuild '$requiredDevToolsExports = @(' ')'
$webBuildCoreExports = Between $webBuild '$requiredCoreExports = @(' ')'
Check 'web-build gates sensitive acceptance probes behind devtools' (
    $webBuildDevProbes -match 'y901_clipboard_probe' -and
    $webBuildDevProbes -match 'y901_text_input_probe_for' -and
    $webBuildDevProbes -match 'y901_text_area_probe_for' -and
    $webBuildCoreExports -notmatch 'y901_clipboard_probe' -and
    $webBuildCoreExports -notmatch 'y901_text_input_probe' -and
    $webBuildCoreExports -notmatch 'y901_text_area_probe'
)
$webSmoke = Read-Text 'scripts/web-smoke.ps1'
$webPerf = Read-Text 'scripts/web-perf.ps1'
Check 'web-smoke builds its probe fixtures with devtools' (
    $webSmoke -match "'--features', 'devtools'" -and
    $webSmoke -match "'--features', 'a11y,devtools'" -and
    $webSmoke -match "'--features', 'webgl,devtools'"
)
Check 'web-smoke marks software WebGL as NON-RELEASE' (
    $webSmoke -match '\$nonReleaseReasons \+= "webgl\.html WebGL 非硬件渲染' -and
    $webSmoke -match 'elseif \(\$nonReleaseText\.Count -gt 0\)' -and
    $webSmoke -match "WEB SMOKE: PASS \(NON-RELEASE;" -and
    $webSmoke -match "(?m)^\s*Write-Output 'WEB SMOKE: PASS'\s*$"
)
Check 'web-perf -Enforce rejects unknown or software WebGL' (
    $webPerf -match 'known: Boolean\(match\) \|\| Boolean\(hardware\)' -and
    $webPerf -match 'if \(-not \$gpuKnown\)[\s\S]{0,240}throw' -and
    $webPerf -match 'if \(\$gpuSoftware\)[\s\S]{0,240}throw' -and
    $webPerf -match '-AllowSoftwareWebgl 仅用于非 -Enforce 采集'
)
$templateManifest = Read-Text 'templates/y901-app/Cargo.toml'
Check 'app template exposes an opt-in devtools feature' (
    $templateManifest -match 'devtools = \["y901/devtools"\]'
)
Check 'wasm budget knows every release bundle artifact' (
    $wasmBudget -match '(?m)^\s*a11y\s+= @\{' -and
    $wasmBudget -match '(?m)^\s*shaping\s+= @\{' -and
    $wasmBudget -match '(?m)^\s*webgl\s+= @\{' -and
    $wasmBudget -match '(?m)^\s*workbench\s+= @\{' -and
    $wasmBudget -match 'bundle_budget_workbench'
)
Check 'wasm budget fails explicitly when a required artifact is missing' (
    $wasmBudget -match 'artifact missing:' -and
    $wasmBudget -match '\$failures\+\+'
)

$semverGuard = Read-Text 'scripts/check-semver-bump.ps1'
Check 'semver-guard requires explicit bootstrap when no tag exists' (
    $semverGuard -match 'Y901_SEMVER_BOOTSTRAP' -and
    $semverGuard -match '-Bootstrap' -and
    $semverGuard -match "Fail '找不到任何 v\* tag"
)
Check 'semver-guard no longer silently skips a missing tag' ($semverGuard -notmatch '\[semver\] 跳过：找不到任何 v\* tag（首次发布前）')
Check 'semver-guard CI passes the bootstrap variable' ($ci -match 'Y901_SEMVER_BOOTSTRAP: \$\{\{ vars\.Y901_SEMVER_BOOTSTRAP \}\}')

Check 'a11y zero-C guard enables pipefail' ($zeroC -match 'set -euo pipefail')

$gate = Read-Text 'scripts/gate.ps1'
Check 'gate 4c comment no longer says workspace is unchecked' ($gate -notmatch '不查\s*`--workspace`')
Check 'gate 4c keeps workspace all-targets' ($gate -match 'cargo check --workspace --target wasm32-unknown-unknown --all-targets')
$gateWebSmokeSection = Between `
    $gate `
    '# ---------------------------------------------------------------- 4d. strict Web smoke' `
    '# ---------------------------------------------------------------- 4e. Web frame performance'
Check 'gate release mode checks the Workbench release budget' (
    $gate -match 'workbench-web-build\.ps1' -and
    $gate -match '\$workbenchWebOut -notmatch' -and
    $gate -match 'PASS marker' -and
    $gate -match 'if \(\$ReleaseEvidence\)'
)
Check 'gate runs Workbench release smoke only with release evidence' (
    $gateWebSmokeSection -match 'if \(\$ReleaseEvidence\)' -and
    $gateWebSmokeSection -match 'workbench-web-smoke\.ps1' -and
    $gateWebSmokeSection -match "'-Profile', 'release'" -and
    $gateWebSmokeSection -match "'-SkipBuild'"
)
Check 'gate preserves the Workbench release smoke log' (
    $gateWebSmokeSection -match 'target\\workbench-web-release-smoke\.log' -and
    $gateWebSmokeSection -match 'Tee-Object\s+-FilePath\s+\$workbenchSmokeLog'
)
Check 'gate requires Workbench release profile/PASS markers' (
    $gateWebSmokeSection.Contains('workbench-smoke\] profile=release') -and
    $gateWebSmokeSection.Contains('workbench-smoke\] PASS') -and
    $gateWebSmokeSection -match 'Workbench release Web smoke passed'
)
Check 'gate checks git diff exit code' ($gate -match 'git diff --name-only HEAD[\s\S]{0,240}\$LASTEXITCODE[\s\S]{0,240}Fail')
Check 'gate switches wasm-bindgen for template smoke' ($gate -match 'Y901_TEMPLATE_WASM_BINDGEN')
Check 'gate keeps the environment-only exit-2 contract' (
    $gate.Contains('(?:; SOFTWARE WEBGL: Web smoke non-release)?')
)
CheckIntegration 'CI and gate share the environment-only exit-2 contract' (
    $windowsGate.Contains('(?:; SOFTWARE WEBGL: Web smoke non-release)?')
)
Check 'gate preserves the full Web smoke output' (
    $gate -match 'Tee-Object\s+-FilePath\s+\$webLog' -and
    $gate -match 'target\\web-smoke\.log'
)
Check 'gate separates strict Web PASS from explicit software-WebGL non-release' (
    $gate.Contains('WEB SMOKE: PASS\s*$') -and
    $gate.Contains('WEB SMOKE: PASS \(NON-RELEASE;') -and
    $gate -match 'if \(\$ReleaseEvidence\)[\s\S]{0,240}Fail "web-smoke passed only as NON-RELEASE' -and
    $gate -match 'Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL' -and
    $gate -match 'WebGL 非硬件渲染' -and
    $gate -match 'WebSmokeNonRelease'
)
$webPerfGate = Between `
    $gate `
    '# ---------------------------------------------------------------- 4e. Web frame performance' `
    '# ---------------------------------------------------------------- documentation truth'
Check 'gate declares -WebPerf as an opt-in switch' (
    $gate -match '(?m)^\s*\[switch\]\$WebPerf\b' -and
    $gate -match 'if \(\$WebPerf\)'
)
$webSmokeAt = $gate.IndexOf('web-smoke.ps1', [System.StringComparison]::Ordinal)
$webPerfAt = $gate.IndexOf('web-perf.ps1', [System.StringComparison]::Ordinal)
Check 'gate runs Web perf after Web smoke' (
    $webSmokeAt -ge 0 -and $webPerfAt -gt $webSmokeAt
)
Check 'gate runs the enforced Web perf matrix' (
    $webPerfGate -match 'web-perf\.ps1' -and
    $webPerfGate -match "'-Sizes', '800x600,1920x1080'" -and
    $webPerfGate -match "'-Frames', '600'" -and
    $webPerfGate -match "'-WarmupFrames', '120'" -and
    $webPerfGate -match "'-Runs', '3'" -and
    $webPerfGate -match "'-SkipBuild'" -and
    $webPerfGate -match "'-Renderers', '2d,webgl'" -and
    $webPerfGate -match "'-Enforce'"
)
Check 'gate preserves the full Web perf information stream log' (
    $webPerfGate -match '\*>&1\s*\|\s*Tee-Object -FilePath \$webPerfLog' -and
    $webPerfGate -match 'target\\web-perf\.log' -and
    $webPerfGate -match 'Test-Path -LiteralPath \$webPerfLog'
)
Check 'gate propagates the Web perf exit code' (
    $webPerfGate -match '\$webPerfCode = \$LASTEXITCODE' -and
    $webPerfGate -match 'if \(\$webPerfCode -ne 0\)[\s\S]{0,240}Fail'
)

$inventory = Read-Text 'scripts/check-test-inventory.ps1'
Check 'inventory checks --list process exit code' ($inventory -match '\$proc\.ExitCode -ne 0')
Check 'inventory fails after a --list exit failure' ($inventory -match '\$script:listFailures -gt 0')

$sync = Read-Text 'scripts/sync-doc-numbers.ps1'
Check 'numbers writer records HEAD' ($sync -match '"HEAD=\$currentHead"')
Check 'numbers writer records WORKTREE_DIRTY' ($sync -match '"WORKTREE_DIRTY=\$currentDirty"')
Check 'sync has strict head-bound check' ($sync -match '-RequireHeadBound')
Check 'sync accepts code-equivalent evidence commits' ($sync -match 'Get-EvidenceAcceptedHeads')
Check 'sync passes current dirty to both head bindings' (
    @([regex]::Matches($sync, '-CurrentDirty \$currentDirty')).Count -ge 2
)

$hashGate = Read-Text 'scripts/hash-gate.ps1'
Check 'hash gate checks cargo exit code' ($hashGate -match '\$LASTEXITCODE')
Check 'hash gate parses test result counts' ($hashGate -match 'test result:\s+\w+')
Check 'hash gate requires exact font_3c_pixels GPU skip' (
    $hashGate -match 'SKIP\[GPU\]:\s+font_3c_pixels'
)
Check 'hash gate self-test is wired into gate' (
    $gate -match 'hash-gate\.ps1.*-SelfTest'
)
$hashFailGateIndex = $hashGate.IndexOf("if (`$outcome.Kind -eq 'fail')")
$hashUpdateIndex = $hashGate.IndexOf('if ($Update)')
Check 'hash gate rejects failed runs before Update' (
    $hashFailGateIndex -ge 0 -and $hashUpdateIndex -gt $hashFailGateIndex
)

$perfGate = Read-Text 'scripts/perf-gate.ps1'
Check 'perf gate parses test result counts' ($perfGate -match 'Get-PerfGateTestStats')
Check 'perf gate rejects stats without measurement JSON' ($perfGate -match 'HasMeasurementJson')
Check 'perf summary records clean/release-ready' (
    $perfGate -match 'worktreeClean' -and $perfGate -match 'releaseReady'
)
$layoutBench = Read-Text 'crates/y901-ui/tests/layout_bench.rs'
Check 'layout bench asserts only for exact Y901_PERF_GATE=1' (
    $layoutBench -match 'Y901_PERF_GATE[\s\S]{0,80}Ok\("1"\)'
)
Check 'layout bench has an enforced average-time budget' (
    $layoutBench -match 'avg_limit=' -and
    $layoutBench -match 'avg_ms <= limit_ms'
)
Check 'perf gate -NoEnforce clears inherited Y901_PERF_GATE' (
    $perfGate -match 'Remove-Item Env:Y901_PERF_GATE'
)

$linux = Read-Text 'scripts/linux-verify.sh'
Check 'linux numbers record HEAD' ($linux -match 'echo "HEAD=\$EVIDENCE_HEAD"')
Check 'linux numbers record WORKTREE_DIRTY' ($linux -match 'echo "WORKTREE_DIRTY=\$EVIDENCE_DIRTY"')
Check 'linux verify runs the X11 session ignored suite under Xvfb' (
    $linux -match 'run SESSION_IGNORED xvfb-run' -and
    $linux -match '--include-ignored --test-threads=1'
)
Check 'linux verify locks Cargo.lock and rejects a changed worktree before evidence' (
    $linux -match 'CARGO_FLAGS="\$CARGO_FLAGS --locked"' -and
    $linux -match 'POST_DIRTY=.*git status --porcelain' -and
    $linux -match 'verification changed the worktree'
)
$wslLinux = Read-Text 'scripts/wsl-linux-verify.ps1'
Check 'linux verify tees to ignored target log' (
    $wslLinux -match "\`$liveLogRel = 'target/linux-verify-live\.log'" -and
    $wslLinux -match 'tee \$liveLogRel')
Check 'linux verify archives evidence only after run' (
    $wslLinux -match 'Move-Item -LiteralPath \$liveLogPath -Destination \$logPath -Force')

$openboxSmoke = Read-Text 'scripts/x11-openbox-smoke.sh'
Check 'x11 Openbox smoke exists' ($openboxSmoke -match 'x11-openbox')
Check 'x11 Openbox smoke defaults to a private Xvfb' (
    $openboxSmoke -match 'exec xvfb-run' -and
    $openboxSmoke -match 'Y901_X11_OPENBOX_INNER=1' -and
    $openboxSmoke -match 'ALLOW_EXISTING_DISPLAY_EVIDENCE'
)
Check 'x11 Openbox smoke verifies the EWMH WM check' (
    $openboxSmoke -match '_NET_SUPPORTING_WM_CHECK' -and
    $openboxSmoke -match '_OB_VERSION'
)
Check 'x11 Openbox smoke labels a NON-RELEASE pass' (
    $openboxSmoke -match 'PASS \(NON-RELEASE;' -and
    $openboxSmoke -match 'not a physical desktop or physical GPU'
)
$openboxEvidence = Read-Text 'docs/evidence/cross-platform/x11-openbox-2026-12-10.log'
Check 'x11 Openbox evidence is a private-Xvfb NON-RELEASE pass' (
    $openboxEvidence -match 'display_mode=xvfb' -and
    $openboxEvidence -match 'PASS \(NON-RELEASE; Xvfb \+ Openbox \+ llvmpipe\)' -and
    $openboxEvidence -match 'not a physical desktop or physical GPU'
)
Check 'x11 Openbox evidence does not claim physical hardware' (
    $openboxEvidence -notmatch '(?i)physical (desktop|GPU) (PASS|verified|passed)'
)
$openboxRunbook = Read-Text 'docs/runbooks/x11.md'
Check 'x11 runbook points to the Openbox evidence' (
    $openboxRunbook -match 'x11-openbox-2026-12-10\.log' -and
    $openboxRunbook -match 'Xvfb \+ Openbox'
)

$readiness = Read-Text 'scripts/check-release-readiness.ps1'
Check 'readiness enforces head-bound numbers' ($readiness -match 'sync-doc-numbers\.ps1.*-RequireHeadBound')
Check 'readiness requires the X11 session ignored step' (
    $readiness -match "'SESSION_IGNORED'"
)
Check 'readiness passes head binding to a11y selector' ($readiness -match '-RequireHeadBinding:\$strictEvidence')
Check 'readiness accepts code-equivalent evidence commits' ($readiness -match 'Get-EvidenceAcceptedHeads')
Check 'readiness requires Safari evidence and runs the evidence checker' (
    $readiness -match 'Safari/macOS release evidence' -and
    $readiness -match 'safari-workbench-result\.json' -and
    $readiness -match 'check-safari-evidence\.mjs' -and
    $readiness -match '--expected-head \$headCommit' -and
    $readiness -match '--require-release' -and
    $readiness -match '--max-age-hours 24'
)
Check 'gate declares release evidence mode' ($gate -match '\[switch\]\$ReleaseEvidence')
Check 'gate enforces head-bound numbers only in release mode' (
    $gate -match 'if \(\$ReleaseEvidence\)\s*\{\s*\$docNumberArgs \+= ''-RequireHeadBound''' -and
    $gate -match 'if \(\$ReleaseEvidence\)\s*\{\s*''release: HEAD-bound \+ clean tree'''
)
Check 'readiness forwards release evidence mode' (
    $readiness -match 'if \(\$RequireReady -or \$PrePublish\)\s*\{\s*\$gateArgs \+= ''-ReleaseEvidence'''
)
Check 'readiness PrePublish gate requests A11y smoke and WebPerf' (
    $readiness -match 'if \(\$PrePublish\) \{[\s\S]{0,400}\$gateArgs \+= ''-A11ySmoke''' -and
    $readiness -match 'if \(\$PrePublish\) \{[\s\S]{0,400}\$gateArgs \+= ''-WebPerf'''
)
Check 'readiness PrePublish requires A11y PASS and rejects SKIP' (
    $readiness -match 'A11Y SMOKE: PASS' -and
    $readiness -match 'A11Y SMOKE: SKIP'
)
Check 'readiness PrePublish requires enforced WebPerf PASS marker' (
    $readiness -match '\[web-perf\] overall: PASS \(enforce=True\)'
)
Check 'readiness PrePublish requires Workbench release smoke PASS marker' (
    $readiness -match 'WorkbenchPass' -and
    $readiness -match '\[gate\] ok: Workbench release Web smoke passed'
)
Check 'readiness reports PrePublish A11y/WebPerf evidence rows' (
    $readiness -match 'A11y smoke（PrePublish）' -and
    $readiness -match 'Workbench release Web smoke（PrePublish）' -and
    $readiness -match 'Web perf -Enforce（PrePublish）'
)
Check 'readiness marks missing PrePublish evidence as FAIL' (
    $readiness -match 'gate 输出缺少 \[a11y-smoke\] A11Y SMOKE: PASS' -and
    $readiness -match 'gate 输出缺少 Workbench release Web smoke PASS 标记' -and
    $readiness -match 'gate 输出缺少 \[web-perf\] overall: PASS \(enforce=True\)'
)
Check 'readiness keeps final GATE OK strict' (
    $readiness -match 'if \(\$finalLine -ne ''GATE OK''\)'
)
Check 'readiness treats -PrePublish as strict even without -RequireReady' (
    $readiness -match '-RequireReady \(\[bool\]\(\$RequireReady -or \$PrePublish\)\)'
)
$a11ySkipGuard = Between `
    $gate `
    "if (`$a11yOut -match '(?m)^\[a11y-smoke\]" `
    'Write-Host "[gate] WARNING: A11y smoke was not run'
Check 'gate -ReleaseEvidence rejects A11Y SMOKE: SKIP' (
    $a11ySkipGuard -match 'A11Y SMOKE: SKIP' -and
    $a11ySkipGuard -match 'if \(\$ReleaseEvidence\)\s*\{\s*Fail "a11y-smoke was skipped'
)
Check 'gate release A11y keeps evidence out of tracked docs' (
    $gate -match 'target\\a11y-smoke-release\.log' -and
    $gate -match "'-EvidenceOut', \`$a11yEvidenceOut"
)

foreach ($guard in @(
    'test-evidence-provenance.ps1',
    'test-release-readiness-a11y.ps1',
    'test-semver-no-tag.ps1',
    'test-ci-static-guards.ps1'
)) {
    Check "gate runs $guard" ($gate -match [regex]::Escape($guard))
}

$a11ySmoke = Read-Text 'scripts/a11y-smoke.ps1'
Check 'a11y smoke records HEAD provenance' ($a11ySmoke -match 'Add-Log "HEAD=\$evidenceHead"')
Check 'a11y smoke records worktree dirty count' ($a11ySmoke -match 'Add-Log "WORKTREE_DIRTY=\$evidenceDirty"')
Check 'a11y smoke computes provenance from git' (
    $a11ySmoke -match 'git -C \$root rev-parse HEAD' -and
    $a11ySmoke -match 'git -C \$root status --porcelain'
)

$desktopPreflight = Read-Text 'scripts/interactive-desktop-preflight.ps1'
$nvdaAudio = Read-Text 'scripts/nvda-a11y-audio-smoke.ps1'
$nvdaWeb = Read-Text 'scripts/nvda-web-smoke.ps1'
Check 'NVDA desktop preflight detects lock surfaces and secure desktops' (
    $desktopPreflight -match 'Get-Process -Name LockApp, LogonUI' -and
    $desktopPreflight -match 'OpenInputDesktop' -and
    $desktopPreflight -match "\`$desktopName -ne 'Default'"
)
Check 'NVDA desktop preflight writes SKIP marker and exits zero' (
    $desktopPreflight -match 'SKIP\[ENV\]' -and
    $desktopPreflight -match 'y901-test-skips\.txt' -and
    $desktopPreflight -match '(?m)^\s*exit 0\s*$'
)
$audioPreflightAt = $nvdaAudio.IndexOf('Get-Y901InteractiveDesktopState', [System.StringComparison]::Ordinal)
$audioBuildAt = $nvdaAudio.IndexOf('cargo build -p y901-shell --features a11y --example a11y_demo', [System.StringComparison]::Ordinal)
$audioCleanupAt = $nvdaAudio.IndexOf(
    'foreach ($path in @($Log, $Wav, $RecordLog, $AsrOut, $EvidenceOut))',
    [System.StringComparison]::Ordinal
)
Check 'NVDA audio smoke skips before build/NVDA/audio start' (
    $audioPreflightAt -ge 0 -and
    $audioBuildAt -gt $audioPreflightAt -and
    $nvdaAudio -match 'Stop-Y901EnvSkip -Source ''nvda-a11y-audio-smoke'''
)
Check 'NVDA audio smoke clears stale evidence before environment skip' (
    $audioCleanupAt -ge 0 -and
    $audioPreflightAt -gt $audioCleanupAt
)
Check 'NVDA audio smoke records HEAD/dirty/binary hashes' (
    $nvdaAudio -match 'git -C \$root rev-parse HEAD' -and
    $nvdaAudio -match 'git -C \$root status --porcelain' -and
    $nvdaAudio -match '"HEAD=\$currentHead"' -and
    $nvdaAudio -match '"WORKTREE_DIRTY=\$currentDirty"' -and
    $nvdaAudio -match '"SCRIPT_SHA256=\$scriptHash"' -and
    $nvdaAudio -match '"NVDA_SHA256=\$nvdaHash"' -and
    $nvdaAudio -match '"DEMO_SHA256=\$demoHash"'
)
Check 'NVDA audio readiness verifies hashes, ASR and HEAD binding' (
    $readiness -match 'function Test-NvdaAudioEvidence' -and
    $readiness -match 'SCRIPT_SHA256=' -and
    $readiness -match 'NVDA_SHA256=' -and
    $readiness -match 'DEMO_SHA256=' -and
    $readiness -match 'WavHashMatches' -and
    $readiness -match '\$wavOk = \(-not \$RequireHeadBinding\)' -and
    $readiness -match 'WavOk\s+=' -and
    $readiness -match 'AsrOk' -and
    $readiness -match 'RequireHeadBinding:\$strictEvidence'
)
Check 'NVDA audio readiness strictly parses generated_at without mtime fallback' (
    $readiness -match 'generated_at=' -and
    $readiness -match 'TimestampOk' -and
    $readiness -match '不能回退文件 mtime' -and
    $readiness -match 'generated_at 超过 7 天'
)
$webPreflightAt = $nvdaWeb.IndexOf('Get-Y901InteractiveDesktopState', [System.StringComparison]::Ordinal)
$webChromeAt = $nvdaWeb.IndexOf('Start-Process -FilePath $Chrome', [System.StringComparison]::Ordinal)
$webNvdaAt = $nvdaWeb.IndexOf('Start-Process -FilePath $Nvda', [System.StringComparison]::Ordinal)
Check 'NVDA Web smoke skips before browser/NVDA start' (
    $webPreflightAt -ge 0 -and
    $webChromeAt -gt $webPreflightAt -and
    $webNvdaAt -gt $webPreflightAt -and
    $nvdaWeb -match 'Stop-Y901EnvSkip -Source ''nvda-web-smoke'''
)

$win32Ime = Read-Text 'scripts/win32-ime-acceptance.ps1'
$win32ImeExample = Read-Text 'crates/y901-shell/examples/ime_acceptance.rs'
$imeArchiveDir = Join-Path $root 'docs/evidence/cross-platform'
$imeArchiveResults = @(
    Get-ChildItem $imeArchiveDir -Filter 'win32-ime-result-*.json' -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^win32-ime-result-\d{4}-\d{2}-\d{2}\.json$' } |
        Sort-Object Name -Descending
)
$win32ImeEvidence = ''
$win32ImeResult = $null
$imeArchivePresent = $imeArchiveResults.Count -gt 0
if ($imeArchivePresent) {
    $imeArchiveDate = [regex]::Match(
        $imeArchiveResults[0].Name,
        '^win32-ime-result-(\d{4}-\d{2}-\d{2})\.json$'
    ).Groups[1].Value
    $imeArchiveLog = Join-Path $imeArchiveDir "win32-ime-acceptance-$imeArchiveDate.log"
    if (Test-Path -LiteralPath $imeArchiveLog -PathType Leaf) {
        $win32ImeEvidence = Get-Content -LiteralPath $imeArchiveLog -Raw -Encoding UTF8
    }
    try {
        $win32ImeResult = Get-Content -LiteralPath $imeArchiveResults[0].FullName -Raw -Encoding UTF8 |
            ConvertFrom-Json
    } catch {}
} else {
    Write-Host '[ci-static] NOTICE: docs/evidence/cross-platform 没有 win32-ime-result-YYYY-MM-DD.json，跳过归档证据两条检查（源码契约仍会检查）'
}
$win32ImeRs = Read-Text 'crates/y901-backend-win32/src/ime.rs'
$win32Window = Read-Text 'crates/y901-backend-win32/src/window.rs'
$imePreflightAt = $win32Ime.IndexOf('Get-Y901InteractiveDesktopState', [System.StringComparison]::Ordinal)
$imeBuildAt = $win32Ime.IndexOf('cargo build -p y901-shell --features a11y --example ime_acceptance', [System.StringComparison]::Ordinal)
$imeMissingTipAt = $win32Ime.IndexOf('Microsoft Pinyin TIP is not installed', [System.StringComparison]::Ordinal)
$imeCleanupAt = $win32Ime.IndexOf('foreach ($stale in @($logPath', [System.StringComparison]::Ordinal)
Check 'Win32 IME smoke uses real SendInput and Microsoft Pinyin windows' (
    $win32Ime -match 'public static extern uint SendInput' -and
    $win32Ime -match "'SoPY_Comp'" -and
    $win32Ime -match '备注' -and
    $win32Ime -match '补充备注' -and
    $win32ImeExample -match 'TextInput::new\("ime-a"\)' -and
    $win32ImeExample -match '\.label\("备注"\)' -and
    $win32ImeExample -match 'TextInput::new\("ime-b"\)' -and
    $win32ImeExample -match '\.label\("补充备注"\)'
)
Check 'Win32 IME smoke skips on locked/secure desktops before build' (
    $imePreflightAt -ge 0 -and
    $imeBuildAt -gt $imePreflightAt -and
    $win32Ime -match 'Stop-Y901EnvSkip -Source ''win32-ime-acceptance'''
)
Check 'Win32 IME smoke clears stale PASS evidence before environment skip' (
    $imeCleanupAt -ge 0 -and $imePreflightAt -gt $imeCleanupAt
)
Check 'Win32 IME environment skip records provenance and never reuses PASS artifacts' (
    $win32Ime -match 'win32-ime-skip\.json' -and
    $win32Ime -match 'mode = ''win32-ime-skip''' -and
    $win32Ime -match 'worktreeDirty = \$currentDirty' -and
    $win32Ime -match 'scriptSha256 = \$scriptHash' -and
    $win32Ime -match 'Skip-ImeEnvironment' -and
    $win32Ime -match 'Stop-Y901EnvSkip -Source ''win32-ime-acceptance''' -and
    $win32Ime -match 'foreach \(\$stale in @\(\$logPath, \$resultPath, \$failurePath, \$skipPath'
)
Check 'Win32 IME smoke skips before build when Microsoft Pinyin is absent' (
    $imeMissingTipAt -ge 0 -and
    $imeBuildAt -gt $imeMissingTipAt
)
Check 'Win32 IME smoke rejects synthetic IME messages and mock passes' (
    $win32Ime -notmatch '(?i)WM_IME_(?:START|END|COMPOSITION)' -and
    $win32Ime -notmatch '(?i)allow.?skip' -and
    $win32Ime -notmatch '(?i)\bmock(?:ed)?\b'
)
$focusControl = Between $win32Ime 'function Focus-Control' 'function Get-ImeWindows'
Check 'Win32 IME smoke always focuses controls with a real mouse click' (
    $focusControl -match '\[Y901Win32Ime\]::Click' -and
    $focusControl -notmatch 'if \(\(Get-FocusedName\) -eq \$name\) \{ return \}'
)
$getImeWindows = Between $win32Ime 'function Get-ImeWindows' 'function Wait-ImeWindow'
Check 'Win32 IME candidate window is bound to the target PID and UI thread' (
    $getImeWindows.Contains('$script:TargetProcessId') -and
    $getImeWindows.Contains('$script:TargetThreadId') -and
    $getImeWindows -match '\$_\.ProcessId -eq \$targetProcessId' -and
    $getImeWindows -match '\$_\.ThreadId -eq \$targetThreadId' -and
    $win32Ime -match 'candidate window is not owned by the target process/thread' -and
    $win32Ime -match 'candidateBoundToTarget' -and
    $win32Ime.Contains('processId = $candidateR1.ProcessId') -and
    $win32Ime.Contains('targetThreadId = $script:TargetThreadId')
)
Check 'Win32 IME smoke asserts preedit isolation, focus switch and candidate movement' (
    $win32Ime -match 'preedit leaked into UIA value' -and
    $win32Ime -match 'stale preedit leaked into TextInput B' -and
    $win32Ime -match 'focusSwitchClearedPreedit' -and
    $win32Ime -match 'focusRoundTripClean' -and
    $win32Ime -match 'candidateFollowsCaret' -and
    $win32Ime -match 'candidate window did not follow the caret' -and
    $win32Ime -match 'Wait-NoImeWindow'
)
Check 'Win32 IME smoke covers composition, select-all replacement and Backspace' (
    $win32Ime -match 'compositionAfterRoundTrip' -and
    $win32Ime -match 'selectAllReplacement' -and
    $win32Ime -match 'backspaceSingleCommit'
)
Check 'Win32 IME smoke writes result/failure JSON and real PNG evidence' (
    $win32Ime -match 'win32-ime-result\.json' -and
    $win32Ime -match 'win32-ime-failure\.json' -and
    $win32Ime -match 'win32-ime-preedit\.png' -and
    $win32Ime -match 'win32-ime-committed\.png' -and
    $win32Ime -match 'Capture-Rect'
)
Check 'Win32 IME evidence records HEAD/dirty/build and screenshot hashes' (
    $win32Ime -match 'git -C \$root rev-parse HEAD' -and
    $win32Ime -match 'git -C \$root status --porcelain' -and
    $win32Ime -match 'scriptSha256 = \$scriptHash' -and
    $win32Ime -match 'executableSha256 = \$executableHash' -and
    $win32Ime -match 'sha256 = \$hash' -and
    $win32Ime -match 'screenshots\[''preedit''\] = \$preeditShot' -and
    $win32Ime -match 'screenshots\[''committed''\] = \$committedShot'
)
Check 'Win32 IME smoke has an explicit success marker and failure exit' (
    $win32Ime -match '(?s)AppendAllText\s*\(.*WIN32_IME_SMOKE_OK' -and
    $win32Ime -match 'Write-Host ''WIN32_IME_SMOKE_OK''' -and
    $win32Ime -match '\$exitCode = 1'
)
if ($imeArchivePresent) {
    Check 'Win32 IME archived evidence ends with the exact success marker' (
        $win32ImeEvidence.TrimEnd().EndsWith('WIN32_IME_SMOKE_OK', [System.StringComparison]::Ordinal)
    )
    Check 'Win32 IME archived candidate is bound to the target PID and UI thread' (
        $win32ImeResult -and
        $win32ImeResult.checks.candidateBoundToTarget -eq $true -and
        $win32ImeResult.candidate.boundToTarget -eq $true -and
        $win32ImeResult.candidate.processId -eq $win32ImeResult.candidate.targetProcessId -and
        $win32ImeResult.candidate.threadId -eq $win32ImeResult.candidate.targetThreadId -and
        $win32ImeEvidence -match 'boundToTarget=True'
    )
} else {
    Write-Host '[ci-static] NOTICE: 跳过 Win32 IME 归档证据两条检查（目录中没有归档结果）'
}
Check 'Win32 IME readiness verifies provenance, screenshots and marker' (
    $readiness -match 'function Test-Win32ImeEvidence' -and
    $readiness -match 'scriptSha256' -and
    $readiness -match 'executableSha256' -and
    $readiness -match 'ScreenshotOk' -and
    $readiness -match 'function Get-PngCrc32' -and
    $readiness -match 'function Get-PngEvidenceHeader' -and
    $readiness -match 'actualCrc' -and
    $readiness -match 'chunkType' -and
    $readiness -match 'ihdrType -ne ''IHDR''' -and
    $readiness -match 'iendType -ne ''IEND''' -and
    $readiness -match 'actualPng\.Width' -and
    $readiness -match 'actualPng\.Height' -and
    $readiness -match 'WIN32_IME_SMOKE_OK' -and
    $readiness -match 'RequireHeadBinding:\$strictEvidence'
)
Check 'Win32 IME screenshots require IDAT, decoded pixels and non-flat content' (
    $readiness -match 'HasIdat' -and
    $readiness -match 'function Get-PngPixelStats' -and
    $readiness -match 'function Compare-PngPixelStats' -and
    $readiness -match 'DistinctColors' -and
    $readiness -match 'ScreenshotDifferentPixels' -and
    $readiness -match 'actualPng\.HasIdat'
)
Check 'Win32 IME readiness distinguishes environment SKIP from PASS' (
    $readiness -match 'function Test-Win32ImeSkipEvidence' -and
    $readiness -match 'win32-ime-skip' -and
    $readiness.Contains("Record `$imeRow 'BLOCKED'") -and
    $readiness -match '环境 SKIP'
)
Check 'Win32 IME readiness prefers a fresh valid PASS over a newer SKIP' (
    $readiness -match 'function Select-Win32ImeEvidence' -and
    $readiness.Contains('PASS-FIRST') -and
    $readiness.Contains('SKIP-FALLBACK') -and
    ($readiness.IndexOf('PASS-FIRST') -lt $readiness.IndexOf('SKIP-FALLBACK'))
)
Check 'Win32 IME readiness scans archived and target result names' (
    $readiness -match 'function Get-Win32ImeResultFiles' -and
    $readiness -match 'win32-ime-result-\*\.json' -and
    $readiness.Contains('target\win32-ime\win32-ime-result.json') -and
    $readiness.Contains('未归档')
)
Check 'Win32 IME readiness validates candidate PID/TID as positive integers' (
    $readiness.Contains("'^\d+$'") -and
    $readiness.Contains('candidateFieldsOk') -and
    $readiness.Contains('candidateField')
)
Check 'Win32 IME readiness prefers embedded timestamps and rejects future evidence' (
    $readiness.Contains('timestampUtc') -and
    $readiness.Contains('generatedAtUtc') -and
    $readiness.Contains('futureSkewDays') -and
    $readiness.Contains('Fresh        = (-not $future)')
)
Check 'Win32 backend cancels TSF composition on same-HWND focus changes' (
    $win32Window -match 'cancel_ime_on_focus_change' -and
    $win32Window -match 'ime_focus_restore_pending' -and
    $win32Window -match 'apply_keyboard_focus_target\(target\)' -and
    $win32Window -match 'invalidate_focus' -and
    $win32Window -notmatch '_focus_cycled' -and
    $win32ImeRs -match 'ImmNotifyIME' -and
    $win32ImeRs -match 'NI_COMPOSITIONSTR' -and
    $win32ImeRs -match 'CPS_CANCEL' -and
    $win32ImeRs -match 'NI_CLOSECANDIDATE'
)
Check 'Win32 backend filters stale IME events by source epoch' (
    $win32Window -match 'ime_event_is_current' -and
    $win32Window -match 'epoch == 0' -and
    (Read-Text 'crates/y901-runtime/src/window.rs') -match 'fn ime_event_is_current'
)
$imeSources = @(
    Get-ChildItem (Join-Path $root 'crates') -Recurse -Filter '*.rs' -File |
        ForEach-Object {
            [System.IO.File]::ReadAllText($_.FullName, [System.Text.UTF8Encoding]::new($false))
        }
) -join "`n"
Check 'IME production paths never log composition or committed text' (
    $imeSources -notmatch 'Y901_IME_TRACE' -and
    $imeSources -notmatch '\[y901-ime\]' -and
    $imeSources -notmatch '(?i)(?:compose|commit|preedit)[^\r\n]{0,80}\{text\}'
)

$safariChecker = Read-Text 'scripts/check-safari-evidence.mjs'
$safariSmoke = Read-Text 'scripts/web-safari-smoke.mjs'
Check 'Safari readiness passes explicit run id and attempt' (
    $readiness -match '--expected-run-id \$safariRunId' -and
    $readiness -match '--expected-run-attempt \$safariRunAttempt' -and
    $readiness -match 'ExpectedRunId' -and
    $readiness -match 'ExpectedRunAttempt'
)
Check 'Safari release checker requires run identity' (
    $safariChecker -match '--expected-run-id is required in --require-release mode' -and
    $safariChecker -match '--expected-run-attempt is required in --require-release mode' -and
    $safariChecker -match 'expectedRunId'
)
Check 'Safari evidence asserts required roles and aria-hidden' (
    $safariChecker -match 'const EXPECTED_ROLES' -and
    $safariChecker -match 'requiredNodes\.\$\{id\}\.role is' -and
    $safariChecker -match 'must not be aria-hidden'
)
Check 'Safari smoke waits for expected roles and visibility' (
    $safariSmoke -match 'function requiredNodesOk' -and
    $safariSmoke -match 'node\.role === EXPECTED_ROLES\[id\]' -and
    $safariSmoke -match "ariaHidden.*'true'"
)
Check 'Safari smoke records real git HEAD and worktree dirty state' (
    $safariSmoke -match 'function readGitProvenance' -and
    $safariSmoke -match 'rev-parse' -and
    $safariSmoke -match 'status.*--porcelain' -and
    $safariSmoke -match 'WORKTREE_DIRTY=0' -and
    $safariSmoke -match 'git\.head'
)
Check 'Safari smoke binds a recursive bundle hash from disk' (
    $safariSmoke -match 'from ''\./bundle-hash\.mjs''' -and
    $safariSmoke -match 'function readBundleProvenance' -and
    $safariSmoke -match 'computeBundleHash' -and
    $safariSmoke -match 'examples/workbench/web'
)
Check 'Safari evidence recomputes bundle hash and rejects dirty git' (
    $safariEvidence -match 'from ''\./bundle-hash\.mjs''' -and
    $safariEvidence -match 'computeBundleHash' -and
    $safariEvidence -match 'does not match source tree' -and
    $safariEvidence -match 'git\.worktreeDirty must be 0' -and
    $safariEvidence -match 'cannot read git HEAD'
)
Check 'NVDA audio evidence records script/NVDA/demo paths' (
    $nvdaAudio -match '"SCRIPT_PATH=\$scriptEvidencePath"' -and
    $nvdaAudio -match '"NVDA_PATH=\$nvdaEvidencePath"' -and
    $nvdaAudio -match '"DEMO_PATH=\$demoEvidencePath"'
)
Check 'NVDA readiness recomputes binary hashes from recorded paths' (
    $readiness -match 'SCRIPT_PATH=' -and
    $readiness -match 'NVDA_PATH=' -and
    $readiness -match 'DEMO_PATH=' -and
    $readiness -match 'ScriptHashMatches' -and
    $readiness -match 'NvdaHashMatches' -and
    $readiness -match 'DemoHashMatches'
)
Check 'Win32 IME evidence records script and executable paths' (
    $win32Ime -match 'scriptPath = \$scriptPath' -and
    $win32Ime -match 'executablePath = \$executablePath'
)
Check 'Win32 IME readiness recomputes script and executable hashes' (
    $readiness -match 'ScriptHashMatches' -and
    $readiness -match 'ExecutableHashMatches' -and
    $readiness -match 'function Test-Win32ImeSkipEvidence'
)
$crossBrowser = Read-Text 'scripts/web-cross-browser.ps1'
$playwright = Read-Text 'scripts/web-playwright-smoke.mjs'
Check 'cross-browser SkipBuild requires an expected bundle hash' (
    $crossBrowser -match 'SkipBuild requires -ExpectedBundleHash' -and
    $crossBrowser -match '--expected-bundle-hash=' -and
    $crossBrowser -match '--bundle-root=' -and
    $crossBrowser -match 'bundle-hashes\.json' -and
    $crossBrowser -match '-SelfTest' -and
    $crossBrowser -match 'bundle binding or runner result is not release-grade'
)
Check 'cross-browser hash recursively covers www runtime files' (
    $crossBrowser -match 'Get-ChildItem -LiteralPath \$www -Recurse -File' -and
    $crossBrowser -match 'System\.Array\]::Sort' -and
    $crossBrowser -match 'y901-bundle-v1' -and
    $crossBrowser -match 'bundle-hash\.mjs'
)
Check 'cross-browser runner recomputes the bundle instead of trusting self-report' (
    $playwright -match 'from ''\./bundle-hash\.mjs''' -and
    $playwright -match 'function bindBundle' -and
    $playwright -match 'computeBundleHash' -and
    $playwright -match 'const bundle = bindBundle' -and
    $playwright -match 'releasePass =' -and
    $playwright -notmatch 'bundle-source' -and
    $playwright -notmatch "'bundle-hash'"
)
Check 'cross-browser runner has bundle negative self-tests' (
    $playwright -match "ARG\.get\('self-test'\) === '1'" -and
    $playwright -match 'stale expected hash after snippet change is rejected' -and
    $playwright -match 'recursive hash covers www pages'
)
$webRunbook = Read-Text 'docs/runbooks/web.md'
Check 'Web runbook cross-browser command names all three browsers' (
    $webRunbook -match 'web-cross-browser\.ps1 -Browsers chromium,firefox,webkit' -and
    $crossBrowser -match "Browsers = 'firefox,webkit'"
)

$ps1WithoutBom = @()
Get-ChildItem (Join-Path $root 'scripts') -Filter '*.ps1' -File | ForEach-Object {
    $bytes = [System.IO.File]::ReadAllBytes($_.FullName)
    $hasBom =
        $bytes.Length -ge 3 -and
        $bytes[0] -eq 0xEF -and
        $bytes[1] -eq 0xBB -and
        $bytes[2] -eq 0xBF
    $hasNonAscii = $false
    foreach ($byte in $bytes) {
        if ($byte -gt 0x7F) {
            $hasNonAscii = $true
            break
        }
    }
    if ($hasNonAscii -and -not $hasBom) {
        $ps1WithoutBom += $_.Name
    }
}
Check 'Non-ASCII PowerShell scripts carry a UTF-8 BOM for Windows PowerShell 5.1' (
    $ps1WithoutBom.Count -eq 0
)

$handoff = Read-Text 'docs/HANDOFF.md'
$status = Read-Text 'docs/STATUS.md'
Check 'HANDOFF no longer says all-targets is out of gate scope' ($handoff -notmatch '不属于 wasm lib/targets 门禁口径')
Check 'STATUS no longer says all-targets is out of gate scope' ($status -notmatch '不属于 wasm lib/targets 门禁口径')
Check 'STATUS no longer claims empty_state uses std::time::Instant' ($status -notmatch 'empty_state[\s\S]{0,120}std::time::Instant')

if ($failures -gt 0) {
    Write-Host "[ci-static] $failures check(s) failed"
    exit 1
}
Write-Host '[ci-static] ok: all static gate contracts'
exit 0
