# Platform support tiers

Y901 is maintained by a very small team. To keep platform promises honest, each platform
has an explicit tier. The tier determines what CI enforces and what users can expect.

| Tier | Platform | Backend | Promise | CI evidence |
|---|---|---|---|---|
| **T1** | Windows 10/11 (x86_64) | Win32 + D3D11 + DirectWrite | Fully supported. Regressions are release blockers. | `gate.ps1` (MSRV / fmt / tests / inventory / clippy / pixel hash / docs / audit) |
| **T2** | Linux with X11 (x86_64) | raw X11 protocol | Best effort. Regressions are tracked and fixed, but a release may ship with known X11 gaps when clearly documented. | `scripts/linux-verify.sh` under Xvfb + real-server spot checks |
| **T3** | Browsers (wasm32) | single canvas + DOM events | **Demo/reach only.** Not production-ready. No compatibility promise; may break between 0.x releases. | compile + smoke tests |
| **Out of scope** | macOS, Wayland | none | No backend. Do not expect builds. Wayland users run the X11 backend through XWayland. | — |

## What each tier means in practice

### T1 — Windows

- Every change is validated by the full release gate before merge.
- Pixel-hash and DPI behaviour are contractual: a changed baseline requires explicit review.
- Accessibility: Windows UIA bridge is the first accessibility target (see roadmap).
- Known constraints: the default build targets the VC++ runtime; building does not require
  Visual Studio or the Windows SDK.

### T2 — Linux / X11

- The backend speaks the X11 wire protocol directly; no `libX11`, `xcb`, `xkbcommon` or
  other C libraries are linked.
- CI runs the whole workspace plus X11 integration tests under Xvfb
  (`docs/evidence/cross-platform/linux-verify-2026-12-01.log`: 11/11 steps exit 0,
  golden 37 passed, real-window 23 passed / 2 ignored, full workspace 1507 passed /
  35 ignored / 225 targets on WSL2+Xvfb).
- Real-X-server coverage now includes the XDND four-step chain and `XdndLeave`
  (must not close the window), `FocusIn`/`FocusOut`, wheel/side-button mapping,
  keyboard repeat, and clipboard `TARGETS` as `XA_ATOM`.
- Real-hardware checks (HiDPI, multi-monitor RandR, IME/IBus) are performed before releases
  and recorded under `docs/evidence/`.
- Known gaps are listed in `docs/STATUS.md`; they are not blockers unless they break Tier 1.

### T3 — Web / wasm32

Explicit non-goals for now:

- rendering defaults to dirty rectangles through `putImageData`, with a full-frame fallback
  when damage is large. An optional `webgl` feature (off by default) uploads the same
  soft-backend RGBA buffer as a WebGL2 texture and draws it with a full-screen triangle;
  initialization failure falls back to 2D. Runtime context loss cannot rebind a canvas to
  2D, so it stops uploads, clears the previous-frame cache, and does not claim a hot switch.
  Product-grade WebGL/WebGPU defaults, hardware rasterization, and full-screen animation
  performance remain non-goals;
- runtime fullscreen uses the standard Fullscreen API: entering requires a real user
  gesture, unsupported/no-gesture calls return an explicit error, and asynchronous
  Promise rejection is exposed through a read-only probe. Headless Chrome verifies
  enter and exit (or marks the check SKIP when the environment disables it);
- a single canvas alone exposes no semantics to the DOM. The optional `a11y` feature wires an
  ARIA mirror into the frame loop (it publishes on presented frames and skips unchanged
  semantics). Real headless Chrome AXTree tests cover roles, names, values, stable DOM ids,
  `aria-activedescendant`, and a read-only IME focus proxy; **real screen-reader users are
  still untested**;
- IME composition is forwarded through a hidden `<input>`; the browser owns the candidate
  window and Y901 cannot position it. When a sensitive control has focus, that bridge
  switches to `type=password` and clears its old value, so Chrome's AXTree does not expose
  the preedit string while composing. This blocks browser accessibility exposure only:
  **same-origin page scripts can still read the hidden input's `.value`**, so it is not a
  boundary against malicious same-origin JavaScript;
- the real-Chrome smoke covers Meta/Cmd shortcuts, Space activation, AltGr/Option
  single-commit, blur/focus isolation, HiDPI page-mode wheel, `pointercancel`
  MouseUp recovery, `compositionend` de-duplication, and password IME AXTree behavior;
  when WebGL2 is available it also verifies `renderer=webgl2`, first-frame `full`,
  idle `skip`, input `rects:1`, and a pixel-identical comparison against the 2D baseline;
- single window and no multi-canvas. FileDrop exposes browser-provided name/size/MIME metadata,
  not absolute paths.

- the quality gate (`scripts/gate.ps1`) enforces wasm32 compilation of the umbrella crate,
  `y901-shell` and `y901-backend-web`, plus a release Web-artifact size budget
  (baseline 489,759 B, current shell artifact 498,774 B, budget 1,048,576 B; see
  `docs/evidence/wasm-size-budget.txt`).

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
