# 按依赖顺序把 workspace 里的 y901-* crate 发到 crates.io。
#
# 为什么必须按顺序：cargo 在打包/发布时会去 registry 解析**包括 path 依赖在内**的
# 全部依赖（连 dev-dependencies 也是）。所以"被依赖的先发"是硬约束；发 ui 之前
# core 必须已经在 crates.io 上。乱序的典型报错是：
#   no matching package named `y901-core` found / location searched: crates.io index
#
# 用法：
#   powershell -NoProfile -File scripts/publish-crates.ps1 -DryRun      # 只演练
#   powershell -NoProfile -File scripts/publish-crates.ps1              # 真发
#   powershell -NoProfile -File scripts/publish-crates.ps1 -Only y901-core
#   powershell -NoProfile -File scripts/publish-crates.ps1 -Proxy http://127.0.0.1:7897
#
# 前置：先 `cargo login`（token 写进 ~/.cargo/credentials.toml），或设 CARGO_REGISTRY_TOKEN。
param(
    [string]$TargetVersion = '',
    [switch]$DryRun,
    [switch]$SkipChecks,
    [switch]$SkipSleep,
    [int]$SleepSeconds = 45,
    [string]$Only = '',
    [string]$Proxy = ''
)
$ErrorActionPreference = 'Continue'
$scriptRoot = $PSScriptRoot
$root = Split-Path -Parent $scriptRoot
Push-Location $root

# 依赖序：先发被依赖的。改动依赖图时**同步改这里**，否则一定在首次发布时踩坑。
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
    # **单一入口**：依赖上面全部 crate，必须最后发（用户只需要依赖它）。
    'y901'
)

function Get-Version {
    $t = [System.IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
    $m = [regex]::Match($t, '(?ms)\[workspace\.package\](.*?)(?:^\[|\z)')
    return [regex]::Match($m.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"').Groups[1].Value
}

function Get-PublishedVersionInfo([string]$crate, [string]$targetVersion) {
    $ua = 'y901-publish-script (github.com/901548/y901)'
    try {
        $resp = Invoke-RestMethod -Uri "https://crates.io/api/v1/crates/$crate" -Headers @{ 'User-Agent' = $ua } -TimeoutSec 20
        $versions = @($resp.versions)
        $matching = @($versions | Where-Object { $_.num -eq $targetVersion })
        return [pscustomobject]@{
            MaxVersion     = [string]$resp.crate.max_version
            TargetPublished = ($matching.Count -gt 0)
            TargetYanked    = (@($matching | Where-Object { $_.yanked }).Count -gt 0)
        }
    }
    catch {
        $status = 0
        if ($_.Exception.Response) { $status = [int]$_.Exception.Response.StatusCode }
        if ($status -eq 404) {
            return [pscustomobject]@{
                MaxVersion      = ''
                TargetPublished = $false
                TargetYanked    = $false
            }
        }
        throw "查询 crates.io $crate 版本失败（HTTP $status）：$($_.Exception.Message)"
    }
}

function Test-AnnotatedTagAtHead {
    param(
        [string]$TagType,
        [string]$TagCommit,
        [string]$HeadCommit
    )
    if ($TagType.Trim() -ne 'tag') {
        return [pscustomobject]@{ Ok = $false; Reason = '必须使用 annotated tag（tag object），不能是 lightweight tag' }
    }
    if ([string]::IsNullOrWhiteSpace($TagCommit) -or [string]::IsNullOrWhiteSpace($HeadCommit) -or $TagCommit.Trim() -ne $HeadCommit.Trim()) {
        return [pscustomobject]@{ Ok = $false; Reason = "tag 未指向当前 HEAD（tag=$TagCommit head=$HeadCommit）" }
    }
    return [pscustomobject]@{ Ok = $true; Reason = '' }
}

function Get-PublicationDecision {
    param(
        [bool]$Published,
        [bool]$Yanked
    )
    if ($Yanked) {
        return [pscustomobject]@{
            Action = 'FAIL'
            Reason = 'target version is already published and yanked; refusing to continue'
        }
    }
    if ($Published) {
        return [pscustomobject]@{
            Action = 'SKIP'
            Reason = 'target version is already published and not yanked'
        }
    }
    return [pscustomobject]@{
        Action = 'PUBLISH'
        Reason = 'target version is absent from crates.io'
    }
}

function Invoke-FrameworkCheck {
    param(
        [string]$Label,
        [scriptblock]$Check
    )
    Write-Host "[publish] $Label ..."
    & $Check
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[publish] FAIL: $Label（exit $LASTEXITCODE），拒绝发布"
        exit 1
    }
}

$version = Get-Version
if ($TargetVersion -and $TargetVersion -ne $version) {
    Write-Host "[publish] FAIL: 请求发布 $TargetVersion，但 workspace 实际为 $version；拒绝发布"
    exit 1
}
if ($version -notmatch '^\d+\.\d+\.\d+$') {
    Write-Host "[publish] FAIL: workspace version 非稳定 SemVer：$version"
    exit 1
}
if ($Only -and $order -notcontains $Only) {
    Write-Host "[publish] FAIL: -Only '$Only' 不在发布顺序中"
    exit 1
}
Write-Host "[publish] workspace version = $version；模式 = $(if ($DryRun) { 'DRY-RUN' } else { '真发' })"
if ($Proxy) {
    $env:HTTPS_PROXY = $Proxy
    $env:HTTP_PROXY = $Proxy
    Write-Host "[publish] 代理 = $Proxy"
}

if ($SkipChecks -and -not $DryRun) {
    Write-Host '[publish] FAIL: 真发布禁止 -SkipChecks；该开关只能用于 -DryRun 演练'
    exit 1
}

if (-not $DryRun) {
    $tag = "v$version"
    $headCommit = ((& git rev-parse HEAD 2>$null) -join '').Trim()
    $tagType = ((& git cat-file -t $tag 2>$null) -join '').Trim()
    $tagCommit = ((& git rev-parse "$tag^{commit}" 2>$null) -join '').Trim()
    $tagVerdict = Test-AnnotatedTagAtHead -TagType $tagType -TagCommit $tagCommit -HeadCommit $headCommit
    if (-not $tagVerdict.Ok) {
        Write-Host "[publish] FAIL: HEAD 必须指向 annotated tag $tag；$($tagVerdict.Reason)"
        Write-Host '[publish] 真发布不接受未打 annotated tag 的提交；DryRun 不受此限制。'
        exit 1
    }
}

if (-not $SkipChecks -and -not $DryRun) {
    # 发布内容必须与提交一致：脏工作区会被 cargo 自己拒绝，这里先给个更好懂的提示。
    $dirty = git status --porcelain
    if ($dirty) {
        Write-Host "[publish] FAIL: 工作区不干净，先提交（cargo publish 也会拒绝）："
        Write-Host $dirty
        exit 1
    }
    Write-Host '[publish] 运行 framework-only release checks…'
    Invoke-FrameworkCheck '版本一致性' {
        & powershell -NoProfile -File (Join-Path $scriptRoot 'check-version-consistency.ps1')
    }
    Invoke-FrameworkCheck '架构依赖白名单' {
        & powershell -NoProfile -File (Join-Path $scriptRoot 'check-architecture.ps1')
    }
    Invoke-FrameworkCheck '文档链接' {
        & powershell -NoProfile -File (Join-Path $scriptRoot 'check-doc-links.ps1')
    }
    Invoke-FrameworkCheck 'cargo fmt' {
        & cargo fmt --all -- --check
    }
    Invoke-FrameworkCheck 'cargo check' {
        & cargo check --workspace --all-targets
    }
    Invoke-FrameworkCheck 'cargo clippy' {
        & cargo clippy --workspace --all-targets -- -D warnings
    }
    Invoke-FrameworkCheck '零 C 依赖守卫' {
        & cargo test -p y901-shell --test no_c_deps
    }
    Invoke-FrameworkCheck 'wasm32 全目标' {
        & cargo check --workspace --all-targets --target wasm32-unknown-unknown
    }
    Invoke-FrameworkCheck '打包清单' {
        & powershell -NoProfile -File (Join-Path $scriptRoot 'check-packaging.ps1') -Online
    }
}

$failed = $false
foreach ($c in $order) {
    if ($Only -and $c -ne $Only) { continue }
    $published = Get-PublishedVersionInfo -crate $c -targetVersion $version
    $decision = Get-PublicationDecision -Published ([bool]$published.TargetPublished) -Yanked ([bool]$published.TargetYanked)
    if ($decision.Action -eq 'FAIL') {
        Write-Host "[publish] FAIL: $c $version 已存在但在 crates.io 被 yank；禁止继续发布（$($decision.Reason)）"
        $failed = $true
        break
    }
    if ($decision.Action -eq 'SKIP') {
        Write-Host "[publish] 跳过 $c：$version 已在 crates.io"
        continue
    }
    Write-Host ""
    Write-Host "=== $c v$version（当前已发布: $(if ($published.MaxVersion) { $published.MaxVersion } else { '<无>' })）==="
    $cargoArgs = @('publish', '--locked', '-p', $c)
    if ($DryRun) { $cargoArgs += '--dry-run' }
    $out = & cargo @cargoArgs 2>&1 | Out-String
    $code = $LASTEXITCODE
    if ($code -ne 0) {
        Write-Host $out
        if ($out -match 'no matching package named') {
            Write-Host "[publish] 失败原因：上游 crate 还没发（或索引未生效）。按顺序发上游，再等一会儿重试。"
        }
        if ($out -match 'already uploaded|already exists') {
            Write-Host "[publish] 失败原因：这个版本号已被占用 —— 升版本，不要重试同一版本。"
        }
        $failed = $true
        break
    }
    Write-Host ($out -split "`n" | Where-Object { $_ -match 'Uploaded|Uploading|Packaged|warning' } | Select-Object -Last 4 | Out-String)
    if (-not $DryRun -and -not $SkipSleep -and $c -ne $order[-1]) {
        Write-Host "[publish] 等 $SleepSeconds 秒让索引生效…"
        Start-Sleep -Seconds $SleepSeconds
    }
}

Write-Host ""
if ($failed) { Write-Host 'PUBLISH: FAILED（见上）'; exit 1 }
if ($DryRun) {
    Write-Host 'PUBLISH: DRY-RUN OK（真发请去掉 -DryRun；首次发布时下游 crate 的 dry-run 会因上游未发布而失败，属正常）'
} else {
    Write-Host "PUBLISH: OK（$version）"
}
exit 0
