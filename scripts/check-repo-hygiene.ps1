# Repository hygiene guard for publishable repository content.
#
# Scans tracked paths and text content for:
#   * private key blocks and high-confidence credential token formats;
#   * credential-looking assignments and URLs with embedded userinfo;
#   * user-specific absolute paths on Windows and Unix;
#   * environment, editor, cache, log and temporary file paths;
#   * tracked files above the fixture/source size bound.
#
# Matching values and source lines are never printed; findings report only the
# path, line number, rule id and a short description so CI logs do not
# propagate credentials.
#
# Usage:
#   pwsh -NoProfile -File scripts/check-repo-hygiene.ps1
#   pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -IncludeUntracked
#   pwsh -NoProfile -File scripts/check-repo-hygiene.ps1 -SelfTest
# Exit code: 0 = clean; 1 = findings or guard error.

param(
    [switch]$IncludeUntracked,
    [switch]$SelfTest
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$maxTrackedBytes = 8MB

$contentRules = @(
    @{ Id = "private-key"; Pattern = '-----BEGIN (?:[A-Z0-9 ]* )?PRIVATE KEY-----'; Description = "private key block" },
    @{ Id = "github-token"; Pattern = '(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,})'; Description = "GitHub token format" },
    @{ Id = "crates-io-token"; Pattern = '\bcio[A-Za-z0-9]{24,}\b'; Description = "crates.io token format" },
    @{ Id = "aws-access-key"; Pattern = '\b(?:AKIA|ASIA)[0-9A-Z]{16}\b'; Description = "AWS access key id format" },
    @{ Id = "slack-token"; Pattern = '\bxox[baprs]-[A-Za-z0-9-]{10,}'; Description = "Slack token format" },
    @{ Id = "npm-token"; Pattern = '\bnpm_[A-Za-z0-9]{30,}\b'; Description = "npm token format" },
    @{ Id = "google-api-key"; Pattern = '\bAIza[0-9A-Za-z_-]{35}\b'; Description = "Google API key format" },
    @{ Id = "stripe-key"; Pattern = '\b(?:sk|rk)_live_[0-9A-Za-z]{16,}\b'; Description = "Stripe live key format" },
    @{ Id = "model-api-key"; Pattern = '\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b'; Description = "model/API provider key format" },
    @{ Id = "url-credentials"; Pattern = 'https?://[^/\s:@''"]+:[^/\s@]+@'; Description = "URL with embedded credentials" },
    @{ Id = "bearer-token"; Pattern = '(?i)Authorization\s*:\s*Bearer\s+[A-Za-z0-9._~+/=-]{20,}'; Description = "Authorization bearer token" },
    @{ Id = "credential-assignment"; Pattern = '(?i)(?:api[_-]?key|client_secret|access_token|refresh_token|password|passwd|secret|token)\s*[:=]\s*["''][A-Za-z0-9_\-./+=]{16,}["'']'; Description = "credential-looking literal assignment" },
    @{ Id = "windows-user-path"; Pattern = '(?i)\b[a-z]:[\\/]+Users[\\/]+[^\\/\s''"]+'; Description = "Windows user-profile absolute path" },
    @{ Id = "unix-home-path"; Pattern = '/(?:Users|home)/[A-Za-z0-9_.-]+/'; Description = "Unix home-directory absolute path" },
    @{ Id = "workspace-root-path"; Pattern = '(?i)\b[a-z]:[\\/]+(?:901548|Codexdata|Y901|worktrees)\b'; Description = "local workspace absolute path" }
)

$pathRules = @(
    @{ Id = "environment-file"; Pattern = '(?:^|/)\.env(?:\.(?:local|development|production|test))?$'; Description = "environment file" },
    @{ Id = "private-key-file"; Pattern = '\.(?:pem|key|p12|pfx|kdbx)$'; Description = "private key or secret store" },
    @{ Id = "ssh-key-file"; Pattern = '(?:^|/)id_(?:rsa|dsa|ecdsa|ed25519)$'; Description = "SSH private key" },
    @{ Id = "log-or-temp-file"; Pattern = '\.(?:log|tmp|out|err|swp|swo)$'; Description = "log or temporary file" },
    @{ Id = "backup-file"; Pattern = '(?:\.rs\.bk|~)$'; Description = "backup file" },
    @{ Id = "os-metadata"; Pattern = '(?:^|/)(?:Thumbs\.db|desktop\.ini|\.DS_Store)$'; Description = "OS metadata file" },
    @{ Id = "agent-scratch"; Pattern = '(?:^|/)\.codex(?:-|/)'; Description = "agent scratch directory" },
    @{ Id = "build-output"; Pattern = '(?:^|/)(?:target|node_modules)/'; Description = "build output directory" },
    @{ Id = "ide-config"; Pattern = '(?:^|/)\.(?:idea|vscode)/'; Description = "IDE configuration directory" }
)

# Exact path + rule allowlist for reviewed, non-secret fixtures and CI runner
# paths. Keep entries narrow: a different rule on the same path still fails.
$contentAllowlist = @{
    ".github/workflows/ci.yml|unix-home-path" = "GitHub-hosted runner path"
    "crates/y901-backend-wayland/src/cursor.rs|unix-home-path" = "synthetic Xcursor test path"
    "crates/y901-backend-x11/src/ime/ibus.rs|unix-home-path" = "documentation example address"
    "www/a11y-form.html|credential-assignment" = "synthetic accessibility form data"
    "scripts/web-smoke.mjs|credential-assignment" = "synthetic browser smoke password"
}

$ignoreCase = [System.Text.RegularExpressions.RegexOptions]::IgnoreCase
$cultureInvariant = [System.Text.RegularExpressions.RegexOptions]::CultureInvariant

function New-RuleSet {
    param([object[]]$Rules, [bool]$CaseInsensitive)
    $compiled = New-Object 'System.Collections.Generic.List[object]'
    foreach ($rule in $Rules) {
        $options = $cultureInvariant
        if ($CaseInsensitive) { $options = $options -bor $ignoreCase }
        [void]$compiled.Add([pscustomobject]@{
            Id = $rule.Id
            Description = $rule.Description
            Regex = [System.Text.RegularExpressions.Regex]::new($rule.Pattern, $options)
        })
    }
    return $compiled
}

$compiledContentRules = New-RuleSet -Rules $contentRules -CaseInsensitive $false
$compiledPathRules = New-RuleSet -Rules $pathRules -CaseInsensitive $true

function Find-PathFindings {
    param([string]$RelativePath)
    $findings = New-Object 'System.Collections.Generic.List[object]'
    foreach ($rule in $compiledPathRules) {
        if ($rule.Regex.IsMatch($RelativePath)) {
            [void]$findings.Add([pscustomobject]@{
                Rule = $rule.Id
                Description = $rule.Description
            })
        }
    }
    return $findings
}

function Find-ContentFindings {
    param([string]$RelativePath, [string[]]$Lines)
    $findings = New-Object 'System.Collections.Generic.List[object]'
    for ($index = 0; $index -lt $Lines.Length; $index++) {
        $line = $Lines[$index]
        foreach ($rule in $compiledContentRules) {
            if (-not $rule.Regex.IsMatch($line)) { continue }
            if ($contentAllowlist.ContainsKey("$RelativePath|$($rule.Id)")) { continue }
            [void]$findings.Add([pscustomobject]@{
                Line = $index + 1
                Rule = $rule.Id
                Description = $rule.Description
            })
        }
    }
    return $findings
}

function Test-BinaryFile {
    param([string]$FullPath)
    $stream = [System.IO.File]::OpenRead($FullPath)
    try {
        $buffer = New-Object byte[] 8192
        $read = $stream.Read($buffer, 0, $buffer.Length)
        for ($i = 0; $i -lt $read; $i++) {
            if ($buffer[$i] -eq 0) { return $true }
        }
        return $false
    }
    finally {
        $stream.Dispose()
    }
}

function Invoke-SelfTest {
    $samples = @(
        @{ Rule = "private-key"; Text = ("-----BEGIN " + "RSA PRIVATE KEY-----") },
        @{ Rule = "github-token"; Text = ("ghp_" + ("A" * 36)) },
        @{ Rule = "crates-io-token"; Text = ("cio" + ("a1" * 18)) },
        @{ Rule = "aws-access-key"; Text = ("AKIA" + ("A" * 16)) },
        @{ Rule = "slack-token"; Text = ("xoxb-" + ("1" * 12)) },
        @{ Rule = "npm-token"; Text = ("npm_" + ("A" * 36)) },
        @{ Rule = "google-api-key"; Text = ("AIza" + ("A" * 35)) },
        @{ Rule = "stripe-key"; Text = ("sk_live_" + ("A" * 24)) },
        @{ Rule = "model-api-key"; Text = ("sk-" + "proj-" + ("A" * 24)) },
        @{ Rule = "url-credentials"; Text = ("https://" + "user" + ":" + "pass12345" + "@example.test/") },
        @{ Rule = "bearer-token"; Text = ("Authorization: Bearer " + ("A" * 24)) },
        @{ Rule = "credential-assignment"; Text = ("password = '" + ("x" * 20) + "'") },
        @{ Rule = "windows-user-path"; Text = ("C:" + "\Users\someone\project") },
        @{ Rule = "unix-home-path"; Text = ("/" + "home/alice/project") },
        @{ Rule = "workspace-root-path"; Text = ("D:" + "\901548\Codexdata") }
    )
    foreach ($sample in $samples) {
        $hits = @(Find-ContentFindings -RelativePath "selftest/sample.txt" -Lines @($sample.Text))
        if (-not ($hits | Where-Object { $_.Rule -eq $sample.Rule })) {
            Write-Host ("[hygiene] SELFTEST FAIL: content rule did not match: {0}" -f $sample.Rule)
            return $false
        }
    }

    $benign = @(
        "let token = short;",
        "https://example.test/path",
        "the word password appears here without a literal",
        "tag = '0123456789abcdef'"
    )
    foreach ($line in $benign) {
        $hits = @(Find-ContentFindings -RelativePath "selftest/benign.txt" -Lines @($line))
        if ($hits.Count -gt 0) {
            Write-Host ("[hygiene] SELFTEST FAIL: benign line matched rule: {0}" -f $hits[0].Rule)
            return $false
        }
    }

    $allowed = @(Find-ContentFindings -RelativePath ".github/workflows/ci.yml" -Lines @(("/" + "home/runner/.cargo/bin/wasm-bindgen")))
    if ($allowed.Count -ne 0) {
        Write-Host "[hygiene] SELFTEST FAIL: reviewed allowlist entry was not honored"
        return $false
    }

    $pathSamples = @(
        @{ Rule = "environment-file"; Path = ".env" },
        @{ Rule = "environment-file"; Path = "config/.env.local" },
        @{ Rule = "private-key-file"; Path = "keys/server.pem" },
        @{ Rule = "ssh-key-file"; Path = "id_ed25519" },
        @{ Rule = "log-or-temp-file"; Path = "logs/build.log" },
        @{ Rule = "backup-file"; Path = "crates/y901-ui/src/lib.rs.bk" },
        @{ Rule = "os-metadata"; Path = "Thumbs.db" },
        @{ Rule = "agent-scratch"; Path = ".codex-t2-spike/Cargo.toml" },
        @{ Rule = "build-output"; Path = "target/debug/foo" },
        @{ Rule = "ide-config"; Path = ".vscode/settings.json" }
    )
    foreach ($sample in $pathSamples) {
        $hits = @(Find-PathFindings -RelativePath $sample.Path)
        if (-not ($hits | Where-Object { $_.Rule -eq $sample.Rule })) {
            Write-Host ("[hygiene] SELFTEST FAIL: path rule did not match: {0}" -f $sample.Rule)
            return $false
        }
    }

    foreach ($okPath in @(".env.example", "crates/y901-render/testdata/fonts/DejaVuSans.ttf", "www/pkg/index.js")) {
        $hits = @(Find-PathFindings -RelativePath $okPath)
        if ($hits.Count -gt 0) {
            Write-Host ("[hygiene] SELFTEST FAIL: allowed path matched rule: {0} -> {1}" -f $okPath, $hits[0].Rule)
            return $false
        }
    }

    Write-Host ("[hygiene] SELFTEST OK: {0} content rules, {1} path rules" -f $compiledContentRules.Count, $compiledPathRules.Count)
    return $true
}

if ($SelfTest) {
    if (Invoke-SelfTest) { exit 0 }
    exit 1
}

$tracked = @(& git -C $root ls-files)
if ($LASTEXITCODE -ne 0) {
    Write-Host "[hygiene] FAIL: git ls-files failed"
    exit 1
}
$files = New-Object 'System.Collections.Generic.List[string]'
foreach ($path in $tracked) {
    if ($path) { [void]$files.Add($path) }
}
if ($IncludeUntracked) {
    $untracked = @(& git -C $root ls-files --others --exclude-standard)
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[hygiene] FAIL: git ls-files --others failed"
        exit 1
    }
    foreach ($path in $untracked) {
        if ($path) { [void]$files.Add($path) }
    }
}

$uniqueFiles = @($files | Sort-Object -Unique)
$findings = New-Object 'System.Collections.Generic.List[string]'
$scanned = 0
$textScanned = 0
$binarySkipped = 0
$oversized = 0

foreach ($relative in $uniqueFiles) {
    $full = Join-Path $root $relative
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { continue }
    $scanned++

    foreach ($finding in @(Find-PathFindings -RelativePath $relative)) {
        [void]$findings.Add(("{0}: {1} ({2})" -f $relative, $finding.Rule, $finding.Description))
    }

    $length = (Get-Item -LiteralPath $full).Length
    if ($length -gt $maxTrackedBytes) {
        $oversized++
        $mib = [math]::Round($length / 1MB, 2)
        [void]$findings.Add(("{0}: large-file ({1} MiB exceeds {2} MiB bound)" -f $relative, $mib, ($maxTrackedBytes / 1MB)))
        continue
    }
    if (Test-BinaryFile -FullPath $full) {
        $binarySkipped++
        continue
    }

    $textScanned++
    $lines = [System.IO.File]::ReadAllLines($full)
    foreach ($finding in @(Find-ContentFindings -RelativePath $relative -Lines $lines)) {
        [void]$findings.Add(("{0}:{1}: {2} ({3})" -f $relative, $finding.Line, $finding.Rule, $finding.Description))
    }
}

if ($findings.Count -gt 0) {
    Write-Host ("[hygiene] FAIL: {0} finding(s)" -f $findings.Count)
    foreach ($finding in $findings) {
        Write-Host ("  - {0}" -f $finding)
    }
    exit 1
}

Write-Host ("[hygiene] OK: {0} files scanned ({1} text, {2} binary skipped, {3} oversized); no findings" -f $scanned, $textScanned, $binarySkipped, $oversized)
exit 0
