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
#     （严格发布：gate 自动带 -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence）
#
# 退出码：0 = 自动项全绿（人工项仍会列出）；1 = 有自动项失败；
#         2 = 明确跳过了发布必需检查（例如 -SkipGate），或 -RequireReady / -PrePublish
#             严格模式下仍有 BLOCKED。
# **它不会发布任何东西**，也不打 tag、不推送。
param(
    [switch]$SkipGate,
    # 快速本地检查可跳过真实 Chrome smoke；发布级检查默认必须跑。
    [switch]$SkipWebSmoke,
    [switch]$SkipPackaging,
    [switch]$Online,
    [switch]$RequireReady,
    [switch]$PrePublish,
    [string]$BaselineTag = '',
    # GitHub run identity. Defaults come from CI; local release checks must
    # either inherit them or pass these explicitly.
    [string]$ExpectedRunId = $env:GITHUB_RUN_ID,
    [string]$ExpectedRunAttempt = $env:GITHUB_RUN_ATTEMPT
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

function Test-PrePublishGateEvidence {
    param([string]$Output)
    return [pscustomobject]@{
        A11yPass    = [bool]($Output -match '(?m)^\[a11y-smoke\] A11Y SMOKE: PASS\s*$')
        A11ySkip    = [bool]($Output -match '(?m)^\[a11y-smoke\] A11Y SMOKE: SKIP\s*$')
        WorkbenchPass = [bool]($Output -match '(?m)^\[gate\] ok: Workbench release Web smoke passed\s*$')
        WebPerfPass = [bool]($Output -match '(?m)^\[web-perf\] overall: PASS \(enforce=True\)\s*$')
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
        'SESSION_IGNORED',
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

function Test-NvdaAudioEvidence {
    param(
        [string]$Text,
        [string]$ExpectedHead,
        [string[]]$AcceptedHeads = @(),
        [switch]$RequireHeadBinding,
        [datetime]$NowUtc = [datetime]::UtcNow
    )

    $binding = Test-A11yMachineEvidenceHead `
        -Text $Text `
        -ExpectedHead $ExpectedHead `
        -AcceptedHeads $AcceptedHeads
    $resultOk = $Text -match '(?m)^NVDA_AUDIO_SMOKE_OK\s*$'
    $silenceOk = $Text -match '(?m)^non_silent=True\s*$'
    # 发布时间只认证据自己写入的 generated_at；缺失或不可解析直接失败，
    # 不能退回文件 mtime，否则拷贝/checkout 会伪造新鲜度。
    $generatedMatches = [regex]::Matches(
        $Text,
        '(?m)^\s*generated_at=(.+?)\s*$'
    )
    $generatedAt = $null
    $timestampOk = $false
    if ($generatedMatches.Count -eq 1) {
        $parsedGenerated = [datetime]::MinValue
        if ([datetime]::TryParse(
                $generatedMatches[0].Groups[1].Value.Trim(),
                [System.Globalization.CultureInfo]::InvariantCulture,
                [System.Globalization.DateTimeStyles]::RoundtripKind,
                [ref]$parsedGenerated)) {
            $generatedAt = $parsedGenerated.ToUniversalTime()
            $timestampOk = $true
        }
    }
    $ageDays = $null
    $future = $false
    $fresh = $false
    if ($timestampOk) {
        $rawAge = ($NowUtc.ToUniversalTime() - $generatedAt).TotalDays
        $ageDays = [math]::Max($rawAge, 0.0)
        $future = $rawAge -lt (-5.0 / (24.0 * 60.0))
        $fresh = (-not $future) -and ($rawAge -le 7.0)
    }
    $wavHash = [regex]::Match($Text, '(?m)^sha256=([0-9A-Fa-f]{64})\s*$').Groups[1].Value
    $scriptHash = [regex]::Match($Text, '(?m)^SCRIPT_SHA256=([0-9A-Fa-f]{64})\s*$').Groups[1].Value
    $nvdaHash = [regex]::Match($Text, '(?m)^NVDA_SHA256=([0-9A-Fa-f]{64})\s*$').Groups[1].Value
    $demoHash = [regex]::Match($Text, '(?m)^DEMO_SHA256=([0-9A-Fa-f]{64})\s*$').Groups[1].Value
    $wavPath = [regex]::Match($Text, '(?m)^wav=(.+?)\s*$').Groups[1].Value
    $scriptPath = [regex]::Match($Text, '(?m)^SCRIPT_PATH=(.+?)\s*$').Groups[1].Value.Trim()
    $nvdaPath = [regex]::Match($Text, '(?m)^NVDA_PATH=(.+?)\s*$').Groups[1].Value.Trim()
    $demoPath = [regex]::Match($Text, '(?m)^DEMO_PATH=(.+?)\s*$').Groups[1].Value.Trim()
    $wavHashMatches = $null
    if ($wavHash -and $wavPath -and (Test-Path -LiteralPath $wavPath)) {
        $actualWavHash = (Get-FileHash -LiteralPath $wavPath -Algorithm SHA256).Hash
        $wavHashMatches = $actualWavHash -eq $wavHash
    }
    $scriptHashMatches = $null
    if ($scriptHash -and $scriptPath -and (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        $scriptHashMatches = (Get-FileHash -LiteralPath $scriptPath -Algorithm SHA256).Hash -eq $scriptHash
    }
    $nvdaHashMatches = $null
    if ($nvdaHash -and $nvdaPath -and (Test-Path -LiteralPath $nvdaPath -PathType Leaf)) {
        $nvdaHashMatches = (Get-FileHash -LiteralPath $nvdaPath -Algorithm SHA256).Hash -eq $nvdaHash
    }
    $demoHashMatches = $null
    if ($demoHash -and $demoPath -and (Test-Path -LiteralPath $demoPath -PathType Leaf)) {
        $demoHashMatches = (Get-FileHash -LiteralPath $demoPath -Algorithm SHA256).Hash -eq $demoHash
    }
    $hashOk = -not [string]::IsNullOrWhiteSpace($wavHash) -and
        -not [string]::IsNullOrWhiteSpace($scriptHash) -and
        -not [string]::IsNullOrWhiteSpace($nvdaHash) -and
        -not [string]::IsNullOrWhiteSpace($demoHash) -and
        ($scriptHashMatches -eq $true) -and
        ($nvdaHashMatches -eq $true) -and
        ($demoHashMatches -eq $true) -and
        ($null -eq $wavHashMatches -or $wavHashMatches)
    $wavOk = (-not $RequireHeadBinding) -or ($wavHashMatches -eq $true)
    $asrSection = [regex]::Match(
        $Text,
        '(?ms)^## ASR\s*(.*?)(?=^## |\z)'
    ).Groups[1].Value
    $asrOk = $asrSection -match '(?m)^model=' -and
        $asrSection -match '(?m)^json=' -and
        $asrSection -match '(?m)^\[\d+(?:\.\d+)?-\d+(?:\.\d+)?\]'
    $headOk = (-not $RequireHeadBinding) -or $binding.Ok
    return [pscustomobject]@{
        Ok              = $resultOk -and $silenceOk -and $hashOk -and $wavOk -and $asrOk -and $headOk -and $timestampOk -and $fresh
        HeadOk          = $binding.Ok
        Head            = $binding.Head
        Dirty           = $binding.Dirty
        TimestampOk     = $timestampOk
        GeneratedAt     = $generatedAt
        AgeDays         = $ageDays
        Future          = $future
        Fresh           = $fresh
        ResultOk        = $resultOk
        SilenceOk       = $silenceOk
        HashOk          = $hashOk
        WavOk           = $wavOk
        WavHashMatches  = $wavHashMatches
        ScriptHashMatches = $scriptHashMatches
        NvdaHashMatches = $nvdaHashMatches
        DemoHashMatches = $demoHashMatches
        AsrOk           = $asrOk
    }
}

function Get-PngCrc32 {
    param(
        [byte[]]$Bytes,
        [int]$Offset,
        [int]$Count
    )

    [uint32]$crc = [uint32]::MaxValue
    $end = $Offset + $Count
    for ($i = $Offset; $i -lt $end; $i++) {
        $crc = [uint32]($crc -bxor [uint32]$Bytes[$i])
        for ($bit = 0; $bit -lt 8; $bit++) {
            if (($crc -band 1) -ne 0) {
                $crc = [uint32](([uint32]3988292384) -bxor ($crc -shr 1))
            } else {
                $crc = [uint32]($crc -shr 1)
            }
        }
    }
    return [uint32]($crc -bxor [uint32]::MaxValue)
}

function Get-PngEvidenceHeader {
    param([string]$Path)

    if ([string]::IsNullOrWhiteSpace($Path) -or
        -not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $null
    }
    try {
        $bytes = [System.IO.File]::ReadAllBytes($Path)
    } catch {
        return $null
    }
    if ($bytes.Length -lt 45) {
        return $null
    }
    $signature = @(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    for ($i = 0; $i -lt $signature.Count; $i++) {
        if ($bytes[$i] -ne $signature[$i]) {
            return $null
        }
    }

    $offset = 8
    $width = [uint32]0
    $height = [uint32]0
    $bitDepth = 0
    $colorType = 0
    $interlace = 0
    $sawIhdr = $false
    $sawIdat = $false
    $sawIend = $false
    while (($offset + 12) -le $bytes.Length) {
        $chunkLength =
            ([uint32]$bytes[$offset] -shl 24) -bor
            ([uint32]$bytes[$offset + 1] -shl 16) -bor
            ([uint32]$bytes[$offset + 2] -shl 8) -bor
            [uint32]$bytes[$offset + 3]
        if (([int64]$offset + 12 + [int64]$chunkLength) -gt $bytes.Length) {
            return $null
        }
        $chunkType = [System.Text.Encoding]::ASCII.GetString($bytes, $offset + 4, 4)
        $crcOffset = $offset + 8 + [int]$chunkLength
        $expectedCrc =
            ([uint32]$bytes[$crcOffset] -shl 24) -bor
            ([uint32]$bytes[$crcOffset + 1] -shl 16) -bor
            ([uint32]$bytes[$crcOffset + 2] -shl 8) -bor
            [uint32]$bytes[$crcOffset + 3]
        $actualCrc = Get-PngCrc32 `
            -Bytes $bytes `
            -Offset ($offset + 4) `
            -Count (4 + [int]$chunkLength)
        if ([uint32]$actualCrc -ne [uint32]$expectedCrc) {
            return $null
        }

        if (-not $sawIhdr) {
            $ihdrType = $chunkType
            if ($chunkLength -ne 13 -or $ihdrType -ne 'IHDR') {
                return $null
            }
            $width =
                ([uint32]$bytes[$offset + 8] -shl 24) -bor
                ([uint32]$bytes[$offset + 9] -shl 16) -bor
                ([uint32]$bytes[$offset + 10] -shl 8) -bor
                [uint32]$bytes[$offset + 11]
            $height =
                ([uint32]$bytes[$offset + 12] -shl 24) -bor
                ([uint32]$bytes[$offset + 13] -shl 16) -bor
                ([uint32]$bytes[$offset + 14] -shl 8) -bor
                [uint32]$bytes[$offset + 15]
            if ($width -lt 1 -or $width -gt 10000 -or $height -lt 1 -or $height -gt 10000) {
                return $null
            }
            $bitDepth = [int]$bytes[$offset + 16]
            $colorType = [int]$bytes[$offset + 17]
            $interlace = [int]$bytes[$offset + 20]
            # Only the 8-bit RGB/RGBA, non-interlaced subset is accepted for
            # IME screenshots. This is what System.Drawing writes and keeps
            # the pixel decoder below unambiguous.
            if ($bitDepth -ne 8 -or
                ($colorType -ne 2 -and $colorType -ne 6) -or
                $interlace -ne 0) {
                return $null
            }
            $sawIhdr = $true
        } elseif ($chunkType -eq 'IHDR') {
            return $null
        }

        if ($chunkType -eq 'IDAT') {
            $sawIdat = $true
        }

        if ($chunkType -eq 'IEND') {
            $iendLength = $chunkLength
            $iendType = $chunkType
            if ($iendLength -ne 0 -or $iendType -ne 'IEND') {
                return $null
            }
            $offset += 12 + [int]$chunkLength
            $sawIend = $true
            break
        }
        $offset += 12 + [int]$chunkLength
    }
    if (-not $sawIhdr -or -not $sawIdat -or -not $sawIend -or $offset -ne $bytes.Length) {
        return $null
    }

    return [pscustomobject]@{
        Width     = [int]$width
        Height    = [int]$height
        Bytes     = $bytes.Length
        HasIdat   = $sawIdat
        BitDepth  = $bitDepth
        ColorType = $colorType
        Interlace = $interlace
    }
}

function Get-PngPixelStats {
    param([string]$Path)

    if ([string]::IsNullOrWhiteSpace($Path) -or
        -not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return $null
    }
    try {
        Add-Type -AssemblyName System.Drawing -ErrorAction Stop
        $image = [System.Drawing.Image]::FromFile($Path)
        try {
            $bitmap = [System.Drawing.Bitmap]$image
            $width = [int]$bitmap.Width
            $height = [int]$bitmap.Height
            if ($width -lt 1 -or $height -lt 1) {
                return $null
            }
            # A fixed grid keeps preedit/committed samples directly comparable
            # even when the captured rectangles have different dimensions.
            $stride = 4
            $colors = @{}
            $samples = New-Object 'System.Collections.Generic.List[object]'
            for ($y = 0; $y -lt $height; $y += $stride) {
                for ($x = 0; $x -lt $width; $x += $stride) {
                    $argb = [int]$bitmap.GetPixel($x, $y).ToArgb()
                    $colors[$argb] = $true
                    $samples.Add([pscustomobject]@{
                        X    = $x
                        Y    = $y
                        Argb = $argb
                    })
                }
            }
            return [pscustomobject]@{
                Width          = $width
                Height         = $height
                DistinctColors = $colors.Count
                Samples        = $samples
            }
        } finally {
            $image.Dispose()
        }
    } catch {
        return $null
    }
}

function Compare-PngPixelStats {
    param(
        [object]$Left,
        [object]$Right
    )

    if ($null -eq $Left -or $null -eq $Right) {
        return $null
    }
    $rightMap = @{}
    foreach ($sample in $Right.Samples) {
        $rightMap[('{0},{1}' -f $sample.X, $sample.Y)] = $sample.Argb
    }
    $common = 0
    $different = 0
    foreach ($sample in $Left.Samples) {
        $key = '{0},{1}' -f $sample.X, $sample.Y
        if (-not $rightMap.ContainsKey($key)) {
            continue
        }
        $common++
        if ([int]$rightMap[$key] -ne [int]$sample.Argb) {
            $different++
        }
    }
    return [pscustomobject]@{
        Common    = $common
        Different = $different
    }
}

function Test-Win32ImeEvidence {
    param(
        [object]$Result,
        [string]$EvidenceText,
        [string]$ExpectedHead,
        [string[]]$AcceptedHeads = @(),
        [switch]$RequireHeadBinding,
        [string]$PreeditPath = '',
        [string]$CommittedPath = ''
    )

    if ($null -eq $Result) {
        return [pscustomobject]@{ Ok = $false; HeadOk = $false; Reason = 'result JSON missing' }
    }
    $prov = $Result.provenance
    $head = [string]$prov.head
    $dirtyText = [string]$prov.worktreeDirty
    $dirty = if ($dirtyText -match '^\d+$') { [int]$dirtyText } else { -1 }
    $accepted = @($AcceptedHeads | ForEach-Object { ([string]$_).Trim() })
    $headMatches = (-not [string]::IsNullOrWhiteSpace($head)) -and
        (-not [string]::IsNullOrWhiteSpace($ExpectedHead)) -and
        (($head -eq $ExpectedHead.Trim()) -or ($accepted -contains $head))
    $headOk = $headMatches -and ($dirty -eq 0)
    $scriptHash = ([string]$prov.scriptSha256).ToUpperInvariant()
    $executableHash = ([string]$prov.executableSha256).ToUpperInvariant()
    $scriptPath = ([string]$prov.scriptPath).Trim()
    $executablePath = ([string]$prov.executablePath).Trim()
    $scriptHashMatches = $null
    if ($scriptHash -match '^[0-9A-F]{64}$' -and
        $scriptPath -and (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        $scriptHashMatches =
            (Get-FileHash -LiteralPath $scriptPath -Algorithm SHA256).Hash -eq $scriptHash
    }
    $executableHashMatches = $null
    if ($executableHash -match '^[0-9A-F]{64}$' -and
        $executablePath -and (Test-Path -LiteralPath $executablePath -PathType Leaf)) {
        $executableHashMatches =
            (Get-FileHash -LiteralPath $executablePath -Algorithm SHA256).Hash -eq $executableHash
    }
    $hashOk = ($scriptHashMatches -eq $true) -and ($executableHashMatches -eq $true)
    $requiredChecks = @(
        'candidateVisible',
        'candidateBoundToTarget',
        'candidateNearInput',
        'preeditNotCommitted',
        'focusSwitchClearedPreedit',
        'focusRoundTripClean',
        'compositionAfterRoundTrip',
        'candidateFollowsCaret',
        'selectAllReplacement',
        'backspaceSingleCommit'
    )
    $checksOk = $true
    foreach ($name in $requiredChecks) {
        if ($Result.checks.$name -ne $true) { $checksOk = $false }
    }
    # 四个 ID 必须是 >0 的十进制整数；否则 $null -eq $null 会让缺字段的证据通过。
    $candidateFieldsOk = $true
    foreach ($candidateField in @('processId', 'threadId', 'targetProcessId', 'targetThreadId')) {
        $candidateValue = [string]$Result.candidate.$candidateField
        if ($candidateValue -notmatch '^\d+$' -or [int64]$candidateValue -le 0) {
            $candidateFieldsOk = $false
        }
    }
    $candidateOk = $candidateFieldsOk -and
        $Result.candidate.boundToTarget -eq $true -and
        [int64]$Result.candidate.processId -eq [int64]$Result.candidate.targetProcessId -and
        [int64]$Result.candidate.threadId -eq [int64]$Result.candidate.targetThreadId
    $shotOk = $true
    $preeditStats = $null
    $committedStats = $null
    foreach ($entry in @(
        @{ Object = $Result.screenshots.preedit; Path = $PreeditPath; Label = 'preedit' },
        @{ Object = $Result.screenshots.committed; Path = $CommittedPath; Label = 'committed' }
    )) {
        $shot = $entry.Object
        if ($null -eq $shot -or
            [int]$shot.bytes -le 0 -or
            [int]$shot.width -le 0 -or
            [int]$shot.height -le 0 -or
            ([string]$shot.sha256) -notmatch '^[0-9A-Fa-f]{64}$' -or
            [string]::IsNullOrWhiteSpace($entry.Path) -or
            -not (Test-Path -LiteralPath $entry.Path)) {
            $shotOk = $false
            continue
        }
        $actualBytes = (Get-Item -LiteralPath $entry.Path).Length
        $actualHash = (Get-FileHash -LiteralPath $entry.Path -Algorithm SHA256).Hash
        $actualPng = Get-PngEvidenceHeader -Path $entry.Path
        if ($actualBytes -ne [int]$shot.bytes -or
            $actualHash -ne [string]$shot.sha256 -or
            $null -eq $actualPng -or
            $actualPng.Width -ne [int]$shot.width -or
            $actualPng.Height -ne [int]$shot.height -or
            -not $actualPng.HasIdat) {
            $shotOk = $false
            continue
        }
        $stats = Get-PngPixelStats -Path $entry.Path
        if ($entry.Label -eq 'preedit') {
            $preeditStats = $stats
        } else {
            $committedStats = $stats
        }
        if ($null -eq $stats -or
            $stats.Width -ne [int]$shot.width -or
            $stats.Height -ne [int]$shot.height -or
            $stats.Width -lt 32 -or
            $stats.Height -lt 16 -or
            $stats.DistinctColors -lt 3) {
            $shotOk = $false
        }
    }
    $pixelDiff = Compare-PngPixelStats -Left $preeditStats -Right $committedStats
    if ($null -eq $pixelDiff -or
        $pixelDiff.Common -lt 16 -or
        $pixelDiff.Different -lt [Math]::Max(4, [int]($pixelDiff.Common * 0.01))) {
        $shotOk = $false
    }
    $markerOk = $EvidenceText.TrimEnd().EndsWith(
        'WIN32_IME_SMOKE_OK',
        [System.StringComparison]::Ordinal
    )
    $commonPixels = 0
    $differentPixels = 0
    if ($null -ne $pixelDiff) {
        $commonPixels = $pixelDiff.Common
        $differentPixels = $pixelDiff.Different
    }
    $modeOk = [string]$Result.mode -eq 'win32-ime-acceptance'
    $headGate = (-not $RequireHeadBinding) -or $headOk
    return [pscustomobject]@{
        Ok         = $modeOk -and $headGate -and $hashOk -and $checksOk -and $candidateOk -and $shotOk -and $markerOk
        HeadOk     = $headOk
        Head       = $head
        Dirty      = $dirty
        HashOk     = $hashOk
        ScriptHashMatches = $scriptHashMatches
        ExecutableHashMatches = $executableHashMatches
        ChecksOk   = $checksOk
        CandidateOk = $candidateOk
        ScreenshotOk = $shotOk
        ScreenshotCommonPixels = $commonPixels
        ScreenshotDifferentPixels = $differentPixels
        MarkerOk   = $markerOk
        ModeOk     = $modeOk
    }
}

function Test-Win32ImeSkipEvidence {
    param(
        [object]$Result,
        [string]$ExpectedHead,
        [string[]]$AcceptedHeads = @(),
        [switch]$RequireHeadBinding
    )

    if ($null -eq $Result) {
        return [pscustomobject]@{
            Ok = $false
            HeadOk = $false
            ModeOk = $false
            StatusOk = $false
            ReasonOk = $false
            HashOk = $false
        }
    }
    $prov = $Result.provenance
    $head = [string]$prov.head
    $dirtyText = [string]$prov.worktreeDirty
    $dirty = if ($dirtyText -match '^\d+$') { [int]$dirtyText } else { -1 }
    $accepted = @($AcceptedHeads | ForEach-Object { ([string]$_).Trim() })
    $headMatches = (-not [string]::IsNullOrWhiteSpace($head)) -and
        (-not [string]::IsNullOrWhiteSpace($ExpectedHead)) -and
        (($head -eq $ExpectedHead.Trim()) -or ($accepted -contains $head))
    $headOk = $headMatches -and ($dirty -eq 0)
    $modeOk = [string]$Result.mode -eq 'win32-ime-skip'
    $statusOk = [string]$Result.status -eq 'SKIP'
    $reasonOk = -not [string]::IsNullOrWhiteSpace([string]$Result.reason)
    $scriptHash = ([string]$prov.scriptSha256).ToUpperInvariant()
    $scriptPath = ([string]$prov.scriptPath).Trim()
    $scriptHashMatches = $null
    if ($scriptHash -match '^[0-9A-F]{64}$' -and
        $scriptPath -and (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        $scriptHashMatches =
            (Get-FileHash -LiteralPath $scriptPath -Algorithm SHA256).Hash -eq $scriptHash
    }
    $hashOk = $scriptHashMatches -eq $true
    $headGate = (-not $RequireHeadBinding) -or $headOk
    return [pscustomobject]@{
        Ok       = $modeOk -and $statusOk -and $reasonOk -and $hashOk -and $headGate
        HeadOk   = $headOk
        Head     = $head
        Dirty    = $dirty
        ModeOk   = $modeOk
        StatusOk = $statusOk
        ReasonOk = $reasonOk
        HashOk   = $hashOk
        ScriptHashMatches = $scriptHashMatches
    }
}

function Get-EvidenceAgeInfo {
    param(
        [object]$Result,
        [datetime]$FileTimeUtc,
        [datetime]$NowUtc
    )

    # 优先使用证据自己记录的时间；只有解析失败才退回文件 mtime，避免拷贝/
    # checkout 重置 mtime 后把旧证据当成“新鲜”。
    $stamp = $null
    $source = 'mtime'
    foreach ($text in @(
        [string]$Result.timestampUtc,
        [string]$Result.provenance.generatedAtUtc
    )) {
        if ([string]::IsNullOrWhiteSpace($text)) { continue }
        $parsed = [datetime]::MinValue
        if ([datetime]::TryParse(
                $text,
                [System.Globalization.CultureInfo]::InvariantCulture,
                [System.Globalization.DateTimeStyles]::RoundtripKind,
                [ref]$parsed)) {
            $stamp = $parsed.ToUniversalTime()
            $source = 'embedded'
            break
        }
    }
    if ($null -eq $stamp) {
        $stamp = $FileTimeUtc.ToUniversalTime()
    }
    $rawAge = ($NowUtc.ToUniversalTime() - $stamp).TotalDays
    $futureSkewDays = 5.0 / (24.0 * 60.0)
    $future = $rawAge -lt (-1.0 * $futureSkewDays)
    return [pscustomobject]@{
        TimestampUtc = $stamp
        RawAgeDays   = $rawAge
        AgeDays      = [math]::Max($rawAge, 0.0)
        Source       = $source
        Future       = $future
        Fresh        = (-not $future) -and ($rawAge -le 7.0)
    }
}

function Get-Win32ImeCompanionPaths {
    param([System.IO.FileInfo]$File)

    $dir = $File.DirectoryName
    $match = [regex]::Match($File.Name, '^win32-ime-result-(\d{4}-\d{2}-\d{2})\.json$')
    if ($match.Success) {
        $date = $match.Groups[1].Value
        return [pscustomobject]@{
            Archived  = $true
            Log       = Join-Path $dir "win32-ime-acceptance-$date.log"
            Preedit   = Join-Path $dir "win32-ime-preedit-$date.png"
            Committed = Join-Path $dir "win32-ime-committed-$date.png"
        }
    }
    return [pscustomobject]@{
        Archived  = $false
        Log       = Join-Path $dir 'win32-ime-acceptance.log'
        Preedit   = Join-Path $dir 'win32-ime-preedit.png'
        Committed = Join-Path $dir 'win32-ime-committed.png'
    }
}

function Get-Win32ImeResultFiles {
    param([string]$Root)

    $files = @(
        Get-ChildItem (Join-Path $Root 'docs\evidence\cross-platform') `
            -Filter 'win32-ime-result-*.json' -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^win32-ime-result-\d{4}-\d{2}-\d{2}\.json$' }
    )
    $working = Join-Path $Root 'target\win32-ime\win32-ime-result.json'
    if (Test-Path -LiteralPath $working -PathType Leaf) {
        $files += Get-Item -LiteralPath $working
    }
    return @($files)
}

function Select-Win32ImeEvidence {
    param(
        [object[]]$ResultFiles = @(),
        [object[]]$SkipFiles = @(),
        [string]$ExpectedHead = '',
        [string[]]$AcceptedHeads = @(),
        [datetime]$NowUtc = [datetime]::UtcNow,
        [switch]$RequireHeadBinding
    )

    $candidates = @()
    foreach ($file in @($ResultFiles)) {
        if ($null -eq $file) { continue }
        $paths = Get-Win32ImeCompanionPaths -File $file
        $logText = if (Test-Path -LiteralPath $paths.Log -PathType Leaf) {
            Get-Content -LiteralPath $paths.Log -Raw -Encoding UTF8
        } else {
            ''
        }
        $parsed = $null
        try {
            $parsed = Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8 |
                ConvertFrom-Json
        } catch {}
        $age = Get-EvidenceAgeInfo -Result $parsed -FileTimeUtc $file.LastWriteTimeUtc -NowUtc $NowUtc
        $verdict = Test-Win32ImeEvidence `
            -Result $parsed `
            -EvidenceText $logText `
            -ExpectedHead $ExpectedHead `
            -AcceptedHeads $AcceptedHeads `
            -RequireHeadBinding:$RequireHeadBinding `
            -PreeditPath $paths.Preedit `
            -CommittedPath $paths.Committed
        $candidates += [pscustomobject]@{
            File      = $file
            Name      = $file.Name
            Archived  = [bool]$paths.Archived
            Result    = $parsed
            Age       = $age
            Verdict   = $verdict
            ValidPass = [bool]($verdict.Ok -and $age.Fresh)
        }
    }

    # PASS-FIRST: 新鲜有效的 PASS 永远优先；只有不存在时才回退到 SKIP。
    $validPass = @($candidates | Where-Object { $_.ValidPass })
    if ($validPass.Count -gt 0) {
        $best = @(
            $validPass |
                Sort-Object `
                    @{ Expression = { $_.Age.TimestampUtc }; Descending = $true },
                    @{ Expression = { $_.Archived }; Descending = $true }
        )[0]
        return [pscustomobject]@{
            Status     = 'PASS'
            Kind       = 'PASS'
            Name       = $best.Name
            Archived   = $best.Archived
            Age        = $best.Age
            Verdict    = $best.Verdict
            SkipReason = ''
            Reason     = ''
        }
    }

    # SKIP-FALLBACK: 没有有效 PASS 时才看环境 SKIP；它只产生 BLOCKED/FAIL。
    $skipCandidates = @()
    foreach ($file in @($SkipFiles)) {
        if ($null -eq $file) { continue }
        $parsed = $null
        try {
            $parsed = Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8 |
                ConvertFrom-Json
        } catch {}
        $age = Get-EvidenceAgeInfo -Result $parsed -FileTimeUtc $file.LastWriteTimeUtc -NowUtc $NowUtc
        $verdict = Test-Win32ImeSkipEvidence `
            -Result $parsed `
            -ExpectedHead $ExpectedHead `
            -AcceptedHeads $AcceptedHeads `
            -RequireHeadBinding:$RequireHeadBinding
        $skipCandidates += [pscustomobject]@{
            File    = $file
            Name    = $file.Name
            Result  = $parsed
            Age     = $age
            Verdict = $verdict
        }
    }
    if ($skipCandidates.Count -gt 0) {
        $skip = @(
            $skipCandidates |
                Sort-Object @{ Expression = { $_.Age.TimestampUtc }; Descending = $true }
        )[0]
        if ($skip.Age.Fresh -and $skip.Verdict.Ok) {
            return [pscustomobject]@{
                Status     = 'BLOCKED'
                Kind       = 'SKIP'
                Name       = $skip.Name
                Archived   = $true
                Age        = $skip.Age
                Verdict    = $skip.Verdict
                SkipReason = [string]$skip.Result.reason
                Reason     = ''
            }
        }
        $missing = @()
        if (-not $skip.Verdict.ModeOk) { $missing += 'mode' }
        if (-not $skip.Verdict.StatusOk) { $missing += 'status' }
        if (-not $skip.Verdict.ReasonOk) { $missing += 'reason' }
        if (-not $skip.Verdict.HashOk) { $missing += '脚本 hash' }
        if ($skip.Age.Future) { $missing += '时间戳在未来' }
        elseif (-not $skip.Age.Fresh) { $missing += '超过 7 天' }
        if ($missing.Count -eq 0) {
            return [pscustomobject]@{
                Status     = 'FAIL'
                Kind       = 'SKIP'
                Name       = $skip.Name
                Archived   = $true
                Age        = $skip.Age
                Verdict    = $skip.Verdict
                SkipReason = ''
                Reason     = ("{0} 未绑定当前 HEAD 或 WORKTREE_DIRTY!=0；发布前必须在干净树重取" -f $skip.Name)
            }
        }
        return [pscustomobject]@{
            Status     = 'FAIL'
            Kind       = 'SKIP'
            Name       = $skip.Name
            Archived   = $true
            Age        = $skip.Age
            Verdict    = $skip.Verdict
            SkipReason = ''
            Reason     = ("IME SKIP 证据不完整：{0}；跑 scripts/win32-ime-acceptance.ps1" -f ($missing -join '、'))
        }
    }

    if ($candidates.Count -gt 0) {
        $newest = @(
            $candidates |
                Sort-Object @{ Expression = { $_.Age.TimestampUtc }; Descending = $true }
        )[0]
        $verdict = $newest.Verdict
        $missing = @()
        if (-not $verdict.ModeOk) { $missing += 'mode' }
        if (-not $verdict.HashOk) { $missing += '脚本/构建 hash' }
        if (-not $verdict.ChecksOk) { $missing += '十项 checks' }
        if (-not $verdict.CandidateOk) { $missing += '候选窗 PID/TID' }
        if (-not $verdict.ScreenshotOk) { $missing += '截图 bytes/SHA-256' }
        if (-not $verdict.MarkerOk) { $missing += 'WIN32_IME_SMOKE_OK' }
        if ($newest.Age.Future) { $missing += '时间戳在未来' }
        elseif (-not $newest.Age.Fresh) { $missing += '超过 7 天' }
        if ($missing.Count -eq 0) {
            return [pscustomobject]@{
                Status     = 'FAIL'
                Kind       = 'PASS'
                Name       = $newest.Name
                Archived   = $newest.Archived
                Age        = $newest.Age
                Verdict    = $verdict
                SkipReason = ''
                Reason     = ("{0} 未绑定当前 HEAD 或 WORKTREE_DIRTY!=0；发布前必须重取" -f $newest.Name)
            }
        }
        return [pscustomobject]@{
            Status     = 'FAIL'
            Kind       = 'PASS'
            Name       = $newest.Name
            Archived   = $newest.Archived
            Age        = $newest.Age
            Verdict    = $verdict
            SkipReason = ''
            Reason     = ("IME 证据不完整：{0}；跑 scripts/win32-ime-acceptance.ps1" -f ($missing -join '、'))
        }
    }

    return [pscustomobject]@{
        Status     = 'FAIL'
        Kind       = 'MISSING'
        Name       = ''
        Archived   = $false
        Age        = (Get-EvidenceAgeInfo -Result $null -FileTimeUtc ([datetime]::UtcNow) -NowUtc $NowUtc)
        Verdict    = $null
        SkipReason = ''
        Reason     = '没有 win32-ime-result-*.json；跑 scripts/win32-ime-acceptance.ps1'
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
            Message  = "RELEASE READINESS: BLOCKED（$BlockedCount 项必须人工/凭据/证据完成，严格模式不接受）"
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
$gateVerdict = $null
$gateOut = ''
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
    if ($PrePublish) {
        # 发布级 readiness 必须把 opt-in 的 A11y / WebPerf 也纳入同一次 gate；
        # gate 内部固定先跑 WebSmoke、再跑 WebPerf，这里只负责开关。
        $gateArgs += '-A11ySmoke'
        $gateArgs += '-WebPerf'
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

if ($PrePublish) {
    if ($SkipGate) {
        Record 'A11y smoke（PrePublish）' 'SKIP' '-SkipGate 未执行 gate；发布前必须真跑' -Critical
        Record 'Workbench release Web smoke（PrePublish）' 'SKIP' '-SkipGate 未执行 gate；发布前必须真跑' -Critical
        Record 'Web perf -Enforce（PrePublish）' 'SKIP' '-SkipGate 未执行 gate；发布前必须真跑' -Critical
    } else {
        $prePublishEvidence = Test-PrePublishGateEvidence -Output $gateOut
        $gateFailureNote = if (-not $gateVerdict.Ok) { '（gate 已失败，主 FAIL 见上）' } else { '' }
        if ($prePublishEvidence.A11yPass) {
            Record 'A11y smoke（PrePublish）' 'PASS' 'gate 输出含 [a11y-smoke] A11Y SMOKE: PASS'
        } elseif ($prePublishEvidence.A11ySkip) {
            Record 'A11y smoke（PrePublish）' 'FAIL' ("gate 输出为 A11Y SMOKE: SKIP；PrePublish 不接受环境跳过{0}" -f $gateFailureNote)
        } else {
            Record 'A11y smoke（PrePublish）' 'FAIL' ("gate 输出缺少 [a11y-smoke] A11Y SMOKE: PASS{0}" -f $gateFailureNote)
        }
        if ($prePublishEvidence.WorkbenchPass) {
            Record 'Workbench release Web smoke（PrePublish）' 'PASS' 'gate 输出含 [gate] ok: Workbench release Web smoke passed'
        } else {
            Record 'Workbench release Web smoke（PrePublish）' 'FAIL' ("gate 输出缺少 Workbench release Web smoke PASS 标记{0}" -f $gateFailureNote)
        }
        if ($prePublishEvidence.WebPerfPass) {
            Record 'Web perf -Enforce（PrePublish）' 'PASS' 'gate 输出含 [web-perf] overall: PASS (enforce=True)'
        } else {
            Record 'Web perf -Enforce（PrePublish）' 'FAIL' ("gate 输出缺少 [web-perf] overall: PASS (enforce=True){0}" -f $gateFailureNote)
        }
    }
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
        & cargo semver-checks check-release --workspace --baseline-rev $BaselineTag 2>&1 | Out-Null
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
# 只认带 OK、非静音和 WAV hash 的专用证据；严格发布模式还要求 WAV 文件
# 实际存在且哈希匹配。普通 speech.speak 日志不算。
$nvdaAudioLogs = @(Get-ChildItem (Join-Path $root 'docs\evidence\cross-platform') -Filter 'a11y-nvda-audio-*.log' -File -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending)
if ($nvdaAudioLogs.Count -gt 0) {
    $audioEvidence = $nvdaAudioLogs[0]
    $audioText = Get-Content -LiteralPath $audioEvidence.FullName -Raw -Encoding UTF8
    $audioHeads = @()
    foreach ($log in $nvdaAudioLogs) {
        $logText = Get-Content -LiteralPath $log.FullName -Raw -Encoding UTF8
        $m = [regex]::Match($logText, '(?m)^\s*HEAD\s*=\s*([0-9A-Fa-f]{7,40})\s*$')
        if ($m.Success) { $audioHeads += $m.Groups[1].Value }
    }
    $audioAcceptedHeads = Get-EvidenceAcceptedHeads `
        -CurrentHead $headCommit `
        -EvidenceHeads $audioHeads `
        -Root $root
    $audioVerdict = Test-NvdaAudioEvidence `
        -Text $audioText `
        -ExpectedHead $headCommit `
        -AcceptedHeads $audioAcceptedHeads `
        -RequireHeadBinding:$strictEvidence `
        -NowUtc ([datetime]::UtcNow)
    if ($audioVerdict.Ok) {
        $bindingNote = if ($strictEvidence) { 'HEAD 已绑定、WORKTREE_DIRTY=0' } else { '非发布：未强制 HEAD 绑定' }
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'PASS' (
            "{0}（{1:N1} 天前）：WAV/脚本/NVDA/demo hashes + ASR；{2}" -f
                $audioEvidence.Name, $audioVerdict.AgeDays, $bindingNote
        )
    } elseif (-not $audioVerdict.HeadOk) {
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' (
            "{0} 未绑定当前 HEAD 或 WORKTREE_DIRTY!=0；发布前必须重取" -f $audioEvidence.Name
        )
    } elseif (-not $audioVerdict.TimestampOk) {
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' (
            "{0} 缺少可解析的 generated_at；不能回退文件 mtime，发布前必须重取" -f $audioEvidence.Name
        )
    } elseif ($audioVerdict.Future) {
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' (
            "{0} 的 generated_at 位于未来；发布前必须重取" -f $audioEvidence.Name
        )
    } elseif (-not $audioVerdict.Fresh) {
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' (
            "{0} 的 generated_at 超过 7 天；发布前必须重取" -f $audioEvidence.Name
        )
    } else {
        $missing = @()
        if (-not $audioVerdict.ResultOk) { $missing += 'OK 标记' }
        if (-not $audioVerdict.SilenceOk) { $missing += 'non_silent' }
        if (-not $audioVerdict.HashOk) { $missing += '脚本/NVDA/demo/WAV hash' }
        if (-not $audioVerdict.AsrOk) { $missing += 'ASR 段' }
        if ($strictEvidence -and $null -eq $audioVerdict.WavHashMatches) {
            $missing += '发布模式要求本机 WAV 文件存在且可校验'
        } elseif ($audioVerdict.WavHashMatches -eq $false) {
            $missing += 'WAV 实际 hash 不符'
        }
        Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' (
            "音频证据不完整：{0}；跑 scripts/nvda-a11y-audio-smoke.ps1 -Asr" -f ($missing -join '、')
        )
    }
} else {
    Record '讲述人/NVDA 实机播报（扬声器回环 + ASR）' 'FAIL' '没有 a11y-nvda-audio-*.log：跑 scripts/nvda-a11y-audio-smoke.ps1 -Asr'
}

# Safari/macOS 证据必须进入 readiness，不能只看 CI job 颜色。优先读取
# 本机 target 或下载后的 artifact 目录，并用独立 checker 复核 commit 绑定、
# 数值 Safari 版本、macOS 平台、ARIA/canvas/焦点与 PNG CRC/尺寸/哈希。
$safariEvidenceDirs = @(
    # Prefer the downloaded CI artifact. target\web-safari is also used by
    # local smoke runs and can contain a stale result with the wrong HEAD.
    (Join-Path $root 'target\safari-web-evidence'),
    (Join-Path $root 'target\web-safari'),
    (Join-Path $root 'docs\evidence\cross-platform\safari-web-evidence')
)
$safariEvidenceDir = $safariEvidenceDirs |
    Where-Object { Test-Path -LiteralPath (Join-Path $_ 'safari-workbench-result.json') } |
    Select-Object -First 1
if (-not $safariEvidenceDir) {
    Record 'Safari/macOS release evidence' 'FAIL' (
        '没有 safari-workbench-result.json：下载 safari-web-evidence artifact 或运行 .github/workflows/safari.yml'
    )
} elseif (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    Record 'Safari/macOS release evidence' 'FAIL' '找不到 node，无法运行 check-safari-evidence.mjs'
} elseif (
    ([string]$ExpectedRunId).Trim() -notmatch '^[1-9][0-9]*$' -or
    ([string]$ExpectedRunAttempt).Trim() -notmatch '^[1-9][0-9]*$'
) {
    Record 'Safari/macOS release evidence' 'FAIL' (
        '缺少可验证的 GitHub run 身份：设置 GITHUB_RUN_ID/GITHUB_RUN_ATTEMPT，' +
        '或显式传 -ExpectedRunId/-ExpectedRunAttempt；不能复用同 commit 的任意历史 run'
    )
} else {
    $safariChecker = Join-Path $PSScriptRoot 'check-safari-evidence.mjs'
    $safariRunId = ([string]$ExpectedRunId).Trim()
    $safariRunAttempt = ([string]$ExpectedRunAttempt).Trim()
    # New Safari artifacts carry the exact bundle the macOS runner tested under
    # `bundle/`. Hash that copy instead of requiring a byte-identical local
    # rebuild, which Rust/wasm-bindgen does not guarantee across host OSes.
    $safariArtifactBundle = Join-Path $safariEvidenceDir 'bundle'
    $safariExtraArgs = @()
    $safariBundleNote = 'bundle 哈希与源码树一致'
    if (Test-Path -LiteralPath (Join-Path $safariArtifactBundle 'index.html') -PathType Leaf) {
        $safariExtraArgs += @('--artifact-bundle-root', $safariArtifactBundle)
        $safariBundleNote = 'artifact bundle 哈希与证据一致'
    }
    $safariOut = & node $safariChecker `
        --require-release `
        --max-age-hours 24 `
        --dir $safariEvidenceDir `
        --repo-root $root `
        --bundle-root (Join-Path $root 'examples\workbench\web') `
        --expected-head $headCommit `
        --expected-run-id $safariRunId `
        --expected-run-attempt $safariRunAttempt @safariExtraArgs 2>&1 | Out-String
    $safariCode = $LASTEXITCODE
    if ($safariCode -eq 0) {
        Record 'Safari/macOS release evidence' 'PASS' (
            "$safariEvidenceDir：run=$safariRunId/$safariRunAttempt、commit 绑定、" +
            "git WORKTREE_DIRTY=0、$safariBundleNote、" +
            'Safari/macOS、ARIA/canvas/焦点与 PNG 哈希通过'
        )
    } else {
        $tail = (($safariOut -split "`r?`n" | Where-Object { $_.Trim() } | Select-Object -Last 5) -join ' | ')
        Record 'Safari/macOS release evidence' 'FAIL' $tail
    }
}

# Win32 微软拼音真机证据：结果 JSON、日志、两张 PNG 必须形成闭合集合。
# 只认有 HEAD/脏树、脚本/构建哈希、十项 checks、候选窗 PID/TID 与截图
# bytes/SHA-256 的证据；旧结果缺任一字段直接 FAIL。环境 SKIP 单独识别，
# 只用于证明“当前桌面确实没跑成”，永远不会被当成 PASS。
# 选择顺序是 PASS-FIRST：先在所有结果 JSON 中找新鲜有效的 PASS，只有
# 一个都没有时才回退到 SKIP。target/win32-ime 的本地 PASS 也算数，但会
# 在输出里标注“未归档”。
$imeEvidenceDir = Join-Path $root 'docs\evidence\cross-platform'
$imeResultFiles = @(Get-Win32ImeResultFiles -Root $root)
$imeSkipDirs = @(
    $imeEvidenceDir,
    (Join-Path $root 'target\win32-ime')
)
$imeSkipFiles = @(
    foreach ($dir in $imeSkipDirs) {
        Get-ChildItem $dir -Filter 'win32-ime-skip*.json' -File -ErrorAction SilentlyContinue
    }
)
$imeEvidenceHeads = @()
foreach ($imeFile in @($imeResultFiles + $imeSkipFiles)) {
    $imeParsed = $null
    try {
        $imeParsed = Get-Content -LiteralPath $imeFile.FullName -Raw -Encoding UTF8 |
            ConvertFrom-Json
    } catch {}
    if ($null -ne $imeParsed) {
        $imeEvidenceHeads += [string]$imeParsed.provenance.head
    }
}
$imeAcceptedHeads = Get-EvidenceAcceptedHeads `
    -CurrentHead $headCommit `
    -EvidenceHeads $imeEvidenceHeads `
    -Root $root
$imeDecision = Select-Win32ImeEvidence `
    -ResultFiles $imeResultFiles `
    -SkipFiles $imeSkipFiles `
    -ExpectedHead $headCommit `
    -AcceptedHeads $imeAcceptedHeads `
    -NowUtc ([datetime]::UtcNow) `
    -RequireHeadBinding:$strictEvidence
$imeRow = 'Win32 微软拼音真机（结果 JSON + 截图哈希）'
if ($imeDecision.Status -eq 'PASS') {
    $bindingNote = if ($strictEvidence) { 'HEAD 已绑定、WORKTREE_DIRTY=0' } else { '非发布：未强制 HEAD 绑定' }
    $archiveNote = if ($imeDecision.Archived) {
        '已归档'
    } else {
        '未归档（target/win32-ime，发布前需归档到 docs/evidence/cross-platform）'
    }
    Record $imeRow 'PASS' (
        "{0}（{1:N1} 天前，时间源 {2}）：十项 checks、候选窗 PID/TID、脚本/构建与截图 hashes；{3}；{4}" -f
            $imeDecision.Name, $imeDecision.Age.AgeDays, $imeDecision.Age.Source, $bindingNote, $archiveNote
    )
} elseif ($imeDecision.Status -eq 'BLOCKED') {
    Record $imeRow 'BLOCKED' (
        "{0}（{1:N1} 天前，时间源 {2}）：环境 SKIP「{3}」；不是验收通过，必须在可交互桌面重跑" -f
            $imeDecision.Name, $imeDecision.Age.AgeDays, $imeDecision.Age.Source, [string]$imeDecision.SkipReason
    )
} else {
    Record $imeRow 'FAIL' $imeDecision.Reason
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
$outcome = Get-ReadinessOutcome -FailCount $fails.Count -CriticalSkipCount $criticalSkips -BlockedCount $blocked.Count -RequireReady ([bool]($RequireReady -or $PrePublish))
if ($outcome.ExitCode -ne 0) {
    Write-Host $outcome.Message
    Pop-Location
    exit $outcome.ExitCode
}
Write-Host ("RELEASE READINESS: 自动项全部通过；仍有 {0} 项需要人工/授权（见上）" -f $blocked.Count)
Pop-Location
exit 0
