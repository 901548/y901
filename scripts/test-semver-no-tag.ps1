# Behavioural self-test for the no-tag semver bootstrap rule.
#
# A fake `git` on PATH makes `git describe --tags` return nothing, so the
# script exercises the first-release branch without touching the real repo's
# tags or running cargo.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'check-semver-bump.ps1'
$fakeDir = Join-Path $env:TEMP ("y901-fake-git-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $fakeDir | Out-Null
$fakeGit = Join-Path $fakeDir 'git.cmd'
@'
@echo off
if "%1"=="describe" exit /b 0
if "%1"=="log" exit /b 0
exit /b 0
'@ | Set-Content -LiteralPath $fakeGit -Encoding Ascii

function Invoke-SemverNoTag {
    param([string]$Bootstrap = '', [switch]$UseSwitch)
    $oldPath = $env:PATH
    $oldBootstrap = $env:Y901_SEMVER_BOOTSTRAP
    try {
        $env:PATH = "$fakeDir;$oldPath"
        $env:Y901_SEMVER_BOOTSTRAP = $Bootstrap
        $args = @('-NoProfile', '-File', $script)
        if ($UseSwitch) { $args += '-Bootstrap' }
        $out = & powershell @args 2>&1 | Out-String
        return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
    } finally {
        $env:PATH = $oldPath
        $env:Y901_SEMVER_BOOTSTRAP = $oldBootstrap
    }
}

$failures = 0
try {
    $denied = Invoke-SemverNoTag
    if ($denied.Code -ne 1 -or $denied.Out -notmatch '首次发布必须显式') {
        Write-Host "[test-semver-no-tag] FAIL: no tag without bootstrap should exit 1, got $($denied.Code)"
        Write-Host ($denied.Out -split "`n" | Select-Object -Last 6 | Out-String)
        $failures++
    } else {
        Write-Host '[test-semver-no-tag] ok: no tag without bootstrap is rejected'
    }

    $allowedByEnv = Invoke-SemverNoTag -Bootstrap '1'
    if ($allowedByEnv.Code -ne 0 -or $allowedByEnv.Out -notmatch 'bootstrap') {
        Write-Host "[test-semver-no-tag] FAIL: Y901_SEMVER_BOOTSTRAP=1 should pass, got $($allowedByEnv.Code)"
        $failures++
    } else {
        Write-Host '[test-semver-no-tag] ok: Y901_SEMVER_BOOTSTRAP=1 allows first release'
    }

    $allowedBySwitch = Invoke-SemverNoTag -UseSwitch
    if ($allowedBySwitch.Code -ne 0 -or $allowedBySwitch.Out -notmatch 'bootstrap') {
        Write-Host "[test-semver-no-tag] FAIL: -Bootstrap should pass, got $($allowedBySwitch.Code)"
        $failures++
    } else {
        Write-Host '[test-semver-no-tag] ok: -Bootstrap allows first release'
    }
} finally {
    Remove-Item -LiteralPath $fakeDir -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures -gt 0) {
    Write-Host "[test-semver-no-tag] $failures case(s) failed"
    exit 1
}
Write-Host '[test-semver-no-tag] ok: 3 cases'
exit 0
