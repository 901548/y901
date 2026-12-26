# Read-only feature graph gate for Y901.
#
# Verifies the public feature contract without building workspace artifacts:
#   * every workspace crate keeps `default = []`;
#   * facade and shell forwarding edges match the documented feature graph;
#   * default `y901` does not pull shaping, accessibility, terminal or a11y adapters;
#   * `shaping` reaches rustybuzz, `a11y` reaches AccessKit and only the host adapter;
#   * wasm32 never pulls native Win32/X11 backends.
#
# Usage: powershell -NoProfile -File scripts/check-feature-graph.ps1 [-Online] [-RequireWasm]
# Exit:  0 = graph matches the contract; 1 = at least one violation.
#
# -RequireWasm: CI/release must have wasm32-unknown-unknown installed; without
# this switch a local machine may skip wasm tree checks with an explicit NOTE.
param(
    [switch]$Online,
    [switch]$RequireWasm
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$offlineArgs = if ($Online) { @() } else { @('--offline') }
$cargo = (Get-Command cargo -CommandType Application -ErrorAction Stop).Source
$failures = New-Object 'System.Collections.Generic.List[string]'
$checks = 0

function Add-Violation {
    param([string]$Message)
    [void]$script:failures.Add($Message)
}

function Add-Check {
    [void]$script:failures.Count
    $script:checks++
}

function Invoke-CargoMetadata {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $script:cargo
    $args = 'metadata --no-deps --format-version 1'
    if (-not $Online) { $args += ' --offline' }
    $psi.Arguments = $args
    $psi.WorkingDirectory = $script:root
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $proc = [System.Diagnostics.Process]::Start($psi)
    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderrTask = $proc.StandardError.ReadToEndAsync()
    $proc.WaitForExit()
    $stdout = $stdoutTask.Result
    $stderr = $stderrTask.Result
    $code = $proc.ExitCode
    if ($code -ne 0) {
        if ($stderr) { Write-Host $stderr }
        throw "[feature-graph] cargo metadata failed (exit $code)"
    }
    return $stdout | ConvertFrom-Json
}

function Invoke-CargoTree {
    param([string[]]$Arguments)
    $all = @('tree', '--locked') + $script:offlineArgs + $Arguments
    $output = & $script:cargo @all 2>&1
    $code = $LASTEXITCODE
    $text = (@($output) | ForEach-Object { "$_" }) -join "`n"
    if ($code -ne 0) {
        throw "[feature-graph] cargo $($all -join ' ') failed (exit $code)`n$text"
    }
    return $text
}

function Get-FeatureProperty {
    param($Package, [string]$Feature)
    if ($null -eq $Package.features) { return $null }
    return $Package.features.PSObject.Properties[$Feature]
}

function Assert-FeatureSet {
    param($Packages, [string]$PackageName, [string]$Feature, [string[]]$Expected)
    Add-Check
    if (-not $Packages.ContainsKey($PackageName)) {
        Add-Violation "missing workspace package: $PackageName"
        return
    }
    $property = Get-FeatureProperty $Packages[$PackageName] $Feature
    if ($null -eq $property) {
        Add-Violation "$PackageName is missing feature '$Feature'"
        return
    }
    $actual = @($property.Value | ForEach-Object { "$_" } | Sort-Object)
    $wanted = @($Expected | Sort-Object)
    if (($actual -join '|') -ne ($wanted -join '|')) {
        Add-Violation ("{0}/{1} = [{2}], expected [{3}]" -f `
            $PackageName, $Feature, ($actual -join ', '), ($wanted -join ', '))
    }
}

function Assert-FeatureAbsent {
    param($Packages, [string]$PackageName, [string]$Feature)
    Add-Check
    if (-not $Packages.ContainsKey($PackageName)) {
        Add-Violation "missing workspace package: $PackageName"
        return
    }
    if ($null -ne (Get-FeatureProperty $Packages[$PackageName] $Feature)) {
        Add-Violation "$PackageName must not declare unsupported feature '$Feature'"
    }
}

function Assert-DependencyTarget {
    param($Packages, [string]$PackageName, [string]$DependencyName, [string]$TargetNeedle)
    Add-Check
    if (-not $Packages.ContainsKey($PackageName)) {
        Add-Violation "missing workspace package: $PackageName"
        return
    }
    $matches = @(
        $Packages[$PackageName].dependencies |
            Where-Object {
                $_.name -eq $DependencyName -and
                $_.kind -ne 'dev' -and
                $null -ne $_.target -and
                ("$($_.target)" -like "*$TargetNeedle*")
            }
    )
    if ($matches.Count -eq 0) {
        Add-Violation "$PackageName dependency $DependencyName is not target-gated on '$TargetNeedle'"
    }
}

function Assert-TreeContains {
    param([string]$Text, [string]$PackageName, [string]$Context)
    Add-Check
    if ($Text -notmatch ("(?m)^" + [regex]::Escape($PackageName) + " v")) {
        Add-Violation "$Context must resolve package $PackageName"
    }
}

function Assert-TreeExcludes {
    param([string]$Text, [string[]]$PackageNames, [string]$Context)
    foreach ($name in $PackageNames) {
        Add-Check
        if ($Text -match ("(?m)^" + [regex]::Escape($name) + " v")) {
            Add-Violation "$Context must not resolve package $name"
        }
    }
}

Push-Location $root
try {
    $meta = Invoke-CargoMetadata
    $packages = @{}
    foreach ($package in $meta.packages) {
        if ($package.name -like 'y901*') {
            $packages[$package.name] = $package
        }
    }

    # 1) No crate may enable default features implicitly.
    foreach ($package in ($packages.Values | Sort-Object name)) {
        Add-Check
        $defaultProperty = Get-FeatureProperty $package 'default'
        if ($null -ne $defaultProperty -and @($defaultProperty.Value).Count -gt 0) {
            Add-Violation "$($package.name)/default must stay empty"
        }
    }

    # 2) Public forwarding edges.
    Assert-FeatureSet $packages 'y901' 'shaping' @('y901-render/shaping', 'y901-shell/shaping')
    Assert-FeatureSet $packages 'y901' 'a11y' @('dep:y901-a11y', 'y901-shell/a11y')
    Assert-FeatureSet $packages 'y901' 'terminal' @('dep:y901-extras')
    Assert-FeatureSet $packages 'y901' 'extras' @('terminal')
    Assert-FeatureSet $packages 'y901' 'devtools' @('y901-shell/devtools')
    Assert-FeatureSet $packages 'y901' 'webgl' @('y901-shell/webgl')
    Assert-FeatureSet $packages 'y901' 'web-editable-mirror' @('y901-shell/web-editable-mirror')
    Assert-FeatureSet $packages 'y901' 'wayland' @('y901-shell/wayland')

    Assert-FeatureSet $packages 'y901-shell' 'shaping' @(
        'y901-render/shaping',
        'y901-backend-win32/shaping',
        'y901-backend-x11/shaping',
        'y901-backend-wayland?/shaping',
        'y901-backend-web/shaping'
    )
    Assert-FeatureSet $packages 'y901-shell' 'a11y' @(
        'y901-backend-win32/a11y',
        'y901-backend-x11/a11y',
        'y901-backend-wayland?/a11y',
        'y901-backend-web/a11y'
    )
    Assert-FeatureSet $packages 'y901-shell' 'desktop-debug' @(
        'y901-runtime/desktop-debug',
        'y901-backend-win32/desktop-debug',
        'y901-backend-x11/desktop-debug'
    )
    Assert-FeatureSet $packages 'y901-shell' 'webgl' @('y901-backend-web/webgl')
    Assert-FeatureSet $packages 'y901-shell' 'web-editable-mirror' @(
        'a11y',
        'y901-backend-web/web-editable-mirror'
    )
    Assert-FeatureSet $packages 'y901-shell' 'wayland' @('dep:y901-backend-wayland')

    Assert-FeatureSet $packages 'y901-render' 'shaping' @('dep:rustybuzz')
    Assert-FeatureSet $packages 'y901-widgets' 'shaping' @('y901-render/shaping')
    Assert-FeatureSet $packages 'y901-backend-win32' 'shaping' @('y901-render/shaping')
    Assert-FeatureSet $packages 'y901-backend-x11' 'shaping' @('y901-render/shaping')
    Assert-FeatureSet $packages 'y901-backend-wayland' 'shaping' @('y901-render/shaping')
    Assert-FeatureSet $packages 'y901-backend-wayland' 'a11y' @('y901-a11y/unix-atspi')
    Assert-FeatureSet $packages 'y901-backend-web' 'shaping' @('y901-render/shaping')
    Assert-FeatureSet $packages 'y901-backend-web' 'a11y' @('dep:y901-a11y')
    Assert-FeatureSet $packages 'y901-backend-web' 'webgl' @()
    Assert-FeatureSet $packages 'y901-backend-web' 'web-editable-mirror' @('a11y')

    # 3) Target-specific backend dependencies must not leak across platforms.
    foreach ($consumer in @('y901', 'y901-shell')) {
        Assert-DependencyTarget $packages $consumer 'y901-backend-win32' 'target_os = "windows"'
        Assert-DependencyTarget $packages $consumer 'y901-backend-x11' 'target_os = "linux"'
        Assert-DependencyTarget $packages $consumer 'y901-backend-web' 'target_arch = "wasm32"'
    }
    Assert-DependencyTarget $packages 'y901-shell' 'y901-backend-wayland' 'target_os = "linux"'

    # 4) No intra-crate feature cycles.
    foreach ($package in ($packages.Values | Sort-Object name)) {
        $adjacency = @{}
        foreach ($property in $package.features.PSObject.Properties) {
            $adjacency[$property.Name] = @(
                $property.Value |
                    Where-Object { "$_" -notmatch '[/:]' } |
                    ForEach-Object { "$_" }
            )
        }
        $visit = $null
        $visit = {
            param([string]$Node, [string[]]$Path)
            if ($Path -contains $Node) {
                throw "feature cycle in $($package.name): $((@($Path) + $Node) -join ' -> ')"
            }
            if (-not $adjacency.ContainsKey($Node)) { return }
            foreach ($next in @($adjacency[$Node])) {
                & $visit $next (@($Path) + $Node)
            }
        }
        foreach ($featureName in $adjacency.Keys) {
            Add-Check
            try {
                & $visit $featureName @()
            }
            catch {
                Add-Violation $_.Exception.Message
            }
        }
    }

    # 5) Resolved dependency trees for the user-facing facade.
    $treeCommon = @('-p', 'y901', '--prefix', 'none', '-e', 'normal')
    $defaultTree = Invoke-CargoTree (@('--no-default-features') + $treeCommon)
    Assert-TreeExcludes $defaultTree @(
        'rustybuzz', 'accesskit', 'accesskit_windows', 'accesskit_unix',
        'portable-pty', 'y901-extras', 'y901-backend-wayland', 'wayrs-client'
    ) 'y901 default feature graph'

    $shapingTree = Invoke-CargoTree (@('--no-default-features', '--features', 'shaping') + $treeCommon)
    Assert-TreeContains $shapingTree 'rustybuzz' 'y901/a11y shaping feature graph'

    $a11yTree = Invoke-CargoTree (@('--no-default-features', '--features', 'a11y') + $treeCommon)
    Assert-TreeContains $a11yTree 'accesskit' 'y901/a11y feature graph'
    $isWindowsHost = ($env:OS -eq 'Windows_NT')
    if ($isWindowsHost) {
        Assert-TreeContains $a11yTree 'accesskit_windows' 'Windows y901/a11y feature graph'
        Assert-TreeExcludes $a11yTree @('accesskit_unix') 'Windows y901/a11y feature graph'
    }
    elseif ([System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Unix) {
        Assert-TreeContains $a11yTree 'accesskit_unix' 'Unix y901/a11y feature graph'
        Assert-TreeExcludes $a11yTree @('accesskit_windows') 'Unix y901/a11y feature graph'
    }

    $terminalTree = Invoke-CargoTree (@('--no-default-features', '--features', 'terminal') + $treeCommon)
    Assert-TreeContains $terminalTree 'y901-extras' 'y901/terminal feature graph'

    $isUnixHost = ([System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Unix)
    if ($isUnixHost) {
        $waylandTree = Invoke-CargoTree (@('--no-default-features', '--features', 'wayland') + $treeCommon)
        Assert-TreeContains $waylandTree 'y901-backend-wayland' 'Unix y901/wayland feature graph'
        Assert-TreeContains $waylandTree 'wayrs-client' 'Unix y901/wayland feature graph'

        $waylandA11yTree = Invoke-CargoTree (@('--no-default-features', '--features', 'wayland,a11y') + $treeCommon)
        Assert-TreeContains $waylandA11yTree 'y901-backend-wayland' 'Unix y901/wayland,a11y feature graph'
        Assert-TreeContains $waylandA11yTree 'accesskit_unix' 'Unix y901/wayland,a11y feature graph'
    }

    # 6) wasm32 feature graph must stay browser-only.
    $wasmInstalled = $false
    try {
        $installed = & rustup target list --installed 2>$null
        $wasmInstalled = (@($installed) -contains 'wasm32-unknown-unknown')
    }
    catch {
        $wasmInstalled = $false
    }
    if ($wasmInstalled) {
        $wasmCommon = @(
            '-p', 'y901',
            '--target', 'wasm32-unknown-unknown',
            '--prefix', 'none',
            '-e', 'normal'
        )
        $wasmDefault = Invoke-CargoTree (@('--no-default-features') + $wasmCommon)
        Assert-TreeContains $wasmDefault 'y901-backend-web' 'wasm32 y901 default feature graph'
        Assert-TreeExcludes $wasmDefault @(
            'y901-backend-win32', 'y901-backend-x11', 'y901-backend-wayland',
            'windows-sys', 'wayrs-client', 'wayrs-protocols',
            'rustybuzz', 'accesskit', 'accesskit_windows', 'accesskit_unix',
            'portable-pty', 'y901-extras'
        ) 'wasm32 y901 default feature graph'

        $wasmFull = Invoke-CargoTree (@(
            '--no-default-features',
            '--features', 'shaping,a11y,webgl,web-editable-mirror'
        ) + $wasmCommon)
        Assert-TreeContains $wasmFull 'y901-backend-web' 'wasm32 y901 combined feature graph'
        Assert-TreeContains $wasmFull 'rustybuzz' 'wasm32 y901 combined feature graph'
        Assert-TreeContains $wasmFull 'accesskit' 'wasm32 y901 combined feature graph'
        Assert-TreeExcludes $wasmFull @(
            'y901-backend-win32', 'y901-backend-x11', 'y901-backend-wayland',
            'windows-sys', 'wayrs-client', 'wayrs-protocols',
            'accesskit_windows', 'accesskit_unix'
        ) 'wasm32 y901 combined feature graph'

        $wasmWayland = Invoke-CargoTree (@(
            '--no-default-features',
            '--features', 'wayland'
        ) + $wasmCommon)
        Assert-TreeExcludes $wasmWayland @(
            'y901-backend-wayland', 'wayrs-client', 'wayrs-protocols'
        ) 'wasm32 y901/wayland feature graph'
    }
    else {
        if ($RequireWasm) {
            Add-Violation 'wasm32-unknown-unknown is not installed; wasm32 feature graph checks are required with -RequireWasm'
        }
        else {
            Write-Host '[feature-graph] WARNING: wasm32-unknown-unknown is not installed; wasm tree checks skipped (NOT VERIFIED without the target; use -RequireWasm to enforce)'
        }
    }

    if ($failures.Count -gt 0) {
        Write-Host ("[feature-graph] FAIL: {0} violation(s)" -f $failures.Count)
        foreach ($failure in $failures) {
            Write-Host "  - $failure"
        }
        exit 1
    }

    Write-Host ("[feature-graph] OK: {0} checks, {1} workspace crates" -f $checks, $packages.Count)
    exit 0
}
finally {
    Pop-Location
}
