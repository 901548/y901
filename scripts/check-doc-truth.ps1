# Documentation truth check: version, example count, widget catalog coverage.
#
# README / QUICKSTART / COMPONENT_CATALOG are the first facts a reader sees, but
# cargo test does not cover them. Keep this check ASCII-only so Windows
# PowerShell 5.1 does not depend on a BOM when parsing the script.
[CmdletBinding()]
param(
    [switch]$SelfTest
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

function Read-Utf8([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    return [System.IO.File]::ReadAllText($Path, [System.Text.UTF8Encoding]::new($false))
}

function Get-WorkspaceVersion([string]$Root) {
    $text = Read-Utf8 (Join-Path $Root 'Cargo.toml')
    if ($null -eq $text) { return '' }
    $section = ''
    foreach ($line in ($text -split "`r?`n")) {
        if ($line -match '^\s*\[([^\]]+)\]\s*$') {
            $section = $Matches[1].Trim()
            continue
        }
        if (
            $section -eq 'workspace.package' -and
            $line -match '^\s*version\s*=\s*"([^"]+)"'
        ) {
            return $Matches[1]
        }
    }
    return ''
}

function Test-DocTruthAtRoot([string]$Root) {
    $problems = [System.Collections.Generic.List[string]]::new()
    $version = Get-WorkspaceVersion $Root
    if ([string]::IsNullOrWhiteSpace($version)) {
        $problems.Add('Cargo.toml has no workspace version')
        return $problems
    }

    $docs = @{
        'docs/QUICKSTART.md' = Read-Utf8 (Join-Path $Root 'docs/QUICKSTART.md')
        'README.md' = Read-Utf8 (Join-Path $Root 'README.md')
        'README.zh-CN.md' = Read-Utf8 (Join-Path $Root 'README.zh-CN.md')
        'docs/COMPONENT_CATALOG.md' = Read-Utf8 (Join-Path $Root 'docs/COMPONENT_CATALOG.md')
    }
    foreach ($entry in $docs.GetEnumerator()) {
        if ($null -eq $entry.Value) {
            $problems.Add("missing document: $($entry.Key)")
        }
    }
    if ($problems.Count -gt 0) { return $problems }

    foreach ($path in @('docs/QUICKSTART.md', 'README.md', 'README.zh-CN.md')) {
        if ($docs[$path] -notmatch [regex]::Escape("y901 = `"$version`"")) {
            $problems.Add("$path does not use workspace version $version")
        }
        $dependencyPattern = '\by901(?:-[a-z0-9-]+)?\s*=\s*(?:\{[^\r\n}]*?\bversion\s*=\s*"([^"]+)"|"([^"]+)")'
        foreach ($match in [regex]::Matches($docs[$path], $dependencyPattern)) {
            $declared = if ($match.Groups[1].Success) { $match.Groups[1].Value } else { $match.Groups[2].Value }
            if ($declared -ne $version) {
                $problems.Add("$path declares y901 dependency version $declared, expected $version")
            }
        }
    }

    $templateManifest = Read-Utf8 (Join-Path $Root 'templates/y901-app/Cargo.toml')
    if ($null -eq $templateManifest) {
        $problems.Add('missing templates/y901-app/Cargo.toml')
    } elseif ($templateManifest -notmatch [regex]::Escape("version = `"$version`"")) {
        $problems.Add("template manifest does not use workspace version $version")
    }

    $exampleDir = Join-Path $Root 'crates/y901-shell/examples'
    $exampleCount = @(Get-ChildItem -LiteralPath $exampleDir -Filter '*.rs' -File -ErrorAction SilentlyContinue).Count
    $expectedExampleText = "$exampleCount " + [string][char]0x4E2A
    if ($exampleCount -le 0) {
        $problems.Add('no y901-shell examples found')
    } elseif ($docs['README.zh-CN.md'] -notmatch [regex]::Escape($expectedExampleText)) {
        $problems.Add("README.zh-CN.md does not state example count $exampleCount")
    }

    $widgetsLib = Read-Utf8 (Join-Path $Root 'crates/y901-widgets/src/lib.rs')
    if ($null -eq $widgetsLib) {
        $problems.Add('missing crates/y901-widgets/src/lib.rs')
    } else {
        $catalog = $docs['docs/COMPONENT_CATALOG.md']
        $modules = [regex]::Matches($widgetsLib, '(?m)^pub mod ([a-z_]+);') |
            ForEach-Object { $_.Groups[1].Value } |
            Where-Object { $_ -ne 'prelude' } |
            Sort-Object -Unique
        foreach ($module in $modules) {
            $needle = [string][char]96 + $module + [string][char]96
            if ($catalog -notmatch [regex]::Escape($needle)) {
                $problems.Add("COMPONENT_CATALOG.md does not cover widget module: $module")
            }
        }
    }
    return $problems
}

if ($SelfTest) {
    $temp = Join-Path ([System.IO.Path]::GetTempPath()) ('y901-doc-truth-selftest-' + [guid]::NewGuid().ToString('N'))
    $utf8 = [System.Text.UTF8Encoding]::new($false)
    try {
        foreach ($dir in @('docs', 'crates/y901-shell/examples', 'crates/y901-widgets/src', 'templates/y901-app')) {
            New-Item -ItemType Directory -Force -Path (Join-Path $temp $dir) | Out-Null
        }
        [System.IO.File]::WriteAllText(
            (Join-Path $temp 'Cargo.toml'),
            "[package]`nversion = `"0.0.1`"`n`n[workspace.package]`nversion = `"9.9.9`"`n",
            $utf8
        )
        [System.IO.File]::WriteAllText((Join-Path $temp 'docs/QUICKSTART.md'), "y901 = `"9.9.9`"`n", $utf8)
        [System.IO.File]::WriteAllText((Join-Path $temp 'README.md'), "y901 = `"9.9.9`"`n", $utf8)
        $oneExample = '1 ' + [string][char]0x4E2A + [string][char]0x793A + [string][char]0x4F8B
        [System.IO.File]::WriteAllText((Join-Path $temp 'README.zh-CN.md'), "y901 = `"9.9.9`"`n$oneExample`n", $utf8)
        $tick = [string][char]96
        [System.IO.File]::WriteAllText((Join-Path $temp 'docs/COMPONENT_CATALOG.md'), $tick + 'button' + $tick + "`n", $utf8)
        [System.IO.File]::WriteAllText((Join-Path $temp 'crates/y901-shell/examples/hello.rs'), "fn main() {}`n", $utf8)
        [System.IO.File]::WriteAllText((Join-Path $temp 'crates/y901-widgets/src/lib.rs'), "pub mod button;`npub mod prelude {}`n", $utf8)
        [System.IO.File]::WriteAllText((Join-Path $temp 'templates/y901-app/Cargo.toml'), "y901 = { path = `"../../crates/y901`", version = `"9.9.9`" }`n", $utf8)

        $ok = @(Test-DocTruthAtRoot $temp)
        if ($ok.Count -ne 0) {
            throw "positive self-test failed: $($ok -join '; ')"
        }
        [System.IO.File]::WriteAllText((Join-Path $temp 'README.md'), "y901 = `"9.9.8`"`n", $utf8)
        $bad = @(Test-DocTruthAtRoot $temp)
        if ($bad.Count -eq 0) {
            throw 'negative self-test failed: stale version was accepted'
        }
        [System.IO.File]::WriteAllText((Join-Path $temp 'README.md'), "y901 = `"9.9.9`"`n`y901 = { version = `"9.9.8`", features = [`"shaping`"] }`n", $utf8)
        $badFeatureVersion = @(Test-DocTruthAtRoot $temp)
        if ($badFeatureVersion.Count -eq 0) {
            throw 'negative self-test failed: stale inline-table version was accepted'
        }
        [System.IO.File]::WriteAllText((Join-Path $temp 'README.md'), "y901 = `"9.9.9`"`n`y901-widgets = `"9.9.8`"`n", $utf8)
        $badSubcrateVersion = @(Test-DocTruthAtRoot $temp)
        if ($badSubcrateVersion.Count -eq 0) {
            throw 'negative self-test failed: stale y901-widgets version was accepted'
        }
        Write-Output '[doc-truth] SELF-TEST: PASS'
        exit 0
    } finally {
        Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$problems = @(Test-DocTruthAtRoot $root)
if ($problems.Count -gt 0) {
    foreach ($problem in $problems) { Write-Output "[doc-truth] FAIL: $problem" }
    exit 1
}
$version = Get-WorkspaceVersion $root
$exampleCount = @(Get-ChildItem -LiteralPath (Join-Path $root 'crates/y901-shell/examples') -Filter '*.rs' -File).Count
$widgetsLib = Read-Utf8 (Join-Path $root 'crates/y901-widgets/src/lib.rs')
$moduleCount = @([regex]::Matches($widgetsLib, '(?m)^pub mod ([a-z_]+);') |
    ForEach-Object { $_.Groups[1].Value } |
    Where-Object { $_ -ne 'prelude' } |
    Sort-Object -Unique).Count
Write-Output "[doc-truth] OK: version=$version examples=$exampleCount widgets=$moduleCount"
exit 0
