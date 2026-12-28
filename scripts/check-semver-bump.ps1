# semver 纪律守卫（离线，不联网）。
#
# 为什么需要它：仓库的约定是“0.x 下破坏性变更升 minor、patch 只修 bug”，
# 但这条约定只写在 README 里，没有机器检查。历史上已经出现过带 `!` 的提交
# 落进 patch 版本（v0.2.1），而该版发布说明写着“无破坏性变更”。
#
# 规则（自最近 tag 到 HEAD）：
#   1. 出现 `type(scope)!:` 形式的提交，或 commit body 含 `BREAKING CHANGE:` /
#      `BREAKING-CHANGE:` 时，workspace 版本必须相对最近 tag 升 minor 或 major
#      （patch 或未升级都算失败）；
#   2. 若本机有 `cargo-semver-checks`，以严格 patch 兼容口径对最近 tag 运行真实
#      公共 API diff。这样即使 0.x minor 升级会被工具按“重大版本变化”跳过全部
#      lint，脚本仍能列出真实破坏项；再按 0.x 规则判断当前 bump 是否覆盖它们。
#      发现破坏性 API 而版本未升到允许破坏的级别时，`-RequireApiDiff` 下失败；
#      默认模式打印 WARNING（不把未验证/未升版的 API 兼容当成通过）；
#   3. 没有破坏性提交标记且 API diff 兼容时不强制升版本（版本升级发生在
#      发布准备的提交里，允许日常 PR 保持版本号不变）。
#
# 为什么规则 2 不要求“必须升版本”：版本号是发布时统一 bump 的，若每次 PR 都要求
# 已经 bump，CI 会在发布后的所有 PR 上误报。真正要挡的是“破坏性变更落进 patch 版”。
#
# 用法：
#   pwsh -NoProfile -File scripts/check-semver-bump.ps1
#   pwsh -NoProfile -File scripts/check-semver-bump.ps1 -Tag v0.2.5
#   pwsh -NoProfile -File scripts/check-semver-bump.ps1 -BaselineTag v0.15.0
#   pwsh -NoProfile -File scripts/check-semver-bump.ps1 -RequireApiDiff
#   pwsh -NoProfile -File scripts/check-semver-bump.ps1 -RequireApiDiff -Online
#   pwsh -NoProfile -File scripts/check-semver-bump.ps1 -StrictSignoff `
#       -AllowNewCrate y901-backend-wayland -ReportPath semver-signoff.json
param(
    [string]$Tag = '',
    # 显式指定 API/提交比较基线；优先级高于 -Tag，且不做“当前发布 tag
    # 回溯到上一个 tag”的自动改写，便于复现某个固定版本的 SemVer 审计。
    [string]$BaselineTag = '',
    # 首次发布且尚无 v* tag 时，必须显式选择 bootstrap；CI 用仓库变量
    # Y901_SEMVER_BOOTSTRAP=1 传入，日志可审计。
    [switch]$Bootstrap,
    # 发布门禁使用：要求真实 cargo-semver-checks 可用，且破坏性 API 必须由
    # 符合 0.x/1.x 规则的版本提升覆盖；缺工具或 API 破坏未升版都会失败。
    [switch]$RequireApiDiff,
    # 干净 CI runner 没有预热的 registry 索引；使用本开关时不再强制
    # CARGO_NET_OFFLINE，让 cargo-semver-checks 能联网解析依赖。
    [switch]$Online,
    # 发布签核模式：要求 API diff 工具可用、所有新 crate 显式列在
    # -AllowNewCrate，并强制写出可归档的 JSON 清单（-ReportPath）。
    [switch]$StrictSignoff,
    # 基线 tag 中尚不存在的 crate；只允许这些名字在签核中按“新增 crate”
    # 跳过 API diff。未列入的新增 crate 在 -StrictSignoff 下阻断。
    [string[]]$AllowNewCrate = @(),
    # 结构化签核清单输出路径；相对路径按仓库根解析，父目录自动创建。
    [string]$ReportPath = ''
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

if ($StrictSignoff) {
    $RequireApiDiff = $true
}

$script:semverReport = [ordered]@{
    schemaVersion = 1
    status = 'failed'
    passed = $false
    baselineTag = $null
    baselineVersion = $null
    workspaceVersion = $null
    bump = 'none'
    breakingCommits = @()
    apiDiff = [ordered]@{
        required = [bool]$RequireApiDiff
        tool = $null
        checkedCrates = @()
        breakingCrates = @()
        toolErrors = @()
        newCrates = @()
        allowedNewCrates = @()
        unapprovedNewCrates = @()
    }
    failures = @()
}
$script:semverFailures = New-Object 'System.Collections.Generic.List[string]'
$script:semverReportPath = ''
if ($ReportPath) {
    $script:semverReportPath = if ([System.IO.Path]::IsPathRooted($ReportPath)) {
        [System.IO.Path]::GetFullPath($ReportPath)
    } else {
        [System.IO.Path]::GetFullPath((Join-Path $root $ReportPath))
    }
}

function Write-SemverManifest([string]$status, [bool]$passed) {
    if (-not $script:semverReportPath) { return }
    $script:semverReport.status = $status
    $script:semverReport.passed = $passed
    $script:semverReport.failures = @($script:semverFailures)
    $parent = Split-Path -Parent $script:semverReportPath
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        [void](New-Item -ItemType Directory -Path $parent -Force)
    }
    $json = $script:semverReport | ConvertTo-Json -Depth 10
    [System.IO.File]::WriteAllText(
        $script:semverReportPath,
        $json + [Environment]::NewLine,
        [System.Text.UTF8Encoding]::new($false)
    )
    Write-Host "[semver] manifest: $($script:semverReportPath)"
}

function Fail([string]$msg) {
    Write-Host "[semver] FAIL: $msg"
    $script:semverFailures.Add($msg)
    Write-SemverManifest 'failed' $false
    exit 1
}

if ($StrictSignoff -and -not $script:semverReportPath) {
    Fail '-StrictSignoff 需要显式 -ReportPath，以便归档可审计签核清单'
}
$allowedNewCrates = @(
    $AllowNewCrate |
        ForEach-Object { $_ -split ',' } |
        ForEach-Object { $_.Trim() } |
        Where-Object { $_ } |
        Sort-Object -Unique
)
$script:semverReport.apiDiff.allowedNewCrates = @($allowedNewCrates)
$allowedNewSet = [System.Collections.Generic.HashSet[string]]::new(
    [System.StringComparer]::Ordinal
)
foreach ($name in $allowedNewCrates) {
    [void]$allowedNewSet.Add($name)
}

function Get-WorkspaceVersion {
    $text = [System.IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
    $m = [regex]::Match($text, '(?ms)\[workspace\.package\](.*?)(?:^\[|\z)')
    if (-not $m.Success) { return '' }
    return [regex]::Match($m.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"').Groups[1].Value
}

function Parse-Semver([string]$v) {
    # 只支持 X.Y.Z（发布必须稳定版；预发布标签只用于 tag 比较时跳过）。
    $m = [regex]::Match($v, '^(\d+)\.(\d+)\.(\d+)$')
    if (-not $m.Success) { return $null }
    return [pscustomobject]@{
        Major = [int]$m.Groups[1].Value
        Minor = [int]$m.Groups[2].Value
        Patch = [int]$m.Groups[3].Value
    }
}

if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    Write-Host '[semver] 跳过：没有 git（发布包/CI 解压目录下不适用）'
    Write-SemverManifest 'skipped' $true
    exit 0
}

$current = Get-WorkspaceVersion
if (-not $current) { Fail '读不到 workspace 版本号' }
$currentSem = Parse-Semver $current
if (-not $currentSem) { Fail "workspace 版本不是稳定 SemVer：$current" }
$script:semverReport.workspaceVersion = $current

$explicitBaseline = $false
if ($BaselineTag) {
    if ($Tag -and $Tag -ne $BaselineTag) {
        Write-Host "[semver] WARNING: -BaselineTag $BaselineTag overrides -Tag $Tag"
    }
    $Tag = $BaselineTag
    $explicitBaseline = $true
}
elseif (-not $Tag) {
    $Tag = (git describe --tags --abbrev=0 --match 'v[0-9]*' 2>$null)
}
if (-not $Tag) {
    if ($Bootstrap -or $env:Y901_SEMVER_BOOTSTRAP -eq '1') {
        Write-Host '[semver] bootstrap：找不到任何 v* tag；已由显式 bootstrap 允许（非日常路径）'
        Write-SemverManifest 'skipped' $true
        exit 0
    }
    Fail '找不到任何 v* tag；首次发布必须显式设置 Y901_SEMVER_BOOTSTRAP=1（或传 -Bootstrap）'
}

# 发布 tag 触发 CI 时，最近 tag 就是待发布版本自身；回溯到它的父提交找
# 上一个版本 tag（例如 v0.16.0 -> v0.15.0），避免把当前版本与自身比较、
# 并让 `git log $Tag..HEAD` 覆盖真实发布差异。
if (-not $explicitBaseline -and $Tag.TrimStart('v') -eq $current) {
    $previousTag = (git describe --tags --abbrev=0 --match 'v[0-9]*' "${Tag}^{commit}^" 2>$null)
    if ($previousTag -and $previousTag -ne $Tag) {
        Write-Host "[semver] current release tag $Tag matches workspace version $current; comparing against previous tag $previousTag"
        $Tag = $previousTag
    }
}

$tagVersion = $Tag.TrimStart('v')
$tagSem = Parse-Semver $tagVersion
if (-not $tagSem) {
    Write-Host "[semver] 跳过：最近 tag $Tag 不是稳定的 vX.Y.Z（预发布/临时 tag 不参与比较）"
    $script:semverReport.baselineTag = $Tag
    Write-SemverManifest 'skipped' $true
    exit 0
}
$script:semverReport.baselineTag = $Tag
$script:semverReport.baselineVersion = $tagVersion

$bump = 'none'
if ($currentSem.Major -gt $tagSem.Major) { $bump = 'major' }
elseif ($currentSem.Major -eq $tagSem.Major -and $currentSem.Minor -gt $tagSem.Minor) { $bump = 'minor' }
elseif ($currentSem.Major -eq $tagSem.Major -and $currentSem.Minor -eq $tagSem.Minor -and $currentSem.Patch -gt $tagSem.Patch) { $bump = 'patch' }
elseif ($currentSem.Major -lt $tagSem.Major -or ($currentSem.Major -eq $tagSem.Major -and $currentSem.Minor -lt $tagSem.Minor)) {
    Fail "workspace 版本 $current 比最近 tag $Tag 还旧（版本号不能回退）"
}
$script:semverReport.bump = $bump

$logLines = & git log "$Tag..HEAD" --format='%s%x1f%b%x1e' 2>$null
$logExit = $LASTEXITCODE
if ($logExit -ne 0) { Fail "git log $Tag..HEAD 失败" }
$logRaw = @($logLines) -join "`n"

# conventional commit 的破坏性标记：subject 的 `type(scope)!:` 或 body 的
# `BREAKING CHANGE:` / `BREAKING-CHANGE:`（后者不依赖作者是否记得写 `!`）。
$breaking = New-Object 'System.Collections.Generic.List[string]'
foreach ($record in ($logRaw -split "`x1e")) {
    if (-not $record.Trim()) { continue }
    $parts = $record -split "`x1f", 2
    $subject = $parts[0].Trim()
    $body = if ($parts.Count -gt 1) { $parts[1] } else { '' }
    $hasBang = $subject -match '^[a-zA-Z]+(\([^)]*\))?!:'
    $hasBreakingFooter = $body -match '(?m)^BREAKING[ -]CHANGE:\s*\S'
    if ($hasBang -or $hasBreakingFooter) {
        [void]$breaking.Add($subject)
    }
}

$failureCount = 0
$breakingAllowed = (($tagSem.Major -eq 0) -and ($bump -eq 'minor' -or $bump -eq 'major')) -or
    (($tagSem.Major -ge 1) -and ($bump -eq 'major'))
if ($breaking.Count -gt 0 -and -not $breakingAllowed) {
    $failureCount++
    $script:semverFailures.Add("破坏性提交标记未由 $Tag -> $current（$bump）覆盖")
    Write-Host '[semver] FAIL: 找到破坏性提交标记：'
    $breaking | ForEach-Object { Write-Host "  - $_" }
    Write-Host "[semver] 当前版本只从 $tagVersion 到 $current（$bump）——应升 minor，或撤销/修正破坏性变更"
}
elseif ($breaking.Count -gt 0) {
    Write-Host "[semver] ok: $Tag -> $current（$bump，含 $($breaking.Count) 个破坏性提交标记）"
}
else {
    Write-Host "[semver] ok: $Tag -> $current（$bump，无破坏性提交标记）"
}
$script:semverReport.breakingCommits = @($breaking)

# 真实公共 API diff：提交信息可能漏写 `!` 或谎报“无破坏性变更”，因此有工具
# 时始终实际对比最近 tag；发布门禁用 -RequireApiDiff 强制。
$versionLine = $null
$apiBreaking = New-Object 'System.Collections.Generic.List[string]'
$apiToolErrors = New-Object 'System.Collections.Generic.List[string]'
$apiCheckedNames = New-Object 'System.Collections.Generic.List[string]'
$apiNewNames = New-Object 'System.Collections.Generic.List[string]'
$apiUnapprovedNew = New-Object 'System.Collections.Generic.List[string]'
$semverChecks = Get-Command cargo-semver-checks -ErrorAction SilentlyContinue
if (-not $semverChecks) {
    $script:semverReport.apiDiff.tool = 'missing'
    if ($RequireApiDiff) {
        $failureCount++
        $script:semverFailures.Add('cargo-semver-checks 未安装，无法执行要求的 API diff')
        Write-Host '[semver] FAIL: -RequireApiDiff 需要 cargo-semver-checks，但 PATH 上找不到它'
        Write-Host '[semver] 安装：cargo install --locked cargo-semver-checks --version 0.49.0'
    }
    else {
        Write-Host '[semver] WARNING: cargo-semver-checks 未安装；真实 API diff 未验证（NOT VERIFIED）。Release Readiness 使用 -RequireApiDiff 强制。'
    }
}
else {
    $versionLine = (& $semverChecks.Source --version 2>$null | Out-String).Trim()
    $script:semverReport.apiDiff.tool = $versionLine
    Write-Host "[semver] running API diff: $versionLine vs $Tag"

    # 逐 crate 运行：`cargo semver-checks --workspace` 遇到基线标签中还不存在的
    # 新 crate（如 0.15 之后的 y901-backend-wayland）会直接以工具错误退出，
    # 从而把“新 crate”误报成 API 失败。这里先按当前 manifest 枚举 workspace
    # crate，再检查该 crate 的 manifest 是否存在于基线标签。
    $cratesRoot = Join-Path $root 'crates'
    $crateManifests = @()
    if (Test-Path -LiteralPath $cratesRoot) {
        foreach ($dir in Get-ChildItem -LiteralPath $cratesRoot -Directory | Sort-Object Name) {
            $manifestPath = Join-Path $dir.FullName 'Cargo.toml'
            if (-not (Test-Path -LiteralPath $manifestPath)) { continue }
            $manifestText = [System.IO.File]::ReadAllText($manifestPath)
            $pkgSection = [regex]::Match($manifestText, '(?ms)^\[package\](.*?)(?:^\[|\z)')
            if (-not $pkgSection.Success) { continue }
            $crateName = [regex]::Match($pkgSection.Groups[1].Value, '(?m)^\s*name\s*=\s*"([^"]+)"').Groups[1].Value
            if ($crateName) {
                $crateManifests += [pscustomobject]@{
                    Name = $crateName
                    Rel = "crates/$($dir.Name)/Cargo.toml"
                }
            }
        }
    }

    $apiChecked = 0
    $apiSkippedNew = 0
    # 默认离线：cargo-semver-checks 在 facade/all-features 场景会嵌套
    # 执行 `cargo update`，必须显式禁止继承环境后意外访问 crates.io。
    # -Online（Release Readiness 的干净 runner）则允许联网解析 registry。
    # 强制 `--release-type patch`：在 0.15 -> 0.16 这种 0.x minor 升级上，
    # 工具自动推导会把 0.16 当成允许任意破坏的 major change 并跳过全部 lint；
    # patch 口径才会实际执行 223 项检查，随后由本脚本按项目 0.x 规则解释破坏项。
    $previousCargoNetOffline = $env:CARGO_NET_OFFLINE
    if ($Online) {
        Remove-Item Env:\CARGO_NET_OFFLINE -ErrorAction SilentlyContinue
    }
    else {
        $env:CARGO_NET_OFFLINE = 'true'
    }
    foreach ($crate in $crateManifests) {
        & git cat-file -e "${Tag}:$($crate.Rel)" 2>$null
        if ($LASTEXITCODE -ne 0) {
            [void]$apiNewNames.Add($crate.Name)
            $allowedNew = $allowedNewSet.Contains($crate.Name)
            if ($allowedNew) {
                Write-Host "[semver] skip allowed new crate $($crate.Name) (not present in $Tag)"
            }
            else {
                Write-Host "[semver] skip new crate $($crate.Name) (not present in $Tag)"
                if ($StrictSignoff) {
                    [void]$apiUnapprovedNew.Add($crate.Name)
                }
            }
            $apiSkippedNew++
            continue
        }
        Write-Host "[semver] checking $($crate.Name) against $Tag"
        & $semverChecks.Source -p $crate.Name --all-features --baseline-rev $Tag --release-type patch --color never
        $crateExit = $LASTEXITCODE
        $apiChecked++
        [void]$apiCheckedNames.Add($crate.Name)
        if ($crateExit -eq 100) {
            [void]$apiBreaking.Add($crate.Name)
        }
        elseif ($crateExit -ne 0) {
            [void]$apiToolErrors.Add("$($crate.Name) (exit $crateExit)")
        }
    }
    $currentNames = @($crateManifests | ForEach-Object { $_.Name })
    if ($StrictSignoff) {
        $actualNewSet = [System.Collections.Generic.HashSet[string]]::new(
            [System.StringComparer]::Ordinal
        )
        foreach ($name in $apiNewNames) {
            [void]$actualNewSet.Add($name)
        }
        foreach ($name in $allowedNewCrates) {
            if (-not $actualNewSet.Contains($name)) {
                $failureCount++
                $script:semverFailures.Add(
                    "-AllowNewCrate 中的 `"$name`" 不是相对 $Tag 的新增 crate"
                )
                Write-Host "[semver] FAIL: -AllowNewCrate 中的 `"$name`" 不是相对 $Tag 的新增 crate"
            }
        }
        if ($apiUnapprovedNew.Count -gt 0) {
            $failureCount++
            $script:semverFailures.Add(
                "未获 -AllowNewCrate 批准的新增 crate：$($apiUnapprovedNew -join ', ')"
            )
            Write-Host (
                "[semver] FAIL: 未获 -AllowNewCrate 批准的新增 crate：" +
                "$($apiUnapprovedNew -join ', ')"
            )
        }
    }
    if ($null -eq $previousCargoNetOffline) {
        Remove-Item Env:\CARGO_NET_OFFLINE -ErrorAction SilentlyContinue
    }
    else {
        $env:CARGO_NET_OFFLINE = $previousCargoNetOffline
    }

    # 基线里有、当前 workspace 已不存在的 crate 也必须报出来（删除公共 crate
    # 属于破坏性变更；上面的逐 crate 循环不会自然看到它）。
    $baselineDirs = @(& git ls-tree -d --name-only $Tag crates 2>$null)
    foreach ($entry in $baselineDirs) {
        if (-not $entry) { continue }
        $relManifest = "$entry/Cargo.toml"
        $baseManifest = (& git show "${Tag}:$relManifest" 2>$null) -join "`n"
        $baseSection = [regex]::Match($baseManifest, '(?ms)^\[package\](.*?)(?:^\[|\z)')
        if (-not $baseSection.Success) { continue }
        $baseName = [regex]::Match($baseSection.Groups[1].Value, '(?m)^\s*name\s*=\s*"([^"]+)"').Groups[1].Value
        if ($baseName -and ($currentNames -notcontains $baseName)) {
            Write-Host "[semver] removed crate detected: $baseName (present in $Tag, missing from workspace)"
            [void]$apiBreaking.Add($baseName)
        }
    }

    if ($apiToolErrors.Count -gt 0) {
        $failureCount++
        $script:semverFailures.Add(
            "cargo-semver-checks 工具错误：$($apiToolErrors -join ', ')"
        )
        Write-Host "[semver] FAIL: cargo-semver-checks 工具错误：$($apiToolErrors -join ', ')"
    }
    if ($RequireApiDiff -and $apiChecked -eq 0) {
        $failureCount++
        $script:semverFailures.Add('-RequireApiDiff 未实际检查任何既有 crate')
        Write-Host '[semver] FAIL: -RequireApiDiff 未实际检查任何既有 crate'
    }

    if ($apiBreaking.Count -eq 0 -and $apiToolErrors.Count -eq 0) {
        Write-Host "[semver] ok: cargo-semver-checks checked $apiChecked crate(s), skipped $apiSkippedNew new crate(s); 未发现相对 $Tag 的破坏性 API 变更"
    }
    elseif ($apiBreaking.Count -gt 0 -and $breakingAllowed) {
        Write-Host "[semver] ok: cargo-semver-checks 在 $apiChecked crate(s) 中确认破坏性 API 差异：$($apiBreaking -join ', ')"
        Write-Host "[semver] ok: 这些差异由 $Tag -> $current 的 $bump 版本提升允许；发布前必须逐项记录在迁移说明中"
    }
    elseif ($apiBreaking.Count -gt 0 -and $bump -eq 'patch') {
        $failureCount++
        $script:semverFailures.Add(
            "API 破坏不能进入 patch 版本：$($apiBreaking -join ', ')"
        )
        Write-Host "[semver] FAIL: cargo-semver-checks 报告的 API 破坏不能进入 patch 版本：$($apiBreaking -join ', ')"
    }
    elseif ($apiBreaking.Count -gt 0 -and $RequireApiDiff) {
        $failureCount++
        $script:semverFailures.Add(
            "API 破坏未被版本 $current（$bump）覆盖：$($apiBreaking -join ', ')"
        )
        Write-Host "[semver] FAIL: cargo-semver-checks 报告真实 API 破坏，但版本仍为 $current（相对 $Tag 为 $bump）——发布前必须提升到允许破坏的版本：$($apiBreaking -join ', ')"
    }
    elseif ($apiBreaking.Count -gt 0) {
        Write-Host "[semver] WARNING: cargo-semver-checks 报告相对 $Tag 的 API 破坏：$($apiBreaking -join ', ')；当前版本仍为 $current（$bump）。日常 PR 不强制 bump；发布前必须提升到允许破坏的版本或移除破坏性变更（本次未阻断）。"
    }
}

$script:semverReport.apiDiff.checkedCrates = @($apiCheckedNames)
$script:semverReport.apiDiff.breakingCrates = @($apiBreaking)
$script:semverReport.apiDiff.toolErrors = @($apiToolErrors)
$script:semverReport.apiDiff.newCrates = @($apiNewNames)
$script:semverReport.apiDiff.unapprovedNewCrates = @($apiUnapprovedNew)

if ($failureCount -gt 0) {
    Fail "$failureCount 项 SemVer 检查未通过"
}
Write-Host '[semver] ok: 提交标记与可用的 API diff 检查通过'
Write-SemverManifest 'passed' $true
exit 0
