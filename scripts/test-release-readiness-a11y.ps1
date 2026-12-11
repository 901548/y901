# Self-test for the a11y evidence selector in check-release-readiness.ps1.
#
# Release readiness must scan both docs/evidence and
# docs/evidence/cross-platform, prefer the newest *machine* UIA/AT-SPI proof,
# and ignore NVDA-only or self-test SKIP logs.
$ErrorActionPreference = 'Stop'
$readiness = Join-Path $PSScriptRoot 'check-release-readiness.ps1'
$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    $readiness,
    [ref]$tokens,
    [ref]$parseErrors
)
if ($parseErrors.Count -gt 0) {
    $parseErrors | ForEach-Object { Write-Host $_.Message }
    Write-Host '[test-release-readiness-a11y] FAIL: readiness script does not parse'
    exit 1
}

foreach ($name in @(
    'Test-A11yMachineEvidenceText',
    'Test-A11yMachineEvidenceHead',
    'Test-NvdaAudioEvidence',
    'Get-PngCrc32',
    'Get-PngEvidenceHeader',
    'Get-PngPixelStats',
    'Compare-PngPixelStats',
    'Test-Win32ImeEvidence',
    'Test-Win32ImeSkipEvidence',
    'Get-EvidenceAgeInfo',
    'Get-Win32ImeCompanionPaths',
    'Get-Win32ImeResultFiles',
    'Select-Win32ImeEvidence',
    'Select-A11yMachineEvidence',
    'Test-PrePublishGateEvidence'
)) {
    $functions = @(
        $ast.FindAll({
            param($node)
            $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
                $node.Name -eq $name
        }, $true)
    )
    if ($functions.Count -ne 1) {
        Write-Host "[test-release-readiness-a11y] FAIL: expected one $name, found $($functions.Count)"
        exit 1
    }
    Invoke-Expression $functions[0].Extent.Text
}

$uiaTree = @'
# Windows UIA tree dump (scripts/dump-a11y-uia.ps1)
WINDOW name=[Y901 accessibility demo] type=Group
DESCENDANTS=39
------
  1. Button name=[Save (Ctrl+S)] invoke
------
END tries=1
'@
$currentHead = 'b2f07c16d5a298b81436dfda2ffc0feaa390638c'
$oldHead = '1111111111111111111111111111111111111111'
$boundUia = "$uiaTree`nHEAD=$currentHead`nWORKTREE_DIRTY=0`n"
$oldHeadUia = "$uiaTree`nHEAD=$oldHead`nWORKTREE_DIRTY=0`n"
$dirtyUia = "$uiaTree`nHEAD=$currentHead`nWORKTREE_DIRTY=2`n"
$smokePass = @'
# Native popup A11y smoke
uia_root=ok class=#32769
SUMMARY passed=9 failed=0 selected=9
A11Y SMOKE: PASS
'@
$smokeSkip = @'
# Native popup A11y smoke
SKIP[ENV]: self-test requested; no cargo or real-window test was run
A11Y SMOKE: SKIP
'@
$nvdaAudio = @'
# NVDA 2026.2 audio smoke
non_silent=True
sha256=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
NVDA_AUDIO_SMOKE_OK
'@
$atspiTree = @'
 application 'y901 accessibility demo' | actions: []
   push button 'Save' | actions: ['click']
   list 'Todo' | actions: []
'@
$genericLog = @'
[build] Finished `dev` profile in 1.23s
exit=0
'@
$prePublishGatePass = @'
[gate] ok: strict Web smoke passed
[gate] ok: template lifecycle smoke passed
[gate] ok: Workbench release Web smoke passed
[a11y-smoke] A11Y SMOKE: PASS
[web-perf] overall: PASS (enforce=True)
GATE OK
'@
$prePublishGateMissingWorkbench = @'
[gate] ok: strict Web smoke passed
[gate] ok: template lifecycle smoke passed
[a11y-smoke] A11Y SMOKE: PASS
[web-perf] overall: PASS (enforce=True)
GATE OK
'@

# Exercise the CRLF logs produced by Windows scripts, not just the LF here-strings.
$uiaTree = $uiaTree.Replace("`n", "`r`n")
$boundUia = $boundUia.Replace("`n", "`r`n")
$oldHeadUia = $oldHeadUia.Replace("`n", "`r`n")
$dirtyUia = $dirtyUia.Replace("`n", "`r`n")
$smokePass = $smokePass.Replace("`n", "`r`n")
$smokeSkip = $smokeSkip.Replace("`n", "`r`n")
$nvdaAudio = $nvdaAudio.Replace("`n", "`r`n")
$atspiTree = $atspiTree.Replace("`n", "`r`n")
$genericLog = $genericLog.Replace("`n", "`r`n")

$now = [datetime]'2026-12-06T12:00:00'
$cases = @(
    @{
        Name = 'root smoke beats older cross-platform tree'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-uia-windows-2026-12-01-action-smoke.log'
                LastWriteTime = $now.AddDays(-20)
                Text = $uiaTree
            },
            [pscustomobject]@{
                Name = 'a11y-smoke-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $smokePass
            }
        )
        ExpectedReason = 'fresh'
        ExpectedName = 'a11y-smoke-2026-12-06.log'
    },
    @{
        Name = 'NVDA audio is not machine UIA evidence'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-uia-windows-2026-12-01-action-smoke.log'
                LastWriteTime = $now.AddDays(-20)
                Text = $uiaTree
            },
            [pscustomobject]@{
                Name = 'a11y-nvda-audio-windows-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $nvdaAudio
            }
        )
        ExpectedReason = 'fresh'
        ExpectedName = 'a11y-uia-windows-2026-12-01-action-smoke.log'
    },
    @{
        Name = 'stale evidence is rejected'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-uia-windows-2026-11-05.log'
                LastWriteTime = $now.AddDays(-31)
                Text = $uiaTree
            }
        )
        ExpectedReason = 'stale'
        ExpectedName = ''
    },
    @{
        Name = 'self-test SKIP does not beat real evidence'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-uia-windows-2026-12-01-action-smoke.log'
                LastWriteTime = $now.AddDays(-20)
                Text = $uiaTree
            },
            [pscustomobject]@{
                Name = 'a11y-smoke-selftest-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $smokeSkip
            }
        )
        ExpectedReason = 'fresh'
        ExpectedName = 'a11y-uia-windows-2026-12-01-action-smoke.log'
    },
    @{
        Name = 'a11y-named generic log is rejected'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-notes-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $genericLog
            }
        )
        ExpectedReason = 'missing'
        ExpectedName = ''
    },
    @{
        Name = 'raw AT-SPI pyatspi tree is accepted'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-atspi-linux-2026-12-05.log'
                LastWriteTime = $now.AddDays(-2)
                Text = $atspiTree
            }
        )
        ExpectedReason = 'fresh'
        ExpectedName = 'a11y-atspi-linux-2026-12-05.log'
    },
    @{
        Name = 'current HEAD + clean tree accepted in release mode'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-smoke-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $boundUia
            }
        )
        ExpectedReason = 'fresh'
        ExpectedName = 'a11y-smoke-2026-12-06.log'
        ExpectedHead = $currentHead
        Require = $true
        ExpectedBound = $true
    },
    @{
        Name = 'old HEAD rejected in release mode'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-uia-windows-2026-12-01-action-smoke.log'
                LastWriteTime = $now.AddDays(-2)
                Text = $oldHeadUia
            }
        )
        ExpectedReason = 'unbound'
        ExpectedName = ''
        ExpectedHead = $currentHead
        Require = $true
    },
    @{
        Name = 'missing HEAD rejected in release mode'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-smoke-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $uiaTree
            }
        )
        ExpectedReason = 'unbound'
        ExpectedName = ''
        ExpectedHead = $currentHead
        Require = $true
    },
    @{
        Name = 'dirty evidence rejected in release mode'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-smoke-2026-12-06.log'
                LastWriteTime = $now.AddDays(-1)
                Text = $dirtyUia
            }
        )
        ExpectedReason = 'unbound'
        ExpectedName = ''
        ExpectedHead = $currentHead
        Require = $true
    },
    @{
        Name = 'legacy unbound evidence remains usable outside release mode'
        Candidates = @(
            [pscustomobject]@{
                Name = 'a11y-uia-windows-2026-12-01-action-smoke.log'
                LastWriteTime = $now.AddDays(-2)
                Text = $uiaTree
            }
        )
        ExpectedReason = 'fresh'
        ExpectedName = 'a11y-uia-windows-2026-12-01-action-smoke.log'
        ExpectedHead = $currentHead
        Require = $false
        ExpectedBound = $false
    }
)

$failures = 0
foreach ($case in $cases) {
    $selectArgs = @{
        Candidates = $case.Candidates
        Now = $now
        ExpectedHead = if ($case.ContainsKey('ExpectedHead')) { $case.ExpectedHead } else { '' }
    }
    if ($case.ContainsKey('Require') -and $case.Require) {
        $selectArgs.RequireHeadBinding = $true
    }
    $result = Select-A11yMachineEvidence @selectArgs
    $actualName = if ($result.Evidence) { $result.Evidence.Name } else { '' }
    $boundOk = $true
    if ($case.ContainsKey('ExpectedBound')) {
        $actualBound = if ($result.PSObject.Properties['Bound']) { [bool]$result.Bound } else { $false }
        $boundOk = ($actualBound -eq [bool]$case.ExpectedBound)
    }
    if ($result.Reason -eq $case.ExpectedReason -and $actualName -eq $case.ExpectedName -and $boundOk) {
        Write-Host "[test-release-readiness-a11y] ok: $($case.Name) -> $($result.Reason) / $actualName"
    } else {
        Write-Host "[test-release-readiness-a11y] FAIL: $($case.Name) expected $($case.ExpectedReason) / $($case.ExpectedName) / bound=$($case.ExpectedBound), got $($result.Reason) / $actualName / bound=$($result.Bound)"
        foreach ($candidate in $case.Candidates) {
            $valid = Test-A11yMachineEvidenceText -Text $candidate.Text
            Write-Host "[test-release-readiness-a11y]   candidate $($candidate.Name): valid=$valid length=$($candidate.Text.Length)"
        }
        $failures++
    }
}

$hashA = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'
$hashB = 'abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789'
$nvdaTemp = Join-Path ([System.IO.Path]::GetTempPath()) ('y901-nvda-readiness-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $nvdaTemp | Out-Null
$nvdaScriptPath = Join-Path $nvdaTemp 'nvda-a11y-audio-smoke.ps1'
$nvdaExePath = Join-Path $nvdaTemp 'nvda.exe'
$nvdaDemoPath = Join-Path $nvdaTemp 'a11y_demo.exe'
[System.IO.File]::WriteAllText($nvdaScriptPath, "nvda audio smoke script`n")
[System.IO.File]::WriteAllBytes($nvdaExePath, [byte[]](1..32))
[System.IO.File]::WriteAllBytes($nvdaDemoPath, [byte[]](33..64))
$nvdaScriptHash = (Get-FileHash -LiteralPath $nvdaScriptPath -Algorithm SHA256).Hash
$nvdaExeHash = (Get-FileHash -LiteralPath $nvdaExePath -Algorithm SHA256).Hash
$nvdaDemoHash = (Get-FileHash -LiteralPath $nvdaDemoPath -Algorithm SHA256).Hash
$wavPath = Join-Path $nvdaTemp 'audio.wav'
$wavMismatchPath = Join-Path $nvdaTemp 'audio-mismatch.wav'
[System.IO.File]::WriteAllBytes($wavPath, [byte[]](1..64))
[System.IO.File]::WriteAllBytes($wavMismatchPath, [byte[]](65..128))
$wavHash = (Get-FileHash -LiteralPath $wavPath -Algorithm SHA256).Hash
$nvdaValid = @"
# NVDA audio smoke
HEAD=$currentHead
WORKTREE_DIRTY=0
SCRIPT_SHA256=$nvdaScriptHash
NVDA_SHA256=$nvdaExeHash
DEMO_SHA256=$nvdaDemoHash
SCRIPT_PATH=$nvdaScriptPath
NVDA_PATH=$nvdaExePath
DEMO_PATH=$nvdaDemoPath
generated_at=$((Get-Date).ToString('o'))
non_silent=True
sha256=$wavHash
wav=$wavPath
## ASR
model=large-v3-turbo
json=target/asr.json
[0.00-1.00] hello
## result
NVDA_AUDIO_SMOKE_OK
"@ -replace "`n", "`r`n"
$nvdaOldHead = $nvdaValid.Replace($currentHead, $oldHead)
$nvdaMissingAsr = $nvdaValid -replace '(?ms)## ASR.*?(?=## result)', ''
$nvdaMissingHash = $nvdaValid -replace '(?m)^NVDA_SHA256=.*$', ''
$nvdaForgedHash = $nvdaValid -replace '(?m)^NVDA_SHA256=.*$', "NVDA_SHA256=$hashB"
$nvdaMissingPath = $nvdaValid -replace '(?m)^NVDA_PATH=.*$', ''
$nvdaWavMissing = $nvdaValid -replace '(?m)^wav=.*$', "wav=$(Join-Path $nvdaTemp 'missing.wav')"
$nvdaWavMismatch = $nvdaValid -replace '(?m)^sha256=.*$', "sha256=$hashB" -replace '(?m)^wav=.*$', "wav=$wavMismatchPath"
$nvdaMissingGeneratedAt = $nvdaValid -replace '(?m)^generated_at=.*$', ''
$nvdaInvalidGeneratedAt = $nvdaValid -replace '(?m)^generated_at=.*$', 'generated_at=not-a-date'
$nvdaStaleGeneratedAt = $nvdaValid -replace '(?m)^generated_at=.*$', ('generated_at=' + (Get-Date).AddDays(-8).ToString('o'))
$nvdaFutureGeneratedAt = $nvdaValid -replace '(?m)^generated_at=.*$', ('generated_at=' + (Get-Date).AddHours(2).ToString('o'))
$audioVerdict = Test-NvdaAudioEvidence `
    -Text $nvdaValid `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if ($audioVerdict.Ok) {
    Write-Host '[test-release-readiness-a11y] ok: bound NVDA audio evidence accepted'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: bound NVDA audio evidence rejected'
    $failures++
}
$audioOldHead = Test-NvdaAudioEvidence `
    -Text $nvdaOldHead `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioOldHead.Ok -and -not $audioOldHead.HeadOk) {
    Write-Host '[test-release-readiness-a11y] ok: old-head NVDA audio evidence rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: old-head NVDA audio evidence accepted'
    $failures++
}
$audioMissingGeneratedAt = Test-NvdaAudioEvidence `
    -Text $nvdaMissingGeneratedAt `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioMissingGeneratedAt.Ok -and -not $audioMissingGeneratedAt.TimestampOk) {
    Write-Host '[test-release-readiness-a11y] ok: missing NVDA generated_at rejected without mtime fallback'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: missing NVDA generated_at accepted'
    $failures++
}
$audioInvalidGeneratedAt = Test-NvdaAudioEvidence `
    -Text $nvdaInvalidGeneratedAt `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioInvalidGeneratedAt.Ok -and -not $audioInvalidGeneratedAt.TimestampOk) {
    Write-Host '[test-release-readiness-a11y] ok: unparseable NVDA generated_at rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: unparseable NVDA generated_at accepted'
    $failures++
}
$nvdaLogPath = Join-Path $nvdaTemp 'a11y-nvda-audio-stale.log'
[System.IO.File]::WriteAllText($nvdaLogPath, $nvdaStaleGeneratedAt)
[System.IO.File]::SetLastWriteTimeUtc($nvdaLogPath, [datetime]::UtcNow)
$audioStaleGeneratedAt = Test-NvdaAudioEvidence `
    -Text ([System.IO.File]::ReadAllText($nvdaLogPath)) `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioStaleGeneratedAt.Ok -and -not $audioStaleGeneratedAt.Fresh) {
    Write-Host '[test-release-readiness-a11y] ok: stale NVDA generated_at rejected despite fresh mtime'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: stale NVDA generated_at accepted'
    $failures++
}
$audioFutureGeneratedAt = Test-NvdaAudioEvidence `
    -Text $nvdaFutureGeneratedAt `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioFutureGeneratedAt.Ok -and $audioFutureGeneratedAt.Future) {
    Write-Host '[test-release-readiness-a11y] ok: future NVDA generated_at rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: future NVDA generated_at accepted'
    $failures++
}
$audioMissingAsr = Test-NvdaAudioEvidence `
    -Text $nvdaMissingAsr `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioMissingAsr.Ok -and -not $audioMissingAsr.AsrOk) {
    Write-Host '[test-release-readiness-a11y] ok: missing NVDA ASR section rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: missing NVDA ASR section accepted'
    $failures++
}
$audioMissingHash = Test-NvdaAudioEvidence `
    -Text $nvdaMissingHash `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioMissingHash.Ok -and -not $audioMissingHash.HashOk) {
    Write-Host '[test-release-readiness-a11y] ok: missing NVDA binary hash rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: missing NVDA binary hash accepted'
    $failures++
}
$audioForgedHash = Test-NvdaAudioEvidence `
    -Text $nvdaForgedHash `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioForgedHash.Ok -and $audioForgedHash.NvdaHashMatches -eq $false) {
    Write-Host '[test-release-readiness-a11y] ok: forged NVDA executable hash rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: forged NVDA executable hash accepted'
    $failures++
}
$audioMissingPath = Test-NvdaAudioEvidence `
    -Text $nvdaMissingPath `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioMissingPath.Ok -and $null -eq $audioMissingPath.NvdaHashMatches) {
    Write-Host '[test-release-readiness-a11y] ok: missing NVDA executable path rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: missing NVDA executable path accepted'
    $failures++
}
$audioWavMissing = Test-NvdaAudioEvidence `
    -Text $nvdaWavMissing `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioWavMissing.Ok -and -not $audioWavMissing.WavOk) {
    Write-Host '[test-release-readiness-a11y] ok: missing NVDA WAV file rejected in release mode'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: missing NVDA WAV file accepted in release mode'
    $failures++
}
$audioWavMismatch = Test-NvdaAudioEvidence `
    -Text $nvdaWavMismatch `
    -ExpectedHead $currentHead `
    -RequireHeadBinding
if (-not $audioWavMismatch.Ok -and $audioWavMismatch.WavHashMatches -eq $false) {
    Write-Host '[test-release-readiness-a11y] ok: mismatched NVDA WAV hash rejected in release mode'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: mismatched NVDA WAV hash accepted in release mode'
    $failures++
}
Remove-Item -LiteralPath $nvdaTemp -Recurse -Force -ErrorAction SilentlyContinue

Add-Type -AssemblyName System.Drawing -ErrorAction Stop
function New-TestImePng {
    param(
        [string]$Path,
        [int]$Width,
        [int]$Height,
        [int]$Seed,
        [switch]$Solid
    )
    $bitmap = New-Object System.Drawing.Bitmap($Width, $Height)
    try {
        for ($y = 0; $y -lt $Height; $y++) {
            for ($x = 0; $x -lt $Width; $x++) {
                if ($Solid) {
                    $red = 20
                    $green = 30
                    $blue = 40
                } else {
                    $red = (($x * 255) / [Math]::Max(1, $Width - 1) + $Seed * 17) % 256
                    $green = (($y * 255) / [Math]::Max(1, $Height - 1) + $Seed * 31) % 256
                    $blue = ((($x + $y) * 2) + $Seed * 7) % 256
                }
                $red = [Math]::Min(255, [Math]::Max(0, [int]$red))
                $green = [Math]::Min(255, [Math]::Max(0, [int]$green))
                $blue = [Math]::Min(255, [Math]::Max(0, [int]$blue))
                $bitmap.SetPixel(
                    $x,
                    $y,
                    [System.Drawing.Color]::FromArgb(
                        255,
                        [int]$red,
                        [int]$green,
                        [int]$blue
                    )
                )
            }
        }
        $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $bitmap.Dispose()
    }
}

function Remove-PngIdat {
    param([string]$SourcePath, [string]$TargetPath)
    $bytes = [System.IO.File]::ReadAllBytes($SourcePath)
    $output = New-Object 'System.Collections.Generic.List[byte]'
    for ($i = 0; $i -lt 8; $i++) {
        $output.Add($bytes[$i])
    }
    $offset = 8
    while (($offset + 12) -le $bytes.Length) {
        $length =
            ([int]$bytes[$offset] -shl 24) -bor
            ([int]$bytes[$offset + 1] -shl 16) -bor
            ([int]$bytes[$offset + 2] -shl 8) -bor
            [int]$bytes[$offset + 3]
        $type = [System.Text.Encoding]::ASCII.GetString($bytes, $offset + 4, 4)
        $chunkLength = 12 + $length
        if ($type -ne 'IDAT') {
            for ($j = 0; $j -lt $chunkLength; $j++) {
                $output.Add($bytes[$offset + $j])
            }
        }
        $offset += $chunkLength
        if ($type -eq 'IEND') {
            break
        }
    }
    [System.IO.File]::WriteAllBytes($TargetPath, $output.ToArray())
}

$imeTemp = Join-Path ([System.IO.Path]::GetTempPath()) ('y901-ime-readiness-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $imeTemp | Out-Null
try {
    $preeditPath = Join-Path $imeTemp 'preedit.png'
    $committedPath = Join-Path $imeTemp 'committed.png'
    $invalidPngPath = Join-Path $imeTemp 'invalid.png'
    $badCrcPngPath = Join-Path $imeTemp 'bad-crc.png'
    $noIdatPngPath = Join-Path $imeTemp 'no-idat.png'
    $solidPngPath = Join-Path $imeTemp 'solid.png'
    $identicalPngPath = Join-Path $imeTemp 'identical.png'
    $smallPngPath = Join-Path $imeTemp 'small.png'
    New-TestImePng -Path $preeditPath -Width 160 -Height 100 -Seed 1
    New-TestImePng -Path $committedPath -Width 180 -Height 110 -Seed 2
    New-TestImePng -Path $solidPngPath -Width 160 -Height 100 -Seed 0 -Solid
    New-TestImePng -Path $smallPngPath -Width 16 -Height 8 -Seed 3
    [System.IO.File]::Copy($preeditPath, $identicalPngPath, $true)
    Remove-PngIdat -SourcePath $preeditPath -TargetPath $noIdatPngPath
    [System.IO.File]::WriteAllBytes($invalidPngPath, [byte[]](1..32))
    $badCrcBytes = [System.IO.File]::ReadAllBytes($preeditPath)
    $badCrcBytes[$badCrcBytes.Length - 1] =
        [byte]($badCrcBytes[$badCrcBytes.Length - 1] -bxor 0xFF)
    [System.IO.File]::WriteAllBytes($badCrcPngPath, $badCrcBytes)
    $preeditBytes = (Get-Item -LiteralPath $preeditPath).Length
    $committedBytes = (Get-Item -LiteralPath $committedPath).Length
    $preeditHash = (Get-FileHash -LiteralPath $preeditPath -Algorithm SHA256).Hash
    $committedHash = (Get-FileHash -LiteralPath $committedPath -Algorithm SHA256).Hash
    $imeScriptPath = Join-Path $imeTemp 'win32-ime-acceptance.ps1'
    $imeExecutablePath = Join-Path $imeTemp 'ime_acceptance.exe'
    [System.IO.File]::WriteAllText($imeScriptPath, "win32 ime acceptance script`n")
    [System.IO.File]::WriteAllBytes($imeExecutablePath, [byte[]](1..48))
    $imeScriptHash = (Get-FileHash -LiteralPath $imeScriptPath -Algorithm SHA256).Hash
    $imeExecutableHash = (Get-FileHash -LiteralPath $imeExecutablePath -Algorithm SHA256).Hash
    $imeChecks = [ordered]@{
        candidateVisible = $true
        candidateBoundToTarget = $true
        candidateNearInput = $true
        preeditNotCommitted = $true
        focusSwitchClearedPreedit = $true
        focusRoundTripClean = $true
        compositionAfterRoundTrip = $true
        candidateFollowsCaret = $true
        selectAllReplacement = $true
        backspaceSingleCommit = $true
    }
    $imeResult = [pscustomobject]@{
        mode = 'win32-ime-acceptance'
        provenance = [pscustomobject]@{
            head = $currentHead
            worktreeDirty = 0
            scriptSha256 = $imeScriptHash
            executableSha256 = $imeExecutableHash
            scriptPath = $imeScriptPath
            executablePath = $imeExecutablePath
        }
        checks = [pscustomobject]$imeChecks
        candidate = [pscustomobject]@{
            processId = 100
            targetProcessId = 100
            threadId = 200
            targetThreadId = 200
            boundToTarget = $true
        }
        screenshots = [pscustomobject]@{
            preedit = [pscustomobject]@{ bytes = $preeditBytes; width = 160; height = 100; sha256 = $preeditHash }
            committed = [pscustomobject]@{ bytes = $committedBytes; width = 180; height = 110; sha256 = $committedHash }
        }
    }
    $imeValid = Test-Win32ImeEvidence `
        -Result $imeResult `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if ($imeValid.Ok) {
        Write-Host '[test-release-readiness-a11y] ok: bound Win32 IME evidence accepted'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: bound Win32 IME evidence rejected'
        $failures++
    }
    $imeForgedHash = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeForgedHash.provenance.executableSha256 = $hashA
    $imeForgedHashVerdict = Test-Win32ImeEvidence `
        -Result $imeForgedHash `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeForgedHashVerdict.Ok -and
        $imeForgedHashVerdict.ExecutableHashMatches -eq $false) {
        Write-Host '[test-release-readiness-a11y] ok: forged Win32 IME executable hash rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: forged Win32 IME executable hash accepted'
        $failures++
    }
    $imeMissingPath = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeMissingPath.provenance.PSObject.Properties.Remove('executablePath')
    $imeMissingPathVerdict = Test-Win32ImeEvidence `
        -Result $imeMissingPath `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeMissingPathVerdict.Ok -and
        $null -eq $imeMissingPathVerdict.ExecutableHashMatches) {
        Write-Host '[test-release-readiness-a11y] ok: missing Win32 IME executable path rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: missing Win32 IME executable path accepted'
        $failures++
    }
    $imeDirty = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeDirty.provenance.worktreeDirty = 2
    $imeDirtyVerdict = Test-Win32ImeEvidence `
        -Result $imeDirty `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeDirtyVerdict.Ok -and -not $imeDirtyVerdict.HeadOk) {
        Write-Host '[test-release-readiness-a11y] ok: dirty Win32 IME evidence rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: dirty Win32 IME evidence accepted'
        $failures++
    }
    $imeBadShot = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeBadShot.screenshots.preedit.sha256 = $hashA
    $imeBadShotVerdict = Test-Win32ImeEvidence `
        -Result $imeBadShot `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeBadShotVerdict.Ok -and -not $imeBadShotVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME screenshot hash mismatch rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME screenshot hash mismatch accepted'
        $failures++
    }
    $imeBadDimensions = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeBadDimensions.screenshots.preedit.width = 9
    $imeBadDimensionsVerdict = Test-Win32ImeEvidence `
        -Result $imeBadDimensions `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeBadDimensionsVerdict.Ok -and -not $imeBadDimensionsVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME PNG dimensions mismatch rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME PNG dimensions mismatch accepted'
        $failures++
    }
    $imeInvalidPng = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeInvalidPng.screenshots.preedit.bytes = (Get-Item -LiteralPath $invalidPngPath).Length
    $imeInvalidPng.screenshots.preedit.sha256 = (Get-FileHash -LiteralPath $invalidPngPath -Algorithm SHA256).Hash
    $imeInvalidPng.screenshots.preedit.width = 1
    $imeInvalidPng.screenshots.preedit.height = 1
    $imeInvalidPngVerdict = Test-Win32ImeEvidence `
        -Result $imeInvalidPng `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $invalidPngPath `
        -CommittedPath $committedPath
    if (-not $imeInvalidPngVerdict.Ok -and -not $imeInvalidPngVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME structurally invalid PNG rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME structurally invalid PNG accepted'
        $failures++
    }
    $imeBadCrc = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeBadCrc.screenshots.preedit.bytes = (Get-Item -LiteralPath $badCrcPngPath).Length
    $imeBadCrc.screenshots.preedit.sha256 = (Get-FileHash -LiteralPath $badCrcPngPath -Algorithm SHA256).Hash
    $imeBadCrcVerdict = Test-Win32ImeEvidence `
        -Result $imeBadCrc `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $badCrcPngPath `
        -CommittedPath $committedPath
    if (-not $imeBadCrcVerdict.Ok -and -not $imeBadCrcVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME PNG chunk CRC mismatch rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME PNG chunk CRC mismatch accepted'
        $failures++
    }
    $imeNoIdat = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeNoIdat.screenshots.preedit.bytes = (Get-Item -LiteralPath $noIdatPngPath).Length
    $imeNoIdat.screenshots.preedit.sha256 = (Get-FileHash -LiteralPath $noIdatPngPath -Algorithm SHA256).Hash
    $imeNoIdat.screenshots.preedit.width = 160
    $imeNoIdat.screenshots.preedit.height = 100
    $imeNoIdatVerdict = Test-Win32ImeEvidence `
        -Result $imeNoIdat `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $noIdatPngPath `
        -CommittedPath $committedPath
    if (-not $imeNoIdatVerdict.Ok -and -not $imeNoIdatVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME PNG without IDAT rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME PNG without IDAT accepted'
        $failures++
    }
    $imeSolid = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeSolid.screenshots.preedit.bytes = (Get-Item -LiteralPath $solidPngPath).Length
    $imeSolid.screenshots.preedit.sha256 = (Get-FileHash -LiteralPath $solidPngPath -Algorithm SHA256).Hash
    $imeSolid.screenshots.preedit.width = 160
    $imeSolid.screenshots.preedit.height = 100
    $imeSolidVerdict = Test-Win32ImeEvidence `
        -Result $imeSolid `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $solidPngPath `
        -CommittedPath $committedPath
    if (-not $imeSolidVerdict.Ok -and -not $imeSolidVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: flat Win32 IME screenshot rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: flat Win32 IME screenshot accepted'
        $failures++
    }
    $imeSmall = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeSmall.screenshots.preedit.bytes = (Get-Item -LiteralPath $smallPngPath).Length
    $imeSmall.screenshots.preedit.sha256 = (Get-FileHash -LiteralPath $smallPngPath -Algorithm SHA256).Hash
    $imeSmall.screenshots.preedit.width = 16
    $imeSmall.screenshots.preedit.height = 8
    $imeSmallVerdict = Test-Win32ImeEvidence `
        -Result $imeSmall `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $smallPngPath `
        -CommittedPath $committedPath
    if (-not $imeSmallVerdict.Ok -and -not $imeSmallVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: undersized Win32 IME screenshot rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: undersized Win32 IME screenshot accepted'
        $failures++
    }
    $imeIdentical = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $identicalBytes = (Get-Item -LiteralPath $identicalPngPath).Length
    $identicalHash = (Get-FileHash -LiteralPath $identicalPngPath -Algorithm SHA256).Hash
    $imeIdentical.screenshots.preedit.bytes = $identicalBytes
    $imeIdentical.screenshots.preedit.sha256 = $identicalHash
    $imeIdentical.screenshots.preedit.width = 160
    $imeIdentical.screenshots.preedit.height = 100
    $imeIdentical.screenshots.committed.bytes = $identicalBytes
    $imeIdentical.screenshots.committed.sha256 = $identicalHash
    $imeIdentical.screenshots.committed.width = 160
    $imeIdentical.screenshots.committed.height = 100
    $imeIdenticalVerdict = Test-Win32ImeEvidence `
        -Result $imeIdentical `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $identicalPngPath `
        -CommittedPath $identicalPngPath
    if (-not $imeIdenticalVerdict.Ok -and -not $imeIdenticalVerdict.ScreenshotOk) {
        Write-Host '[test-release-readiness-a11y] ok: identical preedit/committed screenshots rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: identical preedit/committed screenshots accepted'
        $failures++
    }
    $imeBadCandidate = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeBadCandidate.candidate.targetThreadId = 999
    $imeBadCandidateVerdict = Test-Win32ImeEvidence `
        -Result $imeBadCandidate `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeBadCandidateVerdict.Ok -and -not $imeBadCandidateVerdict.CandidateOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME candidate PID/TID mismatch rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME candidate PID/TID mismatch accepted'
        $failures++
    }
    $imeMissingMarker = Test-Win32ImeEvidence `
        -Result $imeResult `
        -EvidenceText "PASS`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeMissingMarker.Ok -and -not $imeMissingMarker.MarkerOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME missing success marker rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME missing success marker accepted'
        $failures++
    }
    $imeSkip = [pscustomobject]@{
        mode = 'win32-ime-skip'
        status = 'SKIP'
        reason = 'input desktop is locked'
        provenance = [pscustomobject]@{
            head = $currentHead
            worktreeDirty = 0
            scriptSha256 = $imeScriptHash
            scriptPath = $imeScriptPath
        }
    }
    $imeSkipValid = Test-Win32ImeSkipEvidence `
        -Result $imeSkip `
        -ExpectedHead $currentHead `
        -RequireHeadBinding
    if ($imeSkipValid.Ok) {
        Write-Host '[test-release-readiness-a11y] ok: bound Win32 IME environment SKIP accepted as non-PASS'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: bound Win32 IME environment SKIP rejected'
        $failures++
    }
    $imeSkipForgedHash = $imeSkip | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    $imeSkipForgedHash.provenance.scriptSha256 = $hashA
    $imeSkipForgedHashVerdict = Test-Win32ImeSkipEvidence `
        -Result $imeSkipForgedHash `
        -ExpectedHead $currentHead `
        -RequireHeadBinding
    if (-not $imeSkipForgedHashVerdict.Ok -and
        $imeSkipForgedHashVerdict.ScriptHashMatches -eq $false) {
        Write-Host '[test-release-readiness-a11y] ok: forged Win32 IME SKIP script hash rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: forged Win32 IME SKIP script hash accepted'
        $failures++
    }
    $imeSkipDirty = $imeSkip | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    $imeSkipDirty.provenance.worktreeDirty = 2
    $imeSkipDirtyVerdict = Test-Win32ImeSkipEvidence `
        -Result $imeSkipDirty `
        -ExpectedHead $currentHead `
        -RequireHeadBinding
    if (-not $imeSkipDirtyVerdict.Ok -and -not $imeSkipDirtyVerdict.HeadOk) {
        Write-Host '[test-release-readiness-a11y] ok: dirty Win32 IME environment SKIP rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: dirty Win32 IME environment SKIP accepted'
        $failures++
    }
    $imeSkipMissingReason = $imeSkip | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    $imeSkipMissingReason.reason = ''
    $imeSkipMissingReasonVerdict = Test-Win32ImeSkipEvidence `
        -Result $imeSkipMissingReason `
        -ExpectedHead $currentHead `
        -RequireHeadBinding
    if (-not $imeSkipMissingReasonVerdict.Ok -and -not $imeSkipMissingReasonVerdict.ReasonOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME environment SKIP without reason rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME environment SKIP without reason accepted'
        $failures++
    }
    $imeSkipWrongMode = $imeSkip | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    $imeSkipWrongMode.mode = 'win32-ime-acceptance'
    $imeSkipWrongModeVerdict = Test-Win32ImeSkipEvidence `
        -Result $imeSkipWrongMode `
        -ExpectedHead $currentHead `
        -RequireHeadBinding
    if (-not $imeSkipWrongModeVerdict.Ok -and -not $imeSkipWrongModeVerdict.ModeOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME result mode is not accepted as environment SKIP'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME result mode was accepted as environment SKIP'
        $failures++
    }

    $imeMissingIds = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $imeMissingIds.candidate = [pscustomobject]@{ boundToTarget = $true }
    $imeMissingIdsVerdict = Test-Win32ImeEvidence `
        -Result $imeMissingIds `
        -EvidenceText "WIN32_IME_SMOKE_OK`r`n" `
        -ExpectedHead $currentHead `
        -RequireHeadBinding `
        -PreeditPath $preeditPath `
        -CommittedPath $committedPath
    if (-not $imeMissingIdsVerdict.Ok -and -not $imeMissingIdsVerdict.CandidateOk) {
        Write-Host '[test-release-readiness-a11y] ok: Win32 IME candidate missing PID/TID rejected'
    } else {
        Write-Host '[test-release-readiness-a11y] FAIL: Win32 IME candidate missing PID/TID accepted'
        $failures++
    }

    function Write-ImeEvidenceSet {
        param(
            [string]$Dir,
            [string]$ResultName,
            [object]$ResultObject,
            [string]$PreeditSource,
            [string]$CommittedSource
        )
        New-Item -ItemType Directory -Force -Path $Dir | Out-Null
        $suffix = ''
        $nameMatch = [regex]::Match($ResultName, '^win32-ime-result-(\d{4}-\d{2}-\d{2})\.json$')
        if ($nameMatch.Success) { $suffix = '-' + $nameMatch.Groups[1].Value }
        [System.IO.File]::WriteAllText(
            (Join-Path $Dir $ResultName),
            ($ResultObject | ConvertTo-Json -Depth 8) + "`n",
            ([System.Text.UTF8Encoding]::new($false))
        )
        [System.IO.File]::WriteAllText(
            (Join-Path $Dir ("win32-ime-acceptance$suffix.log")),
            "WIN32_IME_SMOKE_OK`r`n",
            ([System.Text.UTF8Encoding]::new($false))
        )
        Copy-Item -LiteralPath $PreeditSource `
            -Destination (Join-Path $Dir ("win32-ime-preedit$suffix.png")) -Force
        Copy-Item -LiteralPath $CommittedSource `
            -Destination (Join-Path $Dir ("win32-ime-committed$suffix.png")) -Force
    }

    $passFirstDir = Join-Path $imeTemp 'pass-first'
    $oldPass = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $oldPass | Add-Member -NotePropertyName timestampUtc `
        -NotePropertyValue ([datetime]::UtcNow.AddDays(-2).ToString('o')) -Force
    Write-ImeEvidenceSet `
        -Dir $passFirstDir `
        -ResultName 'win32-ime-result-2026-12-01.json' `
        -ResultObject $oldPass `
        -PreeditSource $preeditPath `
        -CommittedSource $committedPath
    $passFirstResultPath = Join-Path $passFirstDir 'win32-ime-result-2026-12-01.json'
    (Get-Item -LiteralPath $passFirstResultPath).LastWriteTime = (Get-Date).AddDays(-2)
    $newerSkip = $imeSkip | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    $newerSkip | Add-Member -NotePropertyName timestampUtc `
        -NotePropertyValue ([datetime]::UtcNow.ToString('o')) -Force
    $newerSkipPath = Join-Path $passFirstDir 'win32-ime-skip.json'
    [System.IO.File]::WriteAllText(
        $newerSkipPath,
        ($newerSkip | ConvertTo-Json -Depth 6) + "`n",
        ([System.Text.UTF8Encoding]::new($false))
    )
    $passFirstPick = Select-Win32ImeEvidence `
        -ResultFiles @(Get-Item -LiteralPath $passFirstResultPath) `
        -SkipFiles @(Get-Item -LiteralPath $newerSkipPath) `
        -ExpectedHead $currentHead `
        -AcceptedHeads @($currentHead) `
        -NowUtc ([datetime]::UtcNow) `
        -RequireHeadBinding
    if ($passFirstPick.Status -eq 'PASS' -and $passFirstPick.Archived) {
        Write-Host '[test-release-readiness-a11y] ok: fresh valid PASS beats a newer environment SKIP'
    } else {
        Write-Host "[test-release-readiness-a11y] FAIL: newer SKIP overrode a valid PASS ($($passFirstPick.Status) $($passFirstPick.Reason))"
        $failures++
    }

    $targetRoot = Join-Path $imeTemp 'target-root'
    $targetDir = Join-Path $targetRoot 'target\win32-ime'
    $targetPass = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $targetPass | Add-Member -NotePropertyName timestampUtc `
        -NotePropertyValue ([datetime]::UtcNow.ToString('o')) -Force
    Write-ImeEvidenceSet `
        -Dir $targetDir `
        -ResultName 'win32-ime-result.json' `
        -ResultObject $targetPass `
        -PreeditSource $preeditPath `
        -CommittedSource $committedPath
    $discoveredResults = @(Get-Win32ImeResultFiles -Root $targetRoot)
    $targetPick = Select-Win32ImeEvidence `
        -ResultFiles $discoveredResults `
        -SkipFiles @() `
        -ExpectedHead $currentHead `
        -AcceptedHeads @($currentHead) `
        -NowUtc ([datetime]::UtcNow) `
        -RequireHeadBinding
    if ($discoveredResults.Count -eq 1 -and
        $targetPick.Status -eq 'PASS' -and
        -not $targetPick.Archived) {
        Write-Host '[test-release-readiness-a11y] ok: target/win32-ime default result is discovered and marked unarchived'
    } else {
        Write-Host "[test-release-readiness-a11y] FAIL: target default result not selected as PASS ($($targetPick.Status) $($targetPick.Reason))"
        $failures++
    }

    $futureDir = Join-Path $imeTemp 'future'
    $futurePass = $imeResult | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    $futurePass | Add-Member -NotePropertyName timestampUtc `
        -NotePropertyValue ([datetime]::UtcNow.AddDays(1).ToString('o')) -Force
    Write-ImeEvidenceSet `
        -Dir $futureDir `
        -ResultName 'win32-ime-result-2026-12-02.json' `
        -ResultObject $futurePass `
        -PreeditSource $preeditPath `
        -CommittedSource $committedPath
    $futurePick = Select-Win32ImeEvidence `
        -ResultFiles @(Get-Item -LiteralPath (Join-Path $futureDir 'win32-ime-result-2026-12-02.json')) `
        -SkipFiles @() `
        -ExpectedHead $currentHead `
        -AcceptedHeads @($currentHead) `
        -NowUtc ([datetime]::UtcNow) `
        -RequireHeadBinding
    if ($futurePick.Status -eq 'FAIL' -and $futurePick.Age.Future) {
        Write-Host '[test-release-readiness-a11y] ok: obviously future evidence timestamp rejected'
    } else {
        Write-Host "[test-release-readiness-a11y] FAIL: future evidence timestamp accepted ($($futurePick.Status))"
        $failures++
    }

    $skipOnlyDir = Join-Path $imeTemp 'skip-only'
    New-Item -ItemType Directory -Force -Path $skipOnlyDir | Out-Null
    $boundSkip = $imeSkip | ConvertTo-Json -Depth 6 | ConvertFrom-Json
    $boundSkip | Add-Member -NotePropertyName timestampUtc `
        -NotePropertyValue ([datetime]::UtcNow.ToString('o')) -Force
    $skipOnlyPath = Join-Path $skipOnlyDir 'win32-ime-skip.json'
    [System.IO.File]::WriteAllText(
        $skipOnlyPath,
        ($boundSkip | ConvertTo-Json -Depth 6) + "`n",
        ([System.Text.UTF8Encoding]::new($false))
    )
    $skipOnlyPick = Select-Win32ImeEvidence `
        -ResultFiles @() `
        -SkipFiles @(Get-Item -LiteralPath $skipOnlyPath) `
        -ExpectedHead $currentHead `
        -AcceptedHeads @($currentHead) `
        -NowUtc ([datetime]::UtcNow) `
        -RequireHeadBinding
    if ($skipOnlyPick.Status -eq 'BLOCKED' -and $skipOnlyPick.Kind -eq 'SKIP') {
        Write-Host '[test-release-readiness-a11y] ok: clean-HEAD SKIP evidence remains BLOCKED, never PASS'
    } else {
        Write-Host "[test-release-readiness-a11y] FAIL: clean-HEAD SKIP evidence became $($skipOnlyPick.Status)"
        $failures++
    }
} finally {
    Remove-Item -LiteralPath $imeTemp -Recurse -Force -ErrorAction SilentlyContinue
}

$prePublishEvidence = Test-PrePublishGateEvidence -Output $prePublishGatePass
if ($prePublishEvidence.A11yPass -and
    $prePublishEvidence.WorkbenchPass -and
    $prePublishEvidence.WebPerfPass) {
    Write-Host '[test-release-readiness-a11y] ok: PrePublish gate evidence parses A11y + Workbench + WebPerf'
} else {
    Write-Host "[test-release-readiness-a11y] FAIL: PrePublish gate evidence parser missed a PASS marker: $($prePublishEvidence | ConvertTo-Json -Compress)"
    $failures++
}

$missingWorkbenchEvidence = Test-PrePublishGateEvidence -Output $prePublishGateMissingWorkbench
if (-not $missingWorkbenchEvidence.WorkbenchPass) {
    Write-Host '[test-release-readiness-a11y] ok: missing Workbench release smoke marker is rejected'
} else {
    Write-Host '[test-release-readiness-a11y] FAIL: missing Workbench release smoke marker was treated as PASS'
    $failures++
}

if ($failures -gt 0) {
    Write-Host "[test-release-readiness-a11y] $failures case(s) failed"
    exit 1
}
Write-Host "[test-release-readiness-a11y] ok: $($cases.Count) cases"
exit 0
