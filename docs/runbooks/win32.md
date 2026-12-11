# Win32 / Windows Runbook

本文覆盖 Windows 10/11 x86_64 上的 Y901 开发、运行、测试和证据归档。框架的 Windows
后端是 Win32 + D3D11 + 自研字体链；没有 C/C++ 源码依赖，但默认生成的 exe 使用
Windows 的 VC++ runtime。

## 1. 环境

- Windows 10/11 x86_64。
- Rust **1.92+**，使用仓库根目录的 `rust-toolchain.toml`。
- 构建不需要 Visual Studio 或 Windows SDK；运行默认 exe 的机器需要 VC++ Redistributable。
- PowerShell 7 (`pwsh`) 用于仓库脚本；Windows PowerShell 5.1 也能运行已有脚本，但脚本必须保留 UTF-8 BOM。
- 有 GPU 时默认走 D3D11；无 GPU 或怀疑驱动问题时设置 `Y901_FORCE_SOFT=1` 使用 CPU 光栅器。

检查工具链：

```powershell
rustc --version
cargo --version
pwsh --version
```

## 2. 构建和运行

从仓库根目录运行模板：

```powershell
cargo run --manifest-path templates/y901-app/Cargo.toml
```

运行现有最小示例：

```powershell
cargo run -p y901-shell --example hello_world
cargo run --example hello -p y901
```

强制 CPU 光栅器，便于隔离 D3D 问题：

```powershell
$env:Y901_FORCE_SOFT = '1'
cargo run --manifest-path templates/y901-app/Cargo.toml
```

模板的 `Quit` 按钮会退出 Windows 进程；窗口标题栏关闭按钮走运行时的正常关闭路径。

## 3. 测试和门禁

先做模板自身检查：

```powershell
pwsh -NoProfile -File scripts/check-template.ps1
```

这是完整检查：native host 与 wasm32 都必须通过，退出码为 0。`-SkipWasm` 仅供快速
本地循环，会打印 `TEMPLATE NOT FULLY VERIFIED` 并返回 2，不能作为发布证据。

常用定向测试：

```powershell
cargo check -p y901 --features shaping
cargo test -p y901-backend-win32 --features shaping --lib -- --test-threads=2
cargo test -p y901-backend-win32 --features shaping --test forced_soft_fallback -- --test-threads=2
cargo test -p y901-backend-win32 --test native_popup_win32 -- --include-ignored --test-threads=2
cargo test -p y901-widgets --test shaped_bidi_controls --features shaping -- --test-threads=2
```

`native_popup_win32` 的用例会创建真实 HWND 并操作进程级系统焦点；同一测试二进制内的
窗口用例由文件内串行锁隔离，因此即使测试 harness 使用多个线程也必须保持该 target
全绿。不要移除锁或只跑单个失败过滤器来规避并发问题。

Shaping 控件矩阵（不跑全量）：

```powershell
pwsh -NoProfile -File scripts/gate.ps1 -ShapingOnly -SkipAudit
```

完整发布前门禁：

```powershell
pwsh -NoProfile -File scripts/gate.ps1
```

完整门禁会跑 workspace 测试、inventory、pixel hash、文档和审计；不要把它当成日常快速循环。

### 3.1 原生弹层 A11y smoke（可选，真实窗口/UIA）

默认 headless gate **不运行**真实窗口/UIA 验收。需要在交互式 Windows 桌面上验收
Win32 原生弹层的 UIA 独立根、surface-local bounds、焦点隔离与销毁重建时，显式运行：

```powershell
pwsh -NoProfile -File scripts/a11y-smoke.ps1
# 或通过 gate 的显式开关（默认不运行）：
pwsh -NoProfile -File scripts/gate.ps1 -A11ySmoke
```

前提是 Windows 10/11 交互式桌面会话：`[Environment]::UserInteractive` 为 true，
能打开输入桌面，`UIAutomationCore.dll` 可用，且 UIA 客户端能读到桌面根元素。任一
条件不满足时脚本输出 `SKIP[ENV]: <原因>` 并 exit 0；**SKIP 表示未执行，不是通过**。
真实构建、测试或超时失败时 exit 1；`gate.ps1 -A11ySmoke` 会因此变红。gate 默认只
打印 NOTICE，不改变默认 headless 门禁行为。

脚本逐条串行运行以下 9 条 `#[ignore]` 真实窗口测试（`--test-threads=1 --exact`），
默认总超时 300 秒、单测超时 90 秒，超时会结束整个进程树：

1. `native_popup_window_geometry_input_focus_and_cleanup`：owner / 扩展样式 / 跨客户区点击 / 失焦销毁 / HWND 无残留基线。
2. `native_popup_a11y_independent_root_and_action_roundtrip`：每个原生弹层有独立 UIA 根，弹层子树不复制主窗口节点，UIA Click 经 NodeIdMap 回派到同一次弹出的回调。
3. `native_popup_a11y_mount_failure_keeps_native_surface`：UIA mount 失败时保留原生表面（a11y 不激活并留下有界诊断错误），不拆掉可见弹层。
4. `native_popup_a11y_bounds_are_surface_local`：UIA 子控件矩形等于 popup 客户区屏幕原点加弹层局部坐标，误差不超过 1px。
5. `native_popup_three_layers_z_order_focus_ime_and_incremental_close`：三层原生弹层的 z-order、焦点/IME owner 与逐层关闭。
6. `native_popup_keyboard_focus_and_ime_route_to_owner`：键盘焦点与 IME 只路由到 `focus_owner` 表面。
7. `native_popup_ime_anchor_uses_popup_hwnd_and_defers_until_surface_ready`：IME 候选点使用 popup HWND，表面未就绪时延迟提交。
8. `native_popup_external_destroy_rebuilds_at_most_once_then_falls_back`：外部销毁后最多重建一次，再次失败整栈回退 InWindow。
9. `native_popup_external_destroy_rebuilds_only_the_lost_layer_once`：多层中只重建丢失的那一层，其余层身份保持不变。

证据默认写入 `docs/evidence/a11y-smoke-YYYY-MM-DD.log`；PASS 的最后一行是
`A11Y SMOKE: PASS`，SKIP 的最后一行是 `A11Y SMOKE: SKIP`。带
`-ReleaseEvidence` 的 gate 改用 `target/a11y-smoke-release.log`，避免在干净树
校验后改写受跟踪证据；发布前归档到 `docs/evidence/` 的日志必须来自独立干净树
取证。2026-12-06 本机 9/9 PASS
的运行记录见 [a11y-smoke-2026-12-06.log](../evidence/a11y-smoke-2026-12-06.log)；
`-SelfTestSkip` 只验证 SKIP 分支，不能当作 A11y 证据。

该 smoke 验证的是 UIA 机器树、动作回派与坐标契约，不代表 NVDA/Orca 的人工语音听感；
人工读屏清单见 [A11Y_ACCEPTANCE.md](../A11Y_ACCEPTANCE.md)。

## 4. 日志和证据

| 位置 | 内容 |
|---|---|
| `docs/evidence/` | 可引用的门禁、shaping、像素和平台日志 |
| `docs/evidence/gate-shaping-*.log` | Windows shaping 门禁输出 |
| `target/gate-test.log` | 完整 gate 的 workspace 测试完整输出 |
| `%TEMP%\y901-test-skips.txt` | 测试写出的 SKIP 标记；门禁会统计 |
| `docs/evidence/hash-baseline.txt` | 端到端像素基线相关数据 |

需要归档一次运行时可同时写控制台和文件：

```powershell
& pwsh -NoProfile -File scripts/gate.ps1 -ShapingOnly -SkipAudit 2>&1 |
  Tee-Object -FilePath docs/evidence/gate-shaping-win32-$(Get-Date -Format yyyy-MM-dd).log
```

## 5. 调试快照 / action trace

- 语义树、焦点和控件 value：在 Host、集成测试或调试面板里调用
  `UiTree::snapshot_json()`。它只读，返回当前语义树 JSON（不是像素快照）。
- 脏区、焦点/指针 owner、原生浮层 generation：调用现有
  `UiTree::debug_snapshot_json()`。它面向开发者诊断，schema 不作为业务稳定契约。
- action trace：框架级 trace 默认关闭。在 Host、集成测试或调试面板里调用
  `tree.debug_set_trace_enabled(true)`，复现后读取 `tree.debug_trace_json()`，
  或从 `tree.debug_snapshot_json().actionTrace` 查看；用
  `tree.debug_clear_trace()` 划新时间线，完成后调用
  `debug_set_trace_enabled(false)` 释放缓冲。
- trace 只记录事件类别、目标 id、action 名、结果 flags、命令数量与前后焦点；
  **不记录** Text/Composition 内容、action args、Semantics value/description。
- Web 专用的 `y901_debug_snapshot()` / `y901_debug_clear_trace()` 见
  [Web runbook](web.md)；它们不属于 Win32 入口。
- 进程内后台 `DebugProbe`（`desktop-debug` feature、`native_debug` 示例）不是上面
  的同步 tree snapshot；其生命周期、后台线程约束、privacy 边界与 smoke 见
  [Win32 native debug runbook](win32-debug.md)。

复现问题时先保留 `target/gate-test.log`、`%TEMP%\y901-test-skips.txt` 和相关
`docs/evidence/` 日志，再附最小页面结构或 `snapshot_json()` 输出。

## 6. 常见故障

| 现象 | 原因 | 处理 |
|---|---|---|
| 启动后黑屏/花屏 | D3D11 设备或驱动问题 | 先设 `Y901_FORCE_SOFT=1` 重试，并保留日志判断是设备还是绘制问题 |
| 启动即报找不到 DLL | 目标机器缺 VC++ runtime | 安装最新 VC++ Redistributable，或改用与部署环境匹配的构建配置 |
| 字形方块/缺字 | 主字体或回退字体未覆盖字符 | 检查 `Y901_FONT`、系统字体，先用 `--font=self` 或强制软渲染对照 |
| 点击坐标偏 | DPI、窗口缩放或旧缓存 | 在 100% 与 125%/150% DPI 分别复现，确认客户区尺寸和指针 DPI |
| `E0461` / 类型推断错误 | Windows 与 WSL 共用 `target` 的 host rlib | 给另一侧设置独立 `CARGO_TARGET_DIR`，不要共用宿主 target |
| 门禁里某 target 显示 0 tests | 目标没编译到或命令写错 | 直接用 `cargo test ... --test <name>` 复现，检查 gate 输出和 test inventory |

平台总体状态见 [`docs/PLATFORMS.md`](../PLATFORMS.md)。
