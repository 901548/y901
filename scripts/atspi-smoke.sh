#!/usr/bin/env bash
# Linux AT-SPI acceptance smoke for the shared AccessKit bridge.
#
# Usage:
#   bash scripts/atspi-smoke.sh [--target-dir DIR] [--no-build]
#
# This starts a private session bus, AT-SPI bus, and Xvfb display, then drives
# the real a11y_smoke window through D-Bus. It verifies the AT-SPI tree, roles,
# actions, text editing, slider value metadata, and password redaction.
#
# It is an automation smoke, not an Orca human read-aloud acceptance.
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
manifest="$repo_root/Cargo.toml"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
no_build=0

usage() {
  cat <<'USAGE'
Usage: bash scripts/atspi-smoke.sh [options]

Options:
  --target-dir DIR  Cargo target directory (default: CARGO_TARGET_DIR or repo/target)
  --no-build        Reuse an existing debug/examples/a11y_smoke binary
  -h, --help        Show this help
USAGE
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --target-dir)
      if [ "$#" -lt 2 ]; then
        echo "[atspi-smoke] --target-dir requires a value" >&2
        exit 2
      fi
      target_dir=$2
      shift 2
      ;;
    --no-build)
      no_build=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "[atspi-smoke] unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$(uname -s)" in
  Linux) ;;
  *)
    echo "[atspi-smoke] SKIP: AT-SPI smoke is Linux only"
    exit 0
    ;;
esac

if [ "${Y901_ATSPI_SMOKE_INNER:-0}" != 1 ]; then
  if ! command -v dbus-run-session >/dev/null 2>&1; then
    echo "[atspi-smoke] dbus-run-session not found" >&2
    exit 1
  fi
  inner_args=(--target-dir "$target_dir")
  if [ "$no_build" -eq 1 ]; then
    inner_args+=(--no-build)
  fi
  exec dbus-run-session -- env Y901_ATSPI_SMOKE_INNER=1 \
    bash "${BASH_SOURCE[0]}" "${inner_args[@]}"
fi

for command in cargo gdbus python3 Xvfb; do
  if ! command -v "$command" >/dev/null 2>&1; then
    echo "[atspi-smoke] required command not found: $command" >&2
    exit 1
  fi
done

if ! python3 -c 'import dbus' >/dev/null 2>&1; then
  echo "[atspi-smoke] python3-dbus is required (Ubuntu: sudo apt install python3-dbus)" >&2
  exit 1
fi

atspi_launcher=""
for candidate in \
  /usr/libexec/at-spi-bus-launcher \
  /usr/lib/at-spi2-core/at-spi-bus-launcher \
  "$(command -v at-spi-bus-launcher 2>/dev/null || true)"
do
  if [ -n "$candidate" ] && [ -x "$candidate" ]; then
    atspi_launcher=$candidate
    break
  fi
done
if [ -z "$atspi_launcher" ]; then
  echo "[atspi-smoke] at-spi-bus-launcher not found (Ubuntu: sudo apt install at-spi2-core)" >&2
  exit 1
fi

target_dir=$(cd "$target_dir" 2>/dev/null && pwd || printf '%s' "$target_dir")
binary="$target_dir/debug/examples/a11y_smoke"

if [ "$no_build" -eq 0 ]; then
  echo "[atspi-smoke] building a11y_smoke (target: $target_dir)"
  CARGO_TARGET_DIR="$target_dir" cargo build --locked \
    --manifest-path "$manifest" -p y901 --example a11y_smoke --features a11y
fi
if [ ! -x "$binary" ]; then
  echo "[atspi-smoke] missing executable: $binary" >&2
  echo "[atspi-smoke] rerun without --no-build" >&2
  exit 1
fi

tmp=$(mktemp -d /tmp/y901-atspi-smoke-XXXXXX)
export XDG_RUNTIME_DIR="$tmp/xdg"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
export NO_AT_BRIDGE=0

xvfb_pid=""
launcher_pid=""
app_pid=""

cleanup() {
  if [ -n "$app_pid" ]; then
    kill "$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
  fi
  if [ -n "$launcher_pid" ]; then
    kill "$launcher_pid" 2>/dev/null || true
    wait "$launcher_pid" 2>/dev/null || true
  fi
  if [ -n "$xvfb_pid" ]; then
    kill "$xvfb_pid" 2>/dev/null || true
    wait "$xvfb_pid" 2>/dev/null || true
  fi
  case "$tmp" in
    /tmp/y901-atspi-smoke-*)
      rm -rf -- "$tmp"
      ;;
    *)
      echo "[atspi-smoke] refusing to remove unexpected temp dir: $tmp" >&2
      ;;
  esac
}
trap cleanup EXIT

display=""
for display_number in $(seq 90 199); do
  Xvfb ":$display_number" -screen 0 1280x1024x24 -nolisten tcp \
    >"$tmp/xvfb.log" 2>&1 &
  xvfb_pid=$!
  for _ in $(seq 1 100); do
    if python3 -c \
      'import socket, sys; s = socket.socket(socket.AF_UNIX); s.settimeout(0.1); sys.exit(0 if s.connect_ex("\0/tmp/.X11-unix/X" + sys.argv[1]) == 0 else 1)' \
      "$display_number"
    then
      display=":$display_number"
      break
    fi
    if ! kill -0 "$xvfb_pid" 2>/dev/null; then
      break
    fi
    sleep 0.05
  done
  if [ -n "$display" ]; then
    break
  fi
  kill "$xvfb_pid" 2>/dev/null || true
  wait "$xvfb_pid" 2>/dev/null || true
  xvfb_pid=""
done
if [ -z "$display" ]; then
  tail -80 "$tmp/xvfb.log" >&2 || true
  echo "[atspi-smoke] Xvfb could not create a private display" >&2
  exit 1
fi
export DISPLAY="$display"

"$atspi_launcher" --launch-immediately --a11y=1 --screen-reader=1 \
  >"$tmp/at-spi.log" 2>&1 &
launcher_pid=$!

address=""
for _ in $(seq 1 100); do
  address=$(gdbus call --session \
    --dest org.a11y.Bus \
    --object-path /org/a11y/bus \
    --method org.a11y.Bus.GetAddress 2>/dev/null |
    sed -n "s/^('\(.*\)',)$/\1/p" || true)
  if [ -n "$address" ]; then
    break
  fi
  sleep 0.05
done
if [ -z "$address" ]; then
  cat "$tmp/at-spi.log" >&2
  echo "[atspi-smoke] org.a11y.Bus did not publish an address" >&2
  exit 1
fi

# AccessKit waits for the accessibility-enabled transition before connecting.
# Start the registry before the application so its root registration is observed.
gdbus call --address "$address" \
  --dest org.a11y.atspi.Registry \
  --object-path /org/a11y/atspi/accessible/root \
  --method org.a11y.atspi.Accessible.GetChildren >/dev/null

echo "[atspi-smoke] display=$DISPLAY a11y_bus=$address"
echo "[atspi-smoke] launching a11y_smoke"
DISPLAY="$DISPLAY" \
  Y901_FORCE_SOFT=1 \
  Y901_A11Y_SMOKE_LIFETIME_MS=60000 \
  "$binary" >"$tmp/app.log" 2>&1 &
app_pid=$!

export Y901_ATSPI_ADDRESS="$address"
export Y901_ATSPI_APP_LOG="$tmp/app.log"

status=0
python3 - <<'PY' || status=$?
import os
import sys
import time

import dbus


ADDRESS = os.environ["Y901_ATSPI_ADDRESS"]
REGISTRY_PATH = "/org/a11y/atspi/accessible/root"
ROLE_FRAME = 23
ROLE_LABEL = 29
ROLE_PASSWORD_TEXT = 40
ROLE_BUTTON = 43
ROLE_SLIDER = 51
ROLE_APPLICATION = 75
ROLE_ENTRY = 79
STATE_CHECKED = 1 << 4
SECRET = "A11Y_SECRET_901"

bus = dbus.bus.BusConnection(ADDRESS)
registry = bus.get_object("org.a11y.atspi.Registry", REGISTRY_PATH)
accessible = "org.a11y.atspi.Accessible"
properties = "org.freedesktop.DBus.Properties"


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def props(ref):
    obj = bus.get_object(ref[0], ref[1])
    return obj, obj.GetAll(accessible, dbus_interface=properties)


def name_of(ref):
    return str(props(ref)[1]["Name"])


def children(ref):
    obj = bus.get_object(ref[0], ref[1])
    return obj.GetChildren(dbus_interface=accessible)


def interfaces(ref):
    obj = bus.get_object(ref[0], ref[1])
    return {str(value) for value in obj.GetInterfaces(dbus_interface=accessible)}


def role_of(ref):
    obj = bus.get_object(ref[0], ref[1])
    return int(obj.GetRole(dbus_interface=accessible))


def wait_for(predicate, description, timeout=8.0):
    deadline = time.monotonic() + timeout
    last_error = None
    while time.monotonic() < deadline:
        try:
            value = predicate()
            if value:
                return value
        except Exception as error:  # D-Bus objects can disappear between frames.
            last_error = error
        time.sleep(0.1)
    if last_error is not None:
        raise AssertionError(f"{description}: last error: {last_error}")
    raise AssertionError(description)


def app_root():
    for ref in registry.GetChildren(dbus_interface=accessible):
        if name_of(ref) == "a11y_smoke":
            return ref
    return None


def window_root(app_ref):
    app_children = children(app_ref)
    check(len(app_children) == 1, f"application should expose one root, got {len(app_children)}")
    return app_children[0]


def window_nodes(window_ref):
    result = {}
    for ref in children(window_ref):
        result[name_of(ref)] = ref
    return result


def node_by_name(window_ref, node_name):
    return window_nodes(window_ref).get(node_name)


def refresh_app():
    ref = app_root()
    check(ref is not None, "AT-SPI registry did not expose a11y_smoke")
    return ref


app_ref = wait_for(app_root, "AT-SPI registry did not expose a11y_smoke")
check(role_of(app_ref) == ROLE_APPLICATION, "application root has an unexpected AT-SPI role")
check(
    "org.a11y.atspi.Application" in interfaces(app_ref),
    "application root does not expose org.a11y.atspi.Application",
)

window_ref = wait_for(
    lambda: window_root(app_ref),
    "a11y_smoke did not expose its window root",
)
check(role_of(window_ref) == ROLE_FRAME, "window root should map to AT-SPI Frame")

expected_roles = {
    "Clicks: 0": ROLE_LABEL,
    "A11y Smoke Button": ROLE_BUTTON,
    "A11y Smoke Checkbox": 7,  # AtspiRole::CheckBox
    "A11y Smoke Input": ROLE_ENTRY,
    "A11y Smoke Password": ROLE_PASSWORD_TEXT,
    "A11y Smoke Slider": ROLE_SLIDER,
}
nodes = wait_for(
    lambda: window_nodes(window_ref) if len(window_nodes(window_ref)) == 6 else None,
    "window did not expose the expected six accessibility nodes",
)
check(set(nodes) == set(expected_roles), f"unexpected node names: {sorted(nodes)}")
for node_name, expected_role in expected_roles.items():
    actual_role = role_of(nodes[node_name])
    check(
        actual_role == expected_role,
        f"{node_name}: role {actual_role}, expected {expected_role}",
    )
print("[atspi-smoke] tree: application/frame + status, button, checkbox, input, password, slider")

button_ref = node_by_name(window_ref, "A11y Smoke Button")
button, _ = props(button_ref)
actions = button.GetActions(dbus_interface="org.a11y.atspi.Action")
action_names = [str(action[0]) for action in actions]
check("click" in action_names, f"button actions do not contain click: {action_names}")
check(
    bool(button.DoAction(action_names.index("click"), dbus_interface="org.a11y.atspi.Action")),
    "button click action was rejected",
)
wait_for(
    lambda: node_by_name(window_ref, "Clicks: 1") is not None,
    "button click did not update the status label to Clicks: 1",
)
print("[atspi-smoke] button: AT-SPI click updated status to Clicks: 1")

checkbox_ref = node_by_name(window_ref, "A11y Smoke Checkbox")
checkbox, _ = props(checkbox_ref)
state = checkbox.GetState(dbus_interface=accessible)
check(not (int(state[0]) & STATE_CHECKED), "checkbox unexpectedly started checked")
actions = checkbox.GetActions(dbus_interface="org.a11y.atspi.Action")
action_names = [str(action[0]) for action in actions]
check("click" in action_names, f"checkbox actions do not contain click: {action_names}")
check(
    bool(checkbox.DoAction(action_names.index("click"), dbus_interface="org.a11y.atspi.Action")),
    "checkbox click action was rejected",
)


def checkbox_checked():
    ref = node_by_name(window_ref, "A11y Smoke Checkbox")
    if ref is None:
        return False
    obj, _ = props(ref)
    current = obj.GetState(dbus_interface=accessible)
    return bool(int(current[0]) & STATE_CHECKED)


wait_for(checkbox_checked, "checkbox click did not set AT-SPI Checked")
print("[atspi-smoke] checkbox: AT-SPI click toggled Checked false -> true")

input_ref = node_by_name(window_ref, "A11y Smoke Input")
input_obj, _ = props(input_ref)
input_interfaces = interfaces(input_ref)
check("org.a11y.atspi.Text" in input_interfaces, "text input does not expose AT-SPI Text")
check(
    "org.a11y.atspi.EditableText" in input_interfaces,
    "text input does not expose AT-SPI EditableText",
)
value = str(input_obj.GetText(0, -1, dbus_interface="org.a11y.atspi.Text"))
check(value == "hello", f"text input initial value is {value!r}, expected 'hello'")
check(
    bool(input_obj.SetTextContents("world", dbus_interface="org.a11y.atspi.EditableText")),
    "EditableText.SetTextContents was rejected",
)
wait_for(
    lambda: str(
        props(input_ref)[0].GetText(0, -1, dbus_interface="org.a11y.atspi.Text")
    ) == "world",
    "EditableText.SetTextContents did not update the text input to 'world'",
)
print("[atspi-smoke] text input: AT-SPI Text hello; EditableText hello -> world")

password_ref = node_by_name(window_ref, "A11y Smoke Password")
password_interfaces = interfaces(password_ref)
check(
    "org.a11y.atspi.Text" not in password_interfaces,
    "password exposes AT-SPI Text",
)
check(
    "org.a11y.atspi.EditableText" not in password_interfaces,
    "password exposes AT-SPI EditableText",
)


def strings_in(value):
    if isinstance(value, (str, bytes)):
        yield value.decode("utf-8", "replace") if isinstance(value, bytes) else value
        return
    if isinstance(value, dict):
        for key, item in value.items():
            yield from strings_in(key)
            yield from strings_in(item)
        return
    if isinstance(value, (list, tuple, dbus.Array, dbus.Struct)):
        for item in value:
            yield from strings_in(item)


seen = set()


def scan_tree(ref):
    key = (str(ref[0]), str(ref[1]))
    if key in seen:
        return
    seen.add(key)
    obj, node_props = props(ref)
    serialized = "\n".join(strings_in(node_props))
    check(SECRET not in serialized, f"password secret leaked in properties at {ref[1]}")
    node_interfaces = interfaces(ref)
    if "org.a11y.atspi.Text" in node_interfaces:
        text = str(obj.GetText(0, -1, dbus_interface="org.a11y.atspi.Text"))
        check(SECRET not in text, f"password secret leaked through Text at {ref[1]}")
    if "org.a11y.atspi.Value" in node_interfaces:
        value_props = obj.GetAll(
            "org.a11y.atspi.Value", dbus_interface=properties
        )
        check(
            SECRET not in "\n".join(strings_in(value_props)),
            f"password secret leaked through Value at {ref[1]}",
        )
    try:
        attributes = obj.GetAttributes(dbus_interface=accessible)
    except dbus.DBusException:
        attributes = {}
    check(
        SECRET not in "\n".join(strings_in(attributes)),
        f"password secret leaked through attributes at {ref[1]}",
    )
    for child in children(ref):
        scan_tree(child)


scan_tree(app_ref)
print("[atspi-smoke] password: PasswordText, no Text/EditableText, secret absent from AT-SPI tree")

slider_ref = node_by_name(window_ref, "A11y Smoke Slider")
slider, _ = props(slider_ref)
value_props = slider.GetAll(
    "org.a11y.atspi.Value", dbus_interface=properties
)
check(abs(float(value_props["CurrentValue"]) - 0.4) < 1e-6, "slider value is not 0.4")
check(abs(float(value_props["MinimumValue"])) < 1e-6, "slider minimum is not 0.0")
check(abs(float(value_props["MaximumValue"]) - 1.0) < 1e-6, "slider maximum is not 1.0")
check(abs(float(value_props["MinimumIncrement"]) - 0.1) < 1e-5, "slider step is not 0.1")
print("[atspi-smoke] slider: Value 0.4, range 0.0..1.0, increment 0.1")

print("[atspi-smoke] OK: real AT-SPI tree and actions verified")
PY

if [ "$status" -ne 0 ]; then
  echo "[atspi-smoke] application log:" >&2
  cat "$tmp/app.log" >&2 || true
  exit "$status"
fi

exit 0
