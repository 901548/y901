<#
.SYNOPSIS
  真实 Chrome 冒烟 examples/workbench 的 Web 单窗口降级路径。

.DESCRIPTION
  构建独立 workbench 工程的 wasm32 产物，用 wasm-bindgen（或 wasm-pack
  回退）生成 web/pkg，再启动本地静态服务器与 headless Chrome。CDP 探针验证
  首帧语义树、canvas 真实像素、单窗口工具栏不存在，以及 Ctrl+K 打开/关闭
  命令面板和焦点归还。

  这是 NON-RELEASE 调试冒烟：构建是 wasm32 debug（wasm-pack 回退使用 --dev），
  产物约 4.6 MB，目录被 .gitignore 忽略，且不调用 check-wasm-budgets.ps1。
  它不能作为 release wasm 体积证据，也不参与发布预算判定。

.EXAMPLE
  pwsh -NoProfile -File scripts/workbench-web-smoke.ps1
  pwsh -NoProfile -File scripts/workbench-web-smoke.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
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
$pkgDir = Join-Path $webDir 'pkg'
$savedTarget = $env:CARGO_TARGET_DIR
try {
    if (-not $SkipBuild) {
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
    if (-not (Test-Path -LiteralPath (Join-Path $pkgDir 'y901_workbench.js'))) {
        throw "web/pkg 未生成：先去掉 -SkipBuild 或运行 wasm-pack/wasm-bindgen"
    }

    $port = 9100 + (Get-Random -Maximum 200)
    $server = Start-Process -FilePath $python `
        -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
        -WorkingDirectory $webDir -PassThru -WindowStyle Hidden
    $profilePath = Join-Path $root ("target\chrome-prof-workbench-" + [guid]::NewGuid().ToString('N'))
    $url = "http://127.0.0.1:$port/"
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

        $probeOut = & $node 'scripts\web-cdp-probe.mjs' `
            "$debugPort" '127.0.0.1' "$TimeoutMs" 'workbench' 2>&1 | Out-String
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
        Write-Output "WORKBENCH_WEB_RESULT=$($line.Substring('CDP_RESULT='.Length))"
        Write-Output '[workbench-smoke] PASS'
    } finally {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
} finally {
    $env:CARGO_TARGET_DIR = $savedTarget
}
