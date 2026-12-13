# Y901 0.14.0 发布执行计划（已完成）

> 状态：**已于 2026-12-14 执行完成**。`v0.14.0` tag、crates.io 12/12、
> docs.rs 12/12、独立 consumer 与 GitHub Release 均已回验；物理多显示器、
> Narrator/Orca/VoiceOver 与真实 macOS 人工检查仍按
> [ACCEPTANCE.md](ACCEPTANCE.md) 记为 **NOT RUN**。
>
> 相关文档：[PLAN_0.14.0.md](PLAN_0.14.0.md)、
> [ACCEPTANCE.md](ACCEPTANCE.md)、[CRATES_IO.md](CRATES_IO.md)、
> [A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md)、
> [web-manual-acceptance.md](runbooks/web-manual-acceptance.md)、
> [linux-manual.md](runbooks/linux-manual.md)。

## 1. 规划时的真实基线

下表是规划时快照，不是发布证据；发布证据只认 `HEAD` 绑定、工作树干净、
由发布脚本复核过的文件。

| 项 | 当前值 |
|---|---|
| 版本 / MSRV | `0.14.0` / Rust `1.92` |
| 远端 `main` | `3039758`（`fix(widgets): follow visual caret order across bidi runs`） |
| 本地 tag | annotated `v0.14.0` 指向旧提交 `f19b1cf`，比 HEAD 少一个提交；远端没有该 tag |
| 工作树 | 63 个已跟踪修改 + 8 个未跟踪文件，约 `+10351 / -709`，不能作为发布树 |
| 测试快照 | 完整 workspace 默认 **2797 passed / 0 failed / 101 ignored / 271 targets**；inventory **233 binaries / 2888 tests**；该结果绑定脏工作树，不能作发布证据 |
| Windows 硬件 | 本机有 NVIDIA RTX 4060 Laptop GPU，必须跑不带 `-SkipGpu` 的严格 gate；CI runner 的 GPU skip 不是发布证据 |
| Windows CI | `3039758` 的 `CI` 运行成功 |
| Safari CI | `3039758` 的 `Safari Web` 运行成功；artifact 名为 `safari-web-evidence`，但尚未下载并纳入 readiness |
| 定时 Perf gate | run `49007442046` 失败；根因是 `Tee-Object -FilePath target/perf-gate.log` 在 `target/` 不存在时先打开文件，不是性能退化 |
| 严格 Web smoke | 当前候选真实 Chrome 末行 `WEB SMOKE: PASS`；仍需在最终候选 A 上重跑并绑定证据 |
| 现有证据绑定 | `numbers.txt` 绑定 `8f064ce`，`linux-numbers.txt` 绑定 `7bc7b73`，NVDA 绑定 `abed4d8`，Win32 IME 绑定 `57f9bcd`；均早于当前 HEAD，必须在最终候选 A 上重取 |
| 发布状态 | crates.io / GitHub Release 最新仍是 `0.13.1`；`v0.14.0` 未推送、未发布 |

当前结论：0.14 的功能面已经接近完成，真正的工作量集中在
**工作树冻结、干净树证据重取、真机/跨浏览器验收、发布工程执行**四件事上。

## 2. “可发布”的定义

### 2.1 必须同时满足的硬门禁

| 编号 | 门禁 | 通过条件 | 证据 |
|---|---|---|---|
| G1 | 代码冻结 | 候选 A 工作树干净；`git status --short` 无输出；本地/远端一致 | `git status`、候选提交 |
| G2 | Windows 严格门禁 | `gate.ps1` 输出 `GATE OK`，且没有 `SKIP GPU`；GPU 用例真实执行 | `docs/evidence/gate-*.log` |
| G3 | Linux 门禁 | `LINUX VERIFY: OK`，16/16 步 `EXIT_0`，`SKIP_COUNT=0`，绑定当前代码 | `docs/evidence/cross-platform/linux-verify-*.log`、`linux-numbers.txt` |
| G4 | Web 门禁 | 严格 Chrome smoke `WEB SMOKE: PASS`；Web perf `overall: PASS (enforce=True)`；Workbench release smoke PASS；跨浏览器矩阵 `releasePass=true`、无未解释 SKIP | Web smoke / perf / cross-browser / Workbench 日志 |
| G5 | 真机矩阵 | Win32 IME、NVDA、Safari/macOS、真实 OS IME、物理多显示器、完整桌面 WM、Narrator/Orca 按第 6 节登记；`NOT RUN` 不能写成 PASS | 对应日志、JSON、PNG、WAV |
| G6 | 打包与依赖 | `check-packaging.ps1` 12/12；`cargo deny check` 在线通过；`cargo semver-checks` 通过；consumer smoke 通过 | packaging / deny / semver / consumer 日志 |
| G7 | 发布就绪 | `check-release-readiness.ps1 -Online -RequireReady -PrePublish` 退出码 0，无 FAIL/BLOCKED | `release-readiness-*.log` |
| G8 | 发布与回验 | 12/12 crate 上传且未 yank；docs.rs 12/12；独立 consumer 从 registry 编译；GitHub Release 与 tag 可访问 | publish / crates.io / docs.rs / consumer / GitHub Release 日志 |

### 2.2 “机器门禁通过”不等于“完整版验收完成”

`check-release-readiness.ps1` 是发布必要条件，但它不会替项目判断所有人工承诺。
完整版还必须完成 [web-manual-acceptance.md](runbooks/web-manual-acceptance.md)
与 [A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md) 中标记为 release-required 的行。

如果某个真机项无法取得环境，只有两种合法处理：

1. 继续保留 `NOT RUN`，不发布，直到环境可用；
2. 由维护者明确决定把该项降级为 0.15 的已知边界，并同步修改发布说明与平台
   承诺。**不得**把虚拟显示、WSLg、WebKit MiniBrowser、合成 CDP 组字或
   CI 的 GPU skip 写成真机通过。

### 2.3 不允许的“通过”方式

- 不允许在脏工作树上生成或接受发布证据；
- 不允许用旧 HEAD 的 `numbers.txt` / Linux / NVDA / IME / Safari 证据补当前
  HEAD；
- 不允许用 `-SkipGpu` 的结果作为发布证据；
- 不允许把 `A11Y SMOKE: SKIP`、Web perf 标记缺失或 Workbench release smoke
  缺失当成通过；
- 不允许在代码变更后保留旧 tag 直接发布；
- 不允许只改版本号或只改发布说明就宣布发布完成。

## 3. 关键路径总览

| 阶段 | 目标 | 预计 | 主要产出 |
|---|---|---:|---|
| P0 | 冻结范围、修复 CI Perf、整理提交边界 | 0.5–1 天 | 干净的提交计划、Perf workflow 修复 |
| P1 | 形成候选 A，跑完全部自动门禁 | 1–2 天 | 候选 A、`numbers.txt`、Linux 数字、gate/Web/packaging/semver 证据 |
| P2 | 真机与跨浏览器证据并行补齐 | 2–5 天，可并行 | IME/NVDA/Safari/GPU/DPI/WM/读屏器证据 |
| P3 | 提交证据 B，重建 annotated tag | 0.5 天 | 证据提交 B、`v0.14.0` tag |
| P4 | 发布前 readiness 与 crates.io 发布 | 0.5 天 | 12/12 上传、GitHub Release |
| P5 | 发布后回验与文档收尾 | 0.5 天 | docs.rs / consumer / release 回验 |

环境齐全时约 **5–10 个工作日**；如果真实 OS IME、物理多显示器或完整桌面
WM 需要外部机器，按 **2–3 周**排。P2 是关键路径，不应等 P1 全部结束才开始
所有环境准备。

## 4. P0：冻结候选与清理发布障碍

### 4.1 先同步远端与 tag 事实

```powershell
git fetch --tags origin
git status --short --branch
git log --oneline -5
git ls-remote --tags origin "v0.14.0"
```

本地 `v0.14.0` 指向 `f19b1cf`，远端没有 `v0.14.0`。在最终证据提交 B 之前
不要推送该 tag；最终只保留一个指向 B 的 annotated tag。

### 4.2 修复定时 Perf gate 的目录问题

在 `.github/workflows/perf.yml` 的 `Tee-Object` 之前创建 `target/`，例如：

```powershell
New-Item -ItemType Directory -Force target | Out-Null
```

修复后必须手动触发一次 `Perf gate` workflow，确认 `target/perf-gate.log` 与
`target/perf-gate-summary.json` 都能生成；不能用“本机 `-SelfTest` 通过”
代替 CI 实跑。

### 4.3 把脏工作树拆成可审计的提交

当前 63 个修改 + 8 个未跟踪文件，建议按下面边界拆分：

| 提交 | 内容 | 说明 |
|---|---|---|
| A1 框架 | `crates/**/src/**`、`Cargo.toml`、`Cargo.lock`、必要的公开 API 与模板 manifest/lock | 这是用户要求的“框架提交”；`crates/y901-widgets/src/clipboard.rs` 是未跟踪框架源码，必须纳入 |
| A2 验收 | `crates/**/tests/**`、`www/a11y-*.html`、`scripts/web-*.ps1`、`scripts/web-cdp-probe.mjs`、`scripts/run-hidden.ps1` 等 | 这些文件是严格 smoke 与回归测试的组成部分；不进入 A1，但必须进入候选 A，否则 CI 与证据无法复现 |
| A3 文档 | `docs/**`（不含 `docs/evidence/**` 新证据）、根 README | 发布说明、迁移说明、状态文档 |
| B 证据 | `docs/evidence/**`、`numbers.txt`、`linux-numbers.txt`、`test-inventory.txt`、最终状态文档 | A..B 只允许 docs/README 变化；tag 指向 B |

如果维护者坚持“第一个提交只能有框架源码”，可以让 A1 只含 `crates/**/src/**`
与 manifest；但 A2 的测试与验收脚本仍必须存在于候选 A，否则无法满足
“测试可复现”和发布证据绑定。不要把测试、截图、日志混进 A1。

### 4.4 P0 退出条件

- Perf workflow 修复已提交并手动跑绿；
- 63+8 个改动都有明确归属，没有“先放着”的文件；
- 未跟踪的 `clipboard.rs`、六个 a11y 页面、证据日志全部有归属；
- 确认最终 tag 策略：删除本地旧 `v0.14.0`，待 B 重建；
- 冻结 0.14 功能范围，不再加入新控件或非发布阻塞重构。

## 5. P1：候选 A 与干净树自动门禁

### 5.1 建立干净候选树

在 `F:\Y901\target` 下建立独立 worktree，避免污染用户当前工作树：

```powershell
git worktree add --detach F:\Y901\target\release-wt-0.14.0 <候选A提交>
```

所有长测试用后台隐藏方式运行，避免弹窗影响前台：

```powershell
powershell -NoProfile -File scripts/run-hidden.ps1 ...
```

### 5.2 必跑命令

在候选 A 的干净 worktree 中按顺序执行：

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline
cargo test --workspace --offline
cargo test --workspace --offline -- --include-ignored
```

Windows 严格门禁必须在有 D3D11 的机器上、**不传** `-SkipGpu`：

```powershell
powershell -NoProfile -File scripts/gate.ps1 `
  -Online -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence
```

通过标记必须是 `GATE OK`，且没有 `GATE NOT RELEASABLE`、没有 GPU skip。

Linux：

```powershell
powershell -NoProfile -File scripts/wsl-linux-verify.ps1 -Full -IsolatedTarget
```

Linux 必须输出 `LINUX VERIFY: OK`、16/16 步 `EXIT_0`、`SKIP_COUNT=0`。

Web 与发布工程：

```powershell
powershell -NoProfile -File scripts/web-smoke.ps1
powershell -NoProfile -File scripts/web-perf.ps1 -Enforce
powershell -NoProfile -File scripts/web-cross-browser.ps1
powershell -NoProfile -File scripts/workbench-web-build.ps1
powershell -NoProfile -File scripts/workbench-web-smoke.ps1 -Profile release
powershell -NoProfile -File scripts/check-packaging.ps1
powershell -NoProfile -File scripts/check-consumer.ps1
cargo deny check
cargo semver-checks check-release --workspace --baseline-rev v0.13.1
```

如果某条命令需要网络或代理，按 `docs/CRATES_IO.md` 的网络说明单独处理；
失败必须归因，不能把网络失败混成代码失败。

### 5.3 重新生成计数与证据

按 `docs/CRATES_IO.md` §1.1 的两提交顺序执行：

1. 在候选 A 的干净树上跑 Windows 全量、`--include-ignored`、A11y smoke；
2. 在 Linux 上跑 16 步并生成 `linux-numbers.txt`；
3. 用实际输出重新生成 `docs/evidence/numbers.txt` 与
   `docs/evidence/test-inventory.txt`；
4. 证据文件必须包含 `HEAD=<候选A>`、`WORKTREE_DIRTY=0`；
5. 只把证据与最终文档提交成 B，A..B 不允许出现 `crates/`、`scripts/`、
   `Cargo.*`、`templates/`、`www/` 等代码路径变化。

### 5.4 推送 A 并取得 CI / Safari 基线

推送候选 A 后等待：

- `CI` 全绿；
- `Safari Web` 成功；
- 手动触发 `Perf gate` 成功（至少一次，证明 P0 修复有效）。

CI 的 GPU skip 只代表 CI 环境没有 GPU，不是本机 D3D11 证据；本机仍需单独
跑无 skip gate。

### 5.5 P1 退出条件

- 候选 A 在本地与远端都存在，且工作树干净；
- `GATE OK`、Linux `LINUX VERIFY: OK`、Web/Workbench/Packaging/Deny/Semver
  全部通过；
- `numbers.txt` / `linux-numbers.txt` 绑定 A 且 `WORKTREE_DIRTY=0`；
- 任何代码变化都使 A 失效，必须重新生成全部证据。

## 6. P2：真机与跨浏览器证据矩阵

### 6.1 Windows / GPU / 无障碍

| 项 | 命令或步骤 | 通过条件 | 证据 |
|---|---|---|---|
| Win32 严格 gate | `scripts/gate.ps1 -Online -WebSmoke -WebPerf -A11ySmoke -ReleaseEvidence`（无 `-SkipGpu`） | `GATE OK`，D3D11 用例实跑 | `docs/evidence/gate-*.log` |
| Win32 UIA | `scripts/a11y-smoke.ps1` | 真实窗口/UIA 9/9 | `docs/evidence/a11y-smoke-*.log` |
| Win32 微软拼音 | `scripts/win32-ime-acceptance.ps1` | 候选窗、预编辑、切焦清空、提交、全选替换、Backspace 全过 | `win32-ime-result-*.json`、两张 PNG、日志 |
| NVDA 机器语音 | `scripts/nvda-a11y-audio-smoke.ps1 -Asr` | 真实 NVDA + 扬声器回环 + ASR；WAV 与日志哈希匹配 | `a11y-nvda-audio-*.log`、WAV |
| 物理多显示器 / DPI | 使用真实双屏，100% 与 150% 各一轮；移动窗口和原生弹层 | 命中、字体、弹层重建、坐标不漂移；记录显示器与 DPI | `docs/evidence/cross-platform/win32-multidisplay-*.log` + 截图 |

注意：NVDA 与 IME 必须在最终候选 A 或 B 上重跑；旧日志绑定 `abed4d8` /
`57f9bcd`，不能补当前 HEAD。真实 IME/NVDA 需要可见桌面，应安排独立会话，
不要占用用户正在使用的前台浏览器。

### 6.2 Web / Safari / 真实输入法

按 [web-manual-acceptance.md](runbooks/web-manual-acceptance.md) 的 ID 登记：

| ID | 范围 | 通过条件 |
|---|---|---|
| `M2-IME-01` | Chrome + Windows + OS 中文输入法 | 9 步 IME 清单全过；候选窗由浏览器控制，不自绘、不钉位 |
| `M2-IME-02` | Firefox + Windows + OS 中文输入法 | 同上 |
| `M2-IME-03` | Safari + macOS + Apple 拼音 | 同上；Playwright WebKit 不算 |
| `M2-SAFARI-01` | 真实 Safari.app + macOS | 默认/a11y/WebGL、Retina、全屏、键盘路径；自动探针只覆盖子集，人工项另记 |
| `M2-GPU-WIN-01` | Chrome/Firefox 可见窗口 + 物理 GPU | `UNMASKED_RENDERER_WEBGL` 不是 SwiftShader/WARP/软件渲染 |
| `M2-GPU-MAC-01` | Safari 可见窗口 + macOS 物理 GPU | 同上 |

自动部分：

```powershell
powershell -NoProfile -File scripts/web-smoke.ps1
powershell -NoProfile -File scripts/web-perf.ps1 -Enforce
powershell -NoProfile -File scripts/web-cross-browser.ps1
powershell -NoProfile -File scripts/workbench-web-build.ps1
powershell -NoProfile -File scripts/workbench-web-smoke.ps1 -Profile release
```

Safari artifact 必须在最终 HEAD 的 `Safari Web` run 上生成。下载并复核：

```powershell
gh run download <run-id> -n safari-web-evidence -D target\safari-web-evidence
node scripts/check-safari-evidence.mjs `
  --require-release `
  --max-age-hours 24 `
  --dir target\safari-web-evidence `
  --repo-root . `
  --bundle-root examples\workbench\web `
  --artifact-bundle-root target\safari-web-evidence\bundle `
  --expected-head <最终HEAD> `
  --expected-run-id <run-id> `
  --expected-run-attempt <attempt>
```

Safari artifact 24 小时有效；先完成代码冻结，再触发 Safari，最后立刻跑
readiness，避免证据过期。

### 6.3 Linux / 桌面 WM / Orca

| 项 | 命令或步骤 | 通过条件 |
|---|---|---|
| Linux 自动全量 | `scripts/wsl-linux-verify.ps1 -Full -IsolatedTarget` | 16/16、`SKIP_COUNT=0`、`LINUX VERIFY: OK` |
| Xvfb + Openbox | `bash scripts/x11-openbox-smoke.sh` | EWMH、装饰、关闭、20 轮无 XID/grab/root children 泄漏 |
| 真实桌面 WM | 按 `docs/runbooks/linux-manual.md` 与 `M2-WM-LINUX-01` | 真实 GNOME/KDE/Xfce；Xvfb-only / WSLg 不算 |
| Orca 手工验收 | 按 `docs/A11Y_ACCEPTANCE.md` §8 | 真实 D-Bus + AT-SPI + Orca 播报；机器树不能代替人耳 |
| 物理 Linux 桌面 | `scripts/linux-manual-probe.sh --label ...` | 真实 Xorg/Wayland 会话；截图、输入法、剪贴板、XDND 记录 |

如果没有真实 Linux 桌面，`M2-WM-LINUX-01` 保持 `NOT RUN`；如果决定按期发布，
必须把 Linux 承诺明确降级并写入发布说明。

### 6.4 读屏器矩阵

| 读屏器 | 环境 | 最低通过条件 |
|---|---|---|
| NVDA | Windows，真实 UIA | 焦点/名称/值/动作/播报至少一条完整路径；机器语音 + ASR 可归档，人耳主观另记 |
| 讲述人 | Windows，真实 UIA | 按 `A11Y_ACCEPTANCE.md` 手工路径完成焦点、名称、动作、live region |
| Orca | Linux，真实 AT-SPI | 按 `A11Y_ACCEPTANCE.md` §8 完成树、播报、动作 |
| VoiceOver | macOS/Safari | 若 Safari 行要求，按 `SAF-03` 单独登记；未执行写 `NOT RUN` |

人耳对重音、停顿、自然度的主观听感是唯一允许保留 `SKIP` 的人工项；但它不能
被写成“读屏器矩阵全部通过”。

## 7. P3：证据提交 B 与 tag

### 7.1 证据落盘

把以下文件放入 B：

- `docs/evidence/numbers.txt`（绑定 A，`WORKTREE_DIRTY=0`）；
- `docs/evidence/linux-numbers.txt`（绑定 A 或 B 的干净 Linux 运行）；
- `docs/evidence/test-inventory.txt`；
- `docs/evidence/gate-*.log`、Web/Safari/IME/NVDA/DPI/WM/Orca 证据；
- `docs/STATUS.md`、`docs/ACCEPTANCE.md`、`docs/RELEASE_NOTES_v0.14.0.md`、
  `docs/PLAN_0.14.0.md`、`docs/HANDOFF.md` 的最终状态；
- `docs/A11Y_ACCEPTANCE.md` 与 `docs/runbooks/*` 的证据登记。

### 7.2 提交与 tag

```powershell
git add docs README.md README.zh-CN.md
git commit -m "docs: finalize Y901 v0.14.0 release evidence"
git tag -d v0.14.0
git tag -a v0.14.0 -m "Y901 v0.14.0"
git rev-parse HEAD
git rev-parse v0.14.0^{}
```

两个 `rev-parse` 必须相同。不要把旧 tag 推到远端；tag 必须指向 B。

### 7.3 最终 readiness

在 B 的干净树上运行：

```powershell
powershell -NoProfile -File scripts/check-release-readiness.ps1 `
  -Online -RequireReady -PrePublish `
  -ExpectedRunId <Safari run-id> `
  -ExpectedRunAttempt <Safari run-attempt>
```

必须退出 0，且 `A11Y SMOKE: PASS`、Workbench release Web smoke PASS、
`[web-perf] overall: PASS (enforce=True)`、Safari artifact、Linux、NVDA、
IME、numbers 全部通过。任何 FAIL/BLOCKED 都停止，不得打开发布。

## 8. P4：发布

### 8.1 先演练

```powershell
powershell -NoProfile -File scripts/publish-crates.ps1 -DryRun
```

演练必须覆盖 12 个 crate 的打包与版本校验；不得用 `-SkipChecks` 跳过真发布
检查。

### 8.2 真发布

```powershell
powershell -NoProfile -File scripts/publish-crates.ps1
```

发布顺序由脚本固定：叶子 crate 先发，`y901` 最后发。每发一个等待索引生效；
失败时按脚本提示处理，不要手工重发已成功的版本。

### 8.3 推送 tag 与 GitHub Release

```powershell
git push origin main
git push origin v0.14.0
gh release create v0.14.0 `
  --title "Y901 v0.14.0" `
  --notes-file docs/RELEASE_NOTES_v0.14.0.md
```

如果 `publish-crates.ps1` 已包含 tag 校验，仍要单独确认远端 tag 指向 B。

## 9. P5：发布后回验

必须逐项确认：

- crates.io 12/12 crate 都是 `0.14.0` 且 `yanked=false`；
- docs.rs 12/12 页面可访问，构建成功；
- 独立 consumer 从 registry（不是 path）编译并通过；
- GitHub Release 的正文、tag、附件与 `docs/RELEASE_NOTES_v0.14.0.md` 一致；
- 根 README / Quickstart / 组件目录的版本号与安装片段为 `0.14.0`；
- `docs/STATUS.md`、`docs/ACCEPTANCE.md`、`docs/HANDOFF.md` 不再写
  `NON-RELEASE`；
- 记录一条发布总结：tag、commit B、12 个 crate、docs.rs、consumer、
  GitHub Release、CI/Safari run id。

## 10. 工作流分工

当前环境可用 4 个子代理。按 6 条工作流组织；W5/W6 可由主代理承担，必要时
再开 2 个子代理。每条工作流都必须把产出写回仓库证据目录，不能只在对话里
说“跑过了”。

| 工作流 | 范围 | 产出 | 合并门禁 |
|---|---|---|---|
| W1 Windows/GPU/a11y | gate、UIA、NVDA、Win32 IME | gate/UIA/音频/IME 证据 | 全部 HEAD 绑定、脏树为 0 |
| W2 Web/Safari/perf | Chrome/Firefox/Safari、Web perf、Workbench | smoke/perf/Safari artifact | `WEB SMOKE: PASS`、perf enforce、Safari checker PASS |
| W3 Linux/WM/Orca | WSL 16 步、Openbox、真实桌面、Orca | Linux/Orca 证据 | 16/16、SKIP_COUNT=0、手工行 PASS |
| W4 DPI/读屏器 | 物理多显示器、讲述人、VoiceOver 协作 | DPI/讲述人/VoiceOver 记录 | 真实硬件/真实桌面，不用虚拟冒充 |
| W5 文档/证据 | numbers、STATUS、ACCEPTANCE、发布说明 | B 提交内容 | 文档数字与证据一致 |
| W6 发布工程 | readiness、dry-run、tag、publish、回验 | 发布日志 | readiness exit 0、12/12、docs.rs/consumer 通过 |

调度规则：

- 长测试一律 `scripts/run-hidden.ps1` 后台运行，避免弹状态栏或抢前台；
- 需要可见窗口的 IME/NVDA/GPU/多显示器测试，安排独立桌面会话或用户空闲时；
- 子代理只负责自己工作流的文件和证据，跨工作流修改先回报主代理；
- 每个工作流结束必须给出实际命令、实际输出、证据路径、未完成项。

## 11. 风险与决策点

| 风险 | 影响 | 处置 |
|---|---|---|
| 工作树未冻结 | 所有证据无效 | P0 先拆提交；任何代码变化重跑 P1/P2 |
| Perf workflow `target/` bug | 定时 CI 红，误判性能 | P0 修复并手动跑一次 |
| 本地旧 tag | 可能推错 tag | 最终只重建指向 B 的 annotated tag；旧 tag 不推 |
| Safari artifact 超过 24h | readiness FAIL | 最后触发 Safari，下载后立即 readiness |
| 无 macOS 真机 | `M2-IME-03` / Safari 人工行无法完成 | 用 macOS CI 只解决自动路径；人工行保持 NOT RUN 或延期 |
| 无物理双屏 | 多显示器 DPI 无法真机验收 | 借第二台显示器/真实桌面；虚拟显示只能记“模拟” |
| 无完整 Linux 桌面 | `M2-WM-LINUX-01` 无法完成 | 真实 GNOME/KDE/Xfce 环境；WSLg/Xvfb 不算 |
| 无 Narrator/Orca 环境 | 读屏器矩阵不完整 | 手工验收或明确降级为 0.15 |
| CI GPU skip | 不能作为硬件 GPU 证据 | 本机 RTX 4060 无 `-SkipGpu` 实跑 |
| 测试/案例提交边界 | 发布树不可复现 | A1 框架、A2 验收、A3 文档、B 证据分开；tag 指向 B |
| 网络/代理失败 | deny/publish 误红 | 按 `CRATES_IO.md` 网络说明单独归因，不混成代码失败 |

### 11.1 Go/No-Go 决策点

在 P2 结束、P3 开始前开一次明确决策：

- **Go（严格完整版）**：G1–G8 与所有 release-required 人工行通过；
- **Hold**：任一真机行 `NOT RUN`/`BLOCKED`，继续补环境；
- **降级发布**：只允许维护者明确把某项移到 0.15，并同步修改
  `RELEASE_NOTES_v0.14.0.md`、平台等级和 `ACCEPTANCE.md`；不得静默降级。

默认建议：按严格完整版执行。0.14 已经投入了大量真机与跨平台工作，最后阶段
不应为了赶日期把 `NOT RUN` 写成 PASS。

## 12. 完成定义（Definition of Done）

只有下面全部打勾，才能把 `docs/STATUS.md` 的 `NON-RELEASE` 改为已发布：

- [ ] 候选 A 干净，A1/A2/A3 提交边界清晰；
- [ ] `gate.ps1` 无 `-SkipGpu` 输出 `GATE OK`；
- [ ] Linux 16/16、`SKIP_COUNT=0`、`LINUX VERIFY: OK`；
- [ ] 严格 Chrome Web smoke `WEB SMOKE: PASS`；
- [ ] Web perf `overall: PASS (enforce=True)`；
- [ ] Workbench release smoke PASS；
- [ ] 跨浏览器矩阵 `releasePass=true`，无未解释 SKIP；
- [ ] Safari artifact 通过 `check-safari-evidence.mjs --require-release`；
- [ ] Win32 IME / NVDA / UIA 证据绑定最终候选；
- [ ] `M2-IME-01/02/03`、`M2-SAFARI-01`、`M2-GPU-WIN/MAC-01`、
      `M2-WM-LINUX-01` 有明确 PASS 或经维护者签字的降级记录；
- [ ] 物理多显示器、Narrator/Orca 有人工记录（或明确降级）；
- [ ] `numbers.txt` / `linux-numbers.txt` / inventory 与最终候选一致；
- [ ] `cargo deny check`、semver、packaging 12/12、consumer 全部通过；
- [ ] `check-release-readiness.ps1 -Online -RequireReady -PrePublish` 退出 0；
- [ ] annotated `v0.14.0` 指向 B，远端 tag 可验证；
- [ ] 12/12 crate 上传且未 yank；
- [ ] docs.rs 12/12、独立 consumer、GitHub Release 回验通过；
- [ ] STATUS / ACCEPTANCE / HANDOFF / RELEASE_NOTES 不再写 `NON-RELEASE`。

