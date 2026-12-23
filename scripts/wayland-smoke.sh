#!/usr/bin/env bash
# Experimental Wayland backend smoke tests against a temporary Weston compositor.
#
# Usage: bash scripts/wayland-smoke.sh
#
# Requirements: weston, cargo and xdotool on PATH. The seat, clipboard and cursor
# tests additionally require a usable DISPLAY (CI uses Xvfb; WSL users can use
# WSLg).
# The script never touches a user's real compositor: each backend runs with a
# private XDG_RUNTIME_DIR and a unique socket, and the temporary compositor is
# killed on exit.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
manifest="$root/Cargo.toml"

if ! command -v weston >/dev/null 2>&1; then
  echo "[wayland-smoke] weston not found; install weston to run runtime smoke tests" >&2
  exit 1
fi

if ! command -v xdotool >/dev/null 2>&1; then
  echo "[wayland-smoke] xdotool not found; install xdotool to run cursor smoke tests" >&2
  exit 1
fi

run_test() {
  local filter=$1
  cargo test --locked --manifest-path "$manifest" \
    -p y901-backend-wayland --lib "$filter" -- --ignored --nocapture
}

runtime=""
weston_pid=""

cleanup_weston() {
  if [ -n "$weston_pid" ]; then
    kill "$weston_pid" 2>/dev/null || true
    wait "$weston_pid" 2>/dev/null || true
    weston_pid=""
  fi
  if [ -n "$runtime" ]; then
    case "$runtime" in
      /tmp/y901-wayland-*) rm -rf "$runtime" ;;
      *) echo "[wayland-smoke] refusing to remove unexpected runtime dir: $runtime" >&2 ;;
    esac
    runtime=""
  fi
}

trap cleanup_weston EXIT

run_with_weston() {
  local label=$1
  local filter=$2
  shift 2
  local socket
  runtime=$(mktemp -d "/tmp/y901-wayland-${label}-XXXXXX")
  socket="y901-${label}-$$"

  XDG_RUNTIME_DIR="$runtime" WAYLAND_DISPLAY="$socket" \
    weston --socket="$socket" --width=800 --height=600 --idle-time=0 \
    "$@" >"$runtime/weston.log" 2>&1 &
  weston_pid=$!

  local ready=0
  for _ in $(seq 1 200); do
    if [ -S "$runtime/$socket" ]; then
      ready=1
      break
    fi
    if ! kill -0 "$weston_pid" 2>/dev/null; then
      break
    fi
    sleep 0.05
  done
  if [ "$ready" -ne 1 ]; then
    echo "[wayland-smoke] weston ($label) failed to create a socket" >&2
    cat "$runtime/weston.log" >&2
    cleanup_weston
    return 1
  fi

  local status=0
  if XDG_RUNTIME_DIR="$runtime" WAYLAND_DISPLAY="$socket" \
    run_test "$filter"; then
    status=0
  else
    status=$?
  fi
  cleanup_weston
  return "$status"
}

run_with_weston headless \
  wayland_smoke_presents_first_frame_and_acknowledges_callback \
  --backend=headless-backend.so

if [ -n "${DISPLAY:-}" ]; then
  run_with_weston seat \
    wayland_smoke_exposes_pointer_and_keyboard_when_seat_present \
    --backend=x11-backend.so --use-pixman
  run_with_weston clipboard \
    wayland_smoke_clipboard_roundtrips_between_focused_windows \
    --backend=x11-backend.so --use-pixman
  run_with_weston cursor \
    wayland_smoke_applies_pointer_cursor_shapes \
    --backend=x11-backend.so --use-pixman
else
  echo "[wayland-smoke] DISPLAY is not set; skipping seat, clipboard and cursor smoke tests" >&2
fi
