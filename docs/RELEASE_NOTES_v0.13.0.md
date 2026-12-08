# Y901 v0.13.0 发布说明

> **状态：已于 2026-12-08 发布。** 12/12 crate 已上传 crates.io，均为
> `0.13.0` 且未 yank；annotated tag `v0.13.0` 已推送；独立 consumer 从
> registry 编译通过，docs.rs 12/12 页面可访问，GitHub Release 已创建。发布提交 CI `48052302386`
> 为 11/11 全绿。**crates.io 包内 README 是打包前旧版本，已由
> [v0.13.1 元数据热修](RELEASE_NOTES_v0.13.1.md) 修正；应用请使用 0.13.1。**
>
> 工作区版本已升至 `0.13.0`，MSRV 保持 Rust `1.92`。M0–M4 的功能与参考应用
> 自动/本机可执行验收已完成；M4 代码候选为 `0c7c97f`，CommandPalette Web ARIA 修复为 `34213a9`，
> Win32 标题栏修复为 `81bdd93`。`81bdd93` 的 main CI 运行 `47995000432` 为
> **11/11 全绿**。0.13.0 代码候选为 `543cb2f`（修订 3，含 CI 暴露的
> PowerShell 5.1 `Decimal` 修复、NVDA 滑杆动态步进修复与 release 门禁顺序
> 修复）；干净树证据链为 `543cb2f`（Windows numbers）→ `8b67733`
> （Windows gate + UIA）→ `cf800c0`（Linux）→ `4010784`（性能）→
> `519b247`（打包/Web）→ `4c556de`（semver/deny）→ `839bf64`（readiness），
> 全部 `WORKTREE_DIRTY=0`。
> 干净树上已重跑 Windows 严格门禁、Linux 15 步、性能、12/12 打包、Web release
> 四 bundle、版本/MSRV/零 C/deny 与 semver-checks；`docs/evidence/numbers.txt`
> 绑定 `HEAD=543cb2f` / `WORKTREE_DIRTY=0`。发布后验证见
> [publish](evidence/publish-v0.13.0-2026-12-08.log)、
> [crates.io](evidence/crates-io-v0.13.0-2026-12-08.log)、
> [consumer](evidence/downstream-consumer-v0.13.0-2026-12-08.log)、
> [docs.rs](evidence/docsrs-v0.13.0-2026-12-08.log) 与
> [CI](evidence/ci-ec14cf3-2026-12-08.log)。
>
> **候选修订（2026-12-08）**：CI 首次运行在严格 Web smoke 暴露 Windows
> PowerShell 5.1 的 `ConvertFrom-Json` 会把高精度 JSON 数字解析为 `Decimal`，
> 旧类型断言只认 `Double/Int/Long`。`9f76037` 已改为接受全部 JSON 数值类型，
> 并在 gate 中加入 PowerShell 5.1 / pwsh 自检。随后又修复 NVDA 验收脚本对
> 滑杆步进的过期假设（改为读取 UIA `SmallChange`），以及 release 门禁在 A11y
> 证据重写之后才检查干净树的顺序问题；全部干净树证据已重跑并重绑。旧 tag 与
> 旧证据提交未用于发布。

0.13 的主题是 **Product Performance & Application Shell**。本版没有扩大平台范围，
重点是把 0.12 已有的控件和渲染能力收成可解释的公开契约、可重复的性能门禁、
运行期多窗口会话，以及一个只依赖公开 `y901` API 的参考应用。默认路径仍是纯
Rust、零 C/C++ 构建依赖；`shaping` 与 `a11y` 仍是可选 feature。

## 主线一：M0 契约清债

- `UiTree::set_focus` 从 `bool` 改为 `Result<(), FocusError>`。调用方现在可以区分
  `NotFound`、`NotFocusable` 与 `Vetoed`，不再从 `false` 猜测失败原因。
  `set_focus(None)` 在旧焦点拒绝失焦时仍可能返回 `Vetoed`。
- 字形图集增量统一由 `AtlasDelta` 表达，`AtlasDelta::commit` 是唯一生产入口。
  D3D11 原生路径与 `RenderBackend::present(Frame)` 共用同一份上传计划；
  后端不再各自调用 `FontEngine::take_dirty()`。
- 零宽字符在 cell、measure、draw 与 shaped 路径统一为 0 推进；控制字符仍有独立的
  防死循环兜底。
- shaped 的 `y_offset` 在 shaping 边界从字体 Y-up 翻转为屏幕 Y-down；直接消费
  `ShapedGlyph.y` 的自定义代码不再需要额外取负。
- 旧文档中的 `Pending.dead` 公开可变字段已确认不存在，相关 TODO 已归档为历史说明。

## 主线二：M1 性能与体积门禁

- `scripts/perf-gate.ps1` 默认路径覆盖 render stats、grid、layout、dirty、soft fill、
  tree ops、shaped/bidi 与 atlas pressure；默认离线执行 **9/9 PASS**，并有会主动
  变红的负向自检（15 条变异全部被抓到）。
- 1080p frame schema v2 增加 static scene；60 帧 × 3 轮 Strict 实测：
  D3D11 full p95 **8.05–8.43 ms**、partial **8.09–8.34 ms**；Soft full p95
  **5.15–7.57 ms**、partial **0.056–0.127 ms**、static **0.1–0.2 µs**。
- shaped/bidi 800×600：shaped no-clip p95 **1.375 ms**、clip p95 **1.248 ms**，
  重复 measure p95 **0.182 µs**；预算分别为 4 ms / 4 ms / 2 µs。
- atlas schema v3：112 帧、110 个非空上传批次、422 个更新、648,901 dirty pixels、
  2,595,604 B 上传；reset 0、热集不匹配 0；单帧峰值 1 batch / 5 rects /
  67,648 B，限制为 `max_upload_batches_per_frame=1`、
  `max_upload_bytes_per_frame=81_920`、`max_reset_batches=0`。
- release wasm-bindgen 去掉 name/producers 段后，WebGL bundle 从
  **1,306,673 B** 降至 **1,133,002 B**，回收 **173,671 B**；WebGL 预算收紧到
  **1,245,184 B**，保留约 112 KiB headroom。

证据：[性能门禁总表](evidence/performance/perf-gate-2026-12-07-m1-final.log)、
[1080p 三轮稳定性](evidence/performance/perf-frame-1080p-2026-12-07-m1-3rounds-stability.json)、
[shaped/bidi](evidence/performance/perf-shaping-2026-12-07-m1.log)、
[atlas pressure](evidence/performance/perf-atlas-2026-12-07-m1.log)、
[WASM 预算](evidence/wasm-budgets-2026-12-07-m1.log)。

## 主线三：M2 运行期多窗口和应用会话

- 新增 `WindowId`、`SessionHandle`、`WindowRequest`、`SessionEvent` 与
  `SessionError`。`WindowId` 在同一会话内从 1 单调分配、不复用、0 无效，不暴露
  `HWND`、`XID` 或 canvas；应用可在运行期 `open` / `close` / `focus` / `quit`。
- `PlatformRuntime::run_session` 与 `run_loop_with_session` 把窗口生命周期接到后端
  循环；Win32 每窗口独立线程，X11 使用 `run_session`，Web 明确返回 unsupported。
  `run_many` 继续保留给启动时固定窗口集合的场景。
- Win32 聚焦请求在恢复前台后重新解析输入 owner；存在可聚焦原生弹层时焦点落到弹层，
  没有弹层才回主窗。IME 状态记录来源 HWND 与单调 epoch，旧弹层迟到的
  `WM_IME_ENDCOMPOSITION` 不会清掉新焦点组字。
- Win32 原生弹层处理自己的 `WM_DPICHANGED`，几何仍由 `UiTree` layer rect 单一所有；
  渲染阶段按新 scale 重建字体/表面，避免主窗与弹层共用创建时 DPI 快照。
- 指针捕获按主树/浮层 owner 区分；X11 主窗 grab 在帧边界 Ungrab+Sync 后清状态，
  冲突时按 20 ms→500 ms 退避恢复，不在弹层 owner 下误抓主窗。
- 已归档的真实窗口回归包括 Win32 `native_popup_win32` **24 passed**（双窗口焦点、
  旧弹层迟到 IME END、弹层自身 DPI），X11 `real_window` **72 passed / 2 ignored**，
  `session_runtime --ignored` **3 passed**（20 轮 open/close，验证 XID、root children、
  grab 与线程数回落）。

证据：[M2 Linux 15 步日志](evidence/cross-platform/linux-verify-2026-12-08-m2-isolation.log)。

## 主线四：M3 产品组件

`y901-widgets` 根级与 `y901::prelude` 新增四个主控件；配套类型仍从
`y901_widgets` 根级导出：

- `CommandPalette` / `PaletteCommand`：键盘优先的命令检索、过滤、上下选择、Enter 执行、
  无结果态、禁用项、虚拟 OPTION 与焦点归还；快捷键打开仍由应用层处理。
- `ToastQueue` / `Toast` / `ToastAction` / `ToastKind`：队列上限、可见上限、超时、
  手动关闭、动作按钮与 ALERT 虚拟语义。空队列不再拦截底层点击。
- `DatePicker` / `Date`：纯 Rust 公历日期、真实日期校验、最小/最大边界、跨月/跨年
  导航、键盘日历和 COMBOBOX + grid/CELL 语义。
- 增强可编辑 `Table`：`editable(true)`、`edit_command`、`cell_validator`、
  `begin_cell_edit` / `commit_cell_edit` / `cancel_cell_edit`、Enter/F2 进入、
  Enter/Tab 提交、Esc 取消与 IME 缓冲。

聚焦测试：CommandPalette **15**、ToastQueue **18**、DatePicker **23**、
Table **73**。综合示例为
`cargo run -p y901-shell --example product_components`。

已知组件边界：Toast 多卡片间隙仍位于并集包围盒内；程序化
`Table::commit_cell_edit()` 不发命令；Tab 提交后只移动活动格，不自动进入下一格编辑；
过滤后 Tab 焦点恢复已修复；双击进入编辑已实现（400ms 同格推断，不读取系统双击
间隔，也不按字符定位）；窄列中的校验错误文字可能被裁剪。

## 主线五：M4 参考应用与发布准备

`examples/workbench` 是独立 Cargo 工程，只直接依赖 `y901`。桌面端通过
`run_session` 打开主工作区、检查器、偏好设置三个窗口，Web 端复用同一业务构建函数
并降级为单窗口。应用组合 CommandPalette、可编辑 Table、ToastQueue、
FormField/TextInput 与 DatePicker。

- 独立 manifest：fmt、**9/9** 单测、`clippy -D warnings`、wasm32 `cargo check`
  全部通过。
- Linux Xvfb：三个真实 X11 窗口启动，尺寸 **1080x720 / 460x320 / 460x420**，
  首帧约 **265.8 / 359.8 / 410.1 ms**，SoftBackend + MIT-SHM，截图非黑屏。
- Windows 三窗口视觉/交互走查完成（Windows 11 build 26200、125% DPI）：命令面板、
  空名称校验、保存任务、F1 聚焦、关闭/重开检查器与偏好同步均通过；修复了
  `WM_NCCREATE` 丢失窗口标题的缺陷，并新增 `window_caption_uses_options_title`。
- Web：Workbench smoke PASS，完整 `web-smoke.ps1` 末行 `WEB SMOKE: PASS`；
  WebGL wasm **1,133,829 / 1,245,184 B**。CommandPalette 真实 Chrome DOM 为
  `dialog > textbox#search + listbox#listbox > option`，`listboxParent=workbench.palette`、
  `directOptions=0`、`listboxOptions=4`。

证据：[Linux Xvfb](evidence/cross-platform/workbench-linux-xvfb-2026-12-08.log)、
[Windows 走查](evidence/cross-platform/workbench-windows-visual-2026-12-08.log)、
[Workbench Web](evidence/cross-platform/workbench-web-smoke-2026-12-08.log)、
[完整 Web smoke](evidence/cross-platform/web-smoke-2026-12-08.log)、
[Palette ARIA](evidence/cross-platform/workbench-web-smoke-2026-12-08-palette-aria.log)、
[CI `81bdd93`](evidence/ci-81bdd93-2026-12-08.log)。

## 公开 API 与行为变化

| 变化 | 0.12 | 0.13 | 迁移影响 |
|---|---|---|---|
| 焦点结果 | `set_focus` 返回 `bool` | 返回 `Result<(), FocusError>` | 所有调用点必须处理 `NotFound` / `NotFocusable` / `Vetoed` |
| 图集提交 | 后端可从字体引擎取脏区 | `AtlasDelta::commit(font)` 是唯一生产入口 | 后端停止调用 `take_dirty()`；消费方不得重排、合并或过滤已提交更新 |
| 帧结构 | `Frame` 没有图集尺寸契约 | `Frame.atlas_size` / `atlas_updates` / `atlas_reset` | 结构体字面量需补字段；未知尺寸填 `0` |
| GPU 元数据 | 无 `atlas_size` | `GpuFrameMeta.atlas_size` | 消费 GPU 帧元数据的代码需读取/补齐 |
| shaped 垂直偏移 | 字体 Y-up 原值 | 屏幕 Y-down 值 | 自定义渲染器不要再次取负 |
| 窗口身份 | `run_many` 使用 `usize` 索引 | `run_session` 使用稳定 `WindowId` | 运行期窗口集合改用会话 API；固定集合仍可用 `run_many` |
| 产品组件 | 无 | `CommandPalette`、`ToastQueue`、`DatePicker`、可编辑 `Table` | additive；可从 prelude 导入，默认依赖图不变 |

完整替换代码与错误处理见 [MIGRATION_0.13.md](MIGRATION_0.13.md)。

## 兼容性

- MSRV 保持 Rust **1.92**；没有新增默认运行时依赖，默认 `y901` 仍不依赖
  `y901-extras`、平台后端或 C/C++ 构建链。
- 本版是 0.12 之后的 pre-1.0 minor，但 `set_focus`、`Frame` 图集字段和窗口会话
  是源码级 breaking changes；请按迁移文档逐项处理，不要只升级版本号。
- `shaping`、`a11y` 等 feature 的启用方式保持不变；`web-editable-mirror` 仍是
  默认关闭的实验切片。
- 最终 `cargo semver-checks` 对 `v0.12.0` 的发布结果已归档：196 checks /
  196 pass / 57 skip，`no semver update required`；12/12 packaging 同时通过。

## 平台支持与未承诺边界

| 平台 | 0.13 状态 | 本版明确不承诺 |
|---|---|---|
| Windows 10/11 x86_64 | T1；Win32 + D3D11/Soft；原生弹层、会话焦点、IME 来源隔离与弹层 DPI 回归已跑 | 真实 IME 候选窗、物理跨显示器 DPI、真人读屏听感仍未验收 |
| Linux/X11 x86_64 | T2；X11 真服务器 + Xvfb；窗口会话、grab 恢复与 XID/线程回收已跑 | 真实 WM/EWMH 装饰、多显示器时序、真实 IBus/硬件 IME 仍需手工验收 |
| Web / wasm32 | T3；Canvas2D/可选 WebGL2；完整 Chrome smoke 与 Workbench 单窗口路径 PASS | 不追平桌面；`run_session` 不支持；候选窗钉位、跨引擎真实 IME、真人读屏不等同桌面能力 |
| macOS / Wayland / Safari / iOS / Android | 不在 0.13 范围 | 无后端、无构建或产品承诺 |

跨窗口剪贴板与拖放只承诺平台级 HWND/XDND 语义；0.13 没有进程内跨窗口 drag payload。
Toast、Table 等组件的已知边界见上节。Web 的 `web-editable-mirror` 仍是默认关闭的
实验切片，不属于 0.13 主线承诺。

## 验证快照

以下数字按证据口径分开记录，不把脏工作树、CI 的 `-SkipGpu` 结果或不同平台阶段混写：

| 证据 | 结果 | 适用性 |
|---|---|---|
| Windows M2 干净树 `de38732` | 2191 passed / 101 ignored / 269 targets；include-ignored 2292；Linux 2126 / 44 / 269 | 历史 M2 门禁，非 M4 最终树 |
| Windows M3 干净树 `9c3435d`/相关候选 | 2269 passed / 101 ignored / 269 targets；include-ignored 2370 | M3 组件阶段 |
| Linux M3 干净树 `894507f`（历史） | 2204 passed / 44 ignored / 269 targets；15/15 步 `EXIT_0`、`SKIP_COUNT=0` | M3 历史干净树证据 |
| Linux 发布候选干净树 | 2230 passed / 44 ignored / 269 targets；15/15 步 `EXIT_0`、`SKIP_COUNT=0` | `HEAD=cf800c0`、`WORKTREE_DIRTY=0` |
| Windows 发布候选干净树 | 2305 passed / 101 ignored / 269 targets；include-ignored 2406；inventory 232/2397 | 代码候选 `543cb2f`；`numbers.txt` 绑定 `HEAD=543cb2f`、`WORKTREE_DIRTY=0` |
| Windows 性能门禁（干净树） | 默认 9/9 PASS；1080p 帧 D3D11/Soft 各 60 帧 × 3 轮 Strict PASS；跨轮最大 spread 2.46% / 23.09%（阈值 100%） | 当前本机 RTX 4060 Laptop；`HEAD=4010784`、`WORKTREE_DIRTY=0` |
| Web release 四 bundle（干净树） | default 1,062,110 B；a11y 1,265,277 B；shaping 1,779,497 B；WebGL 1,133,851 B，全部在预算内 | 同次 release 构建并独立复查；`HEAD=519b247` |
| crates.io 打包预检（干净树） | 12/12 crate 均可打包 | 未上传；`HEAD=eab29f5` |
| API 兼容性（干净树） | `cargo semver-checks` 对 `v0.12.0` exit 0，196 checks / 196 pass / 57 skip，`no semver update required` | `HEAD=4c556de` |
| 依赖策略（干净树） | `cargo deny check`：advisories / bans / licenses / sources 全 OK | GitHub 443 不可达时通过本地 `cargo-audit` 缓存镜像完成（`c12b32d`，2026-12-08 09:22 +0100） |
| Web 跨浏览器出货路径（工作树） | Firefox 159.0 / WebKit 27.2 执行完成；`PASS (NON-RELEASE)`，`releasePass=false` | 唯一跳过 Playwright 无法模拟的 `fullscreen.no-gesture`；WebKit 非 Safari/macOS |
| Workbench Web 复测（工作树） | 真实 Chrome 单窗口、表格、Ctrl+K 与 ARIA PASS | wasm32 debug，NON-RELEASE |
| Win32 UIA 原生弹层 | 9/9 PASS | 当前本机真实窗口 smoke |
| GitHub CI `81bdd93` | 11/11 success | 含 Windows gate（`-SkipGpu`）、Linux Xvfb、Workbench、Web ARIA、packaging、deny、semver |

关键证据：
[Windows 本机严格门禁](evidence/gate-543cb2f-web-a11y-2026-12-08.log)、
[Win32 UIA](evidence/a11y-smoke-2026-12-08.log)、
[NVDA 音频/ASR](evidence/cross-platform/a11y-nvda-audio-windows-2026-12-08.log)、
[Linux 15 步](evidence/cross-platform/linux-verify-2026-12-08.log)、
[CI `81bdd93`](evidence/ci-81bdd93-2026-12-08.log)、
[性能门禁](evidence/performance/perf-gate-2026-12-08-0.13-release.log)、
[1080p 三轮](evidence/performance/perf-frame-1080p-2026-12-08-0.13-release.log)、
[Web release 体积](evidence/wasm-budgets-2026-12-08-0.13-release.log)、
[12/12 打包预检](evidence/packaging-0.13-release-2026-12-08.log)、
[semver-checks](evidence/semver-checks-v0.12.0-2026-12-08-0.13-release.log)、
[cargo-deny](evidence/cargo-deny-online-mirror-2026-12-08-0.13-release.log)、
[跨浏览器](evidence/cross-platform/web-cross-browser-2026-12-08-0.13-quality.log)、
[Workbench Web](evidence/cross-platform/workbench-web-smoke-2026-12-08-0.13-quality.log)、
[测试清单](evidence/test-inventory.txt)、
[当前数字快照](evidence/numbers.txt)。

托管 Windows runner 没有硬件 GPU，CI 的 Windows gate 使用 `-SkipGpu`；本机严格门禁
`gate.ps1 -ReleaseEvidence -WebSmoke -A11ySmoke`（未传 `-SkipGpu`）在干净候选
`543cb2f`（证据提交 `8b67733`）上输出
`GATE OK`，`WORKTREE_DIRTY=0`。

## 发布结果

- crates.io：12/12 crate 均为 `0.13.0` 且 `yanked=false`；
  [publish](evidence/publish-v0.13.0-2026-12-08.log)、
  [registry API](evidence/crates-io-v0.13.0-2026-12-08.log)。
- 下游 consumer：仓库外工程从 crates.io 解析 `y901 = "0.13.0"` 并编译通过；
  [consumer](evidence/downstream-consumer-v0.13.0-2026-12-08.log)。
- docs.rs：12/12 crate 的 `0.13.0` 页面返回 HTTP 200，`y901` builds 显示
  `All builds succeeded`；[docs.rs](evidence/docsrs-v0.13.0-2026-12-08.log)。
- GitHub CI：发布提交 `ec14cf3` 的运行 `48052302386` 为 11/11 success；
  [CI](evidence/ci-ec14cf3-2026-12-08.log)。
- GitHub Release：`v0.13.0` 已创建，验证为非 draft/prerelease；
  [GitHub Release](https://github.com/901548/y901/releases/tag/v0.13.0)、
  [证据](evidence/github-release-v0.13.1-2026-12-08.log)。
- **已知发布缺陷**：crates.io 包内 README 仍是 0.12.0 安装片段和
  “not published” 链接；已通过 [v0.13.1](RELEASE_NOTES_v0.13.1.md)
  重新发布修正，0.13.0 不重发、不移动 tag。

剩余手工验收仍为：Win32 真实输入法候选窗、物理跨显示器 DPI；X11 真实
WM/EWMH 装饰与多显示器时序；真人读屏器主观走查；`multi_window` 人工外观走查。
