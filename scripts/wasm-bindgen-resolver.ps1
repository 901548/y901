# Resolve the wasm-bindgen CLI against the workspace Cargo.lock.
#
# An explicit WASM_BINDGEN is authoritative: wrong path or wrong version is a
# hard failure, never a cue to silently try another binary. Automatic discovery
# only accepts a CLI whose --version exactly matches Cargo.lock.

function Get-WorkspaceWasmBindgenVersion {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        # Optional second Cargo.lock for independent examples. The default
        # remains the root workspace lock, so existing callers keep the same
        # contract.
        [string]$LockPath = ''
    )

    $lockPath = if ([string]::IsNullOrWhiteSpace($LockPath)) {
        Join-Path $Root 'Cargo.lock'
    } else {
        [IO.Path]::GetFullPath($LockPath)
    }
    if (-not (Test-Path -LiteralPath $lockPath)) {
        throw "Cargo.lock 不存在：$lockPath"
    }
    $match = Select-String -LiteralPath $lockPath -Pattern '^name = "wasm-bindgen"$' -Context 0, 2 |
        Select-Object -First 1
    if (-not $match -or
        (($match.Context.PostContext -join "`n") -notmatch 'version = "([^"]+)"')) {
        throw "workspace Cargo.lock 找不到 wasm-bindgen 版本：$lockPath"
    }
    [pscustomobject]@{
        Version = $Matches[1]
        LockPath = $lockPath
    }
}

function Get-WasmBindgenCliVersion {
    param(
        [Parameter(Mandatory = $true)][string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "wasm-bindgen CLI 不存在：$Path"
    }
    $raw = ((& $Path --version 2>$null) -join ' ').Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "wasm-bindgen --version 失败（exit $LASTEXITCODE）：$Path"
    }
    if ($raw -match 'wasm-bindgen(?:\.exe)?\s+([0-9][^\s]*)') {
        return $Matches[1]
    }
    throw "无法解析 wasm-bindgen 版本：$Path -> '$raw'"
}

function Resolve-WorkspaceWasmBindgen {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [string]$ExplicitPath = '',
        [string]$LockPath = ''
    )

    $lock = Get-WorkspaceWasmBindgenVersion -Root $Root -LockPath $LockPath
    $expected = [string]$lock.Version

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        $actual = Get-WasmBindgenCliVersion -Path $ExplicitPath
        if ($actual -ne $expected) {
            throw ("WASM_BINDGEN 版本 $actual 与 workspace Cargo.lock 要求的 $expected 不一致：" +
                "$ExplicitPath。显式指定的 CLI 不会被自动替换。")
        }
        return [pscustomobject]@{
            Path = $ExplicitPath
            Version = $actual
            ExpectedVersion = $expected
            LockPath = $lock.LockPath
        }
    }

    # 候选名与目录都要跨平台：Windows 是 wasm-bindgen.exe，Linux/macOS 没有后缀，
    # 且 CI 上 LOCALAPPDATA / USERPROFILE 为空，不能直接拼进 Join-Path。
    # $IsWindows only exists in PowerShell 7+; $env:OS also covers 5.1 callers.
    $onWindows = ($env:OS -eq 'Windows_NT') -or ($IsWindows -eq $true)
    $exeNames = if ($onWindows) { @('wasm-bindgen.exe') } else { @('wasm-bindgen') }
    $candidates = New-Object System.Collections.Generic.List[string]
    $wasmPackRoot = if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        ''
    } else {
        Join-Path $env:LOCALAPPDATA '.wasm-pack'
    }
    if ($wasmPackRoot -and (Test-Path -LiteralPath $wasmPackRoot)) {
        foreach ($exeName in $exeNames) {
            Get-ChildItem -LiteralPath $wasmPackRoot -Recurse -Filter $exeName `
                -ErrorAction SilentlyContinue |
                ForEach-Object { $candidates.Add($_.FullName) }
        }
    }
    $pathCli = Get-Command wasm-bindgen -ErrorAction SilentlyContinue
    if ($pathCli) {
        $candidates.Add($pathCli.Source)
    }
    $homeDir = if ([string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        $env:HOME
    } else {
        $env:USERPROFILE
    }
    if (-not [string]::IsNullOrWhiteSpace($homeDir)) {
        foreach ($exeName in $exeNames) {
            $cargoBin = Join-Path $homeDir (Join-Path '.cargo' (Join-Path 'bin' $exeName))
            if (Test-Path -LiteralPath $cargoBin) {
                $candidates.Add($cargoBin)
            }
        }
    }

    $seen = @{}
    $rejected = New-Object System.Collections.Generic.List[string]
    foreach ($candidate in $candidates) {
        if ([string]::IsNullOrWhiteSpace($candidate)) { continue }
        $full = [IO.Path]::GetFullPath($candidate)
        if ($seen.ContainsKey($full)) { continue }
        $seen[$full] = $true
        try {
            $actual = Get-WasmBindgenCliVersion -Path $full
        } catch {
            $rejected.Add("$full（无法读取版本）")
            continue
        }
        if ($actual -eq $expected) {
            return [pscustomobject]@{
                Path = $full
                Version = $actual
                ExpectedVersion = $expected
                LockPath = $lock.LockPath
            }
        }
        $rejected.Add("$full（$actual）")
    }

    $detail = if ($rejected.Count -eq 0) { '没有候选' } else { $rejected -join '; ' }
    throw ("找不到与 workspace Cargo.lock 匹配的 wasm-bindgen CLI（要求 $expected）。" +
        "候选：$detail。请安装 cargo install wasm-bindgen-cli --version $expected，" +
        "或把 WASM_BINDGEN 指向该版本。")
}
