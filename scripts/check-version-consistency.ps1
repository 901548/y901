# 版本一致性检查：工作区版本 / 各 crate / 内部 path 依赖约束 / Cargo.lock 必须一致。
#
# 为什么要单独一条：v0.2.3 发版时用"全局字符串替换"升版本，把 Cargo.lock 里
# 第三方 crate（termios / unicode-width）的 0.2.2 也改成了 0.2.3，
# checksum 没变 → `cargo check --offline` 直接解析失败。这类错误应当在门禁里立刻可见，
# 而不是等到构建时才炸（而且报错指向依赖图，很难联想到"发版脚本改错了锁文件"）。
#
# 用法：pwsh -File scripts/check-version-consistency.ps1
# 退出码：0 = 一致；1 = 有不一致（逐条打印）。
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$utf8 = New-Object System.Text.UTF8Encoding($false)
$failures = 0
$expectedLockNames = [System.Collections.Generic.List[string]]::new()

function Fail($msg) {
    Write-Host "[version] FAIL: $msg"
    $script:failures++
}

function Test-InternalPathDeps {
    param(
        [string]$Text,
        [string]$Rel
    )

    # 内部 path 依赖用行内表时，version 是发布必需字段；漏写会让
    # `cargo package` 才报错，所以这里直接失败。
    foreach ($dep in [regex]::Matches($Text, '(?m)^\s*(y901(?:-[\w-]+)?)\s*=\s*\{([^}]*)\}')) {
        $name = $dep.Groups[1].Value
        $body = $dep.Groups[2].Value
        if ($body -notmatch '(?m)\bpath\s*=\s*"') { continue }
        $ver = [regex]::Match($body, '(?m)\bversion\s*=\s*"([^"]+)"')
        if (-not $ver.Success) {
            Fail "${Rel}: 内部依赖 $name 是 path 依赖但漏写 version"
        } elseif ($ver.Groups[1].Value -ne $version) {
            Fail "${Rel}: 内部依赖 $name 约束为 $($ver.Groups[1].Value)，应为 $version"
        }
    }

    # 独立依赖表（例如 `[dependencies.y901-shell]`）不能用上面的行内表正则覆盖。
    $tablePattern = '(?ms)^\[(?:target\.[^\]]+\.)?(?:dependencies|dev-dependencies|build-dependencies)\.(y901(?:-[\w-]+)?)\]\s*\r?\n(.*?)(?=^\[|\z)'
    foreach ($dep in [regex]::Matches($Text, $tablePattern)) {
        $name = $dep.Groups[1].Value
        $body = $dep.Groups[2].Value
        if ($body -notmatch '(?m)^\s*path\s*=\s*"') { continue }
        $ver = [regex]::Match($body, '(?m)^\s*version\s*=\s*"([^"]+)"')
        if (-not $ver.Success) {
            Fail "${Rel}: 内部依赖 $name 是 path 依赖但漏写 version"
        } elseif ($ver.Groups[1].Value -ne $version) {
            Fail "${Rel}: 内部依赖 $name 约束为 $($ver.Groups[1].Value)，应为 $version"
        }
    }
}

# 1) 工作区版本
$workspaceToml = Join-Path $root 'Cargo.toml'
$text = [System.IO.File]::ReadAllText($workspaceToml, $utf8)
$m = [regex]::Match($text, '(?ms)\[workspace\.package\](.*?)(?:^\[|\z)')
if (-not $m.Success) { Fail "Cargo.toml 缺少 [workspace.package]" }
$vm = [regex]::Match($m.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"')
if (-not $vm.Success) { Fail "Cargo.toml 的 [workspace.package] 缺少 version" }
$version = if ($vm.Success) { $vm.Groups[1].Value } else { '?' }
Write-Host "[version] workspace version = $version"

# 2) 各 crate manifest：version.workspace = true（或与工作区一致），内部依赖约束一致
Get-ChildItem (Join-Path $root 'crates') -Directory | ForEach-Object {
    $manifest = Join-Path $_.FullName 'Cargo.toml'
    if (-not (Test-Path $manifest)) { return }
    $t = [System.IO.File]::ReadAllText($manifest, $utf8)
    $rel = "crates/$($_.Name)/Cargo.toml"

    $pkg = [regex]::Match($t, '(?ms)^\[package\](.*?)(?:^\[|\z)')
    if ($pkg.Success) {
        $pkgName = [regex]::Match($pkg.Groups[1].Value, '(?m)^\s*name\s*=\s*"([^"]+)"').Groups[1].Value
        if ($pkgName) { $expectedLockNames.Add($pkgName) }
        $own = [regex]::Match($pkg.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"')
        if ($own.Success) {
            if ($own.Groups[1].Value -ne $version) {
                Fail "${rel}: 自身 version=$($own.Groups[1].Value) 与工作区 $version 不一致"
            }
        } elseif ($pkg.Groups[1].Value -notmatch 'version\.workspace\s*=\s*true') {
            Fail "${rel}: 既没有 version，也没有 version.workspace = true"
        }
    } else {
        Fail "${rel}: 缺少 [package]"
    }

    Test-InternalPathDeps -Text $t -Rel $rel
}

# 3) 模板 manifest：y901 path 依赖也必须带同版本约束
$templateManifest = Join-Path $root 'templates\y901-app\Cargo.toml'
if (-not (Test-Path $templateManifest)) {
    Fail 'templates/y901-app/Cargo.toml: 模板 manifest 缺失'
} else {
    $templateText = [System.IO.File]::ReadAllText($templateManifest, $utf8)
    Test-InternalPathDeps -Text $templateText -Rel 'templates/y901-app/Cargo.toml'
}
$workbenchManifest = Join-Path $root 'examples\workbench\Cargo.toml'
if (-not (Test-Path $workbenchManifest)) {
    Fail 'examples/workbench/Cargo.toml: 参考应用 manifest 缺失'
} else {
    $workbenchText = [System.IO.File]::ReadAllText($workbenchManifest, $utf8)
    Test-InternalPathDeps -Text $workbenchText -Rel 'examples/workbench/Cargo.toml'
}

# 4) Cargo.lock：所有 y901 / y901-* 包版本必须等于工作区版本
$lockPath = Join-Path $root 'Cargo.lock'
$lock = [System.IO.File]::ReadAllText($lockPath, $utf8)
$count = 0
$lockNames = @{}
foreach ($pkg in [regex]::Matches($lock, '(?ms)\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"')) {
    $name = $pkg.Groups[1].Value
    $ver = $pkg.Groups[2].Value
    if ($name -eq 'y901' -or $name -like 'y901-*') {
        $count++
        $lockNames[$name] = $true
        if ($ver -ne $version) {
            Fail "Cargo.lock: $name 版本 $ver 与工作区 $version 不一致"
        }
    }
}
foreach ($name in $expectedLockNames) {
    if (-not $lockNames.ContainsKey($name)) {
        Fail "Cargo.lock: 缺少 workspace crate $name"
    }
}
Write-Host "[version] checked $count y901 packages in Cargo.lock"

# 5) 模板锁文件：模板自己的 package 不是发布包，其余 y901 包必须同版本
$templateLockPath = Join-Path $root 'templates\y901-app\Cargo.lock'
if (-not (Test-Path $templateLockPath)) {
    Fail 'templates/y901-app/Cargo.lock: 模板锁文件缺失'
} else {
    $templateLock = [System.IO.File]::ReadAllText($templateLockPath, $utf8)
    $templateCount = 0
    foreach ($pkg in [regex]::Matches($templateLock, '(?ms)\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"')) {
        $name = $pkg.Groups[1].Value
        $ver = $pkg.Groups[2].Value
        if ($name -eq 'y901-app-template') { continue }
        if ($name -eq 'y901' -or $name -like 'y901-*') {
            $templateCount++
            if ($ver -ne $version) {
                Fail "templates/y901-app/Cargo.lock: $name 版本 $ver 与工作区 $version 不一致"
            }
        }
    }
    Write-Host "[version] checked $templateCount y901 packages in template Cargo.lock"
}

# 6) Workbench 独立锁文件：所有 y901 包必须同版本
$workbenchLockPath = Join-Path $root 'examples\workbench\Cargo.lock'
if (-not (Test-Path $workbenchLockPath)) {
    Fail 'examples/workbench/Cargo.lock: 参考应用锁文件缺失'
} else {
    $workbenchLock = [System.IO.File]::ReadAllText($workbenchLockPath, $utf8)
    $workbenchCount = 0
    foreach ($pkg in [regex]::Matches($workbenchLock, '(?ms)\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"')) {
        $name = $pkg.Groups[1].Value
        $ver = $pkg.Groups[2].Value
        if ($name -eq 'y901-workbench') { continue }
        if ($name -eq 'y901' -or $name -like 'y901-*') {
            $workbenchCount++
            if ($ver -ne $version) {
                Fail "examples/workbench/Cargo.lock: $name 版本 $ver 与工作区 $version 不一致"
            }
        }
    }
    Write-Host "[version] checked $workbenchCount y901 packages in workbench Cargo.lock"
}

if ($failures -gt 0) {
    Write-Host "[version] $failures 处不一致"
    exit 1
}
Write-Host "[version] ok: workspace/crates/template/lock 版本一致（$version）"
exit 0
