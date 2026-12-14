# Y901

[![crates.io](https://img.shields.io/crates/v/y901.svg)](https://crates.io/crates/y901)
[![docs.rs](https://img.shields.io/docsrs/y901)](https://docs.rs/y901)
[![license](https://img.shields.io/crates/l/y901.svg)](#license)

A pure-Rust, zero-C, cross-platform **general-purpose GUI framework** with its own
Win32/D3D11, X11/EGL-GLES3 and Web/WebGL2 backends.

[中文说明](https://github.com/901548/y901/blob/main/README.zh-CN.md) ·
[Quick start](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) ·
[Platform support](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) ·
[v0.14.0 notes](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)

## Status

`0.14.0` is the current published release. The framework is experimental, but the
repository, packaging metadata and public entry points are kept in a release-ready state.

| Tier | Platform | Commitment |
|---|---|---|
| T1 | Windows / Win32 + D3D11 | Reference platform |
| T2 | Linux / X11 | Best effort |
| T3 | Web / wasm32 | Demo and reach tier |
| Out of scope | macOS, native Wayland backend | Not promised |

See [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) for the
full support matrix.

## Install

```toml
[dependencies]
y901 = "0.14.0"
```

`y901` is the single entry point. Optional capabilities are explicit features:

```toml
y901 = { version = "0.14.0", features = ["shaping"] } # shaped/bidi text
y901 = { version = "0.14.0", features = ["a11y"] }    # AccessKit bridge
y901 = { version = "0.14.0", features = ["terminal"] } # optional terminal extension
```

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

## Feature highlights

- Retained-mode widgets with layout, focus, keyboard navigation, overlays, native popups
  and AccessKit semantics.
- Experimental declarative application layer (`y901::app`) in the current `main` tree
  (not part of the published `0.14.0` API), with `App`/`Msg`/`Element`, command routing
  and controlled inputs.
- One backend-neutral rendering and text pipeline shared by Win32, X11 and Web.
- Compatibility `CellGridEngine` for monospace/terminal-style layouts.
- Optional `ProportionalEngine` with rustybuzz shaping, Unicode bidi, grapheme-cluster
  caret movement and platform fallback fonts.
- Pure-Rust software rasterizer plus shared GPU scene recording (D3D11, EGL/GLES3,
  WebGL2).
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
| `y901-backend-web` | wasm32 and browser backend |
| `y901-shell` | Runtime composition, clipboard, secrets and screenshots |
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

## Repository scope

The `main` branch is intentionally framework-focused: framework sources, public docs,
release scripts, one minimal example and the application template.

Historical integration tests, device evidence, performance logs and demonstration
applications are preserved by the `v0.14.0` tag and are no longer carried on `main`.
Source-level unit tests and the zero-C dependency guard remain in the framework.

## Known limitations

- Shaping is opt-in. Without the `shaping` feature the compatibility cell pipeline keeps
  monospace advances and `NSimSun`-style layout.
- Color glyph painting is not complete; hyphenation, justification and exhaustive
  script-by-script typographic validation are not implemented.
- The Web backend is Tier 3. Browser popups, production screen-reader validation and
  some clipboard permission paths remain limited.
- Linux AT-SPI and Web real-screen-reader acceptance were not re-run after the repository
  cleanup. The implementation remains, but old evidence is historical.
- macOS and native Wayland backends are not implemented. Wayland runs through XWayland.
- The declarative `y901::app` layer is v1/experimental: message-driven updates rebuild the
  whole root tree, popups close during rebuilds, in-progress IME composition is cancelled,
  and there is no fine-grained diff or app-level async waker/multi-window entry. `Checkbox`
  and custom elements currently ignore `Element::flex`.
- The API is still 0.x; breaking changes bump the minor version and ship migration notes.

## Documentation

- [docs/README.md](https://github.com/901548/y901/blob/main/docs/README.md) — documentation index
- [docs/QUICKSTART.md](https://github.com/901548/y901/blob/main/docs/QUICKSTART.md) — first window
- [docs/PLATFORMS.md](https://github.com/901548/y901/blob/main/docs/PLATFORMS.md) — support tiers
- [docs/FRAMEWORK.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK.md) — architecture and contracts
- [docs/FRAMEWORK_GUIDE.md](https://github.com/901548/y901/blob/main/docs/FRAMEWORK_GUIDE.md) — application development guide
- [docs/APP_LAYER.md](https://github.com/901548/y901/blob/main/docs/APP_LAYER.md) — declarative application layer (v1 / experimental, current `main`)
- [docs/ARCHITECTURE_BLOCKS.md](https://github.com/901548/y901/blob/main/docs/ARCHITECTURE_BLOCKS.md) — dependency and crate boundaries
- [docs/COMPONENT_CATALOG.md](https://github.com/901548/y901/blob/main/docs/COMPONENT_CATALOG.md) — widget catalog
- [docs/TEXT_PIPELINE.md](https://github.com/901548/y901/blob/main/docs/TEXT_PIPELINE.md) — text layout and shaping
- [docs/COOKBOOK.md](https://github.com/901548/y901/blob/main/docs/COOKBOOK.md) — application patterns
- [docs/WASM.md](https://github.com/901548/y901/blob/main/docs/WASM.md) — browser backend
- [docs/CRATES_IO.md](https://github.com/901548/y901/blob/main/docs/CRATES_IO.md) — release process
- [docs/STATUS.md](https://github.com/901548/y901/blob/main/docs/STATUS.md) — current repository status
- [docs/RELEASE_NOTES_v0.14.0.md](https://github.com/901548/y901/blob/main/docs/RELEASE_NOTES_v0.14.0.md)
- [docs/MIGRATION_0.14.md](https://github.com/901548/y901/blob/main/docs/MIGRATION_0.14.md)

## Contributing

See [CONTRIBUTING.md](https://github.com/901548/y901/blob/main/CONTRIBUTING.md).
Please keep the zero-C-dependency guard green and do not add generated logs, screenshots or
device evidence to the repository.

## License

Dual-licensed under either [MIT](https://github.com/901548/y901/blob/main/LICENSE-MIT) or
[Apache-2.0](https://github.com/901548/y901/blob/main/LICENSE-APACHE), at your option.
