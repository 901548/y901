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

function Between([string]$text, [string]$start, [string]$end) {
    $i = $text.IndexOf($start, [System.StringComparison]::Ordinal)
    if ($i -lt 0) { return '' }
    $j = $text.IndexOf($end, $i + $start.Length, [System.StringComparison]::Ordinal)
    if ($j -lt 0) { return $text.Substring($i) }
    return $text.Substring($i, $j - $i)
}

$ci = Read-Text '.github/workflows/ci.yml'
$windowsGate = Between $ci '  windows-gate:' '  linux-x11:'
$linuxX11 = Between $ci '  linux-x11:' '  packaging:'
$textShaping = Between $ci '  text-shaping:' '  a11y-bridge:'
$semver = Between $ci '- name: cargo semver-checks' '  wasm-shaping-bundle:'
$zeroC = Between $ci '- name: zero-C guard' '- name:'
$wasmJobStart = $ci.IndexOf('  wasm-shaping-bundle:', [System.StringComparison]::Ordinal)
$wasmJob = if ($wasmJobStart -ge 0) { $ci.Substring($wasmJobStart) } else { '' }

Check 'windows gate runs strict Web smoke' ($windowsGate -match '-WebSmoke')
Check 'windows gate keeps -SkipGpu' ($windowsGate -match '-SkipGpu')
Check 'windows gate allows software WebGL only for the no-GPU runner' (
    $windowsGate -match 'Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL:\s*"?1"?'
)
Check 'windows gate ignores non-verdict trailer lines' (
    $windowsGate -match '\$verdicts = @\(' -and
    $windowsGate -match '\^GATE \(OK\|NOT RELEASABLE\)'
)
Check 'windows gate captures the Write-Host information stream' (
    $windowsGate -match '\*>&1\s*\|\s*Tee-Object'
)
Check 'windows gate installs workspace wasm-bindgen 0.2.129' ($windowsGate -match 'wasm-bindgen-cli@0\.2\.129')
Check 'windows gate installs template wasm-bindgen 0.2.130' ($windowsGate -match 'wasm-bindgen-cli@0\.2\.130')
Check 'windows gate exports WASM_BINDGEN for web-smoke' ($windowsGate -match 'WASM_BINDGEN=')
Check 'windows gate exports template WASM_BINDGEN' ($windowsGate -match 'Y901_TEMPLATE_WASM_BINDGEN=')
Check 'windows gate uploads the full Web smoke log' ($windowsGate -match 'target/web-smoke\.log')
Check 'windows gate verifies both wasm-bindgen versions' (
    $windowsGate -match 'expected wasm-bindgen 0\.2\.129' -and
    $windowsGate -match 'expected wasm-bindgen 0\.2\.130'
)
Check 'windows gate fetches developer-template dependencies' ($windowsGate -match 'cargo fetch --manifest-path templates/y901-app/Cargo\.toml')
Check 'windows gate fetches wasm dependencies' (
    $windowsGate -match 'cargo fetch --target wasm32-unknown-unknown' -and
    $windowsGate -notmatch 'cargo fetch --workspace'
)
Check 'linux gate installs CJK fonts' ($linuxX11 -match 'fonts-noto-cjk')
Check 'linux gate installs EGL/GLES software runtime' (
    $linuxX11 -match 'libegl1' -and
    $linuxX11 -match 'libgles2' -and
    $linuxX11 -match 'libgl1-mesa-dri'
)
Check 'linux gate forces llvmpipe for the no-GPU runner' ($linuxX11 -match 'LIBGL_ALWAYS_SOFTWARE:\s*"1"')
Check 'shaping job installs CJK fonts' ($textShaping -match 'fonts-noto-cjk')

Check 'semver-checks has no check-semver-bump fallback' ($semver -notmatch 'check-semver-bump\.ps1')
Check 'semver-checks compares every published workspace crate' ($semver -notmatch '--exclude\s+y901-a11y')
Check 'semver-checks has explicit audited bootstrap' ($semver -match 'Y901_SEMVER_BOOTSTRAP')
Check 'semver-checks fails when baseline is missing' ($semver -match 'cannot run: no v\* baseline tag' -and $semver -match 'exit 1')
Check 'semver-checks runs the tool directly' ($semver -match 'cargo semver-checks check-release' -and $semver -notmatch 'if cargo semver-checks')
Check 'semver-checks enables pipefail' ($semver -match 'set -euo pipefail')

$webBuild = Read-Text 'scripts/web-build.ps1'
$wasmBudget = Read-Text 'scripts/check-wasm-budgets.ps1'
Check 'CI builds default/a11y/shaping/webgl in one wasm snapshot' (
    $wasmJob -match 'web-build\.ps1 -Profile release -A11y -Shaping -WebGl'
)
Check 'CI independently re-checks all four release bundle budgets' (
    $wasmJob -match 'check-wasm-budgets\.ps1 -RequiredBundle [^\r\n]*default,a11y,shaping,webgl'
)
Check 'web-build exposes the WebGl release bundle' (
    $webBuild -match '\[switch\]\$WebGl' -and
    $webBuild.Contains('www\pkg-webgl')
)
Check 'web-build includes webgl in the release budget set' (
    $webBuild -match '\$requiredBundles \+= ''webgl'''
)
Check 'wasm budget knows every release bundle artifact' (
    $wasmBudget -match '(?m)^\s*a11y\s+= @\{' -and
    $wasmBudget -match '(?m)^\s*shaping\s+= @\{' -and
    $wasmBudget -match '(?m)^\s*webgl\s+= @\{'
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
Check 'gate checks git diff exit code' ($gate -match 'git diff --name-only HEAD[\s\S]{0,240}\$LASTEXITCODE[\s\S]{0,240}Fail')
Check 'gate switches wasm-bindgen for template smoke' ($gate -match 'Y901_TEMPLATE_WASM_BINDGEN')
Check 'gate preserves the full Web smoke output' (
    $gate -match 'Tee-Object\s+-FilePath\s+\$webLog' -and
    $gate -match 'target\\web-smoke\.log'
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
$wslLinux = Read-Text 'scripts/wsl-linux-verify.ps1'
Check 'linux verify tees to ignored target log' (
    $wslLinux -match "\`$liveLogRel = 'target/linux-verify-live\.log'" -and
    $wslLinux -match 'tee \$liveLogRel')
Check 'linux verify archives evidence only after run' (
    $wslLinux -match 'Move-Item -LiteralPath \$liveLogPath -Destination \$logPath -Force')

$readiness = Read-Text 'scripts/check-release-readiness.ps1'
Check 'readiness enforces head-bound numbers' ($readiness -match 'sync-doc-numbers\.ps1.*-RequireHeadBound')
Check 'readiness passes head binding to a11y selector' ($readiness -match '-RequireHeadBinding:\$strictEvidence')
Check 'readiness accepts code-equivalent evidence commits' ($readiness -match 'Get-EvidenceAcceptedHeads')
Check 'gate declares release evidence mode' ($gate -match '\[switch\]\$ReleaseEvidence')
Check 'gate enforces head-bound numbers only in release mode' (
    $gate -match 'if \(\$ReleaseEvidence\)\s*\{\s*\$docNumberArgs \+= ''-RequireHeadBound''' -and
    $gate -match 'if \(\$ReleaseEvidence\)\s*\{\s*''release: HEAD-bound \+ clean tree'''
)
Check 'readiness forwards release evidence mode' (
    $readiness -match 'if \(\$RequireReady -or \$PrePublish\)\s*\{\s*\$gateArgs \+= ''-ReleaseEvidence'''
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
