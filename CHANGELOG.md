# Changelog

All notable changes to Y901 are documented here. Versions use workspace-wide
SemVer; breaking changes in `0.x` bump the minor version and include a migration
guide. See [docs/STATUS.md](docs/STATUS.md) for the latest published version.

## [0.16.0] — 2026-12-26

> **Status:** release `v0.16.0` for all 13 workspace crates. Publication and
> hosted-CI verification are recorded in [docs/STATUS.md](docs/STATUS.md) and
> [docs/RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md). Previous release: `0.15.0`.

### Added

- **Release-readiness validation and Web budget rebaseline (P14)**: release
  readiness now covers strict per-crate SemVer checks (12 existing crates ×
  223 checks; four breaking crates covered by `MIGRATION_0.16.md`; new
  `y901-backend-wayland` has no baseline), Rust 1.92 MSRV consistency,
  offline `cargo deny` (advisories/bans/licenses/sources) plus `cargo audit`
  (1,662 advisories, 203 dependencies, 0 vulnerabilities; the online DB refresh
  was unavailable due to a network reset), 13/13 crate packaging verification,
  13-crate publish-order/CI workflow consistency, and four Web release bundles.
  `scripts/web-build.ps1 -Profile release` now defaults to `LTO=fat` and
  `codegen-units=1`; the 0.16 budgets are explicitly re-baselined to
  1.75 / 2.1 / 2.5 / 1.9 MiB (measured 1,582,476 / 1,919,322 / 2,208,175 /
  1,678,258 B). No public API, dependency or feature was changed.
- **Documentation accuracy and discoverability (P13)**: installation,
  quick-start and architecture guides now distinguish the published `0.15.0`
  release from the then-unpublished `0.16.0` release candidate and include an explicit
  installation entry path. Documentation link validation covers 111 files and
  629 links (542 local / 87 external), with document consistency checks passing.
- **Cross-platform validation closure (P12)**: the 0.16 candidate passed 3,159
  workspace library tests (0 failed, 4 ignored), feature-gated shaping/a11y
  suites, 8 integration tests, 10 golden-contract tests, 4 font-robustness
  tests, 2 UI robustness tests, the zero-C guard, 3 fuzz-smoke tests, 125
  feature-graph checks across 13 crates, wasm32 feature-matrix compilation,
  Linux/X11 cross-target compilation, Wayland compile-only checks, template
  native/wasm checks, 17 doctests, rustdoc with warnings denied, and the
  15-item benchmark smoke harness. Real devices, hardware GPUs, IMEs, screen
  readers and hosted CI runs remain **NOT VERIFIED**.
- **API stability and SemVer audit (P11)**: `docs/API_STABILITY.md` now
  classifies the remaining post-0.15.0 public surfaces, including the
  Experimental layout-local `TextLayoutReport` DTO family, `Clipboard`
  re-exports, `TextEdit`/`TextStore` contracts, `FontLanguageParseError`,
  renderer `#[doc(hidden)]` integration bridges and Web backend public fields.
  `scripts/check-semver-bump.ps1` now forces `cargo-semver-checks` to run its
  strict patch-compatibility lints per existing crate (`--release-type patch`),
  so a 0.x minor bump no longer causes the tool to skip all checks as a
  "major" change; it then interprets real breaking diffs under the repository's
  0.x/1.x bump policy and distinguishes tool failures from API findings.
  Relative to `v0.15.0`, real breaking diffs are confirmed in `y901-ui`,
  `y901-runtime`, `y901-backend-web` and `y901-widgets` (all covered by the
  0.16 minor bump and recorded in `docs/MIGRATION_0.16.md`), while the other
  eight existing crates pass and the new `y901-backend-wayland` crate has no
  baseline. No public API, dependency, default feature or runtime behavior was
  changed by this phase.
- **Theme system hardening (P10)**: the built-in light theme now overrides the
  dark-oriented text selection/caret defaults with a light-visible selection
  tint and dark-blue caret, while high contrast keeps its opaque blue selection
  and yellow caret. `TextLabel`, `TextInput` and `TextArea` now derive default
  body foreground from the active theme state unless the caller explicitly sets
  `.color(..)`, `set_color`, or `.style(..)`; `TextInput`/`TextArea`/`NumberInput`
  consume `Style::selection` and `Style::caret` directly, placeholders use
  `muted_text_color()`, IME preedit underlines use the focused text-input caret
  color, `TextArea` line-number gutters use the panel/muted/divider roles, and
  `Menu` panel borders use `divider_color()`. New widget rendering tests assert
  exact colors and geometry across Dark, Light, HighContrast and custom themes.
  Icon systems, resource bundles, locale-aware number/date formatting and a
  full i18n runtime were evaluated and remain explicitly unimplemented (see
  `docs/THEME.md` §6); real Windows high-contrast and browser forced-colors
  manual acceptance remain **NOT VERIFIED**.
- **Accessibility hardening and integration tests (P9)**: `Semantics::level` is
  now treated as 1-based (matching ARIA `aria-level`) and converted to
  AccessKit's 0-based `Node::level()` on export; `TreeView` virtual items
  expose 1-based levels while keeping the legacy 0-based `level` prop, and
  `Table` editing cells now export `invalid` plus an error `description`/prop
  on validation failure. A private `y901-widgets` integration suite drives
  real `UiTree::snapshot()` output through final AccessKit `TreeUpdate` and ARIA
  mirrors for TextInput, TextArea, Button, Checkbox, Radio, Select, List,
  TreeView, Table, Dialog and Menu, covering dynamic node insertion/removal,
  value/focus/selection/live-region updates, AccessKit action dispatch for
  real and virtual nodes, and half-open/selection identity assertions.
  `scripts/uia-smoke.ps1` was re-run against a real Windows HWND (button
  invoke, checkbox toggle, text value, slider range, password redaction).
  Narrator/Orca/browser screen-reader manual acceptance remains
  **NOT VERIFIED**; Linux AT-SPI and Web bridges were not re-run in this
  round, and macOS `NSAccessibility` is not implemented (skipped by plan).
- **Browser-level Web interaction smoke (P8.5)**: `scripts/web-smoke.mjs
  --interaction` now drives headless Chrome through the DevTools Protocol to
  cover real pointer clicks, semantic-tree focus and hidden input proxy,
  `Tab`/`Shift+Tab`, text insertion, `Ctrl+C`/`Ctrl+V` clipboard roundtrip,
  `Ctrl+S`, `DPR=2` resize with synchronized canvas backing store,
  renderer/tree viewport and hit testing, window blur pointer cancel with an
  ignored late release and focus restore, visibility suspend/resume, a11y-form
  email mirror/AXTree updates, password `type=password` switching with
  DOM/AXTree redaction, and the window paste bridge. `www/a11y-form.html` now
  imports only stable entry points and conditionally installs DevTools probes,
  so plain `-A11y` bundles start without module-link failures. The opt-in
  platform smoke workflow runs the plain bundle first and then the
  devtools 2D/WebGL2/a11y interaction matrix. CDP-synthesized input is still
  not real OS IME, physical input, hardware GPU or screen-reader acceptance
  (**NOT VERIFIED**).
- **Experimental Wayland native xdg_popup (P8.3)**: the experimental
  `y901-backend-wayland` window now hosts contiguous native popup suffixes on
  real `xdg_popup` surfaces with `xdg_positioner` anchor/gravity/offset,
  constraint adjustment (`FlipX|FlipY|SlideX|SlideY`), `configure` validation
  and ack, double-buffered `wl_shm` presentation, `popup_done` dismissal and
  top-down teardown when the stack shrinks. Popup input is projected back to
  window physical coordinates through a tree-local origin fixed at the natural
  popup rect, so compositor constraint adjustments do not drift UiTree hit
  testing; `wl_keyboard.leave` and keyboard capability loss dismiss the owned
  popups (pointer capability loss only clears pointer focus/state).
  Duplicate/out-of-order/overflow stacks, invalid anchors or
  configure size mismatches fail closed and fall back to `InWindow` hosting
  (`native_popup_fallbacks`). Capabilities expose created/active popup counts,
  configure acks, presented frames, dismissals and fallbacks. `xdg_popup.grab`
  is not implemented; real-desktop multi-popup interaction, automatic
  outside-click dismissal and keyboard-focus transfer remain **NOT VERIFIED**
  outside the Weston 9 headless popup and popup-stack smoke tests.
- **GPU resource lifecycle hardening (P7.4)**: D3D11 resource creation now
  preserves raw driver HRESULTs through a crate-private `GfxError` across
  device, pipeline, atlas, cached target, layer target, image restore and
  instance-capacity paths, so device-lost failures reach the existing rebuild
  path without publishing partial GPU state. Rebuild keeps image CPU shadows
  and monotonic `TextureId`s, invalidates all size/device-bound targets and
  forces a full redraw; X11 now keeps the persistent `GpuScene` in the window
  while only EGL/GL resources are recreated, requesting a sorted full image
  reupload and full atlas upload after recovery. WebGL2 advances a resource
  generation only after all GL resources publish, preserves the
  `WasmState`-owned `GpuScene` across context loss, and consumes a one-shot
  image-reupload request before recording a frame. `FontEngine` eviction now
  clears and dirties exact L0 + mip slots while `clear_atlas` drops stale
  incremental dirty rects and emits one full reset. Unit tests cover these
  ownership, generation, failure, reupload and eviction rules; real
  D3D11/WARP, X11 EGL/GLES3 and browser WebGL2 context-loss/pixel recovery
  remain **NOT VERIFIED**.
- **ListView opt-in typography**: `ListView::typography(TypographyStyle)` now
  provides the same opt-in styled contract as the other public text surfaces.
  `from_strings` rows are measured and drawn through the styled `TextMetrics` /
  `RenderCtx` hooks (with paragraph direction), row heights grow to at least the
  styled line height plus 4px, and layout, hit testing, scrolling, accessibility
  virtual rows, rendering and `ink_overflow` share the same geometry. Legacy
  lists without `.typography(...)` keep their previous fixed 20px rows and
  legacy draw origin. Custom painters still own row content (row geometry
  follows the styled minimum) and `.painter(...)` / `set_painter(...)` override
  the default `from_strings` text path. The declarative `Element::typography(...)`
  builder now forwards to `list_view`. Render-only DPI or font-generation
  changes reflow row geometry, gutter visibility and scrollbar geometry before
  painting. Unit tests cover styled hooks, legacy preservation, dynamic height
  providers, painter override and render-only reflow.
- **Wayland compositor cursor shapes (`wp_cursor_shape_v1`)**: the experimental
  `y901-backend-wayland` window now binds `wp_cursor_shape_manager_v1` (v1..=2)
  when the compositor advertises it and creates a per-pointer
  `wp_cursor_shape_device_v1` on the seat pointer capability. After each
  `wl_pointer.enter` it maps the framework cursor to the exact v1 enum
  (`Default`, `Pointer`, `Text`, `Grab`, `EwResize`, `NsResize`) and sends
  `set_shape` with the enter serial, letting the compositor supply the user's
  themed and scaled cursor; the device is destroyed on pointer capability
  removal and window teardown. When the protocol is absent or no per-pointer
  device exists, the existing client-side `wl_pointer.set_cursor` path remains
  unchanged (Xcursor theme lookup + six deterministic built-in shapes, shared
  `wl_shm` cursor surfaces, buffer scale and hotspot handling). The two paths
  never mix on one pointer, scale changes do not rebuild client cursor surfaces
  while the compositor path is active, and leave/re-enter restores the shape
  with the new serial. Unit tests pin the six exact v1 shape values and the
  Weston 9 fallback smoke still passes; the protocol path itself is
  **NOT VERIFIED** against a compositor that implements `wp_cursor_shape_v1`
  (Weston 9 does not advertise it).
- **X11 XKB multi-group keyboard layouts**: `y901-backend-x11` now negotiates
  the XKEYBOARD extension with a private, libX11-free protocol subset
  (`XkbUseExtension`, `XkbSelectEvents`, `XkbGetMap` for KeyTypes + KeySyms)
  and resolves keysyms through each key's XKB type map, `groupInfo`
  wrap/clamp/redirect rules and the core `state` group bits (0..=3). After
  `XkbUseExtension`, the server suppresses legacy core `MappingNotify` for
  initialized clients, so the client subscribes to `XkbMapNotify` /
  `XkbNewKeyboardNotify` before loading the map and normalizes both into
  `X11Event::MappingNotify`, which drives `reload_keymap` to re-fetch the core
  and XKB maps; a duplicate legacy notification is harmless. XKB-covered keys
  with NoSymbol never fall back to the core column, unknown XKB event types
  are dropped, and malformed replies or a rejected `XkbSelectEvents` fail
  closed while keeping the previous map. Unit tests cover the exact wire
  layouts, group wrap/clamp/redirect and type-map level selection,
  SelectEvents rejection rollback, XKB event normalization and window-level
  `RawEvent` output; an env-gated isolated-Xvfb test switches `us,de`, asserts
  the resulting `MappingNotify` and verifies group-1 `a/A/æ/Æ` with AltGr.
  Real desktop/hardware layout switching and XKB options/actions/indicators
  remain **NOT VERIFIED / NOT IMPLEMENTED**.
- **Radial and conical gradients**: `RenderCtx` now exposes defaulted
  `fill_radial_gradient(rect, from, to, center, radius)` and
  `fill_conical_gradient(rect, from, to, center, start_angle)` methods.
  Coordinates are logical; positive uniform transforms scale the rect, center
  and radius, while clipping restricts the visible quad without rebasing the
  original gradient phase. Radial `t` is clamped normalized distance from the
  pixel center; conical angles are radians with `0` along `+x` and positive
  visual clockwise (`+y`), wrapping modulo `2π` with `t == 0` at the center.
  Non-finite inputs, empty rects, non-positive radii and non-finite start
  angles are ignored. The default `RenderCtx` fallback samples at most
  `32 × 32` cells, while `SoftBackend`, `GpuCanvas`, WebGL/GLES and D3D11
  provide exact paths. Unit tests cover pixel-center sampling, clockwise wrap,
  clipped phase preservation, transforms/opacity, invalid-input rejection,
  shader/HLSL instance encoding and backend contracts; real GPU visual
  acceptance remains **NOT VERIFIED**.
- **Experimental Wayland per-surface output scaling**: `y901-backend-wayland`
  now records each `wl_output` integer scale by object ID and tracks which
  outputs the window surface has entered via `wl_surface.enter` / `leave`. The
  surface integer scale is the maximum scale among currently entered outputs,
  falling back to the global maximum only before any surface-enter event; a
  valid `wp_fractional_scale_v1` preference still takes precedence. Buffer
  scale, logical-to-physical size, pointer/touch coordinate scaling and cursor
  scale all consume this surface-aware value, so an unrelated output's scale is
  no longer inherited before the surface enters an output. Unit tests cover
  enter/leave, multi-output maximum selection, fractional precedence and global
  fallback; real multi-output migration under a compositor remains **NOT
  VERIFIED**.
- **Web multi-pointer input lifecycle**: `y901-backend-web` now tracks and
  captures every active mouse, touch and pen `pointerId` independently instead
  of routing only the first pointer. Duplicate or stale down/up events are
  ignored, `pointercancel` and implicit `lostpointercapture` emit a single
  `RawEvent::PointerCancel` with the last known position, and window blur or
  document hiding cancels and releases all active captures. The canvas sets
  `touch-action: none` on its inline style so host CSS is not required to keep
  touch drags from becoming browser pan/zoom gestures. High-frequency moves
  still coalesce per pointer. Unit tests cover independent pointer state,
  deterministic cancel-all ordering and duplicate suppression; real
  multi-touch hardware and cross-browser capture behavior remain **NOT
  VERIFIED**.
- **Experimental Wayland touch input**: when `wl_seat` advertises the touch
  capability, `y901-backend-wayland` creates `wl_touch` (releasing it on
  capability removal or window destruction) and maps down/motion/up/cancel to
  the unified `RawEvent::Pointer*` family with `PointerKind::Touch`,
  `MouseButton::Left`, `PointerId(raw_id + 1)` (keeping
  `PointerId::MOUSE == 0` collision-free), current modifiers and scaled
  physical coordinates. Active contacts are tracked independently;
  wrong-surface down, duplicate down, unpaired motion/up and non-finite
  coordinates fail closed. `wl_touch.cancel` emits one `PointerCancel` per
  active contact in stable raw-ID order, and accepted down/up events update the
  clipboard input serial. Unit tests assert exact scaled sequences, ID reuse,
  multi-contact isolation, duplicate/unpaired suppression, wrong-surface
  rejection and cancel ordering. Real touchscreen/compositor injection,
  multi-touch gesture coordination, palm rejection, pressure/shape/orientation
  and real capability hotplug acceptance remain **NOT VERIFIED**;
  `shape`/`orientation` are intentionally ignored.
- **X11 XInput2 touch input**: `y901-backend-x11` now negotiates
  `XInputExtension` and XI2 2.2+ during main-window creation, selects
  `TouchBegin`/`TouchUpdate`/`TouchEnd` for `XIAllMasterDevices`, strictly
  validates the touch payload lengths and maps accepted contacts to the
  unified `RawEvent::Pointer*` family with `PointerKind::Touch`,
  `MouseButton::Left`, FP1616 coordinates, effective modifiers and independent
  non-zero `PointerId`s keyed by master/slave/touch id. Duplicate begins,
  unpaired updates/ends, non-finite coordinates, wrong-window events and stale
  pointer-source sequences fail closed; window unmap, external focus loss,
  pointer owner takeover/capture loss and connection termination cancel active
  touches in stable `PointerId` order. Missing `XInputExtension` or XI version
  below 2.2 degrades to the legacy core pointer path, while the public
  `X11Event` enum and `poll_events` signature remain unchanged. Unit tests
  cover wire layout, decode rejection, payload reassembly, interleaved
  reply/sync ordering, negotiation and select-error rollback, multi-contact
  translation and cancellation; real touchscreen hardware, driver gestures,
  pen devices, `TouchOwnership` and multi-device hotplug remain **NOT
  VERIFIED**; native popups stay on the pointer-emulation path.
- **Win32 touch and pen pointer input**: `y901-backend-win32` now translates
  `WM_POINTERDOWN`, `WM_POINTERUPDATE`, `WM_POINTERUP`,
  `WM_POINTERCAPTURECHANGED`, and pen hover enter/leave messages into the
  unified `RawEvent::Pointer*` family for `PT_TOUCH` and `PT_PEN` pointers.
  `EnableMouseInPointer` is not enabled, so the legacy mouse capture, wheel and
  cursor path remains independent. Pointer identity stays stable across one
  contact, simultaneous touches keep independent active records, secondary pen
  buttons normalize consistently from down to up, popup windows convert screen
  coordinates back to owner-client space, and window deactivation or popup
  destruction cancels affected contacts. Non-contact pen updates in range
  produce hover moves, contact clears hover explicitly, and leave/cancel clears
  the last hover position. Unit tests cover exact event sequences,
  duplicate/unpaired suppression, multi-pointer isolation, source handoff,
  capture loss, hover transitions and button identity. Real touch/pen hardware,
  pressure/tilt/eraser data, palm rejection, Raw Input and Windows Ink gestures
  remain **NOT VERIFIED**/unimplemented.
- **Experimental Wayland AT-SPI**: enabling `wayland,a11y` compiles an opt-in
  `y901-backend-wayland/a11y` bridge, weak-forwarded from `y901-shell/a11y`
  through a shared AccessKit Unix adapter. It publishes the main surface with
  surface-local physical-pixel root bounds (Wayland exposes no global window
  origin), tracks focus from `wl_keyboard` enter/leave, dispatches asynchronous
  actions through the latest `NodeIdMap`, drops unknown/deleted targets, and
  fails open so accessibility cannot break the window lifecycle. There is no
  `xdg_popup` root yet; crate tests cover bounds/focus/action routing, while
  real GNOME/KDE compositor and Orca acceptance remain **NOT VERIFIED**. Default
  features and the non-Wayland Linux path are unchanged.
- **Table opt-in typography**: `Table::typography(TypographyStyle)` now routes
  header labels, cell text, sort-rank text, editing buffers, IME preedit and
  validation errors through the styled metrics/draw hooks. Row and header heights
  grow to fit a taller styled line height, and layout, hit testing, scrolling,
  caret geometry and rendering share the same geometry; legacy tables without
  `.typography(...)` keep their previous metrics and draw path. The declarative
  `Element::typography(...)` builder now forwards to `Table`. `ListView` remains
  available as a painter escape hatch and also provides its own opt-in
  `.typography(...)` contract (see its dedicated entry above).
- **Localizable control copy and decimal separator**: `ComboBox::placeholder`
  overrides the unselected placeholder (default `"请选择"`) and is forwarded by
  `Element::placeholder` on `select`; `NumberInput::decimal_separator` accepts
  `'.'` or `','` and keeps display, editing buffer, parsing, semantics and
  selection mapping consistent (comma mode normalizes typed or pasted `.` to
  `,`; the default ASCII path is unchanged), forwarded by
  `Element::decimal_separator`; `DatePicker::text(DatePickerText)` overrides the
  month title template (`{year}`, `{month}`, `{month_name}`), weekday labels,
  previous/next-month accessibility labels and the fallback calendar prefix,
  while ISO `YYYY-MM-DD` values and the original Chinese defaults stay intact.
  No locale runtime, translation lookup or system-locale auto-detection is added.
- **Declarative App structured errors**: added experimental `AppError` and
  `AppHost::try_new` / `try_new_in_session` for duplicate effective IDs,
  duplicate command names (including `{id}:submit`), multiple
  `custom_with_commands` fallbacks and `App::init` message loops exceeding 64
  rounds. `AppHost::new` / `new_in_session` stay as compatibility panic shells,
  and `run_app` maps initialization errors into its existing
  `Result<(), String>`. Runtime `Host::idle` rebuild failures no longer panic or
  replace the mounted tree: the old tree and command registry remain paired,
  a stderr diagnostic is emitted, and the latest error is available through
  `AppHost::take_error()`.
- **Declarative App `Element` forwarding**: `Element` now forwards
  `.typography(TypographyStyle)` to every represented widget that already
  supports opt-in styled typography, and adds `.placeholder(...)`,
  `.wrap(...)`, `.wrap_mode(...)`, `.max_lines(...)`, `.ellipsis(...)`,
  `.text_align(...)`, `.text_direction(...)`, `.rows(...)` and
  `.horizontal_scroll(...)` where the underlying widget exposes the matching
  contract. `.disabled(...)` now also reaches `table`, `tree`, `list_view` and
  `scroll`; `.stick_to_bottom(...)` reaches both `scroll` and `list_view`. The
  new `search_field` factory builds `SearchField` with `Role::SEARCH_INPUT` and
  the same edit-command plumbing as `text_input`. Unit tests exercise final
  widget rendering, styled metrics/draw hooks, `TextArea` row/wrap geometry,
  disabled and stick-to-bottom state, and search command routing. These remain
  experimental `y901::app` conveniences and do not change legacy widget paths
  when the new attributes are omitted.
- **Declarative App feedback and form factories**: added experimental
  `badge`, `badge_dot`, `alert`, `empty_state`, `error_state`, `form_field` and
  `status_bar` factories plus `Element` builders `.badge_kind(...)`,
  `.separators(...)`, `.on_dismiss(...)`, `.action(...)`,
  `.description(...)`, `.help_text(...)`, `.error(...)`, `.required(...)` and
  `.invalid(...)`. `alert` / `empty_state` / `error_state` expose one inline
  action routed through `Command::App { name: <effective id>, args: null }`;
  `form_field` assigns its child the default `"{field id}/0"` effective ID
  while preserving explicit child IDs/keys and child command registration;
  `status_bar` accepts left/right item iterables with per-item disabled state.
  These factories are inline tree controls, not popups or notification queues,
  and remain experimental. Tests assert final rendered typography, disabled
  semantics, virtual status-bar child semantics, exact action command payloads
  and `AppHost` rebuild routing.
- **Grid cross-span growth-limit distribution**: multi-track constraints now
  subtract the span's internal `gap` exactly once (instead of over-allocating
  it) and distribute deficits deterministically by `(span length, start)`
  across tracks that still have growth room: `Fixed` stays at its base,
  `MinMax` grows up to `max`, and `Auto`/`Fraction` have no hard cap. Only
  when every track in a span is capped is the remaining deficit shared across
  the whole span, so spanning content still fits without being clipped. The
  result is independent of child insertion order; unit tests cover gap
  accounting, `MinMax` caps, fixed-plus-auto, all-fixed overflow and
  overlapping spans.
- **Grid intrinsic sizing and stale-record cleanup**: `Grid` now overrides
  `min_content_size`/`max_content_size` using true child intrinsic measurements,
  span constraints and `MinMax` clamping without committing formal
  `measure`/`arrange` snapshots. Removing children through `children_mut()`
  clears stale placements/auto spans so implicit rows and occupancy are reclaimed;
  `placement_of`/`span_of` return `None` for deleted ids, and a successful
  `place` clears any earlier `span` for the same id. `Fraction` tracks remain
  free-space-only and document the absence of a CSS `minmax(auto, 1fr)` floor.
- **Platform-locator variable-font named instances**: Win32 DirectWrite and
  Linux/X11 fontdb locators now expand validated `fvar` named instances into the
  font catalog. Every instance reuses the original `FontResourceSnapshot` and
  collection face index while getting its own `VariationKey`/`ResolvedFaceId`,
  with catalog metadata projected from `wght`, `wdth`, `ital`/`slnt` and the
  default `wght` axis. DirectWrite's per-instance `IDWriteFont` objects are
  collapsed by physical face, producing one default face plus one entry per
  named instance. Malformed optional instance tables retain only the validated
  default face and never publish partial instances. The fixed
  `NotoSansVar-test.ttf` renderer, DirectWrite and X11 locator tests verify
  exact Thin/Bold selections, shared resources, metadata mapping and HVAR
  advance differences. Real system variable fonts and real X11/desktop runtime
  acceptance remain **NOT VERIFIED**.
- **Layer isolation and group opacity contract across Soft and GPU backends**:
  `RenderCtx` provides defaulted `push_layer(bounds, opacity) -> bool` and
  `pop_layer()` methods for offscreen layer isolation and group opacity, distinct
  from per-primitive `push_opacity`. `SoftBackend` remains the reference
  implementation with viewport-sized straight-alpha buffers, nested opacity
  multiplication, device-pixel bounds intersected with viewport and current clip,
  maximum depth 8, and fail-closed handling for invalid bounds, empty clips,
  non-finite/out-of-range opacity and unpaired frames. The shared
  `GpuScene`/`GpuCanvas` now records nested layers as `GpuLayer` spans and
  `GpuRenderOp` plans, and WebGL2, X11 EGL/GLES3 and Win32 D3D11 execute them with
  viewport-sized premultiplied RGBA8/BGRA8 targets pooled by depth, transparent
  clear, one-time group-opacity composite into the parent target, image/atlas batch
  splitting at layer boundaries, deterministic device-pixel bounds and fail-closed
  validation. Backends unbind target textures before sampling, restore the root
  framebuffer/RTV and scene pipeline on success and error paths, and release layer
  targets on viewport resize, device loss/rebuild and drop. Unit tests pin recording,
  nested and sibling op ordering, cropped/scissored bounds, state restoration,
  lifecycle guards, composite UV/orientation and D3D11 `ps_layer` HLSL compilation;
  Linux cross-target checks compile the X11 layer code/tests and Windows-host X11
  non-GPU tests pass. No production `UiTree` caller uses `push_layer`; real GPU/WARP
  pixel acceptance remains **NOT VERIFIED**, and masks remain **NOT IMPLEMENTED**.
- **Runtime window state control and display topology**: `SessionHandle::set_window_state`
  routes `WindowRequest::SetState` through the session coordinator to the new
  defaulted `WindowBackend::set_window_state`; unsupported backends and undelivered
  requests report `SessionEvent::WindowStateFailed` instead of pretending success.
  Win32 verifies the target state with `IsIconic`/`IsZoomed` after `ShowWindow`;
  X11 maps normal/minimized/maximized to EWMH `_NET_WM_STATE` plus ICCCM
  `WM_CHANGE_STATE`/IconicState. `WM_DISPLAYCHANGE` now surfaces as
  `WindowEvent::DisplayChanged` with a full-window redraw. X11 runtime acceptance
  on a real desktop remains **NOT VERIFIED**.
- **Widget interaction hardening and disabled affordances**: `Badge::label`
  gives dot badges an explicit accessible name instead of exposing an empty
  semantic node; `MenuBar::menu_disabled` / `menu_item_disabled` and
  `ContextMenu::disabled_items` disable menu entries without removing them and
  suppress hover, press, keyboard navigation, open/select actions and virtual
  accessibility actions for those entries. `Menu`, `MenuBar`, `ContextMenu`,
  `ToastQueue`, `Accordion`, `Alert` and `DatePicker` now share the complete
  press lifecycle (pointer capture, same-target release, cancellation on
  `MouseLeave` and `pointer_capture_lost`), `:focus-visible`-gated theme focus
  rings, and disabled-state semantics/opacity behavior.
- **Widget geometry and viewport bounds**: `StatusBar` rounded fills and
  separators, `Accordion` radius-only headers, `Alert` DPI-scaled description
  clipping before its dismiss button, `ToastQueue` short-viewport card clamping,
  `MenuBar` narrow-width clipping, `Menu` visible-row scrolling, and
  `DatePicker` narrow-field content/icon containment now keep painted, hit-test
  and virtual-accessibility geometry inside their arranged bounds.
- **P2.6 language-aware fallback core**: `y901_ui::FontLanguage` is a bounded,
  normalized ASCII language tag (not full BCP-47). `FontPolicy` now stores
  exact and syntax-parent language fallback chains; `FontSelectionRequest`,
  `MyFontEngine::from_font_context_with_request`, `ShapingFace` and rustybuzz
  language systems carry the value, while fallback-plan and sequence-support
  cache identities include it. `TypographyStyle` exposes `with_language` /
  `without_language`. The deterministic `Y901Locale-test.ttf` fixture proves a
  `TRK locl a -> b` substitution changes the exact shaped glyph id. Core
  contracts and explicit-engine tests pass. Public text and composite controls
  expose an opt-in `.typography(TypographyStyle)` builder: `TextLabel`,
  `Button`, `Checkbox`, `RadioGroup`, `TextInput`, `SearchField`, `TextArea`,
  `Badge`, `ProgressBar`, `Tabs`, `Tooltip`/`TooltipHost`, `Alert`,
  `EmptyState`, `ErrorState`, `StatusBar`, `FormField`, `ComboBox`, `MenuBar`,
  `ContextMenu`, `Menu`, `Dialog`, `NumberInput`, `TreeView`, `Accordion`,
  `DatePicker`, `ToastQueue`, `CommandPalette`, `ListView` and
  `RichText`/`StyledText`.
  Popup `ComboList`, `Calendar`, `Menu` and `Tooltip` inherit their owner's
  style. Styled measure, line height, baseline, ink overflow, cursor/selection
  geometry, IME preedit shaping and drawing carry the full `TypographyStyle`
  including language; `RichText` keeps its cross-span wrapping and maps explicit
  inline size/bold/italic overrides onto the base style for paragraphs and code
  blocks. `Menu`/`MenuBar` keep their fixed row-hit geometry while other controls
  grow rows when styled line height exceeds the theme baseline. An unset style
  keeps the legacy path and geometry unchanged. `Table` (its own shaped cell grid)
  also opts in through `.typography(...)`: header, cell, edit buffer, preedit and
  validation-error text use the styled path and rows/header grow to fit the styled
  line height. `ListView` also opts in through `.typography(...)`:
  `from_strings` rows use the styled hooks and grow to fit the styled line
  height, while custom painters still draw row content themselves. Targeted
  Soft/GPU/Win32 tests prove that distinct language
  requests keep separate shaped caches, use the locale-specific glyph ids, and
  submit paint data. Automatic propagation for remaining not-yet-opted-in call
  sites, round-tripping the request through real X11 styling, and full
  ICU/BCP-47 stay **NOT VERIFIED**/not implemented.
- **Linear SDF outer and inner shadow primitives**: the additive defaulted
  `RenderCtx::fill_shadow(rect, color, radius, offset, blur)` draws a translated
  rounded-rect outer shadow with linear distance falloff
  `clamp(0.5 - d / max(2 * blur, 1), 0, 1)`, not a Gaussian blur. The additive
  defaulted `RenderCtx::fill_inner_shadow(rect, color, radius, offset, blur)`
  draws an inner shadow clipped to the original rounded rect:
  `clamp(0.5 - d0, 0, 1) * clamp(0.5 + d1 / max(2 * blur, 1), 0, 1)`, where
  `d0` is the original shape SDF and `d1` is the offset shape SDF. `SoftBackend`,
  the shared `GpuScene`/`GpuCanvas` instance encoding (mode 2 outer, mode 5
  inner), and D3D11 use the same SDF metadata and keep the original shape while
  clipping only the visible quad; offset, radius and blur follow the uniform
  transform stack. Invalid, empty, negative-blur and fully transparent inputs
  produce no draw. Default trait implementations provide nested-round-rect and
  SDF-grid fallbacks for custom backends. Gaussian/spread shadows and masks remain
  not implemented; see the layer-isolation entry in this Unreleased section for GPU
  group compositing, whose real GPU pixel acceptance remains **NOT VERIFIED**.
- **Win32 and Linux/X11 system-font hot refresh**: Win32 now treats
  `WM_FONTCHANGE` as a debounced, coalesced request and rebuilds the active font
  backend at a frame boundary with bounded retry and atomic failure retention.
  Linux/X11 now detects system-font inventory and metadata changes through an
  exact structured directory/file signature, rebuilds on a throttled poll, and
  validates dimensions, theme and DPI scale before replacing the soft backend.
  The real X11 desktop/runtime path remains **NOT VERIFIED** on this Windows
  host; Win32 debounce/retry/frame-boundary tests and Linux cross-target
  check/clippy pass.
- **Linux/X11 runtime font switching**: `WindowBackend::set_font` is now
  implemented for X11 with non-empty family and finite positive size validation,
  shared current-font state for popup/scale/hot-refresh recipes, and atomic
  replacement; failed rebuilds keep the previous backend and font. The runtime
  frame loop now consumes `Host::take_font_request` in `after_frame` and forces a
  full relayout on success. X11 runtime tests are Linux-only and were
  cross-compiled only on this host (**NOT VERIFIED** at runtime).
- **Read-only IME surrounding-text projection (X11 IBus and experimental
  Wayland)**: `Widget::ime_text_store_snapshot` (default `None`) and
  `UiTree::focused_ime_text_store_snapshot` expose a bounded, grapheme-snapped
  window around the focused text selection (≤4000 UTF-8 bytes); password,
  disabled, active-composition, rectangular-selection and invalid windows fail
  closed. `TextInput`, `TextArea`, `Table` cell editing and `CommandPalette`
  query editing now expose monotonic snapshot revisions plus full caret
  rectangles whose bottom-left matches the reported IME anchor; active
  composition and disabled-table state fail closed. X11 IBus now advertises
  `SURROUNDING_TEXT`, converts window-relative
  UTF-8 bytes to IBus scalar indices, deduplicates payloads through
  `InputContext.SetSurroundingText`, and clears stale context on reset/focus
  loss while preserving it during composition. Experimental Wayland
  `zwp_text_input_v3` sends `set_surrounding_text` in the same commit as
  `enable` (UTF-8 byte offsets, 4000-byte cap, NUL rejection), reports
  `set_text_change_cause`, preserves the pre-composition context during
  preedit, and clears context when focus moves to a non-supporting control.
  Both X11 IBus (`SetCursorLocation`) and Wayland (`set_cursor_rectangle`, with
  physical-to-surface logical scale conversion) now project the focused
  widget's full caret rectangle when its bottom-left edge matches the reported
  IME anchor, falling back to the historical 1×1 anchor for host-overridden or
  invalid geometry. Win32 TSF text services, platform TextStore writes and
  real-IME runtime acceptance remain **NOT VERIFIED**/not implemented.
- **Shared IME composition value**: `y901_ui::Composition` (re-exported from
  `y901_ui`) stores the preedit string plus optional UAX #29-snapped UTF-8
  selection/cursor offsets without touching `TextBuffer` or undo history.
  `Composition::set_with_metadata`, `attributes()` and `clauses()` now carry
  normalized `CompositionAttributeRange` / `CompositionClauseRange` spans in
  the same UTF-8 byte coordinates; the new root exports are
  `CompositionAttribute`, `CompositionAttributeRange` and
  `CompositionClauseRange`. `Composition::set`/`clear` clear old metadata and
  `Composition::update` conservatively clears it because the text may change.
  `TextEdit::set_composition_with_metadata` exposes the same complete snapshot
  through the shared edit session, and `TextInput`/`TextArea` now route
  `ComposeSnapshot` through it instead of writing `Composition` directly.
  Win32 IMM maps `GCS_COMPATTR`/`GCS_COMPCLAUSE` (including surrogate-pair and
  clause-boundary conversion), and X11 IBus maps `IBusAttrList` underline/error
  and foreground/background attributes from both `UpdatePreeditText` and
  `UpdatePreeditTextWithMode`; unknown or malformed spans are dropped.
  `TextInput` remaps spans across single-line separator normalization and both
  `TextInput`/`TextArea` preserve the complete `Composition` through state
  snapshots. Web has no attribute source and keeps its text/cursor/selection
  projection. Per-attribute painting, surrounding-text, TSF and real IME
  runtime acceptance remain **NOT VERIFIED**.
  `TextInput` and `TextArea` now store `Composition` instead of a bare string,
  keep cursor/selection metadata across widget state snapshots, and use the
  preedit cursor for candidate-window anchors and drawn carets (including
  single-line separator normalization). The additive
  `RawEvent::ImePreedit { preedit, epoch }` event translates to
  `UiEvent::ComposeSnapshot(Composition)`; Win32 `GCS_CURSORPOS`, X11 IBus
  `cursor_pos`, and Web `compositionupdate` (when the DOM composition string
  maps unambiguously into the active proxy value) now populate UTF-8 byte
  offsets, while empty snapshots clear preedit and pending candidate requests.
  Ambiguous, repeated, out-of-range or surrogate-splitting Web DOM selections
  fall back to text-only preedit metadata instead of guessing. Legacy
  `RawEvent::Ime` / `UiEvent::Compose` remain text-only. Composition
  range painting is now implemented in `TextInput` and `TextArea`: background
  attributes fill the grapheme span, foreground colors redraw the same shaped
  result under a visual clip without reshaping, error/target/converted
  attributes select theme error, emphasis or thin underline styles, RTL runs
  map logical ranges to visual X, and password mode remaps attribute endpoints
  onto the equal-length `*` display string. Surrounding-text, TSF/IBus
  surrounding-text, and real IME runtime acceptance remain **NOT VERIFIED**.
  Because `RawEvent` and `UiEvent` are exhaustively matchable public enums,
  downstream exhaustive matches need the new variants.
- **UAX #29 word editing**: `TextBuffer` word-left/right movement, word
  selection and word deletion now consume streaming UAX #29 word boundaries
  through `unicode-segmentation::UnicodeSegmentation::split_word_bounds`.
  Adjacent word segments remain distinct (so CJK text moves per UAX word,
  contractions such as `don't` and decimal numerics such as `29.3` stay whole),
  while adjacent non-word segments (whitespace, punctuation, emoji) coalesce as
  one separator run skipped by `Ctrl+←/→` and `Ctrl+Backspace/Delete`.
  Double-click on a separator still prefers the word to the right, falling back
  to the left or to the separator run itself. Every target is snapped to UAX #29
  extended grapheme boundaries; the previous grapheme-first-letter heuristic is
  removed. Language-specific dictionaries and hyphenation remain unsupported.
- **ThemeTokens adoption in three more controls**: `CommandPalette`,
  `DatePicker` and `NumberInput` now consume theme radius, border, spacing,
  control-metric, disabled-opacity and focus-ring tokens, with custom-token and
  DPI tests. This normalizes some default visuals (for example DatePicker
  padding/icon reserve/radius and NumberInput radius); keyboard focus rings are
  now drawn where those controls previously had none.
- **ThemeTokens adoption in `Tabs`**: tab-bar height now derives from
  `control.height`, the selected-tab indicator from `border.emphasis`, disabled
  rendering from `disabled_opacity`, and the focus-ring radius from
  `radius.sm`, all scaled by DPI. Tokens are captured during measure/arrange so
  layout, hit testing, virtual accessibility rectangles and rendering share one
  geometry snapshot. Default tokens preserve the 32px bar and 2px indicator;
  custom-token/2x-DPI tests cover geometry, indicator height, hit bounds and
  paired opacity push/pop.
- **Opt-in platform smoke workflow**: `.github/workflows/platform-smoke.yml`
  adds weekly/manual Windows UIA, Linux Xvfb/AT-SPI and headless Chrome/ARIA
  smoke jobs. The workflow is statically checked only; it has not been executed
  on hosted runners and does not replace real-device, IME or screen-reader
  acceptance.
- **Variable-font instances for explicit font bytes**: `FaceSlot` now validates
  non-empty `VariationKey` values against the face's `fvar` axes, applies the
  instance before reading metrics, and propagates the same coordinates through
  shaping, advances and rasterization. Unknown axes, out-of-range values,
  unsupported coordinate tables and parser coordinate exhaustion fail closed
  instead of clamping. The new OFL `NotoSansVar-test.ttf` fixture covers
  `wght`/`wdth`, `gvar`, `HVAR`, `MVAR` and shaping/glyph-cache identity.
  The WASM `ExplicitFontRegistry` and JS boundary now also support variation
  registration/replacement (`*_with_variation`), reusing the font resource while
  preserving the exact `ResolvedFaceId.variation`; invalid axes/values and
  non-finite JS inputs fail closed. Platform font locators now expand validated
  `fvar` named instances as described above; real system variable-font runtime
  acceptance remains **NOT VERIFIED**.
- **Two-axis text justification**: `TextAlign::Justify` expands soft-wrapped
  lines at word gaps, or at grapheme boundaries for CJK text without spaces,
  while leaving paragraph-final lines at the start edge. LTR and RTL lines use
  visual-X anchors derived from shaping's visual caret stops, including mixed
  Bidi lines where one logical run boundary owns two visual X positions. RTL
  expansion keeps the right edge inside the finite container without clamping
  ordinary word positions together before the final alignment correction.
- **Shaped Bidi tab segments in `TextArea`**: literal tab characters now split a
  logical line into tab-free shaped segments instead of dropping the entire line
  to the legacy cell path. Every segment shares the paragraph-level
  `BidiParagraph` and preserves its visual runs, while segments advance to the
  next `tab_width × cell_w` pixel stop from the visual line's left edge.
  Carets, hit testing, selection spans, soft wrapping and painting all consume
  the same segmented geometry; continuation lines reset tab stops at the start
  of the visual line and tabs are never sent to the text backend.
- **Two-axis `ScrollView`**: `horizontal_scroll(true)` opts into natural-width
  content measurement, horizontal and vertical offsets, independent top/left
  scrollbars, Shift+wheel and Left/Right keyboard scrolling, two-axis
  `ScrollDelta` consumption, and edge-only scroll chaining. The default remains
  vertical-only so width-sensitive text wrapping is unchanged. Scrollbar dragging
  now maps the pointer across the actual thumb travel so both track ends reach
  exact minimum/maximum offsets, with DPI-scaled minimum thumb geometry and
  saved/restored horizontal state.
- **Flex order, RTL and baseline alignment**: `FlexItem::order` stable-sorts
  visual flow order without reordering widget identity or absolute items;
  `LayoutDirection::Rtl` mirrors horizontal flex main-axis placement, vertical
  flex cross-axis `Start`/`End`, and wrapped row/column order while keeping
  physical margins, grow/shrink, DPI scaling and tree traversal unchanged.
  `Align::Baseline` aligns horizontal flex children by their first baseline
  (reported through the new defaulted `Widget::baseline_offset` hook; boxes
  without a baseline use their bottom margin edge), and `TextLabel` accounts
  for its vertically centered line block. These are unreleased 0.x additions:
  `FlexItem` gains a field, `Align` gains a variant, and downstream exhaustive
  matches/struct literals must add a wildcard/field or use
  `..FlexItem::NO_LIMITS`.
- **P12.5 deterministic fuzz harnesses**: a standalone `fuzz/` workspace now
  covers UTF-8/grapheme edits, shaping/cluster mapping, font parsing, flex/grid
  constraints, event sequences and widget reconciliation. Stable smoke tests
  replay a fixed corpus; nightly `cargo-fuzz` targets are opt-in and are not
  built by the root workspace. Real libFuzzer campaigns remain **NOT VERIFIED**
  on this Windows host.
- **Visual flex/grid offset**: `FlexItem::relative_offset(x, y)` translates only
  the final child rectangle without affecting measurement, sibling flow or grid
  tracks. This is an unreleased source-breaking addition to the exhaustive
  `FlexItem` struct literal; construct with `..FlexItem::NO_LIMITS` /
  `..FlexItem::default()` or add the new field when upgrading.
- **Widget visibility contract**: the new defaulted `Widget::visibility()` hook
  and `Visibility::{Visible, Hidden}` let a widget keep its layout slot while
  being excluded from paint order, hit testing, focus traversal, directed and
  broadcast events, pointer capture validity, drag/drop targeting, debug
  queries, snapshot/accessibility output and Tick accounting. A hidden ancestor
  hides its whole subtree; its layout still runs so descendants never retain
  stale rectangles. Hidden popups remain open and mounted but inert until
  explicitly closed, and visibility flips rebuild indices and dirty both the
  old and new rectangles. This is a source-compatible defaulted trait method;
  removing a node remains the way to give up layout space.
- **Whole-tree rebuild interaction continuity**: `UiTree::replace_root` now
  preserves the focus source (so keyboard-triggered `:focus-visible` rings stay
  visible) and cancels active drag/drop sessions whose source or target
  disappears, hides or becomes disabled before the old tree unmounts. Active
  pointer drag state now travels through widget snapshots for `TextInput`,
  `TextArea`, `NumberInput`, `Slider`, `ScrollView`/`Scrollbar`, `ListView` and
  `Table` (including column resize and header/cell presses), so an in-progress
  gesture can keep consuming moves and release capture after rebuild. Physical
  widget instances are still remounted; hover state is still not persisted.
  `ScrollView` now applies its viewport clip to content children only, so tree
  hit-testing also reaches its internal scrollbars instead of excluding the
  strip outside the content viewport.

- **Experimental native Wayland backend** (`y901-backend-wayland`, Linux only):
  opt-in `wayland` feature builds a pure-Rust `xdg-shell` + `wl_shm` window
  backend with CPU presentation, double buffering, `wl_buffer.release`
  retire-on-release lifetime handling, `wp_viewporter`, opportunistic
  `wp_fractional_scale_v1`, `wp_presentation` v1..=2 feedback diagnostics
  (clock id, presented/discarded counts, refresh period, sequence/flags and
  submit-to-present latency; scheduling still uses frame callbacks and adaptive
  pacing is not implemented), basic `wl_seat` pointer/keyboard/touch input with
  client repeat, basic `zwp_text_input_v3` preedit/commit, and receive-side
  `wl_data_device` URI-list handling, plus UTF-8 text clipboard selection routed
  to the keyboard-focused window with bounded pipe reads and source cancellation
  cleanup, and client-side `wl_pointer.set_cursor` pointer cursors with Xcursor
  theme parsing plus six deterministic built-in shapes, buffer scale and hotspot
  caching, plus opportunistic compositor-side `wp_cursor_shape_v1` shapes with
  client-side fallback. `Y901_BACKEND=wayland` selects it explicitly; auto-selection only
  occurs when `WAYLAND_DISPLAY` is set and `DISPLAY` is not, and the default
  Linux backend remains X11/XWayland. Keyboard input parses the
  compositor-provided XKB keymap in a private pure-Rust parser (keycodes, types,
  symbols, aliases, up to eight groups and type map/preserve handling), maps
  keysyms into framework keys/chars, and runs a bounded dead-key/`Compose` state
  machine; clipboard coverage is UTF-8 text only (no image, rich text or
  `PRIMARY`), and full IME, non-Latin layouts and real-desktop multi-layout
  switching, fractional-scale and multi-output acceptance, native `xdg_popup`,
  fractional GPU/dmabuf, platform file dialogs or notifications, real desktop
  Xcursor theme visuals, high-DPI/fractional cursor rendering and the
  `wp_cursor_shape_v1` path on a supporting desktop compositor remain
  **NOT VERIFIED**; real
  touchscreen and multi-touch gesture acceptance remain **NOT VERIFIED**.
  Weston 9 headless first-frame with presentation feedback, X11-backend seat,
  two-window clipboard roundtrip, six-shape pointer cursor, and German
  QWERTZ/AltGr/CapsLock/dead-key smoke tests pass on the current tree.
- **Headless Web smoke test**: `scripts/web-smoke.mjs` (Node built-ins only)
  serves the dev/`-DevTools` bundle with `application/wasm`, injects a fixed
  fixture font, launches an installed Chrome/Chromium headlessly, and asserts
  `debug.html` mounts with the expected Canvas 2D or WebGL2 backend, a non-zero
  canvas, a successful debug snapshot, no frame error, HTTP 200 for
  HTML/JS/wasm/font, and a non-empty screenshot. The WebGL2 path runs on
  SwiftShader software GL. It runs in the opt-in weekly/manual platform smoke
  job rather than every PR CI; hardware-GPU/driver, context-loss, real OS IME,
  physical input, cross-browser and screen-reader acceptance remain
  **NOT VERIFIED**.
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
  keymap changes. Real-hardware layout/IME acceptance remains **NOT VERIFIED**
  (XKB multi-group switching is covered above).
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

- **Text editing cluster and IME no-op edge cases**: inserting text into
  `TextBuffer` before a combining mark now moves the caret past the merged
  grapheme cluster; `TextInput` `insert_text` and `TextArea`
  `insert_text`/Enter/Char redraw when clearing a preedit or rectangular
  selection, and no-op edits at `MAX_TEXT_LEN` no longer advance the edit epoch
  or fire change callbacks. Tests cover cluster caret placement with undo,
  preedit redraw and length-cap no-ops.
- **Tree replacement capture cleanup**: replacing a root with restored widget
  states now replays capture-loss notifications on the new tree when the
  restored snapshot carried a capture on a missing or disabled target, clearing
  ghost drag state.
- **Accessibility action fidelity**: `map_actions` no longer exports
  parameterized `select`/`toggle` as no-argument click actions or the
  unroutable `set` action as `SetValue`, and a blur request vetoed by the
  widget now returns `Ignored` while keeping focus.
- **Web canvas width clamp sync**: the Web backend now updates both `canvas_w`
  and `canvas_h` after a DPR/resize pass so horizontal pointer clamping uses
  the new canvas width.
- **Wayland scale and input lifecycle**: `apply_logical_size` syncs
  `State.scale` for pointer/touch/DnD coordinates; an empty
  `zwp_text_input_v3.done` cancels an active composition and cancel+commit in
  one `done` share a fresh IME epoch; losing the pointer capability emits
  `MouseUp` for held buttons before clearing pointer state. Unit tests cover
  IME done/cancel/commit epochs and pointer release bookkeeping.
- **Pointer-button and capture contracts across tree and widgets**: `UiTree`
  now keeps a valid pointer capture until a release with the button that
  initiated it; non-matching `MouseUp`/`PointerUp` events are consumed without
  clearing capture, rewriting `pointer_button`, or reaching the captured
  widget. Drag sessions remember their initiating button and ignore mismatched
  releases. `Button`, `Slider`, `ScrollView` and standalone `Scrollbar` handle
  only left-button releases, so releasing a secondary button no longer clears
  `pressed`/`dragging`, drops capture, or emits activation. `ListView` requires
  left-button row presses and scrollbar releases, and partially visible rows
  keep their full row rect for painting and virtual accessibility children while
  the viewport clip performs the cropping. Tests cover wrong-button capture
  survival, non-left row/activation releases, and partial-row painter/a11y
  geometry.
- **Remaining widget left-release guards**: `Checkbox`, `RadioGroup`, `Switch`,
  `Tabs`, `Menu`, `Popover`, `ErrorState`, `EmptyState`, `NumberInput`,
  `TextInput`, `TextArea`, `DockLayout`, `SplitView`, the `TreeView` scrollbar
  drag and `Table` header press / column resize / scrollbar drag now ignore
  non-left `MouseUp` instead of clearing pressed or dragging state, or releasing
  pointer capture. Focused tests assert that a right-button release keeps state
  and capture intact while the following left release still commits.
- **Fallback face chain bound**: `MyFontEngine::push_face_slot` now rejects
  faces beyond the `u16` `GlyphKey.face` index space (65,536 slots) with
  `FaceSlotError::FaceChainExhausted` instead of letting `face_for` wrap slot
  indices, and `face_for` bounds iteration to the valid index range. A
  regression test pins selection of slot 65,535 and unchanged-chain rejection.
- **Modal capture routing and semantic revision propagation**: `UiTree` rejects
  main-tree pointer captures while a modal popup is active and accepts popup
  captures only from the top modal (or the topmost visible non-modal popup).
  Semantic revision checks now include ancestor decoration, so `FormField`
  label/help/error changes bump the decorated child and changing an ancestor's
  effective semantics requeues its descendants for re-evaluation. Dispatch
  follow-up registration now includes the actual relayout requester (for
  example a `ScrollView` handling wheel input over a child region), so
  `effective_revision` and `state_changed` subscription patches reflect the new
  scroll offset. Consecutive identical announcements are deduplicated without
  advancing the announcement sequence. Tests cover modal capture rejection,
  FormField decoration and target switching, ScrollView child-wheel revisions
  and subscription patches, and announcement history stability.
- **Win32 wheel coordinate decoding**: `WM_MOUSEWHEEL`/`WM_MOUSEHWHEEL` now
  decode the packed signed 16-bit screen coordinates from `lParam` (including
  sign extension when widened) and convert them with `ScreenToClient` instead
  of sampling `GetCursorPos`; popup surfaces use the same conversion. Queued or
  captured wheel events therefore keep the coordinates carried by the message,
  including negative and multi-monitor positions. Unit tests cover positive,
  negative, extreme and sign-extended `lParam` shapes.
- **Web HiDPI wheel delta**: page-mode wheel conversion now derives the CSS page
  height from the device-pixel canvas height divided by DPR and leaves DPI
  scaling to the widget layer, eliminating double DPR multiplication on
  high-density displays; non-finite DOM deltas still map to zero. Tests cover
  per-pixel, line, page and non-finite conversions plus consecutive-wheel
  accumulation at one position.
- **Renderer clip edge cases for clears and synthetic bold**: `SoftBackend`
  ignores non-finite clear rectangles instead of clearing the whole viewport.
  GPU synthetic-bold passes re-intersect the shifted pass with the active clip
  for legacy, explicit-size and shaped text so bold overhang cannot escape a
  clip. Regression tests cover non-finite clear failure modes and exact clipped
  bold instance bounds.
- **Experimental Wayland IME metadata and window state**: `zwp_text_input_v3`
  handling now preserves preedit cursor and selection metadata (clamping byte
  ranges and honoring hidden cursors), advances the IME epoch and discards
  pending preedit when keyboard focus changes, and reports toplevel window-state
  changes idempotently while issuing only the required `xdg_toplevel` requests.
  Tests cover preedit metadata, focus-change epochs, cancellation and
  window-state transition planning.
- **CommandPalette text clipping**: the panel title, query content (placeholder,
  query and IME preedit), and every command-row title/shortcut now paint under
  their own content clip instead of the panel or full list bounds. Long titles
  cannot escape the label or overpaint a row shortcut, long queries/placeholders
  stay inside the query box's horizontal padding and border band, and an
  oversized shortcut is clipped to the row content area so it cannot intrude into
  the title. Clip rectangles honor DPI-scaled padding/gap tokens, reserve a
  non-overlapping gap between title and shortcut, and remain paired with the
  existing disabled-row opacity stack. Final `render()` recorder tests assert the
  exact active clips, zero-width title edge case, non-overlap, and balanced
  clip/opacity stacks.
- **CommandPalette RTL query/preedit geometry and IME anchor**: query and IME
  preedit now share one combined bidi paragraph; visual runs are split at the
  query/preedit style boundary and RTL runs paint their logical suffix first,
  preserving visual order without dropping the preedit underline. RTL content is
  right-aligned inside the query's DPI-scaled horizontal padding, and the IME
  anchor/caret rectangle is derived from the shaped logical end of the preedit
  (or query), not additive prefix widths or the query box's left edge. Final
  `render()` tests cover pure RTL queries, RTL query plus preedit, mixed
  directions, styled and legacy draw hooks, exact origins/clips, compose-event
  candidate reuse and balanced clip stacks.
- **NumberInput shaped caret and selection geometry**: styled `NumberInput` no
  longer derives click stops, selection bounds or caret X by measuring text
  prefixes, which could diverge from the full-string shaping used to paint the
  value (kerning, ligatures and contextual shaping). The widget now consumes the
  backend's `caret_x_styled` results for every character boundary and reuses the
  same shaped positions for click hit-testing, selection fill and caret paint;
  legacy non-Typography inputs use the matching `caret_x` contract. The click
  stop cache also records `FontGeneration`, so the same text at the same DPI is
  rebuilt when the font context/revision changes. Tests use a shaped test double
  whose pair kerning differs from prefix widths, assert the exact selection and
  caret rectangles from final `render()`, verify shaped hit-testing, and verify
  generation-triggered stop rebuilding without any `measure_text_styled` prefix
  calls.
- **ListView, TreeView and Tabs input/geometry correctness**: `ListView` now
  keeps its scrollbar gutter inside the widget's own hit area and clips only
  painted rows to the content viewport, so real `UiTree` hit-testing, pointer
  cursors, capture and drag release reach the scrollbar. Scrollbar drag
  conversion uses the actual minimum-height/travel thumb geometry and inherits
  the layout DPI scale; `PageUp`/`PageDown` derive their target display row
  from the dynamic row-height prefix sum instead of fixed `row_height`.
  `TreeView` normalizes the shared 120-unit wheel delta before applying its
  three-row step, preserving fractional trackpad deltas. `Tabs` clamps shared
  selection-handle reads for keyboard navigation and virtual accessibility
  children, preventing overflow and incorrect selected state after an
  out-of-range write. Tests cover real-tree scrollbar hit/capture drag at 2x
  DPI, dynamic-height paging, normalized/fractional tree scrolling and
  corrupted `Rc<Cell<usize>>` tab selection.
- **RichText, TextInput and Table DPI/font-generation geometry**: `StyledText`
  now scales token padding by DPI and records layout scale and
  `FontGeneration`, rebuilding wrapping/block geometry when either changes
  between `measure` and `render` (including intrinsic-query restoration).
  `TextInput` derives the centered text line, painted caret, IME anchor, IME
  caret rectangle and candidate window position from one shared line box, so
  taller boxes no longer disagree vertically. `Table` rebuilds header, row,
  scrollbar and page geometry and invalidates cached IME anchors on a
  render-only scale, font-generation or token change; header sort markers and
  multi-key ranks now follow Center/End alignment without overlapping the
  title or leaving the cell, and column-header hover uses the actual hovered
  column over a Normal base instead of always painting Hovered. Tests pin
  final draw geometry across 2x DPI and generation changes, the shared
  IME/caret line box, header alignment bounds and per-column hover.
- **X11 XDND v5 receiver protocol correctness**: `parse_enter` now reads the
  protocol version from `data[1]` high byte and the `XdndTypeList` flag from
  `data[1]` bit 0 (all three inline type atoms remain usable), and `XdndPosition`
  now decodes root coordinates from the packed `(x << 16) | y`, timestamp and
  requested action fields. `XdndStatus` now uses the v5 empty/packed rectangle
  layout, sets the accept/want-position flags and echoes `XdndActionCopy` only
  when accepted; `XdndFinished` is version-gated from v2, sends success/action
  fields on v5 and clears them for older sources. The receiver ignores higher
  unsupported versions, messages from non-active sources and non-copy actions,
  and rejects drops whose format or last action was not accepted. Fixed-byte
  protocol tests cover enter, position, status and finished layouts; real
  GTK/Qt/Chromium drag sources remain **NOT VERIFIED** on this host.
- **Bounded missing-glyph diagnostic accounting**: `diagnostics_dropped` is now
  consistently documented and tested as the count of unretained diagnostic
  events rather than a cross-layout unique identity total. Each diagnostic is
  also constrained to a deterministic 16 KiB estimated payload budget; oversized
  new entries and merges are dropped without poisoning retained entries, while
  `diagnostics` stays capped at 64. Soft and Win32 shaped caches continue to
  return the same retained reports across frame/cache hits, and tests now cover
  diagnostics surviving a frame boundary and resetting under a new
  `FontGeneration`.
- **Renderer non-finite input and clip-chain hardening**: `RenderState::push_opacity`
  now treats `NaN` as fully transparent (`0.0`), clamps infinite values, and keeps
  push/pop pairing intact; non-finite clip rectangles degrade to an empty rectangle
  instead of poisoning later intersections. `SoftBackend`, `GpuCanvas` and the
  Win32/D3D11 backend now reject non-finite primitive rectangles, image source/dest
  rectangles, style clips and glyph/image quads. Contract tests cover nested clip
  intersection/pop ordering and non-finite fallback in Soft, GLES3/WebGL2 and
  D3D11 paths. GPU/D3D `push_layer` remained unsupported at that hardening point;
  see the layer-isolation entry above for the subsequently added backend support.
  There is still no production `UiTree` caller.
- **Flex grow min/max redistribution and post-clamp justify**: flex grow now
  freezes items that hit `min`/`max` constraints and re-distributes the remaining
  main-axis space to still-growing siblings, matching the existing shrink
  freeze semantics across row, column, DPI-scaled and wrapped lines. `Justify`
  free-space calculation now uses the final clamped item sizes, so capped grow
  items leave accurate space for `Center`/`End`/`SpaceBetween`/`SpaceAround`.
  `height_for_width` receives the same final grown width used by arrange, while
  vertical width-dependent backfill heights continue to be allowed to overflow
  the container instead of being truncated by grow bounds. No public API,
  feature or dependency changes are introduced.
- **Grid `MinMax` height-for-width compression**: `Grid::height_for_width` now
  includes `MinMax` columns when deciding whether to compress tracks to
  min-content, so width-dependent children are measured at the same compressed
  column width as `measure`/`arrange` instead of a stale max-content width.
  Oversized `span` column counts now explicitly document
  `PlacementError::OutOfBounds` (only malformed internal span records degrade to
  1×1), and `place`/`span` stay mutually exclusive: a later `span` is ignored
  with one warning, while a successful `place` replaces an earlier `span`.
- **Soft hyphen layout width and wrap boundaries**: `ProportionalEngine` now
  reserves the visible `-` width when probing a real paragraph-internal
  `U+00AD` break and reflects it in `LineBox.width`, `size.w` and
  `min_content_width`; when `hy-` does not fit it falls back to grapheme
  wrapping instead of emitting an overflowing hyphen or a soft-hyphen-only
  empty visual line. `TextLabel` no longer paints a visible hyphen when
  `U+00AD` is immediately followed by any Unicode paragraph separator. The
  legacy `wrap`, typed `TextLayoutCache`, proportional layout and final Label
  rendering tests cover `hy\u{00AD}phen` at fitting/overflowing widths and all
  paragraph separators. Language-specific dictionary hyphenation remains
  unimplemented.
- **Disabled and pointer semantics across widgets**: disabled `DatePicker`
  roots are no longer focusable and stop advertising popup/select/expand/collapse
  actions; the private calendar now requires a matching press/release with
  pointer capture, ignores orphan releases, rejects fractional/non-finite/
  out-of-range `shift_month` payloads, dims disabled month navigation with the
  disabled-opacity token, paints a focus-visible ring on the active day cell,
  and hides disabled day-cell and navigation actions from virtual accessibility
  nodes. `MenuBar` overflow clips titles to the visible range, `Menu` releases
  capture and clears hover/pressed on leave or capture loss, `ToastQueue` keeps
  action/close hit rectangles inside the card area and only requests tick when
  visible work remains, and `Badge::dot` exposes no empty semantics unless
  named. Crate-local tests cover these paths; real platform devices and screen
  readers remain **NOT VERIFIED**.
- **Clipped rounded SDF geometry**: Soft, GLES3/WebGL2 and Win32/D3D11 now
  preserve the original rounded shape while restricting only the visible quad to
  the clip rectangle. Previously the GPU paths rebuilt the SDF from the clipped
  rectangle, which introduced false rounded corners along straight clip edges
  and could clamp the radius using the clipped short side. The 96-byte GPU
  instance layout is unchanged; rounded instances use the otherwise-unused UV
  slot as private shape metadata. D3D11 compiles the updated HLSL in tests and
  renderer-facing regression tests cover solid, gradient and stroke paths.
- **D3D11 explicit-size text under transforms**: `draw_text_sized` now maps its
  origin to device space exactly once and submits backgrounds/decorations/glyphs
  through device-coordinate helpers. Scale animations no longer apply the
  transform twice to text-box size, glyph advance or decoration positions.
  A recording-backend regression test covers a 2× transform, background cell
  widths, second-character advance and underline placement.
- **Grid explicit placement on implicit rows**: `Grid::place` now accepts row
  ranges beyond the declared track list and resolves them as implicit `Auto`
  rows, matching automatic flow. Occupancy and overlap checks extend across
  those rows so later items cannot overlap explicit placements; column bounds
  remain fixed.
- **Fail-closed shaped layout on real Typography backends**: strict shaping
  failures no longer silently fall back to legacy `shaped_line`, per-run
  measurement or per-character cell metrics. `ProportionalEngine`,
  Soft/GPU/Win32 drawing and measurement, `TextInput`, `TextArea`, `RichText`
  and `Table` now emit safe empty/zero geometry, paint nothing and skip failed
  cache entries; test doubles, DirectWrite legacy engines and third-party
  backends that do not opt into strict mode retain their compatibility fallback.
  Fixed-slot shaped caches also keep distinct entries when hashes collide.
- **Excluded paragraph-separator caret offsets**: `CellGridEngine::caret_position`
  no longer underflows when a caller passes a legal byte offset that lies in a
  CRLF/Unicode paragraph separator excluded from every visual line range. The
  position saturates to the nearest line and snaps back to a grapheme boundary;
  deterministic fuzz coverage now probes every cluster boundary.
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
- Platform-locator discovery and runtime acceptance of real system CFF OTC
  fonts, plus complete color-glyph support.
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
