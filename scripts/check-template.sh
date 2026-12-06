#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
manifest="${Y901_TEMPLATE_MANIFEST:-$root/templates/y901-app/Cargo.toml}"
template_root="$(cd "$(dirname "$manifest")" && pwd)"

if [[ ! -f "$manifest" ]]; then
    echo "[template] FAIL: missing $manifest" >&2
    exit 1
fi

host_tag="$(uname -s 2>/dev/null | tr '[:upper:]' '[:lower:]' | tr -cd '[:alnum:]')"
host_tag="${host_tag:-unix}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target/template-y901-app-$host_tag}"
flags=(--locked)
if [[ "${Y901_ONLINE:-${ONLINE:-0}}" == "1" ]]; then
    :
else
    flags+=(--offline)
fi

metadata="$(cargo metadata --manifest-path "$manifest" --no-deps --format-version 1 "${flags[@]}")"
workspace_root="$(printf '%s\n' "$metadata" | sed -n 's/.*"workspace_root":"\([^"]*\)".*/\1/p')"
if [[ -z "$workspace_root" ]]; then
    echo "[template] FAIL: cargo metadata did not report a workspace_root" >&2
    exit 1
fi
if [[ "$(cd "$workspace_root" && pwd)" != "$template_root" ]]; then
    echo "[template] FAIL: template is not its own workspace root" >&2
    exit 1
fi

echo "[template] native host check"
cargo check --manifest-path "$manifest" "${flags[@]}"

wasm_skipped=0
if [[ "${SKIP_WASM:-0}" == "1" ]]; then
    echo "[template] skipped: wasm32 check (SKIP_WASM=1)"
    wasm_skipped=1
else
    if rustup target list --installed | grep -qx 'wasm32-unknown-unknown'; then
        echo "[template] wasm32 check"
        cargo check --manifest-path "$manifest" --target wasm32-unknown-unknown "${flags[@]}"
    else
        echo "[template] FAIL: wasm32-unknown-unknown is not installed" >&2
        echo "[template] run: rustup target add wasm32-unknown-unknown" >&2
        exit 1
    fi
fi

self_test_broken=""
self_test_lock=""

cleanup_self_test() {
    if [[ -n "${self_test_broken:-}" ]]; then
        case "$self_test_broken" in
            "$root"/templates/.check-template-self-test-manifest-*) rm -rf -- "$self_test_broken" ;;
        esac
    fi
    if [[ -n "${self_test_lock:-}" ]]; then
        case "$self_test_lock" in
            "$root"/templates/.check-template-self-test-lock-*) rm -rf -- "$self_test_lock" ;;
        esac
    fi
}

run_self_test() {
    local templates_root="$root/templates"
    local suffix="$$"
    local broken_case="$templates_root/.check-template-self-test-manifest-$suffix"
    local lock_case="$templates_root/.check-template-self-test-lock-$suffix"
    local script_path="$root/scripts/check-template.sh"

    self_test_broken="$broken_case"
    self_test_lock="$lock_case"
    trap cleanup_self_test EXIT

    for case_dir in "$broken_case" "$lock_case"; do
        mkdir -p "$case_dir"
        cp "$template_root/Cargo.toml" "$case_dir/Cargo.toml"
        cp "$template_root/Cargo.lock" "$case_dir/Cargo.lock"
        cp -R "$template_root/src" "$case_dir/src"
    done

    printf '\ninvalid = [\n' >> "$broken_case/Cargo.toml"
    rm -f "$lock_case/Cargo.lock"

    local status=0
    Y901_TEMPLATE_MANIFEST="$broken_case/Cargo.toml" \
        SKIP_WASM=1 SELF_TEST=0 bash "$script_path" >/dev/null 2>&1 || status=$?
    if [[ $status -eq 0 ]]; then
        echo "[template] FAIL: self-test broken-manifest unexpectedly passed" >&2
        return 1
    fi
    if [[ $status -eq 2 ]]; then
        echo "[template] FAIL: self-test broken-manifest only reached the host-only skip status; the negative case was not exercised" >&2
        return 1
    fi
    echo "[template] self-test: broken-manifest failed as expected"

    status=0
    Y901_TEMPLATE_MANIFEST="$lock_case/Cargo.toml" \
        SKIP_WASM=1 SELF_TEST=0 bash "$script_path" >/dev/null 2>&1 || status=$?
    if [[ $status -eq 0 ]]; then
        echo "[template] FAIL: self-test missing-lock unexpectedly passed" >&2
        return 1
    fi
    if [[ $status -eq 2 ]]; then
        echo "[template] FAIL: self-test missing-lock only reached the host-only skip status; the negative case was not exercised" >&2
        return 1
    fi
    echo "[template] self-test: missing-lock failed as expected"
}

if [[ "${SELF_TEST:-0}" == "1" ]]; then
    run_self_test
fi

if [[ $wasm_skipped -eq 1 ]]; then
    echo "[template] TEMPLATE NOT FULLY VERIFIED: native host check passed, wasm32 check skipped (SKIP_WASM=1)." >&2
    echo "[template] exit 2: rerun without SKIP_WASM=1 for the full native + wasm check." >&2
    exit 2
fi

echo "[template] OK"
