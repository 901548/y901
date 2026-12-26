<#
.SYNOPSIS
  重建 www/pkg：把 `y901-shell` 编译成 wasm32 cdylib，再用 wasm-bindgen 生成
  `y901_shell.js/.d.ts/.wasm`（浏览器端入口 `y901_start()` 等）。

.DESCRIPTION
  Web 入口是 `www/index.html` + `www/pkg/*`。此前 www/pkg 只能手工重建（wasm-bindgen
  的临时产物早被清掉，无法从源码复现），阶段 5 复验时发现无法证明它是最新源码生成的。
  本脚本把“构建 shell wasm → wasm-bindgen 生成 pkg”固化下来，可重复执行。

  前置：`rustup target add wasm32-unknown-unknown`、与 workspace Cargo.lock
  版本一致的 wasm-bindgen CLI。显式 `$env:WASM_BINDGEN` 版本不符会硬失败；
  自动发现也只会选择版本精确匹配的候选。

  体积门禁：只有 `-Profile release` 执行 release bundle hard budget：
  www/pkg ≤ 1.75 MiB、www/pkg-a11y ≤ 2.1 MiB、www/pkg-shaping ≤ 2.5 MiB、
  www/pkg-webgl ≤ 1.9 MiB。超限硬失败；`-DevTools` 不得与 `-Profile release`
  组合，避免调试导出混入发布产物。
  默认 `dev` 仅用于本地调试；它会报告实际大小并明确打印
  `SKIP_RELEASE_BUDGET` 警告，不能作为发布证据。

.EXAMPLE
  pwsh scripts/web-build.ps1
  pwsh scripts/web-build.ps1 -Profile release
  pwsh scripts/web-build.ps1 -Profile release -A11y
  pwsh scripts/web-build.ps1 -Profile release -Shaping
  pwsh scripts/web-build.ps1 -Profile release -A11y -Shaping -WebGl
  pwsh scripts/web-build.ps1 -Profile release -Shaping -Online
  pwsh scripts/web-build.ps1 -Profile release -DevTools
  pwsh scripts/web-build.ps1 -Profile release -A11y -Shaping -DevTools
#>
[CmdletBinding()]
param(
    # dev 仅用于本地快速构建；release 用于发布产物。
    [ValidateSet('dev', 'release')]
    [string]$Profile = 'dev',
    # 额外重建 www/pkg-a11y，供 a11y.html / a11y-form.html 验收。
    [switch]$A11y,
    # 额外重建 www/pkg-a11y-editable，供实验性可编辑 ARIA 镜像验收。
    # 默认关闭；该 bundle 不进入发布硬预算矩阵。
    [switch]$EditableMirror,
    # 额外重建 www/pkg-shaping，供 Text 2.0 shaping 验收。
    [switch]$Shaping,
    # 额外重建 www/pkg-webgl；CI 用它把四个 release bundle 放在同一产物快照检查。
    [switch]$WebGl,
    # 构建 Web 开发者诊断导出（tree/debug probes）。仅供测试与本地调试；
    # 该模式不执行 release 体积预算，生产发布必须使用不带本开关的 -Profile release。
    [switch]$DevTools,
    # CI/干净机器没有本地 cargo 缓存时使用；默认离线。
    [switch]$Online
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Native tools (cargo / wasm-bindgen) must receive real platform paths. PowerShell
# cmdlets accept `www\pkg` on Linux, but a native `--out-dir www\pkg` would create
# a literal backslash filename, so build every bundle path with Join-Path.
$pkgDir = Join-Path $root (Join-Path 'www' 'pkg')
$a11yPkgDir = Join-Path $root (Join-Path 'www' 'pkg-a11y')
$editablePkgDir = Join-Path $root (Join-Path 'www' 'pkg-a11y-editable')
$shapingPkgDir = Join-Path $root (Join-Path 'www' 'pkg-shaping')
$webglPkgDir = Join-Path $root (Join-Path 'www' 'pkg-webgl')

if ($Profile -eq 'release' -and $DevTools) {
    throw "不能用 -Profile release 搭配 -DevTools：调试导出只能存在于 dev/测试构建中。"
}

# 2026-12-26 实测值（Rust 1.92 / opt-level=z / LTO=fat / codegen-units=1 /
# 去除 name+producers 段）与约 15-20% 回归余量。0.16 相比 0.15 的代码与
# feature 面增长已通过 LTO 部分收敛；预算按当前实测基线重新设定，不删除门禁。
$releaseSizeBudgets = [ordered]@{
    'www/pkg'        = 1.75 * 1MB
    'www/pkg-a11y'   = 2.1 * 1MB
    'www/pkg-shaping' = 2.5 * 1MB
    'www/pkg-webgl'  = 1.9 * 1MB
}

# Browser bundles compete on download size, not native release throughput.
# Keep native release at its default optimization while making every wasm
# release build size-oriented. An explicit caller override still wins.
if ([string]::IsNullOrWhiteSpace($env:CARGO_PROFILE_RELEASE_OPT_LEVEL)) {
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = 'z'
}
if ([string]::IsNullOrWhiteSpace($env:CARGO_PROFILE_RELEASE_LTO)) {
    $env:CARGO_PROFILE_RELEASE_LTO = 'fat'
}
if ([string]::IsNullOrWhiteSpace($env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS)) {
    $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
}

$cargoOffline = if ($Online -or $env:Y901_ONLINE -eq '1') { @() } else { @('--offline') }
$cargoTargetDir = if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    Join-Path $root 'target'
} else {
    [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
}

# ---- wasm-bindgen CLI ----
. (Join-Path $PSScriptRoot 'wasm-bindgen-resolver.ps1')
$bindgenSelection = Resolve-WorkspaceWasmBindgen -Root $root -ExplicitPath $env:WASM_BINDGEN
$bindgen = $bindgenSelection.Path
Write-Output ("wasm-bindgen: $bindgen (version $($bindgenSelection.Version), " +
    "workspace lock $($bindgenSelection.ExpectedVersion))")
# Release bundles drop the wasm `name` section (debug symbol names) and the
# `producers` telemetry section. The name section is ~174 KiB on the WebGL
# bundle and is not needed at runtime; dev builds keep it for readable traps.
$bindgenStripArgs = if ($Profile -eq 'release') {
    @('--remove-name-section', '--remove-producers-section')
} else {
    @()
}

# ---- 1) 编译 shell 的 wasm32 cdylib ----
$cargoArgs = @('build', '-p', 'y901-shell', '--target', 'wasm32-unknown-unknown') + $cargoOffline
if ($Profile -eq 'release') { $cargoArgs += '--release' }
if ($DevTools) { $cargoArgs += @('--features', 'devtools') }
Write-Output "==> cargo $($cargoArgs -join ' ')"
# cargo 把进度写到 stderr；`$ErrorActionPreference='Stop'` 会把它当成终止错误 ——
# 这条坑本仓库已踩过多次，所以这里临时放宽再看退出码。
$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
& cargo @cargoArgs 2>&1 | Select-Object -Last 6
$cargoCode = $LASTEXITCODE
$ErrorActionPreference = $prevEap
if ($cargoCode -ne 0) { throw "cargo build 失败（exit $cargoCode）" }

$wasmProfile = if ($Profile -eq 'release') {
    'release'
} else {
    'debug'
}
$wasm = Join-Path $cargoTargetDir (Join-Path 'wasm32-unknown-unknown' (Join-Path $wasmProfile 'y901_shell.wasm'))
if (-not (Test-Path $wasm)) { throw "找不到产物 $wasm" }

# ---- 2) wasm-bindgen 生成 pkg ----
Write-Output "==> wasm-bindgen $wasm -> www\pkg"
$ErrorActionPreference = 'Continue'
& $bindgen $wasm --target web --out-dir $pkgDir @bindgenStripArgs 2>&1 | Select-Object -Last 3
$bindgenCode = $LASTEXITCODE
$ErrorActionPreference = $prevEap
if ($bindgenCode -ne 0) { throw "wasm-bindgen 失败（exit $bindgenCode）" }

# ---- 3) 校验入口确实导出 ----
function Assert-WebExports {
    param(
        [string]$Dts,
        [string]$Label,
        [string[]]$Required
    )
    foreach ($fn in $Required) {
        if ($Dts -notmatch [regex]::Escape("export function $fn")) {
            throw "$Label 缺少入口导出：$fn（见 $Label\y901_shell.d.ts）"
        }
    }
}

function Assert-DevToolsExports {
    param(
        [string]$Dts,
        [string]$Label,
        [string[]]$Required
    )
    Assert-WebExports -Dts $Dts -Label $Label -Required $Required
}

function Assert-NoDevToolsExports {
    param(
        [string]$Dts,
        [string]$Label,
        [string[]]$Forbidden
    )
    foreach ($fn in $Forbidden) {
        if ($Dts -match [regex]::Escape("export function $fn")) {
            throw "$Label 是生产包，却导出了调试入口：$fn"
        }
    }
}

$requiredCoreExports = @(
    'y901_start',
    'y901_start_on',
    'y901_start_ticks',
    'y901_start_textarea',
    'y901_font_loaded',
    'y901_font_loaded_for',
    'y901_font_fallback_loaded',
    'y901_font_fallback_loaded_for',
    'y901_dispose',
    'y901_dispose_instance',
    'y901_set_fullscreen_for',
    'y901_fullscreen_probe_for'
)
$requiredDevToolsExports = @(
    'y901_renderer_probe',
    'y901_renderer_probe_for',
    'y901_event_probe',
    'y901_event_probe_for',
    'y901_tree_probe',
    'y901_tree_probe_for',
    'y901_tree_action_for',
    'y901_debug_runtimes',
    'y901_debug_set_enabled',
    'y901_debug_set_enabled_for',
    'y901_debug_set_action_trace_enabled',
    'y901_debug_set_action_trace_enabled_for',
    'y901_debug_clear_action_trace',
    'y901_debug_clear_action_trace_for',
    'y901_debug_bundle',
    'y901_debug_bundle_for',
    'y901_debug_snapshot',
    'y901_debug_snapshot_for',
    'y901_debug_clear_trace',
    'y901_debug_clear_trace_for',
    'y901_clipboard_probe',
    'y901_text_input_probe',
    'y901_text_input_probe_for',
    'y901_text_area_probe',
    'y901_text_area_probe_for'
)

$dts = Get-Content (Join-Path $pkgDir 'y901_shell.d.ts') -Raw -ErrorAction SilentlyContinue
Assert-WebExports -Dts $dts -Label 'www\pkg' -Required $requiredCoreExports
if ($DevTools) {
    Assert-DevToolsExports -Dts $dts -Label 'www\pkg' -Required $requiredDevToolsExports
} else {
    Assert-NoDevToolsExports -Dts $dts -Label 'www\pkg' -Forbidden $requiredDevToolsExports
}
$size = (Get-Item (Join-Path $pkgDir 'y901_shell_bg.wasm')).Length

if ($A11y) {
    Write-Output '==> cargo build -p y901-shell --features a11y（wasm32）'
    $a11yFeatures = @('a11y')
    if ($DevTools) { $a11yFeatures += 'devtools' }
    $a11yCargoArgs = @(
        'build',
        '-p',
        'y901-shell',
        '--target',
        'wasm32-unknown-unknown',
        '--features',
        ($a11yFeatures -join ',')
    ) + $cargoOffline
    if ($Profile -eq 'release') { $a11yCargoArgs += '--release' }
    $ErrorActionPreference = 'Continue'
    & cargo @a11yCargoArgs 2>&1 | Select-Object -Last 6
    $a11yCargoCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($a11yCargoCode -ne 0) {
        throw "a11y cargo build 失败（exit $a11yCargoCode）"
    }

    Write-Output '==> wasm-bindgen -> www\pkg-a11y'
    $ErrorActionPreference = 'Continue'
    & $bindgen $wasm --target web --out-dir $a11yPkgDir @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $a11yBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($a11yBindgenCode -ne 0) {
        throw "a11y wasm-bindgen 失败（exit $a11yBindgenCode）"
    }

    $a11yDts = Get-Content (Join-Path $a11yPkgDir 'y901_shell.d.ts') -Raw -ErrorAction SilentlyContinue
    $requiredA11yExports = @(
        'y901_start_a11y',
        'y901_start_a11y_form',
        'y901_start_a11y_dock',
        'y901_start_a11y_split',
        'y901_start_a11y_slider',
        'y901_start_a11y_toggles',
        'y901_start_a11y_composite_focus',
        'y901_start_a11y_date_picker'
    )
    foreach ($fn in $requiredA11yExports) {
        if ($a11yDts -notmatch [regex]::Escape("export function $fn")) {
            throw "pkg-a11y 缺少入口导出：$fn（见 www\pkg-a11y\y901_shell.d.ts）"
        }
    }
    Assert-WebExports -Dts $a11yDts -Label 'www\pkg-a11y' -Required $requiredCoreExports
    if ($DevTools) {
        Assert-DevToolsExports -Dts $a11yDts -Label 'www\pkg-a11y' -Required $requiredDevToolsExports
    } else {
        Assert-NoDevToolsExports -Dts $a11yDts -Label 'www\pkg-a11y' -Forbidden $requiredDevToolsExports
    }
    $a11ySize = (Get-Item (Join-Path $a11yPkgDir 'y901_shell_bg.wasm')).Length
}

if ($EditableMirror) {
    Write-Output '==> cargo build -p y901-shell --features web-editable-mirror（wasm32）'
    $editableFeatures = @('web-editable-mirror')
    if ($DevTools) { $editableFeatures += 'devtools' }
    $editableCargoArgs = @(
        'build',
        '-p',
        'y901-shell',
        '--target',
        'wasm32-unknown-unknown',
        '--features',
        ($editableFeatures -join ',')
    ) + $cargoOffline
    if ($Profile -eq 'release') { $editableCargoArgs += '--release' }
    $ErrorActionPreference = 'Continue'
    & cargo @editableCargoArgs 2>&1 | Select-Object -Last 6
    $editableCargoCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($editableCargoCode -ne 0) {
        throw "web-editable-mirror cargo build 失败（exit $editableCargoCode）"
    }

    Write-Output '==> wasm-bindgen -> www\pkg-a11y-editable'
    $ErrorActionPreference = 'Continue'
    & $bindgen $wasm --target web --out-dir $editablePkgDir @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $editableBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($editableBindgenCode -ne 0) {
        throw "web-editable-mirror wasm-bindgen 失败（exit $editableBindgenCode）"
    }

    $editableDts = Get-Content (Join-Path $editablePkgDir 'y901_shell.d.ts') -Raw -ErrorAction SilentlyContinue
    $requiredEditableExports = @(
        'y901_start_a11y_editable',
        'y901_start_a11y_editable_textarea'
    )
    foreach ($fn in $requiredEditableExports) {
        if ($editableDts -notmatch [regex]::Escape("export function $fn")) {
            throw "pkg-a11y-editable 缺少入口导出：$fn（见 www\pkg-a11y-editable\y901_shell.d.ts）"
        }
    }
    Assert-WebExports -Dts $editableDts -Label 'www\pkg-a11y-editable' -Required $requiredCoreExports
    if ($DevTools) {
        Assert-DevToolsExports -Dts $editableDts -Label 'www\pkg-a11y-editable' -Required $requiredDevToolsExports
    } else {
        Assert-NoDevToolsExports -Dts $editableDts -Label 'www\pkg-a11y-editable' -Forbidden $requiredDevToolsExports
    }
    $editableSize = (Get-Item (Join-Path $editablePkgDir 'y901_shell_bg.wasm')).Length
}

if ($Shaping) {
    Write-Output '==> cargo build -p y901-shell --features shaping（wasm32）'
    $shapingFeatures = @('shaping')
    if ($DevTools) { $shapingFeatures += 'devtools' }
    $shapingCargoArgs = @(
        'build',
        '-p',
        'y901-shell',
        '--target',
        'wasm32-unknown-unknown',
        '--features',
        ($shapingFeatures -join ',')
    ) + $cargoOffline
    if ($Profile -eq 'release') { $shapingCargoArgs += '--release' }
    $ErrorActionPreference = 'Continue'
    & cargo @shapingCargoArgs 2>&1 | Select-Object -Last 6
    $shapingCargoCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($shapingCargoCode -ne 0) {
        throw "shaping cargo build 失败（exit $shapingCargoCode）"
    }

    Write-Output '==> wasm-bindgen -> www\pkg-shaping'
    $ErrorActionPreference = 'Continue'
    & $bindgen $wasm --target web --out-dir $shapingPkgDir @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $shapingBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($shapingBindgenCode -ne 0) {
        throw "shaping wasm-bindgen 失败（exit $shapingBindgenCode）"
    }

    $shapingDts = Get-Content (Join-Path $shapingPkgDir 'y901_shell.d.ts') -Raw -ErrorAction SilentlyContinue
    Assert-WebExports -Dts $shapingDts -Label 'www\pkg-shaping' -Required $requiredCoreExports
    if ($DevTools) {
        Assert-DevToolsExports -Dts $shapingDts -Label 'www\pkg-shaping' -Required $requiredDevToolsExports
    } else {
        Assert-NoDevToolsExports -Dts $shapingDts -Label 'www\pkg-shaping' -Forbidden $requiredDevToolsExports
    }
    $shapingSize = (Get-Item (Join-Path $shapingPkgDir 'y901_shell_bg.wasm')).Length
}

if ($WebGl) {
    Write-Output '==> cargo build -p y901-shell --features webgl（wasm32）'
    $webglFeatures = @('webgl')
    if ($DevTools) { $webglFeatures += 'devtools' }
    $webglCargoArgs = @(
        'build',
        '-p',
        'y901-shell',
        '--target',
        'wasm32-unknown-unknown',
        '--features',
        ($webglFeatures -join ',')
    ) + $cargoOffline
    if ($Profile -eq 'release') { $webglCargoArgs += '--release' }
    $ErrorActionPreference = 'Continue'
    & cargo @webglCargoArgs 2>&1 | Select-Object -Last 6
    $webglCargoCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($webglCargoCode -ne 0) {
        throw "webgl cargo build 失败（exit $webglCargoCode）"
    }

    Write-Output '==> wasm-bindgen -> www\pkg-webgl'
    $ErrorActionPreference = 'Continue'
    & $bindgen $wasm --target web --out-dir $webglPkgDir @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $webglBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($webglBindgenCode -ne 0) {
        throw "webgl wasm-bindgen 失败（exit $webglBindgenCode）"
    }

    $webglDts = Get-Content (Join-Path $webglPkgDir 'y901_shell.d.ts') -Raw -ErrorAction SilentlyContinue
    Assert-WebExports -Dts $webglDts -Label 'www\pkg-webgl' -Required $requiredCoreExports
    if ($DevTools) {
        Assert-DevToolsExports -Dts $webglDts -Label 'www\pkg-webgl' -Required $requiredDevToolsExports
    } else {
        Assert-NoDevToolsExports -Dts $webglDts -Label 'www\pkg-webgl' -Forbidden $requiredDevToolsExports
    }
    $webglSize = (Get-Item (Join-Path $webglPkgDir 'y901_shell_bg.wasm')).Length
}

Write-Output ''
Write-Output ("完成：www/pkg 已重建（{0:N0} B wasm，{1}）" -f $size, $Profile)
if ($A11y) {
    Write-Output ("完成：www/pkg-a11y 已重建（{0:N0} B wasm，{1}）" -f $a11ySize, $Profile)
}
if ($EditableMirror) {
    Write-Output ("完成：www/pkg-a11y-editable 已重建（{0:N0} B wasm，{1}）" -f $editableSize, $Profile)
}
if ($Shaping) {
    Write-Output ("完成：www/pkg-shaping 已重建（{0:N0} B wasm，{1}）" -f $shapingSize, $Profile)
}
if ($WebGl) {
    Write-Output ("完成：www/pkg-webgl 已重建（{0:N0} B wasm，{1}）" -f $webglSize, $Profile)
}

$bundleSizes = @("www/pkg=$size")
if ($A11y) { $bundleSizes += "www/pkg-a11y=$a11ySize" }
if ($EditableMirror) { $bundleSizes += "www/pkg-a11y-editable=$editableSize" }
if ($Shaping) { $bundleSizes += "www/pkg-shaping=$shapingSize" }
if ($WebGl) { $bundleSizes += "www/pkg-webgl=$webglSize" }

Write-Output ("[web-build] bundle 大小：{0}" -f ($bundleSizes -join '; '))

if ($Profile -eq 'release') {
    $builtBundles = [ordered]@{ 'www/pkg' = $size }
    if ($A11y) { $builtBundles['www/pkg-a11y'] = $a11ySize }
    if ($Shaping) { $builtBundles['www/pkg-shaping'] = $shapingSize }
    if ($WebGl) { $builtBundles['www/pkg-webgl'] = $webglSize }

    $budgetViolations = @()
    foreach ($bundle in $builtBundles.Keys) {
        if (-not $releaseSizeBudgets.Contains($bundle)) { continue }
        $limit = [int64]$releaseSizeBudgets[$bundle]
        $actual = [int64]$builtBundles[$bundle]
        Write-Output ("[web-build] budget {0}: {1:N0} / {2:N0} B" -f $bundle, $actual, $limit)
        if ($actual -gt $limit) {
            $budgetViolations += ("{0}: {1:N0} B > {2:N0} B" -f $bundle, $actual, $limit)
        }
    }
    if ($EditableMirror) {
        Write-Output '[web-build] NOTE: www/pkg-a11y-editable 为实验性包，不在 release 预算矩阵内'
    }
    if ($budgetViolations.Count -gt 0) {
        throw ("release wasm 体积超预算：{0}" -f ($budgetViolations -join '; '))
    }
    Write-Output '[web-build] release 体积门禁通过'
}
else {
    Write-Output '[web-build] SKIP_RELEASE_BUDGET: dev 构建仅报告大小，不能作为发布证据'
}

Write-Output '页面入口：www/index.html（刷新浏览器即可，注意 index.html 里的 ?v= 缓存参数）'
if ($A11y) {
    Write-Output '无障碍入口：www/a11y-form.html'
}
if ($Shaping) {
    Write-Output 'Shaping 产物：www/pkg-shaping'
}
if ($WebGl) {
    Write-Output 'WebGL 产物：www/pkg-webgl'
}
exit 0
