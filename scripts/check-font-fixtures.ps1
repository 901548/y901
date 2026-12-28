# Validate the checked-in font fixture inventory, licenses, and SHA256SUMS.
#
# Usage: pwsh -NoProfile -File scripts/check-font-fixtures.ps1
# Exit code: 0 = complete and matching; 1 = missing/extra/mismatched fixture.
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$fixtureDir = Join-Path $root "crates/y901-render/testdata/fonts"
$sumsPath = Join-Path $fixtureDir "SHA256SUMS"
$failures = 0

function Fail([string]$message) {
    Write-Host "[fonts] FAIL: $message"
    $script:failures++
}

if (-not (Test-Path -LiteralPath $fixtureDir -PathType Container)) {
    Write-Host "[fonts] FAIL: fixture directory missing: $fixtureDir"
    exit 1
}
if (-not (Test-Path -LiteralPath $sumsPath -PathType Leaf)) {
    Write-Host "[fonts] FAIL: SHA256SUMS missing: $sumsPath"
    exit 1
}

$entries = @{}
foreach ($raw in Get-Content -LiteralPath $sumsPath) {
    $line = $raw.Trim()
    if ($line.Length -eq 0 -or $line.StartsWith("#")) {
        continue
    }
    $match = [regex]::Match($line, "^([0-9a-fA-F]{64})\s+\*?(.+)$")
    if (-not $match.Success) {
        Fail "malformed SHA256SUMS line: $line"
        continue
    }
    $hash = $match.Groups[1].Value.ToLowerInvariant()
    $name = $match.Groups[2].Value.Trim()
    if ($name.Contains("/") -or $name.Contains("\") -or $name -eq "." -or $name -eq "..") {
        Fail "SHA256SUMS entry is not a bare fixture filename: $name"
        continue
    }
    if ($entries.ContainsKey($name)) {
        Fail "duplicate SHA256SUMS entry: $name"
        continue
    }
    $entries[$name] = $hash
}

$payloads = @(Get-ChildItem -LiteralPath $fixtureDir -File |
    Where-Object { $_.Extension -in @(".ttf", ".ttc", ".otc", ".otf") } |
    Sort-Object Name)
$payloadNames = @{}
$maxFixtureBytes = 8MB
foreach ($payload in $payloads) {
    $payloadNames[$payload.Name] = $true
    if ($payload.Length -gt $maxFixtureBytes) {
        Fail "font payload exceeds the 8 MiB fixture bound: $($payload.Name) ($($payload.Length) bytes)"
    }
    if (-not $entries.ContainsKey($payload.Name)) {
        Fail "font payload has no SHA256SUMS entry: $($payload.Name)"
        continue
    }
    $actual = (Get-FileHash -LiteralPath $payload.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $entries[$payload.Name]) {
        Fail "SHA256 mismatch: $($payload.Name) expected=$($entries[$payload.Name]) actual=$actual"
    }
}
foreach ($name in $entries.Keys) {
    if (-not $payloadNames.ContainsKey($name)) {
        Fail "SHA256SUMS entry has no matching payload: $name"
    }
}

foreach ($required in @("README.md", "LICENSE-DejaVu.txt", "LICENSE-OFL-1.1.txt")) {
    if (-not (Test-Path -LiteralPath (Join-Path $fixtureDir $required) -PathType Leaf)) {
        Fail "required fixture metadata is missing: $required"
    }
}

$readmePath = Join-Path $fixtureDir "README.md"
if (Test-Path -LiteralPath $readmePath -PathType Leaf) {
    $readme = [System.IO.File]::ReadAllText($readmePath)
    foreach ($payload in $payloads) {
        if ($readme -notmatch [regex]::Escape($payload.Name)) {
            Fail "README.md does not document font payload: $($payload.Name)"
        }
    }
    foreach ($license in @("LICENSE-DejaVu.txt", "LICENSE-OFL-1.1.txt")) {
        if ($readme -notmatch [regex]::Escape($license)) {
            Fail "README.md does not reference fixture license: $license"
        }
    }
}

if ($failures -gt 0) {
    Write-Host "[fonts] $failures failure(s)"
    exit 1
}

Write-Host "[fonts] ok: $($payloads.Count) payloads match SHA256SUMS; README/license coverage and size bound present"
exit 0
