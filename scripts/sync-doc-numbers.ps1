# 把文档里的关键数字从“手写”改为“生成”。
#
# 为何存在：审查 P1-01/P2-03 的根因是数字手写进散文，
# 代码变了文档不变（README 818 vs 实测 824，ignore 45 vs 52）。
param(
    [switch]$Check,
    # 发布级检查：numbers.txt / linux-numbers.txt 必须带当前 HEAD 且
    # WORKTREE_DIRTY=0。普通 -Check 仍允许旧证据，只打印非发布警告，
    # 以免破坏本地快速检查。
    [switch]$RequireHeadBound
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'evidence-provenance.ps1')
if ($RequireHeadBound -and -not $Check) {
    Write-Host '[sync] FAIL: -RequireHeadBound 只用于 -Check（生成模式会先跑测试并重写证据）'
    exit 1
}
$currentHead = ''
$currentDirty = -1
if (Get-Command git -ErrorAction SilentlyContinue) {
    $currentHead = ((& git rev-parse HEAD 2>$null) -join '').Trim()
    $currentDirty = @(& git status --porcelain 2>$null).Count
}
# 离线/在线：CI 上必须联网（`$env:Y901_ONLINE=1` 由 scripts/gate.ps1 -Online 设置），
# 本机默认离线（依赖已在缓存里，避免每次跑都摸网络）。
if ($env:Y901_ONLINE -eq '1') { $script:cargoOffline = @() } else { $script:cargoOffline = @('--offline') }
$numbersPath = Join-Path $root 'docs\evidence\numbers.txt'

function Get-Count([string]$pattern, [string]$text) {
    $m = [regex]::Match($text, $pattern)
    if ($m.Success) { return [int]$m.Groups[1].Value }
    return -1
}

function Read-NumberFields([string]$path) {
    $fields = @{}
    if (-not (Test-Path $path)) { return $fields }
    $lines = [System.IO.File]::ReadAllLines($path, [System.Text.UTF8Encoding]::new($false))
    foreach ($line in $lines) {
        if ($line -match '^\s*([a-z_]+)\s*=\s*(-?\d+)\s*$') {
            $fields[$matches[1]] = [int]$matches[2]
        }
    }
    return $fields
}

function Expand-GateDocTemplate {
    param(
        [System.Text.RegularExpressions.Match]$Match,
        [hashtable]$Values,
        [string]$Template
    )
    $text = $Template
    # 先展开模板里的命名占位符。`$Match.Groups.Keys` 在 Windows PowerShell 5.1
    # 不可靠，曾把 `{pre}` / `{mid1}` / `{post}` 原样写进文档；这里改为从模板
    # 自身提取占位符名，再逐个从命名分组或显式 Values 取值。
    $seen = @{}
    foreach ($placeholder in [regex]::Matches($Template, '\{([A-Za-z_][A-Za-z0-9_]*)\}')) {
        $key = $placeholder.Groups[1].Value
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = $true
        if ($Values.ContainsKey($key)) {
            $text = $text.Replace("{$key}", "$($Values[$key])")
        } elseif ($Match.Groups[$key].Success) {
            $text = $text.Replace("{$key}", $Match.Groups[$key].Value)
        }
    }
    for ($i = 1; $i -lt $Match.Groups.Count; $i++) {
        $text = $text.Replace("{$i}", $Match.Groups[$i].Value)
    }
    return $text
}

# **-Check 不跑测试**。
#
# 原因：- Check 原本也会实跑 `--include-ignored`，而那一轮包含依赖**进程内全局计数器**
# 的基准用例，并行时互相污染，实测会得到 560 这种半截值（应为 804）。
# gate 每次都调 `-Check`，于是门禁随机报 "doc numbers out of sync"。
#
# 现在分工明确：
#   - `-Check`：**只读** `docs/evidence/numbers.txt`，比对文档与它是否一致（确定、快、无并行噪声）。
#   - 无 `-Check`：实跑测试重新测量并重写 numbers.txt（这是唯一会改数字的路径）。
$numbersFromFile = @{}
if (Test-Path $numbersPath) {
    foreach ($line in Get-Content $numbersPath) {
        if ($line -match '^\s*([a-z_]+)\s*=\s*(-?\d+)\s*$') {
            $numbersFromFile[$matches[1]] = [int]$matches[2]
        }
    }
}
$linuxNumbers = Read-NumberFields (Join-Path $root 'docs\evidence\linux-numbers.txt')
$releaseSnapshot = Read-NumberFields (Join-Path $root 'docs\evidence\numbers-v0.11.0-release-snapshot.txt')
$releaseSnapshot012 = Read-NumberFields (Join-Path $root 'docs\evidence\numbers-v0.12.0-release-snapshot.txt')

if ($Check) {
    # 只读真值，不跑测试
    $passed   = if ($numbersFromFile.ContainsKey('passed')) { $numbersFromFile['passed'] } else { -1 }
    $ignored  = if ($numbersFromFile.ContainsKey('ignored')) { $numbersFromFile['ignored'] } else { -1 }
    $failed   = 0
    $includePassed = if ($numbersFromFile.ContainsKey('include_ignored')) { $numbersFromFile['include_ignored'] } else { -1 }
    $includeText = "$includePassed"
    # **`$baseline` 也必须从 numbers.txt 读回来**：
    # 之前只写了 `$script:baselineFromFile`，而下面的规则用的是 `$baseline`，
    # 于是 -Check 里它恒为空 —— 文档里只要写了“基线 **N**”，就永远被判 stale，
    # gate 的 doc 数字步会稳定失败（而原因看起来像"文档没同步"）。
    $baseline = if ($numbersFromFile.ContainsKey('baseline')) { $numbersFromFile['baseline'] } else { -1 }
    # 测试**目标数**（cargo 的 "test result:" 行数）：README/FRAMEWORK 写的是"N 个测试目标"，
    # 它和 passed 是两个独立的派生量 —— 只校准 passed 会留下"passed 对了、目标数停在旧值"的漂移。
    $targets  = if ($numbersFromFile.ContainsKey('targets'))  { $numbersFromFile['targets'] }  else { -1 }
    $linuxAllowed = @()
    foreach ($k in @('passed', 'ignored', 'targets')) {
        if ($linuxNumbers.ContainsKey($k)) { $linuxAllowed += $linuxNumbers[$k] }
    }
    if ($baseline -lt 0) {
        Write-Host "[sync] FAIL: numbers.txt 缺少 baseline= 行"
        exit 1
    }
    # **numbers.txt 的数字必须与 baseline 同源**：baseline 是 `test-baseline.txt` 里
    # 最近一次真实测量的通过数；若 numbers.txt 的 passed 与它不一致，说明有人手改了
    # 文档数字（或只更新了其中一处）。gate 的测试计数步只会挡住"下降"，
    # 上涨/手改只能靠这里挡。
    if ($passed -ne $baseline) {
        Write-Host "[sync] FAIL: numbers.txt 的 passed=$passed 与 baseline=$baseline 不一致（重新跑 sync 生成）"
        exit 1
    }
    $testBaselinePath = Join-Path $root 'docs\evidence\test-baseline.txt'
    $testBaselineLines = [System.IO.File]::ReadAllLines($testBaselinePath, [System.Text.UTF8Encoding]::new($false))
    $testBaselineLine = ($testBaselineLines | Where-Object { $_.Trim() -ne '' -and $_.Trim() -notmatch '^#' } | Select-Object -First 1)
    if (-not $testBaselineLine) {
        Write-Host "[sync] FAIL: test-baseline.txt 没有数字行"
        exit 1
    }
    $testBaseline = [int]$testBaselineLine.Trim()
    if ($baseline -ne $testBaseline) {
        Write-Host "[sync] FAIL: numbers.txt baseline=$baseline 与 test-baseline.txt=$testBaseline 不一致（测试树冻结后重新跑 sync）"
        exit 1
    }
    if ($ignored -lt 0) {
        Write-Host "[sync] FAIL: numbers.txt 缺少 ignored= 行"
        exit 1
    }
    if ($targets -lt 0) {
        Write-Host "[sync] FAIL: numbers.txt 缺少 targets= 行（重新跑一次 sync 生成）"
        exit 1
    }
    $numbersFields = Read-EvidenceFields $numbersPath
    $numbersEvidenceHead = if ($numbersFields.ContainsKey('head')) { [string]$numbersFields['head'] } else { '' }
    $numbersAcceptedHeads = Get-EvidenceAcceptedHeads `
        -CurrentHead $currentHead `
        -EvidenceHeads @($numbersEvidenceHead) `
        -Root $root
    $numbersProv = Test-EvidenceHeadBinding `
        -Fields $numbersFields `
        -CurrentHead $currentHead `
        -CurrentDirty $currentDirty `
        -AcceptedHeads $numbersAcceptedHeads `
        -RequireHeadBound:$RequireHeadBound
    $numbersProblems = @($numbersProv.Problems) -join '; '
    if (-not $numbersProv.Ok) {
        Write-Host "[sync] FAIL: numbers.txt 不是当前树的发布证据（$numbersProblems）"
        exit 1
    }
    if (-not $numbersProv.Bound) {
        Write-Host "[sync] WARN: numbers.txt 未绑定当前干净树，仅作非发布证据（$numbersProblems）"
    }
    $linuxNumbersPath = Join-Path $root 'docs\evidence\linux-numbers.txt'
    if (-not (Test-Path $linuxNumbersPath)) {
        if ($RequireHeadBound) {
            Write-Host "[sync] FAIL: 发布检查缺少 $linuxNumbersPath"
            exit 1
        }
        Write-Host '[sync] WARN: linux-numbers.txt 不存在；Linux 计数未取证（非发布）'
    } else {
        $linuxFields = Read-EvidenceFields $linuxNumbersPath
        $linuxEvidenceHead = if ($linuxFields.ContainsKey('head')) { [string]$linuxFields['head'] } else { '' }
        $linuxAcceptedHeads = Get-EvidenceAcceptedHeads `
            -CurrentHead $currentHead `
            -EvidenceHeads @($linuxEvidenceHead) `
            -Root $root
        $linuxProv = Test-EvidenceHeadBinding `
            -Fields $linuxFields `
            -CurrentHead $currentHead `
            -CurrentDirty $currentDirty `
            -AcceptedHeads $linuxAcceptedHeads `
            -RequireHeadBound:$RequireHeadBound
        $linuxProblems = @($linuxProv.Problems) -join '; '
        if (-not $linuxProv.Ok) {
            Write-Host "[sync] FAIL: linux-numbers.txt 不是当前树的发布证据（$linuxProblems）"
            exit 1
        }
        if (-not $linuxProv.Bound) {
            Write-Host "[sync] WARN: linux-numbers.txt 未绑定当前干净树，仅作非发布证据（$linuxProblems）"
        }
    }
} else {
    # **必须真的跑测试**：早前这两条赋值语句在编辑中丢失，`$defaultOut` / `$includeOut`
    # 恒为 `$null`，于是"实测 passed=0"——数字从来不会更新（只有人手动改 numbers.txt 才会动）。
    # 门禁的 `-Check` 只读文件，因此这个 bug 不会让门禁变红，正是"静默失效"的典型。
    $defaultArgs = @('test', '--workspace') + $cargoOffline
    $defaultOut = & cargo @defaultArgs 2>&1 | Out-String
    $defaultCode = $LASTEXITCODE
    if ($defaultCode -ne 0) {
        Write-Host (($defaultOut -split "`n" | Select-Object -Last 30) -join "`n")
        Write-Host "[sync] FAIL: cargo test --workspace 退出码 $defaultCode（测试没全绿就不能同步数字）"
        exit 1
    }
    $passed = 0; $failed = 0; $ignored = 0
    foreach ($m in [regex]::Matches($defaultOut, 'test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored')) {
        $passed += [int]$m.Groups[1].Value; $failed += [int]$m.Groups[2].Value; $ignored += [int]$m.Groups[3].Value
    }
    if ($passed -eq 0) {
        Write-Host "[sync] FAIL: 解析到 0 个通过用例 —— cargo 输出格式变了，先修解析再同步"
        exit 1
    }
    # include-ignored 跑的是**全部**用例（含并行基准），而部分 `#[ignore]` 基准依赖**进程内全局计数器**，
    # 并行时会把别的用例的分配记到自己头上（实测：每帧应 0 却测到 4）。
    #
    # 并行轮失败时先单线程重试：这是唯一能可靠隔离进程内全局计数器的模式。
    # 若串行仍失败，必须**中止且不写文档/numbers.txt** —— 旧实现把失败轮的部分
    # 通过数（例如并行失败后只剩 1157）直接写进文档，制造了
    # "n/a 的数字来源"；数字同步工具本身不能产出半截证据。
    $includeArgs = @('test', '--workspace') + $cargoOffline + @('--', '--include-ignored')
    $includeOut = & cargo @includeArgs 2>&1 | Out-String
    $includeCode = $LASTEXITCODE
    if ($includeCode -ne 0) {
        Write-Host "[sync] include-ignored 并行轮失败（常见于进程内基准计数器互扰），改用 --test-threads=1 重试"
        $includeArgs = @('test', '--workspace') + $cargoOffline + @('--', '--include-ignored', '--test-threads=1')
        $includeOut = & cargo @includeArgs 2>&1 | Out-String
        $includeCode = $LASTEXITCODE
    }
    if ($includeCode -ne 0) {
        Write-Host (($includeOut -split "`n" | Select-Object -Last 40) -join "`n")
        Write-Host "[sync] FAIL: include-ignored 并行与串行轮均失败（退出码 $includeCode）；拒绝写入不完整计数"
        exit 1
    }
    $includePassed = 0
    foreach ($m in [regex]::Matches($includeOut, 'test result: \w+\. (\d+) passed')) { $includePassed += [int]$m.Groups[1].Value }
    $includeText = "$includePassed"

    # 目标数 = cargo 输出里 "test result:" 的条数（每个 test binary 一条）。
    $targets = ([regex]::Matches($defaultOut, 'test result: \w+\. \d+ passed')).Count
    # 与 gate.ps1 同一处理：**必须显式 UTF-8 读**。PS 5.1 的 `Get-Content` 按 ANSI 解码，
    # 中文注释的"尾字节 + 换行"歧义会把末尾数字行粘进注释，于是这里解析出空串。
    $baselineLines = [System.IO.File]::ReadAllLines((Join-Path $root 'docs\evidence\test-baseline.txt'), [System.Text.UTF8Encoding]::new($false))
    $baselineLine = ($baselineLines | Where-Object { $_.Trim() -ne '' -and $_.Trim() -notmatch '^#' } | Select-Object -First 1)
    $baseline = [int]$baselineLine.Trim()
    if ($passed -ne $baseline) {
        Write-Host "[sync] FAIL: actual passed=$passed but baseline=$baseline (update test-baseline.txt first)"
        exit 1
    }

}
Write-Host "[sync] measured: passed=$passed failed=$failed ignored=$ignored targets=$targets include_ignored=$includeText baseline=$baseline"

# **行内形式的统一表**：新增一个数字字段，**只需在这里加一行** ——
# `-Check` 的校验规则与完整 sync 的写入都会**自动生成**。
#
# 为何要这样：之前 `passed` / `ignored` / `include_ignored` 是人工枚举的，
# "换个字段名就漏一次"已发生三次（这是第四个盲点的根因）。
# 与之前"$docFiles 移出 if (-not $Check)"是同一思路：**让机制保证正确性，而不是靠人记得**。
#
# 值一律以**字符串**存放：`include_ignored` 可能是 `n/a (full run has failures: …)`，
# 生成时用 `'^\d+$'` 判定是否为数字，非数字则**跳过**（那种情况下文档不应有数字形式）。
$inlineFields = [ordered]@{
    'passed'          = "$passed"
    'ignored'         = "$ignored"
    # `targets=` 曾经**不在**这张表里：STATUS 顶部把测试目标数写成行内 `targets=N`，
    # 于是它只有"检查"没有"写入" —— 目标数一变，sync 跑完门禁仍然红，
    # 而报错信息看起来像"文档没同步"（实际是脚本改不动）。
    'targets'         = "$targets"
    'include_ignored' = "$includeText"
}

$stamp = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
# 时间戳不进 numbers.txt：那会让“纯数据文件”每次 sync 都变脏，
# 把工具输出和运行日志混在一起。时间戳改写到 target/（已被 gitignore）。
# **必须在 `if (-not $Check)` 之外**：否则 -Check 模式下 $docFiles 为 $null，
# 文档校验循环根本不执行 —— -Check 会恒返回 ok（已发生）。
$docFiles = @('README.zh-CN.md','docs\STATUS.md','docs\FRAMEWORK.md','docs\PERFORMANCE.md','docs\ACCEPTANCE.md')

if (-not $Check) {
$logPath = Join-Path $root 'target\doc-numbers-last-sync.txt'
if (-not (Test-Path (Split-Path $logPath -Parent))) {
    New-Item -ItemType Directory -Force -Path (Split-Path $logPath -Parent) | Out-Null
}
[System.IO.File]::WriteAllText($logPath, "last sync: $stamp`n", (New-Object System.Text.UTF8Encoding($false)))

$numbers = @(
  "# DO NOT EDIT - regenerate with: pwsh -File scripts/sync-doc-numbers.ps1",
  "# HEAD / WORKTREE_DIRTY bind this file to the checkout that produced the counts.",
  "HEAD=$currentHead",
  "WORKTREE_DIRTY=$currentDirty",
  "passed=$passed",
  "ignored=$ignored",
  "# targets = number of test binaries ('test result:' lines in the default run)",
  "targets=$targets",
  "# include_ignored = observed passed count from a full --include-ignored run",
  "include_ignored=$includeText",
  "baseline=$baseline"
)
[System.IO.File]::WriteAllText($numbersPath, (($numbers -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))

$changes = 0
}

$stale = 0
foreach ($f in $docFiles) {
    $p = Join-Path $root $f
    if (-not (Test-Path $p)) { continue }
    $orig = [System.IO.File]::ReadAllText($p)
    $t = $orig
    # 只替换“数字 + 明确语义”的组合，不做全文数字替换
    if ($Check) {
        # URL 里的仓库 id（901548）和版本号不是测试计数；计数扫描前先屏蔽 URL，
        # 否则绝对 GitHub 链接会被通用兜底误报为 stale。
        $checkText = [regex]::Replace($t, 'https?://[^\s)>\]]+', '<URL>')
        $checkLines = $checkText -split "`n"
        # **按行语义**校验：每个数字只在它的语言环境里被比对。
        # 为何不能“整行所有数字”：一句话里可能同时有基线/默认/ignore 三个数，
        # 也可能有无关数字（如工具版本 13）。因此用**紧贴关键词的模式**。
        $rules = @(
            @{ name = 'ignored';         pattern = '`#\[ignore\]`\s*\*\*(\d+)\*\*'; want = $ignored },
            @{ name = 'baseline';        pattern = '基线\s*\*\*(\d+)\*\*(?![\w.])';   want = $baseline },
            @{ name = 'include_ignored'; pattern = 'include-ignored`?\s*[|:]\s*\*\*(\d+)\*\*'; want = $includePassed },
            @{ name = 'include_ignored'; pattern = '含 ignore[^\n]{0,8}\*\*(\d+)\*\*';       want = $includePassed },
            @{ name = 'passed';          pattern = '\*\*(\d+)\*\*\s*passed';                 want = $passed  },
            # Markdown 表格以及显式包含默认测试统计的行，也纳入检查，避免 ACCEPTANCE.md 漏检。
            # **`[^|]*` 会连 `-- --include-ignored` 那行一起匹配**：那行写的是
            # include-ignored 口径，用 `$passed` 去比必然误报。这里把默认行限定为
            # "不带 `--include-ignored` 的行"，include 行交给下面的独立规则。
            @{ name = 'passed table';    pattern = '\|\s*`cargo test --workspace --offline`(?!.*include-ignored)[^|]*\|\s*\*\*(\d+)\s+passed'; want = $passed },
            @{ name = 'include table';   pattern = '\|\s*`cargo test --workspace --offline -- --include-ignored`[^|]*\|\s*\*\*(\d+)\s+passed'; want = $includePassed },
            @{ name = 'passed summary';  pattern = '默认测试[^\n]{0,50}?\*\*(\d+)\s+passed';       want = $passed },
            @{ name = 'include summary'; pattern = '完整运行[^\n]{0,30}?\*\*(\d+)\s+passed';       want = $includePassed },
            @{ name = 'include count';   pattern = 'include_ignored\s*=\s*(\d+)';                    want = $includePassed }
            # **行内形式的规则由 `$inlineFields` 自动生成**（见下方 foreach）。
            # 为何限定反引号：散文里也会出现 "Windows 侧 ignored=58、Linux 侧=59"，
            # 那是**平台对比**，不该按本仓全局计数校验；加反引号地匹配能把它排除。

        )
        # 行内规则：从 `$inlineFields` 生成（非数字值跳过）。
        foreach ($k in $inlineFields.Keys) {
            $v = $inlineFields[$k]
            if ("$v" -match '^\d+$') {
                $rules += @{ name = "inline $k"; pattern = ('`' + $k + '=(\d+)`'); want = $v }
            }
        }
        # 语义规则也要遵守豁免：否则 "Linux 默认测试 881" 会被 `默认测试…passed` 规则
        # 当成 Windows 口径报 stale（而它本来就是另一台机器的数）。
        $ruleExempt = 'Linux|历史|旧口径|当轮|<!--\s*counts-exempt\s*-->'
        foreach ($line in $checkLines) {
            if ($line -match $ruleExempt) { continue }
            foreach ($rule in $rules) {
                foreach ($m in [regex]::Matches($line, $rule.pattern)) {
                    $n = [int]$m.Groups[1].Value
                    if ($n -ne [int]$rule.want) {
                        Write-Host "[sync] stale: $f -- '$($rule.name)' is $($rule.want) but the line says $n"
                        $stale++
                    }
                }
            }
        }

        # **反自伤检测**：改写规则曾产出 `**979**xF7455...`（把 0x 的 0 当计数）
        # 与 `win**963** 默认族`（把 win32 的 32 当计数）。这两类形态在语义上**永远不合法**，
        # 与当前计数无关 —— 它们是"脚本改坏了文档"的指纹，必须无条件报错。
        $scarRules = @(
            @{ name = 'hex-baseline scar'; pattern = '\*\*\d+\*\*[xX][0-9A-Fa-f]' },
            @{ name = 'word-glued scar';   pattern = '[A-Za-z]\*\*\d{3,4}\*\*' },
            @{ name = 'date-day scar';     pattern = '\b20\d{2}-\d{1,2}-\*\*\d+\*\*' },
            @{ name = 'date-month scar';   pattern = '\b20\d{2}-\*\*\d+\*\*-\d{1,2}' }
        )
        # 与通用兜底同一套豁免：文档里**举例说明**旧 bug 时会写出 scar 形态本身，
        # 那种行必须显式标记（`<!-- counts-exempt -->` 或 历史/当轮），否则无法描述问题。
        $scarExempt = 'Linux|历史|旧口径|当轮|<!--\s*counts-exempt\s*-->'
        foreach ($line in $checkLines) {
            if ($line -match $scarExempt) { continue }
            foreach ($scar in $scarRules) {
                foreach ($m in [regex]::Matches($line, $scar.pattern)) {
                    Write-Host "[sync] stale: $f -- 发现改写规则造成的脏数据（$($scar.name)）：$($m.Value)"
                    $stale++
                }
            }
        }

        # **Linux 行专项**：含 "Linux" 且谈计数的行，数字必须来自 `linux-numbers.txt`。
        # 之前这些行被整行豁免 —— 那等于"Linux 的数字永远正确"，
        # 而它恰恰是最容易只在另一台机器上漂移的一类。
        #
        # 但**显式标注为历史口径的行**必须豁免：保留上一台机器的真实记录是证据，
        # 强行改成当前数字等于伪造历史。豁免标记与通用兜底同一套（可审计）。
        #
        # **同一行混写两台机器时按"第一个 Linux 出现位置"切段**：
        # 前段按 Windows 口径校验，后段按 Linux 口径校验 —— 否则 Windows 的数字
        # 落在 Linux 段里也能通过（实测：Linux 的 `passed=1031` 被脚本改成 1112，
        # 而 1112 在允许集合里，-Check 视而不见）。
        #
        # 注意 `$countKeywords` 必须在这里定义：下面按行过滤"是否在谈计数"，
        # 而通用兜底段（更靠后）也要用同一个词表。
        $countKeywords = '测试|passed|ignored|基线|项测试|include[-_ ]?ignored|含 ignore'
        $linuxLineExempt = '历史|旧口径|当轮|<!--\s*counts-exempt\s*-->'
        $winAllowed = @($passed, $ignored, $baseline, $targets, $includePassed) | Where-Object { $_ -ge 0 }
        if ($linuxAllowed.Count -gt 0) {
            foreach ($line in $checkLines) {
                if ($line -notmatch 'Linux') { continue }
                if ($line -notmatch $countKeywords) { continue }
                if ($line -match $linuxLineExempt) { continue }
                # `key=N` 形式（平台汇总行）按切段后的归属校验：
                $split = $line.IndexOf('Linux')
                $winSeg = if ($split -gt 0) { $line.Substring(0, $split) } else { '' }
                $linSeg = $line.Substring([Math]::Max($split, 0))
                foreach ($kv in [regex]::Matches($winSeg, '`(passed|ignored|targets|include_ignored|baseline)=(\d+)`')) {
                    $n = [int]$kv.Groups[2].Value
                    if ($winAllowed -notcontains $n) {
                        Write-Host ("[sync] stale: {0} -- Windows 段 {1}={2} 不是当前计数（{3}）：{4}" -f $f, $kv.Groups[1].Value, $n, ($winAllowed -join '/'), $line.Trim())
                        $stale++
                    }
                }
                foreach ($kv in [regex]::Matches($linSeg, '`(passed|ignored|targets)=(\d+)`')) {
                    $n = [int]$kv.Groups[2].Value
                    if ($linuxAllowed -notcontains $n) {
                        Write-Host ("[sync] stale: {0} -- Linux 段 {1}={2} 不在 linux-numbers.txt（{3}）：{4}" -f $f, $kv.Groups[1].Value, $n, ($linuxAllowed -join '/'), $line.Trim())
                        $stale++
                    }
                }
                foreach ($m in [regex]::Matches($linSeg, '(?<![\w.])(\d{3,})(?![\w.])')) {
                    $n = [int]$m.Groups[1].Value
                    $suffix = $linSeg.Substring($m.Index + $m.Length)
                    $prefix = $linSeg.Substring(0, $m.Index)
                    if ($suffix -match '^\s*(%|×|x\b|px|DPI|色|点|个像素)') { continue }
                    if ($prefix -match '×\s*$') { continue }
                    # 与通用兜底同一套排除：四位年份 / 端口号不是计数。
                    if ($suffix -match '^\s*[-/年]' -and $n -ge 1900 -and $n -le 2200) { continue }
                    if ($prefix -match '[:=]\s*$') { continue }
                    if ($linuxAllowed -notcontains $n) {
                        Write-Host "[sync] stale: $f -- Linux 计数 $n 不在 linux-numbers.txt（$($linuxAllowed -join '/')）：$($line.Trim())"
                        $stale++
                    }
                }
            }
        }

        # **通用兜底（P1-01 根因）**：上面每条规则都是手写枚举，换个写法（不加粗、
        # 换词序、写进表格）就整条逃检 —— 实测漏掉了 README 的
        # "978 passed ... 149 个测试目标"（真实值已 979/150）。
        #
        # 兜底规则：**含计数语义的行里，所有三位数都必须是当前计数之一**。
        # 用三位数是刻意的：避开年份（4 位）、哈希（0x… 被词边界排除）和小数。
        # 明确不是计数的按后缀排除：百分比 / 尺寸 / 像素 / 颜色数。
        # 平台相关（Linux）与历史口径的行必须**在文档里写明标记**才豁免
        # （Linux / 历史 / 旧口径 / 当轮 / `<!-- counts-exempt -->`）——
        # 豁免规则本身也要可审计，不能藏在脚本里。
        $exemptMarkers = 'Linux|历史|旧口径|当轮|<!--\s*counts-exempt\s*-->'
        $allowed = @($passed, $ignored, $baseline, $targets, $includePassed) | Where-Object { $_ -ge 0 }
        foreach ($line in $checkLines) {
            if ($line -notmatch $countKeywords) { continue }
            if ($line -match $exemptMarkers) { continue }
            foreach ($m in [regex]::Matches($line, '(?<![\w.])(\d{3,})(?![\w.])')) {
                $n = [int]$m.Groups[1].Value
                $suffix = $line.Substring($m.Index + $m.Length)
                $prefix = $line.Substring(0, $m.Index)
                # 不是计数：125% / 400×220 / 12px / 1039 色
                if ($suffix -match '^\s*(%|×|x\b|px|DPI|色|点|个像素)') { continue }
                if ($prefix -match '×\s*$') { continue }
                # **四位年份不是计数**：计数跨过 1000 后，`\d{3}` 会漏检，
                # 放宽到 `\d{3,}` 又会把 `2026-11-02` / `2026 年` 当成计数。
                # 年份的判别用"紧跟日期分隔符"，不靠数值区间（2030 也能是计数）。
                if ($suffix -match '^\s*[-/年]' -and $n -ge 1900 -and $n -le 2200) { continue }
                # 端口 / 显示器号 / 赋值（`DISPLAY=:4321`、`--port=8080`）不是计数。
                if ($prefix -match '[:=]\s*$') { continue }
                if ($allowed -notcontains $n) {
                    Write-Host "[sync] stale: $f -- $n 不是当前计数（$($allowed -join '/')）：$($line.Trim())"
                    $stale++
                }
            }
        }
        continue
    }
    # **不做全文 "数字 + passed/failed/ignored" 替换**：
    # 那会把散文里与本仓全局计数无关的数字一并改掉。
    # 实例（已发生）：外部工程的一行 "230 passed / 0 failed / 3 ignored"
    # 被改成 746 / 0 / 58；"real_window 从 11 passed 变 6 failed" 被改成 746 / 0。
    # 如今只改**加粗形式**（`**N** passed`）与带明确锚词的行；
    # 散文里裸写的 "230 passed" 不再被碰。
    $anchor = '测试全绿|`#\[ignore\]`|基线|include-ignored|项测试|默认|含 ignore'
    $t = [regex]::Replace($t, "(?m)^.*(?:$anchor).*$", {
        param($line)
        $x = $line.Value
        if ($x -match '历史|旧口径|当轮|<!--\s*counts-exempt\s*-->') { return $x }
        $x = [regex]::Replace($x, '\*\*(\d+)\*\*(\s*)passed', { param($m) "**$passed**$($m.Groups[2].Value)passed" })
        $x = [regex]::Replace($x, '\*\*(\d+)\*\*(\s*)failed', { param($m) "**$failed**$($m.Groups[2].Value)failed" })
        $x = [regex]::Replace($x, '\*\*(\d+)\*\*(\s*)ignored', { param($m) "**$ignored**$($m.Groups[2].Value)ignored" })
        # 摘要常把三个字段放进同一组加粗：`**N passed / M ignored / K targets**`。
        # 上面的“数字单独加粗”规则匹配不到这种形式，导致 sync 跑完 -Check 仍报 stale。
        $x = [regex]::Replace(
            $x,
            '默认\s*\*\*(\d+)\s+passed\s*/\s*(\d+)\s+ignored\s*/\s*(\d+)\s+targets\*\*',
            { param($m) "默认 **$passed passed / $ignored ignored / $targets targets**" }
        )
        $x = [regex]::Replace(
            $x,
            '(--include-ignored`?\s*\*\*)(\d+)(\s+passed\*\*)',
            { param($m) "$($m.Groups[1].Value)$includePassed$($m.Groups[3].Value)" }
        )
        $x
    })
    # **派生表述**也要能自动改写，否则每次计数变化都要手工对齐。
    # 前瞻 (?=…) 保留后缀；后顾 (?<=…) 保留前缀。
    # 数字必须是独立 token：`win32 默认族` 的 `32` 曾被替换成 `win**963** 默认族`。
    # 日期里的日/月也可能紧邻“默认”（如 `2026-12-08 默认`），不能把 08
    # 当成计数。排除数字两侧的日期分隔符，避免再次写出 `2026-12-**2189**`。
    $t = [regex]::Replace($t, '(?<!含 ignore\s{0,10})(?<![\w.\-/:])\*{0,2}(\d{1,4})\*{0,2}(?![\w.\-/:])(?=\s*默认)', { param($m) "**$passed**" })
    $t = [regex]::Replace($t, '(含 ignore[^\n]{0,12}?)\*\*(\d{1,4})\*\*', { param($m) $m.Groups[1].Value + "**$includePassed**" })
    # **必须排除 `0x` 前缀与词内数字**：旧规则把 `基线 0xF7455...` 的 `0` 换成
    # `**979**`（→ `**979**xF7455...`），也把 `win32 默认族` 的 `32` 换成
    # `**963**`（→ `win**963** 默认族`）。两处都是**脚本制造的脏数据**。
    $t = [regex]::Replace($t, '(基线\s*)(0[xX][0-9A-Fa-f]+|(?<![\w.])\*{0,2}(\d{1,4})(?![\w.])\*{0,2})', {
        param($m)
        if ($m.Value -match '0[xX]') { return $m.Value }   # 十六进制基线原样保留
        return $m.Groups[1].Value + "**$baseline**"
    })
    $t = [regex]::Replace($t, '--include-ignored\s*\*\*(\d+)\*\*', { param($m) "--include-ignored **$includePassed**" })
    $t = [regex]::Replace($t, '包含\s*\*\*(\d+)\*\*', { param($m) "包含 **$includePassed**" })
    # **行内形式的写入同样由 `$inlineFields` 生成**：新增字段不需要再加这里的代码。
    # 非数字值（如 "n/a (...)"）跳过。
    foreach ($k in $inlineFields.Keys) {
        $v = $inlineFields[$k]
        if ("$v" -match '^\d+$') {
            $pat = '`' + $k + '=(\d+)`'
            $rep = [char]96 + "$k=$v" + [char]96
            # **同一行里 "Linux" 之后的部分不auto改写**：一行可以同时写 Windows 与 Linux
            # 的数字（STATUS 顶部就是这么写的），而 $v 只来自 Windows 的 numbers.txt。
            # 实测事故：Windows `passed=1112` 与 Linux `passed=1031` 同处一行时，
            # 这条规则把 Linux 的 1031 也改成了 1112 —— 文档看起来"已同步"，
            # 实际 Linux 口径被 Windows 口径覆盖，且 -Check 因为该值也在允许集合里而放行。
            $t = [regex]::Replace($t, $pat, {
                param($m)
                $lineStart = $t.LastIndexOf("`n", [Math]::Min($m.Index, $t.Length - 1))
                if ($lineStart -lt 0) { $lineStart = 0 }
                $lineEnd = $t.IndexOf("`n", [Math]::Min($m.Index, $t.Length - 1))
                if ($lineEnd -lt 0) { $lineEnd = $t.Length }
                $lineText = $t.Substring($lineStart, $lineEnd - $lineStart)
                $linePrefix = $t.Substring($lineStart, $m.Index - $lineStart)
                if ($lineText -match '历史|当轮|旧口径|<!--\s*counts-exempt\s*-->') { return $m.Value }
                if ($linePrefix -match 'Linux') { return $m.Value }
                return $rep
            })
        }
    }

    # 非加粗的 "N passed / M failed / K ignored" 与 "N 个测试目标"（README 的构建块就是这种写法）。
    #
    # **逐行做，并且跳过带平台/历史标记的行**：全局替换会把
    # "Linux 878 passed / 0 failed / 27 ignored" 与某外部工程的 "230 passed / 0 failed / 3 ignored"
    # 一起改成 Windows 口径 —— 那是**错误的修正**，比不修更糟。
    $exempt = 'Linux|历史|旧口径|当轮|<!--\s*counts-exempt\s*-->'
    $t = [regex]::Replace($t, '(?m)^.*$', {
        param($line)
        $x = $line.Value
        if ($x -match $exempt) { return $x }
        $x = [regex]::Replace($x, '\b(\d{3,})\s*passed\s*/\s*(\d+)\s*failed\s*/\s*(\d+)\s*ignored', { param($m) "$passed passed / $failed failed / $ignored ignored" })
        $x = [regex]::Replace($x, '\b(\d{3,})\s*个测试目标', { param($m) "$targets 个测试目标" })
        # 另外两种在文档里真实出现、但旧写入路径不认识的写法：
        #   FRAMEWORK: "N 项通过"；STATUS: "与 Windows 的 N/0/M 不同"；ACCEPTANCE: "完整运行 **N passed**"
        # 不加这些，-Check 的通用兜底会报 stale，但 sync 又改不动 → 永远修不好。
        $x = [regex]::Replace($x, '\b(\d{3,})\s*项通过', { param($m) "$passed 项通过" })
        # FRAMEWORK 的同一个句子里还有"（N 项忽略）"：只改"项通过"会留下过期的忽略数，
        # 而 -Check 的通用兜底会因为该值不在允许集合里报 stale、sync 又改不动 ——
        # 结果就是"跑一次 sync 之后门禁仍然红"。这条只作用在**非 Linux 行**上，
        # 所以不会碰 "Linux … 27 项忽略"。
        #
        # **必须只在"项通过"句子里改**：`N 项忽略` 也会出现在历史叙述里
        # （"当时 61 项忽略"），那种行若没有历史标记就会被这条规则改写成当前值 ——
        # 那是伪造历史。所以先确认本行确实有"项通过"这一半句。
        if ($x -match '项通过') {
            $x = [regex]::Replace($x, '\b(\d{1,4})\s*项忽略', { param($m) "$ignored 项忽略" })
        }
        $x = [regex]::Replace($x, '(与 Windows 的 )(\d{3,})/0/(\d+)', { param($m) "$($m.Groups[1].Value)$passed/0/$ignored" })
        $x = [regex]::Replace($x, '(完整运行[^\n]{0,30}\*\*)(\d+)', { param($m) "$($m.Groups[1].Value)$includePassed" })
        # **加粗从句**：`**1079 passed / 0 failed**` —— 粗体包住整句时上面"数字在粗体里"的
        # 规则都匹配不到，-Check 会报 stale 而 sync 改不动（实测卡住）。
        # 只按**明确短语**替换，避免把同一行的 Windows 计数误改成 include-ignored 口径。
        $x = [regex]::Replace($x, '(完整运行[^\n]{0,30}?\*\*)(\d{3,})(\s+)passed', { param($m) "$($m.Groups[1].Value)$includePassed$($m.Groups[3].Value)passed" })
        $x = [regex]::Replace($x, '(默认测试[^\n]{0,20}?\*\*)(\d{3,})(\s+)passed', { param($m) "$($m.Groups[1].Value)$passed$($m.Groups[3].Value)passed" })
        # 表格里的两种口径：include-ignored 行只认 include 口径，默认行只认 passed。
        # **注意反引号**：Markdown 行内代码用的是 `` ` ``，在 PowerShell 单引号里是普通字符，
        # 但若用双引号拼接会被当转义符吃掉（本行曾因此变成 `\cargo`，正则永远匹配不到）。
        $x = [regex]::Replace($x, '(\|\s*`cargo test --workspace --offline -- --include-ignored`[^|]*\|\s*\*\*)(\d{3,})(\s+passed)', { param($m) "$($m.Groups[1].Value)$includePassed$($m.Groups[3].Value)" })
        $x = [regex]::Replace($x, '(\|\s*`--include-ignored`[^|]*\|\s*\*\*)(\d{3,})(\s+passed)', { param($m) "$($m.Groups[1].Value)$includePassed$($m.Groups[3].Value)" })
        $x
    })
    $t = [regex]::Replace($t, '\*\*(\d{3,})\*\*\s*项测试', { param($m) "**$passed** 项测试" })
    $t = [regex]::Replace($t, '(\d{3,})\s*项测试', { param($m) "$passed 项测试" })
    # 测试行的加粗数字：只替换数字本身，不动冒号与其他字符
    $t = [regex]::Replace($t, '(?<=测试[^\n]{0,4})\*\*(\d{3,})\*\*', { param($m) "**$passed**" })
    $t = [regex]::Replace($t, '\*\*(\d{3,})\s*测试全绿\*\*', { param($m) "**$passed 测试全绿**" })
    if ($t -ne $orig) {
        if ($Check) { Write-Host "[sync] OUT OF SYNC: $f"; $stale++ }
        else {
            [System.IO.File]::WriteAllText($p, $t, (New-Object System.Text.UTF8Encoding($false)))
            Write-Host "[sync] updated: $f"; $changes++
        }
    }
}

# 当前状态文档与历史发布快照分开校验：
# - HANDOFF 与当前状态行跟随 numbers.txt；
# - PLAN_0.12 只对照 0.12 冻结快照；
# - RELEASE_NOTES 的“0.11 发布快照”行只对照 0.11 冻结快照。
$linuxPassed = if ($linuxNumbers.ContainsKey('passed')) { $linuxNumbers['passed'] } else { -1 }
$linuxIgnored = if ($linuxNumbers.ContainsKey('ignored')) { $linuxNumbers['ignored'] } else { -1 }
$linuxTargets = if ($linuxNumbers.ContainsKey('targets')) { $linuxNumbers['targets'] } else { -1 }
$currentValues = @{
    passed          = $passed
    ignored         = $ignored
    targets         = $targets
    include_ignored = $includePassed
    linux_passed    = $linuxPassed
    linux_ignored   = $linuxIgnored
    linux_targets   = $linuxTargets
}
$snapshotValues = @{
    passed          = $releaseSnapshot['passed']
    ignored         = $releaseSnapshot['ignored']
    targets         = $releaseSnapshot['targets']
    include_ignored = $releaseSnapshot['include_ignored']
    linux_passed    = $releaseSnapshot['linux_passed']
    linux_ignored   = $releaseSnapshot['linux_ignored']
    linux_targets   = $releaseSnapshot['linux_targets']
}
$snapshot012Values = @{
    passed          = $releaseSnapshot012['passed']
    ignored         = $releaseSnapshot012['ignored']
    targets         = $releaseSnapshot012['targets']
    include_ignored = $releaseSnapshot012['include_ignored']
    linux_passed    = $releaseSnapshot012['linux_passed']
    linux_ignored   = $releaseSnapshot012['linux_ignored']
    linux_targets   = $releaseSnapshot012['linux_targets']
}
foreach ($key in @('passed', 'ignored', 'targets', 'include_ignored', 'linux_passed', 'linux_ignored', 'linux_targets')) {
    if (-not $releaseSnapshot.ContainsKey($key)) {
        Write-Host "[sync] FAIL: 0.11 发布快照缺少 $key（docs/evidence/numbers-v0.11.0-release-snapshot.txt）"
        exit 1
    }
    if (-not $releaseSnapshot012.ContainsKey($key)) {
        Write-Host "[sync] FAIL: 0.12 发布快照缺少 $key（docs/evidence/numbers-v0.12.0-release-snapshot.txt）"
        exit 1
    }
}

$anchoredRules = @(
    @{
        File = 'docs\HANDOFF.md'; Name = 'HANDOFF Windows'
        Pattern = '(?<pre>\| Windows 测试 \| \*\*)(?<passed>\d+)(?<mid1> passed / 0 failed / )(?<ignored>\d+)(?<mid2> ignored / )(?<targets>\d+)(?<post> targets\*\*)'
        Fields = @('passed', 'ignored', 'targets'); Template = '{pre}{passed}{mid1}{ignored}{mid2}{targets}{post}'
    },
    @{
        File = 'docs\HANDOFF.md'; Name = 'HANDOFF include-ignored'
        Pattern = '(?<pre>\| `--include-ignored` 全量 \| \*\*)(?<include_ignored>\d+)(?<mid1> passed / 0 failed / )(?<targets>\d+)(?<post> targets\*\*)'
        Fields = @('include_ignored', 'targets'); Template = '{pre}{include_ignored}{mid1}{targets}{post}'
    },
    @{
        File = 'docs\HANDOFF.md'; Name = 'HANDOFF Linux'
        Pattern = '(?<pre>\| Linux（X11 真 X 服务器 \+ workspace clippy） \| [^\r\n]*?\*\*)(?<linux_passed>\d+)(?<mid1> passed / )(?<linux_ignored>\d+)(?<mid2> ignored / )(?<linux_targets>\d+)(?<post> targets\*\*)'
        Fields = @('linux_passed', 'linux_ignored', 'linux_targets'); Template = '{pre}{linux_passed}{mid1}{linux_ignored}{mid2}{linux_targets}{post}'
    },
    @{
        File = 'docs\ACCEPTANCE.md'; Name = 'ACCEPTANCE Linux'
        Pattern = '(?<pre>Linux 当前工作树（[^）]*）为 \*\*)(?<linux_passed>\d+)(?<mid1> passed / 0 failed / )(?<linux_ignored>\d+)(?<mid2> ignored / )(?<linux_targets>\d+)(?<post> targets\*\*)'
        Fields = @('linux_passed', 'linux_ignored', 'linux_targets'); Template = '{pre}{linux_passed}{mid1}{linux_ignored}{mid2}{linux_targets}{post}'
    },
    @{
        File = 'docs\PLAN_0.12.0.md'; Name = 'PLAN 0.12 baseline'
        Pattern = '(?<pre>> 日期：[^·\r\n]+ · 0\.12\.0 发布树(?:归档快照)?（默认 )(?<passed>\d+)(?<mid1> passed / )(?<ignored>\d+)(?<post> ignored，)'
        Fields = @('passed', 'ignored'); Template = '{pre}{passed}{mid1}{ignored}{post}'; Snapshot012 = $true
    },
    @{
        File = 'docs\PLAN_0.12.0.md'; Name = 'PLAN 0.12 include-ignored'
        Pattern = '(?<pre>`--include-ignored` )(?<include_ignored>\d+)(?<post> passed；Windows 计数见)'
        Fields = @('include_ignored'); Template = '{pre}{include_ignored}{post}'; Snapshot012 = $true
    },
    @{
        File = 'docs\RELEASE_NOTES_v0.11.0.md'; Name = 'release snapshot Windows'
        Pattern = '(0\.11 发布快照（历史）：)(?<passed>\d+)( passed / 0 failed / )(?<ignored>\d+)( ignored / )(?<targets>\d+)( targets)'
        Fields = @('passed', 'ignored', 'targets'); Snapshot = $true
    },
    @{
        File = 'docs\RELEASE_NOTES_v0.11.0.md'; Name = 'release snapshot include-ignored'
        Pattern = '(0\.11 发布快照（历史）：)(?<include_ignored>\d+)( passed / 0 failed with --include-ignored)'
        Fields = @('include_ignored'); Snapshot = $true
    },
    @{
        File = 'docs\RELEASE_NOTES_v0.11.0.md'; Name = 'release snapshot Linux'
        Pattern = '(0\.11 发布快照（历史）：Linux )(?<linux_passed>\d+)( passed / 0 failed / )(?<linux_ignored>\d+)( ignored / )(?<linux_targets>\d+)( targets)'
        Fields = @('linux_passed', 'linux_ignored', 'linux_targets'); Snapshot = $true
    }
)

$anchoredFailures = 0
foreach ($rule in $anchoredRules) {
    $p = Join-Path $root $rule.File
    if (-not (Test-Path $p)) {
        Write-Host "[sync] FAIL: anchored doc missing: $($rule.File)"
        $anchoredFailures++
        continue
    }
    $values = if ($rule.Snapshot012) { $snapshot012Values } elseif ($rule.Snapshot) { $snapshotValues } else { $currentValues }
    $orig = [System.IO.File]::ReadAllText($p)
    $matches = @([regex]::Matches($orig, $rule.Pattern))
    if ($matches.Count -eq 0) {
        Write-Host "[sync] stale: $($rule.File) -- anchor missing for $($rule.Name)"
        $anchoredFailures++
        continue
    }

    $mismatch = @()
    foreach ($m in $matches) {
        foreach ($field in $rule.Fields) {
            $want = [int]$values[$field]
            $got = [int]$m.Groups[$field].Value
            if ($got -ne $want) {
                $mismatch += "$field=$got (want $want)"
            }
        }
    }
    if ($mismatch.Count -eq 0) { continue }

    if ($Check) {
        Write-Host "[sync] stale: $($rule.File) -- $($rule.Name): $($mismatch -join ', ')"
        $anchoredFailures++
        continue
    }
    if ($rule.Snapshot) {
        Write-Host "[sync] FAIL: frozen snapshot drift in $($rule.File) -- $($rule.Name): $($mismatch -join ', ')"
        $anchoredFailures++
        continue
    }

    $t = $orig
    for ($i = $matches.Count - 1; $i -ge 0; $i--) {
        $m = $matches[$i]
        $replacement = Expand-GateDocTemplate -Match $m -Values $values -Template $rule.Template
        $t = $t.Substring(0, $m.Index) + $replacement + $t.Substring($m.Index + $m.Length)
    }
    if ($t -ne $orig) {
        [System.IO.File]::WriteAllText($p, $t, (New-Object System.Text.UTF8Encoding($false)))
        Write-Host "[sync] updated: $($rule.File) ($($rule.Name))"
        $changes++
    }
}
if ($anchoredFailures -gt 0) {
    Write-Host "[sync] FAIL: $anchoredFailures anchored current/snapshot doc check(s) failed"
    exit 1
}

if ($Check) {
    if ($stale -gt 0) { Write-Host "[sync] $stale file(s) out of sync"; exit 1 }
    Write-Host "[sync] ok: doc numbers match numbers.txt (passed=$passed ignored=$ignored)"
    exit 0
}
Write-Host "[sync] wrote numbers.txt; updated $changes file(s)"
exit 0
