# P0/P1 glyph + clip_quad optimization — 2026-12-06

## Scope

- Win32 `TextEngine::glyph_at`: cached hit uses one `cache.get`; missing check only on miss.
- Win32 `TextEngine::glyph_at_scale`: construct `ScaledGlyph` directly from L0 fields; no `GlyphInfo`/mips clone.
- Win32 and `y901-render/src/gpu.rs` `clip_quad`: fully-contained quads return original pos/size/uv without division/UV remap.
- No `Instance` layout, shader, batch, or P2/P3 changes.

## Before / after

1920x1080 D3D11, 60 frames, 10 warmup, full_refresh / partial_dirty.

| Metric | r3 baseline | r4-opt | r4-opt-b |
|---|---:|---:|---:|
| `command_gen` median | 661.05us | 478.1us (-27.7%) | 473.6us (-28.4%) |
| `command_gen` p95 | 933.1us | 636.5us (-31.8%) | 648.4us (-30.5%) |
| `command_gen` p99 | 1087.7us | 704.9us (-35.2%) | 778.0us (-28.5%) |
| partial `command_gen` median | 17.6us | 13.2us (-25.0%) | 14.2us (-19.3%) |
| full instances | 10,366 | 10,366 | 10,366 |
| partial instances | 52 | 52 | 52 |
| full wall median | 6,902.6us | 6,692us | 6,816us |
| `gpu_execute` median | 147.5us | 147.5us | 146.4us |

Note: r2 measured the same release binary at `command_gen` median 1528.6us; the r2/r3
spread shows the benchmark still needs CPU affinity / power-plan capture for stable
cross-run comparison. The r4 numbers are two consecutive runs and are consistent.

Evidence files:

- `perf-frame-1080p-2026-12-06-r3.log` (baseline)
- `perf-frame-1080p-2026-12-06-r4-opt.log` / `-d3d11.json`
- `perf-frame-1080p-2026-12-06-r4-opt-b.log` / `-d3d11.json`

## Tests

- `cargo test -p y901-backend-win32 --lib --offline`: 141 passed, 0 failed, 2 ignored.
- `cargo test -p y901-render --lib --offline`: 161 passed, 0 failed, 1 ignored.
- `cargo test -p y901-backend-win32 --test d3d_text_scaling --offline -- --nocapture`: 3 passed; s=1.0 pixel hash identical (0 bytes different).
- `cargo test -p y901-backend-win32 --test backend_parity --offline -- --ignored --nocapture`: 1 passed; D3D vs Soft MAD 0.0086 (existing gamma tolerance).
- New deterministic guards:
  - cached glyph hit: exactly 1 cache probe, 0 missing probes;
  - negatively cached glyph: exactly 1 cache probe, 1 missing probe;
  - `glyph_at_scale` equals `glyph_at_size` for `A`, `g`, `0`, `.`, `/`, `中`, always level 0;
  - `clip_quad` contained identity, partial-overlap reference equivalence, outside rejection, and a grid equivalence sweep in both implementations.

## Residual risks

- `glyph_at` uses a narrow `unsafe` reborrow so the cached hit can return before the
  mutable rasterize branch. Safety depends on the `&mut self` signature preventing cache
  mutation while the returned `&GlyphInfo` is alive; adding interior mutability later
  would invalidate that argument.
- `clip_quad` fully-contained fast path returns the original UV instead of recomputing
  `uv0 + (uv1 - uv0) * 1.0`; pixel tests pass, but a future bit-exact internal-UV test
  could observe a 1-ULP difference on partial cases.
- `TextEngine::glyph_at_scale` intentionally ignores the scale parameter because the
  DirectWrite path has no mip chain. If mips are added there, the override must be updated.
- The GPU scene path uses `MyFontEngine`, so it gets the clip fast path but not the
  Win32 `TextEngine` lookup/scale changes. That is out of this P0/P1 scope.
