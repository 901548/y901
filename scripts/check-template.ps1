[CmdletBinding()]
param(
    [switch]$Online,
    [switch]$SkipWasm,
    [switch]$SelfTest,
    [string]$ManifestPath
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$manifest = if ([string]::IsNullOrWhiteSpace($ManifestPath)) {
    Join-Path $root 'templates/y901-app/Cargo.toml'
} else {
    [IO.Path]::GetFullPath($ManifestPath)
}
$templateRoot = Split-Path $manifest -Parent
$hostOnly = $false

if (-not (Test-Path -LiteralPath $manifest)) {
    Write-Host "[template] FAIL: missing $manifest"
    exit 1
}

$cargoFlags = @('--locked')
if (-not $Online) { $cargoFlags += '--offline' }
$oldTarget = $env:CARGO_TARGET_DIR
if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $hostTag = if ($env:OS -eq 'Windows_NT') { 'windows' } else { 'unix' }
    $env:CARGO_TARGET_DIR = Join-Path $root "target/template-y901-app-$hostTag"
}

function Invoke-TemplateCheck {
    param(
        [string]$Name,
        [string[]]$CargoArgs
    )
    Write-Host "[template] $Name"
    Write-Host "[template] cargo $($CargoArgs -join ' ')"
    & cargo @CargoArgs 2>&1 | Out-Host
    $code = $LASTEXITCODE
    if ($code -ne 0) {
        Write-Host "[template] FAIL: $Name (exit $code)"
        exit $code
    }
}

function Remove-TemplateSelfCase {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { return }
    $templatesRoot = [IO.Path]::GetFullPath((Join-Path $root 'templates')) + [IO.Path]::DirectorySeparatorChar
    $full = [IO.Path]::GetFullPath($Path)
    if ($full.StartsWith($templatesRoot, [StringComparison]::OrdinalIgnoreCase)) {
        Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Invoke-TemplateSelfTest {
    $templatesRoot = Join-Path $root 'templates'
    $caseSuffix = [guid]::NewGuid().ToString('N')
    $brokenCase = Join-Path $templatesRoot ".check-template-self-test-manifest-$caseSuffix"
    $lockCase = Join-Path $templatesRoot ".check-template-self-test-lock-$caseSuffix"
    $hostExe = if ($PSVersionTable.PSEdition -eq 'Core') { 'pwsh' } else { 'powershell' }

    try {
        foreach ($caseDir in @($brokenCase, $lockCase)) {
            New-Item -ItemType Directory -Path $caseDir -Force | Out-Null
            Copy-Item -LiteralPath (Join-Path $templateRoot 'Cargo.toml') -Destination (Join-Path $caseDir 'Cargo.toml') -Force
            $sourceLock = Join-Path $templateRoot 'Cargo.lock'
            if (Test-Path -LiteralPath $sourceLock) {
                Copy-Item -LiteralPath $sourceLock -Destination (Join-Path $caseDir 'Cargo.lock') -Force
            }
            Copy-Item -LiteralPath (Join-Path $templateRoot 'src') -Destination (Join-Path $caseDir 'src') -Recurse -Force
        }

        Add-Content -LiteralPath (Join-Path $brokenCase 'Cargo.toml') -Value "`ninvalid = [`n"
        Remove-Item -LiteralPath (Join-Path $lockCase 'Cargo.lock') -Force -ErrorAction SilentlyContinue

        foreach ($case in @(
            @{ Name = 'broken-manifest'; Manifest = (Join-Path $brokenCase 'Cargo.toml') },
            @{ Name = 'missing-lock'; Manifest = (Join-Path $lockCase 'Cargo.toml') }
        )) {
            $childArgs = @(
                '-NoProfile',
                '-File', $PSCommandPath,
                '-ManifestPath', $case.Manifest,
                '-SkipWasm'
            )
            if ($Online) { $childArgs += '-Online' }
            Write-Host "[template] self-test: $($case.Name) must fail"
            $childOut = & $hostExe @childArgs 2>&1 | Out-String
            $childCode = $LASTEXITCODE
            if ($childCode -eq 0) {
                Write-Host $childOut
                throw "self-test '$($case.Name)' unexpectedly passed"
            }
            if ($childCode -eq 2) {
                Write-Host $childOut
                throw "self-test '$($case.Name)' only reached the host-only skip status; the negative case was not exercised"
            }
            Write-Host "[template] self-test: $($case.Name) failed as expected (exit $childCode)"
        }

        Write-Host '[template] self-test: template smoke must select the Cargo.lock wasm-bindgen'
        $bindgenSelfTest = & $hostExe -NoProfile -File (Join-Path $root 'scripts/web-template-smoke.ps1') `
            -SelfTestBindgen 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0 -or
            $bindgenSelfTest -notmatch '\[template-smoke\] BINDGEN SELF-TEST: PASS') {
            Write-Host $bindgenSelfTest
            throw 'template smoke wasm-bindgen selection self-test failed'
        }
        Write-Host '[template] self-test: template smoke wasm-bindgen selection passed'
    } finally {
        Remove-TemplateSelfCase $brokenCase
        Remove-TemplateSelfCase $lockCase
    }
}

try {
    $metadataOut = & cargo metadata --manifest-path $manifest --no-deps --format-version 1 @cargoFlags 2>&1 | Out-String
    $metadataCode = $LASTEXITCODE
    if ($metadataCode -ne 0) {
        Write-Host $metadataOut
        Write-Host "[template] FAIL: cargo metadata (exit $metadataCode)"
        exit $metadataCode
    }
    $metadata = $metadataOut | ConvertFrom-Json
    $workspaceRoot = [IO.Path]::GetFullPath([string]$metadata.workspace_root)
    $expectedRoot = [IO.Path]::GetFullPath($templateRoot)
    if ($workspaceRoot -ne $expectedRoot) {
        Write-Host "[template] FAIL: template is not its own workspace root"
        Write-Host "  expected: $expectedRoot"
        Write-Host "  actual:   $workspaceRoot"
        exit 1
    }

    $nativeArgs = @('check', '--manifest-path', $manifest) + $cargoFlags
    Invoke-TemplateCheck 'native host check' $nativeArgs

    if (-not $SkipWasm) {
        $targets = ((& rustup target list --installed 2>&1) -join "`n")
        if ($targets -notmatch 'wasm32-unknown-unknown') {
            Write-Host '[template] FAIL: wasm32-unknown-unknown is not installed'
            Write-Host '[template] run: rustup target add wasm32-unknown-unknown'
            exit 1
        }
        $wasmArgs = @(
            'check',
            '--manifest-path', $manifest,
            '--target', 'wasm32-unknown-unknown'
        ) + $cargoFlags
        Invoke-TemplateCheck 'wasm32 check' $wasmArgs
    } else {
        Write-Host '[template] skipped: wasm32 check (-SkipWasm)'
        $hostOnly = $true
    }

    if ($SelfTest) {
        Invoke-TemplateSelfTest
    }

    if ($hostOnly) {
        Write-Host '[template] TEMPLATE NOT FULLY VERIFIED: native host check passed, wasm32 check skipped (-SkipWasm).'
        Write-Host '[template] exit 2: rerun without -SkipWasm for the full native + wasm check.'
        exit 2
    }

    Write-Host '[template] OK'
    exit 0
}
finally {
    if ($null -eq $oldTarget) {
        Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    } else {
        $env:CARGO_TARGET_DIR = $oldTarget
    }
}
