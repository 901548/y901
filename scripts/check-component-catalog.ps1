# Component catalog quality-matrix guard for Y901.
#
# Source of truth:
#   * public widget modules: crates/y901-widgets/src/lib.rs
#   * module sources: crates/y901-widgets/src/<module>.rs (or /mod.rs)
#   * official examples: crates/y901/examples/*.rs
#   * catalog matrix: docs/COMPONENT_CATALOG.md between marker comments
#
# Checks:
#   * every public widget module (excluding prelude) appears exactly once;
#   * no unknown or duplicate overview/matrix rows;
#   * overview rows in sections 2-4 cover the same module set and keep
#     example references on current official examples, rustdoc or inline tests;
#   * every row has seven columns, a valid Level 1/Stable (0.x) level,
#     non-empty cells, no TODO-style placeholders, and evidence limited to
#     current official examples, rustdoc or inline tests;
#   * example README lists all official examples and contains no stale
#     RichTextEditor capability claims.
#
# Usage:
#   pwsh -NoProfile -File scripts/check-component-catalog.ps1
#   pwsh -NoProfile -File scripts/check-component-catalog.ps1 -SelfTest
# Exit code: 0 = clean; 1 = violation or guard error.

param(
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$stableLevel = 'Level 1 / Stable (0.x)'
$startMarker = '<!-- component-quality-matrix:start -->'
$endMarker = '<!-- component-quality-matrix:end -->'
$placeholders = @('TODO', 'TBD', 'FIXME', 'N/A', '待定', '待补', '未知', '???')
$staleRichTextClaims = @(
    '无 IME composition',
    '无鼠标点击光标命中',
    '按逻辑行而非折行视觉行移动'
)

function Get-PublicModules {
    param([string[]]$Lines)

    $modules = New-Object 'System.Collections.Generic.List[string]'
    foreach ($line in @($Lines)) {
        $match = [regex]::Match($line, '^\s*pub\s+mod\s+([a-z][a-z0-9_]*)\s*;')
        if ($match.Success -and $match.Groups[1].Value -ne 'prelude') {
            [void]$modules.Add($match.Groups[1].Value)
        }
    }
    return @($modules.ToArray())
}

function Get-MatrixData {
    param(
        [string[]]$Lines,
        [string]$StartMarker = $startMarker,
        [string]$EndMarker = $endMarker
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
            if ($inside) {
                [void]$errors.Add("line $($index + 1): start marker appears while already inside matrix")
            }
            $inside = $true
            continue
        }
        if ($trimmed -eq $EndMarker) {
            $endCount++
            if (-not $inside) {
                [void]$errors.Add("line $($index + 1): end marker has no matching start marker")
            }
            $inside = $false
            continue
        }
        if (-not $inside) { continue }
        if (-not $trimmed.StartsWith('|')) { continue }
        if (-not $trimmed.EndsWith('|') -or $trimmed.Length -lt 2) {
            [void]$errors.Add("line $($index + 1): table row must start and end with |")
            continue
        }

        $inner = $trimmed.Substring(1, $trimmed.Length - 2)
        $cells = @($inner.Split('|') | ForEach-Object { $_.Trim() })
        if ($cells.Count -gt 0 -and $cells[0] -eq '模块') { continue }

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
        [void]$errors.Add("matrix start marker count is $startCount (expected 1)")
    }
    if ($endCount -ne 1) {
        [void]$errors.Add("matrix end marker count is $endCount (expected 1)")
    }
    if ($inside) {
        [void]$errors.Add('matrix start marker is not closed before end of file')
    }

    return [pscustomobject]@{
        Rows = @($rows.ToArray())
        Errors = @($errors.ToArray())
    }
}

function Get-OverviewData {
    param([string[]]$Lines)

    $rows = New-Object 'System.Collections.Generic.List[object]'
    $errors = New-Object 'System.Collections.Generic.List[string]'
    $inside = $false

    for ($index = 0; $index -lt $Lines.Length; $index++) {
        $trimmed = $Lines[$index].Trim()
        if ($trimmed -match '^##\s+2\.') {
            $inside = $true
            continue
        }
        if ($trimmed -match '^##\s+5\.') {
            $inside = $false
            continue
        }
        if (-not $inside -or -not $trimmed.StartsWith('|')) { continue }
        if (-not $trimmed.EndsWith('|') -or $trimmed.Length -lt 2) {
            [void]$errors.Add("line $($index + 1): overview table row must start and end with |")
            continue
        }

        $inner = $trimmed.Substring(1, $trimmed.Length - 2)
        $cells = @($inner.Split('|') | ForEach-Object { $_.Trim() })
        if ($cells.Count -gt 0 -and $cells[0] -eq '模块') { continue }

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

    return [pscustomobject]@{
        Rows = @($rows.ToArray())
        Errors = @($errors.ToArray())
    }
}

function Get-EvidenceCellIssues {
    param(
        [string]$Module,
        [string]$Evidence,
        [string[]]$ExampleNames
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $allowedExampleTokens = @('rustdoc') + @($ExampleNames)
    $hasAcceptedEvidence = $Evidence.Contains('单测')
    $tokens = @(
        [regex]::Matches($Evidence, '(?<![A-Za-z0-9_])[a-z][a-z0-9_]*(?![A-Za-z0-9_])') |
            ForEach-Object { $_.Value } |
            Sort-Object -Unique
    )
    foreach ($token in $tokens) {
        if ($allowedExampleTokens -notcontains $token) {
            [void]$issues.Add("${Module}: unsupported current-example/evidence token '$token'")
        }
        elseif ($ExampleNames -contains $token -or $token -eq 'rustdoc') {
            $hasAcceptedEvidence = $true
        }
    }
    if (-not $hasAcceptedEvidence) {
        [void]$issues.Add("${Module}: evidence cell must cite a current official example, rustdoc or 单测")
    }
    return @($issues.ToArray())
}

function Get-OverviewIssues {
    param(
        [string[]]$Modules,
        [object[]]$Rows,
        [string[]]$ExampleNames
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $moduleSet = @{}
    foreach ($module in @($Modules)) {
        $moduleSet[$module] = $true
    }

    $seen = @{}
    foreach ($row in @($Rows)) {
        $cells = @($row.Cells)
        $location = if ($null -ne $row.Line -and $row.Line -gt 0) { "line $($row.Line)" } else { 'overview row' }
        if ($cells.Count -ne 4) {
            [void]$issues.Add("${location}: overview row expected 4 columns, got $($cells.Count)")
            continue
        }

        $moduleMatch = [regex]::Match($cells[0], '^`([a-z][a-z0-9_]*)`$')
        if (-not $moduleMatch.Success) {
            [void]$issues.Add("${location}: overview module cell must contain exactly one backticked module name")
            continue
        }
        $module = $moduleMatch.Groups[1].Value

        if ($seen.ContainsKey($module)) {
            [void]$issues.Add("${location}: duplicate overview row for module $module")
        }
        $seen[$module] = $true
        if (-not $moduleSet.ContainsKey($module)) {
            [void]$issues.Add("${location}: unknown overview widget module $module")
        }

        foreach ($evidenceIssue in @(Get-EvidenceCellIssues -Module $module -Evidence $cells[2] -ExampleNames $ExampleNames)) {
            [void]$issues.Add($evidenceIssue)
        }
    }

    foreach ($module in @($Modules | Sort-Object -Unique)) {
        if (-not $seen.ContainsKey($module)) {
            [void]$issues.Add("overview tables are missing public module $module")
        }
    }

    return @($issues.ToArray())
}

function Get-ComponentMatrixIssues {
    param(
        [string[]]$Modules,
        [object[]]$Rows,
        [string[]]$ExampleNames
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    $moduleSet = @{}
    foreach ($module in @($Modules)) {
        $moduleSet[$module] = $true
    }

    $seen = @{}
    foreach ($row in @($Rows)) {
        $cells = @($row.Cells)
        $location = if ($null -ne $row.Line -and $row.Line -gt 0) { "line $($row.Line)" } else { 'matrix row' }
        if ($cells.Count -ne 7) {
            [void]$issues.Add("${location}: expected 7 columns, got $($cells.Count)")
            continue
        }

        $moduleMatch = [regex]::Match($cells[0], '^`([a-z][a-z0-9_]*)`$')
        if (-not $moduleMatch.Success) {
            [void]$issues.Add("${location}: module cell must contain exactly one backticked module name")
            continue
        }
        $module = $moduleMatch.Groups[1].Value

        if ($seen.ContainsKey($module)) {
            [void]$issues.Add("${location}: duplicate matrix row for module $module")
        }
        $seen[$module] = $true

        if (-not $moduleSet.ContainsKey($module)) {
            [void]$issues.Add("${location}: unknown widget module $module")
        }

        if ($cells[1] -ne $stableLevel) {
            [void]$issues.Add("${module}: stable level must be exactly '$stableLevel'")
        }

        for ($column = 2; $column -le 6; $column++) {
            $value = $cells[$column]
            if ([string]::IsNullOrWhiteSpace($value)) {
                [void]$issues.Add("${module}: column $($column + 1) is empty")
                continue
            }
            foreach ($placeholder in $placeholders) {
                if ($value -match [regex]::Escape($placeholder)) {
                    [void]$issues.Add("${module}: column $($column + 1) contains placeholder '$placeholder'")
                }
            }
        }

        foreach ($evidenceIssue in @(Get-EvidenceCellIssues -Module $module -Evidence $cells[6] -ExampleNames $ExampleNames)) {
            [void]$issues.Add($evidenceIssue)
        }
    }

    foreach ($module in @($Modules | Sort-Object -Unique)) {
        if (-not $seen.ContainsKey($module)) {
            [void]$issues.Add("missing matrix row for public module $module")
        }
    }

    return @($issues.ToArray())
}

function Get-ExamplesReadmeIssues {
    param(
        [string]$Text,
        [string[]]$ExampleNames
    )

    $issues = New-Object 'System.Collections.Generic.List[string]'
    foreach ($phrase in $staleRichTextClaims) {
        if ($Text.Contains($phrase)) {
            [void]$issues.Add("examples/README.md contains stale RichTextEditor claim: $phrase")
        }
    }
    foreach ($example in @($ExampleNames)) {
        $quoted = '`' + $example + '`'
        if (-not $Text.Contains($quoted)) {
            [void]$issues.Add("examples/README.md does not document official example $example")
        }
    }
    return @($issues.ToArray())
}

function New-MatrixRow {
    param(
        [string]$Module,
        [string]$Example,
        [string]$Stable = $script:stableLevel,
        [string]$Keyboard = '可聚焦；Enter/Space 激活；鼠标点击',
        [string]$A11y = 'Role::BUTTON；action click；无虚拟子节点',
        [string]$Theme = 'Theme + scale',
        [string]$Limit = '单行标签；无隐藏状态'
    )
    $tick = [char]96
    return [pscustomobject]@{
        Line = 1
        Cells = @(
            "$tick$Module$tick",
            $Stable,
            $Keyboard,
            $A11y,
            $Theme,
            $Limit,
            $Example
        )
    }
}

function Assert-MatrixRejected {
    param(
        [string]$Name,
        [object[]]$Rows,
        [string[]]$Modules,
        [string[]]$Examples,
        [string]$Expected
    )

    $issues = @(Get-ComponentMatrixIssues -Modules $Modules -Rows $Rows -ExampleNames $Examples)
    if (-not ($issues | Where-Object { $_ -like "*$Expected*" })) {
        Write-Host ("[component-catalog] SELFTEST FAIL: {0} was not rejected with '{1}'" -f $Name, $Expected)
        return $false
    }
    return $true
}

function Invoke-SelfTest {
    $modules = @(Get-PublicModules -Lines @(
        'pub mod button;',
        'pub mod label;',
        'pub mod form;',
        'pub mod prelude {'
    ))
    if (($modules -join ',') -ne 'button,label,form') {
        Write-Host '[component-catalog] SELFTEST FAIL: public module extraction'
        return $false
    }

    $examples = @('hello', 'component_gallery')
    $validRows = @(
        New-MatrixRow -Module 'button' -Example 'hello / 单测'
        New-MatrixRow -Module 'label' -Example 'component_gallery'
        New-MatrixRow -Module 'form' -Example 'rustdoc（无独立单测）'
    )
    $validIssues = @(Get-ComponentMatrixIssues -Modules $modules -Rows $validRows -ExampleNames $examples)
    if ($validIssues.Count -ne 0) {
        Write-Host ("[component-catalog] SELFTEST FAIL: valid sample rejected: {0}" -f $validIssues[0])
        return $false
    }

    $missing = @($validRows | Where-Object { $_.Cells[0] -notmatch 'label' })
    if (-not (Assert-MatrixRejected -Name 'missing module' -Rows $missing -Modules $modules -Examples $examples -Expected 'missing matrix row')) { return $false }

    $duplicate = @($validRows) + @($validRows[0])
    if (-not (Assert-MatrixRejected -Name 'duplicate module' -Rows $duplicate -Modules $modules -Examples $examples -Expected 'duplicate matrix row')) { return $false }

    $unknown = @($validRows) + @(New-MatrixRow -Module 'mystery' -Example 'hello')
    if (-not (Assert-MatrixRejected -Name 'unknown module' -Rows $unknown -Modules $modules -Examples $examples -Expected 'unknown widget module')) { return $false }

    $badColumns = @(
        [pscustomobject]@{ Line = 99; Cells = @('`button`', $stableLevel, 'Enter/Space', 'Role', 'Theme', 'limit') }
    )
    if (-not (Assert-MatrixRejected -Name 'wrong column count' -Rows $badColumns -Modules $modules -Examples $examples -Expected 'expected 7 columns')) { return $false }

    $badStable = @(
        New-MatrixRow -Module 'button' -Example 'hello' -Stable 'Stable'
        New-MatrixRow -Module 'label' -Example 'component_gallery'
        New-MatrixRow -Module 'form' -Example 'rustdoc'
    )
    if (-not (Assert-MatrixRejected -Name 'bad stable level' -Rows $badStable -Modules $modules -Examples $examples -Expected 'stable level must be exactly')) { return $false }

    $emptyCell = @(
        New-MatrixRow -Module 'button' -Example 'hello' -A11y ''
        New-MatrixRow -Module 'label' -Example 'component_gallery'
        New-MatrixRow -Module 'form' -Example 'rustdoc'
    )
    if (-not (Assert-MatrixRejected -Name 'empty cell' -Rows $emptyCell -Modules $modules -Examples $examples -Expected 'is empty')) { return $false }

    $placeholder = @(
        New-MatrixRow -Module 'button' -Example 'hello' -Limit 'TODO'
        New-MatrixRow -Module 'label' -Example 'component_gallery'
        New-MatrixRow -Module 'form' -Example 'rustdoc'
    )
    if (-not (Assert-MatrixRejected -Name 'placeholder text' -Rows $placeholder -Modules $modules -Examples $examples -Expected "placeholder 'TODO'")) { return $false }

    $archivedExample = @(
        New-MatrixRow -Module 'button' -Example 'static_page'
        New-MatrixRow -Module 'label' -Example 'component_gallery'
        New-MatrixRow -Module 'form' -Example 'rustdoc'
    )
    if (-not (Assert-MatrixRejected -Name 'archived example token' -Rows $archivedExample -Modules $modules -Examples $examples -Expected 'unsupported current-example/evidence token')) { return $false }

    $noEvidence = @(
        New-MatrixRow -Module 'button' -Example '无'
        New-MatrixRow -Module 'label' -Example 'component_gallery'
        New-MatrixRow -Module 'form' -Example 'rustdoc'
    )
    if (-not (Assert-MatrixRejected -Name 'missing evidence' -Rows $noEvidence -Modules $modules -Examples $examples -Expected 'evidence cell must cite')) { return $false }

    $sampleCatalog = @(
        '# sample',
        $startMarker,
        '| 模块 | 稳定级别 | 键盘/焦点与输入 | 无障碍 | Theme / DPI | 已知限制 | 当前示例 / 证据 |',
        '|---|---|---|---|---|---|---|',
        ('| `button` | {0} | Enter/Space | Role::BUTTON; click | Theme + scale | 单行标签 | hello / 单测 |' -f $stableLevel),
        ('| `label` | {0} | 只读 | Role::TEXT; set_text | Theme | 单行 | component_gallery |' -f $stableLevel),
        ('| `form` | {0} | 非 Widget | 无 role | 无 | 无独立单测 | rustdoc（无独立单测） |' -f $stableLevel),
        $endMarker
    )
    $matrix = Get-MatrixData -Lines $sampleCatalog
    if ($matrix.Errors.Count -ne 0 -or $matrix.Rows.Count -ne 3) {
        Write-Host '[component-catalog] SELFTEST FAIL: matrix extraction'
        return $false
    }

    $sampleOverview = @(
        '## 2. 输入与表单',
        '| 模块 | 公开类型 | 示例 | 说明 |',
        '|---|---|---|---|',
        '| `button` | Button | hello / 单测 | 按钮 |',
        '| `label` | TextLabel | component_gallery | 标签 |',
        '| `form` | Form | rustdoc（无独立单测） | 表单 |',
        '## 5. Feature 矩阵'
    )
    $overview = Get-OverviewData -Lines $sampleOverview
    if ($overview.Errors.Count -ne 0 -or $overview.Rows.Count -ne 3) {
        Write-Host '[component-catalog] SELFTEST FAIL: overview extraction'
        return $false
    }
    if (@(Get-OverviewIssues -Modules $modules -Rows @($overview.Rows) -ExampleNames $examples).Count -ne 0) {
        Write-Host '[component-catalog] SELFTEST FAIL: valid overview rejected'
        return $false
    }
    $staleOverviewRows = @($overview.Rows)
    $staleOverviewRows[2] = [pscustomobject]@{
        Line = 9
        Cells = @('`form`', 'Form', 'old_fake_example', '表单')
    }
    if (@(Get-OverviewIssues -Modules $modules -Rows $staleOverviewRows -ExampleNames $examples).Count -eq 0) {
        Write-Host '[component-catalog] SELFTEST FAIL: stale overview example was accepted'
        return $false
    }
    if (@(Get-OverviewIssues -Modules $modules -Rows @($overview.Rows | Select-Object -First 2) -ExampleNames $examples).Count -eq 0) {
        Write-Host '[component-catalog] SELFTEST FAIL: overview missing module was accepted'
        return $false
    }

    $unclosed = Get-MatrixData -Lines @($startMarker, '| `button` |')
    if ($unclosed.Errors.Count -eq 0) {
        Write-Host '[component-catalog] SELFTEST FAIL: unclosed marker was accepted'
        return $false
    }

    $goodReadme = '`hello` `component_gallery` RichTextEditor 已支持 IME composition/preedit。'
    if (@(Get-ExamplesReadmeIssues -Text $goodReadme -ExampleNames $examples).Count -ne 0) {
        Write-Host '[component-catalog] SELFTEST FAIL: clean example README rejected'
        return $false
    }
    $staleReadme = '`hello` `component_gallery` 无 IME composition 接入'
    if (@(Get-ExamplesReadmeIssues -Text $staleReadme -ExampleNames $examples).Count -eq 0) {
        Write-Host '[component-catalog] SELFTEST FAIL: stale RichTextEditor claim was accepted'
        return $false
    }

    Write-Host '[component-catalog] SELFTEST OK: module extraction, overview/matrix positive and negative cases, and README checks'
    return $true
}

if ($SelfTest) {
    if (Invoke-SelfTest) { exit 0 }
    exit 1
}

$libPath = Join-Path $root 'crates/y901-widgets/src/lib.rs'
$catalogPath = Join-Path $root 'docs/COMPONENT_CATALOG.md'
$examplesReadmePath = Join-Path $root 'examples/README.md'
$examplesDir = Join-Path $root 'crates/y901/examples'

$failures = New-Object 'System.Collections.Generic.List[string]'
foreach ($required in @($libPath, $catalogPath, $examplesReadmePath, $examplesDir)) {
    if (-not (Test-Path -LiteralPath $required)) {
        [void]$failures.Add("missing required path: $required")
    }
}

if ($failures.Count -gt 0) {
    Write-Host ("[component-catalog] FAIL: {0} issue(s)" -f $failures.Count)
    foreach ($failure in $failures) { Write-Host "  - $failure" }
    exit 1
}

$libLines = [System.IO.File]::ReadAllLines($libPath)
$modules = @(Get-PublicModules -Lines $libLines)
if ($modules.Count -eq 0) {
    [void]$failures.Add('no public widget modules found in crates/y901-widgets/src/lib.rs')
}

foreach ($module in @($modules | Sort-Object -Unique)) {
    $flatSource = Join-Path $root "crates/y901-widgets/src/$module.rs"
    $moduleSource = Join-Path $root "crates/y901-widgets/src/$module/mod.rs"
    if (-not (Test-Path -LiteralPath $flatSource -PathType Leaf) -and
        -not (Test-Path -LiteralPath $moduleSource -PathType Leaf)) {
        [void]$failures.Add("missing widget module source for $module")
    }
}

$exampleFiles = @(
    Get-ChildItem -LiteralPath $examplesDir -File -Filter '*.rs' |
        Sort-Object Name
)
$exampleNames = @($exampleFiles | ForEach-Object { $_.BaseName })
if ($exampleNames.Count -eq 0) {
    [void]$failures.Add('no official examples found in crates/y901/examples')
}

$catalogLines = [System.IO.File]::ReadAllLines($catalogPath)
$overview = Get-OverviewData -Lines $catalogLines
foreach ($error in @($overview.Errors)) {
    [void]$failures.Add("docs/COMPONENT_CATALOG.md: $error")
}
if ($overview.Errors.Count -eq 0) {
    foreach ($issue in @(Get-OverviewIssues -Modules $modules -Rows @($overview.Rows) -ExampleNames $exampleNames)) {
        [void]$failures.Add("docs/COMPONENT_CATALOG.md: $issue")
    }
}

$matrix = Get-MatrixData -Lines $catalogLines
foreach ($error in @($matrix.Errors)) {
    [void]$failures.Add("docs/COMPONENT_CATALOG.md: $error")
}
if ($matrix.Errors.Count -eq 0) {
    foreach ($issue in @(Get-ComponentMatrixIssues -Modules $modules -Rows @($matrix.Rows) -ExampleNames $exampleNames)) {
        [void]$failures.Add("docs/COMPONENT_CATALOG.md: $issue")
    }
}

$examplesReadme = [System.IO.File]::ReadAllText($examplesReadmePath)
foreach ($issue in @(Get-ExamplesReadmeIssues -Text $examplesReadme -ExampleNames $exampleNames)) {
    [void]$failures.Add($issue)
}

if ($failures.Count -gt 0) {
    Write-Host ("[component-catalog] FAIL: {0} issue(s)" -f $failures.Count)
    foreach ($failure in $failures) {
        Write-Host ("  - {0}" -f $failure)
    }
    exit 1
}

Write-Host ("[component-catalog] OK: {0} public modules, {1} overview rows, {2} matrix rows, {3} official examples, stable level '{4}'" -f `
    $modules.Count, $overview.Rows.Count, $matrix.Rows.Count, $exampleNames.Count, $stableLevel)
exit 0
