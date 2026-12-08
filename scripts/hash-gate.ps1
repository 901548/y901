# 基线更新记录（2026-11-18）：
#   0x973F665F7AD17E63 -> 0xF7455CCE7781A864
#   原因：字形四边形**整数像素吸附**（`glyph_top` 行级 baseline 取整 +
#         `snap_glyph_pos` 吸附左上角）。修复"字体发糊"：位图 1:1 贴图、
#         采样器是线性过滤，四边形落在分数像素上时每个像素中心落在纹素内部，
#         相邻纹素被混一次 —— 实测 125% 缩放下 `1` 的竖笔从 `74 143 90`
#         （峰值仅正文色 57%）恢复为整数对齐的清晰笔画。
#         客户区仍为 400x220，变化完全来自字形落点（最多 ±0.5px），可归因；
#         soft 后端本来就是整数贴图，本次只是让 win32 与它对齐。
# 基线更新记录（2026-11-12）：
#   0xDBB308DD1657EF9C -> 0x87DECF871BB90AFF
#   原因：DPI × scale 接入字号。本机窗口 DPI=120（1.25），基准字号 16 → 20，
#         所有默认字号文字变大 25%。**客户区尺寸不变**（400x220），
#         因此变化完全来自文字尺寸，可归因。
# 基线更新记录（2026-11-12，门禁场景扩展）：
#   0xDBB308DD1657EF9C -> 0x39AE41C1697CBFD0
#   原因：门禁场景新增含框架控件的布局段（Flex + TextLabel size 16/18/13 + align::Center），
#         覆盖布局/字号/align 的像素回归。原有 Scene 绘制逐字保留，客户区 400x220 不变。
# 哈希门禁：同会话前后对比（不硬编码任何哈希常量）
#
# 用法：
#   pwsh -File scripts/hash-gate.ps1            # 对比基线；**基线缺失则失败**（exit 3）
#   pwsh -File scripts/hash-gate.ps1 -Update    # 用当前结果覆盖基线（改动了渲染且确认无误后）
#   pwsh -File scripts/hash-gate.ps1 -SelfTest  # 只测解析/判定逻辑，不跑 cargo
#
# 为什么不再硬编码 `0xF38B9C1AB8A877E2`：
#   `font_3c_pixels` 用 `CreateWindowExW(..., options.width, options.height, WS_OVERLAPPEDWINDOW)` 创建窗口，
#   这两个值是**窗口尺寸**（含边框与标题栏），而渲染用的是 `GetClientRect` 得到的**客户区**尺寸。
#   客户区 = 窗口 - 边框 - 标题栏，随 DPI / 主题 / DWM 状态变化：
#     - 项目早期观测到 382x173
#     - 本轮观测到 378x164
#   尺寸变了，哈希必然变。所以哈希只能作为**同一环境下前后对比**的判据，
#   不能作为跨会话的绝对常量。基线文件里同时记录客户区尺寸，尺寸不同就直接说明原因。

param(
    [switch]$Update,
    # 允许'没有 GPU'时跳过（只由 gate.ps1 -SkipGpu 传入；单独跑时默认不允许）。
    [switch]$AllowNoGpu,
    # 只测解析/判定逻辑，不运行 cargo。
    [switch]$SelfTest
)

# cargo 会向 stderr 写进度信息，`Stop` 会把它当成致命错误 → 这里必须放宽。
$ErrorActionPreference = 'Continue'

function Get-HashGateTestStats {
    param([string]$Output)

    $passed = 0
    $failed = 0
    $targets = 0
    foreach ($m in [regex]::Matches($Output, 'test result:\s+\w+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed')) {
        $passed += [int]$m.Groups[1].Value
        $failed += [int]$m.Groups[2].Value
        $targets++
    }
    return [pscustomobject]@{
        Passed  = $passed
        Failed  = $failed
        Targets = $targets
    }
}

function Get-HashGateSkipLine {
    param([string]$Output)

    return (($Output -split "`n") |
        Where-Object { $_ -match '^\s*SKIP\[GPU\]:\s+font_3c_pixels(?:\s+.*)?\s*$' } |
        Select-Object -First 1)
}

function Get-HashGateOutcome {
    param(
        [int]$CargoExitCode,
        [string]$Output,
        [bool]$AllowNoGpu
    )

    $stats = Get-HashGateTestStats -Output $Output
    $skipLine = Get-HashGateSkipLine -Output $Output
    if ($CargoExitCode -ne 0) {
        return [pscustomobject]@{
            Kind     = 'fail'
            Reason   = "cargo exited $CargoExitCode"
            TestStats = $stats
            SkipLine = $skipLine
        }
    }
    if ($stats.Targets -lt 1 -or $stats.Passed -lt 1) {
        return [pscustomobject]@{
            Kind     = 'fail'
            Reason   = "test result contained zero tests (passed=$($stats.Passed), targets=$($stats.Targets))"
            TestStats = $stats
            SkipLine = $skipLine
        }
    }
    if ($stats.Failed -ne 0) {
        return [pscustomobject]@{
            Kind     = 'fail'
            Reason   = "test result contained failures (failed=$($stats.Failed))"
            TestStats = $stats
            SkipLine = $skipLine
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($skipLine)) {
        if (-not $AllowNoGpu) {
            return [pscustomobject]@{
                Kind     = 'fail'
                Reason   = 'exact GPU skip marker requires -AllowNoGpu'
                TestStats = $stats
                SkipLine = $skipLine
            }
        }
        return [pscustomobject]@{
            Kind     = 'skip'
            Reason   = 'exact GPU skip marker'
            TestStats = $stats
            SkipLine = $skipLine
        }
    }
    return [pscustomobject]@{
        Kind     = 'run'
        Reason   = ''
        TestStats = $stats
        SkipLine = ''
    }
}

function Invoke-HashGateSelfTest {
    $normal = "running 2 tests`ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`n"
    $zero = "running 0 tests`ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`n"
    $failed = "running 2 tests`ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out`n"
    $exactSkip = "running 2 tests`ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`nSKIP[GPU]: font_3c_pixels no D3D11 device`n"
    $inexactSkip = "running 1 test`ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`nSKIP[GPU]: other_test no D3D11 device`n"

    $cases = @(
        @{ Name = 'normal run'; Exit = 0; Output = $normal; Allow = $false; Kind = 'run'; Reason = '' },
        @{ Name = 'zero tests'; Exit = 0; Output = $zero; Allow = $false; Kind = 'fail'; Reason = 'zero tests' },
        @{ Name = 'failed test'; Exit = 0; Output = $failed; Allow = $false; Kind = 'fail'; Reason = 'failures' },
        @{ Name = 'cargo failure'; Exit = 1; Output = $normal; Allow = $false; Kind = 'fail'; Reason = 'cargo exited 1' },
        @{ Name = 'exact GPU skip with opt-in'; Exit = 0; Output = $exactSkip; Allow = $true; Kind = 'skip'; Reason = 'exact GPU skip' },
        @{ Name = 'exact GPU skip without opt-in'; Exit = 0; Output = $exactSkip; Allow = $false; Kind = 'fail'; Reason = 'requires -AllowNoGpu' },
        @{ Name = 'cargo failure cannot be hidden by exact skip'; Exit = 1; Output = $exactSkip; Allow = $true; Kind = 'fail'; Reason = 'cargo exited 1' },
        @{ Name = 'inexact skip is not recognized'; Exit = 0; Output = $inexactSkip; Allow = $true; Kind = 'run'; Reason = '' }
    )

    $failures = 0
    foreach ($case in $cases) {
        $outcome = Get-HashGateOutcome -CargoExitCode $case.Exit -Output $case.Output -AllowNoGpu:$case.Allow
        $ok = ($outcome.Kind -eq $case.Kind)
        if ($case.Reason -and $outcome.Reason -notmatch [regex]::Escape($case.Reason)) { $ok = $false }
        if ($ok) {
            Write-Host "[hash-gate] self-test ok: $($case.Name)"
        } else {
            Write-Host "[hash-gate] self-test FAIL: $($case.Name) kind=$($outcome.Kind) reason=$($outcome.Reason)"
            $failures++
        }
    }
    $stats = Get-HashGateTestStats -Output $normal
    if ($stats.Passed -ne 2 -or $stats.Failed -ne 0 -or $stats.Targets -ne 1) {
        Write-Host "[hash-gate] self-test FAIL: test result parser"
        $failures++
    } else {
        Write-Host '[hash-gate] self-test ok: test result parser'
    }
    if ($failures -gt 0) {
        throw "$failures hash-gate self-test case(s) failed"
    }
}

if ($SelfTest) {
    try {
        Invoke-HashGateSelfTest
        exit 0
    } catch {
        Write-Host "[hash-gate] SELF-TEST: FAIL ($($_.Exception.Message))"
        exit 1
    }
}

$root = Split-Path -Parent $PSScriptRoot
# 离线/在线：CI 上必须联网（`$env:Y901_ONLINE=1` 由 scripts/gate.ps1 -Online 设置），
# 本机默认离线（依赖已在缓存里，避免每次跑都摸网络）。
if ($env:Y901_ONLINE -eq '1') { $script:cargoOffline = @() } else { $script:cargoOffline = @('--offline') }
# 基线**必须入库**（`target/` 被 gitignore），否则换一个 checkout 就“没有基线”而静默通过。
$baseline = Join-Path $root 'docs\evidence\hash-baseline.txt'

Write-Host '[hash-gate] 运行 font_3c_pixels ...'
# **固定 DPI 缩放 = 1.0**：门禁只应报渲染回归，不应因显示器 DPI 不同而变。
# 字号自 75af5b1 起乘 DPI 缩放，而该场景画的就是文字 —— 不固定就不可复现。
$env:Y901_TEST_DPI_SCALE = '1.0'
$hashArgs = @('test', '-p', 'y901-backend-win32', '--test', 'font_3c_pixels') + $cargoOffline + @('--', '--ignored', '--nocapture')
$out = & cargo @hashArgs 2>&1 | Out-String
$cargoCode = $LASTEXITCODE
$outcome = Get-HashGateOutcome -CargoExitCode $cargoCode -Output $out -AllowNoGpu:$AllowNoGpu
Write-Host ("[hash-gate] cargo/test：passed={0} failed={1} targets={2}" -f
    $outcome.TestStats.Passed, $outcome.TestStats.Failed, $outcome.TestStats.Targets)
if ($outcome.Kind -eq 'fail') {
    Write-Host "[hash-gate] 失败：$($outcome.Reason)"
    Write-Host $out
    exit 1
}
if ($outcome.Kind -eq 'skip') {
    Write-Host "[hash-gate] SKIP：$($outcome.SkipLine.Trim())（无 GPU，本轮**没有**校验像素哈希；cargo/tests 已通过）"
    exit 0
}

# **只匹配 ASCII 锚点**：Rust 测试输出是 UTF-8，而 Windows PowerShell 5.1 在
# 中文系统上会按 GBK 解码原生进程输出。此前用 "FNV 哈希 = …" / "场景 …" 解析，
# 中文被解码坏后门禁误报"未找到哈希/尺寸"（实际哈希完全一致）。
# `FNV` 与 `[3c]` 都是稳定的 ASCII 前缀，跨代码页不会变形。
$hashLine = ($out -split "`n" | Where-Object { $_ -match 'FNV[^\r\n]*?(0x[0-9A-Fa-f]+)' } | Select-Object -First 1)
$sceneLine = ($out -split "`n" | Where-Object { $_ -match '\[3c\][^\r\n]*?(\d+)x(\d+)' } | Select-Object -First 1)

if (-not $hashLine -or -not $sceneLine) {
    Write-Host '[hash-gate] 失败：cargo/test 已通过，但未从输出中解析到哈希/尺寸（或 GPU skip 标记不精确）'
    Write-Host $out
    exit 1
}

$null = $hashLine -match 'FNV[^\r\n]*?(0x[0-9A-Fa-f]+)'
$hash = $Matches[1]
$null = $sceneLine -match '\[3c\][^\r\n]*?(\d+)x(\d+)'
$size = "$($Matches[1])x$($Matches[2])"
$current = "hash=$hash size=$size"

Write-Host "[hash-gate] 当前：$current"

if ($Update) {
    Set-Content -Path $baseline -Value $current -Encoding utf8
    Write-Host "[hash-gate] 已记录基线：$baseline"
    exit 0
}

if (-not (Test-Path $baseline)) {
    Write-Host "[hash-gate] 失败：基线缺失（$baseline）"
    Write-Host "               请用 -Update 创建，并把文件提交入库。"
    exit 3
}

$stored = (Get-Content -Path $baseline -Raw).Trim()
$storedHash = ($stored -split ' ' | Where-Object { $_ -like 'hash=*' }) -replace '^hash=', ''
$storedSize = ($stored -split ' ' | Where-Object { $_ -like 'size=*' }) -replace '^size=', ''

if ($storedHash -eq $hash) {
    # **基线里记录尺寸也必须核对**（2026-11-30 实测抓到的漏洞）：
    # 旧实现只看哈希就 exit 0，于是把基线改成 `size=999x999`（哈希不动）依然 PASS ——
    # 文件里那句 `size=` 变成了"写了但没人验"的装饰。
    # 现在尺寸不一致就报 2（"可解释的差异"），提示用 -Update 刷新，保持基线与事实一致。
    if ($storedSize -ne $size) {
        Write-Host "[hash-gate] 不通过：哈希一致，但基线记录的客户区尺寸（$storedSize）与当前（$size）不符。"
        Write-Host '              说明基线文件过期（或被人只改了哈希没改尺寸）。用 -Update 刷新基线。'
        exit 2
    }
    Write-Host "[hash-gate] 通过：哈希与基线一致（$hash，客户区 $size）"
    exit 0
}

if ($storedSize -ne $size) {
    Write-Host "[hash-gate] 不通过但**可解释**：客户区尺寸变了（$storedSize -> $size）。"
    Write-Host '              窗口尺寸受边框/标题栏影响，尺寸变了哈希必然变；这不是渲染回归。'
    Write-Host '              若确认当前画面正确，用 -Update 刷新基线。'
    exit 2
}

Write-Host "[hash-gate] 不通过：客户区尺寸相同（$size），但哈希变了（$storedHash -> $hash）。"
Write-Host '              这是**渲染回归**，请先排查。'
exit 1
