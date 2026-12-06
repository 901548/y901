# 每个二进制的测试名指纹校验（逐 exe 独立 --list + 超时保护 + 守恒检查）。
#
# 为什么逐 exe：cargo 的进度行在 2>&1 下与测试名交错，按 Running 行分组会静默错分。
# 为什么超时：某些 exe（D3D 相关）在无 GPU 的机器上 `--list` 会**挂起等设备**，
# 整个脚本会无限等待——这是"工具撒谎"的又一种形态：看起来像没输出。
param([switch]$Update)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$inv = Join-Path $root 'docs\evidence\test-inventory.txt'
# 离线/在线：CI 上必须联网（`$env:Y901_ONLINE=1` 由 scripts/gate.ps1 -Online 设置），
# 本机默认离线（依赖已在缓存里，避免每次跑都摸网络）。
if ($env:Y901_ONLINE -eq '1') { $script:cargoOffline = @() } else { $script:cargoOffline = @('--offline') }

function Find-UnlistedInventoryBins {
    param(
        [string[]]$InventoryBins,
        [string[]]$ObservedBins
    )
    $known = @{}
    foreach ($bin in $InventoryBins) {
        if ($bin) { $known[$bin] = $true }
    }
    return @($ObservedBins | Where-Object { $_ -and -not $known.ContainsKey($_) })
}

$script:listFailures = 0

function Invoke-ListWithTimeout {
    param([string]$exePath, [int]$timeoutSec = 10)
    # 使用 .NET Process + 异步读取，避免管道缓冲区写满死锁，也避免
    # Windows PowerShell 5.1 的 Start-Process 在重定向时把 ExitCode 读成空值。
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exePath
    $psi.Arguments = '--list'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    try {
        [void]$proc.Start()
        $outTask = $proc.StandardOutput.ReadToEndAsync()
        $errTask = $proc.StandardError.ReadToEndAsync()
        if (-not $proc.WaitForExit($timeoutSec * 1000)) {
            try { $proc.Kill() } catch {}
            Write-Host "[inv] TIMEOUT: $(Split-Path $exePath -Leaf) did not respond within ${timeoutSec}s"
            return $null
        }
        $proc.WaitForExit()
        $stdout = $outTask.Result
        $stderr = $errTask.Result
        if ($proc.ExitCode -ne 0) {
            $detail = if ($stderr) { " ($(($stderr -split "`n")[0].Trim()))" } else { '' }
            Write-Host "[inv] FAIL: $(Split-Path $exePath -Leaf) --list exited $($proc.ExitCode)$detail"
            $script:listFailures++
            return $null
        }
        return $stdout
    } finally {
        $proc.Dispose()
    }
}

# 只取**测试**二进制：`cargo test --no-run` 会把 example 也编出来（hello.exe / y901.exe …），
# 它们不认识 `--list`，会直接运行应用并卡住——这正是上一版“挂起”的真正原因。
# 每条 JSON 一行，只取 `"test":true` 的那些。
$rawArgs = @('test', '--workspace', '--no-run', '--message-format', 'json') + $cargoOffline
$raw = & cargo @rawArgs 2>&1 | Out-String
$cargoCode = $LASTEXITCODE
if ($cargoCode -ne 0) {
    Write-Host "[inv] FAIL: cargo test --workspace --no-run exited $cargoCode; refusing to fingerprint a failed build"
    exit 1
}
$exes = @()
foreach ($line in ($raw -split "`n")) {
    if ($line -notmatch '"executable":"([^"]+)"') { continue }
    $exe = $matches[1]
    # 同一条 JSON 里必须有 test=true 且不是 example/bench 目标
    if ($line -notmatch '"test":true') { continue }
    if ($line -match '"kind":\["example"\]') { continue }
    # bin 目标也会被编成测试 harness，但它启动后会直接运行应用（并卡住）
    if ($line -match '"kind":\["bin"\]') { continue }
    $exes += $exe
}
$exes = $exes | Sort-Object -Unique

$groups = @{}
$total = 0
$timeouts = @()
foreach ($exe in $exes) {
    if (-not (Test-Path $exe)) {
        Write-Host "[inv] FAIL: cargo reported a test executable that does not exist: $exe"
        exit 1
    }
    $out = Invoke-ListWithTimeout $exe
    if ($null -eq $out) { $timeouts += (Split-Path $exe -Leaf); continue }
    $stem = [System.IO.Path]::GetFileNameWithoutExtension($exe)
    $idx = $stem.LastIndexOf('-')
    $bin = if ($idx -gt 0) { $stem.Substring(0, $idx) } else { $stem }
    $names = @()
    foreach ($line in ($out -split "`n")) {
        $t = $line.Trim()
        if ($t -match '^(.+): test$') { $names += $matches[1] }
    }
    if ($names.Count -eq 0) { continue }
    if ($groups.ContainsKey($bin)) { $groups[$bin] += $names } else { $groups[$bin] = $names }
    $total += $names.Count
}
if ($script:listFailures -gt 0) {
    Write-Host "[inv] FAIL: $script:listFailures test binaries exited non-zero for --list"
    exit 1
}
if ($groups.Count -eq 0 -or $total -eq 0) {
    Write-Host "[inv] FAIL: no test binaries/tests were observed; a 0-test workspace is not a pass"
    exit 1
}

function Hash-Names($names) {
    # **必须用 ordinal 排序**：`Sort-Object` 受当前 shell / 区域文化影响，
    # 同一组纯 ASCII 测试名在 Windows PowerShell 5.1 与 PowerShell 7 下可能顺序不同，
    # 哈希随之外壳而异（实测 y901_render 在 gate 里稳定假红）。
    $sorted = [string[]]@($names)
    [Array]::Sort($sorted, [System.StringComparer]::Ordinal)
    $joined = ($sorted -join "`n")
    $sha = [System.Security.Cryptography.SHA256]::Create()
    (($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($joined)) | ForEach-Object { $_.ToString('x2') }) -join '')
}

if ($timeouts.Count -gt 0) {
    Write-Host "[inv] PARSE ERROR: $($timeouts.Count) exe(s) timed out and cannot be fingerprinted:"
    $timeouts | ForEach-Object { Write-Host "  - $_" }
    Write-Host "[inv] (超时不能当成 “0 个测试”，否则会误报“内容变了”)"
    exit 1
}

if ($Update) {
    $lines = @('# Per-binary test fingerprint (Windows platform).',
               '# format: <binary> <count> <sha256 of sorted test names>',
               '# Regenerate: pwsh -File scripts/check-test-inventory.ps1 -Update',
               '')
    $sortedBins = [string[]]@($groups.Keys)
    [Array]::Sort($sortedBins, [System.StringComparer]::Ordinal)
    foreach ($b in $sortedBins) {
        $lines += ("{0} {1} {2}" -f $b, $groups[$b].Count, (Hash-Names $groups[$b]))
    }
    [System.IO.File]::WriteAllText($inv, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "[inv] wrote $($groups.Count) binaries / $total tests to test-inventory.txt"
    exit 0
}

if (-not (Test-Path $inv)) { Write-Host "[inv] FAIL: test-inventory.txt missing"; exit 1 }
$bad = 0
$inventoryBins = @()
foreach ($line in (Get-Content $inv)) {
    if ($line.StartsWith('#') -or $line.Trim() -eq '') { continue }
    $p = $line -split ' '
    $bin = $p[0]; $want = [int]$p[1]; $wantHash = $p[2]
    $inventoryBins += $bin
    if (-not $groups.ContainsKey($bin)) { Write-Host "[inv] FAIL: binary $bin missing"; $bad++; continue }
    $names = $groups[$bin]
    if ($names.Count -ne $want) { Write-Host "[inv] FAIL: ${bin}: expected $want tests, got $($names.Count)"; $bad++; continue }
    if ((Hash-Names $names) -ne $wantHash) { Write-Host "[inv] FAIL: ${bin}: test names changed"; $bad++ }
}
# 清单不能只校验“已有条目”：新增 test target 若没有登记，旧逻辑会完全看不见它。
# 这里反查 observed - inventory，新增 binary（例如 native_popup_stack）会被 fail-closed。
$observedBins = @($groups.Keys)
$unlisted = @(Find-UnlistedInventoryBins -InventoryBins $inventoryBins -ObservedBins $observedBins)
foreach ($bin in $unlisted) {
    Write-Host "[inv] FAIL: binary $bin is observed but missing from test-inventory.txt"
    $bad++
}
$sum = 0
foreach ($k in $groups.Keys) { $sum += $groups[$k].Count }
if ($sum -ne $total) { Write-Host "[inv] PARSE ERROR: grouped $sum but listed $total"; exit 1 }
if ($bad -gt 0) { Write-Host "[inv] $bad mismatch(es) (parse check ok: sum=$sum == listed=$total)"; exit 1 }
Write-Host "[inv] ok: $($groups.Count) binaries match test-inventory.txt (parse check: sum=$sum == listed=$total)"
exit 0
