# Platform support tiers

Y901 is maintained by a very small team. To keep platform promises honest, each platform
has an explicit tier. The tier determines what CI enforces and what users can expect.

| Tier | Platform | Backend | Promise | CI evidence |
|---|---|---|---|---|
| **T1** | Windows 10/11 (x86_64) | Win32 + D3D11 + DirectWrite | Fully supported. Regressions are release blockers. | `gate.ps1` (MSRV / fmt / tests / inventory / clippy / pixel hash / docs / audit) |
| **T2** | Linux with X11 (x86_64) | raw X11 protocol + optional EGL/GLES3 | Best effort. Regressions are tracked and fixed, but a release may ship with known X11 gaps when clearly documented. | `scripts/linux-verify.sh` under Xvfb + real-server spot checks |
| **T3** | Browsers (wasm32) | multiple canvases/runtimes per page + DOM events | **Demo/reach only.** Not production-ready. No compatibility promise; may break between 0.x releases. | compile + smoke tests |
| **Out of scope** | macOS, Wayland | none | No backend. Do not expect builds. Wayland users run the X11 backend through XWayland. | — |

Shared input contract: `UiEvent::MouseDown` / `UiEvent::MouseUp` carry the active
Ctrl / Shift / Alt modifiers on Win32, X11 and Web, so multi-select gestures do not
depend on a separate key event arriving first. Win32 maps `VK_SPACE` to
`Key::Char(' ')` and de-duplicates the following `WM_CHAR(' ')`, which keeps Space
activation working without inserting a second space into text controls.

Form controls share one disabled contract on every backend: `disabled(true)` removes
the node from Tab traversal, ignores pointer / wheel / keyboard / accessibility
actions, keeps it visible with `disabled=true` in the semantics tree, and renders
with the theme's `State::Disabled`. `Tabs` still consumes animation ticks, and
programmatic state updates remain available for application-driven synchronization.

## What each tier means in practice

### T1 — Windows

- Every change is validated by the full release gate before merge.
- Pixel-hash and DPI behaviour are contractual: a changed baseline requires explicit review.
- Accessibility: Windows UIA bridge is the first accessibility target (see roadmap).
- Experimental native popups: `Options::native_popups(true)` can host the topmost,
  non-modal popup outside the client area in an owned `WS_EX_NOACTIVATE` surface.
  Focus, semantics and input stay in the main tree. Failure falls back to the
  in-window Overlay. Linux/X11 has a matching experimental `override-redirect`
  surface on its own X11 connection with pointer and keyboard grabs; Web still
  has no independent OS popup.
- Known constraints: the default build targets the VC++ runtime; building does not require
  Visual Studio or the Windows SDK.

### T2 — Linux / X11

- The backend speaks the X11 wire protocol directly; `libX11`, `xcb` and `xkbcommon`
  are not linked and no C/C++ source is compiled. When available, EGL/GLES3 is loaded
  at runtime with `dlopen` for the shared instanced GPU scene; absence or driver failure
  falls back to `SoftBackend + MIT-SHM/PutImage`. Runtime system graphics libraries are
  a deployment dependency, not a build-time C dependency.
- CI runs the whole workspace plus X11 integration tests under Xvfb
  (`docs/evidence/cross-platform/linux-verify-disabled-controls-2026-12-04.log`:
  11/11 steps exit 0, golden 37 passed, real-window 25 passed / 2 ignored, X11 GPU
  4/4 passed, protocol/resize 10/10 passed, full workspace 1676 passed / 40 ignored /
  230 targets on WSL2+Xvfb with llvmpipe; direct GPU evidence in
  `linux-x11-native-popup-gpu-2026-12-03.log`).
- Experimental native popups use an independent `override-redirect` top-level
  window, X11 connection, GC and soft rasteriser. The topmost non-modal popup that
  naturally clips outside the client area is translated from client to root
  coordinates with `TranslateCoordinates`; pointer events are mapped back into the
  main tree. The popup grabs `ButtonPress` / `ButtonRelease` / `PointerMotion`
  and, independently, `KeyPress` / `KeyRelease` on its own connection. Key
  events are handed back to the main window as raw keycode/state so the same
  keymap, IME filter and repeat detector remain authoritative; a popup Escape
  does not trigger the main window's fullscreen-exit shortcut. Each grab has its
  own exponential retry from 100ms up to 2s, and an external release restores
  it automatically. Close releases the keyboard grab before the pointer grab.
  Keyboard and IME focus still belong to the main window. Losing main-window
  focus closes native popups without closing in-window Overlays. A separate
  keyboard focus and a separate accessibility window are not implemented yet.
  Evidence:
   `docs/evidence/cross-platform/linux-x11-native-popup-keyboard-2026-12-04.log`,
   full rerun `docs/evidence/cross-platform/linux-verify-disabled-controls-2026-12-04.log`, and
   earlier pointer-only
   `docs/evidence/cross-platform/linux-x11-native-popup-grab-2026-12-03.log`.
- Real-X-server coverage now includes the XDND four-step chain and `XdndLeave`
  (must not close the window), `FocusIn`/`FocusOut`, wheel/side-button mapping,
  keyboard repeat, and clipboard `TARGETS` as `XA_ATOM`.
- Real-hardware checks (HiDPI, multi-monitor RandR, IME/IBus) are performed before releases
  and recorded under `docs/evidence/`.
- Known gaps are listed in `docs/STATUS.md`; they are not blockers unless they break Tier 1.

### T3 — Web / wasm32

Explicit non-goals for now:

- the default path uses dirty rectangles through `putImageData`, with a full-frame
  fallback when damage is large. The optional `webgl` feature records the UI into the
  shared 96-byte instanced GPU scene and draws SDF rectangles, gradients, text and
  images with WebGL2. Glyphs are still rasterised by the CPU into the shared atlas;
  geometry, textures, blending and presentation are on the GPU. Initialization failure
  falls back to 2D. Runtime context loss cannot rebind a canvas to 2D, so the
  `webglcontextrestored` path rebuilds shaders, buffers and textures, invalidates the
  static scene and re-uploads image textures. Real Chrome simulates loss/restore with
  `WEBGL_lose_context`, checks `gpuFrames`/instance/batch/atlas counters, and compares
  screenshots with a bounded per-channel tolerance for GPU/CPU glyph antialiasing.
  Product-grade WebGL/WebGPU defaults and full-screen animation performance remain
  non-goals;
- runtime fullscreen uses the standard Fullscreen API: entering requires a real user
  gesture, unsupported/no-gesture calls return an explicit error, and asynchronous
  Promise rejection is exposed through a read-only probe. Headless Chrome verifies
  no-gesture rejection plus enter/exit; Firefox and WebKit MiniBrowser additionally
  verify real-click enter/exit, while their no-gesture sub-check is marked SKIP
  because Playwright's evaluation context carries transient activation;
- a single canvas alone exposes no semantics to the DOM. The optional `a11y` feature wires an
  ARIA mirror into the frame loop (it publishes on presented frames and skips unchanged
  semantics). Real headless Chrome AXTree tests cover roles, names, values, stable DOM ids,
  `aria-activedescendant`, and a read-only IME focus proxy. A container-delegated `click`
  maps a `[data-y901-id]` target back to the real widget: activating the hidden `save`
  button emits exactly one `save` command while `document.activeElement` stays on
  `y901-ime`, and Firefox/WebKit repeat the check as `ariaActivate=save/1`. For a
  `treeitem` with `aria-expanded` and explicitly declared `expand`/`collapse` actions,
  the same default activation emits the matching action after `click`; Chrome smoke
  verifies the visible tree count changes while focus stays on `y901-ime`. This covers
  only declared activation actions; **real screen-reader users, editable mirrors, and
  full role replacement are still untested**;
- IME composition is forwarded through a hidden `<input>`; the browser owns the candidate
  window and Y901 cannot position it. When a sensitive control has focus, that bridge
  switches to `type=password` and clears its old value, so Chrome's AXTree does not expose
  the preedit string while composing. This blocks browser accessibility exposure only:
  **same-origin page scripts can still read the hidden input's `.value`**, so it is not a
  boundary against malicious same-origin JavaScript;
- the real-Chrome smoke covers Meta/Cmd shortcuts, Space activation, AltGr/Option
  single-commit, blur/focus isolation, HiDPI page-mode wheel, `pointercancel`
  MouseUp recovery, high-frequency `pointermove` coalescing (48 events → 1
  `MouseMove`, button order preserved), same-position/same-modifier wheel
  coalescing (32 events → 1, deltas accumulated), `compositionend`
  de-duplication, password IME AXTree behavior, and delegated ARIA-node click
  activation without stealing focus from the IME bridge;
  when WebGL2 is available it also verifies `renderer=webgl2`, GPU scene readiness,
  idle frames skipped without GPU submission, non-zero instance/batch/atlas counters,
  a bounded visual comparison against the 2D baseline, and a real context-loss/restore
  cycle that rebuilds resources and returns to the GPU scene;
- an optional Playwright matrix (`scripts/web-cross-browser.ps1`) runs Firefox 159 and
  WebKit 27.2 with real pointer/keyboard input, Tab/ARIA traversal, delegated ARIA-node
  activation (`ariaActivate=save/1`), the password IME bridge, two runtimes on one page,
  and WebGL2 context loss/restore. On Windows the
  Playwright WebKit build is a MiniBrowser, **not Safari/macOS**, and its framework-to-
  system clipboard direction is an explicit SKIP (`execCommand("copy")` returns false
  from the rAF callback); inbound paste and all other checked paths pass;
- Chrome smoke also opens `http://y901.test` (mapped to loopback) to prove the
  non-secure-context fallback: `navigator.clipboard` is absent, `execCommand` still
  completes Y901 ↔ external-input round trips, and a forced synchronous write failure
  leaves the framework cache usable with no unhandled rejection. A second probe denies
  `clipboard-read` / `clipboard-write` through CDP and waits for transient activation
  to expire; `writeText` rejects with `NotAllowedError`, which the framework catches.
  This does not represent a real OS permission prompt or Safari/macOS acceptance;
- multiple canvases/runtimes per page are supported with instance-scoped IME, ARIA, event,
  rAF and Fullscreen-error state; clipboard remains document-scoped. Independent OS popups
  remain unsupported in the browser (desktop Win32/X11 have experimental native surfaces).
  FileDrop exposes browser-provided name/size/MIME metadata, not absolute paths;
- developer diagnostics are available through `www/debug.html` and the
  `y901_debug_snapshot_for(id)` / `y901_debug_set_enabled_for(id, on)` /
  `y901_debug_runtimes()` wasm exports. The snapshot aggregates instance, tree,
  renderer, raw input, demo-host events, Fullscreen and the latest frame's optional
  `RenderStats`; stage sampling is off by default and can be enabled per instance without
  `Y901_RENDER_STATS`. Enabling sampling also exposes `debug.profile` with the same
  frame-distribution schema as native `Y901_PROFILE_JSON` (`p50_us` / `p95_us` /
  `p99_us` / `max_us` / `max_frame`); disabling it drops the buffer. The renderer
  summary reports `atlasPressureSchemaVersion=3` and `atlasPressureLimits` from the
  same source as `ATLAS_PRESSURE_JSON.limits`. The page can also lazily load the complete semantic tree through
  `y901_tree_probe_for(id)`, generate queryable tags, and filter it with string, object or
  predicate queries (`queryTree` / `filterTree`). Selected nodes expose their declared
  action specs; `y901_tree_action_for(id)` validates the declared argument name/type,
  dispatches only those actions through the normal command/Host path, and rejects
  unknown nodes, undeclared actions, or missing/wrong-typed arguments. This schema is
  a development diagnostic, not a stable application contract. Each demo-host instance
  also keeps a bounded 64-entry trace of low-noise input events and Host commands
  (`hostEvents.trace` / `traceCapacity` / `traceTotal`); `y901_debug_clear_trace_for(id)`
  resets the trace without clearing counters or the semantic tree.
- the optional WebGL2 path uses the same instanced scene as D3D11 and GLES3: shapes,
  gradients, glyph atlas quads and image textures are submitted as GPU quads, while
  glyph rasterisation stays on the CPU. The 2D fallback performs the BGRA/RGBA swap with
  `chunks_exact(4)` byte blocks (the measured 32-bit word variant was slower on host
  and wasm32, so it is not used). Chrome smoke compares GPU and CPU output with a
  per-channel tolerance; flat-colour 1-LSB differences and glyph antialiasing are not
  treated as structural regressions.

- the quality gate (`scripts/gate.ps1`) enforces wasm32 compilation of the umbrella crate,
  `y901-shell` and `y901-backend-web`, plus a release Web-artifact size budget
  (baseline 489,759 B, current `y901-backend-web` artifact 499,390 B, budget
  1,048,576 B; the `www/pkg` browser shell bundle is 801,494 B and uses a different
  build/link path; see `docs/evidence/wasm-size-budget.txt`).

See `docs/WASM.md` for the design and its gap table. Work to upgrade this tier is tracked
separately in `docs/ROADMAP.md`; it is not on the 0.3 critical path.

## Out of scope: macOS and Wayland

- **macOS**: no backend. The framework contract (`PlatformRuntime`, `WindowBackend`) is
  ready, but implementing Cocoa/Metal is a multi-week effort with no maintainer to validate
  it on real hardware. Do not advertise macOS support.
- **Wayland**: deliberately deferred. A correct Wayland backend would add C dependencies
  (e.g. `xkbcommon`) and break the zero-C invariant, on top of doubling the Linux backend
  surface. XWayland is the supported path.

## Reporting platform issues

Label issues with the tier and platform. T1 regressions are treated as release blockers;
T2 issues are triaged but may be scheduled behind the current milestone; T3 issues are
collected but not guaranteed to be fixed. If you need a platform moved up a tier, the
realistic path is to contribute CI coverage and a maintainer who can validate it.
