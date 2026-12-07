# 图集压力 / 热集重光栅化 / 上传次数门禁。
#
# 用法：
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-atlas.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-atlas.ps1 -Quick
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-atlas.ps1 -Strict
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-atlas.ps1 -Quick -Strict
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-atlas.ps1 -SelfTest
#
# 退出码：
#   0 = 通过
#   1 = JSON 契约/预算失败，或 cargo 已执行但测试断言失败
#   2 = 构建/环境失败（包括没有 test result、cargo 不在 PATH）
#
# 预算的唯一来源是 `y901_render::atlas_pressure::LIMITS`。脚本每次都会从源码
# 读取同一组常量并镜像校验，不维护第二套数值；Quick 只缩短冷集轮次/批大小，
# 不降低预算。`-Strict` 额外校验逐帧证据和总量恒等式。
[CmdletBinding()]
param(
    [switch]$Quick,
    [switch]$Strict,
    [switch]$SelfTest,
    [ValidatePattern('^[A-Za-z0-9._-]+$')]
    [string]$EvidenceName = 'perf-atlas',
    [string]$EvidenceDir = 'target/perf-atlas'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$sourcePath = Join-Path $root 'crates/y901-render/src/atlas_pressure.rs'
$evidenceRoot = if ([System.IO.Path]::IsPathRooted($EvidenceDir)) {
    $EvidenceDir
} else {
    Join-Path $root $EvidenceDir
}
$logPath = Join-Path $evidenceRoot "$EvidenceName.log"
$jsonPath = Join-Path $evidenceRoot "$EvidenceName.json"

$limitKeys = @(
    'max_hot_phase_rerasterization_rects',
    'max_after_cold_hot_recovery_rects_per_frame',
    'max_evictions_per_frame',
    'max_dirty_rects_per_frame',
    'max_upload_batches_per_frame',
    'max_upload_bytes_per_frame',
    'max_reset_batches',
    'full_atlas_dirty_frame_margin'
)

$QuickWorkload = [pscustomobject]([ordered]@{
    Name         = 'quick'
    ColdBatch    = 8
    SteadyRounds = 1
})
$FullWorkload = [pscustomobject]([ordered]@{
    Name         = 'full'
    ColdBatch    = 4
    SteadyRounds = 3
})

# 两档预算都不另造阈值：所有数值最终来自源码 LIMITS。Strict 只是把
# 逐帧证据和总量恒等式也变成失败条件。
$QuickBudgets = [pscustomobject]([ordered]@{
    Name                 = 'quick'
    ValidateFrameEvidence = $false
    RequireExactTotals    = $false
})
$StrictBudgets = [pscustomobject]([ordered]@{
    Name                 = 'strict'
    ValidateFrameEvidence = $true
    RequireExactTotals    = $true
})

$script:LogLines = [System.Collections.Generic.List[string]]::new()

function Say {
    param([string]$Text = '')
    $script:LogLines.Add($Text)
    Write-Host $Text
}

function Add-RawOutput {
    param([string]$Text)
    foreach ($line in ($Text -split "`r?`n")) {
        $script:LogLines.Add($line)
    }
}

function Invoke-NativeCapture {
    param(
        [string]$FilePath,
        [string[]]$Arguments
    )
    $stdoutPath = [System.IO.Path]::GetTempFileName()
    $stderrPath = [System.IO.Path]::GetTempFileName()
    $argString = ($Arguments | ForEach-Object {
        if ($_ -match '[\s"]') {
            '"' + ($_ -replace '"', '\"') + '"'
        } else {
            $_
        }
    }) -join ' '
    try {
        $process = Start-Process `
            -FilePath $FilePath `
            -ArgumentList $argString `
            -WorkingDirectory $root `
            -RedirectStandardOutput $stdoutPath `
            -RedirectStandardError $stderrPath `
            -NoNewWindow `
            -Wait `
            -PassThru
        $stdout = [System.IO.File]::ReadAllText($stdoutPath, [System.Text.Encoding]::UTF8)
        $stderr = [System.IO.File]::ReadAllText($stderrPath, [System.Text.Encoding]::UTF8)
        $output = $stdout
        if ($stderr.Length -gt 0) {
            if ($output.Length -gt 0 -and -not $output.EndsWith("`n")) {
                $output += "`n"
            }
            $output += $stderr
        }
        return [pscustomobject]@{
            Output   = $output
            ExitCode = [int]$process.ExitCode
        }
    } finally {
        Remove-Item -LiteralPath $stdoutPath, $stderrPath -Force -ErrorAction SilentlyContinue
    }
}

function Get-Field {
    param(
        [object]$Object,
        [string]$Name
    )
    if ($null -eq $Object) { return $null }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

function Add-Failure {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [string]$Message
    )
    if ($Failures.Count -lt 100) {
        $Failures.Add($Message)
    }
}

function Get-RequiredProperty {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [object]$Object,
        [string]$Name,
        [string]$Label
    )
    if ($null -eq $Object) {
        Add-Failure $Failures "$Label parent object missing"
        return $null
    }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) {
        Add-Failure $Failures "$Label missing"
        return $null
    }
    return $property.Value
}

function Get-RequiredNumber {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [object]$Object,
        [string]$Name,
        [string]$Label
    )
    $value = Get-RequiredProperty $Failures $Object $Name $Label
    if ($null -eq $value) { return $null }
    try {
        return [double]$value
    } catch {
        Add-Failure $Failures "$Label is not numeric: $value"
        return $null
    }
}

function Get-RequiredBool {
    param(
        [System.Collections.Generic.List[string]]$Failures,
        [object]$Object,
        [string]$Name,
        [string]$Label
    )
    $value = Get-RequiredProperty $Failures $Object $Name $Label
    if ($null -eq $value) { return $null }
    if ($value -isnot [bool]) {
        Add-Failure $Failures "$Label is not boolean: $value"
        return $null
    }
    return [bool]$value
}

function Get-AtlasSourceContract {
    if (-not (Test-Path -LiteralPath $sourcePath)) {
        throw "source file missing: $sourcePath"
    }
    $text = Get-Content -LiteralPath $sourcePath -Raw
    $schemaMatch = [regex]::Match(
        $text,
        'pub\s+const\s+ATLAS_PRESSURE_SCHEMA_VERSION\s*:\s*u16\s*=\s*(\d+)\s*;'
    )
    if (-not $schemaMatch.Success) {
        throw 'ATLAS_PRESSURE_SCHEMA_VERSION not found in source'
    }
    $limits = [ordered]@{}
    foreach ($key in $limitKeys) {
        $pattern = '(?m)^\s*' + [regex]::Escape($key) + '\s*:\s*([0-9_]+)\s*,'
        $match = [regex]::Match($text, $pattern)
        if (-not $match.Success) {
            throw "LIMITS field $key not found in source"
        }
        $limits[$key] = [uint64](($match.Groups[1].Value) -replace '_', '')
    }
    return [pscustomobject]@{
        SchemaVersion = [int]$schemaMatch.Groups[1].Value
        Limits        = [pscustomobject]$limits
    }
}

function Get-AtlasJsonLine {
    param([string]$Text)
    $lines = @($Text -split "`r?`n" | Where-Object {
        $_.StartsWith('ATLAS_PRESSURE_JSON=')
    })
    if ($lines.Count -eq 0) {
        return [pscustomobject]@{ Error = 'missing'; Line = $null; Count = 0 }
    }
    if ($lines.Count -gt 1) {
        return [pscustomobject]@{ Error = 'duplicate'; Line = $null; Count = $lines.Count }
    }
    return [pscustomobject]@{ Error = $null; Line = $lines[0]; Count = 1 }
}

function Get-TestResultSummary {
    param([string]$Text)
    $pattern = 'test result:\s+(?<status>ok|FAILED)\.\s+(?<passed>\d+)\s+passed;\s+' +
        '(?<failed>\d+)\s+failed;\s+(?<ignored>\d+)\s+ignored;\s+' +
        '(?<measured>\d+)\s+measured;\s+(?<filtered>\d+)\s+filtered out;'
    $matches = [regex]::Matches($Text, $pattern)
    if ($matches.Count -eq 0) { return $null }
    $summary = [pscustomobject]@{
        ResultLines = $matches.Count
        Passed      = 0
        Failed      = 0
        Ignored     = 0
        Measured    = 0
        FilteredOut = 0
    }
    foreach ($match in $matches) {
        $summary.Passed += [int]$match.Groups['passed'].Value
        $summary.Failed += [int]$match.Groups['failed'].Value
        $summary.Ignored += [int]$match.Groups['ignored'].Value
        $summary.Measured += [int]$match.Groups['measured'].Value
        $summary.FilteredOut += [int]$match.Groups['filtered'].Value
    }
    return $summary
}

function Test-AtlasExecutionResult {
    param([object]$Summary)
    $failures = [System.Collections.Generic.List[string]]::new()
    if ($null -eq $Summary) {
        Add-Failure $failures 'cargo test result line missing'
        return $failures
    }
    if ([int]$Summary.ResultLines -ne 1) {
        Add-Failure $failures "cargo test result lines=$($Summary.ResultLines), expected=1"
    }
    if ([int]$Summary.Passed -le 0) {
        Add-Failure $failures 'cargo test executed 0 passing tests'
    }
    if ([int]$Summary.Failed -ne 0) {
        Add-Failure $failures "cargo test failed=$($Summary.Failed)"
    }
    if ([int]$Summary.FilteredOut -ne 0) {
        Add-Failure $failures "cargo test filtered out=$($Summary.FilteredOut), expected=0"
    }
    return $failures
}

function Test-AtlasRun {
    param(
        [object]$Run,
        [int]$SourceSchemaVersion,
        [object]$SourceLimits,
        [object]$Budget
    )
    $failures = [System.Collections.Generic.List[string]]::new()
    if ($null -eq $Run) {
        Add-Failure $failures 'ATLAS_PRESSURE_JSON parsed to null'
        return $failures
    }

    $schema = Get-RequiredNumber $failures $Run 'schema_version' 'schema_version'
    if ($null -ne $schema -and [int]$schema -ne $SourceSchemaVersion) {
        Add-Failure $failures "schema_version=$schema, source=$SourceSchemaVersion"
    }
    $testName = Get-RequiredProperty $failures $Run 'test' 'test'
    if ($testName -ne 'atlas_pressure_hot_set_never_blanks_or_thrashes') {
        Add-Failure $failures "test=$testName, expected atlas_pressure_hot_set_never_blanks_or_thrashes"
    }

    $limits = Get-RequiredProperty $failures $Run 'limits' 'limits'
    if ($null -ne $limits) {
        foreach ($key in $limitKeys) {
            $measured = Get-RequiredNumber $failures $limits $key "limits.$key"
            $source = Get-Field $SourceLimits $key
            if ($null -eq $source) {
                Add-Failure $failures "source LIMITS.$key missing"
            } elseif ($null -ne $measured -and [uint64]$measured -ne [uint64]$source) {
                Add-Failure $failures "limits.$key=$measured, source=$source"
            }
        }
    }

    $atlasSize = Get-RequiredNumber $failures $Run 'atlas_size' 'atlas_size'
    $frames = Get-RequiredNumber $failures $Run 'frames' 'frames'
    $hotSlots = Get-RequiredNumber $failures $Run 'hot_slots' 'hot_slots'
    $coldSlots = Get-RequiredNumber $failures $Run 'cold_slots' 'cold_slots'
    $coldBatch = Get-RequiredNumber $failures $Run 'cold_batch' 'cold_batch'
    $steadyRounds = Get-RequiredNumber $failures $Run 'steady_rounds' 'steady_rounds'
    $workingSetArea = Get-RequiredNumber $failures $Run 'working_set_area' 'working_set_area'
    $atlasArea = Get-RequiredNumber $failures $Run 'atlas_area' 'atlas_area'
    $pressureRatio = Get-RequiredNumber $failures $Run 'pressure_ratio' 'pressure_ratio'
    $totalEvictions = Get-RequiredNumber $failures $Run 'total_evictions' 'total_evictions'
    $maxEvictions = Get-RequiredNumber $failures $Run 'max_evictions_per_frame' 'max_evictions_per_frame'
    $maxDirty = Get-RequiredNumber $failures $Run 'max_dirty_rects_per_frame' 'max_dirty_rects_per_frame'
    $hotDirty = Get-RequiredNumber $failures $Run 'hot_phase_rerasterization_rects' 'hot_phase_rerasterization_rects'
    $maxHotDirty = Get-RequiredNumber $failures $Run 'max_hot_phase_rerasterization_rects_per_frame' 'max_hot_phase_rerasterization_rects_per_frame'
    $maxVerifyDirty = Get-RequiredNumber $failures $Run 'max_after_cold_hot_recovery_rects_per_frame' 'max_after_cold_hot_recovery_rects_per_frame'
    $hotMismatches = Get-RequiredNumber $failures $Run 'hot_pixel_mismatches' 'hot_pixel_mismatches'
    $fullAtlasFrames = Get-RequiredNumber $failures $Run 'full_atlas_dirty_frames' 'full_atlas_dirty_frames'
    $takeDirtyCalls = Get-RequiredNumber $failures $Run 'take_dirty_calls' 'take_dirty_calls'
    $uploadBatches = Get-RequiredNumber $failures $Run 'upload_batches' 'upload_batches'
    $resetBatches = Get-RequiredNumber $failures $Run 'reset_batches' 'reset_batches'
    $atlasUpdates = Get-RequiredNumber $failures $Run 'atlas_updates' 'atlas_updates'
    $uploadBytes = Get-RequiredNumber $failures $Run 'upload_bytes' 'upload_bytes'
    $maxUploadBatches = Get-RequiredNumber $failures $Run 'max_upload_batches_per_frame' 'max_upload_batches_per_frame'
    $maxUploadBytes = Get-RequiredNumber $failures $Run 'max_upload_bytes_per_frame' 'max_upload_bytes_per_frame'

    if ($null -eq $frames -or $frames -lt 1 -or
        $null -eq $coldBatch -or $coldBatch -lt 1 -or
        $null -eq $steadyRounds -or $steadyRounds -lt 1 -or
        $null -eq $coldSlots -or $coldSlots -lt 1) {
        return $failures
    }
    $expectedFrames = [int]([math]::Ceiling($coldSlots / $coldBatch) * ($steadyRounds + 1))
    if ([int]$frames -ne $expectedFrames) {
        Add-Failure $failures "frames=$frames, expected workload frames=$expectedFrames"
    }
    if ($null -ne $hotSlots -and $hotSlots -lt 1) {
        Add-Failure $failures 'hot_slots must be > 0'
    }
    if ($null -ne $atlasSize -and
        $null -ne $atlasArea -and
        [uint64]$atlasArea -ne [uint64]($atlasSize * $atlasSize)) {
        Add-Failure $failures "atlas_area=$atlasArea, expected=$([uint64]($atlasSize * $atlasSize))"
    }
    if ($null -ne $workingSetArea -and $null -ne $atlasArea -and $workingSetArea -le $atlasArea) {
        Add-Failure $failures "working_set_area=$workingSetArea <= atlas_area=$atlasArea"
    }
    if ($null -ne $pressureRatio -and $pressureRatio -lt 1.0) {
        Add-Failure $failures "pressure_ratio=$pressureRatio < 1.0"
    }
    if ($null -ne $totalEvictions -and $totalEvictions -le 0) {
        Add-Failure $failures 'total_evictions must be > 0'
    }
    if ($null -ne $hotMismatches -and $hotMismatches -ne 0) {
        Add-Failure $failures "hot_pixel_mismatches=$hotMismatches, expected=0"
    }
    if ($null -ne $hotDirty -and $hotDirty -ne 0) {
        Add-Failure $failures "hot_phase_rerasterization_rects=$hotDirty, expected=0"
    }
    if ($null -ne $maxHotDirty -and $maxHotDirty -ne 0) {
        Add-Failure $failures "max_hot_phase_rerasterization_rects_per_frame=$maxHotDirty, expected=0"
    }

    $limitsObject = $limits
    $limitEvictions = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_evictions_per_frame' } else { $null }
    $limitDirty = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_dirty_rects_per_frame' } else { $null }
    $limitHotDirty = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_hot_phase_rerasterization_rects' } else { $null }
    $limitVerifyDirty = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_after_cold_hot_recovery_rects_per_frame' } else { $null }
    $limitBatches = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_upload_batches_per_frame' } else { $null }
    $limitBytes = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_upload_bytes_per_frame' } else { $null }
    $limitReset = if ($null -ne $limitsObject) { Get-Field $limitsObject 'max_reset_batches' } else { $null }
    $frameMargin = if ($null -ne $limitsObject) { Get-Field $limitsObject 'full_atlas_dirty_frame_margin' } else { $null }

    if ($null -ne $maxEvictions -and $null -ne $limitEvictions -and $maxEvictions -gt [double]$limitEvictions) {
        Add-Failure $failures "max_evictions_per_frame=$maxEvictions > limit=$limitEvictions"
    }
    if ($null -ne $maxDirty -and $null -ne $limitDirty -and $maxDirty -gt [double]$limitDirty) {
        Add-Failure $failures "max_dirty_rects_per_frame=$maxDirty > limit=$limitDirty"
    }
    if ($null -ne $maxVerifyDirty -and $null -ne $limitVerifyDirty -and $maxVerifyDirty -gt [double]$limitVerifyDirty) {
        Add-Failure $failures "max_after_cold_hot_recovery_rects_per_frame=$maxVerifyDirty > limit=$limitVerifyDirty"
    }
    if ($null -ne $maxUploadBatches -and $null -ne $limitBatches -and $maxUploadBatches -gt [double]$limitBatches) {
        Add-Failure $failures "max_upload_batches_per_frame=$maxUploadBatches > limit=$limitBatches"
    }
    if ($null -ne $maxUploadBytes -and $null -ne $limitBytes -and $maxUploadBytes -gt [double]$limitBytes) {
        Add-Failure $failures "max_upload_bytes_per_frame=$maxUploadBytes > limit=$limitBytes"
    }
    if ($null -ne $resetBatches -and $null -ne $limitReset -and $resetBatches -gt [double]$limitReset) {
        Add-Failure $failures "reset_batches=$resetBatches > limit=$limitReset"
    }
    if ($null -ne $fullAtlasFrames -and $null -ne $frameMargin) {
        $maxFullAtlasFrames = [math]::Floor([double]$frames / 2.0) + [double]$frameMargin
        if ($fullAtlasFrames -gt $maxFullAtlasFrames) {
            Add-Failure $failures "full_atlas_dirty_frames=$fullAtlasFrames > limit=$maxFullAtlasFrames"
        }
    }
    if ($null -ne $uploadBatches -and $uploadBatches -le 0) {
        Add-Failure $failures 'upload_batches must be > 0 (cold pressure produced no uploads)'
    }
    if ($null -ne $atlasUpdates -and $atlasUpdates -le 0) {
        Add-Failure $failures 'atlas_updates must be > 0 (cold pressure produced no dirty rects)'
    }
    if ($null -ne $uploadBytes -and $uploadBytes -le 0) {
        Add-Failure $failures 'upload_bytes must be > 0 (cold pressure produced no bytes)'
    }
    if ($null -ne $takeDirtyCalls -and $takeDirtyCalls -ne ($frames * 3)) {
        Add-Failure $failures "take_dirty_calls=$takeDirtyCalls, expected=$($frames * 3) (hot/cold/verify)"
    }

    $scenarios = Get-RequiredProperty $failures $Run 'scenarios' 'scenarios'
    if ($null -ne $scenarios) {
        $hot = Get-RequiredProperty $failures $scenarios 'hot_replay' 'scenarios.hot_replay'
        $cold = Get-RequiredProperty $failures $scenarios 'cold_insert' 'scenarios.cold_insert'
        $verify = Get-RequiredProperty $failures $scenarios 'hot_verify' 'scenarios.hot_verify'
        $frameTotal = Get-RequiredProperty $failures $scenarios 'frame_total' 'scenarios.frame_total'

        if ($null -ne $hot) {
            foreach ($field in @(
                'upload_batches',
                'reset_batches',
                'atlas_updates',
                'dirty_rects',
                'dirty_pixels',
                'upload_bytes',
                'full_atlas_updates',
                'max_upload_batches_per_frame',
                'max_dirty_rects_per_frame',
                'max_upload_bytes_per_frame'
            )) {
                $value = Get-RequiredNumber $failures $hot $field "scenarios.hot_replay.$field"
                if ($null -ne $value -and $value -ne 0) {
                    Add-Failure $failures "scenarios.hot_replay.$field=$value, expected=0"
                }
            }
        }
        if ($null -ne $verify) {
            foreach ($field in @('upload_batches', 'reset_batches', 'atlas_updates', 'dirty_rects', 'dirty_pixels', 'upload_bytes')) {
                $value = Get-RequiredNumber $failures $verify $field "scenarios.hot_verify.$field"
                if ($null -ne $value -and $value -ne 0) {
                    Add-Failure $failures "scenarios.hot_verify.$field=$value, expected=0"
                }
            }
            $verifyMaxDirty = Get-RequiredNumber $failures $verify 'max_dirty_rects_per_frame' 'scenarios.hot_verify.max_dirty_rects_per_frame'
            if ($null -ne $verifyMaxDirty -and $null -ne $limitVerifyDirty -and
                $verifyMaxDirty -gt [double]$limitVerifyDirty) {
                Add-Failure $failures "scenarios.hot_verify.max_dirty_rects_per_frame=$verifyMaxDirty > limit=$limitVerifyDirty"
            }
        }
        if ($null -ne $cold) {
            $coldBatches = Get-RequiredNumber $failures $cold 'upload_batches' 'scenarios.cold_insert.upload_batches'
            $coldRects = Get-RequiredNumber $failures $cold 'atlas_updates' 'scenarios.cold_insert.atlas_updates'
            $coldBytes = Get-RequiredNumber $failures $cold 'upload_bytes' 'scenarios.cold_insert.upload_bytes'
            $coldMaxBatches = Get-RequiredNumber $failures $cold 'max_upload_batches_per_frame' 'scenarios.cold_insert.max_upload_batches_per_frame'
            $coldMaxDirty = Get-RequiredNumber $failures $cold 'max_dirty_rects_per_frame' 'scenarios.cold_insert.max_dirty_rects_per_frame'
            $coldMaxBytes = Get-RequiredNumber $failures $cold 'max_upload_bytes_per_frame' 'scenarios.cold_insert.max_upload_bytes_per_frame'
            if ($null -ne $coldBatches -and $coldBatches -le 0) {
                Add-Failure $failures 'scenarios.cold_insert.upload_batches must be > 0'
            }
            if ($null -ne $coldRects -and $coldRects -le 0) {
                Add-Failure $failures 'scenarios.cold_insert.atlas_updates must be > 0'
            }
            if ($null -ne $coldBytes -and $coldBytes -le 0) {
                Add-Failure $failures 'scenarios.cold_insert.upload_bytes must be > 0'
            }
            if ($null -ne $coldMaxBatches -and $null -ne $limitBatches -and $coldMaxBatches -gt [double]$limitBatches) {
                Add-Failure $failures "scenarios.cold_insert.max_upload_batches_per_frame=$coldMaxBatches > limit=$limitBatches"
            }
            if ($null -ne $coldMaxDirty -and $null -ne $limitDirty -and $coldMaxDirty -gt [double]$limitDirty) {
                Add-Failure $failures "scenarios.cold_insert.max_dirty_rects_per_frame=$coldMaxDirty > limit=$limitDirty"
            }
            if ($null -ne $coldMaxBytes -and $null -ne $limitBytes -and $coldMaxBytes -gt [double]$limitBytes) {
                Add-Failure $failures "scenarios.cold_insert.max_upload_bytes_per_frame=$coldMaxBytes > limit=$limitBytes"
            }
        }

        if ($Budget.RequireExactTotals) {
            if ($null -ne $hot -and $null -ne $cold -and $null -ne $verify -and $null -ne $frameTotal) {
                $sumCalls = 0.0
                $sumBatches = 0.0
                $sumReset = 0.0
                $sumRects = 0.0
                $sumPixels = 0.0
                $sumBytes = 0.0
                foreach ($scenario in @($hot, $cold, $verify)) {
                    $sumCalls += [double](Get-Field $scenario 'take_dirty_calls')
                    $sumBatches += [double](Get-Field $scenario 'upload_batches')
                    $sumReset += [double](Get-Field $scenario 'reset_batches')
                    $sumRects += [double](Get-Field $scenario 'atlas_updates')
                    $sumPixels += [double](Get-Field $scenario 'dirty_pixels')
                    $sumBytes += [double](Get-Field $scenario 'upload_bytes')
                }
                $checks = @(
                    @('take_dirty_calls', $sumCalls),
                    @('upload_batches', $sumBatches),
                    @('reset_batches', $sumReset),
                    @('atlas_updates', $sumRects),
                    @('dirty_pixels', $sumPixels),
                    @('upload_bytes', $sumBytes)
                )
                foreach ($check in $checks) {
                    $field = [string]$check[0]
                    $expected = [double]$check[1]
                    $actual = Get-RequiredNumber $failures $frameTotal $field "scenarios.frame_total.$field"
                    if ($null -ne $actual -and $actual -ne $expected) {
                        Add-Failure $failures "scenarios.frame_total.$field=$actual, expected sum=$expected"
                    }
                    $top = Get-RequiredNumber $failures $Run $field $field
                    if ($null -ne $top -and $top -ne $expected) {
                        Add-Failure $failures "$field=$top, expected scenario sum=$expected"
                    }
                }
            }
        }
    }

    $frameEvidence = @($Run.frame_evidence)
    if ($Budget.ValidateFrameEvidence) {
        if ($frameEvidence.Count -ne [int]$frames) {
            Add-Failure $failures "frame_evidence.Count=$($frameEvidence.Count), expected=$frames"
        }
        $evidenceCalls = 0.0
        $evidenceBatches = 0.0
        $evidenceReset = 0.0
        $evidenceRects = 0.0
        $evidencePixels = 0.0
        $evidenceBytes = 0.0
        $fullAtlasEvidenceFrames = 0.0
        for ($frameIndex = 0; $frameIndex -lt $frameEvidence.Count; $frameIndex++) {
            if ($failures.Count -ge 100) { break }
            $entry = $frameEvidence[$frameIndex]
            $entryFailures = [System.Collections.Generic.List[string]]::new()
            $frameNumber = Get-RequiredNumber $entryFailures $entry 'frame' 'frame_evidence.frame'
            $hot = Get-RequiredProperty $entryFailures $entry 'hot' 'frame_evidence.hot'
            $cold = Get-RequiredProperty $entryFailures $entry 'cold' 'frame_evidence.cold'
            $verify = Get-RequiredProperty $entryFailures $entry 'verify' 'frame_evidence.verify'
            $total = Get-RequiredProperty $entryFailures $entry 'total' 'frame_evidence.total'
            if ($null -ne $frameNumber -and [int]$frameNumber -ne ($frameIndex + 1)) {
                Add-Failure $entryFailures "frame=$frameNumber, expected=$($frameIndex + 1)"
            }
            if ($null -ne $hot) {
                $hotDirtyValue = Get-RequiredNumber $entryFailures $hot 'dirty_rects' 'frame_evidence.hot.dirty_rects'
                $hotUpdates = Get-RequiredNumber $entryFailures $hot 'atlas_updates' 'frame_evidence.hot.atlas_updates'
                $hotBatches = Get-RequiredNumber $entryFailures $hot 'upload_batches' 'frame_evidence.hot.upload_batches'
                $hotBytes = Get-RequiredNumber $entryFailures $hot 'upload_bytes' 'frame_evidence.hot.upload_bytes'
                $hotReset = Get-RequiredBool $entryFailures $hot 'reset' 'frame_evidence.hot.reset'
                if ($null -ne $hotDirtyValue -and $hotDirtyValue -ne 0) {
                    Add-Failure $entryFailures 'hot.dirty_rects must be 0'
                }
                if ($null -ne $hotUpdates -and $hotUpdates -ne 0) {
                    Add-Failure $entryFailures 'hot.atlas_updates must be 0'
                }
                if ($null -ne $hotBatches -and $hotBatches -ne 0) {
                    Add-Failure $entryFailures 'hot.upload_batches must be 0'
                }
                if ($null -ne $hotBytes -and $hotBytes -ne 0) {
                    Add-Failure $entryFailures 'hot.upload_bytes must be 0'
                }
                if ($hotReset -eq $true) {
                    Add-Failure $entryFailures 'hot.reset must be false'
                }
            }
            if ($null -ne $cold) {
                $coldReset = Get-RequiredBool $entryFailures $cold 'reset' 'frame_evidence.cold.reset'
                $coldRects = Get-RequiredNumber $entryFailures $cold 'dirty_rects' 'frame_evidence.cold.dirty_rects'
                $coldPixels = Get-RequiredNumber $entryFailures $cold 'dirty_pixels' 'frame_evidence.cold.dirty_pixels'
                $coldBytes = Get-RequiredNumber $entryFailures $cold 'upload_bytes' 'frame_evidence.cold.upload_bytes'
                if ($null -ne $coldRects -and $null -ne $coldPixels -and $null -ne $coldBytes -and $null -ne $coldReset) {
                    if ($coldReset) {
                        $expectedBytes = [double]($atlasSize * $atlasSize * 4)
                    } else {
                        $expectedBytes = $coldPixels * 4.0
                    }
                    if ($coldBytes -ne $expectedBytes) {
                        Add-Failure $entryFailures "cold.upload_bytes=$coldBytes, expected=$expectedBytes"
                    }
                }
            }
            if ($null -ne $verify) {
                $verifyDirty = Get-RequiredNumber $entryFailures $verify 'dirty_rects' 'frame_evidence.verify.dirty_rects'
                $verifyBytes = Get-RequiredNumber $entryFailures $verify 'upload_bytes' 'frame_evidence.verify.upload_bytes'
                if ($null -ne $verifyDirty -and $verifyDirty -ne 0) {
                    Add-Failure $entryFailures 'verify.dirty_rects must be 0'
                }
                if ($null -ne $verifyBytes -and $verifyBytes -ne 0) {
                    Add-Failure $entryFailures 'verify.upload_bytes must be 0'
                }
            }
            if ($null -ne $total) {
                $totalCalls = Get-RequiredNumber $entryFailures $total 'take_dirty_calls' 'frame_evidence.total.take_dirty_calls'
                $totalBatches = Get-RequiredNumber $entryFailures $total 'upload_batches' 'frame_evidence.total.upload_batches'
                $totalReset = Get-RequiredNumber $entryFailures $total 'reset_batches' 'frame_evidence.total.reset_batches'
                $totalRects = Get-RequiredNumber $entryFailures $total 'dirty_rects' 'frame_evidence.total.dirty_rects'
                $totalPixels = Get-RequiredNumber $entryFailures $total 'dirty_pixels' 'frame_evidence.total.dirty_pixels'
                $totalBytes = Get-RequiredNumber $entryFailures $total 'upload_bytes' 'frame_evidence.total.upload_bytes'
                if ($null -ne $totalCalls -and $totalCalls -ne 3) {
                    Add-Failure $entryFailures 'total.take_dirty_calls must be 3'
                }
                if ($null -ne $totalBatches -and $null -ne $limitBatches -and $totalBatches -gt [double]$limitBatches) {
                    Add-Failure $entryFailures "total.upload_batches=$totalBatches > limit=$limitBatches"
                }
                if ($null -ne $totalRects -and $null -ne $limitDirty -and $totalRects -gt [double]$limitDirty) {
                    Add-Failure $entryFailures "total.dirty_rects=$totalRects > limit=$limitDirty"
                }
                if ($null -ne $totalBytes -and $null -ne $limitBytes -and $totalBytes -gt [double]$limitBytes) {
                    Add-Failure $entryFailures "total.upload_bytes=$totalBytes > limit=$limitBytes"
                }
                if ($null -ne $totalReset -and $null -ne $limitReset -and $totalReset -gt [double]$limitReset) {
                    Add-Failure $entryFailures "total.reset_batches=$totalReset > limit=$limitReset"
                }
                if ($null -ne $totalCalls) { $evidenceCalls += $totalCalls }
                if ($null -ne $totalBatches) { $evidenceBatches += $totalBatches }
                if ($null -ne $totalReset) { $evidenceReset += $totalReset }
                if ($null -ne $totalRects) { $evidenceRects += $totalRects }
                if ($null -ne $totalPixels) { $evidencePixels += $totalPixels }
                if ($null -ne $totalBytes) { $evidenceBytes += $totalBytes }
            }
            $frameHasFull = $false
            foreach ($batch in @($hot, $cold, $verify)) {
                if ($null -eq $batch) { continue }
                $batchReset = Get-Field $batch 'reset'
                $fullUpdates = Get-Field $batch 'full_atlas_updates'
                if (($batchReset -eq $true) -or ([double]$fullUpdates -gt 0)) {
                    $frameHasFull = $true
                }
            }
            if ($frameHasFull) { $fullAtlasEvidenceFrames += 1 }
            foreach ($message in $entryFailures) {
                Add-Failure $failures $message
            }
        }
        $comparisons = @(
            @('take_dirty_calls', $evidenceCalls),
            @('upload_batches', $evidenceBatches),
            @('reset_batches', $evidenceReset),
            @('atlas_updates', $evidenceRects),
            @('dirty_pixels', $evidencePixels),
            @('upload_bytes', $evidenceBytes)
        )
        foreach ($comparison in $comparisons) {
            $field = [string]$comparison[0]
            $expected = [double]$comparison[1]
            $actual = Get-Field $Run $field
            if ($null -ne $actual -and [double]$actual -ne $expected) {
                Add-Failure $failures "$field=$actual, expected frame evidence sum=$expected"
            }
        }
        if ($null -ne $fullAtlasFrames -and $fullAtlasFrames -ne $fullAtlasEvidenceFrames) {
            Add-Failure $failures "full_atlas_dirty_frames=$fullAtlasFrames, frame evidence=$fullAtlasEvidenceFrames"
        }
    }

    return $failures
}

function New-SyntheticScenario {
    param(
        [int]$Frames,
        [int]$Batches,
        [int]$Rects,
        [int]$Pixels,
        [int]$Bytes,
        [int]$FullUpdates
    )
    return [pscustomobject]([ordered]@{
        frames                          = $Frames
        take_dirty_calls                = $Frames
        upload_batches                  = $Batches
        reset_batches                   = 0
        atlas_updates                   = $Rects
        dirty_rects                     = $Rects
        dirty_pixels                    = $Pixels
        upload_bytes                    = $Bytes
        full_atlas_updates              = $FullUpdates
        full_atlas_upload_batches       = $FullUpdates
        max_upload_batches_per_frame    = $Batches
        max_dirty_rects_per_frame       = $Rects
        max_upload_bytes_per_frame      = $Bytes
    })
}

function New-SyntheticFrame {
    param([int]$Frame)
    $hot = [pscustomobject]([ordered]@{
        reset                      = $false
        upload_batches             = 0
        atlas_updates              = 0
        dirty_rects                = 0
        dirty_pixels               = 0
        upload_bytes               = 0
        full_atlas_updates         = 0
    })
    $cold = [pscustomobject]([ordered]@{
        reset                      = $false
        upload_batches             = 1
        atlas_updates              = 1
        dirty_rects                = 1
        dirty_pixels               = 16
        upload_bytes               = 64
        full_atlas_updates         = 0
    })
    $verify = [pscustomobject]([ordered]@{
        reset                      = $false
        upload_batches             = 0
        atlas_updates              = 0
        dirty_rects                = 0
        dirty_pixels               = 0
        upload_bytes               = 0
        full_atlas_updates         = 0
    })
    return [pscustomobject]([ordered]@{
        frame  = $Frame
        hot    = $hot
        cold   = $cold
        verify = $verify
        total  = [pscustomobject]([ordered]@{
            take_dirty_calls = 3
            upload_batches   = 1
            reset_batches    = 0
            atlas_updates    = 1
            dirty_rects      = 1
            dirty_pixels     = 16
            upload_bytes     = 64
            full_atlas_updates = 0
        })
    })
}

function New-SyntheticAtlasRun {
    param(
        [int]$SchemaVersion,
        [object]$Limits
    )
    $hotScenario = New-SyntheticScenario -Frames 2 -Batches 0 -Rects 0 -Pixels 0 -Bytes 0 -FullUpdates 0
    $coldScenario = New-SyntheticScenario -Frames 2 -Batches 2 -Rects 2 -Pixels 32 -Bytes 128 -FullUpdates 0
    $coldScenario.max_upload_batches_per_frame = 1
    $coldScenario.max_dirty_rects_per_frame = 1
    $coldScenario.max_upload_bytes_per_frame = 64
    $verifyScenario = New-SyntheticScenario -Frames 2 -Batches 0 -Rects 0 -Pixels 0 -Bytes 0 -FullUpdates 0
    $frameTotalScenario = New-SyntheticScenario -Frames 2 -Batches 2 -Rects 2 -Pixels 32 -Bytes 128 -FullUpdates 0
    $frameTotalScenario.take_dirty_calls = 6
    $frameTotalScenario.max_upload_batches_per_frame = 1
    $frameTotalScenario.max_dirty_rects_per_frame = 1
    $frameTotalScenario.max_upload_bytes_per_frame = 64

    return [pscustomobject]([ordered]@{
        schema_version                            = $SchemaVersion
        test                                      = 'atlas_pressure_hot_set_never_blanks_or_thrashes'
        atlas_size                                = 128
        frames                                    = 2
        hot_slots                                 = 1
        cold_slots                                = 1
        cold_batch                                = 1
        steady_rounds                             = 1
        working_set_area                          = 32768
        atlas_area                                = 16384
        pressure_ratio                            = 2.0
        total_evictions                           = 1
        max_evictions_per_frame                   = 1
        max_dirty_rects_per_frame                 = 1
        hot_rerasterization_rects                 = 0
        hot_phase_rerasterization_rects           = 0
        max_hot_phase_rerasterization_rects_per_frame = 0
        max_after_cold_hot_recovery_rects_per_frame = 0
        full_atlas_dirty_frames                   = 0
        hot_pixel_mismatches                      = 0
        hot_relocations                           = 0
        take_dirty_calls                          = 6
        upload_batches                            = 2
        reset_batches                             = 0
        atlas_updates                             = 2
        dirty_pixels                              = 32
        upload_bytes                              = 128
        full_atlas_upload_batches                 = 0
        max_upload_batches_per_frame              = 1
        max_upload_bytes_per_frame                = 64
        scenarios                                 = [pscustomobject]([ordered]@{
            hot_replay  = $hotScenario
            cold_insert = $coldScenario
            hot_verify  = $verifyScenario
            frame_total = $frameTotalScenario
        })
        frame_evidence                            = @(
            New-SyntheticFrame -Frame 1
            New-SyntheticFrame -Frame 2
        )
        limits                                    = $Limits
    })
}

function Invoke-SelfTest {
    param(
        [int]$SourceSchemaVersion,
        [object]$SourceLimits
    )
    $run = New-SyntheticAtlasRun -SchemaVersion $SourceSchemaVersion -Limits $SourceLimits
    $passFailures = @(Test-AtlasRun -Run $run -SourceSchemaVersion $SourceSchemaVersion -SourceLimits $SourceLimits -Budget $StrictBudgets)
    if ($passFailures.Count -ne 0) {
        throw "self-test: good synthetic run failed: $($passFailures -join '; ')"
    }

    $schemaBad = $run | ConvertTo-Json -Depth 20 | ConvertFrom-Json
    $schemaBad.schema_version = $SourceSchemaVersion + 1
    $failures = @(Test-AtlasRun -Run $schemaBad -SourceSchemaVersion $SourceSchemaVersion -SourceLimits $SourceLimits -Budget $StrictBudgets)
    if ($failures.Count -eq 0) { throw 'self-test: wrong schema version did not fail' }

    $hotBad = $run | ConvertTo-Json -Depth 20 | ConvertFrom-Json
    $hotBad.frame_evidence[0].hot.dirty_rects = 1
    $hotBad.frame_evidence[0].hot.atlas_updates = 1
    $hotBad.frame_evidence[0].hot.upload_batches = 1
    $hotBad.frame_evidence[0].hot.upload_bytes = 4
    $failures = @(Test-AtlasRun -Run $hotBad -SourceSchemaVersion $SourceSchemaVersion -SourceLimits $SourceLimits -Budget $StrictBudgets)
    if ($failures.Count -eq 0) { throw 'self-test: hotDirtyRects>0 did not fail' }

    $missingLimit = $run | ConvertTo-Json -Depth 20 | ConvertFrom-Json
    $missingLimit.limits.PSObject.Properties.Remove('max_upload_bytes_per_frame')
    $failures = @(Test-AtlasRun -Run $missingLimit -SourceSchemaVersion $SourceSchemaVersion -SourceLimits $SourceLimits -Budget $StrictBudgets)
    if ($failures.Count -eq 0) { throw 'self-test: missing LIMITS field did not fail' }

    $overBudget = $run | ConvertTo-Json -Depth 20 | ConvertFrom-Json
    $overBudget.frame_evidence[0].total.upload_batches = [int]$SourceLimits.max_upload_batches_per_frame + 1
    $failures = @(Test-AtlasRun -Run $overBudget -SourceSchemaVersion $SourceSchemaVersion -SourceLimits $SourceLimits -Budget $StrictBudgets)
    if ($failures.Count -eq 0) { throw 'self-test: upload batch over budget did not fail' }

    $mirrorBad = $run | ConvertTo-Json -Depth 20 | ConvertFrom-Json
    $mirrorBad.limits.max_upload_bytes_per_frame = [uint64]$SourceLimits.max_upload_bytes_per_frame + 1
    $failures = @(Test-AtlasRun -Run $mirrorBad -SourceSchemaVersion $SourceSchemaVersion -SourceLimits $SourceLimits -Budget $StrictBudgets)
    if ($failures.Count -eq 0) { throw 'self-test: source LIMITS mirror mismatch did not fail' }

    $missingJson = Get-AtlasJsonLine -Text 'no json here'
    if ($missingJson.Error -ne 'missing') { throw 'self-test: missing JSON was not detected' }
    $duplicateJson = Get-AtlasJsonLine -Text "ATLAS_PRESSURE_JSON={}`nATLAS_PRESSURE_JSON={}"
    if ($duplicateJson.Error -ne 'duplicate') { throw 'self-test: duplicate JSON was not detected' }

    $goodSummary = Get-TestResultSummary -Text 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s'
    $goodExecution = @(Test-AtlasExecutionResult -Summary $goodSummary)
    if ($goodExecution.Count -ne 0) {
        throw "self-test: good test result failed: $($goodExecution -join '; ')"
    }
    $zeroSummary = Get-TestResultSummary -Text 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s'
    $zeroExecution = @(Test-AtlasExecutionResult -Summary $zeroSummary)
    if ($zeroExecution.Count -eq 0) { throw 'self-test: zero executed tests did not fail' }

    Write-Host 'SELF-TEST: PASS (schema/hot-dirty/limits/upload/JSON/test-count paths)'
    Write-Host 'SELF-TEST: exit 0; contract or budget failure exits 1, harness failure exits 2'
}

$sourceContract = $null
$workload = if ($Quick) { $QuickWorkload } else { $FullWorkload }
$budget = if ($Strict) { $StrictBudgets } else { $QuickBudgets }

if ($SelfTest) {
    try {
        $sourceContract = Get-AtlasSourceContract
        Invoke-SelfTest -SourceSchemaVersion $sourceContract.SchemaVersion -SourceLimits $sourceContract.Limits
        exit 0
    } catch {
        Write-Host "SELF-TEST: FAIL: $_"
        exit 1
    }
}

Push-Location $root
$exitCode = 0
$testResult = $null
$run = $null
$failures = [System.Collections.Generic.List[string]]::new()
$savedEnv = @{}
foreach ($name in @(
    'CARGO_BUILD_JOBS',
    'RUST_TEST_THREADS',
    'CARGO_TARGET_DIR',
    'CARGO_TERM_COLOR',
    'Y901_ATLAS_PRESSURE_COLD_BATCH',
    'Y901_ATLAS_PRESSURE_STEADY_ROUNDS'
)) {
    $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name)
}

try {
    $sourceContract = Get-AtlasSourceContract
    $cpu = try {
        (Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1).Name
    } catch {
        'unknown-cpu'
    }
    $gpu = try {
        ((Get-CimInstance Win32_VideoController -ErrorAction Stop | ForEach-Object Name) -join '; ')
    } catch {
        'unknown-gpu'
    }
    $rustcVersion = try { ((& rustc --version) -join ' ') } catch { 'unavailable' }
    $cargoVersion = try { ((& cargo --version) -join ' ') } catch { 'unavailable' }
    $commandParts = @(
        'test', '-p', 'y901-render', '--test', 'atlas_pressure',
        '--release', '--offline', '--', '--nocapture', '--test-threads=1'
    )

    Say '=== Y901 atlas pressure gate ==='
    Say ("time      : {0:o}" -f ([DateTimeOffset]::Now))
    Say ("cpu       : {0}" -f $cpu)
    Say ("gpu       : {0}" -f $gpu)
    Say ("os        : {0}" -f [Environment]::OSVersion.VersionString)
    Say ("rustc     : {0}" -f $rustcVersion)
    Say ("cargo     : {0}" -f $cargoVersion)
    Say ("source    : schema={0} limits={1}" -f $sourceContract.SchemaVersion, (($limitKeys | ForEach-Object { "$_=$($sourceContract.Limits.$_)" }) -join ', '))
    Say ("mode      : quick={0} strict={1} workload={2} coldBatch={3} steadyRounds={4}" -f
        $Quick, $Strict, $workload.Name, $workload.ColdBatch, $workload.SteadyRounds)
    Say 'offline   : yes (--offline)'
    Say 'jobs      : CARGO_BUILD_JOBS=2, RUST_TEST_THREADS=2, test-threads=1'
    Say ''

    New-Item -ItemType Directory -Force -Path $evidenceRoot | Out-Null
    $env:CARGO_BUILD_JOBS = '2'
    $env:RUST_TEST_THREADS = '2'
    $env:CARGO_TERM_COLOR = 'never'
    $env:Y901_ATLAS_PRESSURE_COLD_BATCH = [string]$workload.ColdBatch
    $env:Y901_ATLAS_PRESSURE_STEADY_ROUNDS = [string]$workload.SteadyRounds
    if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $env:CARGO_TARGET_DIR = Join-Path $root 'target\agent-perf-atlas'
    }

    Say '=== run atlas_pressure ==='
    Say ("command   : cargo {0}" -f ($commandParts -join ' '))
    $capture = Invoke-NativeCapture -FilePath 'cargo' -Arguments $commandParts
    Add-RawOutput $capture.Output
    Say ("run exit  : {0}" -f $capture.ExitCode)

    $testResult = Get-TestResultSummary -Text $capture.Output
    $executionFailures = @(Test-AtlasExecutionResult -Summary $testResult)
    foreach ($message in $executionFailures) {
        Add-Failure $failures $message
    }
    if ($null -ne $testResult) {
        Say ("tests     : resultLines={0} passed={1} failed={2} ignored={3} filtered={4}" -f
            $testResult.ResultLines, $testResult.Passed, $testResult.Failed,
            $testResult.Ignored, $testResult.FilteredOut)
    }

    $jsonLine = Get-AtlasJsonLine -Text $capture.Output
    if ($jsonLine.Error -eq 'missing') {
        Add-Failure $failures 'ATLAS_PRESSURE_JSON missing'
    } elseif ($jsonLine.Error -eq 'duplicate') {
        Add-Failure $failures "ATLAS_PRESSURE_JSON duplicated ($($jsonLine.Count) lines)"
    } else {
        try {
            $jsonText = $jsonLine.Line.Substring('ATLAS_PRESSURE_JSON='.Length)
            $run = $jsonText | ConvertFrom-Json
        } catch {
            Add-Failure $failures "ATLAS_PRESSURE_JSON parse failed: $_"
        }
    }

    if ($null -ne $run) {
        if ([int]$run.cold_batch -ne [int]$workload.ColdBatch) {
            Add-Failure $failures "cold_batch=$($run.cold_batch), workload expected=$($workload.ColdBatch)"
        }
        if ([int]$run.steady_rounds -ne [int]$workload.SteadyRounds) {
            Add-Failure $failures "steady_rounds=$($run.steady_rounds), workload expected=$($workload.SteadyRounds)"
        }
        Say ("evidence  : frames={0} hot_slots={1} cold_slots={2} evictions={3} fullAtlasFrames={4}" -f
            $run.frames, $run.hot_slots, $run.cold_slots, $run.total_evictions, $run.full_atlas_dirty_frames)
        Say ("uploads   : calls={0} batches={1} reset={2} rects={3} pixels={4} bytes={5}" -f
            $run.take_dirty_calls, $run.upload_batches, $run.reset_batches,
            $run.atlas_updates, $run.dirty_pixels, $run.upload_bytes)
        Say ("peaks     : batches/frame={0} dirty/frame={1} bytes/frame={2} evictions/frame={3}" -f
            $run.max_upload_batches_per_frame, $run.max_dirty_rects_per_frame,
            $run.max_upload_bytes_per_frame, $run.max_evictions_per_frame)
        if ($null -ne $run.scenarios) {
            Say ("cold      : batches={0} rects={1} bytes={2} maxBytes/frame={3}" -f
                $run.scenarios.cold_insert.upload_batches,
                $run.scenarios.cold_insert.atlas_updates,
                $run.scenarios.cold_insert.upload_bytes,
                $run.scenarios.cold_insert.max_upload_bytes_per_frame)
        }
        $validationFailures = @(Test-AtlasRun -Run $run -SourceSchemaVersion $sourceContract.SchemaVersion -SourceLimits $sourceContract.Limits -Budget $budget)
        foreach ($message in $validationFailures) {
            Add-Failure $failures $message
        }
    }

    if ($capture.ExitCode -ne 0 -and $null -eq $testResult) {
        Add-Failure $failures "cargo exited $($capture.ExitCode) before producing a test result (build/environment failure)"
        $exitCode = 2
    } elseif ($capture.ExitCode -ne 0) {
        Add-Failure $failures "cargo exited $($capture.ExitCode) despite a test result line"
    }
    if ($exitCode -ne 2 -and $failures.Count -gt 0) {
        $exitCode = 1
    }

    Say ''
    Say '=== summary ==='
    foreach ($message in $failures) {
        Say ("FAIL: {0}" -f $message)
    }
    if ($exitCode -eq 0) {
        Say 'PERF ATLAS: PASS'
    } elseif ($exitCode -eq 2) {
        Say 'PERF ATLAS: HARNESS ERROR (exit 2; build/environment/test result missing)'
    } else {
        Say 'PERF ATLAS: FAILED (exit 1)'
    }
} catch {
    Add-Failure $failures "HARNESS ERROR: $_"
    $exitCode = 2
    Say ("HARNESS ERROR: {0}" -f $_)
} finally {
    foreach ($name in $savedEnv.Keys) {
        [Environment]::SetEnvironmentVariable($name, $savedEnv[$name])
    }
    $logDir = Split-Path -Parent $logPath
    if (-not [string]::IsNullOrWhiteSpace($logDir)) {
        New-Item -ItemType Directory -Force -Path $logDir | Out-Null
    }
    if ($null -eq $run) {
        $run = $null
    }
    $evidence = [ordered]@{
        schemaVersion       = 1
        kind                = 'y901.perf-atlas'
        measuredAt          = ([DateTimeOffset]::Now.ToString('o'))
        host                = [ordered]@{
            cpu   = if ($null -ne $cpu) { $cpu } else { 'unknown-cpu' }
            gpu   = if ($null -ne $gpu) { $gpu } else { 'unknown-gpu' }
            os    = [Environment]::OSVersion.VersionString
            rustc = if ($null -ne $rustcVersion) { $rustcVersion } else { 'unavailable' }
            cargo = if ($null -ne $cargoVersion) { $cargoVersion } else { 'unavailable' }
        }
        mode                = [ordered]@{
            quick        = [bool]$Quick
            strict       = [bool]$Strict
            workload     = $workload.Name
            coldBatch    = [int]$workload.ColdBatch
            steadyRounds = [int]$workload.SteadyRounds
        }
        budgets             = $budget
        sourceSchemaVersion = if ($null -ne $sourceContract) { $sourceContract.SchemaVersion } else { $null }
        limits              = if ($null -ne $sourceContract) { $sourceContract.Limits } else { $null }
        testResult          = $testResult
        scenarios           = if ($null -ne $run) { $run.scenarios } else { $null }
        atlas               = if ($null -ne $run) {
            [ordered]@{
                schemaVersion           = $run.schema_version
                frames                  = $run.frames
                hotSlots                = $run.hot_slots
                coldSlots               = $run.cold_slots
                totalEvictions          = $run.total_evictions
                fullAtlasDirtyFrames    = $run.full_atlas_dirty_frames
                takeDirtyCalls          = $run.take_dirty_calls
                uploadBatches           = $run.upload_batches
                resetBatches            = $run.reset_batches
                atlasUpdates            = $run.atlas_updates
                dirtyPixels             = $run.dirty_pixels
                uploadBytes             = $run.upload_bytes
                maxUploadBatchesPerFrame = $run.max_upload_batches_per_frame
                maxDirtyRectsPerFrame   = $run.max_dirty_rects_per_frame
                maxUploadBytesPerFrame  = $run.max_upload_bytes_per_frame
                hotPixelMismatches      = $run.hot_pixel_mismatches
                frameEvidenceCount      = @($run.frame_evidence).Count
            }
        } else { $null }
        overall             = [ordered]@{
            pass     = ($exitCode -eq 0)
            exitCode = $exitCode
            failures = @($failures)
        }
    }
    [System.IO.File]::WriteAllText(
        $jsonPath,
        (($evidence | ConvertTo-Json -Depth 20) + "`n"),
        (New-Object System.Text.UTF8Encoding($false))
    )
    Set-Content -LiteralPath $logPath -Value ($script:LogLines -join [Environment]::NewLine) -Encoding utf8
    Write-Host ("log       : {0}" -f $logPath)
    Write-Host ("json      : {0}" -f $jsonPath)
    Pop-Location
}

exit $exitCode
