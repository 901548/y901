# Read-only feature graph gate for Y901.
#
# Verifies the public feature contract without building workspace artifacts:
#   * every workspace crate keeps `default = []`;
#   * every workspace crate's complete feature-key and forwarding map matches
#     the audited contract (no implicit dependency features leak through);
#   * docs/FEATURES.md §2 covers every explicit feature and lists no unknown one;
#   * default `y901` does not pull shaping, accessibility, terminal or a11y adapters;
#   * `shaping` reaches rustybuzz, `a11y` reaches AccessKit and only the host adapter;
#   * wasm32 never pulls native Win32/X11 backends.
#
# Usage: powershell -NoProfile -File scripts/check-feature-graph.ps1 [-Online] [-RequireWasm]
#        powershell -NoProfile -File scripts/check-feature-graph.ps1 -SelfTest
# Exit:  0 = graph matches the contract; 1 = at least one violation.
#
# -RequireWasm: CI/release must have wasm32-unknown-unknown installed; without
# this switch a local machine may skip wasm tree checks with an explicit NOTE.
param(
    [switch]$Online,
    [switch]$RequireWasm,
    [switch]$SelfTest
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

function Get-HostPlatform {
    if ($env:OS -eq 'Windows_NT') { return 'windows' }
    try {
        if ([System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
                [System.Runtime.InteropServices.OSPlatform]::Linux)) {
            return 'linux'
        }
        if ([System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
                [System.Runtime.InteropServices.OSPlatform]::OSX)) {
            return 'macos'
        }
    }
    catch {
    }
    if ([System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Unix) {
        return 'unix'
    }
    return 'other'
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

function Assert-FullFeatureMap {
    param(
        $Packages,
        $Expected
    )

    foreach ($packageName in @($Expected.Keys | Sort-Object)) {
        Add-Check
        if (-not $Packages.ContainsKey($packageName)) {
            Add-Violation "missing workspace package: $packageName"
            continue
        }
        $package = $Packages[$packageName]
        $expectedNames = @($Expected[$packageName].Keys | ForEach-Object { "$_" } | Sort-Object)
        $actualNames = @(
            $package.features.PSObject.Properties |
                ForEach-Object { $_.Name } |
                Sort-Object
        )
        if (($actualNames -join '|') -ne ($expectedNames -join '|')) {
            Add-Violation ("{0} feature keys = [{1}], expected [{2}]" -f `
                $packageName, ($actualNames -join ', '), ($expectedNames -join ', '))
        }
        foreach ($featureName in $expectedNames) {
            Add-Check
            $property = Get-FeatureProperty $package $featureName
            if ($null -eq $property) {
                Add-Violation "$packageName is missing feature '$featureName'"
                continue
            }
            $actual = @($property.Value | ForEach-Object { "$_" } | Sort-Object)
            $wanted = @($Expected[$packageName][$featureName] | ForEach-Object { "$_" } | Sort-Object)
            if (($actual -join '|') -ne ($wanted -join '|')) {
                Add-Violation ("{0}/{1} = [{2}], expected [{3}]" -f `
                    $packageName, $featureName, ($actual -join ', '), ($wanted -join ', '))
            }
        }
    }
    foreach ($package in @($Packages.Values | Sort-Object name)) {
        Add-Check
        if (-not $Expected.ContainsKey($package.name)) {
            Add-Violation "workspace feature contract has no allowlist entry for $($package.name)"
        }
    }
}

function Get-FeatureTableIssues {
    param(
        [string[]]$Lines,
        [string[]]$KnownFeatures
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $start = -1
    $end = $Lines.Length
    for ($index = 0; $index -lt $Lines.Length; $index++) {
        if ($start -lt 0 -and $Lines[$index] -match '^##\s+2\.\s+Feature') {
            $start = $index
            continue
        }
        if ($start -ge 0 -and $Lines[$index] -match '^(?:###\s|##\s+3\.)') {
            $end = $index
            break
        }
    }
    if ($start -lt 0) {
        [void]$issues.Add('docs/FEATURES.md has no §2 feature table')
        return @($issues.ToArray())
    }

    $documented = New-Object 'System.Collections.Generic.List[string]'
    for ($index = $start + 1; $index -lt $end; $index++) {
        $trimmed = $Lines[$index].Trim()
        if (-not $trimmed.StartsWith('|') -or -not $trimmed.EndsWith('|') -or $trimmed.Length -lt 2) {
            continue
        }
        $inner = $trimmed.Substring(1, $trimmed.Length - 2)
        $cells = @($inner.Split('|') | ForEach-Object { $_.Trim() })
        if ($cells.Count -eq 0 -or $cells[0] -eq 'Feature') { continue }
        $separator = $true
        foreach ($cell in $cells) {
            if ($cell -notmatch '^:?-{3,}:?$') {
                $separator = $false
                break
            }
        }
        if ($separator) { continue }
        foreach ($match in [regex]::Matches($cells[0], '`([a-z][a-z0-9-]*)`')) {
            [void]$documented.Add($match.Groups[1].Value)
        }
    }

    $duplicates = @(
        $documented |
            Group-Object |
            Where-Object Count -gt 1 |
            ForEach-Object Name
    )
    if ($duplicates.Count -gt 0) {
        [void]$issues.Add("docs/FEATURES.md §2 lists duplicate feature(s): $($duplicates -join ', ')")
    }
    foreach ($feature in @($KnownFeatures | Sort-Object -Unique)) {
        if ($documented -notcontains $feature) {
            [void]$issues.Add("docs/FEATURES.md §2 feature table does not cover '$feature'")
        }
    }
    foreach ($feature in @($documented | Sort-Object -Unique)) {
        if ($KnownFeatures -notcontains $feature) {
            [void]$issues.Add("docs/FEATURES.md §2 lists unknown feature '$feature'")
        }
    }
    return @($issues.ToArray())
}

function Invoke-SelfTest {
    $known = @('default', 'shaping', 'a11y')
    $good = @(
        '# Feature matrix',
        '## 2. Feature 一览',
        '| Feature | 入口 | 说明 |',
        '|---|---|---|',
        '| `default` | all | empty |',
        '| `shaping` | render | forwarding |',
        '| `a11y` | shell | forwarding |',
        '### 2.1 shaping'
    )
    if (@(Get-FeatureTableIssues -Lines $good -KnownFeatures $known).Count -ne 0) {
        Write-Host '[feature-graph] SELFTEST FAIL: valid feature table was rejected'
        return $false
    }
    $missing = @($good | Where-Object { $_ -notmatch 'a11y' })
    if (@(Get-FeatureTableIssues -Lines $missing -KnownFeatures $known).Count -eq 0) {
        Write-Host '[feature-graph] SELFTEST FAIL: missing feature row was accepted'
        return $false
    }
    $prefix = @($good | Select-Object -First ($good.Length - 1))
    $suffix = @($good[-1])
    $unknown = $prefix + '| `unknown` | all | unknown |' + $suffix
    if (@(Get-FeatureTableIssues -Lines $unknown -KnownFeatures $known).Count -eq 0) {
        Write-Host '[feature-graph] SELFTEST FAIL: unknown feature row was accepted'
        return $false
    }
    $duplicate = $prefix + '| `a11y` | shell | duplicate |' + $suffix
    if (@(Get-FeatureTableIssues -Lines $duplicate -KnownFeatures $known).Count -eq 0) {
        Write-Host '[feature-graph] SELFTEST FAIL: duplicate feature row was accepted'
        return $false
    }
    $platform = Get-HostPlatform
    if ($platform -notin @('windows', 'linux', 'macos', 'unix', 'other')) {
        Write-Host "[feature-graph] SELFTEST FAIL: unexpected host platform '$platform'"
        return $false
    }
    Write-Host '[feature-graph] SELFTEST OK: feature table coverage and host platform detection'
    return $true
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

if ($SelfTest) {
    if (Invoke-SelfTest) { exit 0 }
    exit 1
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

    # 2) Complete public feature contract: keys and forwarding edges.
    $expectedFeatures = @{
        'y901' = @{
            default = @()
            shaping = @('y901-render/shaping', 'y901-shell/shaping')
            a11y = @('dep:y901-a11y', 'y901-shell/a11y')
            terminal = @('dep:y901-extras')
            extras = @('terminal')
            devtools = @('y901-shell/devtools')
            webgl = @('y901-shell/webgl')
            'web-editable-mirror' = @('y901-shell/web-editable-mirror')
            wayland = @('y901-shell/wayland')
        }
        'y901-shell' = @{
            default = @()
            shaping = @(
                'y901-render/shaping',
                'y901-backend-win32/shaping',
                'y901-backend-x11/shaping',
                'y901-backend-wayland?/shaping',
                'y901-backend-web/shaping'
            )
            a11y = @(
                'y901-backend-win32/a11y',
                'y901-backend-x11/a11y',
                'y901-backend-wayland?/a11y',
                'y901-backend-web/a11y'
            )
            'desktop-debug' = @(
                'y901-runtime/desktop-debug',
                'y901-backend-win32/desktop-debug',
                'y901-backend-x11/desktop-debug'
            )
            devtools = @('desktop-debug')
            webgl = @('y901-backend-web/webgl')
            'web-editable-mirror' = @('a11y', 'y901-backend-web/web-editable-mirror')
            wayland = @('dep:y901-backend-wayland')
        }
        'y901-a11y' = @{
            default = @()
            'windows-uia' = @('dep:accesskit_windows', 'dep:windows')
            'unix-atspi' = @('dep:accesskit_unix')
        }
        'y901-render' = @{
            default = @()
            shaping = @('dep:rustybuzz')
        }
        'y901-runtime' = @{
            'desktop-debug' = @()
        }
        'y901-widgets' = @{
            default = @()
            shaping = @('y901-render/shaping')
        }
        'y901-backend-web' = @{
            shaping = @('y901-render/shaping')
            a11y = @('dep:y901-a11y')
            webgl = @()
            'web-editable-mirror' = @('a11y')
        }
        'y901-backend-win32' = @{
            a11y = @('dep:y901-a11y', 'y901-a11y/windows-uia')
            shaping = @('y901-render/shaping')
            'desktop-debug' = @('y901-runtime/desktop-debug')
        }
        'y901-backend-x11' = @{
            a11y = @('dep:y901-a11y', 'y901-a11y/unix-atspi')
            shaping = @('y901-render/shaping')
            'desktop-debug' = @('y901-runtime/desktop-debug')
        }
        'y901-backend-wayland' = @{
            default = @()
            shaping = @('y901-render/shaping')
            a11y = @('dep:y901-a11y', 'y901-a11y/unix-atspi')
        }
        'y901-core' = @{}
        'y901-ui' = @{}
        'y901-extras' = @{}
    }
    Assert-FullFeatureMap $packages $expectedFeatures

    $knownFeatures = @(
        $expectedFeatures.Keys |
            ForEach-Object { $expectedFeatures[$_].Keys } |
            ForEach-Object { "$_" } |
            Sort-Object -Unique
    )
    Add-Check
    $featuresPath = Join-Path $root 'docs/FEATURES.md'
    if (-not (Test-Path -LiteralPath $featuresPath -PathType Leaf)) {
        Add-Violation 'missing docs/FEATURES.md feature table'
    }
    else {
        $featureLines = [System.IO.File]::ReadAllLines($featuresPath)
        foreach ($issue in @(Get-FeatureTableIssues -Lines $featureLines -KnownFeatures $knownFeatures)) {
            Add-Violation $issue
        }
    }

    # 3) Target-specific backend dependencies must not leak across platforms.
    foreach ($consumer in @('y901', 'y901-shell')) {
        Assert-DependencyTarget $packages $consumer 'y901-backend-win32' 'target_os = "windows"'
        Assert-DependencyTarget $packages $consumer 'y901-backend-x11' 'target_os = "linux"'
        Assert-DependencyTarget $packages $consumer 'y901-backend-web' 'target_arch = "wasm32"'
    }
    Assert-DependencyTarget $packages 'y901-shell' 'y901-backend-wayland' 'target_os = "linux"'
    Assert-DependencyTarget $packages 'y901-backend-x11' 'fontdb' 'target_os = "linux"'
    Assert-DependencyTarget $packages 'y901-backend-wayland' 'fontdb' 'target_os = "linux"'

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
    $hostPlatform = Get-HostPlatform
    $defaultTree = Invoke-CargoTree (@('--no-default-features') + $treeCommon)
    $defaultExcludes = @(
        'rustybuzz', 'accesskit', 'accesskit_windows', 'accesskit_unix', 'nexaccess-unix',
        'portable-pty', 'y901-extras', 'y901-backend-wayland', 'wayrs-client',
        'wayrs-protocols', 'fontdb'
    )
    if ($hostPlatform -eq 'linux') {
        Assert-TreeContains $defaultTree 'y901-backend-x11' 'Linux y901 default feature graph'
        Assert-TreeContains $defaultTree 'fontdb' 'Linux y901 default feature graph'
        $linuxDefaultExcludes = @($defaultExcludes | Where-Object { $_ -ne 'fontdb' })
        $linuxDefaultExcludes += @('y901-backend-win32', 'y901-backend-web', 'windows-sys')
        Assert-TreeExcludes $defaultTree $linuxDefaultExcludes 'Linux y901 default feature graph'
    }
    elseif ($hostPlatform -eq 'windows') {
        Assert-TreeContains $defaultTree 'y901-backend-win32' 'Windows y901 default feature graph'
        $windowsDefaultExcludes = @($defaultExcludes)
        $windowsDefaultExcludes += @('y901-backend-x11', 'y901-backend-web')
        Assert-TreeExcludes $defaultTree $windowsDefaultExcludes 'Windows y901 default feature graph'
    }
    else {
        $otherDefaultExcludes = @($defaultExcludes)
        $otherDefaultExcludes += @('y901-backend-win32', 'y901-backend-x11', 'y901-backend-web', 'windows-sys')
        Assert-TreeExcludes $defaultTree $otherDefaultExcludes 'non-Linux y901 default feature graph'
    }

    $shapingTree = Invoke-CargoTree (@('--no-default-features', '--features', 'shaping') + $treeCommon)
    Assert-TreeContains $shapingTree 'rustybuzz' 'y901/shaping feature graph'

    $a11yTree = Invoke-CargoTree (@('--no-default-features', '--features', 'a11y') + $treeCommon)
    Assert-TreeContains $a11yTree 'accesskit' 'y901/a11y feature graph'
    if ($hostPlatform -eq 'windows') {
        Assert-TreeContains $a11yTree 'accesskit_windows' 'Windows y901/a11y feature graph'
        Assert-TreeExcludes $a11yTree @('accesskit_unix', 'nexaccess-unix') 'Windows y901/a11y feature graph'
    }
    elseif ($hostPlatform -eq 'linux') {
        Assert-TreeContains $a11yTree 'nexaccess-unix' 'Linux y901/a11y feature graph'
        Assert-TreeExcludes $a11yTree @('accesskit_unix', 'accesskit_windows') 'Linux y901/a11y feature graph'
    }
    else {
        Assert-TreeExcludes $a11yTree @(
            'accesskit_unix', 'nexaccess-unix', 'accesskit_windows'
        ) "non-Windows/non-Linux y901/a11y feature graph ($hostPlatform)"
    }

    $terminalTree = Invoke-CargoTree (@('--no-default-features', '--features', 'terminal') + $treeCommon)
    Assert-TreeContains $terminalTree 'y901-extras' 'y901/terminal feature graph'

    if ($hostPlatform -eq 'linux') {
        $waylandTree = Invoke-CargoTree (@('--no-default-features', '--features', 'wayland') + $treeCommon)
        Assert-TreeContains $waylandTree 'y901-backend-wayland' 'Linux y901/wayland feature graph'
        Assert-TreeContains $waylandTree 'wayrs-client' 'Linux y901/wayland feature graph'

        $waylandA11yTree = Invoke-CargoTree (@('--no-default-features', '--features', 'wayland,a11y') + $treeCommon)
        Assert-TreeContains $waylandA11yTree 'y901-backend-wayland' 'Linux y901/wayland,a11y feature graph'
        Assert-TreeContains $waylandA11yTree 'nexaccess-unix' 'Linux y901/wayland,a11y feature graph'
    }
    else {
        $offTargetWaylandTree = Invoke-CargoTree (@('--no-default-features', '--features', 'wayland') + $treeCommon)
        Assert-TreeExcludes $offTargetWaylandTree @(
            'y901-backend-wayland', 'wayrs-client', 'wayrs-protocols', 'fontdb'
        ) "non-Linux y901/wayland feature graph ($hostPlatform, off-target)"
        Write-Host "[feature-graph] NOTE: $hostPlatform host; native Wayland runtime resolution is off-target (NOT VERIFIED on this host)"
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
            'rustybuzz', 'accesskit', 'accesskit_windows', 'accesskit_unix', 'nexaccess-unix',
            'portable-pty', 'y901-extras', 'fontdb'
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
            'accesskit_windows', 'accesskit_unix', 'nexaccess-unix'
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
