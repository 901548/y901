# Read-only Markdown link audit for repository documentation.
#
# Checks:
#   1. repository-relative file links resolve from the Markdown file's directory;
#   2. same-file and cross-file #anchors match GitHub-style heading slugs;
#   3. absolute github.com/901548/y901/{blob,tree}/main/... links resolve locally;
#   4. every README consumed by a crate manifest uses absolute links, because
#      crates.io rebases relative README links below the crate package root.
#
# External URLs are not fetched by default. Generated web/pkg directories are ignored.
# Use -CheckRemote to HEAD the repository's own github.com/.../main/... URLs.
#
# Usage: powershell -NoProfile -File scripts/check-doc-links.ps1 [-Root <repo>] [-CheckRemote]
# Exit:  0 = all checks pass; 1 = at least one link/contract violation.
param(
    [string]$Root = (Split-Path -Parent $PSScriptRoot),
    [switch]$CheckRemote,
    [int]$RemoteTimeoutSec = 20
)

$ErrorActionPreference = 'Stop'
$Root = [System.IO.Path]::GetFullPath($Root)
$repoSlug = '901548/y901'

function Get-RepoRelativePath {
    param([string]$Path)
    $full = [System.IO.Path]::GetFullPath($Path)
    if ($full.StartsWith($Root, [System.StringComparison]::OrdinalIgnoreCase)) {
        return $full.Substring($Root.Length).TrimStart('\', '/') -replace '\\', '/'
    }
    return $full -replace '\\', '/'
}

function Test-IgnoredMarkdownPath {
    param([string]$Path)
    $relative = Get-RepoRelativePath $Path
    return (
        $relative -match '(^|/)target(?:-[^/]+)?/' -or
        $relative -match '(^|/)web/pkg(?:-[^/]+)?/' -or
        $relative -match '(^|/)node_modules/'
    )
}

function Get-MarkdownFiles {
    $candidates = @(
        Get-ChildItem -LiteralPath $Root -Recurse -File -Filter '*.md' -ErrorAction SilentlyContinue
    )
    return @($candidates | Where-Object { -not (Test-IgnoredMarkdownPath $_.FullName) } |
        Sort-Object FullName)
}

function Get-GitHubSlug {
    param([string]$Text)
    $value = [System.Net.WebUtility]::HtmlDecode($Text)
    $value = $value -replace '!\[([^\]]*)\]\([^)]*\)', '$1'
    $value = $value -replace '\[([^\]]+)\]\([^)]*\)', '$1'
    $value = $value -replace '<[^>]+>', ''
    $value = $value -replace '`+', ''
    $value = $value.ToLowerInvariant()

    $builder = New-Object System.Text.StringBuilder
    foreach ($ch in $value.ToCharArray()) {
        if ([char]::IsLetterOrDigit($ch) -or $ch -eq '-' -or $ch -eq '_') {
            [void]$builder.Append($ch)
        }
        elseif ([char]::IsWhiteSpace($ch)) {
            [void]$builder.Append('-')
        }
    }
    return $builder.ToString()
}

function Get-MarkdownAnchors {
    param([string]$Path)

    $anchors = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)
    $slugCounts = @{}
    $inFence = $false
    $fenceChar = $null
    $lines = [System.IO.File]::ReadAllLines($Path)
    foreach ($line in $lines) {
        if ($line -match '^\s{0,3}(`{3,}|~{3,})') {
            $marker = $Matches[1]
            $thisChar = $marker.Substring(0, 1)
            if (-not $inFence) {
                $inFence = $true
                $fenceChar = $thisChar
            }
            elseif ($thisChar -eq $fenceChar) {
                $inFence = $false
                $fenceChar = $null
            }
            continue
        }
        if ($inFence) { continue }

        if ($line -match '^\s{0,3}#{1,6}\s+(.*?)\s*#*\s*$') {
            $heading = $Matches[1]
            $slug = Get-GitHubSlug $heading
            if ([string]::IsNullOrEmpty($slug)) { continue }
            $base = $slug
            if ($slugCounts.ContainsKey($base)) {
                $slugCounts[$base]++
                $slug = "$base-$($slugCounts[$base])"
            }
            else {
                $slugCounts[$base] = 0
            }
            [void]$anchors.Add($slug)
        }

        foreach ($m in [regex]::Matches($line, '<(?:a|span)\b[^>]*(?:id|name)\s*=\s*["'']([^"'']+)["'']', 'IgnoreCase')) {
            [void]$anchors.Add($m.Groups[1].Value)
        }
    }
    return ,$anchors
}

function Get-MarkdownLinks {
    param([string]$Path)

    $items = @()
    $lines = [System.IO.File]::ReadAllLines($Path)
    $inFence = $false
    $fenceChar = $null

    for ($index = 0; $index -lt $lines.Count; $index++) {
        $line = $lines[$index]
        $lineNumber = $index + 1

        if ($line -match '^\s{0,3}(`{3,}|~{3,})') {
            $marker = $Matches[1]
            $thisChar = $marker.Substring(0, 1)
            if (-not $inFence) {
                $inFence = $true
                $fenceChar = $thisChar
            }
            elseif ($thisChar -eq $fenceChar) {
                $inFence = $false
                $fenceChar = $null
            }
            continue
        }
        if ($inFence) { continue }

        $codeSpans = @([regex]::Matches($line, '`+[^`]*`+') | ForEach-Object {
            [pscustomobject]@{ Start = $_.Index; End = $_.Index + $_.Length }
        })

        $inlinePattern = '!?\[[^\]]*\]\(\s*(<[^>\r\n]+>|[^\s)]+)(?:\s+(?:"[^"]*"|''[^'']*''|\([^)]*\)))?\s*\)'
        foreach ($m in [regex]::Matches($line, $inlinePattern)) {
            $insideCode = $false
            foreach ($span in $codeSpans) {
                if ($m.Index -ge $span.Start -and $m.Index -lt $span.End) {
                    $insideCode = $true
                    break
                }
            }
            if ($insideCode) { continue }
            $target = $m.Groups[1].Value.Trim()
            if ($target.StartsWith('<') -and $target.EndsWith('>')) {
                $target = $target.Substring(1, $target.Length - 2)
            }
            $items += [pscustomobject]@{ File = $Path; Line = $lineNumber; Target = $target }
        }

        $referencePattern = '^\s{0,3}\[[^\]]+\]:\s*(<[^>\r\n]+>|\S+)'
        $ref = [regex]::Match($line, $referencePattern)
        if ($ref.Success) {
            $target = $ref.Groups[1].Value.Trim()
            if ($target.StartsWith('<') -and $target.EndsWith('>')) {
                $target = $target.Substring(1, $target.Length - 2)
            }
            $items += [pscustomobject]@{ File = $Path; Line = $lineNumber; Target = $target }
        }

        $htmlPattern = '<(?:a|img)\b[^>]*\b(?:href|src)\s*=\s*["'']([^"'']+)["'']'
        foreach ($m in [regex]::Matches($line, $htmlPattern, 'IgnoreCase')) {
            $items += [pscustomobject]@{ File = $Path; Line = $lineNumber; Target = $m.Groups[1].Value }
        }
    }
    return $items
}

function Test-SelfRepoUrl {
    param(
        [string]$Target,
        [string]$SourceFile
    )

    $match = [regex]::Match(
        $Target,
        '^https?://(?:www\.)?github\.com/901548/y901/(?:blob|tree)/main/([^?#]+)',
        'IgnoreCase'
    )
    if (-not $match.Success) { return $null }

    $relative = [System.Uri]::UnescapeDataString($match.Groups[1].Value)
    $relative = $relative.TrimStart('/') -replace '/', '\'
    $resolved = Join-Path $Root $relative
    if (Test-Path -LiteralPath $resolved) { return $true }
    return [pscustomobject]@{
        File = $SourceFile
        Target = $Target
        Kind = 'absolute GitHub URL points to a missing path'
    }
}

$bad = @()
$files = @(Get-MarkdownFiles)
$allLinks = @()
$anchorCache = @{}

foreach ($file in $files) {
    $links = @(Get-MarkdownLinks $file.FullName)
    $allLinks += $links
}

foreach ($link in $allLinks) {
    $target = $link.Target.Trim()
    if ([string]::IsNullOrWhiteSpace($target)) {
        $bad += [pscustomobject]@{ File = $link.File; Target = '(empty)'; Kind = 'empty link target' }
        continue
    }

    if ($target -match '^[A-Za-z][A-Za-z0-9+.-]*:' -or $target.StartsWith('//')) {
        $selfCheck = Test-SelfRepoUrl -Target $target -SourceFile $link.File
        if ($selfCheck -is [pscustomobject]) {
            $bad += [pscustomobject]@{
                File = $selfCheck.File
                Line = $link.Line
                Target = $selfCheck.Target
                Kind = $selfCheck.Kind
            }
        }
        continue
    }

    $pathPart = $target
    $fragment = $null
    $hashIndex = $pathPart.IndexOf('#')
    if ($hashIndex -ge 0) {
        $fragment = $pathPart.Substring($hashIndex + 1)
        $pathPart = $pathPart.Substring(0, $hashIndex)
    }
    $queryIndex = $pathPart.IndexOf('?')
    if ($queryIndex -ge 0) {
        $pathPart = $pathPart.Substring(0, $queryIndex)
    }
    $pathPart = [System.Uri]::UnescapeDataString($pathPart)

    if ([string]::IsNullOrEmpty($pathPart)) {
        $resolved = $link.File
    }
    else {
        $resolved = [System.IO.Path]::GetFullPath((Join-Path ([System.IO.Path]::GetDirectoryName($link.File)) $pathPart))
    }

    if (-not (Test-Path -LiteralPath $resolved)) {
        $bad += [pscustomobject]@{
            File = $link.File
            Line = $link.Line
            Target = $target
            Kind = 'missing local path'
        }
        continue
    }

    if (-not [string]::IsNullOrEmpty($fragment) -and [System.IO.Path]::GetExtension($resolved) -ieq '.md') {
        if (-not $anchorCache.ContainsKey($resolved)) {
            $anchorCache[$resolved] = Get-MarkdownAnchors $resolved
        }
        $decodedFragment = [System.Uri]::UnescapeDataString($fragment)
        if (-not $anchorCache[$resolved].Contains($decodedFragment)) {
            $bad += [pscustomobject]@{
                File = $link.File
                Line = $link.Line
                Target = $target
                Kind = 'missing Markdown heading anchor'
            }
        }
    }
}

if ($CheckRemote) {
    $remoteLinks = @($allLinks |
        Where-Object { $_.Target.Trim() -match '^https?://(?:www\.)?github\.com/901548/y901/(?:blob|tree)/main/' } |
        Sort-Object Target -Unique)
    Write-Host ("[doc-links] remote: checking {0} repository URL(s) on main" -f $remoteLinks.Count)
    foreach ($remoteLink in $remoteLinks) {
        $target = $remoteLink.Target.Trim()
        try {
            $response = Invoke-WebRequest -Uri $target -Method Head -MaximumRedirection 5 `
                -TimeoutSec $RemoteTimeoutSec -UseBasicParsing
            if ($response.StatusCode -lt 200 -or $response.StatusCode -ge 400) {
                $bad += [pscustomobject]@{
                    File = $remoteLink.File
                    Line = $remoteLink.Line
                    Target = $target
                    Kind = "GitHub returned HTTP $($response.StatusCode)"
                }
            }
        }
        catch {
            $status = $null
            if ($null -ne $_.Exception.Response) {
                $status = $_.Exception.Response.StatusCode.value__
            }
            $kind = if ($status) { "GitHub returned HTTP $status" } else { "GitHub request failed: $($_.Exception.Message)" }
            $bad += [pscustomobject]@{
                File = $remoteLink.File
                Line = $remoteLink.Line
                Target = $target
                Kind = $kind
            }
        }
        Start-Sleep -Milliseconds 80
    }
}

# crates.io renders the packaged README below the crate page. Relative links and
# images are therefore rebased under crates/<crate>/ and produce 404s.
$crateReadmes = @{}
$cargoFiles = @(Get-ChildItem -LiteralPath (Join-Path $Root 'crates') -Recurse -File -Filter 'Cargo.toml' -ErrorAction SilentlyContinue)
foreach ($manifest in $cargoFiles) {
    $text = [System.IO.File]::ReadAllText($manifest.FullName)
    $match = [regex]::Match($text, '(?m)^\s*readme\s*=\s*"([^"]+)"')
    if (-not $match.Success) { continue }
    $readmeRelative = $match.Groups[1].Value -replace '/', [System.IO.Path]::DirectorySeparatorChar
    $readmePath = [System.IO.Path]::GetFullPath((Join-Path $manifest.DirectoryName $readmeRelative))
    if (Test-Path -LiteralPath $readmePath) {
        $crateReadmes[$readmePath] = $true
    }
}

foreach ($readmePath in $crateReadmes.Keys) {
    foreach ($link in @(Get-MarkdownLinks $readmePath)) {
        $target = $link.Target.Trim()
        if ($target -match '^([A-Za-z][A-Za-z0-9+.-]*:|//|#)') { continue }
        $bad += [pscustomobject]@{
            File = $readmePath
            Line = $link.Line
            Target = $target
            Kind = 'crate README must use an absolute URL (crates.io rebases it)'
        }
    }
}

$relativeCount = @($allLinks | Where-Object {
    $_.Target -notmatch '^[A-Za-z][A-Za-z0-9+.-]*:' -and -not $_.Target.StartsWith('//')
}).Count
$externalCount = $allLinks.Count - $relativeCount

Write-Host ("[doc-links] files={0} links={1} local={2} external={3} crate_readmes={4}" -f `
    $files.Count, $allLinks.Count, $relativeCount, $externalCount, $crateReadmes.Count)

if ($bad.Count -gt 0) {
    $uniqueBad = @($bad | Sort-Object File, Line, Target, Kind -Unique)
    foreach ($item in $uniqueBad) {
        $location = Get-RepoRelativePath $item.File
        if ($item.PSObject.Properties.Name -contains 'Line' -and $item.Line) {
            $location = "$location`:$($item.Line)"
        }
        Write-Host ("[doc-links] FAIL {0} -> {1} ({2})" -f $location, $item.Target, $item.Kind)
    }
    Write-Host ("[doc-links] FAILED: {0} issue(s)" -f $bad.Count)
    exit 1
}

Write-Host '[doc-links] OK: local paths, anchors, GitHub main links, and crate README policy'
exit 0
