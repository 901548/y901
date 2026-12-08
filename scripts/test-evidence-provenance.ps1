# Self-test for scripts/evidence-provenance.ps1.
#
# These are pure accept/reject rules; no cargo, no full test run, no mutation
# of the real docs/evidence files.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'evidence-provenance.ps1')

$nowHead = 'b2f07c16d5a298b81436dfda2ffc0feaa390638c'
$oldHead = '1111111111111111111111111111111111111111'

function New-Case {
    param(
        [string]$Name,
        [string]$Text,
        [switch]$Require,
        [int]$CurrentDirty = -1,
        [string[]]$AcceptedHeads = @(),
        [bool]$ExpectedOk,
        [bool]$ExpectedBound,
        [string]$ExpectedProblem
    )
    $tmp = [System.IO.Path]::GetTempFileName()
    try {
        [System.IO.File]::WriteAllText($tmp, $Text, [System.Text.UTF8Encoding]::new($false))
        $fields = Read-EvidenceFields -Path $tmp
        $result = Test-EvidenceHeadBinding `
            -Fields $fields `
            -CurrentHead $nowHead `
            -CurrentDirty $CurrentDirty `
            -AcceptedHeads $AcceptedHeads `
            -RequireHeadBound:$Require
        $problemText = @($result.Problems) -join '; '
        $ok = ($result.Ok -eq $ExpectedOk) -and ($result.Bound -eq $ExpectedBound)
        if ($ExpectedProblem -and $problemText -notmatch [regex]::Escape($ExpectedProblem)) { $ok = $false }
        if ($ok) {
            Write-Host "[test-evidence-provenance] ok: $Name -> ok=$($result.Ok) bound=$($result.Bound)"
        } else {
            Write-Host "[test-evidence-provenance] FAIL: $Name expected ok=$ExpectedOk bound=$ExpectedBound problem~'$ExpectedProblem', got ok=$($result.Ok) bound=$($result.Bound) problems=$problemText"
            return $false
        }
        return $true
    } finally {
        Remove-Item -LiteralPath $tmp -ErrorAction SilentlyContinue
    }
}

$cases = @(
    @{
        Name = 'current HEAD + clean tree is release-grade'
        Text = "HEAD=$nowHead`nWORKTREE_DIRTY=0`npassed=2082`n"
        Require = $true
        CurrentDirty = 0
        ExpectedOk = $true
        ExpectedBound = $true
        ExpectedProblem = ''
    },
    @{
        Name = 'old HEAD is rejected when head binding is required'
        Text = "HEAD=$oldHead`nWORKTREE_DIRTY=0`npassed=2082`n"
        Require = $true
        CurrentDirty = 0
        ExpectedOk = $false
        ExpectedBound = $false
        ExpectedProblem = 'does not match current'
    },
    @{
        Name = 'code-equivalent evidence commit is accepted in release mode'
        Text = "HEAD=$oldHead`nWORKTREE_DIRTY=0`npassed=2082`n"
        Require = $true
        CurrentDirty = 0
        AcceptedHeads = @($oldHead)
        ExpectedOk = $true
        ExpectedBound = $true
        ExpectedProblem = ''
    },
    @{
        Name = 'missing HEAD is rejected when head binding is required'
        Text = "WORKTREE_DIRTY=0`npassed=2082`n"
        Require = $true
        CurrentDirty = 0
        ExpectedOk = $false
        ExpectedBound = $false
        ExpectedProblem = 'missing HEAD='
    },
    @{
        Name = 'dirty evidence is rejected when head binding is required'
        Text = "HEAD=$nowHead`nWORKTREE_DIRTY=3`npassed=2082`n"
        Require = $true
        CurrentDirty = 0
        ExpectedOk = $false
        ExpectedBound = $false
        ExpectedProblem = 'WORKTREE_DIRTY=3'
    },
    @{
        Name = 'current dirty tree is rejected even when evidence says clean'
        Text = "HEAD=$nowHead`nWORKTREE_DIRTY=0`npassed=2082`n"
        Require = $true
        CurrentDirty = 2
        ExpectedOk = $false
        ExpectedBound = $false
        ExpectedProblem = 'current WORKTREE_DIRTY=2'
    },
    @{
        Name = 'release mode rejects unknown current dirty state'
        Text = "HEAD=$nowHead`nWORKTREE_DIRTY=0`npassed=2082`n"
        Require = $true
        CurrentDirty = -1
        ExpectedOk = $false
        ExpectedBound = $false
        ExpectedProblem = 'missing current WORKTREE_DIRTY='
    },
    @{
        Name = 'non-release check reports current dirty tree as unbound'
        Text = "HEAD=$nowHead`nWORKTREE_DIRTY=0`npassed=2082`n"
        Require = $false
        CurrentDirty = 2
        ExpectedOk = $true
        ExpectedBound = $false
        ExpectedProblem = 'current WORKTREE_DIRTY=2'
    },
    @{
        Name = 'legacy unbound evidence is allowed only outside release mode'
        Text = "passed=2082`n"
        Require = $false
        ExpectedOk = $true
        ExpectedBound = $false
        ExpectedProblem = 'missing HEAD='
    }
)

$failures = 0
foreach ($case in $cases) {
    $ok = New-Case @case
    if (-not $ok) { $failures++ }
}

# Exercise the real ancestor/diff rule with a disposable repository under
# target/ (never the system temp directory, and never the real checkout).
$repoTest = Join-Path (Split-Path -Parent $PSScriptRoot) 'target\evidence-provenance-selftest'
if (Test-Path -LiteralPath $repoTest) {
    Remove-Item -LiteralPath $repoTest -Recurse -Force
}
New-Item -ItemType Directory -Force -Path (Join-Path $repoTest 'docs\evidence') | Out-Null
try {
    & git -C $repoTest init -q
    # Disable autocrlf so Windows Git does not emit LF/CRLF warnings into gate output.
    & git -C $repoTest config core.autocrlf false
    & git -C $repoTest config user.email 'evidence-selftest@example.invalid'
    & git -C $repoTest config user.name 'Evidence Selftest'
    [System.IO.File]::WriteAllText((Join-Path $repoTest 'src.txt'), "code`n", [System.Text.UTF8Encoding]::new($false))
    [System.IO.File]::WriteAllText((Join-Path $repoTest 'docs\evidence\e.txt'), "base`n", [System.Text.UTF8Encoding]::new($false))
    & git -C $repoTest add -A
    & git -C $repoTest commit -q -m 'candidate'
    if ($LASTEXITCODE -ne 0) { throw 'candidate commit failed' }
    $candidate = ((& git -C $repoTest rev-parse HEAD) -join '').Trim()

    [System.IO.File]::WriteAllText((Join-Path $repoTest 'docs\evidence\e.txt'), "evidence`n", [System.Text.UTF8Encoding]::new($false))
    & git -C $repoTest add -A
    & git -C $repoTest commit -q -m 'evidence'
    if ($LASTEXITCODE -ne 0) { throw 'evidence commit failed' }
    $evidenceCommit = ((& git -C $repoTest rev-parse HEAD) -join '').Trim()
    if (-not (Test-EvidenceCommitCodeEquivalent -EvidenceHead $candidate -CurrentHead $evidenceCommit -Root $repoTest)) {
        Write-Host '[test-evidence-provenance] FAIL: docs-only evidence commit was not accepted'
        $failures++
    } else {
        Write-Host '[test-evidence-provenance] ok: docs-only evidence commit is code-equivalent'
    }

    [System.IO.File]::WriteAllText((Join-Path $repoTest 'src.txt'), "changed code`n", [System.Text.UTF8Encoding]::new($false))
    & git -C $repoTest add -A
    & git -C $repoTest commit -q -m 'code change'
    if ($LASTEXITCODE -ne 0) { throw 'code commit failed' }
    $codeCommit = ((& git -C $repoTest rev-parse HEAD) -join '').Trim()
    if (Test-EvidenceCommitCodeEquivalent -EvidenceHead $candidate -CurrentHead $codeCommit -Root $repoTest) {
        Write-Host '[test-evidence-provenance] FAIL: code change between candidate and HEAD was accepted'
        $failures++
    } else {
        Write-Host '[test-evidence-provenance] ok: code change between candidate and HEAD is rejected'
    }
} catch {
    Write-Host "[test-evidence-provenance] FAIL: ancestor rule self-test: $($_.Exception.Message)"
    $failures++
} finally {
    Remove-Item -LiteralPath $repoTest -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures -gt 0) {
    Write-Host "[test-evidence-provenance] $failures case(s) failed"
    exit 1
}
Write-Host "[test-evidence-provenance] ok: $($cases.Count) cases"
exit 0
