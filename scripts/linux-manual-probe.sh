#!/bin/bash
# Linux 真机探针（L1）：采集图形栈/显示配置 + 启动 demo + 截图。
#
# 为什么需要它：linux-verify.sh 证明的是"Xvfb 下能编、能跑"，不是"真桌面能跑"。
# 真机差异主要在窗口管理器、驱动、显示器与输入法；先把现场事实采集下来，人工走查
# 才有可对比的基线，而不是"打开看看没崩"。
#
# 用法：
#   bash scripts/linux-manual-probe.sh --label intel-xorg
#   bash scripts/linux-manual-probe.sh --label xwayland --duration 8
#   bash scripts/linux-manual-probe.sh --xvfb --label smoke   # 无桌面时自检脚本
#   CARGO_FLAGS=--offline bash scripts/linux-manual-probe.sh --label nvidia
#
# 产物：artifacts/linux/<label>-<时间>/{summary.log,*.txt,screenshot.png}
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LABEL="manual"
OUT=""
DURATION=6
XVFB=0

while [ "$#" -gt 0 ]; do
    case "$1" in
        --label) LABEL="${2:-manual}"; shift 2 ;;
        --out) OUT="${2:-}"; shift 2 ;;
        --duration) DURATION="${2:-6}"; shift 2 ;;
        --xvfb) XVFB=1; shift ;;
        -h|--help)
            sed -n '2,20p' "$0"
            exit 0
            ;;
        *)
            echo "未知参数：$1（--help 查看用法）" >&2
            exit 2
            ;;
    esac
done

# 无桌面时也能自检脚本本身：用 xvfb-run 重新执行一次。
if [ "$XVFB" = "1" ] && [ "${Y901_XVFB_WRAPPED:-0}" != "1" ]; then
    if ! command -v xvfb-run >/dev/null 2>&1; then
        echo "缺少 xvfb-run；请安装 xvfb，或在真实桌面运行" >&2
        exit 1
    fi
    export Y901_XVFB_WRAPPED=1
    export Y901_PROBE_LABEL="$LABEL"
    exec xvfb-run -a -s "-screen 0 1280x800x24" "$0" \
        --label "$LABEL" --duration "$DURATION" ${OUT:+--out "$OUT"}
fi

if [ -z "${DISPLAY:-}" ]; then
    echo "DISPLAY 为空：这是真实桌面探针；无桌面请加 --xvfb" >&2
    exit 1
fi

STAMP="$(date +%Y%m%d-%H%M%S)"
if [ -z "$OUT" ]; then
    OUT="$ROOT/artifacts/linux/${LABEL}-${STAMP}"
fi
mkdir -p "$OUT"

# 同时写屏幕与文件；`tee` 失败不能让探针静默继续。
exec > >(tee "$OUT/summary.log") 2>&1
echo "== Y901 Linux manual probe =="
echo "label=$LABEL"
echo "out=$OUT"
echo "time=$(date -Is)"
echo "display=$DISPLAY"
echo "session=${XDG_SESSION_TYPE:-unknown}"
echo "desktop=${XDG_CURRENT_DESKTOP:-unknown}"
echo "wm=${XDG_SESSION_DESKTOP:-unknown}"

{
    echo "=== uname ==="
    uname -a
    echo
    echo "=== os-release ==="
    cat /etc/os-release 2>/dev/null || true
    echo
    echo "=== env ==="
    env | sort | grep -E '^(DISPLAY|WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|GDK_BACKEND|QT_QPA_PLATFORM|XMODIFIERS|GTK_IM_MODULE|QT_IM_MODULE)=' || true
} >"$OUT/system.txt" 2>&1

capture() {
    local name="$1"
    shift
    echo "== $name =="
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "[missing] $1" | tee "$OUT/${name}.txt"
        return 0
    fi
    "$@" >"$OUT/${name}.txt" 2>&1
    local code=$?
    echo "exit=$code -> ${name}.txt"
    return 0
}

capture xdpyinfo xdpyinfo
capture xrandr_verbose xrandr --verbose
capture xrandr_monitors xrandr --listmonitors
capture glxinfo glxinfo -B
capture vulkaninfo vulkaninfo --summary

echo "== build demo =="
# 示例在 shell 包里叫 `shell_hello`（`examples/hello.rs`）。
# shellcheck disable=SC2086
if ! (cd "$ROOT" && cargo build -p y901-shell --example shell_hello ${CARGO_FLAGS:-}); then
    echo "[FAIL] cargo build 失败；没有 demo 可启动" | tee "$OUT/demo.txt"
    exit 1
fi

DEMO="$ROOT/target/debug/examples/shell_hello"
if [ ! -x "$DEMO" ]; then
    echo "[FAIL] 找不到 $DEMO" | tee "$OUT/demo.txt"
    exit 1
fi

echo "== launch demo =="
"$DEMO" >"$OUT/demo.txt" 2>&1 &
APP_PID=$!
sleep "$DURATION"

shot=""
if command -v maim >/dev/null 2>&1; then
    maim -u "$OUT/screenshot.png" >/dev/null 2>&1 && shot="maim"
elif command -v scrot >/dev/null 2>&1; then
    scrot "$OUT/screenshot.png" >/dev/null 2>&1 && shot="scrot"
elif command -v gnome-screenshot >/dev/null 2>&1; then
    gnome-screenshot -f "$OUT/screenshot.png" >/dev/null 2>&1 && shot="gnome-screenshot"
elif command -v import >/dev/null 2>&1; then
    import -window root "$OUT/screenshot.png" >/dev/null 2>&1 && shot="imagemagick-import"
elif command -v xwd >/dev/null 2>&1 && command -v convert >/dev/null 2>&1; then
    xwd -root -silent | convert xwd:- "$OUT/screenshot.png" >/dev/null 2>&1 && shot="xwd+convert"
fi

kill "$APP_PID" >/dev/null 2>&1 || true
wait "$APP_PID" >/dev/null 2>&1 || true

{
    echo "demo_pid=$APP_PID"
    echo "screenshot=${shot:-MISSING}"
    echo "screenshot_file=$OUT/screenshot.png"
    echo "duration_s=$DURATION"
} >"$OUT/demo-status.txt"

if [ -n "$shot" ] && [ -s "$OUT/screenshot.png" ]; then
    echo "[OK] 截图：$OUT/screenshot.png（$shot）"
else
    echo "[WARN] 没有截图工具；安装 maim / scrot / imagemagick 后重跑" | tee -a "$OUT/demo-status.txt"
fi

cat <<'CHECKLIST' | tee "$OUT/checklist.txt"

人工检查：
[ ] 窗口能打开，标题/控件清晰，没有整块黑屏或花屏
[ ] 拖拽窗口跨显示器，焦点/点击坐标不漂移
[ ] HiDPI 2x 下文字不发虚，1px 分隔线不是 2px
[ ] 从 Nautilus/Thunar 拖一个文件进窗口，状态行/列表出现该文件名
[ ] Ctrl+C/V 与 xclip/终端双向互拷（含中文）
[ ] 中文输入法（IBus/fcitx5）组字、候选窗位置、提交与 Backspace 正常
[ ] 开 Orca 走 A11Y_ACCEPTANCE.md 的 Linux 手工清单

失败项请把现象 + summary.log + 截图一起归档。
CHECKLIST

echo "== done =="
echo "artifacts=$OUT"
