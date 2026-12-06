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

foreach ($name in @('Test-A11yMachineEvidenceText', 'Test-A11yMachineEvidenceHead', 'Select-A11yMachineEvidence')) {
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

if ($failures -gt 0) {
    Write-Host "[test-release-readiness-a11y] $failures case(s) failed"
    exit 1
}
Write-Host "[test-release-readiness-a11y] ok: $($cases.Count) cases"
exit 0
