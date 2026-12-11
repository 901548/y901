#!/bin/bash
# Run the X11 backend regression suite under a real X11 window manager.
#
# This is still a headless environment: Xvfb + Openbox + Mesa llvmpipe.
# It supplements, and must not be presented as, a physical desktop/GPU run.
#
# Usage (inside WSL/Linux):
#   bash scripts/x11-openbox-smoke.sh
#   OPENBOX_PREFIX=target/openbox-local bash scripts/x11-openbox-smoke.sh
#   EVIDENCE_LOG="$PWD/docs/evidence/example.log" bash scripts/x11-openbox-smoke.sh
#   FULL=0 bash scripts/x11-openbox-smoke.sh
#   USE_EXISTING_DISPLAY=1 DISPLAY=:0 bash scripts/x11-openbox-smoke.sh
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

# Release evidence must be bound to a private Xvfb instance. Reusing a developer's
# desktop DISPLAY makes the result depend on an unknown server, WM state and GPU.
USE_EXISTING_DISPLAY="${USE_EXISTING_DISPLAY:-0}"
if [ "$USE_EXISTING_DISPLAY" != "1" ] && [ "${Y901_X11_OPENBOX_INNER:-0}" != "1" ]; then
    if ! command -v xvfb-run >/dev/null 2>&1; then
        echo "[x11-openbox] FAIL: 缺少 xvfb-run；发布证据不允许复用现有 DISPLAY" >&2
        exit 1
    fi
    exec xvfb-run -a -s "-screen 0 1280x800x24" env Y901_X11_OPENBOX_INNER=1 \
        Y901_X11_XVFB=1 bash "$0" "$@"
fi

if [ -z "${DISPLAY:-}" ]; then
    echo "[x11-openbox] FAIL: 没有可用的 DISPLAY" >&2
    exit 1
fi

if [ "${Y901_X11_XVFB:-0}" = "1" ]; then
    display_mode="xvfb"
    display_label="Xvfb + Openbox + llvmpipe"
else
    display_mode="existing"
    display_label="existing DISPLAY + Openbox + llvmpipe"
fi

if [ -n "${EVIDENCE_LOG:-}" ] && [ "$display_mode" != "xvfb" ] \
    && [ "${ALLOW_EXISTING_DISPLAY_EVIDENCE:-0}" != "1" ]; then
    echo "[x11-openbox] FAIL: EVIDENCE_LOG 要求独立 Xvfb；如确需现有显示，设置 ALLOW_EXISTING_DISPLAY_EVIDENCE=1" >&2
    exit 1
fi

if [ -n "${EVIDENCE_LOG:-}" ]; then
    mkdir -p "$(dirname "$EVIDENCE_LOG")"
    exec > >(tee "$EVIDENCE_LOG") 2>&1
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo_root/target-wsl}"
export LIBGL_ALWAYS_SOFTWARE="${LIBGL_ALWAYS_SOFTWARE:-1}"

if [ -n "${OPENBOX_PREFIX:-}" ]; then
    OPENBOX_BIN="${OPENBOX_BIN:-$OPENBOX_PREFIX/root/usr/bin/openbox}"
    export LD_LIBRARY_PATH="$OPENBOX_PREFIX/root/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    export XDG_DATA_DIRS="$OPENBOX_PREFIX/root/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
fi
OPENBOX_BIN="${OPENBOX_BIN:-openbox}"
OPENBOX_READY_SECS="${OPENBOX_READY_SECS:-8}"
FULL="${FULL:-1}"

for required in "$OPENBOX_BIN" xprop cargo; do
    if ! command -v "$required" >/dev/null 2>&1 && [ ! -x "$required" ]; then
        echo "[x11-openbox] FAIL: missing required executable: $required" >&2
        exit 1
    fi
done

wm_log="${TMPDIR:-/tmp}/y901-openbox-smoke-$$.log"
"$OPENBOX_BIN" --sm-disable >"$wm_log" 2>&1 &
wm_pid=$!
cleanup() {
    kill "$wm_pid" 2>/dev/null || true
    wait "$wm_pid" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

OPENBOX_VERSION=""
OPENBOX_VERSION_SOURCE=""
wm_check_id=""
deadline=$((SECONDS + OPENBOX_READY_SECS))
while [ "$SECONDS" -lt "$deadline" ]; do
    check="$(xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null || true)"
    if printf '%s\n' "$check" | grep -q 'window id'; then
        wm_check_id="$(printf '%s\n' "$check" | sed -n 's/.*# \(0x[0-9a-fA-F]*\).*/\1/p')"
        version="$(xprop -root _OB_VERSION 2>/dev/null | sed -n 's/^[^=]*= //p')"
        version_source="_OB_VERSION(root)"
        if [ -z "$version" ] || [ "$version" = "not found." ]; then
            version=""
            if [ -n "$wm_check_id" ]; then
                version="$(xprop -id "$wm_check_id" _OB_VERSION 2>/dev/null \
                    | sed -n 's/^[^=]*= //p')"
                version_source="_OB_VERSION(WM_CHECK)"
            fi
        fi
        if [ -n "$version" ] && [ "$version" != "not found." ]; then
            OPENBOX_VERSION="$version"
            OPENBOX_VERSION_SOURCE="$version_source"
            break
        fi
    fi
    sleep 0.1
done

if [ -z "$wm_check_id" ]; then
    echo "[x11-openbox] FAIL: Openbox did not register _NET_SUPPORTING_WM_CHECK within ${OPENBOX_READY_SECS}s" >&2
    sed -n '1,120p' "$wm_log" >&2 || true
    exit 1
fi

if [ -z "$OPENBOX_VERSION" ]; then
    OPENBOX_VERSION="$("$OPENBOX_BIN" --version 2>&1 | sed -n '1p')"
    OPENBOX_VERSION_SOURCE="binary"
fi

echo "[x11-openbox] repo=$repo_root"
echo "[x11-openbox] date_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "[x11-openbox] head=$(git rev-parse --short HEAD) dirty=$(git status --porcelain | wc -l)"
echo "[x11-openbox] display=$DISPLAY"
echo "[x11-openbox] display_mode=$display_mode"
echo "[x11-openbox] wm_check=$wm_check_id"
echo "[x11-openbox] openbox_version=$OPENBOX_VERSION source=$OPENBOX_VERSION_SOURCE"
echo "[x11-openbox] software_gl=1 llvmpipe=expected"
echo "[x11-openbox] NOTE: $display_label; not a physical desktop or physical GPU"

exit_code=0
if [ "$FULL" = "1" ]; then
    echo "[x11-openbox] full X11 backend suite..."
    cargo test -p y901-backend-x11 --offline -- --test-threads=1 || exit_code=$?
fi

if [ "$exit_code" -eq 0 ]; then
    echo "[x11-openbox] ignored session/window-manager suite..."
    cargo test -p y901-backend-x11 --test session_runtime --offline -- \
        --ignored --nocapture --test-threads=1 || exit_code=$?
fi

if [ "$exit_code" -eq 0 ]; then
    echo "[x11-openbox] PASS (NON-RELEASE; $display_label)"
else
    echo "[x11-openbox] FAIL: exit=$exit_code"
fi
exit "$exit_code"
