# Shared, side-effect-free provenance helpers for release evidence.
#
# Evidence files such as numbers.txt / linux-numbers.txt / a11y logs are only
# release-grade when they record the checkout that produced them:
#   HEAD=<commit>
#   WORKTREE_DIRTY=<count>
#
# Keep these functions pure so scripts and their self-tests can exercise the
# accept/reject rules without running cargo or touching the real evidence files.

function Read-EvidenceFields {
    param([string]$Path)

    $fields = @{}
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path)) {
        return $fields
    }
    $lines = [System.IO.File]::ReadAllLines($Path, [System.Text.UTF8Encoding]::new($false))
    foreach ($line in $lines) {
        if ($line -match '^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$') {
            $fields[$matches[1].ToLowerInvariant()] = $matches[2]
        }
    }
    return $fields
}

function Test-EvidenceHeadBinding {
    param(
        [hashtable]$Fields = @{},
        [string]$CurrentHead = '',
        [int]$CurrentDirty = -1,
        [string[]]$AcceptedHeads = @(),
        [switch]$RequireHeadBound
    )

    $head = if ($Fields.ContainsKey('head')) { ([string]$Fields['head']).Trim() } else { '' }
    $dirtyText = if ($Fields.ContainsKey('worktree_dirty')) { ([string]$Fields['worktree_dirty']).Trim() } else { '' }
    $dirty = -1
    if ($dirtyText -match '^\d+$') { $dirty = [int]$dirtyText }
    $accepted = @($AcceptedHeads | Where-Object { -not [string]::IsNullOrWhiteSpace([string]$_) } | ForEach-Object { ([string]$_).Trim() })
    $headMatches = $false
    if (-not [string]::IsNullOrWhiteSpace($head)) {
        $headMatches = (-not [string]::IsNullOrWhiteSpace($CurrentHead) -and $head -eq $CurrentHead.Trim()) -or
            ($accepted -contains $head)
    }

    $problems = @()
    if ([string]::IsNullOrWhiteSpace($head)) {
        $problems += 'missing HEAD='
    } elseif (-not $headMatches) {
        $problems += "HEAD=$head does not match current $CurrentHead"
    }
    if ($dirty -lt 0) {
        $problems += 'missing WORKTREE_DIRTY='
    } elseif ($dirty -ne 0) {
        $problems += "WORKTREE_DIRTY=$dirty (release requires 0)"
    }
    if ($CurrentDirty -ge 0 -and $CurrentDirty -ne 0) {
        $problems += "current WORKTREE_DIRTY=$CurrentDirty (release requires 0)"
    } elseif ($RequireHeadBound -and $CurrentDirty -lt 0) {
        $problems += 'missing current WORKTREE_DIRTY='
    }
    $bound = ($problems.Count -eq 0)
    return [pscustomobject]@{
        Ok       = if ($RequireHeadBound) { $bound } else { $true }
        Bound    = $bound
        Problems = $problems
    }
}

# A release is normally committed in two steps:
#   1. the code/docs candidate commit;
#   2. an evidence-only commit produced from a clean checkout of step 1.
#
# The evidence therefore names the candidate commit, while the final tag points
# at the evidence commit.  That is safe only when every path changed between the
# two commits is release record material.  This helper proves that invariant
# without requiring a self-referential commit hash (which is impossible: the
# evidence file cannot contain the hash of the commit that contains it).
function Test-EvidenceCommitCodeEquivalent {
    param(
        [string]$EvidenceHead,
        [string]$CurrentHead,
        [string]$Root
    )

    $evidence = ([string]$EvidenceHead).Trim()
    $current = ([string]$CurrentHead).Trim()
    if ([string]::IsNullOrWhiteSpace($evidence) -or [string]::IsNullOrWhiteSpace($current)) {
        return $false
    }
    if ($evidence -notmatch '^[0-9A-Fa-f]{7,40}$' -or $current -notmatch '^[0-9A-Fa-f]{7,40}$') {
        return $false
    }
    if ($evidence -eq $current) {
        return $true
    }
    if ([string]::IsNullOrWhiteSpace($Root) -or -not (Get-Command git -ErrorAction SilentlyContinue)) {
        return $false
    }

    & git -C $Root cat-file -e "$evidence^{commit}" 2>$null
    if ($LASTEXITCODE -ne 0) { return $false }
    & git -C $Root merge-base --is-ancestor $evidence $current 2>$null
    if ($LASTEXITCODE -ne 0) { return $false }

    $changed = @(& git -C $Root diff --name-only "$evidence..$current" 2>$null)
    if ($LASTEXITCODE -ne 0) { return $false }
    foreach ($path in $changed) {
        $p = ([string]$path).Trim()
        if ([string]::IsNullOrWhiteSpace($p)) { continue }
        # Release-record updates are allowed between the tested candidate and
        # the tagged evidence commit.  Everything else (crates, scripts,
        # manifests, generated web/template sources) must be byte-identical.
        if ($p -notmatch '^docs/' -and
            $p -ne 'README.md' -and
            $p -ne 'README.zh-CN.md') {
            return $false
        }
    }
    return $true
}

function Get-EvidenceAcceptedHeads {
    param(
        [string]$CurrentHead,
        [string[]]$EvidenceHeads = @(),
        [string]$Root
    )

    $accepted = @()
    if (-not [string]::IsNullOrWhiteSpace($CurrentHead)) {
        $accepted += $CurrentHead.Trim()
    }
    foreach ($head in @($EvidenceHeads)) {
        $h = ([string]$head).Trim()
        if ([string]::IsNullOrWhiteSpace($h) -or $accepted -contains $h) { continue }
        if (Test-EvidenceCommitCodeEquivalent -EvidenceHead $h -CurrentHead $CurrentHead -Root $Root) {
            $accepted += $h
        }
    }
    return @($accepted | Select-Object -Unique)
}
