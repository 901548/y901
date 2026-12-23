# Changelog

All notable changes to Y901 are documented here. Versions use workspace-wide
SemVer; breaking changes in `0.x` bump the minor version and include a migration
guide. See [docs/STATUS.md](docs/STATUS.md) for the latest published version.

## [Unreleased]

### Added

- **Experimental native Wayland backend** (`y901-backend-wayland`, Linux only):
  opt-in `wayland` feature builds a pure-Rust `xdg-shell` + `wl_shm` window
  backend with CPU presentation, double buffering, `wl_buffer.release`
  retire-on-release lifetime handling, `wp_viewporter`, opportunistic
  `wp_fractional_scale_v1`, `wp_presentation` v1..=2 feedback diagnostics
  (clock id, presented/discarded counts, refresh period, sequence/flags and
  submit-to-present latency; scheduling still uses frame callbacks and adaptive
  pacing is not implemented), basic `wl_seat` pointer/keyboard input with client
  repeat, basic `zwp_text_input_v3` preedit/commit, and receive-side
  `wl_data_device` URI-list handling, plus UTF-8 text clipboard selection routed
  to the keyboard-focused window with bounded pipe reads and source cancellation
  cleanup, and client-side `wl_pointer.set_cursor` pointer cursors with Xcursor
  theme parsing plus six deterministic built-in shapes, buffer scale and hotspot
  caching. `Y901_BACKEND=wayland` selects it explicitly; auto-selection only
  occurs when `WAYLAND_DISPLAY` is set and `DISPLAY` is not, and the default
  Linux backend remains X11/XWayland. Keyboard input parses the
  compositor-provided XKB keymap in a private pure-Rust parser (keycodes, types,
  symbols, aliases, up to eight groups and type map/preserve handling), maps
  keysyms into framework keys/chars, and runs a bounded dead-key/`Compose` state
  machine; clipboard coverage is UTF-8 text only (no image, rich text or
  `PRIMARY`), and full IME, non-Latin layouts and real-desktop multi-layout
  switching, fractional-scale and multi-output acceptance, AT-SPI, native
  `xdg_popup`, touch, fractional GPU/dmabuf, platform file dialogs or
  notifications, real desktop Xcursor theme visuals, high-DPI/fractional cursor
  rendering and `wp_cursor_shape_v1` remain **NOT IMPLEMENTED / NOT VERIFIED**.
  Weston 9 headless first-frame with presentation feedback, X11-backend seat,
  two-window clipboard roundtrip, six-shape pointer cursor, and German
  QWERTZ/AltGr/CapsLock/dead-key smoke tests pass on the current tree.
- **Headless Web smoke test**: `scripts/web-smoke.mjs` (Node built-ins only)
  serves the dev/`-DevTools` bundle with `application/wasm`, injects a fixed
  fixture font, launches an installed Chrome/Chromium headlessly, and asserts
  `debug.html` mounts with the expected Canvas 2D or WebGL2 backend, a non-zero
  canvas, a successful debug snapshot, no frame error, HTTP 200 for
  HTML/JS/wasm/font, and a non-empty screenshot. The WebGL2 path runs on
  SwiftShader software GL. It is an opt-in local/available-environment check,
  not a CI requirement; hardware-GPU/driver, context-loss, IME, real input,
  cross-browser and screen-reader acceptance remain **NOT VERIFIED**.
- **Headless ARIA-mirror smoke**: `node scripts/web-smoke.mjs --page a11y-form`
  serves `www/a11y-form.html` plus the `-A11y` bundle and checks the serialized
  hidden mirror DOM: `role="application"` container, assertive live region,
  textbox roles/labels/required/invalid state for the email, phone and
  sensitive password fields, non-sensitive phone value visibility, redacted
  sensitive value/description (secret never enters the mirror), and the
  `form-summary` table/header/row/cell identities plus its active descendant.
  It is an opt-in DOM-contract check only; Chrome AXTree, keyboard/IME,
  screen-reader and human acceptance remain **NOT VERIFIED**.
- **Windows UIA acceptance smoke**: `scripts/uia-smoke.ps1` builds the
  `a11y_smoke` example, launches a real HWND with `Y901_FORCE_SOFT=1`, and drives
  the Windows UI Automation tree through `System.Windows.Automation`: window
  discovery by PID/title, button `InvokePattern` updating its status text,
  checkbox `TogglePattern`, text-input `ValuePattern`, password
  `IsPassword=true` with the secret absent from the UIA tree, and slider
  `RangeValuePattern`. It exercises the real UIA automation surface but does not
  replace Narrator read-aloud, focus-order or full control-matrix acceptance
  (**NOT VERIFIED**).
- **Linux AT-SPI acceptance smoke**: `scripts/atspi-smoke.sh` starts a private
  session bus, AT-SPI registry and Xvfb display, launches `a11y_smoke`, and drives
  the real AccessKit AT-SPI tree through D-Bus. It asserts application/frame
  roles and six control identities, button `click` updating status text, checkbox
  `click` toggling `Checked`, `EditableText.SetTextContents`, slider
  `Value` metadata, and a `PasswordText` node with no `Text`/`EditableText`
  exposure and no secret in the tree. It does not launch Orca or replace
  read-aloud, focus-order or real-desktop acceptance (**NOT VERIFIED**).
- **Chrome AXTree accessibility smoke**: `scripts/web-smoke.mjs --page a11y-form`
  now also connects to headless Chrome through the DevTools Protocol and reads
  `Accessibility.getFullAXTree`, asserting the real browser accessibility tree's
  application/alert/textbox/table/row/cell/columnheader roles,
  required/invalid state, active-descendant idref and the absence of the
  sensitive password secret. `--dump-ax <path>` saves the raw tree. This is
  browser automation, not keyboard/IME or human screen-reader acceptance
  (**NOT VERIFIED**).
- **X11 dead keys and Compose input**: X11 key mapping now applies
  Shift/AltGr/CapsLock from the XKB core keyboard map and decodes Unicode,
  legacy-script, keypad and F1–F24 keysyms without adding dependencies. Dead
  keys and `Multi_key` sequences use
  a bounded parser for the system Compose table (`XCOMPOSEFILE`, locale
  `compose.dir`/`locale.alias` lookup and guarded includes) with a built-in
  western fallback. Compose runs after IME filtering and before normal key
  mapping, commits ordered `RawEvent::Char` events without synthetic
  `KeyDown`/`KeyUp`, ignores auto-repeat of prefixes, and cancels on focus or
  keymap changes. Full XKB group switching and real-hardware layout/IME
  acceptance remain **NOT VERIFIED**.
- **X11 multi-output runtime DPI selection**: runtime scale refresh now uses the
  main window's root-window origin to select the active XRandR output containing
  it when more than one output is present, preserving environment / XSettings /
  `Xft.dpi` precedence and falling back to the global estimate when no output
  matches. Physical multi-monitor hardware acceptance remains **NOT VERIFIED**.
- **Opt-in live system theme following**: `Options::theme_mode(ThemeMode::System)`
  resolves built-in `LIGHT` / `DARK` / `HIGH_CONTRAST` themes at startup and follows
  later platform changes on Win32 (`WM_SETTINGCHANGE` / `WM_SYSCOLORCHANGE` /
  `WM_THEMECHANGED`), X11 (XSettings polling) and Web (`prefers-color-scheme` /
  `forced-colors` media-query events). Explicit `Host::take_theme_request` updates
  win in the same frame, `.theme(..)` and `.theme_mode(..)` are last-call-wins, and
  `Host::on_system_theme_changed` is a default no-op hook. `system_theme()` remains
  a one-shot snapshot.
- **Windows native file dialogs** (`y901::file_dialog`): open-file, save-file and
  folder-picker dialogs backed by the Common Item Dialog COM interfaces, with
  filters, multi-select, initial directory/name, default extension and overwrite
  confirmation. Unsupported platforms return an explicit `Unsupported` error.
  Automated tests cover COM apartment setup, object creation and configuration;
  interactive dialog acceptance remains a manual Windows runbook item.
- **Windows native system notifications** (`y901::notification`): `Notification`
  with title, optional body and optional Windows AppUserModelID, delivered through
  WinRT `Windows.UI.Notifications` `ToastGeneric` XML. Unsupported platforms
  return an explicit `Unsupported` error. Automated tests cover WinRT activation,
  toast object creation, XML escaping and validation; real toast display remains
  a manual Windows runbook item.

### Fixed

- **Bounded X11 GPU recovery**: transient EGL/GLES3 initialization, surface-resize
  or frame-submit failures keep presenting through the CPU fallback and retry GPU
  with 250/500/1000 ms exponential backoff, capped at three retries after the
  first failure. A fourth consecutive failure stops retries and stays on CPU;
  successful submitted frames reset the failure budget, cumulative GPU frame
  counters survive backend rebuilds, and `Y901_FORCE_SOFT`, the WSL Mesa D3D12
  safety guard and non-ES3 contexts disable retries immediately. Real-driver
  recovery remains **NOT VERIFIED**.

## [0.15.0] — 2026-12-20

> **Status:** published to crates.io (12/12 crates). Annotated tag `v0.15.0`
> is pushed; docs.rs builds succeeded. Previous release: `0.14.0`.

### Added

- **Experimental declarative application layer v1** (`y901::app`): `App`, `Cx`,
  `CxHandle`, `Element`, `AppHost`, `run_app`, `run_app_many`,
  `run_app_session`, background handles, lifecycle hooks, commands, task
  spawning, controlled form elements and multi-window session integration.
  This API is experimental and does not promise 1.0 stability.
- **Font identity and resolution contracts** in `y901-render::backend_font`:
  `FontContext`, `FontContextIdentity`, `FontContextRevision`,
  `FontResourceId`, `FontResourceSnapshot`, `ResolvedFaceId`, `FaceSlot`,
  `FontStretch`, `FontCatalog`, `FontResolver`, `FontPolicy`, and
  `ResolvedFont`-oriented face plumbing. Shaping and rasterization can share the
  same resource bytes and collection face index.
- **Platform font discovery**: DirectWrite (`DirectWriteFontLocator`) and Linux
  fontdb (`LinuxFontLocator`) locators are wired into the Win32 and X11
  self-engine construction paths with selected-family catalogs and legacy path
  fallback; `Y901_FONT=legacy` and default non-shaping D3D stay on DirectWrite
  `TextEngine`.
- **Shaping diagnostics and private mapping**: bounded missing-glyph diagnostics,
  `ShapedLayoutReport`, shaped-run/caret reports, A2/A3 multi-fragment mapping
  validation and A5 Unicode acceptance fixtures. `text/mapping.rs` remains a
  private module used internally by shaped layout construction.
- **CFF OpenType Collection runtime coverage**: a generated 1.7 KiB
  `Y901Cff-test.otc` fixture contains two real `CFF ` faces with no `glyf` table
  and no third-party font data. Tests cover face 0/1 parsing, invalid-face
  rejection, distinct advances/outlines through shaping and rasterization, and
  `ResolvedFaceId` identity in the glyph cache. Platform-locator discovery of
  real system CFF OTC fonts remains **NOT VERIFIED**.
- **Unicode and typography support**: `y901-ui::typography` configuration and
  geometry types, proportional line-box geometry, Bidi/nested-direction shaped
  runs, explicit font fallback resolver in `y901-render::font_engine::fallback`,
  and deterministic test fonts covering Latin, Arabic, Devanagari, CJK, emoji,
  Bidi, TTC face 1 and partial-coverage contexts.
- **Widget and UI capabilities**: `Select`, `VirtualizedList`, `SearchField`,
  `VirtualizedTable`, `DataGrid`, `NumberInputState`, virtual scroll windows,
  selection/change commands, table state persistence, persistent list scroll
  offsets, `Signal::batch`/`Subscription`, `TextBuffer` transactions, focus
  scopes, pointer identities/kinds, unified `ScrollDelta`, theme tokens and
  `SystemTheme`, `TextSelectionSemantics`/`UiEvent::SetTextSelection`, and
  `UiTree::replace_root_with_widget_states`.
- **Runtime and platform work**: `TaskRuntime`/`TaskSpawner`/`JoinHandle`,
  multi-window session handles, lifecycle events, host-requested window exit,
  system theme snapshots, Win32 D3D11 dirty-region improvements and device-loss
  recovery, X11 DPI/AT-SPI refinements, Web explicit font registry with
  collection face indices, WebGL2 presentation and experimental editable ARIA
  mirror.
- **Engineering infrastructure**: integration, golden, robustness and
  cross-crate tests; dependency-free micro-benchmark harness; Windows/Linux/WASM
  CI plus cargo-deny; feature-graph guard; release checklist/workflow and
  expanded documentation.

### Changed

- Workspace version and all internal path dependency constraints moved from
  `0.14.0` to `0.15.0`; workspace MSRV remains Rust `1.92`.
- `shaping` now forwards from `y901` through `y901-shell` to render and all three
  backends (`y901-backend-win32`, `y901-backend-x11`, `y901-backend-web`).
- `y901` forwards `webgl` and `web-editable-mirror` to the shell; platform
  backends remain target-gated and default features remain empty.
- Web release builds now enforce per-bundle wasm size budgets and reject
  `-Profile release -DevTools`; CI exercises the full release bundle matrix.
- Layout cache freshness is metric-aware and intrinsic measurement no longer
  pollutes parent caches. Stale commands are discarded across root replacement.
- Repository scope was pruned to framework-only; archived demos, probe scripts
  and full historical evidence remain available at Git tag `v0.14.0`.
- `TextBuffer::insert_str` and `Invalidation::also_invalidate` now return values
  (`bool` and `Subscription` respectively); `UiEvent` gained pointer/scroll
  variants and public context/theme types gained fields. See
  [docs/MIGRATION_0.15.md](docs/MIGRATION_0.15.md).

### Fixed

- Win32 D3D11 avoids repeated full-instance draws for dirty regions.
- Web frame loop stops after an approved window close.
- X11 AT-SPI bounds, X11 DPI refresh, Win32 destroy ordering and sensitive-field
  accessibility details received targeted hardenings.
- Typography fixtures, golden contracts and persistence behavior are covered by
  deterministic tests with no dependency on host-installed fonts.

### Security

- `deny.toml` checks all features and records the six accepted maintenance
  advisories with rationale in [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md);
  this is an auditable policy, not a claim that no advisories exist upstream.
- New Linux-only `fontdb 0.24` dependency is pure Rust, uses no default features
  and is documented in the dependency policy.

### Not included in 0.15.0

- Real-platform validation of production font discovery, system-font refresh
  and complete deterministic fallback.
- CFF OTC runtime validation or complete color-glyph support.
- Web ARIA text-selection mirroring (the native AccessKit path maps selection;
  the Web hidden-input proxy keeps its own selection instead of mirroring it).
- Win32 file dialogs/native notifications/live theme listener; X11 full XKB and
  GPU retry; native Wayland and macOS backends.
- Real-hardware GPU, browser, IME and screen-reader acceptance.

## [0.14.0] — 2026-12-14

Framework-only release of the 12-crate workspace with retained-mode UI,
CellGrid and proportional text paths, Win32/D3D11, X11/EGL-GLES3, Web/WebGL2,
optional terminal and accessibility bridges. See
[docs/RELEASE_NOTES_v0.14.0.md](docs/RELEASE_NOTES_v0.14.0.md) and
[docs/MIGRATION_0.14.md](docs/MIGRATION_0.14.md).
