# 数字检查器的**变异测试**：证明 `sync-doc-numbers.ps1 -Check` 真的能抓到漂移。
#
# 为什么需要它：审查反复指出"检查通过不代表路径被覆盖" —— 上一版 `-Check` 只认加粗写法，
# 于是 README 里非加粗的 `978 passed ... 149 个测试目标` 一路逃检（真实值已是 979/150）。
# 这条脚本把"应该被抓到"的场景固化成可重跑的测试，而不是靠人记得手动试一次。
#
# 做法：临时改一处文档 → 跑 `-Check` → **必须**报 stale 且退出码非 0 → 恢复原文。
# 任何一步不满足就失败；结束时再跑一次干净的 `-Check`（豁免行不得误报）。
#
# 用法：pwsh -File scripts/test-doc-numbers-check.ps1
# 注意：会短暂改写工作区里的 md 文件，但每条都在 finally 里恢复；不要并发运行。
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$sync = Join-Path $PSScriptRoot 'sync-doc-numbers.ps1'
$numbersPath = Join-Path $root 'docs\evidence\numbers.txt'

$numbers = @{}
foreach ($line in Get-Content $numbersPath) {
    if ($line -match '^\s*([a-z_]+)\s*=\s*(-?\d+)\s*$') { $numbers[$matches[1]] = [int]$matches[2] }
}
foreach ($k in @('passed', 'ignored', 'targets', 'include_ignored')) {
    if (-not $numbers.ContainsKey($k)) {
        Write-Host "[mutate] FAIL: numbers.txt 缺少 $k（先跑一次 sync）"
        exit 1
    }
}
$testBaselinePath = Join-Path $root 'docs\evidence\test-baseline.txt'
$testBaselineLines = [System.IO.File]::ReadAllLines($testBaselinePath, [System.Text.UTF8Encoding]::new($false))
$testBaselineLine = ($testBaselineLines | Where-Object { $_.Trim() -ne '' -and $_.Trim() -notmatch '^#' } | Select-Object -First 1)
$testBaseline = if ($testBaselineLine) { [int]$testBaselineLine.Trim() } else { -1 }
if ($testBaseline -lt 0 -or $numbers['baseline'] -ne $testBaseline) {
    Write-Host "[mutate] BLOCKED: test-baseline.txt=$testBaseline 与 numbers.txt baseline=$($numbers['baseline']) 不一致；先冻结测试树并重新 sync，再跑变异测试"
    exit 2
}
$passed = $numbers['passed']
$ignored = $numbers['ignored']
$targets = $numbers['targets']
$includePassed = $numbers['include_ignored']

# Linux 侧数字的独立数据源（由 scripts/linux-verify.sh 在 Linux 上生成）。
$linuxNumbersPath = Join-Path $root 'docs\evidence\linux-numbers.txt'
$linuxNumbers = @{}
if (Test-Path $linuxNumbersPath) {
    foreach ($line in [System.IO.File]::ReadAllLines($linuxNumbersPath, [System.Text.UTF8Encoding]::new($false))) {
        if ($line -match '^\s*([a-z_]+)\s*=\s*(-?\d+)\s*$') { $linuxNumbers[$matches[1]] = [int]$matches[2] }
    }
}
$linuxPassed = if ($linuxNumbers.ContainsKey('passed')) { $linuxNumbers['passed'] } else { -1 }
$linuxIgnored = if ($linuxNumbers.ContainsKey('ignored')) { $linuxNumbers['ignored'] } else { -1 }
$linuxTargets = if ($linuxNumbers.ContainsKey('targets')) { $linuxNumbers['targets'] } else { -1 }

$snapshotNumbersPath = Join-Path $root 'docs\evidence\numbers-v0.11.0-release-snapshot.txt'
$snapshotNumbers = @{}
if (Test-Path $snapshotNumbersPath) {
    foreach ($line in [System.IO.File]::ReadAllLines($snapshotNumbersPath, [System.Text.UTF8Encoding]::new($false))) {
        if ($line -match '^\s*([a-z_]+)\s*=\s*(-?\d+)\s*$') {
            $snapshotNumbers[$matches[1]] = [int]$matches[2]
        }
    }
}
foreach ($k in @('passed', 'ignored', 'targets')) {
    if (-not $snapshotNumbers.ContainsKey($k)) {
        Write-Host "[mutate] FAIL: 0.11 发布快照缺少 $k"
        exit 1
    }
}
$snapshotPassed = $snapshotNumbers['passed']
$snapshotIgnored = $snapshotNumbers['ignored']
$snapshotTargets = $snapshotNumbers['targets']

$snapshot012Path = Join-Path $root 'docs\evidence\numbers-v0.12.0-release-snapshot.txt'
$snapshot012 = @{}
if (Test-Path $snapshot012Path) {
    foreach ($line in [System.IO.File]::ReadAllLines($snapshot012Path, [System.Text.UTF8Encoding]::new($false))) {
        if ($line -match '^\s*([a-z_]+)\s*=\s*(-?\d+)\s*$') {
            $snapshot012[$matches[1]] = [int]$matches[2]
        }
    }
}
foreach ($k in @('passed', 'ignored', 'include_ignored')) {
    if (-not $snapshot012.ContainsKey($k)) {
        Write-Host "[mutate] FAIL: 0.12 发布快照缺少 $k"
        exit 1
    }
}
$snapshot012Passed = $snapshot012['passed']
$snapshot012Ignored = $snapshot012['ignored']
$snapshot012Include = $snapshot012['include_ignored']

function Invoke-Check {
    $out = & powershell -NoProfile -File $sync -Check 2>&1 | Out-String
    return @{ Code = $LASTEXITCODE; Out = $out }
}

$utf8 = New-Object System.Text.UTF8Encoding($false)

# 每条用例：(文件, 原文, 改成, 说明)
$cases = @(
    @{ File = 'README.zh-CN.md'; Old = "$passed passed / 0 failed / $ignored ignored"; New = "$($passed - 1) passed / 0 failed / $ignored ignored"; Label = '非加粗的 passed 漂移（README 构建块）' },
    @{ File = 'README.zh-CN.md'; Old = "（$targets 个测试目标）"; New = "（$($targets - 1) 个测试目标）"; Label = '测试目标数漂移' },
    @{ File = 'docs\ACCEPTANCE.md'; Old = "| **$passed passed / 0 failed / $ignored ignored** |"; New = "| **$($passed - 1) passed / 0 failed / $ignored ignored** |"; Label = '表格内的 passed 漂移' },
    @{ File = 'docs\FRAMEWORK.md'; Old = "$passed 项通过、$ignored 项忽略（$targets 个测试目标）"; New = "$passed 项通过、$ignored 项忽略（$($targets - 1) 个测试目标）"; Label = 'FRAMEWORK 目标数漂移' },
    @{ File = 'docs\HANDOFF.md'; Old = "| Windows 测试 | **$passed passed / 0 failed / $ignored ignored / $targets targets**"; New = "| Windows 测试 | **$($passed - 1) passed / 0 failed / $ignored ignored / $targets targets**"; Label = 'HANDOFF 当前 Windows 计数漂移' },
    @{ File = 'docs\HANDOFF.md'; Old = "最终记录为 **$linuxPassed passed / $linuxIgnored ignored / $linuxTargets targets**"; New = "最终记录为 **$($linuxPassed - 1) passed / $linuxIgnored ignored / $linuxTargets targets**"; Label = 'HANDOFF 当前 Linux 计数漂移' },
    @{ File = 'docs\PLAN_0.12.0.md'; Old = "0.12.0 发布树归档快照（默认 $snapshot012Passed passed / $snapshot012Ignored ignored"; New = "0.12.0 发布树归档快照（默认 $($snapshot012Passed - 1) passed / $snapshot012Ignored ignored"; Label = 'PLAN 0.12 发布快照 Windows 计数漂移' },
    @{ File = 'docs\PLAN_0.12.0.md'; Old = "``--include-ignored`` $snapshot012Include passed"; New = "``--include-ignored`` $($snapshot012Include - 1) passed"; Label = 'PLAN 0.12 发布快照 include-ignored 漂移' },
    @{ File = 'docs\RELEASE_NOTES_v0.11.0.md'; Old = "0.11 发布快照（历史）：$snapshotPassed passed / 0 failed / $snapshotIgnored ignored / $snapshotTargets targets"; New = "0.11 发布快照（历史）：$($snapshotPassed - 1) passed / 0 failed / $snapshotIgnored ignored / $snapshotTargets targets"; Label = '0.11 发布快照被漂移' },
    # 反自伤：这两类"脚本改坏文档"的指纹必须被抓到（A-2）。
    @{ File = 'README.zh-CN.md'; Old = '基线 0xF7455CCE7781A864'; New = "基线 **$passed**xF7455CCE7781A864"; Label = '十六进制基线被当成计数（0x 被吃）' },
    @{ File = 'docs\STATUS.md'; Old = 'vs win32 默认族'; New = "vs win**$passed** 默认族"; Label = '词内数字被当成计数（win32 → win**N**）' },
    @{ File = 'docs\PERFORMANCE.md'; Old = '2026-12-08 默认'; New = "2026-12-**$passed** 默认"; Label = '日期日段被当成计数（2026-12-**N**）' },
    # Linux 行不再整行豁免：它的数字由 docs/evidence/linux-numbers.txt 校验。
    # 锚点用 ACCEPTANCE 的**当前** Linux 行（未标"历史"）；STATUS 里那条是历史记录，
    # 按文档规范带 `历史` 标记后由豁免规则跳过 —— 所以漂移用例必须打在活跃行上。
    # 数字从 linux-numbers.txt 现读，避免文档数字变动后锚点失效。
    @{ File = 'docs\ACCEPTANCE.md'; Old = "，默认 **$linuxPassed passed / 0 failed / $linuxIgnored ignored / $linuxTargets targets**"; New = "，默认 **$($linuxPassed - 1) passed / 0 failed / $linuxIgnored ignored / $linuxTargets targets**"; Label = "Linux 计数漂移（$linuxPassed → $($linuxPassed - 1)）" },
    # **同一条行里混写两台机器**：Windows 数字被写进 Linux 段。这是脚本曾经真实制造的
    # 事故（同步时把 Linux 的 `passed=` 改成了 Windows 的值），而当时 -Check 因为异常值
    # 恰好也落在"允许集合"里而放行 —— 所以必须有一条变异用例钉住"按 Linux 标记切段"的规则。
    #
    # 锚点必须落在**未标历史**的活跃 Linux 行上；STATUS 顶部的 0.11 快照带
    # `历史` / `counts-exempt`，会被正确豁免，不能用来验证切段规则。
    @{ File = 'docs\ACCEPTANCE.md'; Old = "，默认 **$linuxPassed passed / 0 failed / $linuxIgnored ignored / $linuxTargets targets**"; New = "，默认 **$passed passed / 0 failed / $linuxIgnored ignored / $linuxTargets targets**"; Label = 'Linux 段被写入 Windows 计数（混写行切段校验）' }
)

$failures = 0
foreach ($c in $cases) {
    $path = Join-Path $root $c.File
    $orig = [System.IO.File]::ReadAllText($path)
    if (([regex]::Matches($orig, [regex]::Escape($c.Old))).Count -ne 1) {
        Write-Host "[mutate] FAIL: 锚点失效（$($c.File) 里找不到唯一匹配）—— 文档改写过就更新本脚本"
        $failures++
        continue
    }
    try {
        [System.IO.File]::WriteAllText($path, $orig.Replace($c.Old, $c.New), $utf8)
        $r = Invoke-Check
        $caught = ($r.Code -ne 0) -and ($r.Out -match 'stale')
        if ($caught) {
            Write-Host "[mutate] ok: 抓到 $($c.Label)"
        } else {
            Write-Host "[mutate] FAIL: 漏检 $($c.Label)（exit=$($r.Code)）"
            Write-Host ($r.Out -split "`n" | Select-Object -First 8 | Out-String)
            $failures++
        }
    }
    finally {
        [System.IO.File]::WriteAllText($path, $orig, $utf8)
    }
}

# 额外一条：整行新增一个无标记的假计数（不是"改已有数字"，而是"多写一个"）。
$readme = Join-Path $root 'README.zh-CN.md'
$origReadme = [System.IO.File]::ReadAllText($readme)
try {
    [System.IO.File]::WriteAllText($readme, $origReadme.TrimEnd() + "`n`n本轮 $($passed - 2) 项测试全绿。`n", $utf8)
    $r = Invoke-Check
    if (($r.Code -ne 0) -and ($r.Out -match 'stale')) {
        Write-Host "[mutate] ok: 抓到 新增的无标记假计数"
    } else {
        Write-Host "[mutate] FAIL: 漏检 新增的无标记假计数（exit=$($r.Code)）"
        $failures++
    }
}
finally {
    [System.IO.File]::WriteAllText($readme, $origReadme, $utf8)
}

# 反向对照：恢复后必须是绿的，否则说明豁免规则过严（会天天误报）。
$final = Invoke-Check
if ($final.Code -ne 0) {
    Write-Host "[mutate] FAIL: 恢复后 -Check 仍然失败（豁免规则误报）"
    Write-Host ($final.Out -split "`n" | Select-Object -First 12 | Out-String)
    $failures++
}

if ($failures -gt 0) {
    Write-Host "[mutate] $failures 条用例失败"
    exit 1
}
Write-Host "[mutate] ok: $($cases.Count + 1) 条变异全部被抓到，且干净状态下不误报"
exit 0
