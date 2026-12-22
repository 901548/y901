# Block dependency guard for Y901.
# Source of truth: docs/ARCHITECTURE_BLOCKS.md.
#
# This script checks internal production dependencies from `cargo metadata`.
# dev-dependencies are intentionally excluded: they are test-only and must not
# appear in public API signatures. Target-specific and optional dependencies
# are included because they still define the allowed block direction.

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    # Do not pipe native output through Out-String: when the gate is launched
    # with redirected stdio, PowerShell 5.1 may decode cargo's UTF-8 JSON with
    # the local ANSI code page. Cargo manifests contain Chinese descriptions,
    # so that turns valid JSON into mojibake (and can break the parser).
    # Read the child process explicitly as UTF-8 instead.
    $cargo = (Get-Command cargo -CommandType Application -ErrorAction Stop).Source
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $cargo
    $psi.Arguments = 'metadata --no-deps --format-version 1 --offline'
    $psi.WorkingDirectory = $root
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $proc = [System.Diagnostics.Process]::Start($psi)
    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderrTask = $proc.StandardError.ReadToEndAsync()
    $proc.WaitForExit()
    $json = $stdoutTask.Result
    $metadataErr = $stderrTask.Result
    $metadataCode = $proc.ExitCode
    if ($metadataCode -ne 0) {
        if ($metadataErr) { Write-Host $metadataErr }
        Write-Host "[arch] FAIL: cargo metadata exited $metadataCode"
        exit 1
    }

    try {
        $meta = $json | ConvertFrom-Json
    } catch {
        Write-Host "[arch] FAIL: cannot parse cargo metadata JSON: $($_.Exception.Message)"
        exit 1
    }

    $allowed = @{
        'y901-core'           = @()
        'y901-ui'             = @('y901-core')
        'y901-render'         = @('y901-core', 'y901-ui')
        'y901-a11y'           = @('y901-ui')
        'y901-widgets'        = @('y901-core', 'y901-ui')
        'y901-runtime'        = @('y901-core', 'y901-ui')
        'y901-extras'         = @('y901-core', 'y901-ui')
        'y901-backend-win32'  = @('y901-core', 'y901-ui', 'y901-runtime', 'y901-render', 'y901-a11y')
        'y901-backend-x11'    = @('y901-core', 'y901-ui', 'y901-runtime', 'y901-render', 'y901-a11y')
        'y901-backend-wayland' = @('y901-ui', 'y901-runtime', 'y901-render', 'y901-a11y')
        'y901-backend-web'    = @('y901-core', 'y901-ui', 'y901-runtime', 'y901-render', 'y901-a11y')
        'y901-shell'          = @(
            'y901-core', 'y901-ui', 'y901-render', 'y901-widgets', 'y901-runtime',
            'y901-a11y', 'y901-backend-win32', 'y901-backend-x11', 'y901-backend-wayland',
            'y901-backend-web'
        )
        'y901'                = @(
            'y901-core', 'y901-ui', 'y901-render', 'y901-widgets', 'y901-runtime',
            'y901-a11y', 'y901-extras', 'y901-shell',
            'y901-backend-win32', 'y901-backend-x11', 'y901-backend-web'
        )
    }

    $packages = @($meta.packages | Where-Object { $_.name -like 'y901*' })
    $known = @{}
    foreach ($package in $packages) {
        $known[$package.name] = $true
    }

    $violations = @()
    $edgeCount = 0

    foreach ($package in ($packages | Sort-Object name)) {
        if (-not $allowed.ContainsKey($package.name)) {
            $violations += "unclassified workspace crate: $($package.name)"
            continue
        }

        $deps = @(
            $package.dependencies |
                Where-Object { $_.name -like 'y901*' -and $_.kind -ne 'dev' } |
                ForEach-Object { $_.name } |
                Sort-Object -Unique
        )
        foreach ($dep in $deps) {
            $edgeCount++
            if (-not $known.ContainsKey($dep)) {
                $violations += "$($package.name) -> $dep (not a workspace crate)"
                continue
            }
            if (@($allowed[$package.name]) -notcontains $dep) {
                $violations += "$($package.name) -> $dep (not allowed by block policy)"
            }
        }

        $edgeText = if ($deps.Count -eq 0) { '(none)' } else { $deps -join ', ' }
        Write-Host "[arch] $($package.name) -> $edgeText"
    }

    if ($violations.Count -gt 0) {
        Write-Host "[arch] FAIL: block dependency violations:"
        foreach ($violation in $violations) {
            Write-Host "  - $violation"
        }
        exit 1
    }

    Write-Host "[arch] ok: $($packages.Count) crates, $edgeCount internal production edges match the block policy"
    exit 0
} finally {
    Pop-Location
}
