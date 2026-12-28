# Y901 fuzz harnesses (P12.5)

This directory is a **standalone Cargo workspace**. It is intentionally not a
member of the repository root workspace:

- `cargo test --workspace` at the repository root never builds it;
- it may depend on `libfuzzer-sys` without adding that dependency to the
  production crates;
- `cargo fuzz` can point at `fuzz/Cargo.toml` without touching `Cargo.lock`.

Everything the targets exercise lives in `src/lib.rs`. Each entry point takes
`&[u8]` and asserts only documented invariants, so the same code backs both the
nightly libFuzzer targets and the stable smoke tests.

## Targets

| Target | Entry point | Surface |
| --- | --- | --- |
| `utf8_text` | `utf8_text` | UAX #29 grapheme boundaries, cell layout, caret snapping, `TextBuffer` edits |
| `shaping_cluster` | `shaping_cluster` | rustybuzz shaping, cluster mapping, caret table, fail-closed face errors |
| `font_parse` | `font_parse` | `ttf-parser` face parsing, glyph lookup, geometry, rasterizer (including truncated fixtures) |
| `layout_constraints` | `layout_constraints` | flex measure/arrange with hostile constraints, grid tracks and placement errors |
| `event_sequences` | `event_sequences` | `UiTree` dispatch across keyboard, pointer, scroll, focus, IME and action events |
| `reconcile_widget` | `reconcile_widget` | `insert_node` / `remove_node` / root replacement / state migration / duplicate-id rejection |
| `png_decode` | `png_decode` | `Image::from_png` decoding limits, normalized color formats, semantics and measured geometry |
| `vt_paste` | `vt_paste` | incremental VT parsing, UTF-8 chunking, grid reflow/row invariants, paste sanitization and bracketed-paste detection |

No system fonts are used. Shaping and parsing consume the checked-in fixtures in
`crates/y901-render/testdata/fonts/` via `include_bytes!`.

## Deterministic smoke tests (any stable toolchain, including Windows)

```powershell
$env:Y901_FUZZ_TARGET_DIR = Join-Path (Split-Path -Parent $PWD) "Y901-fuzz-target"
$env:CARGO_TARGET_DIR = $env:Y901_FUZZ_TARGET_DIR
$env:CARGO_INCREMENTAL = "0"
cargo test --manifest-path fuzz\Cargo.toml --locked
```

or:

```powershell
pwsh scripts\fuzz-smoke.ps1
```

`scripts/fuzz-smoke.ps1` defaults to a sibling `Y901-fuzz-target` directory so
build output stays outside the worktree without hard-coding a local drive
letter. Set `Y901_FUZZ_TARGET_DIR` to use a different cache location.

`tests/smoke.rs` replays a fixed corpus (valid and invalid UTF-8, emoji ZWJ
sequences, RTL/Indic text, pseudo-random blobs, valid/truncated PNGs and terminal
control sequences) through all eight entry points. A panic fails the test
exactly like a libFuzzer crash would.

## Running the real fuzzers (nightly + libFuzzer)

`cargo-fuzz` needs a nightly toolchain and, in practice, a Unix-like host; it
does not run on Windows MSVC. From the repository root:

```bash
cargo install cargo-fuzz
cd fuzz
cargo +nightly fuzz run utf8_text --features fuzzing
cargo +nightly fuzz run shaping_cluster --features fuzzing
cargo +nightly fuzz run font_parse --features fuzzing
cargo +nightly fuzz run layout_constraints --features fuzzing
cargo +nightly fuzz run event_sequences --features fuzzing
cargo +nightly fuzz run reconcile_widget --features fuzzing
cargo +nightly fuzz run png_decode --features fuzzing
cargo +nightly fuzz run vt_paste --features fuzzing
```

`libfuzzer-sys` is optional and gated behind the `fuzzing` feature, which is
why plain `cargo test` works without it. The `[[bin]]` targets declare
`required-features = ["fuzzing"]`, so Cargo skips them when the feature is off.

Seed each fuzzer with the smoke corpus if desired:

```bash
mkdir -p corpus/utf8_text
printf 'e\xcc\x81x' > corpus/utf8_text/seed
cargo +nightly fuzz run utf8_text --features fuzzing corpus/utf8_text
```

Artifacts (`corpus/`, `artifacts/`, `coverage/`) are git-ignored.

## Invariants asserted

- grapheme boundary lists start at `0`, end at `text.len()`, are sorted and land
  on UTF-8 char boundaries;
- `snap` / `next_boundary` / `prev_boundary` never return a non-boundary;
- cell layout sizes are finite and non-negative; line/caret offsets are valid
  char boundaries; selection rects are finite;
- shaping glyph clusters and caret stops are valid UTF-8 boundaries, carets are
  ordered and include both endpoints, and a missing face fails closed;
- parsed glyph advances/geometry are finite and rasterized bitmaps respect
  `MAX_GLYPH_DIM`;
- finite flex/grid constraints produce finite geometry; invalid grid placements
  return `Err` instead of panicking;
- event dispatch never drops nodes or creates duplicate ids;
- tree mutation keeps the root mounted, keeps ids unique and keeps rects finite.
- decoded PNGs stay within side/byte limits, expose matching dimensions in
  semantics and produce finite measured geometry; malformed PNGs return `Err`;
- incremental VT parsing keeps cursor, scroll, style indices and visible rows
  in bounds across chunk boundaries, `reflow` and `set_rows`; paste sanitization
  is idempotent and removes unsafe controls; bracketed-paste detection produces
  the same state for whole-buffer and chunked feeds.

`shaping_cluster` and `font_parse` run the production `shaping` feature of
`y901-render`; no runtime code or Cargo manifest of the main workspace is
modified by this crate.
