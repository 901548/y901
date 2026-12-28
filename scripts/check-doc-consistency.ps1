# 文档/发布元数据一致性守卫。
#
# 检查以下容易随 workspace 演化而漂移的事实：
#   * 发布脚本、打包脚本、CRATES_IO.md 的 crate 清单与 Cargo.toml members 一致；
#   * 当前 crate 数量在 STATUS.md / RELEASE_CHECKLIST.md 中已更新；
#   * 当前 workspace 版本的 Release Notes 与 MIGRATION 文档存在；
#   * release.yml 按 workspace version 派生文档路径，而非硬编码旧版本；
#   * docs/README.md 链接当前版本的 release / migration 文档。
#   * 审计、基准与 1.0 清单存在；ROADMAP 引用的反引号 docs 路径存在。
#
# 用法：pwsh -NoProfile -File scripts/check-doc-consistency.ps1
# 退出码：0 = 一致；1 = 有不一致。
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$failures = New-Object 'System.Collections.Generic.List[string]'

function Add-Failure {
    param([string]$Message)
    [void]$script:failures.Add($Message)
}

function Read-Text {
    param([string]$RelativePath)
    $path = Join-Path $script:root $RelativePath
    if (-not (Test-Path -LiteralPath $path)) {
        Add-Failure "missing required file: $RelativePath"
        return ''
    }
    return [System.IO.File]::ReadAllText($path)
}

function Get-QuotedValues {
    param([string]$Text, [string]$StartPattern, [char]$Quote)
    $match = [regex]::Match($Text, $StartPattern, [System.Text.RegularExpressions.RegexOptions]::Singleline)
    if (-not $match.Success) { return $null }
    $block = $match.Groups[1].Value
    $pattern = if ($Quote -eq "'") { "'([^']+)'" } else { '"([^"]+)"' }
    return @([regex]::Matches($block, $pattern) | ForEach-Object { $_.Groups[1].Value })
}

Push-Location $root
try {
    $cargo = Read-Text 'Cargo.toml'
    foreach ($required in @(
        'docs/audit/PROJECT_AUDIT.md',
        'docs/performance/BENCHMARKS.md',
        'docs/RELEASE/1.0_CHECKLIST.md'
    )) {
        [void](Read-Text $required)
    }
    $workspace = [regex]::Match($cargo, '(?ms)\[workspace\](.*?)(?=^\[|\z)').Groups[1].Value
    $memberPaths = Get-QuotedValues $workspace '(?m)^\s*members\s*=\s*\[(.*?)\]' '"'
    if ($null -eq $memberPaths -or $memberPaths.Count -eq 0) {
        Add-Failure 'cannot parse [workspace].members from Cargo.toml'
        $workspaceCrates = @()
    }
    else {
        $workspaceCrates = @($memberPaths | ForEach-Object { Split-Path -Leaf $_ } | Sort-Object)
    }

    $versionMatch = [regex]::Match($cargo, '(?ms)\[workspace\.package\](.*?)(?=^\[|\z)')
    $version = if ($versionMatch.Success) {
        [regex]::Match($versionMatch.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"').Groups[1].Value
    } else { '' }
    if (-not $version) {
        Add-Failure 'cannot parse [workspace.package].version from Cargo.toml'
    }

    foreach ($entry in @(
        @{ Path = 'scripts/publish-crates.ps1'; Start = '\$order\s*=\s*@\((.*?)\r?\n\)' },
        @{ Path = 'scripts/check-packaging.ps1'; Start = '\$order\s*=\s*@\((.*?)\r?\n\)' }
    )) {
        $text = Read-Text $entry.Path
        $order = Get-QuotedValues $text $entry.Start "'"
        if ($null -eq $order) {
            Add-Failure "$($entry.Path): cannot parse `$order array"
            continue
        }
        $missing = @($workspaceCrates | Where-Object { $order -notcontains $_ })
        $extra = @($order | Where-Object { $workspaceCrates -notcontains $_ })
        if ($missing.Count -gt 0) {
            Add-Failure "$($entry.Path): missing workspace crates -> $($missing -join ', ')"
        }
        if ($extra.Count -gt 0) {
            Add-Failure "$($entry.Path): unknown crates -> $($extra -join ', ')"
        }
    }

    $cratesIo = Read-Text 'docs/CRATES_IO.md'
    $orderDoc = [regex]::Match($cratesIo, '(?ms)## 发布顺序(.*?)(?=^## |\z)').Groups[1].Value
    foreach ($crate in $workspaceCrates) {
        if ($orderDoc -notmatch ('(?m)^' + [regex]::Escape($crate) + '\s*$')) {
            Add-Failure "docs/CRATES_IO.md publish order is missing $crate"
        }
    }
    if ($cratesIo -notmatch ([regex]::Escape("$($workspaceCrates.Count) 个 crate"))) {
        Add-Failure "docs/CRATES_IO.md must state the current workspace crate count ($($workspaceCrates.Count))"
    }

    $status = Read-Text 'docs/STATUS.md'
    if ($status -notmatch ([regex]::Escape("$($workspaceCrates.Count) crate"))) {
        Add-Failure "docs/STATUS.md must state the current workspace crate count ($($workspaceCrates.Count))"
    }
    $checklist = Read-Text 'docs/RELEASE_CHECKLIST.md'
    if ($checklist -notmatch ([regex]::Escape("$($workspaceCrates.Count) 个 workspace crate"))) {
        Add-Failure "docs/RELEASE_CHECKLIST.md must state the current workspace crate count ($($workspaceCrates.Count))"
    }

    if ($version) {
        $parts = $version.Split('.')
        $series = if ($parts.Count -ge 2) { "$($parts[0]).$($parts[1])" } else { $version }
        $notes = "docs/RELEASE_NOTES_v$version.md"
        $migration = "docs/MIGRATION_$series.md"
        foreach ($required in @($notes, $migration)) {
            if (-not (Test-Path -LiteralPath (Join-Path $root $required))) {
                Add-Failure "missing current-version release document: $required"
            }
        }
        $release = Read-Text '.github/workflows/release.yml'
        if ($release -notmatch 'RELEASE_NOTES_v\$version\.md') {
            Add-Failure '.github/workflows/release.yml must derive release notes from $version'
        }
        if ($release -notmatch 'MIGRATION_\$releaseSeries\.md') {
            Add-Failure '.github/workflows/release.yml must derive migration path from the version series'
        }
        if ($release -match 'RELEASE_NOTES_v0\.15\.0\.md' -or $release -match 'MIGRATION_0\.15\.md') {
            Add-Failure '.github/workflows/release.yml still hardcodes 0.15 release documents'
        }
        $readme = Read-Text 'docs/README.md'
        foreach ($link in @(($notes -replace '^docs/', ''), ($migration -replace '^docs/', ''))) {
            if ($readme -notmatch [regex]::Escape("($link)")) {
                Add-Failure "docs/README.md is missing link to $link"
            }
        }
    }

    $roadmap = Read-Text 'docs/ROADMAP.md'
    $roadmapPaths = @(
        [regex]::Matches($roadmap, '`(docs/[A-Za-z0-9_./-]+\.md)`') |
            ForEach-Object { $_.Groups[1].Value } |
            Sort-Object -Unique
    )
    if ($roadmapPaths.Count -eq 0) {
        Add-Failure 'docs/ROADMAP.md must reference current docs paths with backticks'
    }
    foreach ($relative in $roadmapPaths) {
        if (-not (Test-Path -LiteralPath (Join-Path $root $relative) -PathType Leaf)) {
            Add-Failure "docs/ROADMAP.md references a missing path: $relative"
        }
    }
}
finally {
    Pop-Location
}

if ($failures.Count -gt 0) {
    Write-Host ("[doc-consistency] FAIL: {0} issue(s)" -f $failures.Count)
    foreach ($failure in $failures) {
        Write-Host "  - $failure"
    }
    exit 1
}

Write-Host ("[doc-consistency] OK: {0} workspace crates, version {1}" -f $workspaceCrates.Count, $version)
exit 0
