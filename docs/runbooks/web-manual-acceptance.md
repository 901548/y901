# Web 手动验收（M2）

> **状态（2026-12-09）：NON-RELEASE。** 本文只登记自动化无法证明的 M2 手动项。
> 自动跨浏览器矩阵已 `releasePass=true`、`skips=[]`，但本文所有
> release-required 行仍为 **`NOT RUN`（未执行）**，没有任何一行可以记为
> `PASS`；因此 M2 的整体 `releasePass` 仍为 `false`。

本文补充 [web.md](web.md) 与 [web-perf.md](web-perf.md)，适用于真实中文输入法、
真实 Safari/macOS、可见窗口中的物理 GPU，以及真实桌面窗口管理器。机器可读的
Chrome smoke、跨浏览器矩阵和 headless 帧性能结果是独立证据，不能替代这里的人工
结论。总体规划见 [PLAN_0.14.0.md](../PLAN_0.14.0.md)。

## 1. 状态与发布判定

### 1.1 状态词

每一行只允许以下三种最终状态：

| 状态 | 含义 | 可进入发布证据 |
|---|---|---|
| `NOT RUN`（未执行） | 没有执行，或必需子步骤/证据不完整；环境缺失时附 `BLOCKED: <原因>` | 否 |
| `PASS`（通过） | 该行全部必需步骤在本候选版本上执行成功，证据完整并经复核 | 是 |
| `FAIL`（失败） | 执行中出现任一可复现失败，或结果与预期不符 | 否 |

`BLOCKED` 不是第四种通过状态，只能作为 `NOT RUN` 的原因。任何“部分步骤通过、
其余未执行”的行仍记 `NOT RUN`，并列出已完成部分；不得按通过率折算成 `PASS`。

### 1.2 releasePass 规则

M2 发布判定同时要求：

1. `scripts/web-smoke.ps1` 的发布级 smoke 通过；
2. `scripts/web-cross-browser.ps1` 输出的浏览器矩阵 `releasePass=true`，且没有
   未解释 SKIP；Playwright WebKit 不得冒充 Safari；
3. `scripts/web-perf.ps1 -Enforce` 的 `overall_status=PASS`，四组
   `budget_within=true`；
4. 本文登记表中所有 **release-required** 行均为 `PASS`；
5. 证据绑定同一个 release candidate commit、构建产物和主要浏览器版本，人工
   复核完成。

可写成：

```text
manualReleasePass =
  every required manual row == PASS

M2 releasePass =
  web-smoke release pass
  AND web-cross-browser releasePass == true
  AND web-perf overall_status == PASS
  AND manualReleasePass == true
```

任一必需行是 `NOT RUN`、带 `BLOCKED` 或 `FAIL`，`manualReleasePass=false`，
M2 只能记为 `INCOMPLETE` 或 `FAIL`，不能记为 `PASS`。不得因为自动测试全绿、
截图看起来正常、浏览器版本较新或“之前通过过”而跳过当前候选版本的人工行。

## 2. M2 必需手动登记表

2026-12-09 的初始登记如下。没有证据的位置必须保留 `—`，不得补写推测结果。

| ID | 范围 | 必需环境 | release-required | 状态 | 证据/备注 |
|---|---|---|---|---:|---|
| `M2-IME-01` | 真实中文 IME | Chrome + Windows + OS 中文输入法 | 是 | `NOT RUN` | 仅有 CDP 合成组字，非真实 IME |
| `M2-IME-02` | 真实中文 IME | Firefox + Windows + OS 中文输入法 | 是 | `NOT RUN` | — |
| `M2-IME-03` | 真实中文 IME | Safari + macOS + Apple 拼音 | 是 | `NOT RUN` | Playwright WebKit 不算 |
| `M2-SAFARI-01` | Safari/macOS 发布路径 | 真实 Safari.app + macOS，default/a11y/WebGL | 是 | `NOT RUN` | 不得用 MiniBrowser / WKWebView 代替 |
| `M2-GPU-WIN-01` | 可见窗口物理 GPU | Chrome 与 Firefox + Windows + 物理 GPU | 是 | `NOT RUN` | headless NVIDIA 读数只是自动参考 |
| `M2-GPU-MAC-01` | 可见窗口物理 GPU | Safari + macOS + 物理 GPU | 是 | `NOT RUN` | 软件渲染/虚拟 GPU 不算 |
| `M2-WM-LINUX-01` | 真实桌面窗口管理器 | Linux + GNOME/KDE/Xfce 等真实会话 | 是 | `NOT RUN` | Xvfb-only / WSLg 不算 |

可选的扩展环境（例如 macOS 上的 Chrome/Firefox 真实 IME、第二家第三方输入法、
双显示器 HiDPI）可以另开行登记，但在没有列为 release-required 前，`NOT RUN`
不会阻断发布，也绝不能写成已通过。

## 3. 执行清单

### 3.1 真实中文 IME

适用于 `M2-IME-01` 至 `M2-IME-03`。必须使用操作系统真实安装的中文输入法，
通过真实键盘/触控板产生候选窗和提交事件。

| 子步骤 | 操作 | 通过条件 |
|---|---|---|
| IME-01 | 聚焦单行 `TextInput`，切换到中文输入法 | 输入法状态可见，页面焦点不丢 |
| IME-02 | 输入拼音 `ni hao` 但不提交 | 候选窗真实出现，preedit 可见，画布无重影/错位 |
| IME-03 | 选择候选并提交“你好” | 正文只出现一次“你好”，无重复、丢字或把拼音写进正文 |
| IME-04 | 连续输入第二段 `shi jie` 并提交“世界” | 不需要重新聚焦，连续组字和提交均正确 |
| IME-05 | 在 preedit 中和提交后分别按 Backspace | 删除范围符合浏览器/输入法预期，不产生幽灵字符 |
| IME-06 | `Ctrl+A` 后输入新词并提交 | 全选替换只发生一次，选区/光标正确 |
| IME-07 | 在多行 `TextArea` 中输入、提交、按 Enter 后继续输入 | 换行与提交互不吞并，多行代理仍与正文一致 |
| IME-08 | preedit 未提交时点击另一个输入框 | 旧框预编辑清空，新框不收到旧 preedit/提交内容 |
| IME-09 | preedit 未提交时 `Alt+Tab` 切走再返回 | 无卡死候选窗，返回后焦点、正文与 preedit 状态可解释 |

测试文本只用合成词（如“你好”“世界”“测试输入”），不要录入个人信息。候选窗
位置只需确认“跟随焦点且未由 Y901 自绘/钉死”；浏览器控制候选窗的差异如实记录，
不要据此扩大框架承诺。

### 3.2 Safari/macOS

适用于 `M2-SAFARI-01`。必须是真实 `Safari.app` 和真实 macOS；Chromium、
Playwright WebKit、Windows MiniBrowser、仅 WKWebView 外壳都不能代替。

| 子步骤 | 操作 | 通过条件 |
|---|---|---|
| SAF-01 | 记录 `Safari > 关于 Safari`、`sw_vers` 和机器/显示器信息 | 版本、macOS 构建、硬件、DPR 可追溯 |
| SAF-02 | 通过 HTTP(S) 加载默认 release bundle | 首帧正常，无黑屏/花屏，Console 无未处理异常 |
| SAF-03 | 加载 a11y release bundle | ARIA/焦点路径可操作；若执行 VoiceOver，另按 A11Y 清单登记 |
| SAF-04 | 加载 WebGL release bundle | WebGL2 场景可见、动画持续，无上下文丢失或持续报错 |
| SAF-05 | 在 Retina/非 Retina 显示上检查 1x/2x 画布 | 文字与 1px 线不糊、不偏色，窗口缩放后重绘正确 |
| SAF-06 | 用键盘完成 Tab/Shift+Tab、文本输入、表格/弹层关键路径 | 焦点不丢，活动项与实际可见控件一致 |
| SAF-07 | 窗口最大化/还原、浏览器全屏进入/退出 | 画布尺寸、坐标与焦点正确，退出后页面可继续操作 |

自动探针只能覆盖上面的发布路径子集：`.github/workflows/safari.yml` 的
`SAFARI_SMOKE_RESULT`、`safari-workbench-result.json` 与两张截图必须来自真实
Safari session；workflow 的证据契约会拒绝非 Safari capability、mock 版本号、
缺图或调试面泄漏。即使该 job 通过，SAF-03 的 VoiceOver、SAF-05 的 Retina
显示、SAF-07 的全屏人工操作以及物理 GPU 仍需分别登记，不能合并成一条
`PASS`。

VoiceOver 的完整播报判断属于 [A11Y_ACCEPTANCE.md](../A11Y_ACCEPTANCE.md) 的
读屏器人工项；如果本轮未执行，应在 Safari 记录里明确写 `VoiceOver: NOT RUN`，
不能把“页面能加载”写成无障碍人工通过。

### 3.3 可见窗口中的物理 GPU

适用于 `M2-GPU-WIN-01` 与 `M2-GPU-MAC-01`。必须是非最小化的可见浏览器窗口，
使用真实显示器和物理 GPU；headless、离屏、远程虚拟显示或软件回退都不满足。

| 子步骤 | 操作 | 通过条件 |
|---|---|---|
| GPU-01 | 记录 OS、浏览器版本、GPU 型号、驱动、显示器与 DPR | 机器信息完整，能与截图/视频对应 |
| GPU-02 | 打开 `chrome://gpu`、Firefox `about:support` 或 macOS 系统报告 | 能确认 GPU 厂商/型号；记录是否硬件加速 |
| GPU-03 | 在可见窗口加载 2D 与 WebGL 页面 | 画面正常、动画连续；无黑屏、闪烁、撕裂或频繁 context lost |
| GPU-04 | 读取 WebGL `UNMASKED_RENDERER_WEBGL` | 非 SwiftShader、llvmpipe、WARP、Microsoft Basic Render 等软件渲染 |
| GPU-05 | 调整窗口到至少两个尺寸并触控/鼠标/键盘操作 | 画布尺寸、命中、焦点和重绘保持正确 |
| GPU-06 | 连续观察至少 5 分钟 | 无 GPU 进程崩溃、持续错误或明显内存/句柄增长 |

Windows 行必须分别覆盖 Chrome 与 Firefox；macOS 行必须覆盖 Safari。自动
`web-perf` 的 p95/p99 数字来自 headless Chrome，只作为性能回归基线，不能用它
把本行标成物理 GPU `PASS`。

### 3.4 真实桌面窗口管理器

适用于 `M2-WM-LINUX-01`。必须在真实 GNOME/KDE/Xfce 等桌面会话中执行；Xvfb
裸跑、无窗口管理器的 X server、不可见 WSLg 会话都不能代替。

| 子步骤 | 操作 | 通过条件 |
|---|---|---|
| WM-01 | 记录发行版、内核、`XDG_SESSION_TYPE`、桌面/WM、合成器和显示器 | 能区分 Xorg、Wayland 与 XWayland |
| WM-02 | 打开 Y901 主窗口和原生弹层 | 标题栏、装饰、关闭按钮、层级和焦点正常 |
| WM-03 | `Alt+Tab`、最小化/还原、点击其他应用再返回 | 焦点/键盘状态正确，无残留 grab |
| WM-04 | 进入/退出全屏，切换桌面工作区 | 尺寸、坐标和焦点可恢复，画布不黑屏 |
| WM-05 | 连续开关窗口 20 轮 | 无崩溃、僵尸窗口、XID/root children 或 grab 泄漏 |
| WM-06 | 在同一会话加载 Web 页面并切换浏览器焦点 | 窗口管理器事件与页面输入不串台 |

多显示器、HiDPI 和 IME 候选窗锚点如条件允许应一起记录；无法执行时保持
`NOT RUN`，不要写成通过。X11 真机采集步骤见
[linux-manual.md](linux-manual.md)。

## 4. 每条记录的模板

每个必需 ID 复制以下模板填写。`NOT RUN` 也必须留下环境缺失原因；空白表格不算
证据。表内子步骤可以用 `NOT RUN`、`PASS`、`FAIL`，但整行最终状态仍是三种之一。

```markdown
### <ID>

- 最终状态：NOT RUN
- BLOCKED 原因（仅 NOT RUN 时填）：
- Candidate commit / 构建产物 SHA-256：
- 记录人 / 复核人：
- 日期与时区：
- 机器型号 / CPU / GPU / 驱动：
- OS 版本 / 桌面或 WM / 显示器 / DPR：
- 浏览器及完整版本：
- 输入法或读屏器及版本：
- release bundle / 页面 URL：

| 子步骤 | 状态 | 实际观察 | 证据文件 |
|---|---|---|---|
| <步骤 ID> | NOT RUN / PASS / FAIL | <客观结果，不写推测> | <路径/HASH> |

- 失败与偏差：
- 证据清单：
- 复核结论：NOT RUN / PASS / FAIL
- releasePass 影响：阻断 / 不阻断（只有全部必需行 PASS 才能不阻断）
```

建议把机器可读的最小环境清单同时写成 `manifest.txt`，至少包含：

```text
utc_timestamp=
candidate_commit=
artifacts_sha256=
operator=
reviewer=
machine=
cpu=
gpu=
gpu_driver=
os_build=
browser=
browser_version=
input_method=
desktop_or_wm=
session_type=
display=
dpr=
headless=false
```

## 5. 证据要求

| 项目 | 最低证据 |
|---|---|
| 真实 IME | 连续屏幕录像覆盖 preedit、候选窗、提交、Backspace、全选替换、切焦；浏览器/输入法版本截图；日志只记录长度或合成文本 |
| Safari/macOS | `Safari > 关于 Safari`、`sw_vers`、硬件/显示信息截图；default/a11y/WebGL 页面截图；关键操作录像；Console 无未处理异常 |
| 物理 GPU | 可见窗口截图/录像；`chrome://gpu` / `about.support` / macOS 系统报告；`UNMASKED_RENDERER_WEBGL` 原文；GPU 驱动与显示器模式 |
| 真实 WM | 桌面会话信息、窗口截图/录像、20 轮开关日志、失败时完整 stderr 与 WM/X server 日志 |

证据文件要求：

- 小型文本日志放 `docs/evidence/cross-platform/web-manual-<id>-<日期>.log`；
- 大体积录像/截图放 `artifacts/web-manual/<id>-<日期>/`，在记录中写相对路径、
  SHA-256 与文件大小；
- 截图必须包含浏览器窗口、页面和关键输入法/候选窗或桌面信息，不能只有一张
  无上下文的 canvas；
- 录屏和截图不得包含密码、真实用户文本、剪贴板私密内容或本地敏感路径；
- 证据必须绑定候选版本；换浏览器主版本、换输入法版本或重建发布包后需要重跑。

没有视频/截图、只有“我看过了”的口头说明，按 `NOT RUN` 处理；执行失败但未保留
日志，按 `FAIL` 处理并补采证据。

## 6. 明确不能冒充通过的情况

| 现象 | 判定 |
|---|---|
| CDP `Input.imeSetComposition`、脚本 `insertText`、合成键盘事件 | 不是真实 OS 中文 IME，不能记 `PASS` |
| Playwright WebKit MiniBrowser、WKWebView 外壳 | 不是 Safari/macOS，不能记 `PASS` |
| headless Chrome 读取到真实 NVIDIA 型号 | 不是可见窗口物理 GPU，不能记 `PASS` |
| SwiftShader、llvmpipe、WARP、Microsoft Basic Render | 软件渲染，物理 GPU 行记 `FAIL` |
| Xvfb 无窗口管理器、WSLg 不可见会话 | 不是真实桌面 WM，不能记 `PASS` |
| 自动矩阵显示 `PASS (NON-RELEASE)` 或 `releasePass=false` | 不是手动通过，不能改写状态 |
| 只执行部分 Steps，其余未做 | 整行 `NOT RUN`，不能按比例记 `PASS` |
| 复用旧机器、旧浏览器或不同 commit 的截图 | 当前候选行按 `NOT RUN` 或 `FAIL` 处理 |

自动结果的边界与性能口径分别见 [web.md](web.md)、[web-perf.md](web-perf.md) 和
[WASM.md](../WASM.md)。真实设备平台的其它手工项见
[linux-manual.md](linux-manual.md) 与 [A11Y_ACCEPTANCE.md](../A11Y_ACCEPTANCE.md)。

## 7. 当前结论

- 自动化：Chrome headless 强制性能基线与 Chrome/Firefox/WebKit MiniBrowser
  自动矩阵均通过（`releasePass=true`、`skips=[]`），但 composition 为 synthetic DOM；
- 手动：本文所有必需行均为 `NOT RUN`，没有可用的人工发布证据；
- 因此 M2 仍为 `NON-RELEASE`，整体 `releasePass=false`，不得以自动 smoke、
  synthetic composition、headless GPU 读数或 WebKit MiniBrowser 结果替代本表。
