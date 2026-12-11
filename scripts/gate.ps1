# Unified gate: MSRV + tests(count) + clippy + pixel-hash + docs + audit.
#
# Four ways this gate used to lie, all fixed here:
#   1. audit missing   -> said "skipped" and still printed GATE OK;
#   2. audit DB down   -> reported "found vulnerabilities" (wrong reason) or was silently skipped;
#   3. clippy          -> never checked $LASTEXITCODE, so a compile error could still look clean;
#   4. tests           -> only looked for "test result: ok", so a test that got #[ignore]d just
#                         vanished from the count and the gate stayed green.
#
# Usage:
#   pwsh -File scripts/gate.ps1                 # full gate (use this before a tag)
#   pwsh -File scripts/gate.ps1 -SkipTest       # fast local loop
#   pwsh -File scripts/gate.ps1 -ShapingOnly   # only the Windows shaping matrix
#   pwsh -File scripts/gate.ps1 -SkipAudit      # offline only; NOT a release gate
#   pwsh -File scripts/gate.ps1 -WebSmoke       # include strict Chrome web/template smoke
#   pwsh -File scripts/gate.ps1 -WebPerf        # include enforced 2D/WebGL frame-performance gate
#   pwsh -File scripts/gate.ps1 -A11ySmoke      # include real Win32 native-popup UIA smoke
#   pwsh -File scripts/gate.ps1 -ReleaseEvidence # require HEAD-bound, clean-tree evidence

# -SkipGpu allows the D3D probes to skip when no GPU exists. NOT the default: "did not run" must
# never quietly count as "passed".
param(
    [switch]$SkipTest,
    [switch]$SkipAudit,
    [switch]$SkipGpu,
    [switch]$ShapingOnly,
    [switch]$AllowStaleAudit,
    # 显式加入真实 Chrome Web smoke（禁止 -AllowSkip）与模板生命周期 smoke。
    # 默认不开：本地快速门禁不应强制安装 wasm-bindgen/Chrome；发布前必须显式打开。
    [switch]$WebSmoke,
    # 显式加入 Web 帧性能门禁（2D + WebGL，-Enforce）。默认关闭；需要已有
    # DevTools wasm 产物与系统 Chrome，缺失前置直接 FAIL，不静默 SKIP。
    [switch]$WebPerf,
    # 显式加入 Win32 原生弹层 A11y 真实窗口/UIA smoke。默认不开；无交互桌面时
    # scripts/a11y-smoke.ps1 会明确 SKIP 并 exit 0，避免 headless gate 假红。
    [switch]$A11ySmoke,
    # 发布证据模式：文档数字必须绑定当前 HEAD 且 WORKTREE_DIRTY=0。
    # 默认关闭，避免日常本地开发因尚未重新生成证据而无法跑快速门禁。
    [switch]$ReleaseEvidence,
    # CI / 首次构建没有本地 cargo 缓存时用 -Online：去掉所有 --offline。
    [switch]$Online
)

# 本机默认离线（依赖已在缓存里）。CI 上必须 -Online，否则 cargo 解析不到 registry。
# 子脚本（inventory / hash / sync）也读这个环境变量，一处设置全局生效。
if ($Online) { $script:cargoOffline = @() } else { $script:cargoOffline = @('--offline') }
if ($Online) { $env:Y901_ONLINE = '1' }

# cargo writes progress to stderr; 'Stop' would turn that into a fatal NativeCommandError.
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$baselineTests = Join-Path $root 'docs\evidence\test-baseline.txt'
# 审计是否降级到了缓存指南库（影响最终结论的措辞）
$script:auditStale = $false
# 审计降级痕迹：null = 联网审计；数字 = 用了 N 天前的缓存快照。
# 为什么要暴露到最终结论里：旧版在缓存 ≤7 天时直接打印 GATE OK，
# 从结论上看不出"这次没联网"，发布记录会误以为审计是联网的。
$script:auditCacheDays = $null
# 有多少个 D3D 探针因为没 GPU 而跳过（影响最终结论的措辞）
$script:gpuSkipped = 0
# wasm32 target 缺失时，Web/WASM 整块未验证；必须让最终退出码保持非发布级。
$script:wasmSkipped = $false

function Step($name) { Write-Host "[gate] $name ..." }
function Fail($msg) { Write-Host "[gate] FAIL: $msg"; exit 1 }

function Test-SkipMarkerWritable {
    param([string]$Path)
    try {
        $dir = Split-Path -Parent $Path
        if ($dir -and -not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Force -Path $dir -ErrorAction Stop | Out-Null
        }
        $probe = "$Path.probe"
        [System.IO.File]::WriteAllText($probe, "probe`n", [System.Text.UTF8Encoding]::new($false))
        Remove-Item -LiteralPath $probe -ErrorAction Stop
        if (Test-Path -LiteralPath $Path) {
            Remove-Item -LiteralPath $Path -ErrorAction Stop
        }
        return $true
    } catch {
        Write-Host "[gate] FAIL: skip marker is not writable: $Path ($($_.Exception.Message))"
        return $false
    }
}

function Find-UnbookkeptSkipPrints {
    param([string]$Root)
    $bad = @()
    $crates = Join-Path $Root 'crates'
    if (-not (Test-Path -LiteralPath $crates)) { return @() }
    foreach ($f in (Get-ChildItem $crates -Recurse -Filter '*.rs' -File)) {
        $lines = @([System.IO.File]::ReadAllLines($f.FullName))
        for ($i = 0; $i -lt $lines.Count; $i++) {
            # Catch console-only SKIP paths, not just eprintln!. A println!-only
            # skip is invisible to marker counting and can assert nothing.
            # The category is mandatory: `SKIP[GPU]` is the only category that
            # -SkipGpu may accept; `SKIP[ENV]` is always non-releasable.
            if ($lines[$i] -notmatch '(?:eprintln|println|print|writeln|write)!\s*\([^\r\n]*"(?-i:SKIP)') {
                continue
            }
            if ($lines[$i] -notmatch '(?-i:"SKIP\[(?:GPU|ENV)\])') {
                $bad += ("{0}:{1}" -f $f.FullName.Substring($Root.Length + 1), ($i + 1))
                continue
            }
            $from = [Math]::Max(0, $i - 25)
            $to = [Math]::Min($lines.Count - 1, $i + 25)
            $near = ($lines[$from..$to] -join "`n")
            if ($near -notmatch 'y901-test-skips\.txt') {
                $bad += ("{0}:{1}" -f $f.FullName.Substring($Root.Length + 1), ($i + 1))
            }
        }
    }
    return @($bad)
}

function Get-SkipMarkerSummary {
    param([string]$Path)
    $summary = [pscustomobject]@{
        Total     = 0
        Gpu       = 0
        NonGpu    = 0
        Malformed = @()
    }
    if (-not (Test-Path -LiteralPath $Path)) { return $summary }
    foreach ($raw in [System.IO.File]::ReadAllLines($Path, [System.Text.UTF8Encoding]::new($false))) {
        $line = $raw.Trim()
        if ($line -eq '' -or $line.StartsWith('#')) { continue }
        if ($line -match '^SKIP\[(GPU|ENV)\]:(.*)$') {
            $summary.Total++
            if ($matches[1] -eq 'GPU') { $summary.Gpu++ } else { $summary.NonGpu++ }
        } else {
            $summary.Malformed += $line
        }
    }
    return $summary
}

function Test-Wasm32TargetInstalled {
    param([string]$InstalledOutput)
    return $InstalledOutput -match 'wasm32-unknown-unknown'
}

function Get-GateNotReleasable {
    param(
        [bool]$SkipTest,
        [bool]$SkipAudit,
        [int]$GpuSkipped,
        [bool]$WasmSkipped,
        [string]$WebSmokeNonRelease = ''
    )
    $items = @()
    if ($SkipTest)  { $items += "SKIP TEST" }
    if ($SkipAudit) { $items += "SKIP AUDIT" }
    if ($GpuSkipped -gt 0) { $items += "SKIP GPU: $GpuSkipped tests" }
    if ($WasmSkipped) {
        $items += "SKIP WEB/WASM: wasm32 target not installed; WEB/WASM 未验证"
    }
    if (-not [string]::IsNullOrWhiteSpace($WebSmokeNonRelease)) {
        $items += $WebSmokeNonRelease
    }
    return $items
}

function Get-GateOutcome {
    param(
        [string[]]$NotReleasable,
        [bool]$AuditStale,
        $AuditCacheDays
    )
    if ($NotReleasable.Count -gt 0) {
        return [pscustomobject]@{
            ExitCode = 2
            Message  = "GATE NOT RELEASABLE ($($NotReleasable -join '; '))"
        }
    }
    if ($AuditStale) {
        return [pscustomobject]@{
            ExitCode = 0
            Message  = "GATE OK (DEV: STALE AUDIT)"
        }
    }
    if ($null -ne $AuditCacheDays) {
        return [pscustomobject]@{
            ExitCode = 0
            Message  = ("GATE OK (CACHED DB {0:N1}d; offline audit)" -f $AuditCacheDays)
        }
    }
    return [pscustomobject]@{
        ExitCode = 0
        Message  = "GATE OK"
    }
}

function Test-CiGateExit2Allowed {
    param(
        [int]$ExitCode,
        [string]$Output
    )
    if ($ExitCode -ne 2) { return $false }
    $lines = @(
        ($Output -split "`r?`n") |
            ForEach-Object { $_.Trim() } |
            Where-Object { $_ -ne '' }
    )
    $finalLine = if ($lines.Count -gt 0) { $lines[$lines.Count - 1] } else { '' }
    # CI may downgrade exactly two environment-only limits: the no-GPU runner
    # and an explicitly allowed software-WebGL runner. Every other
    # "not releasable" reason remains a CI failure, and both still block release.
    return $finalLine -match '^GATE NOT RELEASABLE \(SKIP GPU: [1-9][0-9]* tests(?:; SOFTWARE WEBGL: Web smoke non-release)?\)$'
}

function Get-TestBaselineMismatch {
    param(
        [int]$TestBaseline,
        [int]$NumbersBaseline
    )
    if ($TestBaseline -ne $NumbersBaseline) {
        return "test-baseline.txt=$TestBaseline but numbers.txt baseline=$NumbersBaseline; regenerate numbers/docs after the test tree is frozen"
    }
    return ''
}

# 没有测试图、没有 running/test result，或 passed=0，都不能被当成门禁通过。
# 这里显式校验每个 shaping target；ignored 可以存在，但必须有真实 passed。
function Assert-TestRan($name, $out) {
    $runningMatches = [regex]::Matches($out, '(?m)^\s*running (\d+) tests?\s*$')
    $resultMatches = [regex]::Matches($out, '(?m)^\s*test result: ok\. (\d+) passed; (\d+) failed(?:; (\d+) ignored)?')
    if ($runningMatches.Count -eq 0 -or $resultMatches.Count -eq 0) {
        Fail "$name did not produce a clear running/test-result line; refusing to treat an unobserved test graph as success"
    }

    $running = 0
    foreach ($m in $runningMatches) { $running += [int]$m.Groups[1].Value }

    $passed = 0
    $ignored = 0
    foreach ($m in $resultMatches) {
        $passed += [int]$m.Groups[1].Value
        if ($m.Groups[3].Success) { $ignored += [int]$m.Groups[3].Value }
    }

    if ($running -le 0) {
        Fail "$name reported running 0 tests; a 0-test target is not a pass"
    }
    if ($passed -le 0) {
        Fail "$name reported passed=0 (running=$running ignored=$ignored); every shaping target must execute at least one assertion"
    }
    Write-Host "[gate] ok: $name running=$running passed=$passed ignored=$ignored"
}

function Invoke-ShapingGate {
    # 默认 workspace 不启用 shaping；这一步显式编译并运行 Windows 的
    # shaped 控件矩阵。所有命令都输出到控制台，便于 gate 日志留证。
    $skipLog = Join-Path ([System.IO.Path]::GetTempPath()) 'y901-test-skips.txt'
    if (-not (Test-SkipMarkerWritable $skipLog)) {
        Fail "skip marker cannot be created/removed; a SKIP would be invisible to the gate"
    }

    Step "shaping feature check (Win32 all targets)"
    $checkOut = & cargo check -p y901-backend-win32 --features shaping --all-targets @script:cargoOffline 2>&1 | Out-String
    $checkCode = $LASTEXITCODE
    $checkOut | Out-Host
    if ($checkCode -ne 0) {
        Fail "shaping feature check failed (exit $checkCode)"
    }

    Step "shaping Win32 unit tests"
    $unitOut = & cargo test -p y901-backend-win32 --features shaping --lib @script:cargoOffline 2>&1 | Out-String
    $unitCode = $LASTEXITCODE
    $unitOut | Out-Host
    if ($unitCode -ne 0) {
        Fail "shaping Win32 unit tests failed (exit $unitCode)"
    }
    Assert-TestRan "y901-backend-win32 --lib (shaping)" $unitOut

    # 分开跑每个 target：cargo 的合并输出不方便证明“某一个 target 不是 0 tests”。
    $shellTargets = @('text_m1_matrix', 'shaped_text_label', 'shaped_text_input', 'shaped_text_area')
    foreach ($target in $shellTargets) {
        Step "shaping shell integration ($target)"
        $shellArgs = @(
            'test',
            '-p', 'y901-shell',
            '--features', 'shaping',
            '--test', $target
        ) + $script:cargoOffline
        $shellOut = & cargo @shellArgs 2>&1 | Out-String
        $shellCode = $LASTEXITCODE
        $shellOut | Out-Host
        if ($shellCode -ne 0) {
            Fail "shaped shell target '$target' failed (exit $shellCode)"
        }
        Assert-TestRan $target $shellOut
    }

    Step "shaping widgets bidi controls (shaped_bidi_controls)"
    $bidiOut = & cargo test -p y901-widgets --test shaped_bidi_controls --features shaping @script:cargoOffline 2>&1 | Out-String
    $bidiCode = $LASTEXITCODE
    $bidiOut | Out-Host
    if ($bidiCode -ne 0) {
        Fail "shaped widgets bidi controls failed (exit $bidiCode)"
    }
    Assert-TestRan "shaped_bidi_controls" $bidiOut

    Step "shaping Win32 forced-soft fallback (first frame)"
    $softOut = & cargo test -p y901-backend-win32 --features shaping --test forced_soft_fallback @script:cargoOffline 2>&1 | Out-String
    $softCode = $LASTEXITCODE
    $softOut | Out-Host
    if ($softCode -ne 0) {
        Fail "forced-soft fallback test failed (exit $softCode)"
    }
    Assert-TestRan "forced_soft_fallback" $softOut

    if ($SkipGpu) {
        # D3D11 控件需要真实设备和窗口。跳过也是“未执行断言”，必须给最终
        # 结论打上 SKIP GPU，不能静默当成通过。
        $script:gpuSkipped += 1
        Write-Host "[gate] SKIP[GPU]: shaped_d3d (GPU/D3D11 window probe) because -SkipGpu was supplied"
    } else {
        $beforeD3dSkips = 0
        if (Test-Path $skipLog) {
            $beforeD3dSkips = @(
                Get-Content $skipLog |
                    Where-Object { $_.Trim().StartsWith('SKIP[GPU]: shaped_d3d ') }
            ).Count
        }

        Step "shaping Win32 D3D pixel probe (shaped_d3d)"
        $d3dOut = & cargo test -p y901-backend-win32 --features shaping --test shaped_d3d @script:cargoOffline 2>&1 | Out-String
        $d3dCode = $LASTEXITCODE
        $d3dOut | Out-Host
        if ($d3dCode -ne 0) {
            Fail "shaped D3D pixel probe failed (exit $d3dCode)"
        }
        Assert-TestRan "shaped_d3d" $d3dOut

        $afterD3dSkips = 0
        if (Test-Path $skipLog) {
            $afterD3dSkips = @(
                Get-Content $skipLog |
                    Where-Object { $_.Trim().StartsWith('SKIP[GPU]: shaped_d3d ') }
            ).Count
        }
        if ($afterD3dSkips -gt $beforeD3dSkips) {
            Fail "shaped D3D pixel probe wrote a SKIP marker; re-run on a D3D11 machine or pass -SkipGpu explicitly"
        }
    }

    if ($SkipGpu) {
        Write-Host "[gate] ok: shaping check, Win32 unit/forced-soft, shell/widgets shaped matrix pass; shaped_d3d skipped by -SkipGpu"
    } else {
        Write-Host "[gate] ok: shaping check, Win32 unit/forced-soft/D3D, shell/widgets shaped matrix pass"
    }
    $shapingSkips = Get-SkipMarkerSummary -Path $skipLog
    if ($shapingSkips.Malformed.Count -gt 0) {
        Fail "shaping gate wrote unclassified SKIP markers: $($shapingSkips.Malformed -join ' | ')"
    }
    if ($shapingSkips.NonGpu -gt 0) {
        Fail "shaping gate wrote $($shapingSkips.NonGpu) SKIP[ENV] marker(s); environment/font skips are not allowed"
    }
    if ($shapingSkips.Gpu -gt 0 -and -not $SkipGpu) {
        Fail "shaping gate wrote $($shapingSkips.Gpu) GPU SKIP marker(s); re-run on a D3D machine"
    }
}

# ---------------------------------------------------------------- 1. MSRV
Step "MSRV (rustc >= 1.92)"
$ver = (& rustc --version) -join ' '
if ($ver -notmatch 'rustc 1\.(9[2-9]|[1-9][0-9]{2})') { Fail $ver }
Write-Host "[gate] ok: $ver"

# ---------------------------------------------------------------- 1b. fmt (fast fail)
# 为何放在测试之前：格式检查约 1s，先跑能尽早失败，
# 不浪费后面几分钟的测试与审计。
Step "cargo fmt --all -- --check"
& cargo fmt --all -- --check 2>&1 | Out-Host
if ($LASTEXITCODE -ne 0) { Fail "格式检查失败：请运行 cargo fmt --all" }
Write-Host "[gate] ok: fmt clean"

# ---------------------------------------------------------------- 1c. script encoding
# 为什么要有这一步：本仓库的脚本都含中文注释，而 `powershell`（Windows PowerShell 5.1）
# 对**没有 BOM 的 UTF-8** 会按 ANSI/GBK 解码 —— 中文注释会"吃掉"后面的 ASCII 字符，
# 报出与真实原因毫无关系的语法错误（实测：编辑脚本时 BOM 被去掉，gate 直接
# `Missing expression after ','` 崩在第 21 行的 param 块）。这类失败极难自诊，
# 所以在门禁里直接判死，并给出怎么修。
Step "PowerShell script encoding (non-ASCII scripts need a UTF-8 BOM)"
$badEnc = @()
foreach ($f in (Get-ChildItem (Join-Path $PSScriptRoot '*.ps1') -File)) {
    $b = [System.IO.File]::ReadAllBytes($f.FullName)
    $hasBom = ($b.Length -ge 3 -and $b[0] -eq 0xEF -and $b[1] -eq 0xBB -and $b[2] -eq 0xBF)
    if ($hasBom) { continue }
    foreach ($x in $b) { if ($x -gt 0x7F) { $badEnc += $f.Name; break } }
}
if ($badEnc.Count -gt 0) {
    Write-Host ("带非 ASCII 但没有 BOM：" + ($badEnc -join ', '))
    Write-Host "修法：用 UTF-8 with BOM 重新保存（[System.Text.UTF8Encoding]::new(\$true)），不要用无 BOM 的 UTF-8。"
    Fail "$($badEnc.Count) 个脚本缺少 UTF-8 BOM，Windows PowerShell 5.1 会按 ANSI 解码并解析失败"
}
Write-Host "[gate] ok: script encodings safe"

# shaping-only 用于快速验证 M1 控件矩阵；仍先跑 fmt/encoding，但不触发全量
# workspace、clippy、hash、wasm、docs 或 audit。
if ($ShapingOnly) {
    Invoke-ShapingGate
    if ($script:gpuSkipped -gt 0) {
        Write-Host "GATE SHAPING NOT RELEASABLE (SKIP GPU: $($script:gpuSkipped) tests)"
        exit 2
    }
    Write-Host "GATE SHAPING OK (not a full release gate)"
    exit 0
}

# ---------------------------------------------------------------- 2. tests (count against baseline)
if (-not $SkipTest) {
    Step "cargo test --workspace (count must not drop below baseline)"
    if (-not (Test-Path $baselineTests)) {
        Fail "test baseline missing: $baselineTests"
    }
    # 基线文件允许写注释（`#` 开头）：取第一个非注释、非空行作为数字。
    #
    # **必须显式按 UTF-8 读**（与 sync-doc-numbers.ps1 对 linux-numbers.txt 的处理一致）：
    # PowerShell 5.1 的 `Get-Content` 默认按 ANSI（本机 GBK）解码，文件里的中文注释一旦
    # 走到"尾字节 + 换行"的歧义组合，就会把**下一行粘进注释**——实测把末尾的
    # `1295` 粘成 `…。1295` 之后被当成注释行，于是报 "test baseline has no number"。
    $baselineLines = [System.IO.File]::ReadAllLines($baselineTests, [System.Text.UTF8Encoding]::new($false))
    $baselineLine = ($baselineLines | Where-Object { $_.Trim() -ne '' -and -not $_.Trim().StartsWith('#') } | Select-Object -First 1)
    if (-not $baselineLine) { Fail "test baseline has no number: $baselineTests" }
    $expected = [int]$baselineLine.Trim()
    $numbersPath = Join-Path $root 'docs\evidence\numbers.txt'
    if (-not (Test-Path $numbersPath)) { Fail "numbers.txt missing: $numbersPath" }
    $numbersLines = [System.IO.File]::ReadAllLines($numbersPath, [System.Text.UTF8Encoding]::new($false))
    $numbersBaselineLine = @($numbersLines | Where-Object { $_.Trim() -match '^baseline\s*=' } | Select-Object -First 1)
    if ($numbersBaselineLine.Count -eq 0) { Fail "numbers.txt has no baseline= line" }
    $numbersBaselineMatch = [regex]::Match($numbersBaselineLine[0], '^\s*baseline\s*=\s*(\d+)\s*$')
    if (-not $numbersBaselineMatch.Success) { Fail "numbers.txt baseline= line is malformed" }
    $numbersBaseline = [int]$numbersBaselineMatch.Groups[1].Value
    $baselineMismatch = Get-TestBaselineMismatch -TestBaseline $expected -NumbersBaseline $numbersBaseline
    if ($baselineMismatch) { Fail $baselineMismatch }
    $skipLog = Join-Path ([System.IO.Path]::GetTempPath()) 'y901-test-skips.txt'
    if (-not (Test-SkipMarkerWritable $skipLog)) {
        Fail "skip marker cannot be created/removed; a SKIP would be invisible to the gate"
    }
    # --no-fail-fast：不得因一条失败就停调度后续二进制，否则 passed 数会变成“半截值”
    # （曾出现 passed=335 而实际应为 746），且只能看到第一个失败。
    $testArgs = @('test', '--workspace', '--no-fail-fast') + $cargoOffline
    $testOut = & cargo @testArgs 2>&1 | Out-String
    $testCode = $LASTEXITCODE
    # 保存完整输出：否则失败用例名丢掉，下次只能重跑猜。
    $testOut | Out-File -FilePath (Join-Path $root 'target\gate-test.log') -Encoding utf8
    if ($testCode -ne 0) {
        Write-Host $testOut
        Fail "cargo test --workspace exited $testCode"
    }
    $skipSummary = Get-SkipMarkerSummary -Path $skipLog

    if ($testOut -match 'error\[E\d+\]' -or $testOut -match 'could not compile') {
        Write-Host $testOut
        Fail "workspace does not compile"
    }
    $passed = 0
    $failed = 0
    foreach ($m in [regex]::Matches($testOut, 'test result: \w+\. (\d+) passed; (\d+) failed')) {
        $passed += [int]$m.Groups[1].Value
        $failed += [int]$m.Groups[2].Value
    }
    Write-Host "[gate] passed=$passed failed=$failed baseline=$expected"
    if ($failed -gt 0) { Fail "$failed test(s) failed" }
    if ($passed -lt $expected) {
        Fail "test count dropped: expected >= $expected, got $passed (a test was removed or #[ignore]d)"
    }

    if ($skipSummary.Malformed.Count -gt 0) {
        Fail "unclassified SKIP marker(s) found; every skip must use SKIP[GPU] or SKIP[ENV]: $($skipSummary.Malformed -join ' | ')"
    }
    if ($skipSummary.NonGpu -gt 0) {
        Fail "$($skipSummary.NonGpu) non-GPU SKIP marker(s) found; -SkipGpu only permits SKIP[GPU] (environment/font skips must fail the release gate)"
    }
    if ($skipSummary.Gpu -gt 0) {
        if (-not $SkipGpu) {
            Fail "$($skipSummary.Gpu) GPU test(s) were SKIPPED (D3D device missing). Re-run on a GPU machine, or pass -SkipGpu to allow only SKIP[GPU]."
        }
        $script:gpuSkipped = $skipSummary.Gpu
        Write-Host "[gate] WARNING: $($skipSummary.Gpu) GPU test(s) SKIPPED (-SkipGpu): they asserted nothing this run"
    }
    Write-Host "[gate] ok: $passed tests (>= baseline $expected), 0 failed"
}
else {
    Write-Host "[gate] skipped: cargo test (-SkipTest)"
}

# ---------------------------------------------------------------- 3. clippy (exit code FIRST, then count)
Step "test inventory fingerprint (per-binary test names)"
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-test-inventory.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) { Fail "test inventory mismatch (see [inv] lines above)" }
Write-Host "[gate] ok: test inventory matches"

# ---------------------------------------------------------------- 2b. SKIP 留痕（静态检查）
# 为什么必须有这一步：GPU 用例在没有设备时会"留痕跳过"，约定是**两件事**——
# 打印 `SKIP[GPU]:` / `SKIP[ENV]:` 到 stderr，并写进 `%TEMP%\y901-test-skips.txt`
# （门禁删文件→跑测试→数行数）。无类别 `SKIP:` 不再被接受。
# 问题在于 `cargo test` 默认**捕获**输出，门禁只能看到失败用例的 stderr，所以"只打印
# 不写文件"的跳过是**完全不可见**的：它被算进 passed，实际一个断言都没执行。
# 实测 5 处跳过点里有 1 处（`window.rs` 的 sync 断言）就漏了文件写入。
# 这里做静态检查：每个 printing SKIP 的位置附近必须出现文件路径。
Step "SKIP bookkeeping (every 'SKIP[GPU]/SKIP[ENV]' print must also write the marker file)"
$skipBad = @(Find-UnbookkeptSkipPrints -Root $root)
if ($skipBad.Count -gt 0) {
    Write-Host ("打印 SKIP 但没有写标记文件：" + ($skipBad -join ', '))
    Fail "SKIP 未留痕：这些测试在没有 GPU 等条件下会静默通过（门禁看不见），请改写成同时写 y901-test-skips.txt"
}
Write-Host "[gate] ok: every SKIP print also records the marker file"

# 这些自测只读脚本/注入字符串，不跑 cargo；但它们必须每次门禁都执行，
# 否则“守卫脚本本身”再次退化时没有任何东西会变红。
Step "release-gate guardrail self-tests"
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-gate-release-output.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "gate output self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-web-smoke-online.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "Web smoke online/offline static self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-wasm-budgets.ps1') -SelfTest | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "wasm bundle budget self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-doc-truth.ps1') -SelfTest | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "documentation truth self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-gate-p1-audit2.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "gate guardrail fault-injection self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-evidence-provenance.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "evidence provenance self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'hash-gate.ps1') -SelfTest | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "hash gate self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-release-readiness-a11y.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "release-readiness a11y evidence self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-semver-no-tag.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "semver no-tag self-test failed"
}
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-ci-static-guards.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "CI static guard self-test failed"
}
Write-Host "[gate] ok: gate guardrails self-tested"

# ---------------------------------------------------------------- 3b. 文档相对链接
# 为什么要有：`.md` 里的相对链接是用户第一手入口，断链在 GitHub 上就是 404，
# 而任何测试都不会发现。实测 README.zh-CN.md 的 12 条 "docs/xxx" 链接 href 全写成了
# 裸文件名（少了 `docs/` 前缀）—— 整段文档索引全是死链，长期没人发现。
Step "markdown relative links resolve (no 404s in the docs index)"
$mdBad = @()
$mdFiles = Get-ChildItem (Join-Path $root '*.md'), (Join-Path $root 'docs'), (Join-Path $root 'crates'), (Join-Path $root 'examples'), (Join-Path $root 'templates') -Recurse -Filter '*.md' -File -ErrorAction SilentlyContinue
# wasm-bindgen writes a README into generated `web/pkg*` directories. Those
# directories are gitignored build output and their package-relative links must
# not be validated as repository documentation.
$mdFiles = @($mdFiles | Where-Object {
    $_.FullName -notmatch '[\\/]target[\\/]' -and
    $_.FullName -notmatch '[\\/]web[\\/]pkg(?:-[^\\/]+)?[\\/]'
})
foreach ($f in $mdFiles) {
    $txt = [System.IO.File]::ReadAllText($f.FullName)
    foreach ($m in [regex]::Matches($txt, '\]\(([^)#]+?)(#[^)]*)?\)')) {
        $link = $m.Groups[1].Value
        if ($link -match '^(https?:|mailto:|#)') { continue }
        if (-not (Test-Path (Join-Path $f.DirectoryName $link))) {
            $mdBad += ("{0} -> {1}" -f $f.FullName.Substring($root.Length + 1), $link)
        }
    }
}
if ($mdBad.Count -gt 0) {
    ($mdBad | Select-Object -First 15) | ForEach-Object { Write-Host "  broken: $_" }
    Fail "$($mdBad.Count) markdown link(s) point at files that do not exist"
}
Write-Host "[gate] ok: markdown links resolve"

# ---------------------------------------------------------------- 3c. crate README 外链
# crates.io 会按 crate 包根目录重写 README 里的相对链接。本仓库 12 个 crate 共用根
# README，但发布后 `README.zh-CN.md` 会变成
# `github.com/901548/y901/blob/HEAD/crates/<crate>/README.zh-CN.md` —— 404。
# 因此 crate README 中指向仓库文件的链接必须写绝对 GitHub URL。
Step "crate README links are absolute (crates.io rebases relative links)"
$readmeBad = @()
foreach ($name in @('README.md', 'README.zh-CN.md')) {
    $path = Join-Path $root $name
    $txt = [System.IO.File]::ReadAllText($path)
    foreach ($m in [regex]::Matches($txt, '\]\(([^)]+?)\)')) {
        $link = $m.Groups[1].Value
        if ($link -match '^(https?:|mailto:|#)') { continue }
        $readmeBad += ("{0} -> {1}" -f $name, $link)
    }
}
if ($readmeBad.Count -gt 0) {
    ($readmeBad | Select-Object -First 15) | ForEach-Object { Write-Host "  relative: $_" }
    Fail "crate README contains relative links; crates.io will rebase them under crates/<crate>/ and return 404"
}
Write-Host "[gate] ok: crate README links are absolute"

Step "cargo clippy (exit code must be 0 AND warnings must be 0)"
$clippyArgs = @('clippy', '--workspace', '--all-targets', '--message-format=json') + $cargoOffline
$clippyJson = & cargo @clippyArgs 2>&1 | Out-String
$clippyCode = $LASTEXITCODE
if ($clippyCode -ne 0) {
    Write-Host $clippyJson
    Fail "clippy exited $clippyCode (compile error or lint denied)"
}
$warnCount = ([regex]::Matches($clippyJson, '"level":"warning"')).Count
if ($warnCount -gt 0) {
    ($clippyJson -split "`n" | Select-String '"level":"warning"' | Select-Object -First 5) | ForEach-Object { Write-Host $_ }
    Fail "clippy reported $warnCount warnings"
}
Write-Host "[gate] ok: exit 0, 0 warnings"

# ---------------------------------------------------------------- 3c. reference app
#
# `examples/workbench` 是独立 Cargo 工程，不进入根 workspace 的
# `cargo test --workspace` / `cargo clippy --workspace`。如果只在 CI 里单独
# 编译，它就不会保护“公开 API 还能不能组合成应用”这条发布契约。
Step "workbench reference app (independent manifest: fmt / tests / clippy)"
$workbenchManifest = Join-Path $root 'examples\workbench\Cargo.toml'
$workbenchTarget = Join-Path $root 'target\workbench-gate'
if (-not (Test-Path -LiteralPath $workbenchManifest)) {
    Fail "workbench manifest missing: $workbenchManifest"
}
$workbenchFmt = & cargo fmt --manifest-path $workbenchManifest --check 2>&1 | Out-String
if ($LASTEXITCODE -ne 0) {
    Write-Host $workbenchFmt
    Fail "workbench fmt check failed"
}
# 独立 manifest 必须用独立 target：与主 workspace 共用 target 时，两个依赖图会
# 产出多个 y901-runtime rlib，rustc 可能把 y901 与 y901-shell 的实例混用
# （E0308: two different versions of crate y901_runtime）。CI 的 Linux 步骤
# 已经隔离 target，这里补上 Windows 门禁的同口径。
$workbenchTests = & cargo test --manifest-path $workbenchManifest --locked --target-dir $workbenchTarget @script:cargoOffline 2>&1 | Out-String
$workbenchTestCode = $LASTEXITCODE
if ($workbenchTestCode -ne 0) {
    Write-Host $workbenchTests
    Fail "workbench tests exited $workbenchTestCode"
}
Assert-TestRan "workbench" $workbenchTests
$workbenchClippy = & cargo clippy --manifest-path $workbenchManifest --all-targets --target-dir $workbenchTarget @script:cargoOffline -- -D warnings 2>&1 | Out-String
if ($LASTEXITCODE -ne 0) {
    Write-Host $workbenchClippy
    Fail "workbench clippy failed (public-API reference app must stay warning-free)"
}
Write-Host "[gate] ok: workbench fmt / tests / clippy"

# ---------------------------------------------------------------- 3d. shaping feature
#
# 默认 workspace 门禁不启用 `shaping`；如果只靠 Linux/Web job，Windows 的
# 自研字形引擎 / D3D11 shaped 布局会长期处于“没编译过”的状态。这里显式
# 编译并跑控件矩阵、forced-soft 和 D3D 像素探针，避免 0 tests 被当成通过。
Invoke-ShapingGate

# ---------------------------------------------------------------- 4. pixel hash (committed baseline)
Step "pixel hash gate (baseline is committed; missing baseline is a failure)"
$hashGateArgs = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'hash-gate.ps1'))
if ($SkipGpu) { $hashGateArgs += '-AllowNoGpu' }
& powershell @hashGateArgs | Out-Host
$hashCode = $LASTEXITCODE
# 整页像素基线（软光栅器，**不需要 GPU**）：示例应用 app_demo 的端到端视觉回归。
# 与上面的 font_3c_pixels 互补：那个守字形光栅化，这个守"整页布局 + 主题 + 控件绘制"。
Step "end-to-end app pixel baseline (soft rasteriser; no GPU needed)"
$appPixOut = & cargo test -p y901-shell --test app_demo_pixels @script:cargoOffline 2>&1 | Out-String
$appPixCode = $LASTEXITCODE
if ($appPixCode -ne 0) {
    Write-Host $appPixOut
    Fail "end-to-end app pixel baseline failed (docs/evidence/app-hash-baseline.txt)"
} else {
    Assert-TestRan "app_demo_pixels" $appPixOut
    Write-Host "[gate] ok: end-to-end app pixel baseline"
}
if ($hashCode -ne 0) {
    Fail "hash gate exit $hashCode (1 = render regression, 2 = client area changed, 3 = baseline missing)"
}
Write-Host "[gate] ok: hash matches committed baseline"


# ------------------------------------------------- 4c. wasm32 (Tier 3: Web/WASM)
#
# 为什么单独一步：Web 是三级平台之一，但**从来没有被任何门禁构建过** ——
# 默认 `cargo check --workspace` 只编译宿主 target，wasm 代码一行都不参与。
# 现在检查整个 workspace 的 `--all-targets`：平台独占 crate 已做 target-gate
# （win32 是 `#![cfg(windows)]`，x11 模块是 `cfg(unix)`），不会把桌面依赖拖进
# wasm；旧的“只查 y901 / y901-shell”口径会漏掉 examples/tests 的 native-only API。
Step "wasm32 workspace --all-targets check (platform crates are target-gated)"
# 目标没装时**明确跳过并写标记文件**（仓库的 SKIP 约定）：本地开发机不该被"没装 target"卡死，
# 但 CI 必须真的跑到它 —— `.github/workflows/ci.yml` 的 Windows gate job 已装 wasm32 target。
$wasmTargetInstalled = Test-Wasm32TargetInstalled ((& rustup target list --installed 2>$null | Out-String))
if (-not $wasmTargetInstalled) {
    $script:wasmSkipped = $true
    Write-Host "[gate] SKIP[ENV]: WEB/WASM 未验证 - wasm32 target not installed (rustup target add wasm32-unknown-unknown)"
    "SKIP[ENV]: WEB/WASM 未验证 - wasm32 target not installed (rustup target add wasm32-unknown-unknown)" |
        Tee-Object -FilePath (Join-Path $env:TEMP 'y901-gate-skips.txt') -Append | Out-Host
} else {
    # --all-targets 会连 examples / benches / tests 一起编译。只查 lib 会绕过
    # desktop example 里的 std API（例如 std::time::Instant）与 web-time 不兼容，
    # 让“Web tier 可构建”在门禁上假绿。
    $wasmAllOut = & cargo check --workspace --target wasm32-unknown-unknown --all-targets @script:cargoOffline 2>&1 | Out-String
    $wasmAllCode = $LASTEXITCODE
    if ($wasmAllCode -ne 0) {
        Write-Host $wasmAllOut
        Fail "wasm32 workspace --all-targets check failed (exit $wasmAllCode): examples/tests contain native-only APIs"
    }
    Write-Host "[gate] ok: wasm32 workspace --all-targets check"

    # 参考应用自带 workspace，不在上面的 `--workspace` 口径里；单独验证
    # 公开 API 在 wasm32 上仍能构建 Web 单窗口路径。
    $workbenchWasm = & cargo check --manifest-path $workbenchManifest --target wasm32-unknown-unknown --target-dir $workbenchTarget @script:cargoOffline 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        Write-Host $workbenchWasm
        Fail "workbench wasm32 check failed (public-API Web fallback no longer builds)"
    }
    Write-Host "[gate] ok: workbench wasm32 check"

    # 发布证据模式额外构建 Workbench 的真实 release Web 包。debug smoke
    # (`workbench-web-smoke.ps1`) 约 4.6 MB，不能代替发布体积检查；这里使用
    # 独立 manifest 的 workbench lock、release + a11y 与独立预算。
    if ($ReleaseEvidence) {
        Step "Workbench release Web bundle budget"
        $workbenchWebArgs = @(
            '-NoProfile',
            '-File',
            (Join-Path $PSScriptRoot 'workbench-web-build.ps1')
        )
        if ($Online) { $workbenchWebArgs += '-Online' }
        $savedWorkbenchTarget = $env:CARGO_TARGET_DIR
        try {
            $env:CARGO_TARGET_DIR = Join-Path $root 'target\workbench-web-release'
            $workbenchWebOut = & powershell @workbenchWebArgs 2>&1 | Out-String
            $workbenchWebCode = $LASTEXITCODE
        } finally {
            $env:CARGO_TARGET_DIR = $savedWorkbenchTarget
        }
        if ($workbenchWebCode -ne 0) {
            Write-Host $workbenchWebOut
            Fail "Workbench release Web bundle build/budget failed (exit $workbenchWebCode)"
        }
        if ($workbenchWebOut -notmatch '\[workbench-web\] PASS') {
            Write-Host $workbenchWebOut
            Fail "Workbench release Web bundle did not print its PASS marker"
        }
        Write-Host "[gate] ok: Workbench release Web bundle budget"
    }

    # 覆盖"用户直接依赖的两个 crate"的 wasm 编译（伞 crate + shell），而不只是 backend-web：
    # 这样一旦有人往 y901 / y901-shell 的库代码里加了 std::fs 这类 wasm 不可用 API，门禁立刻红。
    $wasmOut = & cargo check -p y901 -p y901-shell -p y901-backend-web --target wasm32-unknown-unknown @script:cargoOffline 2>&1 | Out-String
    $wasmCode = $LASTEXITCODE
    if ($wasmCode -ne 0) {
        Write-Host $wasmOut
        Fail "wasm32 check failed (exit $wasmCode): the Web tier no longer builds"
    }
    # 测试代码也要能在 wasm 下编译（`--no-run`：只编不跑）。
    # 为什么单独一条：`cargo check` 覆盖的是 lib，**测试代码在 `--tests` 里**，
    # 一个只在测试里用的 API 变化不会让 check 红，却会让 wasm 侧的测试编译失败。
    $wasmTestOut = & cargo test -p y901-backend-web --target wasm32-unknown-unknown --no-run @script:cargoOffline 2>&1 | Out-String
    $wasmTestCode = $LASTEXITCODE
    if ($wasmTestCode -ne 0) {
        Write-Host $wasmTestOut
        Fail "wasm32 test-compile failed (exit $wasmTestCode): the Web tier test code no longer builds"
    }
    Write-Host "[gate] ok: wasm32 test code compiles (backend-web --tests --no-run)"

    # **Web 产物体积预算**（Tier 3 的质量指标：浏览器要下载它）。
    # 基线见 docs/evidence/wasm-size-budget.txt（release cdylib 的 .wasm 字节数）。
    # 为什么用预算而不是精确值：不同 rustc/依赖小版本会让体积浮动几个百分点，
    # 但"十倍膨胀"（例如误把 debug 符号带进来、或引入大依赖）必须被挡住。
    $sizeFile = Join-Path $root 'docs\evidence\wasm-size-budget.txt'
    $wasmRel = Join-Path $root 'target\wasm32-unknown-unknown\release\y901_backend_web.wasm'
    $buildOut = & cargo build -p y901-backend-web --release --target wasm32-unknown-unknown @script:cargoOffline 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        Write-Host $buildOut
        Fail "wasm32 release build failed: cannot check the Web artefact budget"
    }
    if (-not (Test-Path $wasmRel)) { Fail "wasm32 release artefact missing: $wasmRel" }
    $wasmBytes = (Get-Item $wasmRel).Length
    if (-not (Test-Path $sizeFile)) { Fail "wasm size budget file missing: $sizeFile" }
    $budgetText = Get-Content $sizeFile -Raw
    $budget = [int]([regex]::Match($budgetText, 'budget=(\d+)').Groups[1].Value)
    $baselineBytes = [int]([regex]::Match($budgetText, 'baseline=(\d+)').Groups[1].Value)
    if ($budget -le 0 -or $baselineBytes -le 0) { Fail "wasm size budget file malformed: $sizeFile" }
    if ($wasmBytes -gt $budget) {
        Fail ("wasm release artefact {0:N0} B exceeds the {1:N0} B budget (baseline {2:N0} B); see docs/WASM.md" -f $wasmBytes, $budget, $baselineBytes)
    }
    Write-Host ("[gate] ok: wasm release artefact {0:N0} B (budget {1:N0} B, baseline {2:N0} B)" -f $wasmBytes, $budget, $baselineBytes)
}

# ---------------------------------------------------------------- 4d. strict Web smoke (opt-in, release)
$webSmokeNonRelease = ''
if ($WebSmoke) {
    Step "strict Web smoke numeric type self-test"
    $webSelfArgs = @(
        '-NoProfile', '-File', (Join-Path $PSScriptRoot 'web-smoke.ps1'), '-SelfTest'
    )
    & powershell @webSelfArgs | Out-Host
    if ($LASTEXITCODE -ne 0) {
        Fail "web-smoke numeric type self-test failed"
    }

    Step "strict Web smoke (real Chrome; -AllowSkip forbidden)"
    $webArgs = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'web-smoke.ps1'))
    if ($Online) { $webArgs += '-Online' }
    $webLog = Join-Path $root 'target\web-smoke.log'
    $webOut = & powershell @webArgs 2>&1 |
        Tee-Object -FilePath $webLog |
        Out-String
    $webCode = $LASTEXITCODE
    if ($webCode -ne 0) {
        $webLines = @($webOut -split "`r?`n")
        $webFacts = @($webLines | Where-Object {
            $_ -match '\[web-smoke\].*FAIL' -and $_ -notmatch '\[web-smoke\] FAIL: \d+ 项' -or
            $_ -match '^FAIL:|INCOMPLETE|^VERDICT: (DIFFERS|BLANK)|^error:'
        })
        if ($webFacts.Count -gt 0) {
            Write-Host ($webFacts -join "`n")
        } else {
            Write-Host (($webLines | Select-Object -Last 80) -join "`n")
        }
        Write-Host "[gate] full Web smoke log: $webLog"
        Fail "web-smoke exited $webCode (SKIP/INCOMPLETE is not a release pass)"
    }
    if ($webOut -match '(?m)^WEB SMOKE: PASS\s*$') {
        Write-Host "[gate] ok: strict Web smoke passed"
    } elseif ($webOut -match '(?m)^WEB SMOKE: PASS \(NON-RELEASE;') {
        if ($ReleaseEvidence) {
            Fail "web-smoke passed only as NON-RELEASE; -ReleaseEvidence requires hardware WebGL and strict 'WEB SMOKE: PASS'"
        }
        if ($env:Y901_WEB_SMOKE_ALLOW_SOFTWARE_WEBGL -ne '1') {
            Fail "web-smoke emitted a NON-RELEASE marker without explicit software-WebGL permission"
        }
        if ($webOut -notmatch 'WebGL 非硬件渲染') {
            Fail "web-smoke NON-RELEASE marker is not explained by software WebGL"
        }
        $webSmokeNonRelease = 'SOFTWARE WEBGL: Web smoke non-release'
        Write-Host "[gate] WARNING: Web smoke passed as NON-RELEASE because this runner has software WebGL"
    } else {
        Fail "web-smoke did not print either strict 'WEB SMOKE: PASS' or the explicit NON-RELEASE software-WebGL marker"
    }

    Step "y901-app template lifecycle smoke (create_runtime + deferred dispose)"
    # 模板自己的 Cargo.lock 可能与主 workspace 使用不同的 wasm-bindgen 版本；
    # CI 通过 Y901_TEMPLATE_WASM_BINDGEN 提供匹配的 CLI，这里只在模板 smoke
    # 期间切换 WASM_BINDGEN，不改变 web-smoke.ps1 的行为。
    $templateBindgen = $env:Y901_TEMPLATE_WASM_BINDGEN
    $savedBindgen = $env:WASM_BINDGEN
    $templateArgs = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'web-template-smoke.ps1'))
    if ($Online) { $templateArgs += '-Online' }
    try {
        if (-not [string]::IsNullOrWhiteSpace($templateBindgen)) {
            $env:WASM_BINDGEN = $templateBindgen
        }
        $templateOut = & powershell @templateArgs 2>&1 | Out-String
        $templateCode = $LASTEXITCODE
    } finally {
        $env:WASM_BINDGEN = $savedBindgen
    }
    if ($templateCode -ne 0) {
        Write-Host (($templateOut -split "`r?`n" | Select-Object -Last 30) -join "`n")
        Fail "web-template-smoke exited $templateCode"
    }
    if ($templateOut -notmatch '\[template-smoke\] PASS') {
        Fail "web-template-smoke did not print its PASS marker"
    }
    Write-Host "[gate] ok: template lifecycle smoke passed"

    # Release evidence 模式下，上面已经构建了 Workbench 的 web/pkg-release。
    # 这里直接在同一个产物上跑真实 Chrome release smoke，禁止退回 debug pkg，
    # 也不重新构建。普通 -WebSmoke 没有 release 包，不能静默跑 debug 代替。
    if ($ReleaseEvidence) {
        Step "Workbench release Web smoke (real Chrome; no devtools exports)"
        $workbenchSmokeArgs = @(
            '-NoProfile',
            '-File',
            (Join-Path $PSScriptRoot 'workbench-web-smoke.ps1'),
            '-Profile', 'release',
            '-SkipBuild'
        )
        $workbenchSmokeLog = Join-Path $root 'target\workbench-web-release-smoke.log'
        $workbenchSmokeOut = & powershell @workbenchSmokeArgs *>&1 |
            Tee-Object -FilePath $workbenchSmokeLog |
            Out-String
        $workbenchSmokeCode = $LASTEXITCODE
        Write-Host $workbenchSmokeOut
        if (-not (Test-Path -LiteralPath $workbenchSmokeLog) -or
            (Get-Item -LiteralPath $workbenchSmokeLog).Length -le 0) {
            Fail "Workbench release Web smoke did not leave a non-empty log at $workbenchSmokeLog"
        }
        if ($workbenchSmokeCode -ne 0) {
            Write-Host "[gate] full Workbench release Web smoke log: $workbenchSmokeLog"
            Fail "workbench release Web smoke exited $workbenchSmokeCode"
        }
        if ($workbenchSmokeOut -notmatch '(?m)^\[workbench-smoke\] profile=release\s*$' -or
            $workbenchSmokeOut -notmatch '(?m)^\[workbench-smoke\] PASS\s*$') {
            Write-Host "[gate] full Workbench release Web smoke log: $workbenchSmokeLog"
            Fail "Workbench release Web smoke exited 0 without its release/PASS markers"
        }
        Write-Host "[gate] full Workbench release Web smoke log: $workbenchSmokeLog"
        Write-Host "[gate] ok: Workbench release Web smoke passed"
    }
} else {
    Write-Host "[gate] NOTICE: strict Web smoke not run (pass -WebSmoke for release-grade browser verification)"
}

# ---------------------------------------------------------------- 4e. Web frame performance (opt-in, enforced)
if ($WebPerf) {
    Step "Web frame performance (enforced; 2D + WebGL)"
    $webPerfScript = Join-Path $PSScriptRoot 'web-perf.ps1'
    if (-not (Test-Path -LiteralPath $webPerfScript)) {
        Fail "web-perf.ps1 is missing: $webPerfScript"
    }
    $webPerfArgs = @(
        '-NoProfile', '-File', $webPerfScript,
        '-Sizes', '800x600,1920x1080',
        '-Frames', '600',
        '-WarmupFrames', '120',
        '-Runs', '3',
        '-SkipBuild',
        '-Renderers', '2d,webgl',
        '-Enforce'
    )
    $webPerfLog = Join-Path $root 'target\web-perf.log'
    # 合并所有 PowerShell 流，避免 Write-Host / warning / error 被管道包装吞掉；
    # Tee 保留完整记录，退出码必须来自子 PowerShell 进程。
    $webPerfOut = & powershell @webPerfArgs *>&1 |
        Tee-Object -FilePath $webPerfLog |
        Out-String
    $webPerfCode = $LASTEXITCODE
    Write-Host $webPerfOut
    if (-not (Test-Path -LiteralPath $webPerfLog) -or
        (Get-Item -LiteralPath $webPerfLog).Length -le 0) {
        Fail "web-perf did not leave a non-empty log at $webPerfLog"
    }
    if ($webPerfCode -ne 0) {
        Write-Host "[gate] full Web perf log: $webPerfLog"
        Fail "web-perf exited $webPerfCode under -Enforce (missing Chrome/artifacts or budget failure is not a pass)"
    }
    if ($webPerfOut -notmatch '(?m)^\[web-perf\] overall: PASS \(enforce=True\)\s*$') {
        Write-Host "[gate] full Web perf log: $webPerfLog"
        Fail "web-perf exited 0 without its enforced PASS marker"
    }
    Write-Host "[gate] full Web perf log: $webPerfLog"
    Write-Host "[gate] ok: enforced Web frame performance passed (2D + WebGL)"
} else {
    Write-Host "[gate] NOTICE: enforced Web frame performance not run (pass -WebPerf with existing DevTools wasm artefacts)"
}

# ---------------------------------------------------------------- documentation truth
Step "documentation truth (version / example count / component catalog)"
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-doc-truth.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "README / QUICKSTART / COMPONENT_CATALOG are out of date"
}
Write-Host "[gate] ok: documentation truth matches source"

# ---------------------------------------------------------------- doc numbers (input tree must still be clean)
# 为什么在 A11y smoke 之前：a11y-smoke.ps1 会重写受跟踪的
# docs/evidence/a11y-smoke-YYYY-MM-DD.log。若把数字校验放在它后面，-ReleaseEvidence
# 会把门禁自己生成的证据当成"工作树不干净"，形成必然失败的死循环。
$docNumberMode = if ($ReleaseEvidence) { 'release: HEAD-bound + clean tree' } else { 'dev: unbound evidence allowed' }
Step "doc numbers match docs/evidence/numbers.txt ($docNumberMode)"
$docNumberArgs = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'sync-doc-numbers.ps1'), '-Check')
if ($ReleaseEvidence) { $docNumberArgs += '-RequireHeadBound' }
& powershell @docNumberArgs | Out-Host
if ($LASTEXITCODE -ne 0) {
    if ($ReleaseEvidence) {
        Write-Host "[gate] HINT: commit/freeze the final tree, rerun tests and Linux verify, then regenerate docs/evidence/numbers.txt and linux-numbers.txt"
    } else {
        Write-Host "[gate] HINT: run 'pwsh -File scripts/sync-doc-numbers.ps1' to fix doc numbers"
    }
    Fail "doc numbers out of sync or not release-bound"
}
Write-Host "[gate] ok: doc numbers in sync ($docNumberMode)"

# ---------------------------------------------------------------- 4e. native popup A11y smoke (opt-in)
if ($A11ySmoke) {
    Step "Win32 native popup A11y smoke (real window/UIA; opt-in)"
    $a11yArgs = @(
        '-NoProfile',
        '-File', (Join-Path $PSScriptRoot 'a11y-smoke.ps1'),
        '-TimeoutSec', '300'
    )
    if ($Online) { $a11yArgs += '-Online' }
    # Release evidence must not rewrite a tracked docs/evidence log after the
    # clean-tree/doc-number check above. Keep this run in target; the release
    # workflow archives a separate HEAD-bound a11y log before tagging.
    $a11yEvidenceOut = ''
    if ($ReleaseEvidence) {
        $a11yEvidenceOut = Join-Path $root 'target\a11y-smoke-release.log'
        Remove-Item -LiteralPath $a11yEvidenceOut -ErrorAction SilentlyContinue
        $a11yArgs += @('-EvidenceOut', $a11yEvidenceOut)
    }
    $a11yOut = & powershell @a11yArgs 2>&1 | Out-String
    $a11yCode = $LASTEXITCODE
    $a11yOut | Write-Host
    if ($a11yEvidenceOut) {
        Write-Host "[gate] A11y smoke evidence: $a11yEvidenceOut"
    }
    if ($a11yCode -ne 0) {
        Fail "a11y-smoke exited $a11yCode (real Win32/UIA verification failed)"
    }
    if ($a11yOut -notmatch '(?m)^\[a11y-smoke\] A11Y SMOKE: PASS\s*$' -and
        $a11yOut -notmatch '(?m)^\[a11y-smoke\] A11Y SMOKE: SKIP\s*$') {
        Fail "a11y-smoke exited 0 without a PASS or SKIP marker"
    }
    if ($a11yOut -match '(?m)^\[a11y-smoke\] A11Y SMOKE: SKIP\s*$') {
        if ($ReleaseEvidence) {
            Fail "a11y-smoke was skipped; -ReleaseEvidence requires a real A11Y SMOKE: PASS"
        }
        Write-Host "[gate] WARNING: A11y smoke was not run because the environment is unavailable"
    } else {
        Write-Host "[gate] ok: Win32 native popup A11y smoke passed"
    }
} else {
    Write-Host "[gate] NOTICE: Win32 native popup A11y smoke not run (pass -A11ySmoke on an interactive Windows desktop)"
}
# ---------------------------------------------------------------- 5. docs
Step "missing_docs (must be 0)"
$env:RUSTFLAGS = '-W missing_docs'
$docArgs = @('build', '--workspace') + $cargoOffline
$docOut = & cargo @docArgs 2>&1 | Out-String
$docCode = $LASTEXITCODE
Remove-Item Env:\RUSTFLAGS -ErrorAction SilentlyContinue
if ($docCode -ne 0) {
    Write-Host $docOut
    Fail "build under -W missing_docs exited $docCode"
}
$docCount = ([regex]::Matches($docOut, 'missing documentation')).Count
if ($docCount -gt 0) { Fail "$docCount items without docs" }
Write-Host "[gate] ok: 0 missing docs"

# ---------------------------------------------------------------- 5b. rustdoc warnings
# 为什么单独一步：`missing_docs` 只保证"有文档"，不保证"文档里的链接是活的"。
# 0.3.0 发布前手工修掉 8 处 broken intra-doc link 与 1 处未闭合 HTML 标签 ——
# 它们都是 rustdoc 的 warning，而当时的 gate 完全看不见，只能靠人肉扫、且发版前才想起来。
# 用 `-D warnings` 让 rustdoc 直接失败，再用正则兜一层（防止环境吞掉 RUSTDOCFLAGS）。
Step "rustdoc intra-doc links and HTML (warnings must be 0)"
$env:RUSTDOCFLAGS = '-D warnings'
$rdArgs = @('doc', '--workspace', '--no-deps') + $cargoOffline
$rdOut = & cargo @rdArgs 2>&1 | Out-String
$rdCode = $LASTEXITCODE
Remove-Item Env:\RUSTDOCFLAGS -ErrorAction SilentlyContinue
if ($rdCode -ne 0) {
    ($rdOut -split "`n" | Select-String -Pattern 'warning:|error' | Select-Object -First 12) | ForEach-Object { Write-Host $_ }
    Fail "cargo doc exited $rdCode (broken intra-doc link or invalid HTML in doc comments)"
}
$rdWarn = ([regex]::Matches($rdOut, '(?m)^\s*warning:')).Count
if ($rdWarn -gt 0) {
    ($rdOut -split "`n" | Select-String -Pattern 'warning:' | Select-Object -First 12) | ForEach-Object { Write-Host $_ }
    Fail "rustdoc reported $rdWarn warning(s)"
}
Write-Host "[gate] ok: rustdoc clean"

# ---------------------------------------------------------------- version consistency
Step "version consistency (workspace / crates / internal deps / Cargo.lock)"
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-version-consistency.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "version inconsistency (release bump touched a wrong manifest or Cargo.lock pin)"
}
Write-Host "[gate] ok: versions consistent"

# ---------------------------------------------------------------- block boundaries
Step "workspace block dependency boundaries"
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-architecture.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "block dependency violation (see docs/ARCHITECTURE_BLOCKS.md)"
}
Write-Host "[gate] ok: block dependencies match the architecture policy"

# ---------------------------------------------------------------- doc-number checker self-test
# 为什么门禁要跑"检查器的检查"：本轮之前 `-Check` 只认加粗写法，README 里非加粗的
# `978 passed ... 149 个测试目标` 一路逃检。检查器本身必须有覆盖证明，
# 否则"doc numbers in sync"只是"检查器没看见"的同义词。
Step "doc-number checker self-test (mutation coverage)"
& powershell -NoProfile -File (Join-Path $PSScriptRoot 'test-doc-numbers-check.ps1') | Out-Host
if ($LASTEXITCODE -ne 0) {
    Fail "doc-number checker does not catch drift (mutation self-test failed)"
}
Write-Host "[gate] ok: doc-number checker catches injected drift"

# ---------------------------------------------------------------- 6. security audit
Step "cargo audit (must actually run and report 0 vulnerabilities)"
if ($SkipAudit) {
    Write-Host "[gate] WARNING: audit skipped by -SkipAudit -- this run is NOT a release gate"
}
elseif (-not (Get-Command cargo-audit -ErrorAction SilentlyContinue)) {
    Fail "audit SKIPPED: cargo-audit not installed. Install: cargo install cargo-audit"
}
else {
    $auditOut = & cargo audit 2>&1 | Out-String
    $auditCode = $LASTEXITCODE
    Write-Host $auditOut
    if ($auditCode -ne 0 -and ($auditOut -match "couldn't fetch advisory database" -or $auditOut -match "failed to prepare fetch")) {
        # 拉不到最新指南库 ≠ 无法审计：本机已有缓存副本时可以用 --no-fetch 审一遍，
        # 但必须**明说指南库可能过时**——不把"没拉到最新"伪装成"已审计到最新"。
        Write-Host "[gate] WARNING: advisory DB refresh failed; retrying against the CACHED database"
        $auditOut = & cargo audit --no-fetch 2>&1 | Out-String
        $auditCode = $LASTEXITCODE
        Write-Host $auditOut
        if ($auditCode -eq 0) {
            # 拉取失败不等于"指南库很旧"：若本地库是**最近 7 天**更新的快照，仍是有效审计。
            # 为什么需要这条：GitHub 在部分网络下会间歇性拒绝 fetch，而"每次都被判 stale"
            # 会让发布门禁变成靠 -AllowStaleAudit 的橡皮图章（实测发生过）。
            $dbAgeDays = $null
            $dbDir = Join-Path $HOME ".cargo\advisory-db"
            if (Test-Path (Join-Path $dbDir ".git")) {
                $epoch = & git -C $dbDir log -1 --format=%ct 2>$null
                if ($epoch -and ($epoch -as [long])) {
                    $dbAgeDays = ((Get-Date).ToUniversalTime() - [DateTimeOffset]::FromUnixTimeSeconds([long]$epoch).UtcDateTime).TotalDays
                }
            }
            if ($null -ne $dbAgeDays -and $dbAgeDays -le 7) {
                $script:auditStale = $false
                $script:auditCacheDays = $dbAgeDays
                Write-Host ("[gate] ok: audit ran against CACHED advisory DB snapshot {0:N1} day(s) old (fresh enough; offline refresh failed)" -f $dbAgeDays)
            }
            elseif (-not $AllowStaleAudit) {
                Fail "audit requires network or explicit -AllowStaleAudit (cached DB is older than 7 days or unknown)"
            }
            else {
                $script:auditStale = $true
                Write-Host "[gate] ok: audit ran against CACHED advisory DB (may be stale; re-run online for a release)"
            }
        }
    }
    if ($auditCode -ne 0) {
        Fail "audit FAILED: cargo-audit exited $auditCode (no usable advisory database)"
    }
    if ($auditCode -eq 0) {
        Write-Host "[gate] ok: 0 vulnerabilities"
    }
}

# --- audit log persistence (APPENDED: no existing line is deleted or moved) ---
if (-not (Test-Path variable:auditOut))  { $auditOut = $null }
if (-not (Test-Path variable:auditCode)) { $auditCode = -1 }

$auditLogPath = Join-Path (Split-Path $PSScriptRoot -Parent) "target\audit.log"
$auditDir = Split-Path $auditLogPath -Parent
if (-not (Test-Path $auditDir)) { New-Item -ItemType Directory -Force -Path $auditDir | Out-Null }

if ($SkipAudit) {
    $auditContent = "=== audit SKIPPED by -SkipAudit @ $(Get-Date -Format o) ==="
} else {
    $cacheNote = if ($null -ne $script:auditCacheDays) { (" cached_db_days={0:N1}" -f $script:auditCacheDays) } else { "" }
    $auditContent = "=== audit @ $(Get-Date -Format o) exit=$auditCode stale=$($script:auditStale)$cacheNote ===`n$auditOut"
}
[System.IO.File]::WriteAllText($auditLogPath, $auditContent, [System.Text.UTF8Encoding]::new($false))
if (-not (Test-Path $auditLogPath)) {
    Write-Host "[gate] FAIL: audit log write failed silently: $auditLogPath"
    exit 1
}
Write-Host "[gate] audit log: $auditLogPath"

$notReleasable = @(Get-GateNotReleasable `
    -SkipTest ([bool]$SkipTest) `
    -SkipAudit ([bool]$SkipAudit) `
    -GpuSkipped $script:gpuSkipped `
    -WasmSkipped ([bool]$script:wasmSkipped) `
    -WebSmokeNonRelease $webSmokeNonRelease)

# ---------------------------------------------------------------- platform-change warning
# 为何只 WARN 不硬失败：本 gate 跑在 Windows 上，`#[cfg(unix)]` 代码在这里**根本不编译**
# （x11 crate 整体为空），因此 gate 无法直接验证 Linux；但"不验证"不能被误读为"可发布"。
# 已因此返工三次（RenderOutcome 未导入 / create 签名漏改 / CreateArgs 漏 import）。
$gitDiffOut = & git diff --name-only HEAD 2>$null
$gitDiffCode = $LASTEXITCODE
if ($gitDiffCode -ne 0) {
    Fail "git diff --name-only HEAD failed (exit $gitDiffCode); cannot determine platform-change warnings"
}
$changedFiles = @($gitDiffOut)
$platformChanged = @($changedFiles | Where-Object { $_ -match '^crates/y901-backend-(x11|win32)/.*\.rs$' })
if ($platformChanged.Count -gt 0) {
    Write-Host ""
    Write-Host "[gate] WARN: 本次改动含平台代码，Windows 绿灯不代表 Linux 能编："
    foreach ($f in $platformChanged) { Write-Host "  - $f" }
    Write-Host "[gate] WARN: 请在 Linux 上跑 scripts/linux-verify.sh（含 x11 check/golden/real_window 等）"
    Write-Host ""
}

$outcome = Get-GateOutcome `
    -NotReleasable $notReleasable `
    -AuditStale ([bool]$script:auditStale) `
    -AuditCacheDays $script:auditCacheDays
Write-Host $outcome.Message
exit [int]$outcome.ExitCode
