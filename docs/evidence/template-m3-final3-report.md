# M3 template / developer entry final3 report

Date: 2026-12-06

Status: **current M3 template acceptance report**.

> This report supersedes [`template-m3-final2-report.md`](template-m3-final2-report.md)
> and [`template-m3-final2-plan.md`](template-m3-final2-plan.md), plus every
> `template-m3-final2-*` evidence log. The final2 files are retained for
> historical comparison only and must not be cited as current template
> acceptance evidence.

## Scope and targets

- Windows native host + `wasm32-unknown-unknown`
- Linux/WSL native host + `wasm32-unknown-unknown`
- Browser artifact via `wasm-pack`
- Custom widget example on Windows and Linux
- Formatting, documentation links, and repository policy checks

Isolated targets:

| Platform | Target |
|---|---|
| Windows template | `F:\Y901\target\template-m3-final3-windows` |
| Windows custom widget | `F:\Y901\target\template-m3-final3-custom-widget` |
| Windows wasm-pack | `F:\Y901\target\template-m3-final3-wasm-pack` |
| Linux/WSL template and custom widget | `/tmp/y901-template-m3-final3` |

No `SKIP_WASM` or `ALLOW_TEST_SKIP` was set for the Linux run. The Windows
checker used `-SelfTest` and both native/wasm checks.

## Windows: full native + wasm + negative self-test

Command:

```powershell
$env:CARGO_TARGET_DIR='F:\Y901\target\template-m3-final3-windows'
$env:CARGO_BUILD_JOBS='2'
pwsh -NoProfile -File scripts/check-template.ps1 -Online -SelfTest
```

Result: exit `0`.

- native host check: pass, finished in 8.70s
- wasm32 check: pass, finished in 31.46s
- `broken-manifest`: failed as expected, exit `101`
- `missing-lock`: failed as expected, exit `101`
- final marker: `[template] OK`

Evidence: [`template-m3-final3-windows.log`](template-m3-final3-windows.log).

## Linux/WSL: full native + wasm + negative self-test

Command:

```powershell
wsl -d Ubuntu-22.04 -- bash -lc 'cd /mnt/f/Y901 && \
  unset SKIP_WASM ALLOW_TEST_SKIP && \
  CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=/tmp/y901-template-m3-final3 \
  Y901_ONLINE=1 SELF_TEST=1 bash scripts/check-template.sh'
```

Result: exit `0`.

- native host check: pass, finished in 26.23s
- wasm32 check: pass, finished in 33.13s
- no `skipped: wasm32 check` line and no `TEMPLATE NOT FULLY VERIFIED`
- `broken-manifest`: failed as expected
- `missing-lock`: failed as expected
- final marker: `[template] OK`

The Linux target was `/tmp/y901-template-m3-final3`; no Linux artifacts were
written into the shared `/mnt/f/Y901/target`.

Evidence: [`template-m3-final3-linux.log`](template-m3-final3-linux.log).

## wasm-pack: browser artifact and license warning

Command:

```powershell
wasm-pack --version
$env:CARGO_TARGET_DIR='F:\Y901\target\template-m3-final3-wasm-pack'
Push-Location F:\Y901\templates\y901-app
wasm-pack build --target web --out-dir web/pkg
```

Result: exit `0`.

- `wasm-pack 0.15.1`
- release compile: 1m09s; complete wasm-pack run: 1m15s
- generated `start()` export: present (1 match in
  `web/pkg/y901_app_template.d.ts`)
- generated wasm: `web/pkg/y901_app_template_bg.wasm`, 794,692 bytes
- LICENSE warning count: 0; no `License key is set ... no LICENSE file(s)` line
- template `Cargo.lock` SHA256 before/after:
  `B494E6E3939AF947511817B30FCCEFFD87BECE583F33B360FE8BE9744342485F`
- `LOCK_UNCHANGED=True`

`web/pkg/` is generated output and remains ignored; no generated file is
tracked.

Evidence: [`template-m3-final3-wasm-pack.log`](template-m3-final3-wasm-pack.log).

## Custom widget example

Windows:

```powershell
$env:CARGO_TARGET_DIR='F:\Y901\target\template-m3-final3-custom-widget'
cargo check -p y901-shell --example custom_widget --offline
```

Exit `0`, finished in 16.50s.
Evidence: [`template-m3-final3-custom-widget-windows.log`](template-m3-final3-custom-widget-windows.log).

Linux:

```powershell
wsl -d Ubuntu-22.04 -- bash -lc 'cd /mnt/f/Y901 && \
  CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=/tmp/y901-template-m3-final3 \
  cargo check -p y901-shell --example custom_widget --offline'
```

Exit `0`, finished in 12.14s.
Evidence: [`template-m3-final3-custom-widget-linux.log`](template-m3-final3-custom-widget-linux.log).

## Formatting, links, and policy

| Check | Result | Evidence |
|---|---|---|
| `cargo fmt --all -- --check` | exit 0 | [`template-m3-final3-fmt.log`](template-m3-final3-fmt.log) |
| `cargo fmt --manifest-path templates/y901-app/Cargo.toml -- --check` | exit 0 | [`template-m3-final3-template-fmt.log`](template-m3-final3-template-fmt.log) |
| Markdown link check, generated `web/pkg` excluded | 85 files (final doc set), exit 0 | [`template-m3-final3-doc-links-final.log`](template-m3-final3-doc-links-final.log) |
| Policy audit | pass | [`template-m3-final3-policy.log`](template-m3-final3-policy.log) |

Policy audit details:

- `templates/y901-app/web/pkg/probe.wasm` is ignored by
  `/web/pkg/` in `templates/y901-app/.gitignore`.
- tracked files under `templates/y901-app/web/pkg`: 0.
- `templates/y901-app/Cargo.lock` is not ignored (`git check-ignore` exit `1`,
  which is the expected result for a non-ignored path).
- `LICENSE`, `LICENSE-MIT`, and `LICENSE-APACHE` match the repository root
  copies by SHA256.
- wasm-pack LICENSE warning count: 0.
- `start()` export count: 1.

## Negative self-test

Both platforms exercised the checker's self-test:

- corrupting the copied manifest must fail;
- removing the copied `Cargo.lock` with `--locked` must fail.

Windows recorded exit `101` for both cases. Linux recorded both cases as
`failed as expected`; the shell script does not echo the child exit code.
Neither case was accepted merely because the host-only wasm-skip path returned
`2`.

## Evidence index

| File | Purpose |
|---|---|
| [`template-m3-final3-windows.log`](template-m3-final3-windows.log) | Windows native + wasm + negative self-test |
| [`template-m3-final3-linux.log`](template-m3-final3-linux.log) | Linux/WSL native + wasm + negative self-test |
| [`template-m3-final3-wasm-pack.log`](template-m3-final3-wasm-pack.log) | wasm-pack version, build output, exit code, lock stability |
| [`template-m3-final3-custom-widget-windows.log`](template-m3-final3-custom-widget-windows.log) | Windows custom widget check |
| [`template-m3-final3-custom-widget-linux.log`](template-m3-final3-custom-widget-linux.log) | Linux custom widget check |
| [`template-m3-final3-fmt.log`](template-m3-final3-fmt.log) | Root workspace formatting check |
| [`template-m3-final3-template-fmt.log`](template-m3-final3-template-fmt.log) | Template formatting check |
| [`template-m3-final3-doc-links.log`](template-m3-final3-doc-links.log) | Markdown link check before this report was added (84 files) |
| [`template-m3-final3-doc-links-final.log`](template-m3-final3-doc-links-final.log) | Final Markdown link check including this report (85 files) |
| [`template-m3-final3-policy.log`](template-m3-final3-policy.log) | Ignore/lock/license/export policy audit |

## Relationship to final2

- `template-m3-final2-report.md` and `template-m3-final2-plan.md` are
  historical documents. They are retained, but they no longer describe the
  current acceptance evidence.
- `template-m3-final2-linux-retry.log` and
  `template-m3-final2-custom-widget-linux.log` are invalid: they captured an
  intermediate X11 `popup_surface` -> `popup_surfaces` state.
- `template-m3-final2-linux.log` is a historical green run that predates the
  final X11 changes; final3 replaces it.
- `template-m3-final2-wasm-pack.log` predates the LICENSE files and contains the
  old LICENSE warning; final3 replaces it.

## Residual risks

- These are compile/package checks, not real GUI or browser runtime smoke.
- The template is a standalone workspace with its own `Cargo.lock`; it does not
  automatically follow the root lock. Dependency upgrades require
  `cargo update` in `templates/y901-app`; CI `--locked` catches stale locks.
- `wasm-pack 0.15.1` has no direct `--locked` switch. The lock hash was verified
  unchanged around the build; the compile matrix uses `check-template` with
  `--locked`.
- `web/pkg/README.md` is a generated copy whose relative runbook links are not
  meaningful inside the package. The directory is ignored and excluded from the
  link check.
- Win32 test-isolation work was running in parallel. It does not affect the
  template dependency graph, and no full workspace test was run in this pass.

No commit, tag, or push was performed.
