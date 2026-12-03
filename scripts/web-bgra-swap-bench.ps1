<#
.SYNOPSIS
  Host and wasm32 microbenchmark for the Web BGRA -> RGBA swap.

.DESCRIPTION
  Compiles tiny standalone Rust programs and compares:
    1. indexed bytewise channel swap (the implementation used before
       2026-12-02);
    2. chunked bytewise channel swap;
    3. 32-bit word swap (rejected after measurement on both targets).

  The host section uses rustc -O. The wasm32 section runs the same loops in
  Node/V8. Neither is a canvas measurement; browser-level correctness and
  upload behavior are covered by scripts/web-smoke.ps1.

.EXAMPLE
  pwsh -NoProfile -File scripts/web-bgra-swap-bench.ps1 |
    Tee-Object docs/evidence/web-bgra-swap-microbench-2026-12-02.log
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 10000)]
    [int]$Frames = 200,
    [ValidateRange(1, 50)]
    [int]$Samples = 5
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$rustc = (Get-Command rustc -ErrorAction SilentlyContinue).Source
if (-not $rustc) {
    throw 'rustc is required'
}

$outDir = Join-Path $root 'target\web-bgra-swap-bench'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$source = Join-Path $outDir 'bench.rs'
$binary = Join-Path $outDir 'bench'
if ($env:OS -eq 'Windows_NT') {
    $binary += '.exe'
}
$wasmSource = Join-Path $outDir 'bench_wasm.rs'
$wasmBinary = Join-Path $outDir 'bench_wasm.wasm'
$nodeRunner = Join-Path $outDir 'bench_wasm.mjs'

$program = @'
use std::hint::black_box;
use std::time::{Duration, Instant};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const BYTES: usize = WIDTH * HEIGHT * 4;

fn swap_bytewise_indexed(src: &[u8], dst: &mut [u8]) {
    let n = src.len().min(dst.len()) / 4 * 4;
    for i in (0..n).step_by(4) {
        dst[i] = src[i + 2];
        dst[i + 1] = src[i + 1];
        dst[i + 2] = src[i];
        dst[i + 3] = src[i + 3];
    }
}

fn swap_bytewise_chunks(src: &[u8], dst: &mut [u8]) {
    let n = src.len().min(dst.len()) / 4 * 4;
    for (s, d) in src[..n].chunks_exact(4).zip(dst[..n].chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

fn swap_u32(src: &[u8], dst: &mut [u8]) {
    let n = src.len().min(dst.len()) / 4 * 4;
    for (s, d) in src[..n].chunks_exact(4).zip(dst[..n].chunks_exact_mut(4)) {
        let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        let rgba = (v & 0xFF00_FF00) | ((v & 0x00FF_0000) >> 16) | ((v & 0x0000_00FF) << 16);
        d.copy_from_slice(&rgba.to_le_bytes());
    }
}

fn sample<F: FnMut() -> u8>(frames: usize, mut frame: F) -> Duration {
    let start = Instant::now();
    for _ in 0..frames {
        black_box(frame());
    }
    start.elapsed()
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    values[values.len() / 2]
}

fn run<F: FnMut(&[u8], &mut [u8])>(
    label: &str,
    frames: usize,
    samples: usize,
    src: &[u8],
    dst: &mut [u8],
    mut convert: F,
) -> Vec<f64> {
    for _ in 0..20 {
        convert(src, dst);
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let elapsed = sample(frames, || {
            convert(src, dst);
            dst[0]
        });
        times.push(elapsed.as_secs_f64() * 1_000.0 / frames as f64);
    }
    println!(
        "{label}_ms={}",
        times.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>().join(",")
    );
    times
}

fn main() {
    let frames: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let samples: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    let mut src = vec![0u8; BYTES];
    for (i, b) in src.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(31) + 17) & 0xFF) as u8;
    }
    let mut indexed = vec![0u8; BYTES];
    let mut chunked = vec![0u8; BYTES];
    let mut wordwise = vec![0u8; BYTES];

    let indexed_times = run(
        "indexed",
        frames,
        samples,
        &src,
        &mut indexed,
        swap_bytewise_indexed,
    );
    let chunked_times = run(
        "chunked",
        frames,
        samples,
        &src,
        &mut chunked,
        swap_bytewise_chunks,
    );
    let word_times = run("u32", frames, samples, &src, &mut wordwise, swap_u32);
    assert_eq!(indexed, chunked, "indexed and chunked swaps diverged");
    assert_eq!(indexed, wordwise, "indexed and u32 swaps diverged");

    let indexed_ms = median(indexed_times);
    let chunked_ms = median(chunked_times);
    let word_ms = median(word_times);
    let gbps = |ms: f64| BYTES as f64 * frames as f64 / (ms / 1_000.0) / 1_000_000_000.0;
    println!("frames={frames} samples={samples}");
    println!("pixels={} bytes_per_frame={BYTES}", WIDTH * HEIGHT);
    println!("indexed_median_ms={indexed_ms:.3}");
    println!("chunked_median_ms={chunked_ms:.3}");
    println!("u32_median_ms={word_ms:.3}");
    println!("indexed_gbps={:.2}", gbps(indexed_ms));
    println!("chunked_gbps={:.2}", gbps(chunked_ms));
    println!("u32_gbps={:.2}", gbps(word_ms));
    println!("u32_vs_indexed={:.2}x", indexed_ms / word_ms);
    println!("u32_vs_chunked={:.2}x", chunked_ms / word_ms);
    println!("CHECK: outputs identical");
}
'@

$wasmProgram = @'
#![no_std]

use core::hint::black_box;
use core::panic::PanicInfo;

const PIXELS: usize = 1920 * 1080;
const BYTES: usize = PIXELS * 4;
static mut SRC: [u8; BYTES] = [0; BYTES];
static mut DST: [u8; BYTES] = [0; BYTES];

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {}
}

#[no_mangle]
pub extern "C" fn src_ptr() -> *mut u8 {
    core::ptr::addr_of_mut!(SRC).cast::<u8>()
}

#[no_mangle]
pub extern "C" fn dst_ptr() -> *mut u8 {
    core::ptr::addr_of_mut!(DST).cast::<u8>()
}

#[no_mangle]
pub extern "C" fn len() -> usize {
    BYTES
}

fn buffers() -> (&'static [u8], &'static mut [u8]) {
    unsafe {
        (
            core::slice::from_raw_parts(core::ptr::addr_of!(SRC).cast::<u8>(), BYTES),
            core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(DST).cast::<u8>(), BYTES),
        )
    }
}

fn indexed(src: &[u8], dst: &mut [u8]) {
    for i in (0..BYTES).step_by(4) {
        dst[i] = src[i + 2];
        dst[i + 1] = src[i + 1];
        dst[i + 2] = src[i];
        dst[i + 3] = src[i + 3];
    }
}

fn chunked(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

fn wordwise(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        let rgba = (v & 0xFF00_FF00) | ((v & 0x00FF_0000) >> 16) | ((v & 0x0000_00FF) << 16);
        d.copy_from_slice(&rgba.to_le_bytes());
    }
}

fn run(iterations: u32, convert: fn(&[u8], &mut [u8])) -> u32 {
    let mut first = 0;
    for _ in 0..iterations {
        let (src, dst) = buffers();
        convert(src, dst);
        first = dst[0];
        black_box(first);
    }
    first as u32
}

#[no_mangle]
pub extern "C" fn run_indexed(iterations: u32) -> u32 {
    run(iterations, indexed)
}

#[no_mangle]
pub extern "C" fn run_chunked(iterations: u32) -> u32 {
    run(iterations, chunked)
}

#[no_mangle]
pub extern "C" fn run_u32(iterations: u32) -> u32 {
    run(iterations, wordwise)
}
'@

$nodeRunnerSource = @'
import { readFile } from 'node:fs/promises';

const path = new URL('./bench_wasm.wasm', import.meta.url);
const { instance } = await WebAssembly.instantiate(await readFile(path), {});
const {
  memory,
  src_ptr,
  dst_ptr,
  len,
  run_indexed,
  run_chunked,
  run_u32,
} = instance.exports;

const bytes = len();
const src = new Uint8Array(memory.buffer, src_ptr(), bytes);
for (let i = 0; i < bytes; i += 1) src[i] = (i * 31 + 17) & 0xff;
const dst = new Uint8Array(memory.buffer, dst_ptr(), bytes);
const frames = Number(process.argv[2] ?? 200);
const samples = Number(process.argv[3] ?? 5);

function assertFirstPixel() {
  if (dst[0] !== 79 || dst[1] !== 48 || dst[2] !== 17 || dst[3] !== 110) {
    throw new Error(`unexpected first pixel: ${dst[0]},${dst[1]},${dst[2]},${dst[3]}`);
  }
}

function measure(run) {
  for (let i = 0; i < 20; i += 1) run(1);
  const times = [];
  for (let s = 0; s < samples; s += 1) {
    const start = performance.now();
    run(frames);
    times.push((performance.now() - start) / frames);
    assertFirstPixel();
  }
  times.sort((a, b) => a - b);
  return times;
}

const indexed = measure(run_indexed);
const expected = Uint8Array.from(dst);
const chunked = measure(run_chunked);
const wordwise = measure(run_u32);
if (Buffer.compare(Buffer.from(expected), Buffer.from(dst)) !== 0) {
  throw new Error('implementations diverged');
}

const fmt = (times) => times.map((v) => v.toFixed(3)).join(',');
const median = (times) => times[Math.floor(times.length / 2)];
console.log(`frames=${frames} samples=${samples}`);
console.log(`pixels=${bytes / 4} bytes_per_frame=${bytes}`);
console.log(`indexed_ms=${fmt(indexed)}`);
console.log(`chunked_ms=${fmt(chunked)}`);
console.log(`u32_ms=${fmt(wordwise)}`);
console.log(`indexed_median_ms=${median(indexed).toFixed(3)}`);
console.log(`chunked_median_ms=${median(chunked).toFixed(3)}`);
console.log(`u32_median_ms=${median(wordwise).toFixed(3)}`);
console.log(`chunked_vs_indexed=${(median(indexed) / median(chunked)).toFixed(2)}x`);
console.log(`u32_vs_chunked=${(median(chunked) / median(wordwise)).toFixed(2)}x`);
console.log('CHECK: outputs identical');
'@

Set-Content -LiteralPath $source -Value $program -Encoding utf8NoBOM
Set-Content -LiteralPath $wasmSource -Value $wasmProgram -Encoding utf8NoBOM
Set-Content -LiteralPath $nodeRunner -Value $nodeRunnerSource -Encoding utf8NoBOM
& $rustc --edition=2021 -C opt-level=3 -o $binary $source
if ($LASTEXITCODE -ne 0) {
    throw "rustc failed (exit $LASTEXITCODE)"
}

Write-Output '# Y901 Web BGRA -> RGBA microbenchmark'
Write-Output "date=$((Get-Date).ToString('yyyy-MM-dd HH:mm:ss zzz'))"
Write-Output "host=$([System.Environment]::MachineName) os=$([System.Environment]::OSVersion.VersionString)"
Write-Output "rustc=$(& $rustc --version)"
if ($env:OS -eq 'Windows_NT') {
    $cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name)
    Write-Output "cpu=$cpu"
}
Write-Output 'scope=CPU loops only; browser canvas behavior is covered by web-smoke.ps1'
Write-Output "size=1920x1080x4"
Write-Output '==> host rustc -O'
& $binary $Frames $Samples
if ($LASTEXITCODE -ne 0) {
    throw "benchmark failed (exit $LASTEXITCODE)"
}

$node = (Get-Command node -ErrorAction SilentlyContinue).Source
if (-not $node) {
    Write-Output '==> wasm32 Node/V8'
    Write-Output 'SKIP: node not found; host results remain valid'
    return
}

Write-Output '==> wasm32 Node/V8'
Write-Output "node=$(& $node --version)"
& $rustc --edition=2021 --target wasm32-unknown-unknown --crate-type cdylib `
    -C opt-level=3 -o $wasmBinary $wasmSource
if ($LASTEXITCODE -ne 0) {
    throw "rustc wasm32 failed (exit $LASTEXITCODE)"
}
& $node $nodeRunner $Frames $Samples
if ($LASTEXITCODE -ne 0) {
    throw "wasm benchmark failed (exit $LASTEXITCODE)"
}
