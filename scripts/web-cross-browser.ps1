<#
.SYNOPSIS
  Optional Firefox/WebKit Web smoke using Playwright.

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
    npm exec --yes --package=playwright -- playwright install firefox webkit

  On Windows, Playwright WebKit is a MiniBrowser build. It is useful for
  engine-level compatibility, but it is not Safari/macOS acceptance.

  Exit codes: 0 = PASS; 2 = optional prerequisite missing (SKIP[ENV], not a
  release pass; a marker is written to target/web-cross-browser-skips.txt).

  -AllowSkip keeps running when a stage is unavailable and reports
  PASS (NON-RELEASE); it never upgrades skipped stages to a release pass.

  Historical note: `web-cross-browser-2026-12-07-editable.log` contains a
  bare final PASS although its JSON marks editable.composition as SKIP.
  Treat that log as non-release/obsolete; only `releasePass=true` is a
  release-grade cross-browser result.

.EXAMPLE
  pwsh -File scripts/web-cross-browser.ps1
  pwsh -File scripts/web-cross-browser.ps1 -Browsers firefox
  pwsh -File scripts/web-cross-browser.ps1 -SkipEditableMirror
  pwsh -File scripts/web-cross-browser.ps1 -SkipBuild -KeepServer
#>
[CmdletBinding()]
param(
    [string]$Browsers = 'firefox,webkit',
    [switch]$SkipBuild,
    [switch]$SkipEditableMirror,
    [switch]$AllowSkip,
    [switch]$KeepServer
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$skipLogPath = Join-Path $root 'target\web-cross-browser-skips.txt'
Remove-Item -LiteralPath $skipLogPath -Force -ErrorAction SilentlyContinue

function Stop-CrossBrowserSkip([string]$Reason) {
    $dir = Split-Path -Parent $skipLogPath
    if (-not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Force -Path $dir -ErrorAction Stop | Out-Null
    }
    try {
        [System.IO.File]::WriteAllText(
            $skipLogPath,
            "SKIP[ENV]: $Reason`n",
            [System.Text.UTF8Encoding]::new($false)
        )
    } catch {
        Write-Step "FAIL: could not write skip marker: $($_.Exception.Message)"
        exit 1
    }
    Write-Step "SKIP[ENV]: $Reason (not a pass; see $skipLogPath)"
    exit 2
}
Set-Location $root

function Write-Step([string]$Message) {
    Write-Output "[web-cross-browser] $Message"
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

function Build-Package([string]$Feature, [string]$OutputDir) {
    $cargoArgs = @(
        'build', '-p', 'y901-shell', '--release',
        '--target', 'wasm32-unknown-unknown', '--offline'
    )
    if ($Feature) {
        $cargoArgs += @('--features', $Feature)
    }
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

$requested = $Browsers.Split(',') | ForEach-Object { $_.Trim().ToLowerInvariant() } |
    Where-Object { $_ }
$missing = @($requested | Where-Object { -not (Test-PlaywrightBrowser $_) })
if ($missing.Count -gt 0) {
    Stop-CrossBrowserSkip ("missing Playwright browser builds: {0}; install with: npm exec --yes --package=playwright -- playwright install firefox webkit" -f ($missing -join ', '))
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
    Write-Step "Run browsers=$($requested -join ',') base=http://127.0.0.1:$port"
    $nodeArgs = @(
        'scripts\web-playwright-smoke.mjs',
        "--base-url=http://127.0.0.1:$port",
        "--browsers=$($requested -join ',')",
        "--output-dir=$outputDir",
        "--editable-mirror=$(if ($SkipEditableMirror) { '0' } else { '1' })"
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
    if ($nodeExit -eq 2) {
        $detail = @($nodeOutput |
            Where-Object { $_ -match 'INCOMPLETE\s+skips=' } |
            Select-Object -Last 1)
        $reason = if ($detail.Count -gt 0) {
            $detail[0].ToString().Trim()
        } else {
            'Playwright smoke reported INCOMPLETE'
        }
        Stop-CrossBrowserSkip $reason
    }
    if ($nodeExit -ne 0) {
        throw "Playwright smoke failed (exit $nodeExit)"
    }
    if (@($nodeOutput) -match '^\[web-cross-browser\].*: SKIP ') {
        Write-Step 'PASS (NON-RELEASE; skipped optional stages)'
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
