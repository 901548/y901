# Y901

> 版本基线 / Version baseline: `0.16.0`

[![crates.io](https://img.shields.io/crates/v/y901.svg)](https://crates.io/crates/y901)
[![docs.rs](https://img.shields.io/docsrs/y901)](https://docs.rs/y901)
[![license](https://img.shields.io/crates/l/y901.svg)](#license)

A pure-Rust, zero-C, cross-platform **general-purpose GUI framework** with its own
Win32/D3D11, X11/EGL-GLES3 and Web/WebGL2 backends.

[中文说明](https://github.com/901548/y901/blob/main/README.zh-CN.md) ·
[Quick start](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) ·
[Platform support](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) ·
[v0.16.0 release notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.16.0.md)

## Status

`0.16.0` is the current release and the latest published version on crates.io
(`0.15.0` was the previous release). The framework is experimental (0.x),
but the repository, packaging metadata and public entry points are kept in a
release-ready state.

| Tier | Platform | Commitment |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | Reference platform |
| T2 | Linux / X11 (Wayland via XWayland) | Best effort |
| Experimental | Linux / native Wayland (opt-in `wayland` feature) | Experimental only; default stays X11/XWayland |
| T3 | Web / wasm32 | Demo and reach tier; headless Chrome CPU 2D and WebGL2/SwiftShader dev smoke passes; hardware-GPU/IME/input/screen-reader acceptance NOT VERIFIED |
| Out of scope | macOS | Not promised |

See [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) for the
full support matrix.

## Install

```toml
[dependencies]
y901 = "0.16.0" # latest published release
```

`y901` is the single entry point. Optional capabilities are explicit features:

```toml
y901 = { version = "0.16.0", features = ["shaping"] } # shaped/bidi text (opt-in)
y901 = { version = "0.16.0", features = ["a11y"] }    # AccessKit bridge (opt-in)
y901 = { version = "0.16.0", features = ["terminal"] } # optional terminal extension
```

For unreleased changes in this worktree, use a path or git dependency; pin
`0.16.0` for the latest published release. Web-only experimental features
`webgl` and `web-editable-mirror` are forwarded through the facade as explicit opt-ins.
The experimental native Wayland backend is included in `0.16.0` on Linux behind
the opt-in `wayland` feature; the default Linux backend remains X11/XWayland.

The default dependency graph contains no terminal widget, VT parser, PTY or process
spawning crate. Terminal support lives in `y901-extras` and is opt-in.

## Minimal program

```rust
use y901::prelude::*;

fn build() -> UiTree {
    let root = y901::ui::Flex::column("root")
        .padding(y901::ui::Edges::all(24.0))
        .push(Box::new(TextLabel::new("label", "Hello, Y901")));
    UiTree::new(Box::new(root))
}

struct DemoHost;
impl Host for DemoHost {
    fn idle(&mut self, _tree: &mut UiTree) {}
}

fn main() -> Result<(), String> {
    let options = Options::new("Y901", 520, 220);
    y901::create_runtime().run(Box::new(DemoHost), Box::new(build), options)
}
```

From a checkout, run the included facade example:

```bash
cargo run -p y901 --example hello
```

## Start an application

The standalone template is the recommended starting point:

```bash
cargo run --manifest-path templates/y901-app/Cargo.toml
```

See [templates/y901-app/README.md](https://github.com/901548/y901/blob/main/templates/y901-app/README.md)
for native and Web build steps.

On Windows, `scripts/uia-smoke.ps1` builds the `a11y_smoke` example, launches a
real window, and drives the Windows UI Automation tree (button invoke, checkbox
toggle, text value, slider range, password redaction). It is an automation smoke,
not a Narrator acceptance:

```powershell
pwsh -NoProfile -File scripts/uia-smoke.ps1 -TargetDir <independent target dir>
```

On Linux, `scripts/atspi-smoke.sh` starts a private session bus, AT-SPI registry
and Xvfb display, then drives the same example through real AT-SPI D-Bus calls
(tree/roles, button/checkbox actions, editable text, slider value metadata and
password redaction). It is an automation smoke, not an Orca acceptance:

```bash
bash scripts/atspi-smoke.sh --target-dir <independent target dir>
```

## Feature highlights

- Retained-mode widgets with layout, focus, keyboard navigation, overlays, native popups
  and AccessKit semantics.
- Experimental v1 declarative application layer (`y901::app`), new in the
  published `0.15.0` and absent from `0.14.0`; API stability is not yet
  promised at 1.0 level.
- One backend-neutral rendering and text pipeline shared by Win32, X11 and Web.
- Compatibility `CellGridEngine` for monospace/terminal-style layouts.
- Optional `ProportionalEngine` with rustybuzz shaping, Unicode bidi, grapheme-cluster
  caret movement and platform fallback fonts.
- Pure-Rust software rasterizer plus shared GPU scene recording (D3D11, EGL/GLES3,
  WebGL2).
- Native Windows file dialogs (`y901::file_dialog`) with filters, multi-select,
  save defaults and folder picking; unsupported platforms fail explicitly.
- Native Windows system notifications (`y901::notification`) with XML-escaped
  title/body and optional AppUserModelID; unsupported platforms fail explicitly.
- Browser developer diagnostics through `www/debug.html` and an optional hidden ARIA
  mirror for accessibility.

## Crates

| Crate | Role |
|---|---|
| `y901` | Single entry point, prelude and runtime factory |
| `y901-core` | Primitive interval and Unicode-width utilities |
| `y901-ui` | Widget tree, layout, events, theme, animation and semantics |
| `y901-widgets` | Buttons, forms, tables, trees, lists, dialogs and feedback widgets |
| `y901-render` | Software rasterizer, text engines, atlases and GPU scene recorder |
| `y901-runtime` | Host/runtime contracts, frames and font configuration |
| `y901-backend-win32` | Win32, D3D11, IME and DPI backend |
| `y901-backend-x11` | X11 and EGL/GLES3 backend |
| `y901-backend-wayland` | Experimental Linux Wayland backend (`xdg-shell` + `wl_shm` + XKB keymap/Compose input + `wl_pointer.set_cursor` pointer cursors + UTF-8 text clipboard; opt-in) |
| `y901-backend-web` | wasm32 and browser backend |
| `y901-shell` | Runtime composition, clipboard, file dialogs, notifications, secrets and screenshots |
| `y901-extras` | Optional subsystem extensions, including terminal support |

An optional AccessKit bridge crate is enabled through the `a11y` feature.

## Web

```powershell
rustup target add wasm32-unknown-unknown
pwsh -NoProfile -File scripts/web-build.ps1 -Profile release
python -m http.server 8000 --directory www
```

Open `http://127.0.0.1:8000/`. Use `www/debug.html` for diagnostics and
`www/a11y-form.html` for the optional ARIA mirror.

For a real headless-browser startup/first-frame check of the dev/debug bundle
(requires Node.js and Chrome/Chromium):

```powershell
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools
node scripts/web-smoke.mjs

# WebGL2 path (software SwiftShader GL in headless Chrome)
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -DevTools -WebGl
node scripts/web-smoke.mjs --pkg-dir www/pkg-webgl --expect-backend webgl2

# Optional hidden ARIA-mirror check (serialized DOM + Chrome AXTree)
pwsh -NoProfile -File scripts/web-build.ps1 -Profile dev -A11y
node scripts/web-smoke.mjs --page a11y-form
```

## Repository scope

The `main` branch is intentionally framework-focused: framework sources, public docs,
release scripts, one minimal example, the application template, and current
unit/integration/golden/robustness tests plus the micro-benchmark harness.

Historical device evidence, performance logs, demonstration applications and older
fixture pages are preserved by the `v0.14.0` tag. Current automated checks are defined
in `.github/workflows/ci.yml`; real-device, GPU-driver and screen-reader acceptance is
still a separate manual verification step.

## Known limitations

- Shaping is opt-in. Without the `shaping` feature the compatibility cell pipeline keeps
  monospace advances and `NSimSun`-style layout.
- Color glyph painting is not complete; automatic hyphenation and exhaustive
  script-by-script typographic validation are not implemented. `TextAlign::Justify`
  is implemented for LTR/RTL/CJK/mixed-bidi text, and soft-hyphen line breaking
  follows UAX #14.
- The Web backend is Tier 3. A headless Chrome smoke test covers the CPU Canvas 2D
  and WebGL2 (SwiftShader) dev bundles, and an optional `--page a11y-form` mode
  checks the hidden ARIA mirror's serialized DOM plus Chrome's real AXTree via
  CDP. Hardware-GPU/driver behavior, context-loss recovery, IME, real input,
  cross-browser behavior, browser popups, human screen-reader validation and
  some clipboard permission paths remain limited or NOT VERIFIED.
- Windows UI Automation is covered by an automated real-HWND smoke
  (`scripts/uia-smoke.ps1`), but Narrator read-aloud/focus-order acceptance, Linux
  Orca/AT-SPI and browser screen-reader acceptance have not been re-run for this
  release; old evidence is historical. Native AccessKit exposes text
  selection/caret through `TextRun`/`TextSelection`; the Web read-only ARIA mirror
  does not copy selection. The application-level live-announcement queue
  (`UiTree::announce`) is exported through AccessKit and ARIA live nodes, while
  platform speech scheduling and real Narrator/Orca/browser acceptance remain
  NOT VERIFIED.
- macOS has no backend. Native Wayland is an experimental opt-in backend (`y901/wayland`,
  Linux only); the default Linux path remains X11/XWayland. Clipboard covers UTF-8 text
  only; pointer cursors opportunistically use compositor `wp_cursor_shape_v1` and fall
  back client-side via `wl_pointer.set_cursor` with Xcursor theme search and six built-in
  shapes. Weston 9 provides no `wp_cursor_shape_v1`, so only the client-side fallback
  smoke is verified; real `wp_cursor_shape_v1` compositor paths, real desktop theme
  visuals and high-DPI/fractional rendering are not verified. Keyboard
  input parses the compositor-provided XKB keymap in a private pure-Rust module and
  supports Shift/AltGr/CapsLock plus dead-key/Compose sequences, with a Weston German
  QWERTZ smoke; experimental main-surface AT-SPI exists behind `wayland,a11y`, but
  full IME, non-Latin layouts, real-desktop multi-group/layout switching, fractional
  scaling, multi-output migration, native popups, GPU/dmabuf and real GNOME/KDE/Orca
  acceptance remain incomplete or NOT VERIFIED.
  See [docs/design/wayland-backend.md](https://github.com/901548/y901/blob/main/docs/design/wayland-backend.md).
- The declarative `y901::app` layer is experimental v1 (available since the published
  `0.15.0` release). Message-driven updates rebuild the whole root tree,
  popups close during rebuilds, in-progress IME composition is cancelled, and incremental
  diffing is not implemented. Async message wakeup, background tasks, `run_app_many`, and the
  dynamic `run_app_session` entry are available; multi-window state coordination remains
  application-owned. `Checkbox` and custom elements currently ignore `Element::flex`.
- `system_theme()` remains a snapshot probe; `Options::theme_mode(ThemeMode::System)`
  opts into live following on Win32/X11/Web for built-in themes only (real desktop
  switching remains a manual acceptance item). Win32 native file dialogs and toast
  notifications are implemented (automated tests cover COM/WinRT setup and
  configuration; real interactive display requires a registered AppUserModelID and
  remains a manual acceptance item). X11 dead-key/Compose input is implemented with the
  system Compose table and a built-in western fallback; full XKB group switching,
  hardware validation of X11 GPU recovery, platform-locator discovery of real
  system CFF OTC fonts and complete color-glyph support remain incomplete.
  Production font locating is not fully wired into every backend.
- The API is still 0.x; breaking changes bump the minor version and ship migration notes.

## Documentation

- [docs/README.md](https://github.com/901548/y901/blob/main/docs/README.md) — documentation index
- [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) — first window
- [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) — support tiers
- [docs/API_STABILITY.md](https://github.com/901548/y901/blob/main/docs/API_STABILITY.md) — API levels and SemVer policy
- [docs/FEATURES.md](https://github.com/901548/y901/blob/main/docs/FEATURES.md) — feature graph and forwarding
- [docs/ARCHITECTURE.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE.md) — architecture entry point
- [docs/FRAMEWORK.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK.md) — architecture and contracts
- [docs/FRAMEWORK_GUIDE.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK_GUIDE.md) — application development guide
- [docs/APP_LAYER.md](https://github.com/901548/y901/blob/main/docs/APP_LAYER.md) — experimental v1 declarative application layer
- [docs/ARCHITECTURE_BLOCKS.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE_BLOCKS.md) — dependency and crate boundaries
- [docs/COMPONENT_CATALOG.md](https://github.com/901548/y901/blob/main/docs/COMPONENT_CATALOG.md) — widget catalog
- [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md) — text layout and shaping
- [docs/TEXT_EDITING.md](https://github.com/901548/y901/blob/main/docs/TEXT_EDITING.md) — caret, selection, IME and editing
- [docs/LAYOUT.md](https://github.com/901548/y901/blob/main/docs/LAYOUT.md) — layout constraints and caches
- [docs/RENDERER.md](https://github.com/901548/y901/blob/main/docs/RENDERER.md) — renderer contract and limits
- [docs/RUNTIME.md](https://github.com/901548/y901/blob/main/docs/RUNTIME.md) — runtime and session architecture
- [docs/WINDOW_GUIDE.md](https://github.com/901548/y901/blob/main/docs/WINDOW_GUIDE.md) — window lifecycle guide
- [docs/ACCESSIBILITY.md](https://github.com/901548/y901/blob/main/docs/ACCESSIBILITY.md) — accessibility architecture and gaps
- [docs/BACKEND_GUIDE.md](https://github.com/901548/y901/blob/main/docs/BACKEND_GUIDE.md) — platform backend guide
- [docs/THEME.md](https://github.com/901548/y901/blob/main/docs/THEME.md) — theme system
- [docs/I18N.md](https://github.com/901548/y901/blob/main/docs/I18N.md) — text/bidi and internationalization
- [docs/RESOURCES.md](https://github.com/901548/y901/blob/main/docs/RESOURCES.md) — images, font bytes and resources
- [docs/COOKBOOK.md](https://github.com/901548/y901/blob/main/docs/COOKBOOK.md) — application patterns
- [docs/WASM.md](https://github.com/901548/y901/blob/main/docs/WASM.md) — browser backend
- [docs/CRATES_IO.md](https://github.com/901548/y901/blob/main/docs/CRATES_IO.md) — release process
- [docs/STATUS.md](https://github.com/901548/y901/blob/main/docs/STATUS.md) — current repository status
- [docs/TROUBLESHOOTING.md](https://github.com/901548/y901/blob/main/docs/TROUBLESHOOTING.md) — common failures and fixes
- [docs/RELEASE_NOTES_v0.16.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.16.0.md) — 0.16.0 release notes
- [docs/MIGRATION_0.16.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.16.md) — 0.15 → 0.16 migration
- [docs/RELEASE_NOTES_v0.15.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.15.0.md) — 0.15.0 release notes
- [docs/MIGRATION_0.15.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.15.md) — 0.14 → 0.15 migration
- [CHANGELOG.md](https://github.com/901548/y901/blob/main/CHANGELOG.md) — change history
- [docs/RELEASE_NOTES_v0.14.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)
- [docs/MIGRATION_0.14.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md)

## Contributing

See [CONTRIBUTING.md](https://github.com/901548/y901/blob/main/CONTRIBUTING.md).
Please keep the zero-C-dependency guard green and do not add generated logs, screenshots or
device evidence to the repository.

## License

Dual-licensed under either [MIT](https://github.com/901548/y901/blob/main/LICENSE-MIT) or
[Apache-2.0](https://github.com/901548/y901/blob/main/LICENSE-APACHE), at your option.
