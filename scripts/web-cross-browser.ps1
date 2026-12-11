<#
.SYNOPSIS
  Optional Chrome/Firefox/WebKit Web smoke using Playwright.

.DESCRIPTION
  Builds the default, a11y, experimental editable-mirror and webgl wasm
  packages, starts a local static server, then runs
  scripts/web-playwright-smoke.mjs.

  The Playwright runner covers interaction, ARIA/IME, multiline TextArea
  proxy input (append, Enter newline, Ctrl+A replacement, input/textarea
  focus switching), the experimental single/multiline editable ARIA mirror,
  fullscreen, multi-instance isolation, editable-mirror ownership isolation,
  and optional WebGL2.

  The editable-mirror stage is experimental (`web-editable-mirror`) and is
  excluded from the default release wasm budget. Pass -SkipEditableMirror to
  run only the shipped default/a11y paths.

  This is separate from scripts/web-smoke.ps1, which remains the Chrome/CDP
  release evidence path. Playwright is intentionally not a Rust gate
  dependency and is not installed by this script.

  Prerequisites:
    npm exec --yes --package=playwright -- playwright install chromium firefox webkit

  Chromium uses the Playwright bundle when present. If it is missing and a
  stable Google Chrome install is available, the script falls back to
  Playwright's `channel: "chrome"` launch. Pass -UseSystemChrome to force that
  channel even when a bundled Chromium is installed.

  On Windows, Playwright WebKit is a MiniBrowser build. It is useful for
  engine-level compatibility, but it is not Safari/macOS acceptance.

  Exit codes: 0 = PASS; 2 = optional prerequisite missing (SKIP[ENV], not a
  release pass; target/web-cross-browser-skips.txt groups every browser's
  SKIP items, while target/web-cross-browser/summary.json remains the source
  of truth).

  -AllowSkip keeps running when a stage is unavailable and reports
  PASS (NON-RELEASE); it never upgrades skipped stages to a release pass.

  -SkipBuild reuses existing www/pkg* bundles. It now requires
  -ExpectedBundleHash (SHA-256 of the recursive www runtime manifest,
  including pkg*/snippets, pages, fonts and wasm) so stale artifacts cannot
  be reported as releasePass=true. The Playwright runner recomputes the same
  manifest from --bundle-root and never trusts a caller-supplied hash.

  Historical note: `web-cross-browser-2026-12-07-editable.log` contains a
  bare final PASS although its JSON marks editable.composition as SKIP.
  Treat that log as non-release/obsolete; only `releasePass=true` is a
  release-grade cross-browser result.

.EXAMPLE
  pwsh -File scripts/web-cross-browser.ps1
  pwsh -File scripts/web-cross-browser.ps1 -Browsers firefox
  pwsh -File scripts/web-cross-browser.ps1 -UseSystemChrome -Browsers chromium,firefox,webkit
  pwsh -File scripts/web-cross-browser.ps1 -SkipEditableMirror
  pwsh -File scripts/web-cross-browser.ps1 -SkipBuild -ExpectedBundleHash <sha256> -KeepServer
  pwsh -File scripts/web-cross-browser.ps1 -SelfTest
#>
[CmdletBinding()]
param(
    [string]$Browsers = 'firefox,webkit',
    [switch]$SkipBuild,
    [switch]$SkipEditableMirror,
    [switch]$AllowSkip,
    [switch]$UseSystemChrome,
    [switch]$KeepServer,
    [string]$ExpectedBundleHash = '',
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$skipLogPath = Join-Path $root 'target\web-cross-browser-skips.txt'
Remove-Item -LiteralPath $skipLogPath -Force -ErrorAction SilentlyContinue

function ConvertTo-SingleLine([string]$Value) {
    return (($Value -replace '[\r\n]+', ' ').Trim())
}

function Write-CrossBrowserSkipBody([string]$Body) {
    $dir = Split-Path -Parent $skipLogPath
    if (-not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Force -Path $dir -ErrorAction Stop | Out-Null
    }
    [System.IO.File]::WriteAllText(
        $skipLogPath,
        $Body,
        [System.Text.UTF8Encoding]::new($false)
    )
}

function Stop-CrossBrowserSkip([string]$Reason) {
    try {
        $safeReason = ConvertTo-SingleLine $Reason
        Write-CrossBrowserSkipBody "[preflight]`nSKIP[ENV]: $safeReason`n"
    } catch {
        Write-Step "FAIL: could not write skip marker: $($_.Exception.Message)"
        exit 1
    }
    Write-Step "SKIP[ENV]: $Reason (not a pass; see $skipLogPath)"
    exit 2
}

function Write-CrossBrowserSkipSummary([string]$SummaryPath) {
    if (-not (Test-Path -LiteralPath $SummaryPath)) {
        return [pscustomobject]@{ Exists = $false; Total = 0 }
    }

    $summaryText = [System.IO.File]::ReadAllText(
        $SummaryPath,
        [System.Text.Encoding]::UTF8
    )
    $summary = $summaryText | ConvertFrom-Json
    $lines = [System.Collections.Generic.List[string]]::new()
    $lines.Add("# Generated from $SummaryPath")
    $lines.Add("# summary.json remains the authoritative machine-readable result.")
    $lines.Add('')
    $total = 0
    foreach ($browser in @($summary.browsers)) {
        $name = [string]$browser.name
        $implementation = [string]$browser.implementation
        if (-not $implementation) {
            $implementation = $name
        }
        $version = [string]$browser.version
        $status = [string]$browser.status
        $lines.Add(
            "[$name] status=$status version=$version implementation=$implementation"
        )
        $skips = @()
        if ($null -ne $browser.skips) {
            $skips = @($browser.skips)
        }
        $lines.Add("SKIP_COUNT=$($skips.Count)")
        foreach ($skip in $skips) {
            $stage = ConvertTo-SingleLine ([string]$skip.stage)
            $reason = ConvertTo-SingleLine ([string]$skip.reason)
            $lines.Add("SKIP[ENV]: $stage - $reason")
        }
        $total += $skips.Count
        $lines.Add('')
    }
    $lines.Add("SKIP_TOTAL=$total")
    $lines.Add('')
    Write-CrossBrowserSkipBody ($lines -join "`n")
    return [pscustomobject]@{ Exists = $true; Total = $total }
}
Set-Location $root

function Write-Step([string]$Message) {
    Write-Output "[web-cross-browser] $Message"
}

function Get-CrossBrowserBundlePackages {
    $packages = @('www\pkg', 'www\pkg-a11y', 'www\pkg-webgl')
    if (-not $SkipEditableMirror) {
        $packages += 'www\pkg-a11y-editable'
    }
    return $packages
}

function Get-CrossBrowserBundleHashes {
    param([string]$Root)

    # Hash every runtime file under www/, including pkg*/snippets, pages,
    # fonts and wasm. The Playwright runner recomputes the same manifest from
    # --bundle-root; a caller-supplied hash alone is never trusted.
    $www = Join-Path $Root 'www'
    if (-not (Test-Path -LiteralPath $www -PathType Container)) {
        throw "missing www directory: $www"
    }
    $map = @{}
    $files = @(Get-ChildItem -LiteralPath $www -Recurse -File -Force)
    if ($files.Count -eq 0) {
        throw "www directory has no files: $www"
    }
    foreach ($file in $files) {
        $relative = $file.FullName.Substring($www.Length).TrimStart([char[]]@('\', '/'))
        $relative = $relative -replace '\\', '/'
        $map[$relative] =
            (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $keys = [string[]]@($map.Keys)
    [System.Array]::Sort($keys, [System.StringComparer]::Ordinal)
    $builder = [System.Text.StringBuilder]::new()
    [void]$builder.Append("y901-bundle-v1`n")
    foreach ($key in $keys) {
        [void]$builder.Append("$key`t$($map[$key])`n")
    }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($builder.ToString())
        $hash = ([System.BitConverter]::ToString($sha.ComputeHash($bytes))).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
    return [pscustomobject]@{
        Schema = 'y901-bundle-hash/v1'
        Root   = $www
        Hash   = $hash
        Files  = @($keys | ForEach-Object {
            [ordered]@{ path = $_; sha256 = $map[$_] }
        })
    }
}

function Resolve-CrossBrowserBundleBinding {
    param(
        [bool]$SkipBuild,
        [string]$ExpectedBundleHash,
        [string]$ActualHash
    )

    $expected = ([string]$ExpectedBundleHash).Trim().ToLowerInvariant()
    $actual = ([string]$ActualHash).Trim().ToLowerInvariant()
    if ($actual -notmatch '^[0-9a-f]{64}$') {
        throw "invalid actual bundle hash: $ActualHash"
    }
    if ($SkipBuild -and [string]::IsNullOrWhiteSpace($expected)) {
        throw '-SkipBuild requires -ExpectedBundleHash so stale www/pkg* bundles cannot be reported as releasePass=true'
    }
    if ($expected -and $expected -ne $actual) {
        throw "bundle hash mismatch: expected $expected, actual $actual"
    }
    $source = if ($SkipBuild) { 'skip-build-expected' } else { 'built-this-run' }
    return [pscustomobject]@{
        Hash   = $actual
        Source = $source
    }
}

if ($SelfTest) {
    $cases = @(
        @{
            Name = 'skip-build without expected hash'
            SkipBuild = $true
            Expected = ''
            Actual = ('a' * 64)
            WantOk = $false
        },
        @{
            Name = 'skip-build hash mismatch'
            SkipBuild = $true
            Expected = ('a' * 64)
            Actual = ('b' * 64)
            WantOk = $false
        },
        @{
            Name = 'skip-build expected hash match'
            SkipBuild = $true
            Expected = ('a' * 64)
            Actual = ('a' * 64)
            WantOk = $true
            Source = 'skip-build-expected'
        },
        @{
            Name = 'fresh build records built-this-run'
            SkipBuild = $false
            Expected = ''
            Actual = ('c' * 64)
            WantOk = $true
            Source = 'built-this-run'
        }
    )
    $failures = @()
    foreach ($case in $cases) {
        $ok = $true
        $result = $null
        $detail = ''
        try {
            $result = Resolve-CrossBrowserBundleBinding `
                -SkipBuild ([bool]$case.SkipBuild) `
                -ExpectedBundleHash ([string]$case.Expected) `
                -ActualHash ([string]$case.Actual)
        } catch {
            $ok = $false
            $detail = $_.Exception.Message
        }
        if ($ok -ne [bool]$case.WantOk) {
            $failures += "$($case.Name): ok=$ok want=$($case.WantOk) $detail"
        } elseif ($ok -and $result.Source -ne $case.Source) {
            $failures += "$($case.Name): source=$($result.Source) want=$($case.Source)"
        }
    }

    $bundleTemp = Join-Path ([System.IO.Path]::GetTempPath()) ('y901-cross-browser-selftest-' + [guid]::NewGuid().ToString('N'))
    try {
        foreach ($dir in @('www\pkg', 'www\pkg-a11y', 'www\pkg-webgl', 'www\pkg-a11y-editable')) {
            New-Item -ItemType Directory -Force -Path (Join-Path $bundleTemp $dir) | Out-Null
            [System.IO.File]::WriteAllText((Join-Path $bundleTemp (Join-Path $dir 'y901_shell.js')), "bundle $dir`n")
            [System.IO.File]::WriteAllText((Join-Path $bundleTemp (Join-Path $dir 'y901_shell_bg.wasm')), "wasm $dir`n")
        }
        $snippetDir = Join-Path $bundleTemp 'www\pkg\snippets\a'
        New-Item -ItemType Directory -Force -Path $snippetDir | Out-Null
        [System.IO.File]::WriteAllText(
            (Join-Path $snippetDir 'inline0.js'),
            "snippet v1`n"
        )
        [System.IO.File]::WriteAllText(
            (Join-Path $bundleTemp 'www\interaction.html'),
            "<!doctype html><title>v1</title>`n"
        )
        $before = Get-CrossBrowserBundleHashes -Root $bundleTemp
        [System.IO.File]::WriteAllText(
            (Join-Path $bundleTemp 'www\pkg\y901_shell.js'),
            "stale replacement`n"
        )
        $after = Get-CrossBrowserBundleHashes -Root $bundleTemp
        if ($before.Hash -eq $after.Hash) {
            $failures += 'bundle hashing did not detect a changed y901_shell.js'
        }
        [System.IO.File]::WriteAllText(
            (Join-Path $snippetDir 'inline0.js'),
            "snippet v2`n"
        )
        $afterSnippet = Get-CrossBrowserBundleHashes -Root $bundleTemp
        if ($afterSnippet.Hash -eq $after.Hash) {
            $failures += 'bundle hashing did not detect a changed snippets file'
        }
        [System.IO.File]::WriteAllText(
            (Join-Path $bundleTemp 'www\interaction.html'),
            "<!doctype html><title>v2</title>`n"
        )
        $afterPage = Get-CrossBrowserBundleHashes -Root $bundleTemp
        if ($afterPage.Hash -eq $afterSnippet.Hash) {
            $failures += 'bundle hashing did not detect a changed www page'
        }
        $nodeCommand = (Get-Command node -ErrorAction SilentlyContinue).Source
        if ($nodeCommand) {
            $hashScript = Join-Path $PSScriptRoot 'bundle-hash.mjs'
            try {
                $nodeJson = & $nodeCommand $hashScript `
                    "--root=$(Join-Path $bundleTemp 'www')" '--json' 2>&1 |
                    Out-String
                $nodeHash = (($nodeJson | ConvertFrom-Json).hash)
                if ($nodeHash -ne $afterPage.Hash) {
                    $failures += "PowerShell and Node bundle hash disagree: ps=$($afterPage.Hash) node=$nodeHash"
                }
            } catch {
                $failures += "Node bundle hash self-check failed: $($_.Exception.Message)"
            }
        }
        $staleRejected = $false
        try {
            [void](Resolve-CrossBrowserBundleBinding `
                -SkipBuild $true `
                -ExpectedBundleHash $before.Hash `
                -ActualHash $after.Hash)
        } catch {
            $staleRejected = $true
        }
        if (-not $staleRejected) {
            $failures += 'stale bundle hash was accepted by skip-build binding'
        }
        if ($nodeCommand) {
            & $nodeCommand (Join-Path $PSScriptRoot 'web-playwright-smoke.mjs') '--self-test=1' |
                Out-Host
            if ($LASTEXITCODE -ne 0) {
                $failures += 'Playwright runner bundle negative self-test failed'
            }
        }
    } finally {
        Remove-Item -LiteralPath $bundleTemp -Recurse -Force -ErrorAction SilentlyContinue
    }

    if ($failures.Count -gt 0) {
        $failures | ForEach-Object { Write-Output "[web-cross-browser] SELFTEST FAIL: $_" }
        exit 1
    }
    Write-Output '[web-cross-browser] SELFTEST PASS'
    exit 0
}

function Find-WasmBindgen {
    $candidate = $env:WASM_BINDGEN
    if ($candidate -and (Test-Path -LiteralPath $candidate)) {
        return $candidate
    }
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA '.wasm-pack\wasm-bindgen-06a9b89f25ab66ba\wasm-bindgen.exe'),
        (Join-Path $env:LOCALAPPDATA '.wasm-pack\wasm-bindgen-cargo-install-0.2.129\wasm-bindgen.exe'),
        (Join-Path $env:USERPROFILE '.wasm-pack\wasm-bindgen-cargo-install-0.2.129\wasm-bindgen.exe')
    )
    $candidate = $candidates | Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
    if ($candidate) {
        return $candidate
    }
    return (Get-Command wasm-bindgen -ErrorAction SilentlyContinue).Source
}

function Find-PlaywrightModule {
    if ($env:PLAYWRIGHT_MODULE -and
        (Test-Path -LiteralPath $env:PLAYWRIGHT_MODULE)) {
        return [IO.Path]::GetFullPath($env:PLAYWRIGHT_MODULE)
    }

    $candidates = @(
        (Join-Path $root 'node_modules\playwright\index.mjs')
    )
    $npm = (Get-Command npm -ErrorAction SilentlyContinue).Source
    if ($npm) {
        $globalRoot = & npm root -g 2>$null | Select-Object -Last 1
        if ($globalRoot) {
            $candidates += Join-Path $globalRoot.Trim() 'playwright\index.mjs'
        }
        $cacheRoot = & npm config get cache 2>$null | Select-Object -Last 1
        if ($cacheRoot) {
            $npxRoot = Join-Path $cacheRoot.Trim() '_npx'
            if (Test-Path -LiteralPath $npxRoot) {
                foreach ($entry in (Get-ChildItem -LiteralPath $npxRoot -Directory)) {
                    $candidates += Join-Path $entry.FullName 'node_modules\playwright\index.mjs'
                }
            }
        }
    }

    return $candidates |
        Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
}

function Test-PlaywrightBrowser([string]$Name) {
    $rootDir = Join-Path $env:LOCALAPPDATA 'ms-playwright'
    if (-not (Test-Path -LiteralPath $rootDir)) {
        return $false
    }
    return [bool](Get-ChildItem -LiteralPath $rootDir -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like "$Name-*" } |
        Select-Object -First 1)
}

function Find-SystemChrome {
    $candidates = @()
    if ($env:ProgramFiles) {
        $candidates += Join-Path $env:ProgramFiles 'Google\Chrome\Application\chrome.exe'
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += Join-Path ${env:ProgramFiles(x86)} 'Google\Chrome\Application\chrome.exe'
    }
    if ($env:LOCALAPPDATA) {
        $candidates += Join-Path $env:LOCALAPPDATA 'Google\Chrome\Application\chrome.exe'
    }
    $command = Get-Command chrome.exe -ErrorAction SilentlyContinue
    if ($command) {
        $candidates += $command.Source
    }
    return $candidates |
        Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
}

function Build-Package([string]$Feature, [string]$OutputDir) {
    $cargoArgs = @(
        'build', '-p', 'y901-shell', '--release',
        '--target', 'wasm32-unknown-unknown', '--offline'
    )
    # Playwright 的交互/多实例页面依赖只读语义树探针；这些都是测试构建，
    # 显式打开 devtools，生产包仍由 web-build 断言不包含调试导出。
    $features = @()
    if ($Feature) { $features += $Feature }
    $features += 'devtools'
    $cargoArgs += @('--features', ($features -join ','))
    Write-Step "cargo $($cargoArgs -join ' ')"
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & cargo @cargoArgs 2>&1 | Select-Object -Last 4
    $cargoExit = $LASTEXITCODE
    $ErrorActionPreference = $previous
    if ($cargoExit -ne 0) {
        throw "cargo build failed (exit $cargoExit)"
    }

    Write-Step "wasm-bindgen -> $OutputDir"
    $ErrorActionPreference = 'Continue'
    & $script:Bindgen 'target\wasm32-unknown-unknown\release\y901_shell.wasm' `
        '--target' 'web' '--out-dir' $OutputDir `
        '--remove-name-section' '--remove-producers-section' 2>&1 | Select-Object -Last 2
    $bindgenExit = $LASTEXITCODE
    $ErrorActionPreference = $previous
    if ($bindgenExit -ne 0) {
        throw "wasm-bindgen failed for $OutputDir (exit $bindgenExit)"
    }
}

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) {
    throw 'Node.js >= 22 is required'
}

$script:Bindgen = Find-WasmBindgen
if (-not $script:Bindgen) {
    throw 'wasm-bindgen CLI not found; set WASM_BINDGEN or install wasm-bindgen-cli 0.2.129'
}

$module = Find-PlaywrightModule
if (-not $module) {
    Stop-CrossBrowserSkip 'Playwright module not found; install with: npm exec --yes --package=playwright -- playwright install firefox webkit'
}
$env:PLAYWRIGHT_MODULE = $module
Write-Step "Playwright module: $module"

$requested = @(
    $Browsers.Split(',') |
        ForEach-Object {
            $name = $_.Trim().ToLowerInvariant()
            if ($name -eq 'chrome') { 'chromium' } else { $name }
        } |
        Where-Object { $_ } |
        Select-Object -Unique
)
if ($requested.Count -eq 0) {
    throw 'Browsers is empty'
}
$unsupported = @($requested | Where-Object {
    $_ -notin @('chromium', 'firefox', 'webkit')
})
if ($unsupported.Count -gt 0) {
    throw "unsupported browser(s): $($unsupported -join ', '); use chromium, firefox, webkit"
}

$installHint =
    'npm exec --yes --package=playwright -- playwright install chromium firefox webkit'
$chromiumChannel = ''
if ($requested -contains 'chromium') {
    $bundledChromium = Test-PlaywrightBrowser 'chromium'
    $systemChrome = Find-SystemChrome
    if ($UseSystemChrome) {
        if (-not $systemChrome) {
            Stop-CrossBrowserSkip (
                '-UseSystemChrome requested but stable Google Chrome was not found; ' +
                'install Chrome or omit the switch to use Playwright Chromium'
            )
        }
        $chromiumChannel = 'chrome'
        Write-Step "Chromium source: system Chrome via channel=chrome ($systemChrome)"
    } elseif ($bundledChromium) {
        Write-Step 'Chromium source: Playwright bundled build'
    } elseif ($systemChrome) {
        $chromiumChannel = 'chrome'
        Write-Step "Chromium source: fallback to system Chrome via channel=chrome ($systemChrome)"
    } else {
        Write-Step "Chromium source: missing (no bundled build or system Chrome)"
    }
}

$missing = @($requested | Where-Object {
    if ($_ -eq 'chromium') {
        -not $chromiumChannel -and -not (Test-PlaywrightBrowser 'chromium')
    } else {
        -not (Test-PlaywrightBrowser $_)
    }
})
if ($missing.Count -gt 0) {
    Stop-CrossBrowserSkip (
        "missing Playwright browser builds: {0}; install with: {1}" -f
        ($missing -join ', '), $installHint
    )
}

if (-not $SkipBuild) {
    Build-Package '' 'www\pkg'
    Build-Package 'a11y' 'www\pkg-a11y'
    if (-not $SkipEditableMirror) {
        Build-Package 'web-editable-mirror' 'www\pkg-a11y-editable'
    }
    Build-Package 'webgl' 'www\pkg-webgl'
} else {
    $packages = @('www\pkg', 'www\pkg-a11y', 'www\pkg-webgl')
    if (-not $SkipEditableMirror) {
        $packages += 'www\pkg-a11y-editable'
    }
    foreach ($dir in $packages) {
        if (-not (Test-Path -LiteralPath (Join-Path $dir 'y901_shell.js'))) {
            throw "missing $dir/y901_shell.js; rerun without -SkipBuild"
        }
    }
}

$bundleHashes = Get-CrossBrowserBundleHashes -Root $root
$bundleBinding = Resolve-CrossBrowserBundleBinding `
    -SkipBuild ([bool]$SkipBuild) `
    -ExpectedBundleHash $ExpectedBundleHash `
    -ActualHash $bundleHashes.Hash
Write-Step "bundle hash=$($bundleBinding.Hash) source=$($bundleBinding.Source)"

$python = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $python) {
    throw 'Python is required to serve www/'
}
$port = 8900 + (Get-Random -Maximum 200)
$server = Start-Process -FilePath $python `
    -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
    -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden

try {
    $deadline = (Get-Date).AddSeconds(10)
    $ready = $false
    while ((Get-Date) -lt $deadline) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing `
                -Uri "http://127.0.0.1:$port/interaction.html" -TimeoutSec 1
            if ($response.StatusCode -eq 200) {
                $ready = $true
                break
            }
        } catch {
            Start-Sleep -Milliseconds 100
        }
    }
    if (-not $ready) {
        throw "static server did not start on port $port"
    }

    $outputDir = Join-Path $root 'target\web-cross-browser'
    $summaryPath = Join-Path $outputDir 'summary.json'
    New-Item -ItemType Directory -Force -Path $outputDir | Out-Null
    Remove-Item -LiteralPath $summaryPath -Force -ErrorAction SilentlyContinue
    $bundleHashPath = Join-Path $outputDir 'bundle-hashes.json'
    $bundleEvidence = [ordered]@{
        schema = 'y901.web-cross-browser-bundle/v1'
        algorithm = 'y901-bundle-hash/v1'
        root = $bundleHashes.Root
        hash = $bundleBinding.Hash
        source = $bundleBinding.Source
        files = $bundleHashes.Files
    }
    [System.IO.File]::WriteAllText(
        $bundleHashPath,
        (($bundleEvidence | ConvertTo-Json -Depth 4) + "`n"),
        [System.Text.UTF8Encoding]::new($false)
    )
    Write-Step "bundle hashes: $bundleHashPath"
    Write-Step "Run browsers=$($requested -join ',') base=http://127.0.0.1:$port"
    $nodeArgs = @(
        'scripts\web-playwright-smoke.mjs',
        "--base-url=http://127.0.0.1:$port",
        "--browsers=$($requested -join ',')",
        "--output-dir=$outputDir",
        "--chromium-channel=$chromiumChannel",
        "--editable-mirror=$(if ($SkipEditableMirror) { '0' } else { '1' })",
        "--bundle-root=$(Join-Path $root 'www')",
        "--expected-bundle-hash=$($bundleBinding.Hash)"
    )
    if ($AllowSkip) {
        $nodeArgs += '--allow-skip=1'
    }
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $nodeOutput = @(& $node @nodeArgs 2>&1)
    $nodeExit = $LASTEXITCODE
    $ErrorActionPreference = $previous
    $nodeOutput | ForEach-Object { Write-Output $_ }

    $skipSummary = [pscustomobject]@{ Exists = $false; Total = 0 }
    try {
        $skipSummary = Write-CrossBrowserSkipSummary $summaryPath
        if ($skipSummary.Exists) {
            Write-Step (
                "Grouped SKIP log: $skipLogPath " +
                "(rows=$($skipSummary.Total), source=summary.json)"
            )
        }
    } catch {
        Write-Step "WARN: could not group SKIP log: $($_.Exception.Message)"
    }

    if ($nodeExit -eq 2) {
        $detail = @($nodeOutput |
            Where-Object { $_ -match 'INCOMPLETE\s+skips=' } |
            Select-Object -Last 1)
        $reason = if ($detail.Count -gt 0) {
            $detail[0].ToString().Trim()
        } else {
            'Playwright smoke reported INCOMPLETE'
        }
        if (-not $skipSummary.Exists) {
            try {
                $safeReason = ConvertTo-SingleLine $reason
                Write-CrossBrowserSkipBody "[runner]`nSKIP[ENV]: $safeReason`n"
            } catch {
                Write-Step "FAIL: could not write skip marker: $($_.Exception.Message)"
                exit 1
            }
        }
        Write-Step "$reason (not a pass; see $skipLogPath)"
        exit 2
    }
    if ($nodeExit -ne 0) {
        throw "Playwright smoke failed (exit $nodeExit)"
    }
    $releasePass = $false
    if (Test-Path -LiteralPath $summaryPath -PathType Leaf) {
        try {
            $summaryDoc = Get-Content -LiteralPath $summaryPath -Raw -Encoding UTF8 |
                ConvertFrom-Json
            $releasePass = $summaryDoc.releasePass -eq $true
        } catch {
            Write-Step "WARN: could not read releasePass from summary.json: $($_.Exception.Message)"
        }
    }
    if ($skipSummary.Exists -and $skipSummary.Total -gt 0) {
        Write-Step 'PASS (NON-RELEASE; skipped optional stages)'
    } elseif (-not $releasePass) {
        Write-Step 'PASS (NON-RELEASE; bundle binding or runner result is not release-grade)'
    } else {
        Write-Step 'PASS'
    }
} finally {
    if (-not $KeepServer) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    } else {
        Write-Step "server kept at http://127.0.0.1:$port (PID $($server.Id))"
    }
}
