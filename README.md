# Y901

[![crates.io](https://img.shields.io/crates/v/y901.svg)](https://crates.io/crates/y901)
[![docs.rs](https://img.shields.io/docsrs/y901)](https://docs.rs/y901)
[![CI](https://github.com/901548/y901/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/901548/y901/actions/workflows/ci.yml)
[![license](https://img.shields.io/crates/l/y901.svg)](#license)

A pure-Rust, zero-C cross-platform **general-purpose GUI framework** with its own
Win32/D3D11, X11/EGL-GLES3 and Web/WebGL2 backends. It uses retained-mode widgets and a
backend-neutral text pipeline: the compatibility `CellGridEngine` keeps the
`0.5em × 1em` contract for terminal-style tools, while `ProportionalEngine` produces
shaped, bidi-aware line boxes when the optional `shaping` feature is enabled. Terminal
support is one use case, not the framework's identity or default dependency surface.

> [中文说明](https://github.com/901548/y901/blob/main/README.zh-CN.md) ·
> [Roadmap](https://github.com/901548/y901/blob/main/docs/ROADMAP.md) ·
> [0.14 plan](https://github.com/901548/y901/blob/main/docs/PLAN_0.14.0.md) ·
> [0.13 → 0.14 migration (in progress)](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md) ·
> [0.13 plan (archive)](https://github.com/901548/y901/blob/main/docs/PLAN_0.13.0.md) ·
> [0.13 migration](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.13.md) ·
> [v0.14.0 notes (release-ready)](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md) ·
> [v0.13.1 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.13.1.md) ·
> [Platform support](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) ·
> [v0.12.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.12.0.md) ·
> [v0.11.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.11.0.md) ·
> [v0.10.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.10.0.md) ·
> [v0.9.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.9.0.md) ·
> [v0.8.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.8.0.md) ·
> [v0.7.1 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.7.1.md) ·
> [v0.7.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.7.0.md)

## Status

**Experimental (0.x).** Windows/D3D11 is the reference platform (Tier 1). Linux/X11 is
supported on a best-effort basis (Tier 2), using EGL/GLES3 when the system provides it
and MIT-SHM/PutImage CPU presentation otherwise. The browser backend is a **demo/reach** tier
(Tier 3), not production-ready. macOS and Wayland have no backend. See
[docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) for the exact support matrix and what is out of scope.

## Install

> v0.13.1 is the latest published release on crates.io (2026-12-08).
> 0.14.0 is release-ready but not yet uploaded; the snippet below is the
> intended registry usage once publishing is authorized.

```toml
[dependencies]
y901 = "0.14.0"
```

`y901` is the **single entry point**: it re-exports the general-purpose
implementation crates. Terminal support is an explicit optional extension:

```toml
# Option A: enable the facade feature (legacy alias: "extras")
y901 = { version = "0.14.0", features = ["terminal"] }

# Option B: depend on the extension directly
y901-extras = "0.14.0"
```

The default `y901` dependency graph contains **no `y901-extras`, terminal widget,
VT parser, PTY, `portable-pty` or process-spawning crates**.

```rust
use y901::prelude::*;

fn main() -> Result<(), String> {
    // No `#[cfg(target_os)]` in application code: platform selection happens inside y901.
    let runtime = y901::create_runtime();
    let _ = runtime; // Starting a window requires a display; see examples/
    Ok(())
}
```

## Quick start

The five-minute path (new project → running window) is in
[docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md).
For a standalone application, start from the
[Y901 app template](https://github.com/901548/y901/blob/main/templates/y901-app/README.md);
the [examples index](https://github.com/901548/y901/blob/main/examples/README.md)
lists the runnable component and platform samples.

```bash
# Minimal facade example (depends on `y901` only)
cargo run --example hello -p y901

# Component gallery (lives in y901-shell, hence -p)
cargo run -p y901-shell --example static_page   # layout / colours / rounded corners
cargo run -p y901-shell --example table         # table multi-select, multi-sort, column resize and row filtering
cargo run -p y901-shell --example list_view     # virtual list, multi-select and live row filtering
cargo run -p y901-shell --example alert         # four alert variants
cargo run -p y901-shell --example form_field    # field layout + aggregated form validation
cargo run -p y901-shell --example component_gallery  # menu bar / split / scroll / context menu / tooltip / radio group
cargo run --manifest-path examples/workbench/Cargo.toml  # three-window reference app (run_session + product components)
cargo run -p y901-shell --features shaping --example text_i18n  # Arabic/Hebrew/Devanagari/emoji/bidi shaped text
```

## Developer tools

- **Native desktop diagnostics (opt-in):** the `desktop-debug` feature binds a
  `DebugProbe` to one window and returns completed-frame snapshots from a background
  thread. Start with the `native_debug` example and the
  [Win32 native debug runbook](https://github.com/901548/y901/blob/main/docs/runbooks/win32-debug.md).
  The X11 backend exposes the same feature; the automated smoke currently runs on Windows.
- **Browser diagnostics:** `www/debug.html` provides a unified tree/renderer/input/host
  snapshot, bounded action traces, semantic-tree queries and schema-validated action
  dispatch. Build and troubleshooting steps are in the
  [Web runbook](https://github.com/901548/y901/blob/main/docs/runbooks/web.md).
  Build the fixture with `scripts/web-build.ps1 -Profile release -DevTools`; production
  release intentionally omits `y901_tree_probe*` / `y901_debug_*`.
- **Web accessibility:** enable the `a11y` feature for the hidden ARIA mirror. The Web
  smoke covers AX roles, names, values, the IME focus proxy and form live-region
  freshness; `www/a11y-form.html` is the dedicated form fixture. Human screen-reader
  acceptance remains separate in
  [docs/A11Y_ACCEPTANCE.md](https://github.com/901548/y901/blob/main/docs/A11Y_ACCEPTANCE.md).

## Components

| Category | Widgets |
|---|---|
| Input | `Button` `TextInput` `TextArea` `Checkbox` `RadioGroup` `Switch` `Slider` `NumberInput` `ComboBox` |
| Form | `FormField` (label/help/error semantics) + `Form` (ordered validation, error summary, first-invalid focus) + `DatePicker` |
| Layout | `Flex` (with `radius`/`border`) `Grid` `Stack` `ScrollView` `SplitView` `Tabs` |
| Data | `Table` (editable cells) `ListView` `TreeView` `Image` `RichText` `TextLabel` |
| Feedback | `Spinner` `ProgressBar` `EmptyState` `ErrorState` `Alert` `ToastQueue` `Badge` `Skeleton` |
| Navigation | `CommandPalette` `Menu` `MenuBar` `Dialog` `ContextMenu` `Tooltip` `Popover` |

## Known limitations

- **International text: true shaping is opt-in.** `TextLabel`, `Button`, `TextInput` and
  `TextArea` consume the `TextLayoutEngine` line-box contract; `Table` and `TreeView`
  use shaped advances and directional drawing for their single-line cells/rows;
  `RichText` keeps its span-aware pipeline but uses paragraph-level bidi without
  re-parsing each wrapped line. No migrated widget assumes a fixed cell for text
  geometry. Without the `shaping` feature, the built-in backends still report cell
  advances (`0.5em × 1em`, `NSimSun` by default), so line boxes stay compatible but
  text remains monospaced. The
  `shaping` feature (off by default; use
  `y901 = { version = "0.14.0", features = ["shaping"] }`) adds a rustybuzz shaping pass,
  Unicode bidi (P2/P3 direction + visual reordering), grapheme-cluster segmentation and a
  platform fallback font chain (Windows: Segoe UI/Tahoma/YaHei/SimSun/Nirmala; Linux:
  DejaVu/Noto). `SoftBackend` / `GpuCanvas` shaped drawing and measurement, plus
  `TextInput` / `TextArea` caret, selection, hit-testing and `TextArea` soft wrapping,
  consume the same shaped layout; Windows soft and D3D11 paths share it, while
  `Y901_FONT=legacy` explicitly falls back to DirectWrite. Whole-cluster font-face
  selection, simplified CJK kinsoku and emoji ZWJ handling are tested. Still **not**
  implemented: hyphenation, justification, exhaustive script-by-script typographic
  validation, and color glyph painting beyond a monochrome alpha silhouette (COLR/CPAL
  and SVG layers are not expanded). CJK participates through the fallback chain with
  real glyph advances when shaping is enabled; this is still not a claim of exhaustive
  complex-text support.
- **Accessibility: semantics tree + AccessKit bridge.** `Widget::semantics` exposes roles,
  labels, values, actions and state; the optional `y901-a11y` crate (facade feature `a11y`)
  maps that to AccessKit, with Windows UIA and Linux AT-SPI adapters behind features.
  Windows native UIA has been exercised with real NVDA and captured speech; Linux AT-SPI
  and the Web ARIA mirror have automated tree/keyboard coverage, but real screen-reader
  acceptance on Linux and Web is still pending.
- **Proportional typography is not the default yet.** `cell_metrics_for` still derives
  `0.5em × 1em` cells for the compatibility pipeline, and the default font remains
  `NSimSun`. `FontConfig::modern()` selects `Microsoft YaHei UI`, but callers must also
  enable `shaping` to get proportional advances, bidi and grapheme-correct caret
  movement. The contract, cache rules and current gaps are documented in
  [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md).
- **macOS and Wayland are out of scope.** Wayland users run through XWayland.
- **Browser backend (Tier 3).** Multiple canvases/runtimes per page (`create_runtime_on`),
  persistent framebuffer with dirty-rectangle clear/repaint and `putImageData`
  (static frames do no work; full-frame fallback), hidden-input IME with no
  candidate-window positioning; independent OS popups remain unsupported in the
  browser (desktop Win32/X11 have experimental native popup surfaces).
  The 2D fallback swaps BGRA to RGBA in `chunks_exact(4)` blocks. With the optional
  `webgl` feature, the UI is recorded into the same 96-byte instanced GPU scene used
  by the desktop backends and drawn by WebGL2; glyphs are still CPU-rasterised into
  the shared atlas, while SDF rectangles, gradients, text and images are GPU quads.
  WebGL2 context loss/restore rebuilds all resources and re-uploads image textures.
  `scripts/web-bgra-swap-bench.ps1` reproduces the 1080p 2D conversion toggles; the
  32-bit word variant measured slower on both the host and Node/V8 wasm32 and is
  intentionally not used.
  Pointer Events keep drags alive outside the canvas, and high-frequency
  `pointermove` is coalesced to the latest position at the DOM boundary while
  button and keyboard events retain queue order. Consecutive same-position,
  same-modifier wheel events also accumulate their deltas without crossing
  button or keyboard events.
  For framework and application debugging, `www/debug.html` exposes a unified
  snapshot through `y901_debug_snapshot_for(id)` (tree, renderer, raw input,
  host events, fullscreen and opt-in frame stages), plus
  `y901_debug_set_enabled_for(id, on)`, `y901_debug_runtimes()` and a lazy,
  tagged semantic-tree inspector with `queryTree` / `filterTree`, backed by
  `y901_tree_probe_for(id)`. The snapshot also carries a bounded 64-entry
  timeline of low-noise input events and Host commands
  (`hostEvents.trace` / `traceCapacity` / `traceTotal`);
  `y901_debug_clear_trace_for(id)` resets it without touching counters or the
  semantic tree. Selected nodes expose their declared action specs;
  `y901_tree_action_for(id)` validates the declared argument name/type and
  rejects unknown nodes, undeclared actions, or missing/wrong-typed arguments
  before touching the widget.
  FileDrop exposes browser-provided name/size/MIME metadata, not absolute paths. DOM semantics
  exist only behind the opt-in `a11y` feature (a hidden ARIA mirror wired into the frame loop).
  Runtime fullscreen uses the standard Fullscreen API (user gesture required; the headless
  Chrome smoke verifies both enter and exit).
  An optional Playwright matrix also runs Firefox 159 and WebKit 27.2 through real input,
  Tab/ARIA traversal, two runtimes on one page, and WebGL2 context recovery. On Windows,
  Playwright WebKit is a MiniBrowser (not Safari), and its framework-to-system clipboard
  direction is an explicit SKIP.
  The Chrome smoke also covers non-secure-context clipboard fallback and CDP-denied
  clipboard permissions (including a caught `NotAllowedError` with no unhandled
  rejection); real Safari/macOS and OS permission prompts remain untested.
  Real headless Chrome AXTree tests cover roles, names, values, stable DOM ids,
  `aria-activedescendant`, a read-only IME focus proxy, Tab/Shift+Tab traversal, and table /
  TreeView / ListView / Tabs / ComboBox / MenuBar keyboard navigation with Enter commit and
  current-cell/tree-item/list-item/tab/option/menu-item summaries;
  **real screen-reader users are still untested for Web**. On Windows native windows, NVDA
  2026.2 has been driven through real UIA actions while its speech was captured from the
  default speaker and transcribed with Whisper (title, button, live status, checkbox, switch,
  slider/number arrow keys, textbox, combobox, table, tree and Tab order); browse-mode reading
  of the static list, initial assertive-alert timing, and human subjective listening remain
  outside that evidence. The default `y901` facade and the optional `y901-extras`
  extension both build for `wasm32`; `TerminalWidget` works there, but `attach_shell`
  returns an error because a browser cannot spawn a process.
- **0.x API.** Breaking changes bump the minor version (0.3.0, 0.4.0 …) and ship migration
  notes in `docs/RELEASE_NOTES_v*.md`; published version numbers are never reused.

## Repository layout (12 crates)

```
y901                 single entry point: re-exports + prelude + create_runtime()
y901-core            pure primitives: interval sets / Unicode display width
y901-ui              framework: Widget / UiTree / layout / events / theme / animation / semantics
y901-a11y            semantics -> AccessKit bridge (Windows UIA / Linux AT-SPI, behind features)
y901-widgets         widgets: Button / Table / Alert / Switch / ...
y901-extras          optional subsystem extensions: currently TerminalWidget (grid + VT + PTY)
y901-render          software rasterizer + shared GPU scene recorder + TTF engine + atlas
y901-runtime         platform-agnostic contracts: Host / PlatformRuntime / frames / fonts
y901-backend-win32   Win32 + D3D11 + DirectWrite + IME + DPI
y901-backend-x11     X11 backend + optional runtime-loaded EGL/GLES3 scene
y901-backend-web     browser backend (WebGL2 scene optional; 2D fallback)
y901-shell           app shell: create_runtime() + clipboard + secrets + screenshots
```

`y901-extras` is the only optional subsystem extension crate. It is never a default dependency of
`y901-core`, `y901-ui`, `y901-widgets`, `y901-render`, the platform backends,
`y901-shell` or the `y901` facade.
It is also the maintained home for terminal support; there is no separate
`y901-terminal` crate.

## Documentation

- [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) — install, first window, next steps
- [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) — support tiers and out-of-scope platforms
- [docs/ROADMAP.md](https://github.com/901548/y901/blob/main/docs/ROADMAP.md) — historical roadmap (2026-11-21); current work is in PLAN_0.14.0.md
- [docs/PLAN_0.14.0.md](https://github.com/901548/y901/blob/main/docs/PLAN_0.14.0.md) — active 0.14 plan: developer tools, real-device validation, Web release gate
- [docs/PLAN_0.13.0.md](https://github.com/901548/y901/blob/main/docs/PLAN_0.13.0.md) — completed 0.13 plan (archive)
- [docs/COMPONENT_CATALOG.md](https://github.com/901548/y901/blob/main/docs/COMPONENT_CATALOG.md) — widget catalog, examples and feature matrix
- [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md) — line-box contract, shaping, caching, cluster mapping and cross-backend rules
- [docs/COOKBOOK.md](https://github.com/901548/y901/blob/main/docs/COOKBOOK.md) — app patterns: timers, status bars, accordions and invalidation
- [docs/MIGRATION_0.14.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md) — 0.13 → 0.14 migration (development tree, unreleased)
- [docs/MIGRATION_0.13.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.13.md) — 0.12 → 0.13 migration
- [docs/RELEASE_NOTES_v0.14.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md) — 0.14.0 release-ready notes
- [docs/RELEASE_NOTES_v0.13.1.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.13.1.md) — 0.13.1 metadata hotfix notes
- [docs/RELEASE_NOTES_v0.13.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.13.0.md) — 0.13.0 release notes
- [docs/A11Y_ACCEPTANCE.md](https://github.com/901548/y901/blob/main/docs/A11Y_ACCEPTANCE.md) — 10-minute screen-reader acceptance checklist (needs a human)
- [docs/STATUS.md](https://github.com/901548/y901/blob/main/docs/STATUS.md) — current state, gates and evidence (Chinese)
- [docs/FRAMEWORK.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK.md) — architecture, component model, rendering contract (Chinese)
- [docs/FRAMEWORK_GUIDE.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK_GUIDE.md) — component/application development guide (Chinese)
- [docs/ARCHITECTURE_BLOCKS.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE_BLOCKS.md) — logical blocks, dependency policy and evolution rules (Chinese)
- [docs/CRATES_IO.md](https://github.com/901548/y901/blob/main/docs/CRATES_IO.md) — release process and pitfalls (Chinese)
- [docs/WASM.md](https://github.com/901548/y901/blob/main/docs/WASM.md) — browser backend design and gaps (Chinese)
- [docs/runbooks/win32.md](https://github.com/901548/y901/blob/main/docs/runbooks/win32.md) — Windows build/run/test/evidence runbook, including opt-in Win32 UIA smoke (Chinese)
- [docs/runbooks/x11.md](https://github.com/901548/y901/blob/main/docs/runbooks/x11.md) — Linux/X11 build/test/evidence runbook (Chinese)
- [docs/runbooks/web.md](https://github.com/901548/y901/blob/main/docs/runbooks/web.md) — browser build/smoke/ARIA/debug runbook (Chinese)
- [examples/README.md](https://github.com/901548/y901/blob/main/examples/README.md) — runnable examples index (Chinese)
- [docs/MIGRATION_0.9.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.9.md) — 0.8 → 0.9 terminal split

Internal design documents are written in Chinese; public entry points (README, quick start,
platform matrix) are in English.

## Reporting problems

This is a 0.x project with no support SLA, but reports are welcome and read:

- **Bugs / feature requests** — open an issue at
  <https://github.com/901548/y901/issues>. Templates are provided; please include the
  `y901` version, OS/backend (Win32 / X11 / Web) and a minimal reproduction.
- **Security issues** — do **not** open a public issue. Use the repository's
  **Security → Report a vulnerability** tab (see [SECURITY.md](https://github.com/901548/y901/blob/main/SECURITY.md)). If that tab
  is not available to you, open an issue titled `[SECURITY]` with no details and you will
  be contacted privately.
- **Usage questions** — same issue tracker, `question` label.

## Contributing

See [CONTRIBUTING.md](https://github.com/901548/y901/blob/main/CONTRIBUTING.md) (Chinese). CI enforces the full gate; PRs must also
keep `cargo deny check` green. The repository favours pure-Rust implementations: the
zero-C-dependency guard in `crates/y901-shell/tests/no_c_deps.rs` rejects `-sys` crates and
C/C++ build scripts.

## License

Dual-licensed under either [MIT](https://github.com/901548/y901/blob/main/LICENSE-MIT) or
[Apache-2.0](https://github.com/901548/y901/blob/main/LICENSE-APACHE), at your option.
