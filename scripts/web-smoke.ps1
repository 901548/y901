<#
.SYNOPSIS
  Web（T3）冒烟：构建 wasm → 起本地静态服务 → 真浏览器渲染 → 断言"真的画了"与 DPI 正确。

.DESCRIPTION
  这是 Web 端**第一个真正的端到端验证**。此前只有"wasm32 能编译"与"宿主机纯函数单测"，
  DOM / canvas / rAF 的行为从来没在浏览器里被检查过。

  三步，每步都在本脚本里，失败即 EXIT 1：
    1. `cargo build -p y901-shell --target wasm32-unknown-unknown --release` + `wasm-bindgen`；
    2. `python -m http.server` 起在 www/，Chrome `--headless=new --screenshot` 抓图，
       用 `target/pngstats.py` 统计非背景像素（< 1% 判为 BLANK）；
    3. 打开 `www/smoke.html`（CSS 固定 400×300），用 `--force-device-scale-factor=2`
       验证 `canvas.width == 400 × dpr` —— 这一条直接检验 HiDPI 代码路径。

  为什么用 `--dump-dom` + `document.title` 而不是 CDP：不引 puppeteer / playwright，
  与仓库"离线也能跑、不加依赖"的约束一致。真实交互（点击/输入）仍需人工手验，见 §4 已知限制。

.EXAMPLE
  pwsh scripts/web-smoke.ps1
  pwsh scripts/web-smoke.ps1 -KeepServer   # 不自动关服务，方便手动开浏览器看
#>
[CmdletBinding()]
param(
    [switch]$KeepServer
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$chrome = @(
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $chrome) {
    Write-Output '[web-smoke] SKIP: 没有 Chrome/Edge，端到端验证未执行（不是通过）'
    exit 0
}

# ---- wasm-bindgen CLI ----
$bindgen = $env:WASM_BINDGEN
if ([string]::IsNullOrWhiteSpace($bindgen) -or -not (Test-Path $bindgen)) {
    $bindgen = Get-ChildItem "$env:LOCALAPPDATA\.wasm-pack" -Recurse -Filter 'wasm-bindgen.exe' -ErrorAction SilentlyContinue |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $bindgen) {
    Write-Output '[web-smoke] SKIP: 没有 wasm-bindgen CLI（cargo install wasm-bindgen-cli --version 0.2.129）'
    exit 0
}

$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'

Write-Output '==> cargo build -p y901-shell --release --target wasm32-unknown-unknown'
& cargo build -p y901-shell --release --target wasm32-unknown-unknown --offline 2>&1 | Select-Object -Last 3
$code = $LASTEXITCODE
if ($code -ne 0) { $ErrorActionPreference = $prevEap; throw "cargo build 失败（exit $code）" }

Write-Output '==> wasm-bindgen -> www/pkg'
& $bindgen 'target\wasm32-unknown-unknown\release\y901_shell.wasm' --target web --out-dir 'www\pkg' 2>&1 | Select-Object -Last 2
if ($LASTEXITCODE -ne 0) { $ErrorActionPreference = $prevEap; throw "wasm-bindgen 失败" }

# ---- 静态服务 ----
$port = 8700 + (Get-Random -Maximum 200)
$py = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $py) { $ErrorActionPreference = $prevEap; throw '需要 python 起静态服务' }
$server = Start-Process -FilePath $py -ArgumentList '-m', 'http.server', "$port", '--bind', '127.0.0.1' `
    -WorkingDirectory (Join-Path $root 'www') -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 2

function Invoke-Chrome {
    param([string]$Url, [string]$Shot, [string]$Scale = '1', [switch]$DumpDom, [string]$Profile)
    $args = @(
        '--headless=new', '--disable-gpu', '--no-sandbox', '--hide-scrollbars',
        '--window-size=800,600', '--virtual-time-budget=20000',
        "--force-device-scale-factor=$Scale", "--user-data-dir=$Profile"
    )
    if ($DumpDom) { $args += '--dump-dom' } else { $args += "--screenshot=$Shot" }
    $args += $Url
    & $chrome @args 2>&1 | Out-String
}

$fail = 0
try {
    # ---- 1) 主页面：真的画了吗 ----
    $prof1 = Join-Path $root 'target\chrome-prof-shot'
    Remove-Item $prof1 -Recurse -Force -ErrorAction SilentlyContinue
    $shot = Join-Path $root 'target\web-smoke.png'
    Remove-Item $shot -Force -ErrorAction SilentlyContinue
    Write-Output '==> 截图主页面（800x600, dpr=1）'
    Invoke-Chrome -Url "http://127.0.0.1:$port/index.html" -Shot $shot -Profile $prof1 | Out-Null
    if (-not (Test-Path $shot)) { Write-Output '[web-smoke] FAIL: Chrome 没产出截图'; $fail++ }
    else {
        & $py 'scripts\png-stats.py' $shot
        if ($LASTEXITCODE -ne 0) { Write-Output '[web-smoke] FAIL: 画面是空白的'; $fail++ }
    }

    # ---- 2) DPI：CSS 400x300 在 dpr=2 下背存储必须是 800x600 ----
    $prof2 = Join-Path $root 'target\chrome-prof-dpi'
    Remove-Item $prof2 -Recurse -Force -ErrorAction SilentlyContinue
    Write-Output '==> smoke.html dpr=2（断言 canvas.width == 800）'
    $dom = Invoke-Chrome -Url "http://127.0.0.1:$port/smoke.html" -Scale '2' -DumpDom -Profile $prof2
    $m = [regex]::Match($dom, 'SMOKE (?:OK|LATE) W=(\d+) H=(\d+) DPR=([\d.]+) CLIP=([^<\s]+)')
    if (-not $m.Success) {
        $bad = [regex]::Match($dom, 'SMOKE FAIL ([^<]*)')
        $why = if ($bad.Success) { $bad.Groups[1].Value } else { '未找到 SMOKE 标记（wasm 未启动？）' }
        Write-Output "[web-smoke] FAIL: DPI 检查拿不到尺寸 —— $why"
        $fail++
    } else {
        $cw = [int]$m.Groups[1].Value
        $chh = [int]$m.Groups[2].Value
        $dpr = [double]$m.Groups[3].Value
        Write-Output "[web-smoke] 实测 canvas=${cw}x${chh} dpr=$dpr（CSS 400x300）"
        if ($dpr -lt 1.5) { Write-Output "[web-smoke] FAIL: --force-device-scale-factor=2 未生效（dpr=$dpr）"; $fail++ }
        elseif ($cw -ne 800 -or $chh -ne 600) {
            Write-Output "[web-smoke] FAIL: 背存储应为 800x600（= CSS × dpr），实际 ${cw}x${chh}"
            $fail++
        }
        # 剪贴板链路：页面合成 paste 事件 -> Rust thread-local 缓存 -> 探针回读。
        # 真正的 Ctrl+V 走同一条路径，区别只在事件由谁发出。
        $clip = $m.Groups[4].Value
        Write-Output "[web-smoke] 剪贴板探针 = $clip（期望 PASTED-8731）"
        if ($clip -ne 'PASTED-8731') {
            Write-Output "[web-smoke] FAIL: paste 链路没打通（探针=$clip）"
            $fail++
        }
    }
} finally {
    if (-not $KeepServer) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    $ErrorActionPreference = $prevEap
}

if ($fail -gt 0) { Write-Output "[web-smoke] FAIL: $fail 项"; exit 1 }
Write-Output '[web-smoke] PASS: 浏览器真的渲染了，且 HiDPI 背存储尺寸正确'
exit 0
