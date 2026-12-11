#!/bin/bash
# Linux 侧验收（交付前必跑）：x11 编译/协议/真窗口 + 跨平台 crate 的字体敏感用例。
#
# 为什么需要脚本而不是几条命令：Windows 的 cargo test 不会编译 #[cfg(unix)] 代码，
# 而 cargo check --all-targets 又不链接、不跑运行时。Linux 是唯一能同时覆盖两者的探针。
#
# 用法：
#   scripts/linux-verify.sh            # 需要网络（cargo 解析整个 workspace）
#   CARGO_FLAGS=--offline scripts/linux-verify.sh   # 依赖已缓存时
#   SKIP_SLOW=1 scripts/linux-verify.sh             # 跳过 ui/widgets 全量（只跑 x11 专项）
#   ALLOW_TEST_SKIP=1 scripts/linux-verify.sh       # 仅本地排查：允许 SKIP 标记
#
# 退出码：0 = 全部通过；1 = 有失败（会逐项打印 EXIT_*）；
#         2 = 有失败或降级（INCOMPLETE；不能当作发布通过）。
set -u

cd "$(dirname "$0")/.." || exit 1
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi

# WSL 的 Mesa D3D12 驱动在 EGL 退出阶段会让测试线程的 TLS 析构 SIGSEGV，
# 看起来像 X11 后端崩溃（实测 real_window 的 direct_render_tree 用例）。
# 默认改用 llvmpipe；调用方显式设置 LIBGL_ALWAYS_SOFTWARE 时尊重其选择。
if [ -z "${LIBGL_ALWAYS_SOFTWARE+x}" ] && grep -qi microsoft /proc/version 2>/dev/null; then
    export LIBGL_ALWAYS_SOFTWARE=1
    echo "LIBGL_ALWAYS_SOFTWARE=1 (WSL 默认；显式设置可覆盖)"
fi

# Bind the evidence to the checkout that produced it. These lines are part of
# the release-readiness contract: a log without HEAD/WORKTREE_DIRTY is not
# evidence for the current tree.
EVIDENCE_HEAD=$(git rev-parse HEAD 2>/dev/null || echo unknown)
EVIDENCE_DIRTY=$(git status --porcelain 2>/dev/null | wc -l | tr -d '[:space:]')
echo "HEAD=$EVIDENCE_HEAD"
echo "WORKTREE_DIRTY=$EVIDENCE_DIRTY"

# **平台隔离 Cargo 产物**：Windows 与 WSL 共用同一个工作区时，默认
# `target/debug` 会同时写入两套 host rlib；之后 Windows cargo 会报
# E0461（找不到期望 target triple 的 crate）或连带出现类型推断错误。
# 这里默认把 Linux 产物放到 `target/linux`；调用方仍可显式覆盖。
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/linux}"

SKIP_X11_FILE="target/skip-count.txt"
SKIP_TEMP_FILE="/tmp/y901-test-skips.txt"
rm -f "$SKIP_X11_FILE" "$SKIP_TEMP_FILE"

CARGO_FLAGS="${CARGO_FLAGS:-}"
# 把"是否离线"传给 Rust 测试里自己调 cargo 的地方（`no_c_deps` 守卫会跑
# `cargo tree --target all`：离线时若本机没缓存全平台 crate 就会失败）。
# 约定与 PowerShell 脚本一致：有 --offline 才算离线，否则联网。
case "$CARGO_FLAGS" in
    *--offline*) : ;;
    *) export Y901_ONLINE=1 ;;
esac
# 验证期间不允许 cargo 重写 Cargo.lock；否则测试前记录的 dirty=0 会和
# 最终树不一致，Linux 证据就会绑定到错误的输入状态。
case " $CARGO_FLAGS " in
    *" --locked "*) : ;;
    *) CARGO_FLAGS="$CARGO_FLAGS --locked" ;;
esac
SLOW="${SKIP_SLOW:-0}"
FAILED=0
DEGRADED=0
declare -a RESULTS=()

classify_outcome() {
    if [ "$FAILED" -ne 0 ]; then
        echo "LINUX VERIFY: FAILED"
        return 1
    fi
    if [ "$DEGRADED" -ne 0 ]; then
        echo "LINUX VERIFY: INCOMPLETE（存在 SKIP_SLOW/SKIP_FULL/ALLOW_TEST_SKIP 降级）"
        return 2
    fi
    echo "LINUX VERIFY: OK"
    return 0
}

if [ "${1:-}" = "--self-test" ]; then
    self_failed=0
    check_outcome() {
        local failed="$1"
        local degraded="$2"
        local want_code="$3"
        local want_text="$4"
        FAILED="$failed"
        DEGRADED="$degraded"
        local out
        out=$(classify_outcome)
        local code=$?
        if [ "$code" -ne "$want_code" ] || [ "$out" != "$want_text" ]; then
            echo "[linux-verify] self-test FAIL: failed=$failed degraded=$degraded code=$code out=$out"
            self_failed=1
        fi
    }
    check_outcome 0 0 0 "LINUX VERIFY: OK"
    check_outcome 1 0 1 "LINUX VERIFY: FAILED"
    check_outcome 0 1 2 "LINUX VERIFY: INCOMPLETE（存在 SKIP_SLOW/SKIP_FULL/ALLOW_TEST_SKIP 降级）"
    if [ "$self_failed" -eq 0 ]; then
        echo "[linux-verify] self-test ok: 3 outcome cases"
    fi
    exit "$self_failed"
fi

if [ "$SLOW" = "1" ]; then
    echo "[linux-verify] WARN: SKIP_SLOW=1：跳过 ui/widgets 全量（结果不是发布级）"
    DEGRADED=1
fi

# 提前验证 marker 路径可写。测试自己写 marker 失败时不能悄悄退化成“0 skip”。
for marker in "$SKIP_X11_FILE" "$SKIP_TEMP_FILE"; do
    mkdir -p "$(dirname "$marker")" 2>/dev/null || {
        echo "[linux-verify] FAIL: cannot create skip marker directory for $marker"
        FAILED=1
    }
    if ! printf '' >"$marker" 2>/dev/null; then
        echo "[linux-verify] FAIL: skip marker is not writable: $marker"
        FAILED=1
    fi
done
rm -f "$SKIP_X11_FILE" "$SKIP_TEMP_FILE"

run() {
    local name="$1"; shift
    echo
    echo "=== $name ==="
    echo "\$ $*"
    "$@" 2>&1 | tail -n 20
    local code="${PIPESTATUS[0]}"
    echo "EXIT_$name=$code"
    RESULTS+=("$name=$code")
    if [ "$code" -ne 0 ]; then FAILED=1; fi
}

count_skip_lines() {
    if [ -f "$1" ]; then
        awk 'END { print NR }' "$1"
    else
        echo 0
    fi
}

# 1) x11 后端：编译所有 target（含测试、example）
run CHECK_X11 cargo check -p y901-backend-x11 --all-targets $CARGO_FLAGS
run CHECK_X11_SHAPING cargo check -p y901-backend-x11 --features shaping --all-targets $CARGO_FLAGS

# 2) x11 协议 golden（无 X 服务器也能跑）
run GOLDEN cargo test -p y901-backend-x11 --test golden $CARGO_FLAGS

# 3) x11 真窗口：必须 Xvfb（Xvfb 对光标形状返回 BadFont，属已知限制）
if command -v xvfb-run >/dev/null 2>&1; then
    run REAL_WINDOW xvfb-run -a -s "-screen 0 1280x800x24" \
        cargo test -p y901-backend-x11 --test real_window $CARGO_FLAGS
    # 真实会话建窗/关闭的宿主只有标了 #[ignore] 才会稳定跑；不能只把它放在
    # 手工 Openbox 脚本里，否则 CI 会一直漏掉 Abort、close veto 汇总与
    # 20 轮窗口生命周期这些只在真实 X server 上成立的回归。
    run SESSION_IGNORED xvfb-run -a -s "-screen 0 1280x800x24" \
        cargo test -p y901-backend-x11 --test session_runtime $CARGO_FLAGS -- \
        --include-ignored --test-threads=1
    # 真实 X11 窗口 + SoftBackend shaped 文本：不能只测 render 层的纯函数。
    run SHAPED_X11 xvfb-run -a -s "-screen 0 1280x800x24" \
        cargo test -p y901-backend-x11 --features shaping --test shaped_x11 $CARGO_FLAGS
    # 控件层 shaped 光标/折行：TextInput、TextArea、Label 必须一起过，
    # 否则“X11 能画”仍然可能对应“点击/折行用错宽度”。text_m1_matrix 还验证
    # Thai / emoji ZWJ / CJK 的真实字体回退；缺字体时必须红，不能依赖
    # workspace 默认轮把 feature-gated 目标跑成 0 tests。
    run SHAPED_WIDGETS cargo test -p y901-shell --features shaping \
        --test shaped_text_input --test shaped_text_area --test shaped_text_label \
        --test text_m1_matrix $CARGO_FLAGS
else
    echo "[linux-verify] WARN: 没有 xvfb-run，跳过 real_window（结果不能算通过）"
    RESULTS+=("REAL_WINDOW=SKIP")
    RESULTS+=("SESSION_IGNORED=SKIP")
    RESULTS+=("SHAPED_X11=SKIP")
    FAILED=1
fi

# 3c) clippy（Linux target）：Windows 门禁的 clippy 只 lint 宿主 target，
#     `#[cfg(unix)]` 代码在那边**根本不参与编译**，因此可以带着 lint 债长期存在。
#     v0.2.3 实测就积了 6 条（redundant_guards / needless_return / never_loop /
#     manual_div_ceil / manual_contains / double_ended_iterator_last），已全部修掉。
run CLIPPY_X11 cargo clippy -p y901-backend-x11 --all-targets $CARGO_FLAGS -- -D warnings
run CLIPPY_X11_SHAPING cargo clippy -p y901-backend-x11 --features shaping --all-targets $CARGO_FLAGS -- -D warnings

# 4) Soft 描边：曾长期不在 Linux 验收范围内（STATUS.md 已记录该缺口）
run STROKE cargo test -p y901-render --test stroke_round_aa $CARGO_FLAGS

# 5) SGR 反色：按"格内背景众数"断言，不依赖具体字体的字形覆盖范围
run SGR_REVERSE cargo test -p y901-extras --test sgr_reverse $CARGO_FLAGS

# 5b) **AT-SPI 无障碍桥**：`--features a11y` 才会编译 `accesskit_unix` + D-Bus 代码。
#
# 为什么必须单独一步：这条路径此前**从未在验收脚本里构建过** —— 它只在 feature 后，
# 而 Windows 的 `cargo test` 连 `#[cfg(unix)]` 都不看。于是"接好了但没人编译"，
# 属于最容易烂掉的一类（2026-11-29 补上）。Xvfb 不需要 D-Bus 会话即可编译与跑单测；
# **真实 Orca 播报**仍需人工（见 docs/A11Y_ACCEPTANCE.md）。
run A11Y_ATSPI cargo test -p y901-a11y --features unix-atspi $CARGO_FLAGS
run CHECK_X11_A11Y cargo check -p y901-backend-x11 --features a11y --all-targets $CARGO_FLAGS

# 5c) **Linux 宿主下 clippy 整个 workspace**（不只是 x11 crate）。
#
# 为什么加这一步：`CLIPPY_X11` 只 lint `y901-backend-x11`，但 `#[cfg(unix)]` 代码
# 散落在别的 crate 里（PTY、字体路径、DPI 探测…）。Windows 的 clippy 根本不编译那些分支，
# 所以它们的 lint 债可以长期潜伏 —— 0.7.0 的字段私有化就是在 Linux 上才暴露了
# x11 的 11 处 `E0616` 和 2 处 `needless_borrow`。
# 实测（2026-11-30）：整 workspace 在 Linux 宿主下 clippy 干净，成本约 20s。
run CLIPPY_WORKSPACE_LINUX cargo clippy --workspace --all-targets $CARGO_FLAGS -- -D warnings

# 6) 跨平台 crate 全量（可选；覆盖本次改动涉及的 ui/widgets 逻辑）
if [ "$SLOW" != "1" ]; then
    run UI_WIDGETS cargo test -p y901-ui -p y901-widgets $CARGO_FLAGS
fi

# 7) 全量 workspace（默认跑；SKIP_FULL=1 可跳过）
#
# 为什么把结果写回仓库：Linux 的计数是**独立数据源**（`docs/evidence/linux-numbers.txt`），
# Windows 的 `sync-doc-numbers.ps1 -Check` 用它校验文档里的 Linux 行。
# 不写回去，Linux 的数字就只能靠人肉比对日志。
if [ "${SKIP_FULL:-0}" != "1" ]; then
    FULL_LOG=/tmp/y901-linux-full.log
    echo
    echo "=== FULL_WORKSPACE ==="
    echo "\$ xvfb-run -a cargo test --workspace --no-fail-fast $CARGO_FLAGS"
    xvfb-run -a -s "-screen 0 1280x800x24" \
        cargo test --workspace --no-fail-fast $CARGO_FLAGS >"$FULL_LOG" 2>&1
    FULL_CODE=$?
    tail -n 20 "$FULL_LOG"
    echo "EXIT_FULL_WORKSPACE=$FULL_CODE"
    RESULTS+=("FULL_WORKSPACE=$FULL_CODE")
    if [ "$FULL_CODE" -ne 0 ]; then
        FAILED=1
        grep -E '^test .* FAILED|test result: FAILED' "$FULL_LOG" | head -n 20 || true
    else
        PASSED=$(grep 'test result:' "$FULL_LOG" | sed -n 's/.* \([0-9]\+\) passed;.*/\1/p' | awk '{s+=$1} END{print s+0}')
        IGNORED=$(grep 'test result:' "$FULL_LOG" | sed -n 's/.* \([0-9]\+\) ignored;.*/\1/p' | awk '{s+=$1} END{print s+0}')
        TARGETS=$(grep -c 'test result:' "$FULL_LOG")
        if [ "$TARGETS" -le 0 ] || [ "$PASSED" -le 0 ]; then
            echo "[linux-verify] FAIL: FULL_WORKSPACE produced no observable test results (passed=$PASSED targets=$TARGETS)"
            FAILED=1
        else
        POST_DIRTY=$(git status --porcelain 2>/dev/null | wc -l | tr -d '[:space:]')
        if [ "$POST_DIRTY" != "$EVIDENCE_DIRTY" ]; then
            echo "[linux-verify] FAIL: verification changed the worktree (before=$EVIDENCE_DIRTY after=$POST_DIRTY); refusing to write release evidence"
            FAILED=1
        else
        NUMBERS=docs/evidence/linux-numbers.txt
        mkdir -p "$(dirname "$NUMBERS")"
        {
            echo "# Linux 侧计数（由 scripts/linux-verify.sh 在 Linux 上生成，Windows 的 sync 只读不写）"
            echo "#"
            echo "# 为什么单独一个文件：numbers.txt 是 Windows 门禁口径，而 Linux 的计数只能在"
            echo "# Linux 上跑出来。两者分开存，sync-doc-numbers.ps1 -Check 才能分别校验"
            echo "# \"Windows 行\"与\"Linux 行\"，而不是把 Linux 行整行豁免（那会让它的漂移不可见）。"
            echo "#"
            echo "# 生成：在 Linux 上 bash scripts/linux-verify.sh（默认会跑全量 workspace 测试）"
            echo "# 会把结果写回仓库里的这个文件，随后把文件带回 Windows 提交。"
            echo "# 发布证据必须带当前 HEAD 且 WORKTREE_DIRTY=0；旧文件只作非发布参考。"
            echo "HEAD=$EVIDENCE_HEAD"
            echo "WORKTREE_DIRTY=$EVIDENCE_DIRTY"
            echo "passed=$PASSED"
            echo "ignored=$IGNORED"
            echo "targets=$TARGETS"
        } >"$NUMBERS"
        echo "[linux-verify] wrote $NUMBERS (passed=$PASSED ignored=$IGNORED targets=$TARGETS)"
        echo "[linux-verify] REMINDER: copy this file back to the Windows checkout and commit it."
        fi
        fi
    fi
else
    echo "[linux-verify] WARN: SKIP_FULL=1：没有跑全量 workspace（结果不是发布级）"
    DEGRADED=1
fi

X11_SKIPS=$(count_skip_lines "$SKIP_X11_FILE")
TEMP_SKIPS=$(count_skip_lines "$SKIP_TEMP_FILE")
SKIP_COUNT=$((X11_SKIPS + TEMP_SKIPS))
echo "SKIP_COUNT=$SKIP_COUNT"
echo "[linux-verify] skip breakdown: x11=$X11_SKIPS temp=$TEMP_SKIPS"
if [ "$SKIP_COUNT" -gt 0 ]; then
    if [ "${ALLOW_TEST_SKIP:-0}" = "1" ]; then
        echo "[linux-verify] WARN: $SKIP_COUNT skip(s) allowed by ALLOW_TEST_SKIP=1"
        DEGRADED=1
    else
        echo "[linux-verify] FAIL: $SKIP_COUNT test(s) skipped; set ALLOW_TEST_SKIP=1 only for local debugging"
        FAILED=1
    fi
fi

echo
echo "=== 汇总 ==="
for r in "${RESULTS[@]}"; do echo "$r"; done
classify_outcome
exit $?
