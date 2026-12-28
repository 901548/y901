#!/usr/bin/env bash
# Experimental Wayland backend smoke tests against a temporary Weston compositor.
#
# Usage: bash scripts/wayland-smoke.sh
#
# Requirements: weston, cargo and xdotool on PATH. The seat, clipboard and cursor
# tests additionally require a usable DISPLAY (CI uses Xvfb; WSL users can use
# WSLg). The keymap smoke temporarily switches the X11 layout to German and
# restores the previous layout afterwards.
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
xkb_changed=0
xkb_restore_args=()

capture_xkb_layout() {
  local query
  if ! query=$(setxkbmap -query); then
    return 1
  fi
  local rules="" model="" layout="" variant="" options=""
  local key value
  while IFS=: read -r key value; do
    value=$(printf '%s' "$value" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')
    case "$key" in
      rules) rules=$value ;;
      model) model=$value ;;
      layout) layout=$value ;;
      variant) variant=$value ;;
      options) options=$value ;;
    esac
  done <<< "$query"
  if [ -z "$layout" ]; then
    return 1
  fi
  xkb_restore_args=()
  if [ -n "$rules" ]; then
    xkb_restore_args+=(-rules "$rules")
  fi
  if [ -n "$model" ]; then
    xkb_restore_args+=(-model "$model")
  fi
  xkb_restore_args+=(-layout "$layout")
  if [ -n "$variant" ]; then
    xkb_restore_args+=(-variant "$variant")
  fi
  if [ -n "$options" ]; then
    local option
    local -a option_list=()
    IFS=',' read -r -a option_list <<< "$options"
    for option in "${option_list[@]}"; do
      if [ -n "$option" ]; then
        xkb_restore_args+=(-option "$option")
      fi
    done
  fi
}

restore_xkb_layout() {
  if [ "$xkb_changed" -ne 1 ]; then
    return 0
  fi
  xkb_changed=0
  if ! setxkbmap -synch "${xkb_restore_args[@]}" >/dev/null 2>&1; then
    echo "[wayland-smoke] warning: failed to restore the previous X11 keymap layout" >&2
  fi
}

cleanup_weston() {
  restore_xkb_layout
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
  local xkb_layout=""
  local -a weston_args=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --xkb-layout=*)
        xkb_layout=${1#--xkb-layout=}
        shift
        ;;
      *)
        weston_args+=("$1")
        shift
        ;;
    esac
  done
  local socket
  runtime=$(mktemp -d "/tmp/y901-wayland-${label}-XXXXXX")
  socket="y901-${label}-$$"

  local -a weston_env=(XDG_RUNTIME_DIR="$runtime" WAYLAND_DISPLAY="$socket")
  if [ -n "$xkb_layout" ]; then
    weston_env+=("XKB_DEFAULT_LAYOUT=$xkb_layout")
  fi

  env "${weston_env[@]}" weston --socket="$socket" \
    --width=800 --height=600 --idle-time=0 \
    "${weston_args[@]}" >"$runtime/weston.log" 2>&1 &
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

  if [ -n "$xkb_layout" ]; then
    if ! command -v setxkbmap >/dev/null 2>&1; then
      echo "[wayland-smoke] setxkbmap not found; install x11-xkb-utils to run keymap smoke tests" >&2
      cat "$runtime/weston.log" >&2
      cleanup_weston
      return 1
    fi
    # Weston 的 X11 后端从宿主 X server 继承 keymap，而不是读取
    # XKB_DEFAULT_LAYOUT。此时 Weston 仍连接着 X server，因此不会触发
    # 无 -noreset 的 Xvfb 在最后一个客户端断开时重置 keymap。
    if ! capture_xkb_layout; then
      echo "[wayland-smoke] failed to query the current X11 keymap layout" >&2
      cat "$runtime/weston.log" >&2
      cleanup_weston
      return 1
    fi
    xkb_changed=1
    if ! DISPLAY="${DISPLAY:-}" setxkbmap -synch -layout "$xkb_layout"; then
      echo "[wayland-smoke] failed to set host X11 keymap layout: $xkb_layout" >&2
      cat "$runtime/weston.log" >&2
      cleanup_weston
      return 1
    fi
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
run_with_weston popup \
  wayland_smoke_maps_native_xdg_popup_and_acknowledges_configure \
  --backend=headless-backend.so
run_with_weston popup-stack \
  wayland_smoke_keeps_lower_native_xdg_popup_when_top_closes \
  --backend=headless-backend.so
run_with_weston popup-nested \
  wayland_smoke_nests_native_xdg_popup_under_mapped_parent \
  --backend=headless-backend.so

if [ -n "${DISPLAY:-}" ]; then
  run_with_weston seat \
    wayland_smoke_exposes_pointer_and_keyboard_when_seat_present \
    --backend=x11-backend.so --use-pixman
  run_with_weston popup-grab \
    wayland_smoke_forwards_popup_grabs_through_nested_chain \
    --backend=x11-backend.so --use-pixman
  run_with_weston clipboard \
    wayland_smoke_clipboard_roundtrips_between_focused_windows \
    --backend=x11-backend.so --use-pixman
  run_with_weston cursor \
    wayland_smoke_applies_pointer_cursor_shapes \
    --backend=x11-backend.so --use-pixman
  run_with_weston keymap \
    wayland_smoke_translates_non_us_keymap_and_dead_keys \
    --xkb-layout=de --backend=x11-backend.so --use-pixman
else
  echo "[wayland-smoke] DISPLAY is not set; skipping seat, clipboard and cursor smoke tests" >&2
fi
