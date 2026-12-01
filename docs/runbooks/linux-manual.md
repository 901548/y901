# Linux 真机验收 Runbook

> 机器验收（WSL + Xvfb）见 [`scripts/linux-verify.sh`](../../scripts/linux-verify.sh)；
> 本文只覆盖**真 Linux 桌面**才能证明的部分。

## 1. 一条命令采集现场

```bash
bash scripts/linux-manual-probe.sh --label intel-xorg
bash scripts/linux-manual-probe.sh --label nvidia-prime --duration 8
bash scripts/linux-manual-probe.sh --label xwayland
```

产物在 `artifacts/linux/<label>-<时间>/`：

| 文件 | 内容 |
|---|---|
| `summary.log` | 探针全过程 |
| `system.txt` | 内核、发行版、桌面会话、输入法环境变量 |
| `xdpyinfo.txt` / `xrandr_verbose.txt` / `xrandr_monitors.txt` | X 服务器与显示器 |
| `glxinfo.txt` / `vulkaninfo.txt` | 图形驱动栈 |
| `demo.txt` | demo 进程输出 |
| `screenshot.png` | 真实窗口截图（需要 maim/scrot/imagemagick） |
| `checklist.txt` | 人工检查项 |

没有桌面时只能自检脚本：

```bash
bash scripts/linux-manual-probe.sh --xvfb --label smoke
```

`--xvfb` 的结果**不能**算真机验收。

## 2. 三档环境矩阵

| 环境 | 重点 | 记录 |
|---|---|---|
| Intel/AMD 集显 + Xorg | 基础渲染、X11 拖放、HiDPI | 截图 + `summary.log` |
| NVIDIA + PRIME | 混合显卡下的窗口/尺寸/呈现 | 同上 + `glxinfo -B` |
| GNOME/KDE + Wayland（XWayland） | XWayland 下的 X11 事件、输入法、坐标 | 同上 + `XDG_SESSION_TYPE=wayland` |

每档至少连续操作 30 分钟；崩溃/花屏/坐标漂移都按失败记录。

## 3. 必验项

- 窗口打开与首帧：无整块黑屏、无花屏、标题正确。
- 跨显示器拖拽：焦点、命中、DPI 不漂移。
- HiDPI 2x：文字清晰，1px 线不糊成 2px。
- XDND：从 Nautilus/Thunar 拖入文件，状态/列表出现真实路径。
- 剪贴板：与 `xclip`、终端双向互拷，中文与换行不丢。
- IME：IBus 与 fcitx5 各一次；组字、候选窗位置、提交、Backspace。
- 无障碍：Orca 按 [`docs/A11Y_ACCEPTANCE.md`](../A11Y_ACCEPTANCE.md) 的 Linux 清单。

## 4. 常见假失败

| 现象 | 原因 | 处理 |
|---|---|---|
| `CreateWindow BadValue` / 连接不稳 | 用了 WSLg 的 `DISPLAY=:0` | 真机用真实会话；机器验收用 `xvfb-run -a` |
| 光标创建报 `BadFont` | Xvfb 没有 cursor 字体 | 已知限制，使用默认箭头 |
| 拖放没有文件 | 文件管理器走 Wayland 原生拖放 | 在 Xorg 会话重试，或确认 XWayland 的 XDND 桥 |
| 截图空白 | 合成器/权限拦截 | 用 `maim`/`scrot`/`gnome-screenshot` 手动补图 |
