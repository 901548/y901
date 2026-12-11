<#
.SYNOPSIS
  y901-app 模板的浏览器生命周期冒烟：create_runtime() 登记、Quit 延迟销毁、IME/注册表清理。

.DESCRIPTION
  单独构建 templates/y901-app 的 wasm，用真实 Chrome + CDP 验证：
  1. 模板通过 `create_runtime()` 启动后，默认实例以 `default` / `y901-canvas`
     登记在统一注册表中，tree/host 均已安装，隐藏 IME 桥存在；
  2. 通过调试 action 触发 Quit（`template.quit`）——该命令在 Host::command
     的可变借用内部调用 `y901_dispose()`；
  3. 当前调用栈结束后，microtask 真正完成拆除：注册表为空、IME 被移除、
     `y901_tree_probe_for('default')` / `y901_debug_snapshot_for('default')`
     都明确报“找不到 runtime”，而 canvas 保留。

  这覆盖了普通 web-smoke 不会走的模板路径，也防止“临时 Box 析构后 rAF 停摆”
  与“借用失败时销毁静默成功”回归。

.EXAMPLE
  pwsh scripts/web-template-smoke.ps1
  pwsh scripts/web-template-smoke.ps1 -Online
  pwsh scripts/web-template-smoke.ps1 -KeepServer
  pwsh scripts/web-template-smoke.ps1 -SelfTestBindgen
#>
[CmdletBinding()]
param(
    [switch]$KeepServer,
    [switch]$SelfTestBindgen,
    # 默认离线；仅显式 -Online 时去掉 cargo --offline。
    [switch]$Online
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$cargoOffline = if ($Online) { @() } else { @('--offline') }

function Fail([string]$Message) {
    Write-Output "[template-smoke] FAIL: $Message"
    exit 1
}

function Read-TemplateBindgenVersion([string]$LockPath) {
    if (-not (Test-Path -LiteralPath $LockPath)) {
        throw "模板 Cargo.lock 不存在：$LockPath"
    }
    $match = Select-String -LiteralPath $LockPath -Pattern '^name = "wasm-bindgen"$' -Context 0, 2 |
        Select-Object -First 1
    if ($match -and (($match.Context.PostContext -join "`n") -match 'version = "([^"]+)"')) {
        return $Matches[1]
    }
    throw "模板 Cargo.lock 找不到 wasm-bindgen 版本：$LockPath"
}

function Get-WasmBindgenVersion([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path)) {
        return ''
    }
    try {
        $raw = ((& $Path --version 2>$null) -join ' ').Trim()
    } catch {
        return ''
    }
    if ($raw -match 'wasm-bindgen\s+([0-9][^\s]*)') {
        return $Matches[1]
    }
    return ''
}

function Resolve-TemplateWasmBindgen {
    param(
        [string]$LockPath,
        [string[]]$Candidates,
        [string]$ExplicitOverride = ''
    )
    $expected = Read-TemplateBindgenVersion $LockPath
    if (-not [string]::IsNullOrWhiteSpace($ExplicitOverride)) {
        $actual = Get-WasmBindgenVersion $ExplicitOverride
        if (-not $actual) {
            throw "Y901_TEMPLATE_WASM_BINDGEN 不是可执行的 wasm-bindgen：$ExplicitOverride"
        }
        if ($actual -ne $expected) {
            throw "Y901_TEMPLATE_WASM_BINDGEN 版本 $actual 与模板 Cargo.lock 要求的 $expected 不一致"
        }
        return [pscustomobject]@{ Path = $ExplicitOverride; Version = $actual }
    }

    $seen = @{}
    $mismatches = @()
    foreach ($candidate in @($Candidates)) {
        if ([string]::IsNullOrWhiteSpace($candidate) -or -not (Test-Path -LiteralPath $candidate)) {
            continue
        }
        $full = [IO.Path]::GetFullPath($candidate)
        if ($seen.ContainsKey($full)) { continue }
        $seen[$full] = $true
        $actual = Get-WasmBindgenVersion $full
        if ($actual -eq $expected) {
            return [pscustomobject]@{ Path = $full; Version = $actual }
        }
        if ($actual) {
            $mismatches += "$actual ($full)"
        }
    }
    $detail = if ($mismatches.Count -gt 0) { $mismatches -join '; ' } else { '没有候选 CLI' }
    throw "找不到与模板 Cargo.lock 匹配的 wasm-bindgen CLI（要求 $expected）。候选：$detail。" +
        "请安装 `cargo install wasm-bindgen-cli --version $expected`，" +
        "或设置 Y901_TEMPLATE_WASM_BINDGEN 指向匹配版本。"
}

if ($SelfTestBindgen) {
    $selfDir = Join-Path $env:TEMP ("y901-template-bindgen-selftest-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $selfDir | Out-Null
    $lock = Join-Path $selfDir 'Cargo.lock'
    $oldCli = Join-Path $selfDir 'wasm-bindgen-0.2.129.cmd'
    $newCli = Join-Path $selfDir 'wasm-bindgen-0.2.130.cmd'
    try {
        Set-Content -LiteralPath $lock -Encoding utf8 -Value @(
            'version = 4',
            '',
            '[[package]]',
            'name = "wasm-bindgen"',
            'version = "0.2.130"'
        )
        Set-Content -LiteralPath $oldCli -Encoding ascii -Value @(
            '@echo off',
            'echo wasm-bindgen 0.2.129'
        )
        Set-Content -LiteralPath $newCli -Encoding ascii -Value @(
            '@echo off',
            'echo wasm-bindgen 0.2.130'
        )

        $selected = Resolve-TemplateWasmBindgen -LockPath $lock -Candidates @($oldCli, $newCli)
        # 只比较文件名，不比较完整临时目录：CI 的 TEMP 可能被短路径/规范化表示，
        # 同一个文件会出现两个不同的字符串，导致正确的选择被误判。
        $selectedLeaf = [IO.Path]::GetFileName([string]$selected.Path)
        $expectedLeaf = [IO.Path]::GetFileName([string]$newCli)
        if ($selected.Version -ne '0.2.130' -or $selectedLeaf -ne $expectedLeaf) {
            throw "自检未选中 lock 匹配版本：$($selected | ConvertTo-Json -Compress)；期望文件名 $expectedLeaf"
        }
        try {
            Resolve-TemplateWasmBindgen -LockPath $lock -Candidates @($oldCli) | Out-Null
            throw '负向自检失败：错误版本候选未被拒绝'
        } catch {
            if ($_.Exception.Message -notmatch '找不到与模板 Cargo.lock 匹配的 wasm-bindgen CLI') {
                throw
            }
        }
        try {
            Resolve-TemplateWasmBindgen -LockPath $lock -Candidates @($newCli) `
                -ExplicitOverride $oldCli | Out-Null
            throw '负向自检失败：错误的模板专用 override 未被拒绝'
        } catch {
            if ($_.Exception.Message -notmatch 'Y901_TEMPLATE_WASM_BINDGEN 版本 0\.2\.129') {
                throw
            }
        }
        Write-Output '[template-smoke] BINDGEN SELF-TEST: PASS'
    } finally {
        foreach ($path in @($lock, $oldCli, $newCli)) {
            Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        }
        Remove-Item -LiteralPath $selfDir -Force -ErrorAction SilentlyContinue
    }
    exit 0
}

$chrome = @(
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $chrome) { Fail '没有 Chrome/Edge，端到端验证未执行（不是通过）' }

$templateLock = Join-Path $root 'templates/y901-app/Cargo.lock'
$bindgenCandidates = @()
if ($env:Y901_TEMPLATE_WASM_BINDGEN) {
    $bindgenCandidates += $env:Y901_TEMPLATE_WASM_BINDGEN
}
if ($env:WASM_BINDGEN) {
    $bindgenCandidates += $env:WASM_BINDGEN
}
$bindgenCandidates += @(
    Get-ChildItem -LiteralPath "$env:LOCALAPPDATA\.wasm-pack" -Recurse -Filter 'wasm-bindgen.exe' `
        -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName
)
$pathBindgen = Get-Command wasm-bindgen -ErrorAction SilentlyContinue
if ($pathBindgen) {
    $bindgenCandidates += $pathBindgen.Source
}
try {
    $bindgenSelection = Resolve-TemplateWasmBindgen `
        -LockPath $templateLock `
        -Candidates $bindgenCandidates `
        -ExplicitOverride $env:Y901_TEMPLATE_WASM_BINDGEN
} catch {
    Fail $_.Exception.Message
}
$bindgen = $bindgenSelection.Path
Write-Output "[template-smoke] wasm-bindgen=$bindgen (template lock $($bindgenSelection.Version))"
if ($env:WASM_BINDGEN -and
    (Get-WasmBindgenVersion $env:WASM_BINDGEN) -ne $bindgenSelection.Version) {
    Write-Output (
        "[template-smoke] NOTICE: 忽略 WASM_BINDGEN=$env:WASM_BINDGEN；" +
        "模板要求 $($bindgenSelection.Version)"
    )
}

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) { Fail '需要 Node.js >= 22（CDP 探针使用内置 WebSocket）' }
$py = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $py) { Fail '需要 python 起静态服务' }

$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
$listener.Stop()

$templateRoot = Join-Path $root 'templates/y901-app'
$manifest = Join-Path $templateRoot 'Cargo.toml'
$webRoot = Join-Path $templateRoot 'web'
$pkgRoot = Join-Path $webRoot 'pkg'
$oldTarget = $env:CARGO_TARGET_DIR
$baseTarget = if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    Join-Path $root 'target'
} else {
    [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
}
# 模板是独立 Cargo 工程：即使外层设置了 CARGO_TARGET_DIR，也必须再隔离一层。
# 与主 workspace 共用 target 时会出现多份 y901-runtime / y901-ui rlib，
# 表现为 Host / UiTree 跨实例类型不匹配（E0271/E0277/E0308）。
$env:CARGO_TARGET_DIR = if ((Split-Path $baseTarget -Leaf) -eq 'template-web-smoke') {
    $baseTarget
} else {
    Join-Path $baseTarget 'template-web-smoke'
}
$server = $null
$chromeProc = $null
$profilePath = Join-Path $env:TEMP ("y901-template-chrome-" + [guid]::NewGuid().ToString('N'))

try {
    $templateBuildArgs = @(
        'build', '--manifest-path', $manifest, '--release', '--target', 'wasm32-unknown-unknown',
        '--features', 'devtools'
    ) + $cargoOffline
    Write-Output "==> cargo $($templateBuildArgs -join ' ')"
    # cargo 把进度写到 stderr；Windows PowerShell 5.1 在 Stop 下会把它当成
    # 终止错误。临时放宽，只看真实退出码。
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & cargo @templateBuildArgs 2>&1 |
        Select-Object -Last 4
    $buildCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($buildCode -ne 0) { Fail "模板 wasm 构建失败（exit $buildCode）" }
    $wasm = Join-Path $env:CARGO_TARGET_DIR 'wasm32-unknown-unknown/release/y901_app_template.wasm'
    if (-not (Test-Path -LiteralPath $wasm)) { Fail "模板 wasm 产物不存在：$wasm" }

    Write-Output '==> wasm-bindgen -> templates/y901-app/web/pkg'
    New-Item -ItemType Directory -Force -Path $pkgRoot | Out-Null
    $ErrorActionPreference = 'Continue'
    & $bindgen $wasm --target web --out-dir $pkgRoot 2>&1 | Select-Object -Last 2
    $bindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($bindgenCode -ne 0) { Fail "wasm-bindgen 失败（exit $bindgenCode）" }

    Write-Output "==> http.server :$port (templates/y901-app/web)"
    $server = Start-Process -FilePath $py `
        -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
        -WorkingDirectory $webRoot -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 1

    New-Item -ItemType Directory -Force -Path $profilePath | Out-Null
    $url = "http://127.0.0.1:$port/index.html"
    $chromeArgs = @(
        '--headless=new', '--disable-gpu', '--no-sandbox', '--hide-scrollbars',
        '--window-size=1000,700', '--remote-debugging-port=0',
        '--remote-allow-origins=*', "--user-data-dir=$profilePath", $url
    )
    $chromeProc = Start-Process -FilePath $chrome -ArgumentList $chromeArgs -PassThru -WindowStyle Hidden

    $devtoolsFile = Join-Path $profilePath 'DevToolsActivePort'
    $debugPort = 0
    for ($i = 0; $i -lt 100; $i++) {
        if (Test-Path -LiteralPath $devtoolsFile) {
            $first = Get-Content -LiteralPath $devtoolsFile -TotalCount 1 -ErrorAction SilentlyContinue
            if ($first -and [int]::TryParse($first, [ref]$debugPort)) { break }
        }
        Start-Sleep -Milliseconds 100
    }
    if ($debugPort -le 0) { Fail 'Chrome 调试端口未就绪' }

    Write-Output '==> CDP template lifecycle probe'
    $probeOut = & $node 'scripts\web-cdp-probe.mjs' "$debugPort" 'index.html' 20000 'template' 2>&1 |
        Out-String
    if ($LASTEXITCODE -ne 0) { Fail "CDP 探针失败 —— $($probeOut.Trim())" }
    $probeLine = ($probeOut -split "`r?`n" |
        Where-Object { $_ -like 'CDP_RESULT=*' } | Select-Object -Last 1)
    if (-not $probeLine) { Fail "CDP 探针没有返回 CDP_RESULT —— $($probeOut.Trim())" }
    $result = $probeLine.Substring('CDP_RESULT='.Length) | ConvertFrom-Json
    if (-not $result.duplicateStartRejected -or -not $result.quitHandled -or
        -not $result.imeGone -or
        -not $result.imeMultilineGone -or
        -not $result.canvasStayed -or [int]$result.runtimesAfter -ne 0) {
        Fail "模板生命周期断言失败：$($probeLine)"
    }
    Write-Output (
        "[template-smoke] PASS runtime=$($result.runtimeId) " +
        "canvas=$($result.canvasId) runtimesAfter=$($result.runtimesAfter) " +
        "duplicateStartRejected=$($result.duplicateStartRejected) " +
        "imeGone=$($result.imeGone) imeMultilineGone=$($result.imeMultilineGone) " +
        "canvasStayed=$($result.canvasStayed)"
    )
} finally {
    if ($chromeProc -and -not $chromeProc.HasExited) {
        Stop-Process -Id $chromeProc.Id -Force -ErrorAction SilentlyContinue
    }
    if ($server -and -not $KeepServer -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
    if (-not $KeepServer) {
        $profileFull = [IO.Path]::GetFullPath($profilePath)
        $tempFull = [IO.Path]::GetFullPath($env:TEMP) + [IO.Path]::DirectorySeparatorChar
        if ($profileFull.StartsWith($tempFull, [StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $profileFull -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    $env:CARGO_TARGET_DIR = $oldTarget
}
