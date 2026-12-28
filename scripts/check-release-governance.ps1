# Release-governance guard for Y901.
#
# Verifies static invariants that must hold before a release:
#   * release-facing documents carry exactly one workspace-version baseline
#     marker within their first 20 lines;
#   * docs/README.md indexes the live release-facing documents under docs/;
#   * SECURITY.md contains the required policy sections, reporting channels,
#     current version, fixed nexaccess-unix pin and accepted advisory ids;
#   * deny.toml advisory ignores match both cargo-audit workflows and are
#     documented in docs/DEPENDENCIES.md and SECURITY.md;
#   * cargo-deny steps pass both --all-features and --locked;
#   * release preflight requires SECURITY.md and packaging waits for deny;
#   * CI and release workflows run this guard in self-test and scan modes.
#
# Usage:
#   pwsh -NoProfile -File scripts/check-release-governance.ps1
#   pwsh -NoProfile -File scripts/check-release-governance.ps1 -SelfTest
# Exit code: 0 = clean; 1 = violation or guard error.

param(
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$placeholders = '(?i)\b(?:TODO|TBD|FIXME)\b|待补|待定'

function Get-WorkspaceVersion {
    param([string]$Text)

    $section = [regex]::Match($Text, '(?ms)^\[workspace\.package\](.*?)(?=^\[|\z)')
    if (-not $section.Success) { return '' }
    $version = [regex]::Match($section.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"')
    if (-not $version.Success) { return '' }
    return $version.Groups[1].Value
}

function Get-VersionMarkerIssues {
    param(
        [string[]]$Lines,
        [string]$Version,
        [int]$MaxLines = 20
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $found = New-Object 'System.Collections.Generic.List[object]'
    $limit = [Math]::Min($Lines.Length, $MaxLines)
    for ($index = 0; $index -lt $limit; $index++) {
        $match = [regex]::Match(
            $Lines[$index],
            '^\s*>\s*版本基线\s*/\s*Version baseline:\s*`([^`]+)`\s*$'
        )
        if ($match.Success) {
            [void]$found.Add([pscustomobject]@{
                Line = $index + 1
                Version = $match.Groups[1].Value
            })
        }
    }

    if ($found.Count -ne 1) {
        [void]$issues.Add(
            "expected exactly one version-baseline marker within first $MaxLines lines (found $($found.Count))"
        )
        return @($issues.ToArray())
    }
    if ($found[0].Version -ne $Version) {
        [void]$issues.Add(
            "version-baseline marker on line $($found[0].Line) is '$($found[0].Version)', expected '$Version'"
        )
    }
    return @($issues.ToArray())
}

function Get-SecurityPolicyIssues {
    param(
        [string]$Text,
        [string]$Version,
        [string]$PinVersion,
        [string[]]$AdvisoryIds
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $headings = @(
        '支持范围',
        '报告漏洞',
        '响应流程',
        '已知未修复风险与限制',
        '依赖与供应链'
    )
    foreach ($heading in $headings) {
        $match = [regex]::Match($Text, '(?m)^##\s+' + [regex]::Escape($heading) + '\s*$')
        if (-not $match.Success) {
            [void]$issues.Add("missing required section '## $heading'")
            continue
        }
        $tail = $Text.Substring($match.Index + $match.Length)
        $next = [regex]::Match($tail, '(?m)^##\s+')
        $body = if ($next.Success) { $tail.Substring(0, $next.Index) } else { $tail }
        if ([string]::IsNullOrWhiteSpace($body)) {
            [void]$issues.Add("section '## $heading' is empty")
        }
    }

    $requiredPhrases = @(
        @{ Value = 'Security → Report a vulnerability'; Description = 'GitHub private vulnerability reporting channel' },
        @{ Value = '[SECURITY]'; Description = 'non-detail issue fallback channel' },
        @{ Value = ('`' + $Version + '`'); Description = "current workspace version $Version" },
        @{ Value = 'nexaccess-unix'; Description = 'fixed AT-SPI adapter package name' },
        @{ Value = ('=' + $PinVersion); Description = "exact nexaccess-unix pin =$PinVersion" }
    )
    foreach ($phrase in $requiredPhrases) {
        if (-not $Text.Contains($phrase.Value)) {
            [void]$issues.Add("missing $($phrase.Description)")
        }
    }

    foreach ($id in @($AdvisoryIds | Sort-Object -Unique)) {
        if ($Text -notmatch ('(?<![0-9])' + [regex]::Escape($id) + '(?![0-9])')) {
            [void]$issues.Add("missing documented advisory ignore $id")
        }
    }
    if ($Text -match $placeholders) {
        [void]$issues.Add('security policy contains a TODO/TBD-style placeholder')
    }
    return @($issues.ToArray())
}

function Get-DenyPolicyAdvisories {
    param([string]$Text)

    $section = [regex]::Match($Text, '(?ms)^\[advisories\]\s*\r?\n(.*?)(?=^\[|\z)')
    if (-not $section.Success) {
        return [pscustomobject]@{ Found = $false; Ids = @() }
    }
    $ignore = [regex]::Match($section.Groups[1].Value, '(?ms)^\s*ignore\s*=\s*\[(.*?)\]')
    if (-not $ignore.Success) {
        return [pscustomobject]@{ Found = $false; Ids = @() }
    }
    $ids = @(
        [regex]::Matches($ignore.Groups[1].Value, 'RUSTSEC-\d{4}-\d{4}') |
            ForEach-Object { $_.Value } |
            Sort-Object -Unique
    )
    return [pscustomobject]@{ Found = $true; Ids = $ids }
}

function Get-WorkflowAuditAdvisories {
    param([string]$Text)

    $ids = New-Object 'System.Collections.Generic.List[string]'
    $malformed = New-Object 'System.Collections.Generic.List[string]'
    foreach ($match in [regex]::Matches($Text, '--ignore(?:\s+|=)([A-Za-z0-9_-]+)')) {
        $value = $match.Groups[1].Value
        if ($value -match '^RUSTSEC-\d{4}-\d{4}$') {
            [void]$ids.Add($value)
        }
        else {
            [void]$malformed.Add($value)
        }
    }
    return [pscustomobject]@{
        Ids = @($ids | Sort-Object -Unique)
        Malformed = @($malformed | Sort-Object -Unique)
    }
}

function Compare-AdvisoryIds {
    param(
        [string[]]$Expected,
        [string[]]$Actual,
        [string]$Label
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $expectedSet = @($Expected | Sort-Object -Unique)
    $actualSet = @($Actual | Sort-Object -Unique)
    if ($expectedSet.Count -eq 0) {
        [void]$issues.Add("deny.toml advisory ignore set is empty")
        return @($issues.ToArray())
    }
    $missing = @($expectedSet | Where-Object { $actualSet -notcontains $_ })
    $extra = @($actualSet | Where-Object { $expectedSet -notcontains $_ })
    if ($missing.Count -gt 0) {
        [void]$issues.Add("$Label is missing ignore id(s): $($missing -join ', ')")
    }
    if ($extra.Count -gt 0) {
        [void]$issues.Add("$Label has ignore id(s) not in deny.toml: $($extra -join ', ')")
    }
    return @($issues.ToArray())
}

function Get-CargoDenyArgumentIssues {
    param(
        [string]$Text,
        [string]$Label
    )

    $lines = $Text -split "\r?\n"
    $issues = New-Object 'System.Collections.Generic.List[string]'
    $found = 0
    for ($index = 0; $index -lt $lines.Length; $index++) {
        if ($lines[$index] -notmatch 'uses:\s*EmbarkStudios/cargo-deny-action@') { continue }
        $found++
        $block = New-Object 'System.Collections.Generic.List[string]'
        $limit = [Math]::Min($lines.Length, $index + 12)
        for ($cursor = $index; $cursor -lt $limit; $cursor++) {
            if ($cursor -gt $index -and $lines[$cursor] -match '^\s*-\s+(?:uses|name|run):') { break }
            [void]$block.Add($lines[$cursor])
        }
        $blockText = $block -join "`n"
        if ($blockText -notmatch '(?m)^\s*command:\s*check\s*$') {
            [void]$issues.Add("$Label cargo-deny step must set 'command: check'")
        }
        $arguments = [regex]::Match($blockText, '(?m)^\s*arguments:\s*(.+?)\s*$')
        if (-not $arguments.Success) {
            [void]$issues.Add("$Label cargo-deny step is missing arguments")
            continue
        }
        $value = $arguments.Groups[1].Value
        if ($value -notmatch '--all-features') {
            [void]$issues.Add("$Label cargo-deny arguments must include --all-features")
        }
        if ($value -notmatch '--locked') {
            [void]$issues.Add("$Label cargo-deny arguments must include --locked")
        }
    }
    if ($found -eq 0) {
        [void]$issues.Add("$Label has no EmbarkStudios/cargo-deny-action step")
    }
    return @($issues.ToArray())
}

function Get-WorkflowInvocationIssues {
    param(
        [string]$Text,
        [string]$Label
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $hasSelfTest = $false
    $hasScan = $false
    foreach ($line in ($Text -split "\r?\n")) {
        $trimmed = $line.Trim()
        if ($trimmed -match '(?:^|\s)(?:pwsh|powershell)(?:\.exe)?\s+.*scripts/check-release-governance\.ps1\s+-SelfTest(?:\s|$)') {
            $hasSelfTest = $true
        }
        elseif ($trimmed -match '(?:^|\s)(?:pwsh|powershell)(?:\.exe)?\s+.*scripts/check-release-governance\.ps1\s*$') {
            $hasScan = $true
        }
    }
    if (-not $hasSelfTest) {
        [void]$issues.Add("$Label does not run scripts/check-release-governance.ps1 -SelfTest")
    }
    if (-not $hasScan) {
        [void]$issues.Add("$Label does not run scripts/check-release-governance.ps1 in scan mode")
    }
    return @($issues.ToArray())
}

function Get-ReleasePreflightIssues {
    param([string]$Text)

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $required = [regex]::Match($Text, '(?ms)\$required\s*=\s*@\((.*?)\r?\n\s*\)')
    if (-not $required.Success) {
        [void]$issues.Add('release preflight $required array is missing or unparseable')
    }
    elseif ($required.Groups[1].Value -notmatch "'SECURITY\.md'") {
        [void]$issues.Add('release preflight $required list must include SECURITY.md')
    }

    $packaging = [regex]::Match(
        $Text,
        '(?ms)^  packaging:\s*\r?\n(.*?)(?=^  [A-Za-z0-9_-]+:|\z)'
    )
    if (-not $packaging.Success) {
        [void]$issues.Add('release workflow packaging job is missing')
        return @($issues.ToArray())
    }
    $needs = [regex]::Match($packaging.Groups[1].Value, '(?ms)^\s*needs:\s*\[(.*?)\]')
    if (-not $needs.Success) {
        [void]$issues.Add('release packaging job must declare an explicit needs array')
    }
    else {
        $tokens = @(
            [regex]::Matches($needs.Groups[1].Value, '[A-Za-z0-9_-]+') |
                ForEach-Object { $_.Value }
        )
        foreach ($requiredJob in @('preflight', 'audit', 'deny')) {
            if ($tokens -notcontains $requiredJob) {
                [void]$issues.Add("release packaging job needs must include '$requiredJob'")
            }
        }
    }
    return @($issues.ToArray())
}

function Get-DocsIndexIssues {
    param(
        [string]$IndexText,
        [string[]]$DocsPaths
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    foreach ($path in @($DocsPaths | Sort-Object -Unique)) {
        $relative = $path -replace '^docs/', ''
        if ($path -eq 'docs/README.md') { continue }
        $pattern = '\]\((?:\./)?' + [regex]::Escape($relative) + '(?:#[^)]*)?\)'
        if ($IndexText -notmatch $pattern) {
            [void]$issues.Add("docs/README.md does not link $path")
        }
    }
    return @($issues.ToArray())
}

function Invoke-SelfTest {
    $samples = @(
        @{ Name = 'missing marker'; Lines = @('# Title', 'body'); Expected = 'exactly one' },
        @{
            Name = 'wrong marker version'
            Lines = @('# Title', '> 版本基线 / Version baseline: `0.15.0`')
            Expected = "expected '0.16.0'"
        },
        @{
            Name = 'duplicate markers'
            Lines = @(
                '> 版本基线 / Version baseline: `0.16.0`',
                '> 版本基线 / Version baseline: `0.16.0`'
            )
            Expected = 'exactly one'
        }
    )
    foreach ($sample in $samples) {
        $issues = @(Get-VersionMarkerIssues -Lines $sample.Lines -Version '0.16.0')
        if (-not ($issues | Where-Object { $_ -like "*$($sample.Expected)*" })) {
            Write-Host ("[release-governance] SELFTEST FAIL: {0} was not rejected" -f $sample.Name)
            return $false
        }
    }
    $validMarker = @('# Title', '', '> 版本基线 / Version baseline: `0.16.0`', 'body')
    if (@(Get-VersionMarkerIssues -Lines $validMarker -Version '0.16.0').Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: valid version marker was rejected'
        return $false
    }
    $lateLines = New-Object 'System.Collections.Generic.List[string]'
    for ($index = 1; $index -le 20; $index++) { [void]$lateLines.Add("line $index") }
    [void]$lateLines.Add('> 版本基线 / Version baseline: `0.16.0`')
    if (@(Get-VersionMarkerIssues -Lines @($lateLines.ToArray()) -Version '0.16.0').Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: marker outside first 20 lines was accepted'
        return $false
    }

    $cargo = @(
        '[workspace.package]',
        'version = "0.16.0"',
        '',
        '[workspace.dependencies]'
    ) -join "`n"
    if ((Get-WorkspaceVersion -Text $cargo) -ne '0.16.0') {
        Write-Host '[release-governance] SELFTEST FAIL: workspace version parse failed'
        return $false
    }
    if ((Get-WorkspaceVersion -Text '[package]' -ne '')) {
        Write-Host '[release-governance] SELFTEST FAIL: missing workspace version was not rejected'
        return $false
    }

    $security = @(
        '# 安全策略',
        '',
        '## 支持范围',
        '最新发布版 `0.16.0`。',
        '## 报告漏洞',
        'Security → Report a vulnerability',
        '[SECURITY]',
        '## 响应流程',
        '确认、复现并修复。',
        '## 已知未修复风险与限制',
        'nexaccess-unix 精确固定 `=0.3.11`；忽略 RUSTSEC-2026-0192。',
        '## 依赖与供应链',
        '- 依赖策略已记录。'
    ) -join "`n"
    if (@(Get-SecurityPolicyIssues -Text $security -Version '0.16.0' -PinVersion '0.3.11' -AdvisoryIds @('RUSTSEC-2026-0192')).Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: valid SECURITY.md sample was rejected'
        return $false
    }
    $missingHeading = $security.Replace('## 响应流程', '## 响应步骤')
    if (@(Get-SecurityPolicyIssues -Text $missingHeading -Version '0.16.0' -PinVersion '0.3.11' -AdvisoryIds @('RUSTSEC-2026-0192')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: missing security section was accepted'
        return $false
    }
    $missingChannel = $security.Replace('[SECURITY]', '')
    if (@(Get-SecurityPolicyIssues -Text $missingChannel -Version '0.16.0' -PinVersion '0.3.11' -AdvisoryIds @('RUSTSEC-2026-0192')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: missing fallback channel was accepted'
        return $false
    }
    $missingAdvisory = $security.Replace('RUSTSEC-2026-0192', '')
    if (@(Get-SecurityPolicyIssues -Text $missingAdvisory -Version '0.16.0' -PinVersion '0.3.11' -AdvisoryIds @('RUSTSEC-2026-0192')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: missing advisory documentation was accepted'
        return $false
    }
    $placeholder = $security + "`n待补"
    if (@(Get-SecurityPolicyIssues -Text $placeholder -Version '0.16.0' -PinVersion '0.3.11' -AdvisoryIds @('RUSTSEC-2026-0192')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: security placeholder was accepted'
        return $false
    }

    $deny = @(
        '[advisories]',
        'ignore = [',
        '    "RUSTSEC-2026-0192",',
        ']',
        '',
        '[licenses]'
    ) -join "`n"
    $policy = Get-DenyPolicyAdvisories -Text $deny
    if (-not $policy.Found -or ($policy.Ids -join '|') -ne 'RUSTSEC-2026-0192') {
        Write-Host '[release-governance] SELFTEST FAIL: deny.toml advisory parse failed'
        return $false
    }
    if (@(Compare-AdvisoryIds -Expected $policy.Ids -Actual $policy.Ids -Label 'selftest').Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: matching advisory sets were rejected'
        return $false
    }
    if (@(Compare-AdvisoryIds -Expected $policy.Ids -Actual @() -Label 'selftest').Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: missing workflow advisory was accepted'
        return $false
    }
    if (@(Compare-AdvisoryIds -Expected $policy.Ids -Actual @('RUSTSEC-2026-0192', 'RUSTSEC-2026-9999') -Label 'selftest').Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: unexpected workflow advisory was accepted'
        return $false
    }

    $workflow = @(
        'jobs:',
        '  deny:',
        '    steps:',
        '      - uses: EmbarkStudios/cargo-deny-action@v2',
        '        with:',
        '          command: check',
        '          arguments: --all-features --locked'
    ) -join "`n"
    if (@(Get-CargoDenyArgumentIssues -Text $workflow -Label 'selftest').Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: valid cargo-deny arguments were rejected'
        return $false
    }
    $unlocked = $workflow.Replace(' --locked', '')
    if (@(Get-CargoDenyArgumentIssues -Text $unlocked -Label 'selftest').Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: cargo-deny without --locked was accepted'
        return $false
    }

    $gates = @(
        '      - run: pwsh -NoProfile -File scripts/check-release-governance.ps1 -SelfTest',
        '      - run: pwsh -NoProfile -File scripts/check-release-governance.ps1'
    ) -join "`n"
    $gatedWorkflow = $workflow + "`n" + $gates
    if (@(Get-WorkflowInvocationIssues -Text $gatedWorkflow -Label 'selftest').Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: workflow guard invocations were rejected'
        return $false
    }
    $missingGate = $workflow + "`n      - run: pwsh -NoProfile -File scripts/check-release-governance.ps1 -SelfTest"
    if (@(Get-WorkflowInvocationIssues -Text $missingGate -Label 'selftest').Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: workflow missing scan guard was accepted'
        return $false
    }

    $release = @(
        '  preflight:',
        '    steps:',
        '      - run: |',
        '          $required = @(',
        "            'CHANGELOG.md',",
        "            'SECURITY.md'",
        '          )',
        '  deny:',
        '    steps:',
        '      - uses: EmbarkStudios/cargo-deny-action@v2',
        '        with:',
        '          command: check',
        '          arguments: --all-features --locked',
        '  audit:',
        '    steps:',
        '      - run: cargo audit',
        '  packaging:',
        '    needs: [preflight, audit, deny]'
    ) -join "`n"
    if (@(Get-ReleasePreflightIssues -Text $release).Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: valid release preflight sample was rejected'
        return $false
    }
    if (@(Get-ReleasePreflightIssues -Text $release.Replace("'SECURITY.md'", '')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: release preflight without SECURITY.md was accepted'
        return $false
    }
    if (@(Get-ReleasePreflightIssues -Text $release.Replace('preflight, audit, deny', 'preflight, audit')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: packaging without deny dependency was accepted'
        return $false
    }

    $index = '- [A.md](A.md) - [MIGRATION_0.16.md](MIGRATION_0.16.md)'
    if (@(Get-DocsIndexIssues -IndexText $index -DocsPaths @('docs/A.md', 'docs/MIGRATION_0.16.md')).Count -ne 0) {
        Write-Host '[release-governance] SELFTEST FAIL: valid docs index was rejected'
        return $false
    }
    if (@(Get-DocsIndexIssues -IndexText '- [A.md](A.md)' -DocsPaths @('docs/A.md', 'docs/MIGRATION_0.16.md')).Count -eq 0) {
        Write-Host '[release-governance] SELFTEST FAIL: unindexed migration document was accepted'
        return $false
    }

    Write-Host '[release-governance] SELFTEST OK: version markers, security policy, advisory ignore alignment, cargo-deny flags, workflow wiring, release preflight and docs index checks'
    return $true
}

if ($SelfTest) {
    if (Invoke-SelfTest) { exit 0 }
    exit 1
}

$failures = New-Object 'System.Collections.Generic.List[string]'

function Add-Failure {
    param([string]$Message)
    [void]$script:failures.Add($Message)
}

function Read-RepoFile {
    param([string]$RelativePath)
    $fullPath = Join-Path $script:root $RelativePath
    if (-not (Test-Path -LiteralPath $fullPath -PathType Leaf)) {
        Add-Failure "missing required file: $RelativePath"
        return ''
    }
    return [System.IO.File]::ReadAllText($fullPath)
}

$cargo = Read-RepoFile 'Cargo.toml'
$security = Read-RepoFile 'SECURITY.md'
$deny = Read-RepoFile 'deny.toml'
$dependencies = Read-RepoFile 'docs/DEPENDENCIES.md'
$docsIndex = Read-RepoFile 'docs/README.md'
$ciWorkflow = Read-RepoFile '.github/workflows/ci.yml'
$releaseWorkflow = Read-RepoFile '.github/workflows/release.yml'
$a11yManifest = Read-RepoFile 'crates/y901-a11y/Cargo.toml'

$version = Get-WorkspaceVersion -Text $cargo
if (-not $version) {
    Add-Failure 'cannot parse [workspace.package].version from Cargo.toml'
}

$releaseDocs = @(
    'README.md',
    'README.zh-CN.md',
    'docs/README.md',
    'docs/QUICKSTART.md',
    'docs/FRAMEWORK_GUIDE.md',
    'docs/COMPONENT_CATALOG.md',
    'docs/TEXT_PIPELINE.md',
    'docs/TEXT_EDITING.md',
    'docs/RENDERER.md',
    'docs/RUNTIME.md',
    'docs/PLATFORMS.md',
    'docs/ACCESSIBILITY.md',
    'docs/FEATURES.md',
    'docs/TROUBLESHOOTING.md'
)
if ($version -match '^(\d+)\.(\d+)\.') {
    $releaseDocs += "docs/MIGRATION_$($Matches[1]).$($Matches[2]).md"
}
elseif ($version) {
    Add-Failure "workspace version '$version' is not X.Y.Z"
}

foreach ($relative in $releaseDocs) {
    if ($relative -eq 'Cargo.toml') { continue }
    $full = Join-Path $root $relative
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
        Add-Failure "missing release-facing document: $relative"
        continue
    }
    if ($version) {
        $lines = [System.IO.File]::ReadAllLines($full)
        foreach ($issue in @(Get-VersionMarkerIssues -Lines $lines -Version $version)) {
            Add-Failure "${relative}: $issue"
        }
    }
}

$docsPaths = @($releaseDocs | Where-Object { $_ -like 'docs/*' })
foreach ($issue in @(Get-DocsIndexIssues -IndexText $docsIndex -DocsPaths $docsPaths)) {
    Add-Failure $issue
}

$pinVersion = ''
$a11yPin = [regex]::Match(
    $a11yManifest,
    '(?ms)accesskit_unix\s*=\s*\{(.*?)\}'
)
if (-not $a11yPin.Success) {
    Add-Failure 'crates/y901-a11y/Cargo.toml is missing the accesskit_unix dependency'
}
else {
    $pinBody = $a11yPin.Groups[1].Value
    if ($pinBody -notmatch 'package\s*=\s*"nexaccess-unix"') {
        Add-Failure 'crates/y901-a11y/Cargo.toml accesskit_unix must alias package = "nexaccess-unix"'
    }
    $pinned = [regex]::Match($pinBody, 'version\s*=\s*"=([^"]+)"')
    if ($pinned.Success) {
        $pinVersion = $pinned.Groups[1].Value
    }
    else {
        Add-Failure 'crates/y901-a11y/Cargo.toml must pin nexaccess-unix with an exact =X.Y.Z version'
    }
}

$policy = Get-DenyPolicyAdvisories -Text $deny
if (-not $policy.Found) {
    Add-Failure 'deny.toml must declare [advisories] ignore = [...]'
}

$ciAudit = Get-WorkflowAuditAdvisories -Text $ciWorkflow
$releaseAudit = Get-WorkflowAuditAdvisories -Text $releaseWorkflow
if ($ciAudit.Malformed.Count -gt 0) {
    Add-Failure "ci.yml has malformed --ignore advisory token(s): $($ciAudit.Malformed -join ', ')"
}
if ($releaseAudit.Malformed.Count -gt 0) {
    Add-Failure "release.yml has malformed --ignore advisory token(s): $($releaseAudit.Malformed -join ', ')"
}
if ($policy.Found) {
    foreach ($issue in @(Compare-AdvisoryIds -Expected $policy.Ids -Actual $ciAudit.Ids -Label 'ci.yml cargo audit')) {
        Add-Failure $issue
    }
    foreach ($issue in @(Compare-AdvisoryIds -Expected $policy.Ids -Actual $releaseAudit.Ids -Label 'release.yml cargo audit')) {
        Add-Failure $issue
    }
    foreach ($id in @($policy.Ids)) {
        if ($security -notmatch ('(?<![0-9])' + [regex]::Escape($id) + '(?![0-9])')) {
            Add-Failure "SECURITY.md does not document advisory ignore $id"
        }
        if ($dependencies -notmatch ('(?<![0-9])' + [regex]::Escape($id) + '(?![0-9])')) {
            Add-Failure "docs/DEPENDENCIES.md does not document advisory ignore $id"
        }
    }
}

if ($version -and $pinVersion) {
    foreach ($issue in @(Get-SecurityPolicyIssues -Text $security -Version $version -PinVersion $pinVersion -AdvisoryIds @($policy.Ids))) {
        Add-Failure "SECURITY.md: $issue"
    }
}

foreach ($entry in @(
    @{ Label = '.github/workflows/ci.yml'; Text = $ciWorkflow },
    @{ Label = '.github/workflows/release.yml'; Text = $releaseWorkflow }
)) {
    foreach ($issue in @(Get-CargoDenyArgumentIssues -Text $entry.Text -Label $entry.Label)) {
        Add-Failure $issue
    }
    foreach ($issue in @(Get-WorkflowInvocationIssues -Text $entry.Text -Label $entry.Label)) {
        Add-Failure $issue
    }
}

foreach ($issue in @(Get-ReleasePreflightIssues -Text $releaseWorkflow)) {
    Add-Failure ".github/workflows/release.yml: $issue"
}

if ($failures.Count -gt 0) {
    Write-Host ("[release-governance] FAIL: {0} issue(s)" -f $failures.Count)
    foreach ($failure in $failures) {
        Write-Host ("  - {0}" -f $failure)
    }
    exit 1
}

Write-Host (
    "[release-governance] OK: version {0}; {1} versioned release docs; {2} advisory ignores aligned; 2 cargo-deny steps locked; 2 workflow gates; SECURITY.md and release preflight consistent" -f `
        $version, $releaseDocs.Count, $policy.Ids.Count
)
exit 0
