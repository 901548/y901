<#
.SYNOPSIS
  真实 Chrome CDP 快速复测 www/debug.html 的 Tab 离开 canvas 与修饰导航键。

.DESCRIPTION
  不重新构建 wasm。启动本地静态服务器和 headless Chrome，调用
  scripts/web-cdp-probe.mjs 的 tab-exit 模式，验证：
  - 从 user-in 连续 Tab，记录完整语义树焦点路径并在最后一项离开 Y901；
  - 从第二项用 autoRepeat Tab 连续走到倒数第二项，断言 KeyRepeat 真正推进焦点；
  - 从 save 连续快速发两次 Tab，断言直接离开且不回绕首项；
  - 离开后语义树焦点清空；
  - Shift+Tab 回到 IME 代理且不恢复旧焦点；
  - 再次 Tab 从实际树顺序首项开始遍历；
  - Alt+Left / Ctrl+PageUp 不被 preventDefault、不进入 UiTree，
    Alt+Left 触发同页 popstate。

.EXAMPLE
  pwsh scripts/web-tab-exit-probe.ps1
  pwsh scripts/web-tab-exit-probe.ps1 -TimeoutMs 45000
#>
[CmdletBinding()]
param(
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
if (-not $node) { throw '需要 Node.js >= 22' }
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

$port = 8900 + (Get-Random -Maximum 200)
$server = Start-Process -FilePath $python `
    -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
    -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden
$profilePath = Join-Path $root ("target\chrome-prof-tab-exit-" + [guid]::NewGuid().ToString('N'))
$url = "http://127.0.0.1:$port/debug.html"
$chromeArgs = @(
    '--headless=new', '--disable-gpu', '--no-sandbox', '--hide-scrollbars',
    '--disable-background-timer-throttling',
    '--disable-backgrounding-occluded-windows',
    '--disable-renderer-backgrounding',
    '--window-size=1000,700', '--remote-debugging-port=0',
    '--remote-allow-origins=*', "--user-data-dir=$profilePath", $url
)
$chromeProc = Start-Process -FilePath $Chrome -ArgumentList $chromeArgs `
    -PassThru -WindowStyle Hidden
try {
    $devtoolsFile = Join-Path $profilePath 'DevToolsActivePort'
    $debugPort = 0
    for ($i = 0; $i -lt 120; $i++) {
        if (Test-Path -LiteralPath $devtoolsFile) {
            $first = Get-Content -LiteralPath $devtoolsFile -TotalCount 1 -ErrorAction SilentlyContinue
            if ($first -and [int]::TryParse($first, [ref]$debugPort)) { break }
        }
        Start-Sleep -Milliseconds 100
    }
    if ($debugPort -le 0) { throw 'Chrome 调试端口未就绪' }

    $probeOut = & $node 'scripts\web-cdp-probe.mjs' `
        "$debugPort" 'debug.html' "$TimeoutMs" 'tab-exit' 2>&1 | Out-String
    Write-Output $probeOut.Trim()
    $code = $LASTEXITCODE
    Write-Output "TAB_EXIT_PROBE_EXIT=$code"
    if ($code -ne 0) { throw "tab-exit CDP 探针失败（exit $code）" }
    $line = ($probeOut -split "`r?`n" |
        Where-Object { $_ -like 'CDP_RESULT=*' } |
        Select-Object -Last 1)
    if (-not $line) { throw 'tab-exit CDP 探针没有返回 CDP_RESULT' }
    $json = $line.Substring('CDP_RESULT='.Length)
    $result = $json | ConvertFrom-Json
    if ([string]$result.mode -cne 'tab-exit' -or
        $result.pass -isnot [bool] -or
        -not [bool]$result.pass) {
        throw "tab-exit CDP 结果不是 pass：$json"
    }
    Write-Output "TAB_EXIT_RESULT=$json"
} finally {
    Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
}
