#!/usr/bin/env pwsh
# Replay the deterministic P12.5 fuzz corpus on a stable toolchain.
# The real libFuzzer targets require nightly + a Unix-like host; see fuzz/README.md.

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root "fuzz\Cargo.toml"
$targetDir = if ($env:Y901_FUZZ_TARGET_DIR) {
    $env:Y901_FUZZ_TARGET_DIR
} else {
    # Keep build artifacts outside the worktree and avoid assuming a local drive
    # letter. CI and local callers can override this with an explicit directory.
    Join-Path (Split-Path -Parent $root) "Y901-fuzz-target"
}

$env:CARGO_TARGET_DIR = $targetDir
$env:CARGO_INCREMENTAL = "0"

Write-Host "fuzz smoke: manifest=$manifest"
Write-Host "fuzz smoke: CARGO_TARGET_DIR=$targetDir"

cargo test --manifest-path $manifest --locked
if ($LASTEXITCODE -ne 0) {
    Write-Error "fuzz smoke tests failed with exit code $LASTEXITCODE"
    exit $LASTEXITCODE
}

Write-Host "fuzz smoke: OK"
