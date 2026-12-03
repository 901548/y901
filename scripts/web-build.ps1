<#
.SYNOPSIS
  重建 www/pkg：把 `y901-shell` 编译成 wasm32 cdylib，再用 wasm-bindgen 生成
  `y901_shell.js/.d.ts/.wasm`（浏览器端入口 `y901_start()` 等）。

.DESCRIPTION
  Web 入口是 `www/index.html` + `www/pkg/*`。此前 www/pkg 只能手工重建（wasm-bindgen
  的临时产物早被清掉，无法从源码复现），阶段 5 复验时发现无法证明它是最新源码生成的。
  本脚本把“构建 shell wasm → wasm-bindgen 生成 pkg”固化下来，可重复执行。

  前置：`rustup target add wasm32-unknown-unknown`、wasm-bindgen CLI
  （优先 `$env:WASM_BINDGEN`，其次 wasm-pack 的本地缓存，最后 PATH）。

.EXAMPLE
  pwsh scripts/web-build.ps1
  pwsh scripts/web-build.ps1 -Profile release
#>
[CmdletBinding()]
param(
    [ValidateSet('dev', 'release')]
    [string]$Profile = 'dev'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# ---- wasm-bindgen CLI ----
$bindgen = $env:WASM_BINDGEN
if ([string]::IsNullOrWhiteSpace($bindgen) -or -not (Test-Path $bindgen)) {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA '.wasm-pack\wasm-bindgen-06a9b89f25ab66ba\wasm-bindgen.exe'),
        (Join-Path $env:LOCALAPPDATA '.wasm-pack\wasm-bindgen-cargo-install-0.2.129\wasm-bindgen.exe'),
        (Join-Path $env:USERPROFILE '.wasm-pack\wasm-bindgen-cargo-install-0.2.129\wasm-bindgen.exe')
    )
    $bindgen = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $bindgen) { $bindgen = (Get-Command wasm-bindgen -ErrorAction SilentlyContinue).Source }
}
if (-not $bindgen) {
    throw '找不到 wasm-bindgen CLI：请 cargo install wasm-bindgen-cli --version 0.2.129，或设置 $env:WASM_BINDGEN 指向可执行文件。'
}
Write-Output "wasm-bindgen: $bindgen"

# ---- 1) 编译 shell 的 wasm32 cdylib ----
$cargoArgs = @('build', '-p', 'y901-shell', '--target', 'wasm32-unknown-unknown', '--offline')
if ($Profile -eq 'release') { $cargoArgs += '--release' }
Write-Output "==> cargo $($cargoArgs -join ' ')"
# cargo 把进度写到 stderr；`$ErrorActionPreference='Stop'` 会把它当成终止错误 ——
# 这条坑本仓库已踩过多次（见 scripts/gate.ps1 顶部注释），所以这里临时放宽再看退出码。
$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
& cargo @cargoArgs 2>&1 | Select-Object -Last 6
$cargoCode = $LASTEXITCODE
$ErrorActionPreference = $prevEap
if ($cargoCode -ne 0) { throw "cargo build 失败（exit $cargoCode）" }

$wasm = if ($Profile -eq 'release') {
    'target\wasm32-unknown-unknown\release\y901_shell.wasm'
} else {
    'target\wasm32-unknown-unknown\debug\y901_shell.wasm'
}
if (-not (Test-Path $wasm)) { throw "找不到产物 $wasm" }

# ---- 2) wasm-bindgen 生成 pkg ----
Write-Output "==> wasm-bindgen $wasm -> www\pkg"
$ErrorActionPreference = 'Continue'
& $bindgen $wasm --target web --out-dir www\pkg 2>&1 | Select-Object -Last 3
$bindgenCode = $LASTEXITCODE
$ErrorActionPreference = $prevEap
if ($bindgenCode -ne 0) { throw "wasm-bindgen 失败（exit $bindgenCode）" }

# ---- 3) 校验入口确实导出 ----
$dts = Get-Content www\pkg\y901_shell.d.ts -Raw -ErrorAction SilentlyContinue
$requiredExports = @(
    'y901_start',
    'y901_start_on',
    'y901_start_ticks',
    'y901_font_loaded',
    'y901_font_loaded_for',
    'y901_dispose',
    'y901_dispose_instance',
    'y901_tree_probe_for',
    'y901_tree_action_for',
    'y901_text_input_probe_for',
    'y901_event_probe_for',
    'y901_renderer_probe_for',
    'y901_set_fullscreen_for',
    'y901_fullscreen_probe_for',
    'y901_debug_runtimes',
    'y901_debug_set_enabled_for',
    'y901_debug_snapshot_for',
    'y901_debug_clear_trace_for'
)
foreach ($fn in $requiredExports) {
    if ($dts -notmatch [regex]::Escape("export function $fn")) {
        throw "pkg 缺少入口导出：$fn（见 www\pkg\y901_shell.d.ts）"
    }
}
$size = (Get-Item www\pkg\y901_shell_bg.wasm).Length
Write-Output ''
Write-Output ("完成：www/pkg 已重建（{0:N0} B wasm，{1}）" -f $size, $Profile)
Write-Output '页面入口：www/index.html（刷新浏览器即可，注意 index.html 里的 ?v= 缓存参数）'
exit 0
