<#
.SYNOPSIS
  真实 Chrome 冒烟 examples/workbench 的 Web 单窗口降级路径。

.DESCRIPTION
  构建独立 workbench 工程的 wasm32 产物，用 wasm-bindgen（或 wasm-pack
  回退）生成 web/pkg，再启动本地静态服务器与 headless Chrome。CDP 探针验证
  首帧语义树、canvas 真实像素、单窗口工具栏不存在，以及 Ctrl+K 打开/关闭
  命令面板和焦点归还。`-Profile release` 复用 `workbench-web-build.ps1`
  生成 `web/pkg-release`，通过 `?profile=release` 加载 release bundle。

  `debug` 仍是 NON-RELEASE 调试冒烟：构建是 wasm32 debug（wasm-pack 回退使用
  --dev），产物约 4.6 MB，不能作为 release wasm 体积证据。`release` 路径会
  使用独立 lock 匹配的 wasm-bindgen、执行独立 wasm 预算，并加载发布 bundle。

.EXAMPLE
  pwsh -NoProfile -File scripts/workbench-web-smoke.ps1
  pwsh -NoProfile -File scripts/workbench-web-smoke.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    [ValidateSet('debug', 'release')]
    [string]$Profile = 'debug',
    [switch]$SkipBuild,
    [switch]$Online,
    [string]$Chrome = '',
    [int]$TimeoutMs = 30000
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$utf8 = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = $utf8
$OutputEncoding = $utf8

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
$python = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $node) { throw '需要 Node.js >= 22 运行 CDP 探针' }
if (-not $python) { throw '需要 python 启动静态服务器' }
if ([string]::IsNullOrWhiteSpace($Chrome)) {
    $Chrome = @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
        "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
    ) | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
}
if ([string]::IsNullOrWhiteSpace($Chrome) -or -not (Test-Path -LiteralPath $Chrome)) {
    throw '找不到 Chrome/Edge'
}

$manifest = Join-Path $root 'examples\workbench\Cargo.toml'
$webDir = Join-Path $root 'examples\workbench\web'
$pkgDir = Join-Path $webDir $(if ($Profile -eq 'release') { 'pkg-release' } else { 'pkg' })
$savedTarget = $env:CARGO_TARGET_DIR
try {
    if (-not $SkipBuild) {
        if ($Profile -eq 'release') {
            Write-Host '[workbench-smoke] build release bundle with independent budget ...'
            $buildArgs = @(
                '-NoProfile',
                '-File',
                (Join-Path $PSScriptRoot 'workbench-web-build.ps1')
            )
            if ($Online -or $env:Y901_ONLINE -eq '1') { $buildArgs += '-Online' }
            & powershell @buildArgs
            if ($LASTEXITCODE -ne 0) { throw "workbench release build exited $LASTEXITCODE" }
        } else {
            if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
                $env:CARGO_TARGET_DIR = Join-Path $root 'target\workbench-web'
            }
            # 仅调试产物：release 体积由 scripts/check-wasm-budgets.ps1 单独检查。
            Write-Host '[workbench-smoke] build wasm32 (debug; non-release size) ...'
            & cargo build --manifest-path $manifest --locked --target wasm32-unknown-unknown --features a11y
            if ($LASTEXITCODE -ne 0) { throw "workbench wasm32 build exited $LASTEXITCODE" }

            $wasm = Join-Path $env:CARGO_TARGET_DIR 'wasm32-unknown-unknown\debug\y901_workbench.wasm'
            if (-not (Test-Path -LiteralPath $wasm)) {
                throw "workbench wasm artefact missing: $wasm"
            }
            New-Item -ItemType Directory -Force -Path $pkgDir | Out-Null

            $bindgen = $env:Y901_TEMPLATE_WASM_BINDGEN
            if ([string]::IsNullOrWhiteSpace($bindgen)) { $bindgen = $env:WASM_BINDGEN }
            if ([string]::IsNullOrWhiteSpace($bindgen)) {
                $bindgen = (Get-Command wasm-bindgen -ErrorAction SilentlyContinue).Source
            }
            if (-not [string]::IsNullOrWhiteSpace($bindgen) -and (Test-Path -LiteralPath $bindgen)) {
                Write-Host "[workbench-smoke] wasm-bindgen $bindgen"
                & $bindgen --target web --out-dir $pkgDir --no-typescript $wasm
                if ($LASTEXITCODE -ne 0) { throw "wasm-bindgen exited $LASTEXITCODE" }
            } else {
                $wasmPack = (Get-Command wasm-pack -ErrorAction SilentlyContinue).Source
                if (-not $wasmPack) {
                    throw '缺少 wasm-bindgen CLI 或 wasm-pack；无法生成 web/pkg'
                }
                Write-Host '[workbench-smoke] wasm-bindgen CLI 未安装，回退 wasm-pack ...'
                # wasm-pack 按当前目录找 Cargo.toml；仓库根的虚拟 workspace 没有
                # [package]，必须在独立示例目录内执行，否则会报 missing field `package`。
                Push-Location (Join-Path $root 'examples\workbench')
                try {
                    # --dev 产物保留 name/debug 信息，不能拿来和 release bundle budget 比较。
                    & $wasmPack build --dev --target web --out-dir web/pkg --no-typescript --features a11y
                    if ($LASTEXITCODE -ne 0) { throw "wasm-pack exited $LASTEXITCODE" }
                } finally {
                    Pop-Location
                }
            }
        }
    }
    if ($Profile -eq 'release' -and $SkipBuild) {
        $budgetRunner = if (Get-Command pwsh -ErrorAction SilentlyContinue) { 'pwsh' } else { 'powershell' }
        & $budgetRunner -NoProfile -File (Join-Path $PSScriptRoot 'check-wasm-budgets.ps1') `
            -RequiredBundle workbench
        if ($LASTEXITCODE -ne 0) {
            throw "workbench release wasm budget failed (exit $LASTEXITCODE)"
        }
    }
    if (-not (Test-Path -LiteralPath (Join-Path $pkgDir 'y901_workbench.js'))) {
        throw "$pkgDir 未生成：先去掉 -SkipBuild 或运行 wasm-pack/wasm-bindgen"
    }

    $port = 9100 + (Get-Random -Maximum 200)
    $server = Start-Process -FilePath $python `
        -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
        -WorkingDirectory $webDir -PassThru -WindowStyle Hidden
    $profilePath = Join-Path $root ("target\chrome-prof-workbench-" + [guid]::NewGuid().ToString('N'))
    $urlSuffix = if ($Profile -eq 'release') { 'index.html?profile=release' } else { '' }
    $url = "http://127.0.0.1:$port/$urlSuffix"
    $serverReady = $false
    for ($i = 0; $i -lt 50; $i++) {
        if ($server.HasExited) {
            throw "workbench static server exited before becoming ready (exit $($server.ExitCode))"
        }
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri $url -TimeoutSec 1
            if ($response.StatusCode -eq 200) {
                $serverReady = $true
                break
            }
        } catch {
            # HTTP server may still be binding its port; retry shortly.
        }
        Start-Sleep -Milliseconds 100
    }
    if (-not $serverReady) {
        throw "workbench static server did not serve $url within 5s"
    }
    $chromeArgs = @(
        '--headless=new', '--disable-gpu', '--no-sandbox', '--hide-scrollbars',
        '--window-size=1200,800', '--remote-debugging-port=0',
        '--remote-allow-origins=*', "--user-data-dir=$profilePath", $url
    )
    $chromeProc = Start-Process -FilePath $Chrome -ArgumentList $chromeArgs `
        -PassThru -WindowStyle Hidden
    try {
        $devtoolsFile = Join-Path $profilePath 'DevToolsActivePort'
        $debugPort = 0
        for ($i = 0; $i -lt 150; $i++) {
            if (Test-Path -LiteralPath $devtoolsFile) {
                $first = Get-Content -LiteralPath $devtoolsFile -TotalCount 1 -ErrorAction SilentlyContinue
                if ($first -and [int]::TryParse($first, [ref]$debugPort)) { break }
            }
            Start-Sleep -Milliseconds 100
        }
        if ($debugPort -le 0) { throw 'Chrome 调试端口未就绪' }

        $probeMode = if ($Profile -eq 'release') { 'workbench-release' } else { 'workbench' }
        $probeOut = & $node 'scripts\web-cdp-probe.mjs' `
            "$debugPort" '127.0.0.1' "$TimeoutMs" $probeMode 2>&1 | Out-String
        Write-Output $probeOut.Trim()
        $code = $LASTEXITCODE
        Write-Output "WORKBENCH_WEB_PROBE_EXIT=$code"
        if ($code -ne 0) { throw "workbench Web CDP 探针失败（exit $code）" }
        $line = ($probeOut -split "`r?`n" |
            Where-Object { $_ -like 'CDP_RESULT=*' } |
            Select-Object -Last 1)
        if (-not $line) { throw 'workbench Web CDP 探针没有返回 CDP_RESULT' }
        $result = $line.Substring('CDP_RESULT='.Length) | ConvertFrom-Json
        if (-not ($result.PSObject.Properties.Name -contains 'windowToolbarPresent') -or
            [bool]$result.windowToolbarPresent) {
            throw 'workbench Web 入口出现了多窗口工具栏；show_window_controls 必须为 false'
        }
        if ($Profile -eq 'release') {
            if (($result.PSObject.Properties.Name -notcontains 'profile') -or
                $result.profile -ne 'release') {
                throw 'workbench release 探针没有标记 profile=release'
            }
            if (-not [bool]$result.debugExportsAbsent -or
                -not [bool]$result.debugBridgesAbsent) {
                throw 'workbench release 仍暴露 devtools 导出或页面调试桥'
            }
            if (-not [bool]$result.paletteOpenedByCtrlK -or
                -not [bool]$result.paletteClosedByCtrlK -or
                -not [bool]$result.focusReturned) {
                throw 'workbench release 命令面板键盘 / 焦点检查失败'
            }
        }
        Write-Output "WORKBENCH_WEB_RESULT=$($line.Substring('CDP_RESULT='.Length))"
        Write-Output "[workbench-smoke] profile=$Profile"
        Write-Output '[workbench-smoke] PASS'
    } finally {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
} finally {
    $env:CARGO_TARGET_DIR = $savedTarget
}
