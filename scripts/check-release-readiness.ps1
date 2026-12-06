# 发布就绪检查（0.x 版本的"发布前 checklist"）。
#
# 为什么需要它：发布前要跑的检查散在 6 个脚本 + 3 个 CI job 里，靠人记一定会漏
# （历史上就漏过 semver、漏过 packaging）。这里把它们串成一条命令，并且**明确区分**
# "能自动检查的"与"只能由人/凭据决定的"——后者必须原样报出来，不能假装通过。
#
# 用法：
#   powershell -NoProfile -File scripts/check-release-readiness.ps1
#   powershell -NoProfile -File scripts/check-release-readiness.ps1 -SkipGate   # 快速跑（跳过全量门禁）
#   powershell -NoProfile -File scripts/check-release-readiness.ps1 -Online     # CI/无本地缓存；发布前建议显式使用
#   powershell -NoProfile -File scripts/check-release-readiness.ps1 -Online -RequireReady
#   powershell -NoProfile -File scripts/check-release-readiness.ps1 -Online -RequireReady -PrePublish
#
# 退出码：0 = 自动项全绿（人工项仍会列出）；1 = 有自动项失败；
#         2 = 明确跳过了发布必需检查（例如 -SkipGate）或 -RequireReady 下仍有 BLOCKED。
# **它不会发布任何东西**，也不打 tag、不推送。
param(
    [switch]$SkipGate,
    # 快速本地检查可跳过真实 Chrome smoke；发布级检查默认必须跑。
    [switch]$SkipWebSmoke,
    [switch]$SkipPackaging,
    [switch]$Online,
    [switch]$RequireReady,
    [switch]$PrePublish,
    [string]$BaselineTag = ''
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'evidence-provenance.ps1')
Push-Location $root
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host '[readiness] FAIL: cargo not found on PATH'
    Pop-Location
    exit 1
}

$results = @()
$criticalSkips = 0
function Record(
    [string]$name,
    [string]$status,
    [string]$note = '',
    [switch]$Critical
) {
    if ($Critical -and $status -eq 'SKIP') { $script:criticalSkips++ }
    $script:results += [pscustomobject]@{ Name = $name; Status = $status; Note = $note }
    $color = switch ($status) {
        'PASS' { 'Green' }
        'FAIL' { 'Red' }
        'BLOCKED' { 'Yellow' }
        'SKIP' { 'DarkGray' }
        default { 'Gray' }
    }
    Write-Host ("[{0}] {1}{2}" -f $status, $name, $(if ($note) { " — $note" } else { '' })) -ForegroundColor $color
}

function Test-GateReleaseOutput {
    param(
        [int]$ExitCode,
        [string]$Output
    )
    $lines = @(
        ($Output -split "`r?`n") |
            ForEach-Object { $_.Trim() } |
            Where-Object { $_ -ne '' }
    )
    $finalLine = if ($lines.Count -gt 0) { $lines[$lines.Count - 1] } else { '' }
    if ($ExitCode -ne 0) {
        return [pscustomobject]@{
            Ok     = $false
            Reason = "gate exit=$ExitCode；最后输出：$finalLine"
        }
    }
    # 只看**最终结论行**：cargo 正常会输出 "Finished `dev` profile ..."，
    # 对全文扫 dev/cached/stale 会把成功门禁误判为降级。
    # `GATE OK (DEV: STALE AUDIT)` / `GATE OK (CACHED DB ...)` 会因不等于
    # 严格的 `GATE OK` 而自动失败。
    if ($finalLine -ne 'GATE OK') {
        return [pscustomobject]@{
            Ok     = $false
            Reason = "gate 最后一行不是严格的 GATE OK：$finalLine"
        }
    }
    return [pscustomobject]@{
        Ok     = $true
        Reason = ''
    }
}

function Test-LinuxEvidenceText {
    param(
        [string]$Text,
        [string]$ExpectedHead = '',
        [string[]]$AcceptedHeads = @()
    )
    $lines = @(
        ($Text -split "`r?`n") |
            ForEach-Object { $_.Trim() } |
            Where-Object { $_ -ne '' }
    )
    $finalLine = if ($lines.Count -gt 0) { $lines[$lines.Count - 1] } else { '' }
    if ($finalLine -ne 'LINUX VERIFY: OK') {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = "Linux 日志最后一行不是 LINUX VERIFY: OK：$finalLine"
        }
    }
    if ($Text -match '(?m)^\s*test result: FAILED') {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = 'Linux 日志含 test result: FAILED'
        }
    }
    $failedExit = @($lines | Where-Object { $_ -match '^EXIT_[A-Z0-9_]+=[1-9][0-9]*$' })
    if ($failedExit.Count -gt 0) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = "Linux 日志含非 0 步骤：" + ($failedExit -join ', ')
        }
    }
    $headLine = @($lines | Where-Object { $_ -match '^HEAD=([0-9A-Fa-f]{7,40})$' })
    if ($headLine.Count -ne 1) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $true
            Reason  = 'Linux 证据没有唯一的 HEAD= 提交戳；旧日志不能冒充当前树验收'
        }
    }
    $evidenceHead = ($headLine[0] -replace '^HEAD=', '').Trim()
    $accepted = @($AcceptedHeads | ForEach-Object { ([string]$_).Trim() })
    if ($ExpectedHead -and $evidenceHead -ne $ExpectedHead.Trim() -and $accepted -notcontains $evidenceHead) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $true
            Reason  = "Linux 证据 HEAD=$evidenceHead 与当前 HEAD=$ExpectedHead 不一致"
        }
    }
    $dirtyLine = @($lines | Where-Object { $_ -match '^WORKTREE_DIRTY=(\d+)$' })
    if ($dirtyLine.Count -ne 1 -or $dirtyLine[0] -notmatch '^WORKTREE_DIRTY=0$') {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $true
            Reason  = 'Linux 证据没有唯一的 WORKTREE_DIRTY=0；无法证明来自干净工作树'
        }
    }

    $fullExit = @($lines | Where-Object { $_ -match '^EXIT_FULL_WORKSPACE=0$' })
    if ($fullExit.Count -ne 1) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = 'Linux 日志没有唯一的 EXIT_FULL_WORKSPACE=0；全量 workspace 未验证'
        }
    }
    $skipLine = @($lines | Where-Object { $_ -match '^SKIP_COUNT=(\d+)$' })
    if ($skipLine.Count -ne 1 -or $skipLine[0] -notmatch '^SKIP_COUNT=0$') {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = 'Linux 日志没有唯一的 SKIP_COUNT=0；仍存在 SKIP 或未写计数'
        }
    }

    # A log that merely ends in `LINUX VERIFY: OK` can still be truncated before
    # one or more steps. Require the complete step matrix, each exactly once and
    # zero. Extra zero exits are harmless, but duplicates/non-zero are not.
    $malformedExit = @($lines | Where-Object {
        $_ -match '^EXIT_' -and $_ -notmatch '^EXIT_[A-Z0-9_]+=\d+$'
    })
    if ($malformedExit.Count -gt 0) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = "Linux 日志含格式错误的 EXIT_ 行：" + ($malformedExit -join ', ')
        }
    }
    $exitValues = @{}
    $duplicateExit = @()
    foreach ($line in $lines) {
        if ($line -match '^EXIT_([A-Z0-9_]+)=(\d+)$') {
            $key = $matches[1]
            if ($exitValues.ContainsKey($key)) {
                $duplicateExit += $key
            } else {
                $exitValues[$key] = [int]$matches[2]
            }
        }
    }
    if ($duplicateExit.Count -gt 0) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = "Linux 日志含重复的 EXIT_ 步骤：" + ($duplicateExit -join ', ')
        }
    }
    $requiredExitKeys = @(
        'CHECK_X11',
        'CHECK_X11_SHAPING',
        'GOLDEN',
        'REAL_WINDOW',
        'SHAPED_X11',
        'SHAPED_WIDGETS',
        'CLIPPY_X11',
        'CLIPPY_X11_SHAPING',
        'STROKE',
        'SGR_REVERSE',
        'A11Y_ATSPI',
        'CHECK_X11_A11Y',
        'CLIPPY_WORKSPACE_LINUX',
        'UI_WIDGETS',
        'FULL_WORKSPACE'
    )
    $missingExit = @($requiredExitKeys | Where-Object { -not $exitValues.ContainsKey($_) })
    if ($missingExit.Count -gt 0) {
        return [pscustomobject]@{
            Ok      = $false
            Blocked = $false
            Reason  = 'Linux 日志缺少完整验收步骤的 EXIT_*：' + ($missingExit -join ', ')
        }
    }
    return [pscustomobject]@{ Ok = $true; Blocked = $false; Reason = '' }
}

function Test-A11yMachineEvidenceText {
    param(
        [string]$Text
    )
    if ([string]::IsNullOrWhiteSpace($Text)) {
        return $false
    }

    $lines = @(
        ($Text -split "`r?`n") |
            ForEach-Object { $_.Trim() } |
            Where-Object { $_ -ne '' }
    )
    if ($lines.Count -eq 0) {
        return $false
    }
    $finalLine = $lines[$lines.Count - 1]

    # A SKIP is a valid smoke-script outcome, but not evidence that UIA/AT-SPI
    # was actually queried. NVDA speech/audio logs are separate evidence too.
    if (@($lines -match '^(?:\[a11y-smoke\]\s*)?A11Y SMOKE:\s*SKIP$').Count -gt 0 -or
        @($lines -match '^SKIP\[ENV\]').Count -gt 0 -or
        @($lines -match '^test result:\s*FAILED').Count -gt 0 -or
        $Text -match '(?im)\b(?:NVDA_AUDIO_SMOKE_OK|NVDA_SPEECH_OK)\b') {
        return $false
    }

    # Native Win32 popup smoke: the final marker alone is not enough; require
    # the real UIA root and a non-zero passing test selection in the same log.
    if ($finalLine -match '^(?:\[a11y-smoke\]\s*)?A11Y SMOKE:\s*PASS$') {
        return (@($lines -match '^uia_root=ok class=#\d+$').Count -gt 0 -and
            @($lines -match '^SUMMARY passed=[1-9][0-9]* failed=0 selected=[1-9][0-9]*$').Count -gt 0)
    }

    # UIAutomationClient action smoke.
    if ($finalLine -eq 'UIA_ACTION_SMOKE_OK') {
        return $true
    }

    # UIAutomationClient tree dump from scripts/dump-a11y-uia.ps1.
    if (@($lines -match '^WINDOW\s+.+?type=').Count -gt 0 -and
        @($lines -match '^DESCENDANTS=[1-9][0-9]*$').Count -gt 0 -and
        @($lines -match '^END tries=[0-9]+$').Count -gt 0) {
        return $true
    }

    # Explicit AT-SPI pass marker, or the raw pyatspi tree recorded by
    # A11Y_ACCEPTANCE.md (roles plus action lists for the Y901 app).
    if ($finalLine -match '^(?:AT-SPI|ATSPI)(?: SMOKE)?:\s*PASS$|^(?:AT-SPI|ATSPI)_SMOKE_OK$') {
        return $true
    }
    if ($Text -match '(?i)y901' -and
        @($lines -match '.*\|\s*actions:').Count -gt 0 -and
        @($lines -match '^(?:application|frame|window|push button|list|text|panel)\b').Count -gt 0) {
        return $true
    }

    return $false
}

function Test-A11yMachineEvidenceHead {
    param(
        [string]$Text,
        [string]$ExpectedHead,
        [string[]]$AcceptedHeads = @()
    )

    $head = [regex]::Match($Text, '(?m)^\s*HEAD\s*=\s*([0-9A-Fa-f]{7,40})\s*$').Groups[1].Value
    $dirtyText = [regex]::Match($Text, '(?m)^\s*WORKTREE_DIRTY\s*=\s*(\d+)\s*$').Groups[1].Value
    $dirty = if ($dirtyText -match '^\d+$') { [int]$dirtyText } else { -1 }
    $accepted = @($AcceptedHeads | ForEach-Object { ([string]$_).Trim() })
    $headMatches = (-not [string]::IsNullOrWhiteSpace($head)) -and
        (-not [string]::IsNullOrWhiteSpace($ExpectedHead)) -and
        (($head -eq $ExpectedHead.Trim()) -or ($accepted -contains $head))
    $ok = $headMatches -and ($dirty -eq 0)
    return [pscustomobject]@{
        Ok    = $ok
        Head  = $head
        Dirty = $dirty
    }
}

function Select-A11yMachineEvidence {
    param(
        [object[]]$Candidates = @(),
        [datetime]$Now,
        [int]$MaxAgeDays = 30,
        [string]$ExpectedHead = '',
        [string[]]$AcceptedHeads = @(),
        [switch]$RequireHeadBinding
    )

    $valid = @()
    $unbound = @()
    foreach ($candidate in @($Candidates)) {
        if ($null -eq $candidate) {
            continue
        }
        $name = [string]$candidate.Name
        if ([string]::IsNullOrWhiteSpace($name) -or $name -like 'a11y-nvda-*') {
            continue
        }
        if (-not (Test-A11yMachineEvidenceText -Text ([string]$candidate.Text))) {
            continue
        }
        $headBinding = Test-A11yMachineEvidenceHead `
            -Text ([string]$candidate.Text) `
            -ExpectedHead $ExpectedHead `
            -AcceptedHeads $AcceptedHeads
        if ($RequireHeadBinding -and -not $headBinding.Ok) {
            $unbound += $candidate
            continue
        }
        $candidate | Add-Member -NotePropertyName Bound -NotePropertyValue ([bool]$headBinding.Ok) -Force
        $valid += $candidate
    }

    if ($valid.Count -eq 0) {
        if ($unbound.Count -gt 0) {
            $newestUnbound = @($unbound | Sort-Object LastWriteTime -Descending)[0]
            return [pscustomobject]@{
                Evidence = $null
                Newest   = $newestUnbound
                Reason   = 'unbound'
                AgeDays  = ($Now - [datetime]$newestUnbound.LastWriteTime).TotalDays
            }
        }
        return [pscustomobject]@{
            Evidence = $null
            Newest   = $null
            Reason   = 'missing'
            AgeDays  = $null
        }
    }

    $newest = @($valid | Sort-Object LastWriteTime -Descending)[0]
    $ageDays = ($Now - [datetime]$newest.LastWriteTime).TotalDays
    if ($ageDays -gt $MaxAgeDays) {
        return [pscustomobject]@{
            Evidence = $null
            Newest   = $newest
            Reason   = 'stale'
            AgeDays  = $ageDays
        }
    }

    return [pscustomobject]@{
        Evidence = $newest
        Newest   = $newest
        Reason   = 'fresh'
        AgeDays  = $ageDays
        Bound    = [bool]$newest.Bound
    }
}

function Get-ReadinessOutcome {
    param(
        [int]$FailCount,
        [int]$CriticalSkipCount,
        [int]$BlockedCount = 0,
        [bool]$RequireReady = $false
    )
    if ($FailCount -gt 0) {
        return [pscustomobject]@{
            ExitCode = 1
            Status   = 'FAILED'
            Message  = "RELEASE READINESS: FAILED（$FailCount 项自动检查未通过）"
        }
    }
    if ($CriticalSkipCount -gt 0) {
        return [pscustomobject]@{
            ExitCode = 2
            Status   = 'INCOMPLETE'
            Message  = "RELEASE READINESS: INCOMPLETE（$CriticalSkipCount 项发布必需检查被显式跳过，只能当诊断结果）"
        }
    }
    if ($RequireReady -and $BlockedCount -gt 0) {
        return [pscustomobject]@{
            ExitCode = 2
            Status   = 'BLOCKED'
            Message  = "RELEASE READINESS: BLOCKED（$BlockedCount 项必须人工/凭据/证据完成，-RequireReady 不接受）"
        }
    }
    return [pscustomobject]@{ ExitCode = 0; Status = 'PASS'; Message = '' }
}

function Test-AnnotatedTagAtHead {
    param(
        [string]$TagType,
        [string]$TagCommit,
        [string]$HeadCommit
    )
    if ($TagType.Trim() -ne 'tag') {
        return [pscustomobject]@{ Ok = $false; Reason = '必须使用 annotated tag（tag object），不能是 lightweight tag' }
    }
    if ([string]::IsNullOrWhiteSpace($TagCommit) -or [string]::IsNullOrWhiteSpace($HeadCommit) -or $TagCommit.Trim() -ne $HeadCommit.Trim()) {
        return [pscustomobject]@{ Ok = $false; Reason = "tag 未指向当前 HEAD（tag=$TagCommit head=$HeadCommit）" }
    }
    return [pscustomobject]@{ Ok = $true; Reason = '' }
}

function Get-WorkspaceVersion {
    $text = [System.IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
    $m = [regex]::Match($text, '(?ms)\[workspace\.package\](.*?)(?:^\[|\z)')
    [regex]::Match($m.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"').Groups[1].Value
}

$version = Get-WorkspaceVersion
$crateNames = @(
    'y901-core',
    'y901-ui',
    'y901-render',
    'y901-a11y',
    'y901-widgets',
    'y901-runtime',
    'y901-extras',
    'y901-backend-win32',
    'y901-backend-x11',
    'y901-backend-web',
    'y901-shell',
    'y901'
)
Write-Host "=== Y901 发布就绪检查（workspace $version）==="
Write-Host ""

# ---------------------------------------------------------------- 能自动检查的
# 不要把单元素数组直接写在 `if` 表达式里：PowerShell 会把它展开成字符串，
# 随后的 `@onlineFlag` 就变成非法 splat（实测打包脚本报 "argument name is not valid"）。
$onlineFlag = @()
if ($Online) { $onlineFlag = @('-Online') }

Write-Host '--- 格式与元数据 ---'
& cargo fmt --all -- --check 2>&1 | Out-Null
if ($LASTEXITCODE -eq 0) { Record 'cargo fmt --check' 'PASS' } else { Record 'cargo fmt --check' 'FAIL' '先跑 cargo fmt --all' }

& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-version-consistency.ps1') 2>&1 | Out-Null
if ($LASTEXITCODE -eq 0) { Record '版本一致性（workspace/crates/lock）' 'PASS' } else { Record '版本一致性' 'FAIL' '见脚本输出' }

& powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-semver-bump.ps1') 2>&1 | Out-Null
if ($LASTEXITCODE -eq 0) { Record 'semver 纪律（! 提交必须升 minor/major）' 'PASS' } else { Record 'semver 纪律' 'FAIL' '见脚本输出' }

if ($RequireReady -or $PrePublish) {
    $numbersOut = & powershell -NoProfile -File (Join-Path $PSScriptRoot 'sync-doc-numbers.ps1') -Check -RequireHeadBound 2>&1 | Out-String
    $numbersCode = $LASTEXITCODE
    if ($numbersCode -eq 0) {
        Record '测试数字证据（当前 HEAD / 干净树）' 'PASS'
    } else {
        $numbersTail = (($numbersOut -split "`r?`n" | Where-Object { $_.Trim() } | Select-Object -Last 6) -join ' | ')
        Record '测试数字证据（当前 HEAD / 干净树）' 'FAIL' $numbersTail
    }
} else {
    Record '测试数字证据（HEAD 绑定）' 'SKIP' '非发布运行；-RequireReady / -PrePublish 强制要求 HEAD 绑定'
}

Write-Host ''
Write-Host '--- 全量门禁 ---'
if ($SkipGate) {
    Record 'scripts/gate.ps1' 'SKIP' '-SkipGate（发布前必须真跑一次）' -Critical
} else {
    $gateArgs = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'gate.ps1'))
    if ($Online) { $gateArgs += '-Online' }
    if (-not $SkipWebSmoke) {
        $gateArgs += '-WebSmoke'
    }
    if ($RequireReady -or $PrePublish) {
        $gateArgs += '-ReleaseEvidence'
    }
    $gateOut = & powershell @gateArgs 2>&1 | Out-String
    $gateCode = $LASTEXITCODE
    $gateVerdict = Test-GateReleaseOutput -ExitCode $gateCode -Output $gateOut
    if ($gateVerdict.Ok) {
        Record 'scripts/gate.ps1' 'PASS'
    } else {
        Write-Host (($gateOut -split "`n" | Select-Object -Last 20) -join "`n")
        Record 'scripts/gate.ps1' 'FAIL' $gateVerdict.Reason
    }
}
if ($SkipWebSmoke) {
    Record '严格 Web smoke（真实 Chrome + 模板生命周期）' 'SKIP' '-SkipWebSmoke（发布前必须真跑）' -Critical
} elseif ($SkipGate) {
    Record '严格 Web smoke（真实 Chrome + 模板生命周期）' 'SKIP' '-SkipGate 未执行 gate' -Critical
} elseif (-not $gateVerdict.Ok) {
    Record '严格 Web smoke（真实 Chrome + 模板生命周期）' 'FAIL' 'gate 失败；查看 gate 输出中的 Web smoke 段'
} else {
    Record '严格 Web smoke（真实 Chrome + 模板生命周期）' 'PASS' '由 gate.ps1 -WebSmoke 执行'
}

Write-Host ''
Write-Host '--- 打包与依赖策略 ---'
if ($SkipPackaging) {
    Record 'scripts/check-packaging.ps1' 'SKIP' '-SkipPackaging（发布前必须真跑一次）' -Critical
} else {
    $pkgOut = & powershell -NoProfile -File (Join-Path $PSScriptRoot 'check-packaging.ps1') @onlineFlag 2>&1
    $pkgCode = $LASTEXITCODE
    if ($pkgCode -eq 0) {
        Record 'scripts/check-packaging.ps1（12 个 crate）' 'PASS'
    } else {
        $pkgTail = ($pkgOut | Select-Object -Last 8) -join ' | '
        Record 'scripts/check-packaging.ps1' 'FAIL' $pkgTail
    }
}

if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
    $denyArgs = @('deny')
    if (-not $Online) { $denyArgs += '--offline' }
    $denyArgs += 'check'
    $denyOut = & cargo @denyArgs 2>&1
    $denyCode = $LASTEXITCODE
    if ($denyCode -eq 0) {
        if ($Online) {
            Record 'cargo deny check' 'PASS'
        } else {
            Record 'cargo deny check' 'BLOCKED' '使用了离线 advisory DB；-RequireReady 发布必须加 -Online'
        }
    } else {
        Record 'cargo deny check' 'FAIL' (($denyOut | Select-Object -Last 6) -join ' ')
    }
} else {
    Record 'cargo deny check' 'FAIL' 'cargo-deny 未安装：cargo install cargo-deny --version 0.21.0'
}

if (Get-Command cargo-semver-checks -ErrorAction SilentlyContinue) {
    if (-not $BaselineTag) {
        $BaselineTag = (git describe --tags --abbrev=0 --match 'v[0-9]*' 2>$null)
    }
    if ($BaselineTag) {
        # **排除新 crate**：它在上个 tag 里不存在，无法比较（实测会报 not found in baseline）。
        & cargo semver-checks check-release --workspace --exclude y901-a11y --baseline-rev $BaselineTag 2>&1 | Out-Null
        if ($LASTEXITCODE -eq 0) { Record "cargo semver-checks（基线 $BaselineTag）" 'PASS' }
        else { Record 'cargo semver-checks' 'FAIL' 'API 与基线不兼容，确认版本号是否已升 minor/major' }
    } else {
        Record 'cargo semver-checks' 'FAIL' '找不到基线 tag，无法检查 SemVer 兼容性'
    }
} else {
    Record 'cargo semver-checks' 'FAIL' '未安装：cargo install cargo-semver-checks --version 0.49.0'
}

# ---------------------------------------------------------------- 只能人工/凭据决定的
Write-Host ''
Write-Host '--- 需要人或凭据决定（脚本无法代替）---'

$credFile = Join-Path $HOME '.cargo\credentials.toml'
if ((Test-Path $credFile) -or $env:CARGO_REGISTRY_TOKEN) {
    Record 'crates.io 凭据' 'PASS' '已找到凭据（脚本仍不会自动发布）'
} else {
    Record 'crates.io 凭据' 'BLOCKED' '无 ~/.cargo/credentials.toml / CARGO_REGISTRY_TOKEN：需先 cargo login'
}

$dirty = git status --porcelain 2>$null
if ($dirty) {
    Record '工作区干净（发布要求）' 'BLOCKED' '有未提交改动；cargo publish 会拒绝'
} elseif ($LASTEXITCODE -eq 128) {
    Record '工作区干净（发布要求）' 'SKIP' '不是 git 仓库'
} else {
    Record '工作区干净（发布要求）' 'PASS'
}

$tag = "v$version"
$headCommit = ((& git rev-parse HEAD 2>$null) -join '').Trim()
$tagType = ((& git cat-file -t $tag 2>$null) -join '').Trim()
$tagCommit = ((& git rev-parse "$tag^{commit}" 2>$null) -join '').Trim()
$tagVerdict = Test-AnnotatedTagAtHead -TagType $tagType -TagCommit $tagCommit -HeadCommit $headCommit
if ($tagVerdict.Ok) {
    Record "tag $tag" 'PASS' 'annotated tag 指向当前 HEAD'
} else {
    Record "tag $tag" 'BLOCKED' "未满足发布 tag 要求：$($tagVerdict.Reason)"
}

$publishedCrates = @()
$missingCrates = @()
$yankedCrates = @()
$queryErrors = @()
$ua = @{ 'User-Agent' = 'y901-release-readiness (github.com/901548/y901)' }
foreach ($crate in $crateNames) {
    try {
        $resp = Invoke-RestMethod -Uri "https://crates.io/api/v1/crates/$crate" -Headers $ua -TimeoutSec 15
        $matching = @($resp.versions | Where-Object { $_.num -eq $version })
        if ($matching.Count -eq 0) {
            $missingCrates += $crate
        } elseif (@($matching | Where-Object { $_.yanked }).Count -gt 0) {
            $yankedCrates += $crate
        } else {
            $publishedCrates += $crate
        }
    } catch {
        $status = 0
        if ($_.Exception.Response) { $status = [int]$_.Exception.Response.StatusCode }
        if ($status -eq 404) {
            $missingCrates += $crate
        } else {
            $queryErrors += "$crate(HTTP $status)"
        }
    }
}
if ($queryErrors.Count -gt 0) {
    Record 'crates.io 12 个 crate 是否已上传且未 yank' 'FAIL' ("查询失败：" + ($queryErrors -join ', '))
} elseif ($yankedCrates.Count -gt 0) {
    Record 'crates.io 12 个 crate 是否已上传且未 yank' 'FAIL' ("$version 已被 yank：" + ($yankedCrates -join ', '))
} elseif ($publishedCrates.Count -eq $crateNames.Count) {
    Record 'crates.io 12 个 crate 是否已上传且未 yank' 'PASS' ("12/12 crate 均为 $version / yanked=false")
} elseif ($publishedCrates.Count -eq 0) {
    $partial = if ($missingCrates.Count -gt 0) { $missingCrates -join ', ' } else { '12/12' }
    if ($PrePublish) {
        Record 'crates.io 12 个 crate 是否已上传且未 yank' 'SKIP' ("预发布模式：$version 尚未上传：$partial；将由本次 publish 完成")
    } else {
        Record 'crates.io 12 个 crate 是否已上传且未 yank' 'BLOCKED' ("$version 尚未上传：$partial（需用户授权）")
    }
} else {
    $partial = if ($missingCrates.Count -gt 0) {
        $missingCrates -join ', '
    } else {
        @($crateNames | Where-Object { $_ -notin $publishedCrates }) -join ', '
    }
    if ($PrePublish) {
        Record 'crates.io 12 个 crate 是否已上传且未 yank' 'SKIP' ("预发布模式：已上传 {0}/12；本次将补齐：{1}" -f $publishedCrates.Count, $partial)
    } else {
        Record 'crates.io 12 个 crate 是否已上传且未 yank' 'BLOCKED' ("已上传 {0}/12；尚未完成：{1}" -f $publishedCrates.Count, $partial)
    }
}

# 无障碍验收：拆成"语义树"、"实机播报"与"人耳主观听感"三层。
#
# 读屏器读的就是 UIA/AT-SPI 树，那棵树可以用 UIAutomationClient（或 AT-SPI 客户端）
# 程序化读出来 —— 所以"它要念什么"不必靠人耳。2026-11-28 就是这么做的一遍，
# 抓到 7 个真实缺陷（见 STATUS「续十」）。取证文件存在且新鲜 = 机器半过了。
$a11yCandidates = @()
foreach ($a11yDir in @(
    (Join-Path $root 'docs\evidence'),
    (Join-Path $root 'docs\evidence\cross-platform')
)) {
    $a11yCandidates += @(Get-ChildItem $a11yDir -Filter 'a11y-*.log' -File -ErrorAction SilentlyContinue |
        ForEach-Object {
            [pscustomobject]@{
                Name          = $_.Name
                FullName      = $_.FullName
                LastWriteTime = $_.LastWriteTime
                Text          = [System.IO.File]::ReadAllText($_.FullName)
            }
        })
}
$strictEvidence = [bool]($RequireReady -or $PrePublish)
$a11yHeads = @()
foreach ($candidate in $a11yCandidates) {
    $m = [regex]::Match([string]$candidate.Text, '(?m)^\s*HEAD\s*=\s*([0-9A-Fa-f]{7,40})\s*$')
    if ($m.Success) { $a11yHeads += $m.Groups[1].Value }
}
$a11yAcceptedHeads = Get-EvidenceAcceptedHeads `
    -CurrentHead $headCommit `
    -EvidenceHeads $a11yHeads `
    -Root $root
$a11ySelection = Select-A11yMachineEvidence `
    -Candidates $a11yCandidates `
    -Now (Get-Date) `
    -ExpectedHead $headCommit `
    -AcceptedHeads $a11yAcceptedHeads `
    -RequireHeadBinding:$strictEvidence
if ($a11ySelection.Reason -eq 'fresh') {
    $a11yNewest = $a11ySelection.Evidence
    $a11yAge = $a11ySelection.AgeDays
    $bindingNote = if ($a11ySelection.Bound) {
        'HEAD 已绑定'
    } else {
        '非发布：未绑定 HEAD/WORKTREE_DIRTY=0'
    }
    Record '无障碍树取证（机器，UIA/AT-SPI）' 'PASS' ("{0}（{1:N1} 天前）：语义树逐项核对过；{2}" -f $a11yNewest.Name, $a11yAge, $bindingNote)
} elseif ($a11ySelection.Reason -eq 'unbound') {
    Record '无障碍树取证（机器，UIA/AT-SPI）' 'FAIL' (
        "最新机器证据 {0} 未绑定当前 HEAD 或 WORKTREE_DIRTY!=0；发布前必须重取" -f $a11ySelection.Newest.Name
    )
} elseif ($a11ySelection.Reason -eq 'stale') {
    $a11yNewest = $a11ySelection.Newest
    $a11yAge = $a11ySelection.AgeDays
    Record '无障碍树取证（机器，UIA/AT-SPI）' 'FAIL' ("最新证据是 {0}（{1:N1} 天前）：改动过语义面就应重新取证" -f $a11yNewest.Name, $a11yAge)
} else {
    Record '无障碍树取证（机器，UIA/AT-SPI）' 'FAIL' '没有有效 a11y-*.log 取证：按 A11Y_ACCEPTANCE.md 跑一遍 UIA/AT-SPI 机器验收'
}

# 实机播报：真实 NVDA + UIA 动作 + 默认扬声器 WASAPI 回环 + 可选 ASR。
# 只认带 OK、非静音和 WAV hash 的专用证据；普通 speech.speak 日志不算。
$nvdaAudioLogs = @(Get-ChildItem (Join-Path $root 'docs\evidence\cross-platform') -Filter 'a11y-nvda-audio-*.log' -File -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending)
if ($nvdaAudioLogs.Count -gt 0) {
    $audioEvidence = $nvdaAudioLogs[0]
    $audioAge = ((Get-Date) - $audioEvidence.LastWriteTime).TotalDays
    $audioText = Get-Content -LiteralPath $audioEvidence.FullName -Raw -Encoding UTF8
    if ($audioAge -le 7 -and
        $audioText -match 'NVDA_AUDIO_SMOKE_OK' -and
        $audioText -match 'non_silent=True' -and
        $audioText -match 'sha256=[0-9A-Fa-f]{64}') {
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'PASS' ("{0}（{1:N1} 天前）" -f $audioEvidence.Name, $audioAge)
    } else {
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' '音频证据不完整或超过 7 天：跑 scripts/nvda-a11y-audio-smoke.ps1 -Asr'
    }
} else {
    Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' '没有 a11y-nvda-audio-*.log：跑 scripts/nvda-a11y-audio-smoke.ps1 -Asr'
}
Record '人耳主观听感（重音/停顿/自然度）' 'SKIP' 'ASR + 回环不冒充人耳；需要时由人复听同一段 WAV'

# Linux 验收：Windows 跑不了，但可以查**证据文件是否新鲜**（7 天内 = 可接受）。
# **只认 `linux-verify-*.log`**：这个检查的语义是"最近在 Linux 上真跑过验收"。
# 之前写成 `*.log` → 任何新日志（例如本轮新增的 `wasm-tests-2026-11-30.log`）
# 都会被当成"Linux 验收证据"，从而**在没有 Linux 复验的情况下放行发布**（2026-11-30 实测抓到）。
$linuxLogs = @(Get-ChildItem (Join-Path $root 'docs\evidence\cross-platform') -Filter 'linux-verify-*.log' -File -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending)
if ($linuxLogs.Count -gt 0) {
    $newest = $linuxLogs[0]
    $ageDays = ((Get-Date) - $newest.LastWriteTime).TotalDays
    $linuxText = Get-Content -LiteralPath $newest.FullName -Raw -Encoding UTF8
    $linuxHeadMatch = [regex]::Match($linuxText, '(?m)^HEAD=([0-9A-Fa-f]{7,40})$')
    $linuxAcceptedHeads = Get-EvidenceAcceptedHeads `
        -CurrentHead $headCommit `
        -EvidenceHeads @($linuxHeadMatch.Groups[1].Value) `
        -Root $root
    $linuxVerdict = Test-LinuxEvidenceText -Text $linuxText -ExpectedHead $headCommit -AcceptedHeads $linuxAcceptedHeads
    if ($ageDays -le 7 -and $linuxVerdict.Ok) {
        Record 'Linux 验收证据（7 天内）' 'PASS' ("{0}（{1:N1} 天前）：最终行 LINUX VERIFY: OK" -f $newest.Name, $ageDays)
    } elseif ($ageDays -le 7 -and $linuxVerdict.Blocked) {
        Record 'Linux 验收证据（HEAD 绑定）' 'BLOCKED' ("{0}：{1}" -f $newest.Name, $linuxVerdict.Reason)
    } elseif ($ageDays -gt 7) {
        Record 'Linux 验收证据（7 天内）' 'FAIL' ("最新是 {0}（{1:N1} 天前）：发布前在 Linux 上重跑 scripts/linux-verify.sh" -f $newest.Name, $ageDays)
    } else {
        Record 'Linux 验收证据（7 天内）' 'FAIL' ("{0} 内容不是完整通过：{1}" -f $newest.Name, $linuxVerdict.Reason)
    }
} else {
    Record 'Linux 验收证据（7 天内）' 'FAIL' '没有 docs/evidence/cross-platform/linux-verify-*.log：必须在 Linux 上跑一次 linux-verify.sh'
}

# ---------------------------------------------------------------- 汇总
Write-Host ''
Write-Host '=== 汇总 ==='
foreach ($group in ($results | Group-Object Status | Sort-Object Name)) {
    $names = ($group.Group | ForEach-Object { $_.Name }) -join "; "
    Write-Host ("{0}: {1}" -f $group.Name, $names)
}
$fails = @($results | Where-Object { $_.Status -eq 'FAIL' })
$blocked = @($results | Where-Object { $_.Status -eq 'BLOCKED' })
Write-Host ''
$outcome = Get-ReadinessOutcome -FailCount $fails.Count -CriticalSkipCount $criticalSkips -BlockedCount $blocked.Count -RequireReady ([bool]$RequireReady)
if ($outcome.ExitCode -ne 0) {
    Write-Host $outcome.Message
    Pop-Location
    exit $outcome.ExitCode
}
Write-Host ("RELEASE READINESS: 自动项全部通过；仍有 {0} 项需要人工/授权（见上）" -f $blocked.Count)
Pop-Location
exit 0
