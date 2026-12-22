# 按依赖顺序把全部 workspace crate 打包校验一遍（**不发布**）。
#
# 为什么需要：crates.io 上的打包要求（所有 path 依赖都要写 version、categories 必须是
# 固定 slug、re-export 只能引用对端**已发布**版本里存在的路径）只有 `cargo package`
# 或 `cargo publish` 才检查。CI 里跑这一条，能在"合并前"而不是"发布时"暴露问题。
#
# 原理：下游 crate 的 `cargo package` 会去 registry 解析内部依赖（首次发布时必然失败），
# 所以用 `--config` 临时给上游打 [patch.crates-io] 指向本地 path，逐个校验打包。
#
# 用法：powershell -NoProfile -File scripts/check-packaging.ps1 [-KeepArtifacts] [-Online] [-WorkDir <dir>]
#   -Online ：不用 `--offline`（CI 上必须加；本机默认离线，依赖已在缓存里时更快）
#   -WorkDir：可选独立打包/验证目录（默认为仓库下 target\pkg-check）；可指向其他磁盘专用 target
# 退出码：0 = 全部可打包；1 = 有 crate 打包失败（逐条打印原因）。
param(
    [switch]$KeepArtifacts,
    [switch]$Online,
    [string]$WorkDir = ''
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host '[pkg] FAIL: cargo not found on PATH'
    Pop-Location
    exit 1
}

# 依赖序：与 scripts/publish-crates.ps1 必须一致。改依赖图时两处一起改。
$order = @(
    'y901-core',
    'y901-ui',
    'y901-render',
    'y901-a11y',
    'y901-widgets',
    'y901-runtime',
    'y901-extras',
    'y901-backend-win32',
    'y901-backend-x11',
    'y901-backend-wayland',
    'y901-backend-web',
    'y901-shell',
    'y901'
)

$tmp = if ([string]::IsNullOrWhiteSpace($WorkDir)) {
    Join-Path $root 'target\pkg-check'
} else {
    [System.IO.Path]::GetFullPath($WorkDir)
}
$tmpExisted = Test-Path -LiteralPath $tmp
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
# `cargo package` runs a verification build for each packaged tarball.  Keep
# that build out of the workspace target: it otherwise writes unhashed rlibs
# into target\debug\deps, and a later example can link a different copy of an
# internal crate than the one used by the workspace.
$previousTargetDir = [Environment]::GetEnvironmentVariable('CARGO_TARGET_DIR', 'Process')
# 本机默认离线（依赖都在缓存里）；`cargo package` 仍需要解析索引，
# 所以没网又没缓存时会失败 —— 那时加 -Online 或先 `cargo fetch`。
if ($Online) { $pkgFlags = @() } else { $pkgFlags = @('--offline') }
$failed = @()
try {
    $env:CARGO_TARGET_DIR = Join-Path $tmp 'target'
    for ($i = 0; $i -lt $order.Count; $i++) {
        $crate = $order[$i]
        # 给"在它之前"的 crate 打 patch（严格说只需它的传递依赖，超集也能用）。
        #
        # **必须写绝对路径**：`--config` 文件里的相对 path 是按**配置文件所在目录**解析的，
        # 而配置文件我们又放在 `target/pkg-check/` 下 —— 写成 `crates/xxx` 会解析成
        # `target/pkg-check/crates/xxx`（不存在），报错是一句很误导人的
        # `failed to load source for dependency 'y901-core'`（看起来像仓库坏了）。
        $repo = $root -replace '\\', '/'
        $lines = @('[patch.crates-io]')
        for ($j = 0; $j -lt $i; $j++) {
            $lines += "$($order[$j]) = { path = `"$repo/crates/$($order[$j])`" }"
        }
        $cfg = Join-Path $tmp "patch-$i.toml"
        [System.IO.File]::WriteAllText($cfg, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))

        # 显式拼参数数组再 splat：PowerShell 5.1 在"混合字面参数 + @变量"时会把
        # `--offline` 拆坏（实测报 `unexpected argument '-'`）。
        # Do not use --no-verify: cargo package must compile the packaged
        # tarball so broken re-exports/features fail here, not after publish.
        $cargoArgs = @('package', '-p', $crate, '--allow-dirty', '--config', $cfg) + $pkgFlags
        $out = & cargo @cargoArgs 2>&1 | Out-String
        if ($LASTEXITCODE -eq 0) {
            # 包体可能以 KiB/MiB 为单位；只匹配 KiB 会让大包统计列静默变成空白。
            $m = [regex]::Match($out, 'Packaged (\d+) files, ([\d.]+)(KiB|MiB|GiB) \(([\d.]+)(KiB|MiB|GiB) compressed\)')
            if ($m.Success) {
                Write-Host ("[pkg] ok   {0,-20} files={1,-4} {2}{3} (compressed {4}{5})" -f `
                    $crate, $m.Groups[1].Value, $m.Groups[2].Value, $m.Groups[3].Value,
                    $m.Groups[4].Value, $m.Groups[5].Value)
            } else {
                Write-Host ("[pkg] ok   {0,-20} stats unavailable（cargo 输出格式未识别）" -f $crate)
            }
        }
        else {
            Write-Host "[pkg] FAIL $crate"
            ($out -split "`n" | Where-Object { $_ -match 'error|Caused|no matching|categories|version requirement' } |
                Select-Object -First 6) | ForEach-Object { Write-Host "       $($_.Trim())" }
            $failed += $crate
        }
    }
}
finally {
    if ([string]::IsNullOrEmpty($previousTargetDir)) {
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    }
    else {
        $env:CARGO_TARGET_DIR = $previousTargetDir
    }
    if (-not $KeepArtifacts -and (-not $tmpExisted -or [string]::IsNullOrWhiteSpace($WorkDir))) {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }
    Pop-Location
}

Write-Host ''
if ($failed.Count -gt 0) {
    Write-Host "[pkg] $($failed.Count)/$($order.Count) 个 crate 打包失败：$($failed -join ', ')"
    exit 1
}
Write-Host "[pkg] 全部 $($order.Count) 个 crate 均可打包"
exit 0
