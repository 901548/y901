<#
.SYNOPSIS
  在 WSL 里跑 Linux 验收（scripts/linux-verify.sh），并把结果落成可归档的证据日志。

.DESCRIPTION
  为什么需要这一层：Windows 的 cargo test 不编译 #[cfg(unix)] 分支，所以 X11 后端的
  真窗口/协议代码在本机根本不会被执行。以前只能等 CI；而本机 WSL 装好了
  cargo + xvfb-run，实测整 crate 166 passed / 0 failed / 3 ignored（--offline 全通）。

  本脚本把"在 WSL 里跑 Linux 验收"固化，并且按 check-release-readiness.ps1 认的命名
  写日志（docs/evidence/cross-platform/linux-verify-<日期>.log），
  这样"发布就绪检查"的 Linux 证据项能真正在本机满足。

  ## 三个必须记住的坑（都踩过）

  1. 必须 xvfb-run -a：直接用 WSLg 的 DISPLAY=:0 会得到不稳定的假失败
     （CreateWindow BadValue；两次分别 15/2、16/1）。
     旧脚本 wsl-x11-count.sh 写的是 DISPLAY=:99，本机已失效 —— 已删除。
  2. WSL 与 Windows 共用 F:\Y901\target：两侧同时 cargo 会抢锁。
     开跑前会检查 Windows 侧是否有 cargo 在跑，有就直接拒绝。
  3. /mnt/f 是 9p：增量编译 3-7s 可接受；-IsolatedTarget 用 WSL 本地目录，
     干净重建更慢但不受 9p 影响。
  4. WSLg 的 Mesa D3D12 在真实 X11/EGL 测试退出时会崩溃（实测会让
     gpu_scene_x11 与 protocol_and_resize 无输出失败）。默认导出
     LIBGL_ALWAYS_SOFTWARE=1 强制 llvmpipe；如需测试 D3D12，可在 Windows
     侧显式设置同名环境变量覆盖。

.PARAMETER Full
  跑完整 workspace（默认只跑 X11 相关 + clippy，快很多）。
  完整跑会重写 docs/evidence/linux-numbers.txt，需要带回提交。

.PARAMETER IsolatedTarget
  在 WSL 本地建 target 目录（不复用 F:\Y901\target）。

.EXAMPLE
  pwsh scripts/wsl-linux-verify.ps1
  pwsh scripts/wsl-linux-verify.ps1 -Full
#>
[CmdletBinding()]
param(
    [switch]$Full,
    [switch]$IsolatedTarget
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# ---------- 前置检查 ----------
$cargoBusy = Get-Process -Name cargo, rustc -ErrorAction SilentlyContinue
if ($cargoBusy) {
    throw 'Windows 侧还有 cargo/rustc 在跑：WSL 与 Windows 共用 target 目录，会抢锁。等它结束再跑。'
}

$wslCheck = & wsl -e bash -lc 'command -v cargo >/dev/null && command -v xvfb-run >/dev/null && echo OK' 2>&1
if (($wslCheck -join '').Trim() -notmatch 'OK') {
    throw 'WSL 里缺 cargo 或 xvfb-run。请先：wsl -e bash -lc "sudo apt install -y xvfb" 并装好 Rust。'
}

$repoWsl = '/mnt/f/Y901'
$probe = & wsl -e bash -lc "test -d $repoWsl && echo OK" 2>&1
if (($probe -join '').Trim() -notmatch 'OK') {
    throw "WSL 里看不到 $repoWsl（盘符挂载不同？改脚本里的 repoWsl）。"
}

# ---------- 组装 bash 载荷 ----------
# 为什么写成文件而不是 wsl -e bash -lc "很长的命令"：
# PowerShell → wsl.exe 的参数解析会吃掉引号（实测命令被截断，只输出 ---）。
# 写成 .sh 再让 wsl 执行，是最不容易出错的形态。
$date = Get-Date -Format 'yyyy-MM-dd'
$logRel = "docs/evidence/cross-platform/linux-verify-$date.log"
# tee 必须在测试开始前创建文件；若直接写进 docs/ 的 tracked 日志，
# linux-verify.sh 统计 WORKTREE_DIRTY 时会把这条日志本身算成修改。
# 因此先写进被 gitignore 的 target/，测试结束后再归档到正式证据路径。
$liveLogRel = 'target/linux-verify-live.log'
$payload = Join-Path $root 'target\wsl-linux-verify.sh'
New-Item -ItemType Directory -Force -Path (Split-Path $payload -Parent) | Out-Null

$skip = if ($Full) { '0' } else { '1' }
$target = if ($IsolatedTarget) { 'export CARGO_TARGET_DIR=/tmp/y901-target' } else { ':' }
$libgl = if ($env:LIBGL_ALWAYS_SOFTWARE) { $env:LIBGL_ALWAYS_SOFTWARE } else { '1' }
$lines = @(
    '#!/bin/bash',
    'set -u',
    "cd $repoWsl || exit 1",
    'export CARGO_FLAGS=--offline',
    "export SKIP_FULL=$skip",
    "export SKIP_SLOW=$skip",
    "export LIBGL_ALWAYS_SOFTWARE=$libgl",
    $target,
    'mkdir -p docs/evidence/cross-platform',
    'mkdir -p target',
    # 日志同时落盘与显示：让"人看到的"和"归档的"是同一份。
    "bash scripts/linux-verify.sh 2>&1 | tee $liveLogRel",
    # PIPESTATUS[0] 是 linux-verify.sh 的退出码（tee 的退出码没有意义）。
    'exit ${PIPESTATUS[0]}'
)
[System.IO.File]::WriteAllText($payload, ($lines -join "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))

# ---------- 跑 ----------
Write-Output "==> WSL: bash scripts/linux-verify.sh（Full=$Full, IsolatedTarget=$IsolatedTarget, LIBGL_ALWAYS_SOFTWARE=$libgl）"
Write-Output "    运行日志先写入 $liveLogRel，结束后归档到 $logRel"
$wslPayload = $repoWsl + '/target/wsl-linux-verify.sh'
& wsl -e bash $wslPayload 2>&1 | ForEach-Object { $_ }
$code = $LASTEXITCODE

# ---------- 汇总 ----------
$liveLogPath = Join-Path $root $liveLogRel
$logPath = Join-Path $root $logRel
if (Test-Path $liveLogPath) {
    Move-Item -LiteralPath $liveLogPath -Destination $logPath -Force
    $log = Get-Content $logPath
    $steps = $log | Where-Object { $_ -match '^EXIT_[A-Z0-9_]+=(\d+)$' }
    $failed = $steps | Where-Object { $_ -notmatch '=0$' }
    Write-Output ''
    Write-Output "==> 步骤结果（$($steps.Count) 步）"
    $steps | ForEach-Object { Write-Output "    $_" }
    if ($failed) {
        Write-Output "[wsl-linux-verify] FAIL: $($failed.Count) 步非 0"
    } else {
        Write-Output '[wsl-linux-verify] 全部步骤 EXIT_0'
    }
    $summary = $log | Select-String -Pattern 'LINUX VERIFY' | Select-Object -Last 1
    if ($summary) { Write-Output ('    ' + $summary.Line.Trim()) }
} else {
    Write-Output "[wsl-linux-verify] 没有产出运行日志：$liveLogRel（说明脚本没跑起来；未覆盖已有证据）"
}

if ($code -ne 0) {
    Write-Output "[wsl-linux-verify] FAIL（exit $code）"
    exit 1
}
Write-Output "[wsl-linux-verify] OK：Linux 验收通过，证据在 $logRel"
if ($Full) {
    Write-Output '[wsl-linux-verify] 提醒：-Full 会重写 docs/evidence/linux-numbers.txt，记得提交。'
}
exit 0
