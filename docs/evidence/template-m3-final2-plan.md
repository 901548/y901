# M3 template final verification plan (after code stabilizes)

Date: 2026-12-06

> **Historical plan (executed).** This plan was written while other agents were
> editing `y901-backend-x11`; it has since been executed. The current
> acceptance report is
> [`template-m3-final3-report.md`](template-m3-final3-report.md). The commands
> below are retained for audit only.

At the time of writing, this plan was intentionally not executed while other
agents were editing `y901-backend-x11`. The Linux runs in
`template-m3-final2-linux-retry.log` and
`template-m3-final2-custom-widget-linux.log` observed an intermediate X11
`popup_surface` -> `popup_surfaces` API state and are invalid for template
acceptance. Do not treat a cargo failure caused by that state as a template
failure, and do not edit X11 code to make the template checker pass.

## Preconditions

Run only after the main agent confirms the working tree is stable:

```powershell
git status --short -- crates/y901-backend-x11
Get-ChildItem crates/y901-backend-x11/src/window.rs, crates/y901-backend-x11/src/popup_surface.rs |
  Select-Object FullName, LastWriteTime, Length
cargo check -p y901-backend-x11 --offline
```

`cargo check -p y901-backend-x11 --offline` must exit 0 and the two file
timestamps must stop changing before starting the template matrix. If X11 is
still being edited, wait and retry; never set `SKIP_WASM=1` or `ALLOW_TEST_SKIP`
to hide a dependency compile failure.

## Windows: full native + wasm + negative self-test

```powershell
$env:CARGO_TARGET_DIR = 'F:\Y901\target\template-m3-final3-windows'
pwsh -NoProfile -File scripts/check-template.ps1 -Online -SelfTest 2>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-windows.log
"EXIT=$LASTEXITCODE"
```

Expected:

- exit 0
- `[template] OK`
- both `native host check` and `wasm32 check` ran
- `broken-manifest failed as expected (exit 101)` and
  `missing-lock failed as expected (exit 101)`

## Linux/WSL: full native + wasm + negative self-test

Use an isolated target; do not reuse `/mnt/f/Y901/target`, which is shared with
Windows.

```powershell
wsl -d Ubuntu-22.04 -- bash -lc 'cd /mnt/f/Y901 && CARGO_TARGET_DIR=/tmp/y901-template-m3-final3 Y901_ONLINE=1 SELF_TEST=1 bash scripts/check-template.sh' 2>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-linux.log
"EXIT=$LASTEXITCODE"
```

Expected:

- exit 0
- `[template] OK`
- native and wasm32 checks both ran (no `TEMPLATE NOT FULLY VERIFIED`)
- both negative self-test cases failed as expected for a non-skip reason

## wasm-pack: browser artifact and LICENSE warning

```powershell
Push-Location templates/y901-app
wasm-pack build --target web --out-dir web/pkg 2>&1 |
  Tee-Object -FilePath F:\Y901\docs\evidence\template-m3-final3-wasm-pack.log
$wasmPackExit = $LASTEXITCODE
Pop-Location
"EXIT=$wasmPackExit"
Select-String -Path templates/y901-app/web/pkg/y901_app_template.d.ts -Pattern '^export function start'
```

Expected:

- exit 0
- no `License key is set in Cargo.toml but no LICENSE file(s) were found`
  message (LICENSE files are now present)
- `export function start(): void;` in the generated declaration file

## Custom widget example

Windows:

```powershell
$env:CARGO_TARGET_DIR = 'F:\Y901\target\template-m3-final3-custom-widget'
cargo check -p y901-shell --example custom_widget --offline 2>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-custom-widget-windows.log
"EXIT=$LASTEXITCODE"
```

Linux:

```powershell
wsl -d Ubuntu-22.04 -- bash -lc 'cd /mnt/f/Y901 && CARGO_TARGET_DIR=/tmp/y901-template-m3-final3 cargo check -p y901-shell --example custom_widget --offline' 2>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-custom-widget-linux.log
"EXIT=$LASTEXITCODE"
```

Expected: both exit 0. Existing unrelated `y901-shell` dead-code warnings do not
fail `cargo check`; do not add `-D warnings` here unless that warning debt is
resolved separately.

## Formatting and documentation

```powershell
cargo fmt --all -- --check *>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-fmt.log
"ROOT_FMT_EXIT=$LASTEXITCODE"
cargo fmt --manifest-path templates/y901-app/Cargo.toml -- --check *>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-template-fmt.log
"TEMPLATE_FMT_EXIT=$LASTEXITCODE"
```

Documentation link check (generated `templates/y901-app/web/pkg` excluded):

```powershell
@'
import pathlib, re, sys
root = pathlib.Path('.')
skip = {'.git', 'target', 'node_modules', '.codex'}
generated = {pathlib.Path('templates/y901-app/web/pkg')}
files = []
bad = []
for p in sorted(root.rglob('*.md')):
    if any(part in skip for part in p.parts):
        continue
    if any(g == p.parent or g in p.parents for g in generated):
        continue
    files.append(p)
    text = p.read_text(encoding='utf-8', errors='replace')
    for m in re.finditer(r'\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)', text):
        target = m.group(1)
        if target.startswith(('http://', 'https://', 'mailto:', '#')):
            continue
        target = target.split('#', 1)[0]
        if not target:
            continue
        if not (p.parent / target).resolve().exists():
            bad.append(f'{p}: {m.group(1)}')
if bad:
    print('\n'.join(bad))
    sys.exit(1)
print(f'markdown links OK ({len(files)} files, generated web/pkg excluded)')
'@ | python - 2>&1 |
  Tee-Object -FilePath docs/evidence/template-m3-final3-doc-links.log
"DOC_LINKS_EXIT=$LASTEXITCODE"
```

Expected: all exits 0. The earlier final2-era run produced
`markdown links OK (82 files, generated web/pkg excluded)` and is recorded in
`template-m3-final2-doc-links2.log`.

## Repository policy audit (no compilation)

```powershell
git check-ignore -v templates/y901-app/web/pkg/probe.wasm
git check-ignore -v templates/y901-app/Cargo.lock
Test-Path templates/y901-app/LICENSE
Test-Path templates/y901-app/LICENSE-MIT
Test-Path templates/y901-app/LICENSE-APACHE
```

Expected:

- `web/pkg/probe.wasm` matches `.gitignore` `/web/pkg/` and is ignored
- `Cargo.lock` produces no ignore match (non-zero exit is expected for
  `git check-ignore` when a path is **not** ignored)
- all three license files exist
- after the template is committed, `git ls-files templates/y901-app/Cargo.lock`
  must list the lock file

## Evidence map

| File | Purpose | Status when written |
|---|---|---|
| `template-m3-final2-windows.log` | Windows full template + self-test before the latest checker skip-semantics change | Historical pass; replaced by final3 |
| `template-m3-final2-wasm-pack.log` | wasm-pack before LICENSE files were added | Historical; had LICENSE warning; replaced by final3 |
| `template-m3-final2-custom-widget-check.log` | Windows `custom_widget` check | Historical pass; replaced by final3 |
| `template-m3-final2-linux.log` | Linux full template check before latest X11 edits | Historical pass; superseded by final3 |
| `template-m3-final2-selftest-linux.log` | Linux host-only self-test before skip exit-code change | Obsolete semantics; do not cite |
| `template-m3-final2-linux-retry.log` | Retry while X11 was mid-edit | Invalid: X11 intermediate API errors |
| `template-m3-final2-custom-widget-linux.log` | Custom-widget check while X11 was mid-edit | Invalid: X11 intermediate API errors |
| `template-m3-final2-skip-status.log` | Stub-based script semantics check (no compilation) | Pass: skip=2, full=0, self-test rejects skip-only negative |
| `template-m3-final2-doc-links2.log` | Markdown link check at the final2 snapshot | Historical: 82 files; final3 final docs: 85 files |

## Non-goals

- Do not repeat the full workspace test suite in this template pass; the final
  freeze round owns that.
- Do not modify `scripts/gate.ps1`, `scripts/check-release-readiness.ps1`, or
  `scripts/sync-doc-numbers.ps1`.
- Do not commit, tag, or push as part of these checks.
