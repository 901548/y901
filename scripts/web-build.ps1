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

  体积门禁：只有 `-Profile release` 执行 release bundle hard budget。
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
    # dev 仅用于本地调试，不执行 release bundle hard budget；
    # release 是发布/CI 路径，必须通过 check-wasm-budgets.ps1。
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

# Browser bundles compete on download size, not native release throughput.
# Keep native release at its default optimization while making every wasm
# release build size-oriented. An explicit caller override still wins.
if ([string]::IsNullOrWhiteSpace($env:CARGO_PROFILE_RELEASE_OPT_LEVEL)) {
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = 'z'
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
# 这条坑本仓库已踩过多次（见 scripts/gate.ps1 顶部注释），所以这里临时放宽再看退出码。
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
$wasm = Join-Path $cargoTargetDir "wasm32-unknown-unknown\$wasmProfile\y901_shell.wasm"
if (-not (Test-Path $wasm)) { throw "找不到产物 $wasm" }

# ---- 2) wasm-bindgen 生成 pkg ----
Write-Output "==> wasm-bindgen $wasm -> www\pkg"
$ErrorActionPreference = 'Continue'
& $bindgen $wasm --target web --out-dir www\pkg @bindgenStripArgs 2>&1 | Select-Object -Last 3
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

$dts = Get-Content www\pkg\y901_shell.d.ts -Raw -ErrorAction SilentlyContinue
Assert-WebExports -Dts $dts -Label 'www\pkg' -Required $requiredCoreExports
if ($DevTools) {
    Assert-DevToolsExports -Dts $dts -Label 'www\pkg' -Required $requiredDevToolsExports
} else {
    Assert-NoDevToolsExports -Dts $dts -Label 'www\pkg' -Forbidden $requiredDevToolsExports
}
$size = (Get-Item www\pkg\y901_shell_bg.wasm).Length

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
    & $bindgen $wasm --target web --out-dir www\pkg-a11y @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $a11yBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($a11yBindgenCode -ne 0) {
        throw "a11y wasm-bindgen 失败（exit $a11yBindgenCode）"
    }

    $a11yDts = Get-Content www\pkg-a11y\y901_shell.d.ts -Raw -ErrorAction SilentlyContinue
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
    $a11ySize = (Get-Item www\pkg-a11y\y901_shell_bg.wasm).Length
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
    & $bindgen $wasm --target web --out-dir www\pkg-a11y-editable @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $editableBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($editableBindgenCode -ne 0) {
        throw "web-editable-mirror wasm-bindgen 失败（exit $editableBindgenCode）"
    }

    $editableDts = Get-Content www\pkg-a11y-editable\y901_shell.d.ts -Raw -ErrorAction SilentlyContinue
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
    $editableSize = (Get-Item www\pkg-a11y-editable\y901_shell_bg.wasm).Length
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
    & $bindgen $wasm --target web --out-dir www\pkg-shaping @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $shapingBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($shapingBindgenCode -ne 0) {
        throw "shaping wasm-bindgen 失败（exit $shapingBindgenCode）"
    }

    $shapingDts = Get-Content www\pkg-shaping\y901_shell.d.ts -Raw -ErrorAction SilentlyContinue
    Assert-WebExports -Dts $shapingDts -Label 'www\pkg-shaping' -Required $requiredCoreExports
    if ($DevTools) {
        Assert-DevToolsExports -Dts $shapingDts -Label 'www\pkg-shaping' -Required $requiredDevToolsExports
    } else {
        Assert-NoDevToolsExports -Dts $shapingDts -Label 'www\pkg-shaping' -Forbidden $requiredDevToolsExports
    }
    $shapingSize = (Get-Item www\pkg-shaping\y901_shell_bg.wasm).Length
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
    & $bindgen $wasm --target web --out-dir www\pkg-webgl @bindgenStripArgs 2>&1 | Select-Object -Last 3
    $webglBindgenCode = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($webglBindgenCode -ne 0) {
        throw "webgl wasm-bindgen 失败（exit $webglBindgenCode）"
    }

    $webglDts = Get-Content www\pkg-webgl\y901_shell.d.ts -Raw -ErrorAction SilentlyContinue
    Assert-WebExports -Dts $webglDts -Label 'www\pkg-webgl' -Required $requiredCoreExports
    if ($DevTools) {
        Assert-DevToolsExports -Dts $webglDts -Label 'www\pkg-webgl' -Required $requiredDevToolsExports
    } else {
        Assert-NoDevToolsExports -Dts $webglDts -Label 'www\pkg-webgl' -Forbidden $requiredDevToolsExports
    }
    $webglSize = (Get-Item www\pkg-webgl\y901_shell_bg.wasm).Length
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

if ($Profile -eq 'release') {
    if ($DevTools) {
        Write-Output '[web-build] WARNING: -DevTools 构建包含 Web 调试导出，不能作为发布产物。'
        Write-Output ("[web-build] SKIP_RELEASE_BUDGET: devtools release build；{0}" -f ($bundleSizes -join '; '))
        Write-Output '[web-build] 发布时必须去掉 -DevTools；默认生产包会断言不存在 renderer/event/tree/debug 探针。'
    } else {
        $requiredBundles = @('default')
        if ($A11y) { $requiredBundles += 'a11y' }
        if ($Shaping) { $requiredBundles += 'shaping' }
        if ($WebGl) { $requiredBundles += 'webgl' }
        $budgetRunner = if (Get-Command pwsh -ErrorAction SilentlyContinue) { 'pwsh' } else { 'powershell' }
        # Passing a PowerShell array to `pwsh -File` does not bind all elements to a
        # [string[]] parameter: the second element becomes a positional argument (and
        # was previously mistaken for -Root). Join once; the budget script splits commas.
        & $budgetRunner -NoProfile -File (Join-Path $PSScriptRoot 'check-wasm-budgets.ps1') -RequiredBundle ($requiredBundles -join ',')
        if ($LASTEXITCODE -ne 0) {
            throw "release wasm bundle budget failed (exit $LASTEXITCODE)"
        }
        Write-Output ("完成：release wasm budget 检查通过（{0}）" -f ($requiredBundles -join ', '))
    }
} else {
    Write-Output '[web-build] WARNING: dev profile 仅供本地调试，release bundle hard budget 未执行。'
    Write-Output ("[web-build] SKIP_RELEASE_BUDGET: {0}；release 预算见 docs/evidence/wasm-size-budget.txt。" -f ($bundleSizes -join '; '))
    Write-Output '[web-build] 发布/CI 必须使用 -Profile release；届时默认及启用的 A11y/Shaping/WebGL bundle 都会硬门禁。'
}
Write-Output '页面入口：www/index.html（刷新浏览器即可，注意 index.html 里的 ?v= 缓存参数）'
if ($A11y) {
    Write-Output '无障碍入口：www/a11y.html / www/a11y-form.html / www/a11y-dock.html / www/a11y-split.html / www/a11y-slider.html / www/a11y-toggles.html / www/a11y-composite-focus.html / www/a11y-date-picker.html'
}
if ($EditableMirror) {
    Write-Output '可编辑镜像入口：www/a11y-editable.html / www/textarea-editable.html'
}
if ($Shaping) {
    Write-Output 'Shaping 产物：www/pkg-shaping'
}
if ($WebGl) {
    Write-Output 'WebGL 产物：www/pkg-webgl'
}
exit 0
