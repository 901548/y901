# API surface documentation guard for Y901.
#
# Sources of truth:
#   * crate root public modules, nested public modules, and public module
#     re-exports under crates/*/src;
#   * explicit non-default feature declarations in crates/*/Cargo.toml;
#   * public module files containing #[doc(hidden)] attributes;
#   * the three marker-bounded tables in docs/API_STABILITY.md.
#
# Usage:
#   pwsh -NoProfile -File scripts/check-api-stability.ps1
#   pwsh -NoProfile -File scripts/check-api-stability.ps1 -SelfTest
# Exit code: 0 = clean; 1 = violation or guard error.

param(
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$moduleStartMarker = '<!-- api-public-modules:start -->'
$moduleEndMarker = '<!-- api-public-modules:end -->'
$featureStartMarker = '<!-- api-feature-surfaces:start -->'
$featureEndMarker = '<!-- api-feature-surfaces:end -->'
$hiddenStartMarker = '<!-- api-doc-hidden-surfaces:start -->'
$hiddenEndMarker = '<!-- api-doc-hidden-surfaces:end -->'
$placeholders = @('TODO', 'TBD', 'FIXME', 'N/A', '待定', '待补', '未知', '???')

function Get-BacktickTokens {
    param([string]$Text)

    $tokens = New-Object 'System.Collections.Generic.List[string]'
    foreach ($match in [regex]::Matches($Text, '`([^`]+)`')) {
        [void]$tokens.Add($match.Groups[1].Value.Trim())
    }
    return @($tokens.ToArray())
}

function Get-MarkerTableRows {
    param(
        [string[]]$Lines,
        [string]$StartMarker,
        [string]$EndMarker,
        [string[]]$Headers
    )

    $rows = New-Object 'System.Collections.Generic.List[object]'
    $errors = New-Object 'System.Collections.Generic.List[string]'
    $inside = $false
    $startCount = 0
    $endCount = 0

    for ($index = 0; $index -lt $Lines.Length; $index++) {
        $trimmed = $Lines[$index].Trim()
        if ($trimmed -eq $StartMarker) {
            $startCount++
            $inside = $true
            continue
        }
        if ($trimmed -eq $EndMarker) {
            $endCount++
            $inside = $false
            continue
        }
        if (-not $inside -or -not $trimmed.StartsWith('|')) { continue }
        if (-not $trimmed.EndsWith('|') -or $trimmed.Length -lt 2) {
            [void]$errors.Add("line $($index + 1): table row must start and end with |")
            continue
        }

        $inner = $trimmed.Substring(1, $trimmed.Length - 2)
        $cells = @($inner.Split('|') | ForEach-Object { $_.Trim() })
        if ($cells.Count -gt 0 -and $Headers -contains $cells[0]) { continue }

        $separator = $true
        foreach ($cell in $cells) {
            if ($cell -notmatch '^:?-{3,}:?$') {
                $separator = $false
                break
            }
        }
        if ($separator) { continue }

        [void]$rows.Add([pscustomobject]@{
            Line = $index + 1
            Cells = $cells
        })
    }

    if ($startCount -ne 1) {
        [void]$errors.Add("marker $StartMarker count is $startCount (expected 1)")
    }
    if ($endCount -ne 1) {
        [void]$errors.Add("marker $EndMarker count is $endCount (expected 1)")
    }
    if ($inside) {
        [void]$errors.Add("marker $StartMarker is not closed before end of file")
    }

    return [pscustomobject]@{
        Rows = @($rows.ToArray())
        Errors = @($errors.ToArray())
    }
}

function Add-CellIssues {
    param(
        [System.Collections.Generic.List[string]]$Errors,
        [int]$Line,
        [string[]]$Cells
    )

    for ($index = 0; $index -lt $Cells.Count; $index++) {
        $cell = $Cells[$index].Trim()
        if ($cell.Length -eq 0) {
            [void]$Errors.Add("line $Line`: column $($index + 1) is empty")
            continue
        }
        foreach ($placeholder in $placeholders) {
            if ($cell.IndexOf($placeholder, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
                [void]$Errors.Add("line $Line`: column $($index + 1) contains placeholder '$placeholder'")
            }
        }
    }
}

function Get-SetDifferences {
    param(
        [string[]]$Expected,
        [string[]]$Actual
    )

    $expectedSet = @{}
    foreach ($item in @($Expected)) { $expectedSet[$item] = $true }
    $actualSet = @{}
    foreach ($item in @($Actual)) { $actualSet[$item] = $true }

    $missing = @($Expected | Where-Object { -not $actualSet.ContainsKey($_) } | Sort-Object -Unique)
    $extra = @($Actual | Where-Object { -not $expectedSet.ContainsKey($_) } | Sort-Object -Unique)
    return [pscustomobject]@{
        Missing = @($missing)
        Extra = @($extra)
    }
}

function Get-PublicModuleDeclarations {
    param([string[]]$Lines)

    $declarations = New-Object 'System.Collections.Generic.List[object]'
    $pendingPath = $null

    foreach ($line in @($Lines)) {
        $trimmed = $line.Trim()
        if ($trimmed.Length -eq 0 -or $trimmed.StartsWith('//')) { continue }

        $pathMatch = [regex]::Match($trimmed, '^#\[path\s*=\s*"([^"]+)"\s*\]$')
        if ($pathMatch.Success) {
            $pendingPath = $pathMatch.Groups[1].Value
            continue
        }
        if ($trimmed.StartsWith('#[')) { continue }

        $moduleMatch = [regex]::Match($trimmed, '^pub\s+mod\s+([a-z][a-z0-9_]*)\s*(;|\{)')
        if ($moduleMatch.Success) {
            [void]$declarations.Add([pscustomobject]@{
                Name = $moduleMatch.Groups[1].Value
                Inline = $moduleMatch.Groups[2].Value -eq '{'
                SourcePath = $pendingPath
            })
        }
        $pendingPath = $null
    }

    return @($declarations.ToArray())
}

function Resolve-ModuleSourceFile {
    param(
        [string]$CurrentFile,
        [string]$ModuleName,
        [string]$ExplicitPath
    )

    $parent = Split-Path -Parent $CurrentFile
    if (-not [string]::IsNullOrEmpty($ExplicitPath)) {
        $explicit = Join-Path $parent $ExplicitPath
        if (Test-Path -LiteralPath $explicit -PathType Leaf) { return $explicit }
        return $null
    }

    $leaf = Split-Path -Leaf $CurrentFile
    if ($leaf -eq 'lib.rs' -or $leaf -eq 'mod.rs') {
        $moduleDir = $parent
    } else {
        $stem = [System.IO.Path]::GetFileNameWithoutExtension($leaf)
        $moduleDir = Join-Path $parent $stem
    }

    foreach ($candidate in @(
        (Join-Path $moduleDir "$ModuleName.rs"),
        (Join-Path $moduleDir $ModuleName 'mod.rs')
    )) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

function Get-CrateModules {
    param(
        [string]$CrateDir,
        [string]$CrateName
    )

    $libraryFile = Join-Path $CrateDir 'src/lib.rs'
    $modules = New-Object 'System.Collections.Generic.List[object]'
    $errors = New-Object 'System.Collections.Generic.List[string]'
    if (-not (Test-Path -LiteralPath $libraryFile -PathType Leaf)) {
        [void]$errors.Add("missing $libraryFile")
        return [pscustomobject]@{
            LibraryFile = $libraryFile
            Modules = @()
            Errors = @($errors.ToArray())
        }
    }

    $queue = New-Object 'System.Collections.Generic.Queue[object]'
    $queue.Enqueue([pscustomobject]@{ File = $libraryFile; Prefix = '' })
    $visited = @{}

    while ($queue.Count -gt 0) {
        $item = $queue.Dequeue()
        $visitKey = "$($item.File)|$($item.Prefix)"
        if ($visited.ContainsKey($visitKey)) { continue }
        $visited[$visitKey] = $true

        $declarations = @(Get-PublicModuleDeclarations -Lines ([System.IO.File]::ReadAllLines($item.File)))
        foreach ($declaration in $declarations) {
            $modulePath = if ($item.Prefix.Length -eq 0) {
                $declaration.Name
            } else {
                "$($item.Prefix)::$($declaration.Name)"
            }

            if ($declaration.Inline) {
                [void]$modules.Add([pscustomobject]@{
                    Path = $modulePath
                    SourceFile = $item.File
                    Inline = $true
                })
                continue
            }

            $sourceFile = Resolve-ModuleSourceFile -CurrentFile $item.File -ModuleName $declaration.Name -ExplicitPath $declaration.SourcePath
            if ($null -eq $sourceFile) {
                [void]$errors.Add("$CrateName::$modulePath has no module source file")
                continue
            }
            [void]$modules.Add([pscustomobject]@{
                Path = $modulePath
                SourceFile = $sourceFile
                Inline = $false
            })
            $queue.Enqueue([pscustomobject]@{ File = $sourceFile; Prefix = $modulePath })
        }
    }

    return [pscustomobject]@{
        LibraryFile = $libraryFile
        Modules = @($modules.ToArray())
        Errors = @($errors.ToArray())
    }
}

function Get-PackageName {
    param([string]$CargoToml)

    foreach ($line in [System.IO.File]::ReadAllLines($CargoToml)) {
        $match = [regex]::Match($line, '^\s*name\s*=\s*"([^"]+)"\s*$')
        if ($match.Success) { return $match.Groups[1].Value }
    }
    return $null
}

function Get-ReexportedModuleNames {
    param(
        [string[]]$Lines,
        [string]$Crate,
        [hashtable]$ModulesByCrate,
        [hashtable]$CrateByIdent
    )

    $reexports = New-Object 'System.Collections.Generic.List[string]'
    $set = $ModulesByCrate[$Crate]

    foreach ($line in @($Lines)) {
        if (-not $line.StartsWith('pub use ')) { continue }

        $aliasMatch = [regex]::Match($line, '^pub\s+use\s+([a-z][a-z0-9_]*)\s+as\s+([a-z][a-z0-9_]*)\s*;$')
        if ($aliasMatch.Success -and $CrateByIdent.ContainsKey($aliasMatch.Groups[1].Value)) {
            [void]$reexports.Add($aliasMatch.Groups[2].Value)
            continue
        }

        $pathMatch = [regex]::Match($line, '^pub\s+use\s+([a-z][a-z0-9_]*(?:::[a-z][a-z0-9_]*)+)\s*;$')
        if ($pathMatch.Success) {
            $parts = $pathMatch.Groups[1].Value.Split('::')
            $leaf = $parts[$parts.Length - 1]
            $prefix = ($parts[0..($parts.Length - 2)] -join '::')
            if ($CrateByIdent.ContainsKey($prefix)) {
                $target = $CrateByIdent[$prefix]
                if ($ModulesByCrate[$target].ContainsKey($leaf)) {
                    [void]$reexports.Add($leaf)
                }
            } elseif ($set.ContainsKey($prefix) -and $set.ContainsKey("$prefix::$leaf")) {
                [void]$reexports.Add($leaf)
            }
            continue
        }

        $externalMatch = [regex]::Match($line, '^pub\s+use\s+([a-z][a-z0-9_]*)\s*;$')
        if ($externalMatch.Success) {
            $name = $externalMatch.Groups[1].Value
            if (-not $set.ContainsKey($name) -and -not $CrateByIdent.ContainsKey($name)) {
                [void]$reexports.Add($name)
            }
        }
    }

    return @($reexports.ToArray())
}

function Add-PublicModuleReexports {
    param(
        [hashtable]$ModulesByCrate,
        [hashtable]$CrateByIdent,
        [hashtable]$LibraryByCrate
    )

    $changed = $true
    $passes = 0
    while ($changed -and $passes -lt 4) {
        $changed = $false
        $passes++
        foreach ($crate in @($LibraryByCrate.get_Keys() | Sort-Object)) {
            $set = $ModulesByCrate[$crate]
            $lines = [System.IO.File]::ReadAllLines($LibraryByCrate[$crate])
            foreach ($name in @(Get-ReexportedModuleNames -Lines $lines -Crate $crate -ModulesByCrate $ModulesByCrate -CrateByIdent $CrateByIdent)) {
                if (-not $set.ContainsKey($name)) {
                    $set[$name] = 'reexport'
                    $changed = $true
                }
            }
        }
    }
}

function Get-CratePublicSurface {
    param([string]$Root)

    $cratesDir = Join-Path $Root 'crates'
    $crateData = @{}
    $errors = New-Object 'System.Collections.Generic.List[string]'
    $crateByIdent = @{}

    foreach ($directory in @(Get-ChildItem -LiteralPath $cratesDir -Directory | Sort-Object Name)) {
        $cargoToml = Join-Path $directory.FullName 'Cargo.toml'
        $libraryFile = Join-Path $directory.FullName 'src/lib.rs'
        if (-not (Test-Path -LiteralPath $cargoToml -PathType Leaf) -or
            -not (Test-Path -LiteralPath $libraryFile -PathType Leaf)) {
            continue
        }
        $packageName = Get-PackageName -CargoToml $cargoToml
        if ([string]::IsNullOrEmpty($packageName)) {
            [void]$errors.Add("cannot read package name from $cargoToml")
            continue
        }
        $crateData[$packageName] = Get-CrateModules -CrateDir $directory.FullName -CrateName $packageName
        $crateByIdent[$packageName.Replace('-', '_')] = $packageName
    }

    $moduleSets = @{}
    $libraryByCrate = @{}
    foreach ($crate in $crateData.get_Keys()) {
        $set = @{}
        foreach ($module in @($crateData[$crate].Modules)) {
            $set[$module.Path] = 'module'
        }
        $moduleSets[$crate] = $set
        $libraryByCrate[$crate] = $crateData[$crate].LibraryFile
        foreach ($error in @($crateData[$crate].Errors)) {
            [void]$errors.Add($error)
        }
    }

    Add-PublicModuleReexports -ModulesByCrate $moduleSets -CrateByIdent $crateByIdent -LibraryByCrate $libraryByCrate

    $surface = @{}
    foreach ($crate in $moduleSets.get_Keys()) {
        $surface[$crate] = @($moduleSets[$crate].get_Keys() | Sort-Object)
    }

    $fileToPublicModule = @{}
    $rootFiles = @{}
    foreach ($crate in $crateData.get_Keys()) {
        $crateIdent = $crate.Replace('-', '_')
        $libraryFile = $crateData[$crate].LibraryFile
        $rootFiles[$libraryFile] = $crateIdent

        $candidates = @{}
        foreach ($module in @($crateData[$crate].Modules)) {
            if ($module.Inline -or [string]::IsNullOrEmpty($module.SourceFile)) { continue }
            $fullPath = "$crateIdent::$($module.Path)"
            if (-not $candidates.ContainsKey($module.SourceFile)) {
                $candidates[$module.SourceFile] = $fullPath
            } elseif ($fullPath.Length -lt $candidates[$module.SourceFile].Length -or
                ($fullPath.Length -eq $candidates[$module.SourceFile].Length -and
                 [string]::CompareOrdinal($fullPath, $candidates[$module.SourceFile]) -lt 0)) {
                $candidates[$module.SourceFile] = $fullPath
            }
        }
        foreach ($sourceFile in $candidates.get_Keys()) {
            if (-not $fileToPublicModule.ContainsKey($sourceFile)) {
                $fileToPublicModule[$sourceFile] = $candidates[$sourceFile]
            }
        }
    }

    $hidden = New-Object 'System.Collections.Generic.List[string]'
    $seenHiddenFiles = @{}
    foreach ($entry in @($fileToPublicModule.GetEnumerator()) + @($rootFiles.GetEnumerator())) {
        $file = [string]$entry.Key
        $publicPath = [string]$entry.Value
        if ($seenHiddenFiles.ContainsKey($file)) { continue }
        $seenHiddenFiles[$file] = $true
        foreach ($line in [System.IO.File]::ReadAllLines($file)) {
            if ($line -match '^\s*#!?\[doc\(hidden\)\]\s*$') {
                [void]$hidden.Add($publicPath)
                break
            }
        }
    }

    return [pscustomobject]@{
        Modules = $surface
        Hidden = @($hidden | Sort-Object -Unique)
        Errors = @($errors.ToArray())
    }
}

function Get-FeatureOwnership {
    param([string]$Root)

    $owners = @{}
    $crates = New-Object 'System.Collections.Generic.List[string]'
    foreach ($directory in @(Get-ChildItem -LiteralPath (Join-Path $Root 'crates') -Directory | Sort-Object Name)) {
        $cargoToml = Join-Path $directory.FullName 'Cargo.toml'
        if (-not (Test-Path -LiteralPath $cargoToml -PathType Leaf)) { continue }
        $packageName = Get-PackageName -CargoToml $cargoToml
        if ([string]::IsNullOrEmpty($packageName)) { continue }
        [void]$crates.Add($packageName)

        $insideFeatures = $false
        foreach ($line in [System.IO.File]::ReadAllLines($cargoToml)) {
            if ($line -match '^\s*\[features\]\s*$') {
                $insideFeatures = $true
                continue
            }
            if ($insideFeatures -and $line -match '^\s*\[') {
                $insideFeatures = $false
            }
            if (-not $insideFeatures) { continue }
            $featureMatch = [regex]::Match($line, '^\s*([A-Za-z0-9_-]+)\s*=')
            if (-not $featureMatch.Success) { continue }
            $feature = $featureMatch.Groups[1].Value
            if ($feature -eq 'default') { continue }
            if (-not $owners.ContainsKey($feature)) {
                $owners[$feature] = New-Object 'System.Collections.Generic.List[string]'
            }
            if (-not $owners[$feature].Contains($packageName)) {
                [void]$owners[$feature].Add($packageName)
            }
        }
    }

    $result = @{}
    foreach ($feature in $owners.get_Keys()) {
        $result[$feature] = @($owners[$feature] | Sort-Object -Unique)
    }
    return [pscustomobject]@{
        Features = $result
        Crates = @($crates | Sort-Object -Unique)
    }
}

function Test-ModuleSurfaceRows {
    param(
        [hashtable]$Expected,
        [object[]]$Rows
    )

    $errors = New-Object 'System.Collections.Generic.List[string]'
    $seen = @{}
    $documented = @{}

    foreach ($row in @($Rows)) {
        if ($row.Cells.Count -ne 4) {
            [void]$errors.Add("line $($row.Line): expected 4 columns, got $($row.Cells.Count)")
            continue
        }
        Add-CellIssues -Errors $errors -Line $row.Line -Cells $row.Cells

        $crateTokens = @(Get-BacktickTokens -Text $row.Cells[0])
        if ($crateTokens.Count -ne 1) {
            [void]$errors.Add("line $($row.Line): crate cell must contain exactly one backticked crate name")
            continue
        }
        $crate = $crateTokens[0]
        if ($seen.ContainsKey($crate)) {
            [void]$errors.Add("line $($row.Line): duplicate crate row '$crate'")
            continue
        }
        $seen[$crate] = $true

        $moduleTokens = @(Get-BacktickTokens -Text $row.Cells[1])
        if ($moduleTokens.Count -eq 0 -and $row.Cells[1] -notmatch '—') {
            [void]$errors.Add("line $($row.Line): module cell must contain backticked modules or an em dash")
        }
        if (@($moduleTokens | Sort-Object -Unique).Count -ne $moduleTokens.Count) {
            [void]$errors.Add("line $($row.Line): duplicate module token")
        }
        if ($row.Cells[2] -notmatch 'Level [123]') {
            [void]$errors.Add("line $($row.Line): level cell must mention Level 1, 2, or 3")
        }
        $documented[$crate] = @($moduleTokens)
    }

    $crateDiff = Get-SetDifferences -Expected @($Expected.get_Keys()) -Actual @($documented.get_Keys())
    foreach ($crate in @($crateDiff.Missing)) {
        [void]$errors.Add("missing public module row for crate '$crate'")
    }
    foreach ($crate in @($crateDiff.Extra)) {
        [void]$errors.Add("unknown or duplicate public module row for crate '$crate'")
    }

    foreach ($crate in @($Expected.get_Keys() | Sort-Object)) {
        if (-not $documented.ContainsKey($crate)) { continue }
        $expectedModules = @($Expected[$crate])
        $documentedModules = @($documented[$crate])
        $diff = Get-SetDifferences -Expected $expectedModules -Actual $documentedModules
        foreach ($module in @($diff.Missing)) {
            [void]$errors.Add("crate '$crate' is missing public module '$module'")
        }
        foreach ($module in @($diff.Extra)) {
            [void]$errors.Add("crate '$crate' documents unknown public module '$module'")
        }
    }

    return @($errors.ToArray())
}

function Test-FeatureSurfaceRows {
    param(
        [hashtable]$Expected,
        [object[]]$Rows
    )

    $errors = New-Object 'System.Collections.Generic.List[string]'
    $seen = @{}

    foreach ($row in @($Rows)) {
        if ($row.Cells.Count -ne 4) {
            [void]$errors.Add("line $($row.Line): expected 4 columns, got $($row.Cells.Count)")
            continue
        }
        Add-CellIssues -Errors $errors -Line $row.Line -Cells $row.Cells

        $featureTokens = @(Get-BacktickTokens -Text $row.Cells[0])
        if ($featureTokens.Count -ne 1) {
            [void]$errors.Add("line $($row.Line): feature cell must contain exactly one backticked feature")
            continue
        }
        $feature = $featureTokens[0]
        if ($seen.ContainsKey($feature)) {
            [void]$errors.Add("line $($row.Line): duplicate feature row '$feature'")
            continue
        }
        $seen[$feature] = $true

        if (-not $Expected.ContainsKey($feature)) {
            [void]$errors.Add("line $($row.Line): unknown non-default feature '$feature'")
            continue
        }
        $owners = @(Get-BacktickTokens -Text $row.Cells[1])
        if (@($owners | Sort-Object -Unique).Count -ne $owners.Count) {
            [void]$errors.Add("line $($row.Line): duplicate crate token")
        }
        $diff = Get-SetDifferences -Expected $Expected[$feature] -Actual $owners
        foreach ($owner in @($diff.Missing)) {
            [void]$errors.Add("feature '$feature' is missing declaring crate '$owner'")
        }
        foreach ($owner in @($diff.Extra)) {
            [void]$errors.Add("feature '$feature' documents non-declaring crate '$owner'")
        }
    }

    $diff = Get-SetDifferences -Expected @($Expected.get_Keys()) -Actual @($seen.get_Keys())
    foreach ($feature in @($diff.Missing)) {
        [void]$errors.Add("missing feature row for '$feature'")
    }

    return @($errors.ToArray())
}

function Test-HiddenSurfaceRows {
    param(
        [string[]]$Expected,
        [object[]]$Rows
    )

    $errors = New-Object 'System.Collections.Generic.List[string]'
    $documented = New-Object 'System.Collections.Generic.List[string]'

    foreach ($row in @($Rows)) {
        if ($row.Cells.Count -ne 3) {
            [void]$errors.Add("line $($row.Line): expected 3 columns, got $($row.Cells.Count)")
            continue
        }
        Add-CellIssues -Errors $errors -Line $row.Line -Cells $row.Cells

        $pathTokens = @(Get-BacktickTokens -Text $row.Cells[0])
        if ($pathTokens.Count -ne 1) {
            [void]$errors.Add("line $($row.Line): path cell must contain exactly one backticked module path")
            continue
        }
        [void]$documented.Add($pathTokens[0])
    }

    if (@($documented | Sort-Object -Unique).Count -ne $documented.Count) {
        [void]$errors.Add('duplicate doc(hidden) module row')
    }

    $diff = Get-SetDifferences -Expected $Expected -Actual @($documented.ToArray())
    foreach ($path in @($diff.Missing)) {
        [void]$errors.Add("missing doc(hidden) row for '$path'")
    }
    foreach ($path in @($diff.Extra)) {
        [void]$errors.Add("doc(hidden) row '$path' has no public module attribute source")
    }
    return @($errors.ToArray())
}

function Invoke-SelfTest {
    $declarations = @(Get-PublicModuleDeclarations -Lines @(
        'pub mod alpha;',
        '#[cfg(feature = "test")]',
        'pub mod beta;',
        '#[path = "profile.rs"]',
        'pub mod profile;',
        'pub mod inline {',
        'pub(crate) mod private;',
        'pub use hidden::Thing;'
    ))
    if ($declarations.Count -ne 4) {
        Write-Host '[api-stability] SELFTEST FAIL: declaration extraction'
        return $false
    }
    $profile = @($declarations | Where-Object { $_.Name -eq 'profile' })
    if ($profile.Count -ne 1 -or $profile[0].SourcePath -ne 'profile.rs') {
        Write-Host '[api-stability] SELFTEST FAIL: path attribute was not attached to module'
        return $false
    }
    $inline = @($declarations | Where-Object { $_.Name -eq 'inline' })
    if ($inline.Count -ne 1 -or -not $inline[0].Inline) {
        Write-Host '[api-stability] SELFTEST FAIL: inline module detection'
        return $false
    }

    $reexportModules = @{
        'demo-core' = @{ 'api' = $true; 'nested' = $true; 'nested::child' = $true }
        'demo-other' = @{ 'bridge' = $true }
    }
    $reexportIdents = @{ 'demo_other' = 'demo-other' }
    $reexportLines = @(
        'pub use demo_other as other;',
        'pub use demo_other::bridge;',
        'pub use nested::child;',
        'pub use external_crate;',
        'pub use crate::api::function;'
    )
    $reexports = @(Get-ReexportedModuleNames -Lines $reexportLines -Crate 'demo-core' -ModulesByCrate $reexportModules -CrateByIdent $reexportIdents)
    foreach ($expectedName in @('other', 'bridge', 'child', 'external_crate')) {
        if ($reexports -notcontains $expectedName) {
            Write-Host "[api-stability] SELFTEST FAIL: module re-export '$expectedName' was not detected"
            return $false
        }
    }
    if ($reexports -contains 'function') {
        Write-Host '[api-stability] SELFTEST FAIL: non-module re-export was treated as a module'
        return $false
    }

    $expectedModules = @{
        'demo-core' = @('api', 'keys', 'text::layout')
        'demo-empty' = @()
    }
    $validModuleRows = @(
        [pscustomobject]@{ Line = 10; Cells = @('`demo-core`', '`api`, `keys`, `text::layout`', 'Level 3', 'Stable') },
        [pscustomobject]@{ Line = 11; Cells = @('`demo-empty`', '—', 'Level 1', 'Stable') }
    )
    if (@(Test-ModuleSurfaceRows -Expected $expectedModules -Rows $validModuleRows).Count -ne 0) {
        Write-Host '[api-stability] SELFTEST FAIL: valid module rows rejected'
        return $false
    }
    $missingModuleRows = @(
        [pscustomobject]@{ Line = 10; Cells = @('`demo-core`', '`api`', 'Level 3', 'Stable') },
        $validModuleRows[1]
    )
    if (@(Test-ModuleSurfaceRows -Expected $expectedModules -Rows $missingModuleRows).Count -eq 0) {
        Write-Host '[api-stability] SELFTEST FAIL: missing public module accepted'
        return $false
    }
    $extraModuleRows = @(
        [pscustomobject]@{ Line = 10; Cells = @('`demo-core`', '`api`, `keys`, `text::layout`, `ghost`', 'Level 3', 'Stable') },
        $validModuleRows[1]
    )
    if (@(Test-ModuleSurfaceRows -Expected $expectedModules -Rows $extraModuleRows).Count -eq 0) {
        Write-Host '[api-stability] SELFTEST FAIL: unknown public module accepted'
        return $false
    }
    $placeholderRows = @(
        [pscustomobject]@{ Line = 10; Cells = @('`demo-core`', '`api`, `keys`, `text::layout`', 'Level 3', 'TODO') },
        $validModuleRows[1]
    )
    if (@(Test-ModuleSurfaceRows -Expected $expectedModules -Rows $placeholderRows).Count -eq 0) {
        Write-Host '[api-stability] SELFTEST FAIL: placeholder text accepted'
        return $false
    }

    $expectedFeatures = @{
        'fancy' = @('demo-core', 'demo-ui')
    }
    $validFeatureRows = @(
        [pscustomobject]@{ Line = 20; Cells = @('`fancy`', '`demo-core`, `demo-ui`', '公开 API', '默认关闭') }
    )
    if (@(Test-FeatureSurfaceRows -Expected $expectedFeatures -Rows $validFeatureRows).Count -ne 0) {
        Write-Host '[api-stability] SELFTEST FAIL: valid feature row rejected'
        return $false
    }
    $badFeatureRows = @(
        [pscustomobject]@{ Line = 20; Cells = @('`fancy`', '`demo-core`', '公开 API', '默认关闭') }
    )
    if (@(Test-FeatureSurfaceRows -Expected $expectedFeatures -Rows $badFeatureRows).Count -eq 0) {
        Write-Host '[api-stability] SELFTEST FAIL: missing feature owner accepted'
        return $false
    }

    $expectedHidden = @('demo_core', 'demo_core::api')
    $validHiddenRows = @(
        [pscustomobject]@{ Line = 30; Cells = @('`demo_core`', 'crate root', '兼容审查') },
        [pscustomobject]@{ Line = 31; Cells = @('`demo_core::api`', '集成桥', '兼容审查') }
    )
    if (@(Test-HiddenSurfaceRows -Expected $expectedHidden -Rows $validHiddenRows).Count -ne 0) {
        Write-Host '[api-stability] SELFTEST FAIL: valid doc(hidden) rows rejected'
        return $false
    }
    if (@(Test-HiddenSurfaceRows -Expected $expectedHidden -Rows @($validHiddenRows[0])).Count -eq 0) {
        Write-Host '[api-stability] SELFTEST FAIL: missing doc(hidden) entry accepted'
        return $false
    }

    $sampleLines = @(
        '/// #[doc(hidden)] in a doc comment is not an attribute',
        '// #[doc(hidden)] in a line comment is not an attribute',
        '    #[doc(hidden)]',
        '    pub fn integration_bridge() {}'
    )
    $foundHidden = @($sampleLines | Where-Object { $_ -match '^\s*#!?\[doc\(hidden\)\]\s*$' })
    if ($foundHidden.Count -ne 1) {
        Write-Host '[api-stability] SELFTEST FAIL: doc(hidden) attribute scan'
        return $false
    }

    $unclosed = Get-MarkerTableRows -Lines @($moduleStartMarker, '| `x` | — | Level 3 | Stable |') -StartMarker $moduleStartMarker -EndMarker $moduleEndMarker -Headers @('Crate')
    if ($unclosed.Errors.Count -eq 0) {
        Write-Host '[api-stability] SELFTEST FAIL: unclosed marker was accepted'
        return $false
    }

    Write-Host '[api-stability] SELFTEST OK: module declarations, re-exports, feature ownership, doc(hidden) scan, and marker table checks'
    return $true
}

if ($SelfTest) {
    if (Invoke-SelfTest) { exit 0 }
    exit 1
}

$documentationPath = Join-Path $root 'docs/API_STABILITY.md'
if (-not (Test-Path -LiteralPath $documentationPath -PathType Leaf)) {
    Write-Host '[api-stability] FAIL: missing docs/API_STABILITY.md'
    exit 1
}

$failures = New-Object 'System.Collections.Generic.List[string]'
$surface = Get-CratePublicSurface -Root $root
foreach ($errorItem in @($surface.Errors)) {
    [void]$failures.Add($errorItem)
}
$featureOwnership = Get-FeatureOwnership -Root $root
$docLines = [System.IO.File]::ReadAllLines($documentationPath)

$moduleTable = Get-MarkerTableRows -Lines $docLines -StartMarker $moduleStartMarker -EndMarker $moduleEndMarker -Headers @('Crate')
foreach ($errorItem in @($moduleTable.Errors)) {
    [void]$failures.Add("API_STABILITY modules: $errorItem")
}
if ($moduleTable.Errors.Count -eq 0) {
    foreach ($issue in @(Test-ModuleSurfaceRows -Expected $surface.Modules -Rows $moduleTable.Rows)) {
        [void]$failures.Add("API_STABILITY modules: $issue")
    }
}

$featureTable = Get-MarkerTableRows -Lines $docLines -StartMarker $featureStartMarker -EndMarker $featureEndMarker -Headers @('Feature')
foreach ($errorItem in @($featureTable.Errors)) {
    [void]$failures.Add("API_STABILITY features: $errorItem")
}
if ($featureTable.Errors.Count -eq 0) {
    foreach ($issue in @(Test-FeatureSurfaceRows -Expected $featureOwnership.Features -Rows $featureTable.Rows)) {
        [void]$failures.Add("API_STABILITY features: $issue")
    }
}

$hiddenTable = Get-MarkerTableRows -Lines $docLines -StartMarker $hiddenStartMarker -EndMarker $hiddenEndMarker -Headers @('公开模块或 crate 根')
foreach ($errorItem in @($hiddenTable.Errors)) {
    [void]$failures.Add("API_STABILITY doc(hidden): $errorItem")
}
if ($hiddenTable.Errors.Count -eq 0) {
    foreach ($issue in @(Test-HiddenSurfaceRows -Expected $surface.Hidden -Rows $hiddenTable.Rows)) {
        [void]$failures.Add("API_STABILITY doc(hidden): $issue")
    }
}

if ($failures.Count -gt 0) {
    Write-Host ("[api-stability] FAIL: {0} issue(s)" -f $failures.Count)
    foreach ($failure in $failures) { Write-Host "  - $failure" }
    exit 1
}

$moduleCount = 0
foreach ($crate in $surface.Modules.get_Keys()) { $moduleCount += @($surface.Modules[$crate]).Count }
Write-Host ("[api-stability] OK: {0} crates, {1} public module/reexport paths, {2} non-default features, {3} doc(hidden) public surfaces" -f `
    $surface.Modules.Count, $moduleCount, $featureOwnership.Features.Count, $surface.Hidden.Count)
exit 0
