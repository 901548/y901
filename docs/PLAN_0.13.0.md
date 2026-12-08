# Y901 0.13 开发路线图

> 状态：M0–M4 完成，0.13.0 已于 2026-12-08 发布（12/12 crate、docs.rs、
> consumer 与 GitHub Release 均验证）。代码候选为 `543cb2f`；Windows 数字/门禁、
> Linux、性能、打包、Web 预算、semver-checks 与在线 advisory 检查分别绑定
> `543cb2f` / `8b67733` / `cf800c0` / `4010784` / `519b247` / `4c556de`，
> 全部 `WORKTREE_DIRTY=0`。当前 `0.13.1` 是仅修复 crates.io README/元数据的
> 补丁版，不改变 API 或行为；工作区版本为 `0.13.1`，MSRV 仍为 Rust `1.92`。
> Windows 三窗口视觉/交互走查已完成（截图 + 合成输入，修掉 Win32 标题栏空白）；
> 真实输入法/物理跨显示器/真人读屏仍为手工项。`v0.13.0` annotated tag 已推送；
> `0.13.1` 已发布（12/12 crate、consumer、docs.rs 与 readiness 均通过）。
> `crates/y901-widgets/src/table.rs` 组件改动已纳入代码候选并通过上述干净树门禁；
> 当前不再有未决的代码实验。
> 起点：0.12.0 已发布（代码候选 `be8634e`、证据/tag 提交 `923b917`、
> tag object `3924ccad`），工作树干净，`main` 由 docs-only 提交维护。
> 主题：**Product Performance & Application Shell**
> 目标：从“控件齐全、平台可跑”推进到“应用团队可以依赖的桌面 GUI 底座”。

## 0. 结论先行

0.12 已经补齐复杂文本、原生弹层、开发者调试面、无障碍镜像和第一轮性能守卫。
0.13 不应该继续按“再加一个控件”的方式扩张，而应解决三个会阻止应用长期使用的问题：

1. **契约债会继续制造错误用法**：`set_focus` 只返回 `bool`、`Pending.dead` 可被外部
   误写、`Frame.atlas_updates` 在不同后端语义不一致。
2. **性能数字还没有变成持续门禁**：1080p、10k/50k 节点、图集压力和文本布局已有
   单次基准或局部断言，但还没有统一的回归预算、分阶段报告和负向自检。
3. **多窗口仍只是“并行起多个独立窗口”**：窗口只有启动时的序号，缺少稳定的
   `WindowId`、运行期开关窗口、窗口级焦点/IME/弹层/DPI 所有权和统一应用会话。

因此 0.13 的主线是：

> **先清掉 API 与渲染契约债，再把性能变成会变红的门禁，最后用应用外壳、少量产品
> 组件和一个只依赖公开 API 的参考应用证明框架真的能承载产品。**

本文档是 0.13 的唯一当前计划。`docs/PLAN_0.12.0.md` 已完成，只保留为历史记录；
0.12 的 M5 Web 实验项仍是默认关闭的可选切片，不进入 0.13 主线承诺。

## 1. 起点与判定依据

### 1.1 已确认基线

| 项 | 0.12.0 发布树 |
|---|---|
| 测试 | Windows **2165 passed / 97 ignored / 266 targets**；`--include-ignored` **2262 passed** |
| Linux | **2105 passed / 40 ignored / 266 targets**，15 步全 `EXIT_0`、`SKIP_COUNT=0` |
| 测试清单 | **230 binaries / 2253 tests** |
| 发布 | crates.io 12/12、docs.rs 12/12、独立 consumer、GitHub Release 全部通过 |
| 平台 | Windows/D3D11 T1、Linux/X11 T2、Web/wasm T3 |
| 像素基线 | `0xF7455CCE7781A864` @ `400x220` |
| Web release 体积 | `www/pkg` 1,210,753 / 1,310,720 B；`www/pkg-webgl` 1,302,167 / 1,310,720 B |

测试与发布证据以 `docs/evidence/` 下的 0.12 最终日志为准。本文不把旧版本数字、
CI 的 `-SkipGpu` 结果或 Web 实验页结果当作 0.13 的验收证据。

### 1.2 现有能力不是短板

当前通用组件已经覆盖 Button、TextLabel、RichText、TextInput、TextArea、Checkbox、
RadioGroup、Switch、Slider、NumberInput、ComboBox、Menu/MenuBar/ContextMenu、
Dialog、Table、ListView、TreeView、Tabs、ScrollView、SplitView、Form/FormField、
Image、Alert、Badge、EmptyState、ErrorState、ProgressBar、Skeleton、Spinner、
Tooltip 和 Popover。0.13 不需要再证明“控件数量”，而要证明这些能力能组合成
长期维护的应用。

### 1.3 真实缺口

| 缺口 | 0.12 现状 | 0.13 处置 |
|---|---|---|
| API 失败语义 | `UiTree::set_focus` 返回 `bool`，无法区分 NotFound / NotFocusable / Vetoed | M0 改为 `Result<(), FocusError>`，RPC 映射明确错误码 |
| 图集契约 | D3D11 由 `TextEngine::sync_atlas()` 内部更新并忽略 `Frame.atlas_updates`，其他后端从 Frame 更新 | M0 统一“唯一图集更新来源”，用 parity 测试锁住 |
| 公开可变状态 | 0.12 文档把 `Pending.dead` 写成公开可变字段；0.13 复核确认当前源码没有连接层，旧 TODO 失效 | 归档旧 TODO；若未来重新引入则私有字段 + 只读访问器 + 测试专用构造 |
| 零宽字符 | cell 路径跳过，文本绘制 `span.max(1)` 会推进一格 | M0/M1 统一宽度推进规则，保留防死循环保护 |
| 垂直字形补偿 | `glyph_offset` 只处理水平居中 | M1 先审计真实字体，再补垂直补偿与像素回归 |
| 性能回归 | 已有 1080p、布局、图集、分配基准，但分散在不同脚本/测试 | M1 建立统一 recurring budget、分阶段 JSON 和负向自检 |
| 多窗口 | `run_many` 只能接收启动时的 `Vec<Options>`，窗口身份是索引，跨窗口无协调层 | M2 引入稳定 `WindowId` 与应用会话 API，支持运行期开/关窗口 |
| WebGL 体积 | release 只剩约 8.5 KiB 余量 | M1 先瘦身，至少回收 64 KiB 后才允许新增 WebGL 代码 |
| Web A11y | `web-editable-mirror` 是默认关闭实验，跨引擎真实 IME、跨引擎剪贴板和真人读屏走查仍缺 | 保持在 M5 边界外；0.13 不扩大 Web 产品承诺 |

## 2. 0.13 发布目标

0.13.0 只有在以下五类结果同时成立时才可发布：

1. **API 可解释**：焦点失败、图集更新、零宽文本和窗口身份都有单一公开契约；
2. **性能可回归**：1080p、10k/50k 节点、图集压力和 Web release 体积能在一条命令里
   复跑，超过预算必须变红；
3. **应用外壳可用**：同一进程可稳定创建、关闭和重建多个窗口，窗口间焦点、IME、
   弹层和 DPI 不串；
4. **产品组件有质量线**：新增组件必须同时具备键盘、语义、禁用态、主题、缩放、
   示例和测试；
5. **参考应用可交付**：一个只依赖 `y901` 公开 API 的多窗口应用能在 Windows、
   Linux/X11 和 Web 单页路径上构建或运行，并进入发布证据。

## 3. 里程碑

### M0：契约清债与 API 收口（3–5 个开发日）

目标：在加新功能前，先把会误导应用开发者的公开契约修好。M0 不与性能优化混在
同一个提交里。

#### 工作项

- **焦点结果类型**
  - 在 `y901-ui` 增加：
    ```rust
    pub enum FocusError {
        NotFound,
        NotFocusable,
        Vetoed,
    }
    ```
  - `UiTree::set_focus` 改为返回 `Result<(), FocusError>`；没有旧焦点时
    `set_focus(None)` 返回 `Ok(())`，但旧焦点拒绝失焦时仍返回
    `Err(FocusError::Vetoed)`。
  - 更新 Tab 遍历、模态聚焦、Form 校验聚焦、RPC `focus`、示例和全部测试调用点；
    RPC 分别映射 404 / 400 / 409，不再统一输出 “focus vetoed”。
  - 不保留“旧 bool API + 新 Result API”两套入口；在 `MIGRATION_0.13.md` 给出迁移片段。

- **图集更新契约**
  - 先写设计记录，明确字形光栅化、图集分配、脏区产生和图集上传的唯一所有者。
  - 二选一后统一实现：`Frame.atlas_updates` 是唯一来源，或后端通过统一
    `GlyphProvider` 获取更新；不能再让 D3D11 和 RecordingBackend 对同一帧报告不同
    更新数量。
  - D3D11、X11/GLES、Web/WebGL 和软后端都要在契约文档里标明自己走哪条路径。

- **公开状态收口**
  - `Pending.dead` 改为私有；增加只读 `is_dead()`。
  - 测试需要构造断连时使用 `#[doc(hidden)] mark_dead_for_test()`，不暴露生产写入口。

- **文字宽度与字形偏移**
  - 定义 `advance_cells(char)` 的统一契约：零宽字符不推进格，但由独立循环上限
    防止死循环；控制字符的兜底规则写进文档和测试。
  - `place_cell`、`draw_text`、`measure_text` 和 shaped 路径共用该契约。
  - `glyph_offset` 增加垂直方向审计；只有存在真实字体差异时才实现补偿，并加入
    软渲染/D3D11 像素回归，不用“看起来更居中”代替测量。

- **文档与流程**
  - 新增 `docs/MIGRATION_0.13.md`。
  - 清理 `HANDOFF.md` 中仍把 0.11 当当前基线的段落。
  - 建立 GitHub milestone `0.13.0 — Product Performance & Application Shell`；
    M0 每项契约债建一个 issue，完成标准写测试名和证据文件。

#### 验收

- 新增 `FocusError` 四条负向测试：不存在、不可聚焦、被 veto、同 id no-op；
- 去掉 `FocusError` 分支或把 `Vetoed` 改成 `NotFound` 时测试必须红；
- 同一帧 fixture 下，D3D11 与 RecordingBackend 的 atlas 更新数量和矩形一致；
- 零宽/组合字符在 cell 与文本路径的推进结果一致，且有防死循环测试；
- `cargo doc`、`missing_docs`、全 workspace 测试和架构门禁通过；
- `HANDOFF.md`、`STATUS.md`、README 与 ROADMAP 都指向本计划。

#### 完成情况（2026-12-07）

- [x] `FocusError` + `set_focus -> Result`，迁移说明与 10 条焦点语义测试已落地。
- [x] `AtlasDelta` 单一提交点；D3D11 原生路径与 `RenderBackend::present(Frame)`
  共用 `sync_atlas` / `plan_atlas_upload`；RecordingBackend 对拍测试通过。
- [x] 图集契约设计记录：[`design/glyph-atlas-contract.md`](design/glyph-atlas-contract.md)。
- [x] 零宽推进统一：cell / measure / draw / shaped 均为 0 推进；终端组合字符
  附着仍作为独立能力项。
- [x] shaped `y_offset` 已从字体 Y-up 翻转为屏幕 Y-down；`glyph_top` 无需改动。
- [x] `Pending.dead` 旧 TODO 已确认失效并归档为历史说明。
- [x] 全量 Windows 复核 **2179 passed / 0 failed / 97 ignored / 266 targets**，
  `--include-ignored` **2276 passed / 0 failed**；测试清单 **230 binaries /
  2267 tests**，fmt / clippy / missing_docs / rustdoc / doc-links 均通过。
  干净树证据绑定代码候选 `460ff36`，见 [numbers.txt](evidence/numbers.txt)。

### M1：渲染与缩放性能门禁（2–3 周）

目标：把“某次跑得不错”变成“每次合并都能证明没有明显退化”。

#### 工作项

- **统一性能入口**
  - 扩展 `scripts/perf-gate.ps1`，覆盖：
    - 1080p full refresh / partial dirty / static frame；
    - 10k 与 50k 节点首次布局、增量布局、命中测试、焦点遍历；
    - shaped/bidi 文本测量与大文本控件；
    - 图集压力、热集重光栅化、上传次数；
    - Web release wasm 体积（WebGL 包必须单独列预算）。
  - 输出人类可读摘要和稳定 JSON；网络/依赖错误必须与性能退化分开报告。
  - 预算不是跨机器跑分承诺：T1 在固定基线机上使用绝对 p95 预算，CI 使用同一
    机器类别和连续三轮稳定性检查；其他机器允许 `-NoEnforce` 只取数字，但不能
    冒充发布证据。
  - 每个强制阈值配套一个 `SelfTest`，故意把预算调低时脚本必须非零退出。

- **分阶段统计**
  - 统一 `RenderStats` 的事件翻译、布局、语义、命令生成、后端提交、图集上传、
    present 和总 wall 字段。
  - 无法测量的阶段明确写 `unavailable`，不得把 `present` 返回当成 DWM 合成完成。
  - `Y901_PROFILE`、桌面调试快照和 Web debug 继续共用同一 schema。

- **真实优化**
  - 合并重复图集脏区，避免同一字形在一帧内重复光栅化/上传。
  - 检查 partial frame 的 damage 合并、裁剪和重复 clear，禁止退回整屏刷新。
  - 对 10k/50k 节点树的布局缓存、焦点收集、语义快照和命中测试做复杂度守卫，
    禁止 O(n²) 回归。
  - 以测量结果决定是否优化；不为“性能”重写稳定渲染器。

- **Web 体积**
  - 在新增 WebGL 能力前先回收至少 64 KiB：目标
    `www/pkg-webgl <= 1,245,184 B`，并保留可解释的 headroom。
  - 记录瘦身来源（启用特性、重复代码、调试字符串、未用绑定、wasm-opt 参数），
    不以删除必要诊断能力换体积。
  - 默认 `www/pkg`、`pkg-a11y`、`pkg-shaping` 各自继续保留独立预算。

#### 验收

- `perf-gate.ps1` 连续三轮通过，且三次 p95 波动在约定范围内；
- 10k/50k 节点布局、命中、焦点和语义操作有独立预算，不再是单次打印；
- D3D11 partial/full/static 三场景都有分阶段 JSON；
- 默认路径像素哈希保持不变；任何有意变化必须附 diff 图和说明；
- WebGL release 包至少回收 64 KiB，否则 M1 不算完成；
- 性能门禁的负向自检失败路径有日志，不允许“0 tests PASS”。

#### 完成情况（2026-12-07，完成）

- **统一入口**：`perf-gate.ps1` 默认 `all` 现在覆盖 render stats、grid、
  layout、dirty、soft fill、tree ops、shaped/bidi text 与 atlas pressure；
  1080p frame 保持显式 `-Only frame`（真实窗口较慢），子脚本 `exit 2` 仍
  归环境/dependency，不冒充性能退化。
- **1080p 三场景 + 三轮稳定性**：frame JSON 升到 schema v2，新增
  `static_frame`；无脏区帧必须是 `RenderOutcome::Skipped`、`frame_skipped=true`、
  `damaged_pixels=0`，且所有阶段保持未测量。60 帧 × 3 轮 Strict 门禁 PASS：
  D3D11 full p95 8.05–8.43 ms / partial 8.09–8.34 ms / static 0.1–0.2 µs；
  Soft full 5.15–7.57 ms / partial 0.056–0.127 ms / static 0.1 µs。相对波动
  D3D11 最大 **4.57%**、Soft full **33.47%**；亚毫秒场景改用 **500 µs** 绝对
  抖动上限（Soft partial 实测 71.6 µs），static 不再被 0.1→0.2 µs 的计时粒度
  误判成“100% 回归”。
- **shaped/bidi 文本预算**：`soft_text_perf` 五个场景输出稳定
  `SHAPED_TEXT_PERF_JSON`（sized/shaped × clip、重复 measure）；21 轮实测
  shaped no clip p95 **1.375 ms**、shaped clip **1.248 ms**、重复 measure
  **0.182 µs**，Strict 预算分别为 **4 ms / 4 ms / 2 µs**；
  `perf-shaping.ps1 -SelfTest` 覆盖缺场景、超预算、百分位不单调、drawOps=0、
  缺字段、重复/缺失 JSON 行。
- **图集压力/热集/上传次数**：`ATLAS_PRESSURE_JSON` 升到 schema v3，
  `LIMITS` 增加 `max_upload_batches_per_frame=1`、
  `max_upload_bytes_per_frame=81_920`、`max_reset_batches=0`；112 帧严格
  实测 336 次 `take_dirty`、110 个非空上传批次、422 个更新、648,901 脏像素、
  2,595,604 B 上传、reset 0、热集像素不匹配 0，单帧峰值 1 批 / 5 矩形 /
  67,648 B。`perf-atlas.ps1 -SelfTest` 覆盖 schema、热集脏区、LIMITS、上传
  超限、缺/重复 JSON 与 0 tests。
- **WebGL 体积**：release bindgen 去掉 wasm name/producers 段，WebGL bundle
  **1,306,673 → 1,133,002 B**（回收 **173,671 B**），预算降到
  **1,245,184 B**，留 **112,182 B** headroom；`web-smoke` 构建后强制复查，
  `check-wasm-budgets.ps1 -SelfTest` 覆盖解析与零/负/超限/精确边界。
- **实测总门禁**：默认 `perf-gate.ps1 -Offline` **9/9 PASS**；frame
  `-Rounds 3 -Strict` PASS；全部子脚本 `-SelfTest` PASS；默认测试清单仍为
  2179 passed / 98 ignored / 267 targets（本轮只改既有 ignored 基准与脚本，
  未新增测试函数）。

### M2：桌面应用外壳与多窗口会话（3–4 周）

目标：把“能并行打开几个窗口”升级为“应用可以管理窗口生命周期”。

> 状态（2026-12-08）：**核心契约、Win32/X11 动态窗口生命周期、聚焦、
> 焦点/IME/弹层/DPI 隔离及 Windows/Linux 全量门禁已验证；示例人工外观、
> 真实输入法/物理跨显示器与跨窗口拖放 payload 仍属后续工作**。
> `WindowId` / `SessionHandle` / `WindowRequest` / `SessionEvent` /
> `SessionError`、会话协调器、`run_loop_with_session` 与 Web unsupported
> 已进入工作树；Win32/X11 的 `run_session` / `request_focus`、平台会话测试、
> shell 重导出和 `multi_window` 会话示例也已落盘。Win32 真窗口与 X11 Xvfb
> 已跑通动态开关窗和聚焦；Win32 焦点/IME/原生弹层 DPI 与 X11 grab/XID/
> root children 隔离已补真实回归。干净树候选 `de38732` 上 Windows 完整门禁
> 与 Linux 15/15 步验收均已通过；跨窗口拖放只保留平台级语义，示例人工外观
> 与真实硬件输入法/DPI 验收尚未完成。

#### 契约设计

在 `y901-runtime` 定义平台无关身份，并由 `y901-shell` 重导出给应用；核心 API
已按下面的形状落盘：

```rust
pub struct WindowId(u64);

pub enum WindowRequest {
    Open { id: WindowId, options: Box<Options> },
    Close(WindowId),
    Focus(WindowId),
    Quit,
}

pub struct SessionHandle { /* cloneable, session-scoped */ }

impl SessionHandle {
    pub fn open(&self, options: Options) -> Result<WindowId, SessionError>;
    pub fn close(&self, id: WindowId) -> Result<(), SessionError>;
    pub fn focus(&self, id: WindowId) -> Result<(), SessionError>;
    pub fn quit(&self) -> Result<(), SessionError>;
    pub fn drain_events(&self) -> Vec<SessionEvent>;
}
```

具体命名可在设计评审中调整，但必须满足：

- `WindowId` 在应用会话内稳定、不复用；索引 `usize` 只作为内部工厂顺序，不再作为
  公开身份；
- 应用会话只拥有窗口生命周期、路由和错误，不托管业务共享状态；
- 每个窗口仍拥有自己的 `Host` 和 `UiTree`，跨窗口业务通信由应用层显式定义；
- Web 保持单 page/canvas，多窗口请求返回明确的 unsupported 错误；
- 平台句柄（HWND/XID/canvas）不泄漏到 `WindowId` 或组件 API。

#### 已完成的契约与核心代码

- [x] `WindowId`：从 `1` 单调分配、会话内不复用、`0` 无效、不暴露平台句柄。
- [x] `SessionHandle` 请求模型：`open` / `close` / `focus` / `quit` /
  `drain_events`。
- [x] `SessionError` 与 `SessionEvent`：区分同步提交失败、异步开窗失败、
  窗口结束和聚焦请求失败（含未送达与平台聚焦 API 错误）。
- [x] `run_with_spawner` 会话协调器：初始窗口、运行期请求、关闭注入、错误聚合、
  最后一个窗口退出后结束。
- [x] `PlatformRuntime::run_session` 默认契约与
  `run_loop_with_session` / debug 会话循环；`WindowBackend::request_focus`
  作为后端聚焦钩子。
- [x] `y901-shell` 重导出 `SessionHandle` / `WindowId` / `SessionEvent` /
  `SessionError` / `WindowRequest`，应用不必直接依赖 runtime 类型路径。
- [x] Win32：`Win32Runtime` 实现 `SessionSpawner` / `run_session`，每个窗口
  独立线程，`request_focus` 调用平台前台/焦点请求。
- [x] X11：`X11Runtime` 实现 `SessionSpawner` / `run_session`，窗口线程复用
  DPI/字体/IBus/原生弹层初始化，`request_focus` 走 EWMH
  `_NET_ACTIVE_WINDOW` 并以 `SetInputFocus` 回退。
- [x] 核心会话测试：`y901-runtime` id 唯一性、动态关闭/事件、Focus/Close
  控制注入通过。
- [x] Win32 真窗口动态生命周期：`cargo test -p y901-backend-win32 --test
  session_runtime` **2 passed**；实际打开 3 窗、关闭中间窗、动态开第 4 窗、
  全部收尾，并验证工厂 panic 带 `WindowId` 返回错误。
- [x] X11 真 X 服务器：WSL + `xvfb-run` 下动态开关窗、A/B 焦点切换与
  **20 轮 open/close** 通过；20 轮后 `/proc/self/task` 线程数 8→2。
- [x] Win32 隔离：`native_popup_win32` **24 passed**；会话级聚焦优先当前
  可聚焦原生弹层；IME 按来源 HWND + 单调 epoch 隔离，旧弹层迟到
  `WM_IME_ENDCOMPOSITION` 不清新焦点；弹层自身 `WM_DPICHANGED` 在渲染阶段
  重建字体/刷新表面，几何仍由 `UiTree` layer rect 主导。
- [x] X11 深水区：主窗口 grab 改为帧边界 Ungrab+Sync，冲突后按退避恢复；
  `real_window` **72 passed / 2 ignored**，`session_runtime --ignored`
  **3 passed**；每轮关闭后验证主窗 + 原生弹层 XID 消失、root children
  回基线、grab 可用。
- [x] 跨窗口拖放边界：Win32 `WM_DROPFILES` 与 X11 XDND 都是平台/窗口级，
  会话层没有进程内 payload；已在设计文档写明应用层共享模型或 OS 拖放路径。
- [x] `multi_window` 示例改为三窗口应用会话：主窗口、偏好窗口、检查器，
  支持 `Ctrl+N` / `Ctrl+W` / `Ctrl+Q` 和 `F1` / `F2` 聚焦。
- [x] Web 明确返回 unsupported；多个 canvas runtime 不冒充同一会话。
- [x] 设计记录：[design/multi-window-session.md](design/multi-window-session.md)。
- [x] `y901-runtime` 会话模块内已有 id 唯一性和动态关闭/事件单测落盘；
  只作为核心契约测试，不作为平台验收。

#### 待完成

- [ ] Win32 真实输入法/物理跨显示器：当前 IME/DPI 新回归使用合成
  `WM_IME_*` / `WM_DPICHANGED` 与 forced-soft；真实输入法候选窗、D3D 跨
  物理显示器仍需硬件环境验证。
- [ ] X11 真实窗口管理器：Xvfb 下的 grab/XID/root children 已通过，但
  EWMH 聚焦、真实 WM 装饰/多显示器时序未覆盖；多窗口 DPI 只报告 X11 可用
  信息，不虚构每显示器协议。
- [ ] 每个窗口的剪贴板与跨窗口拖放：当前边界是平台级；若后续提供进程内
  payload，必须单独立契约与测试，不能混入 M2 已完成项。
- [ ] `multi_window` 人工验收：三窗口、关闭中间偏好窗口、运行期新建/关闭、
  `F1`/`F2` 聚焦和 `Ctrl+Q` 否决路径。
- [ ] 参考应用人工验收：只依赖公开 API 管理窗口，不直接依赖平台 backend。
- [x] 平台门禁与证据（2026-12-08，`de38732`）：Windows 完整 `GATE OK`
  （2191/101/269，include-ignored 2292，inventory 232/2283）；Linux
  15/15 步 `EXIT_0`、`SKIP_COUNT=0`（2126/44/269）。证据
  [numbers.txt](evidence/numbers.txt)、[linux-numbers.txt](evidence/linux-numbers.txt)、
  [Linux 15 步日志](evidence/cross-platform/linux-verify-2026-12-08-m2-isolation.log)。
  Win32/X11/Web 的行为边界已在设计文档记录；未覆盖项保留在“待完成”。

#### 验收

- Win32 真窗口测试：打开 3 个窗口，关闭中间窗口，再新建第 4 个，焦点和 IME
  不串；原生弹层不跨 owner 存活；
- Xvfb 真 X 服务器测试：同样流程 20 次开关循环，无 XID、grab、线程或事件队列泄漏；
- 移动窗口到不同 DPI 显示器后，布局、字形尺寸、命中区域和像素尺寸一致更新；
- 关闭最后窗口会按现有会话结束协议退出，不留下悬挂线程；
- Web 对多窗口 API 明确返回 unsupported，不允许静默串成单窗口；
- 参考应用可以在不直接依赖平台 backend 的情况下管理窗口。

### M3：高价值产品组件（2–3 周）

目标：只补参考应用真正需要的组件，并建立统一质量线。0.13 不追求组件数量。

| 组件/能力 | 价值 | 最低验收 |
|---|---|---|
| `CommandPalette` | 桌面应用统一命令入口 | 键盘打开/关闭、过滤、上下选择、Enter 执行、无结果态、ARIA/语义、焦点归还 |
| `Toast` / 通知队列 | 非阻塞反馈 | 队列上限、超时、手动关闭、动作按钮、屏幕阅读器 live region、无泄漏定时器 |
| `DatePicker` | 表单常见缺口 | 日期值、最小/最大、键盘日历导航、禁用态、无效态、格式解析边界、日历语义 |
| `Table` 可编辑单元格 | 数据应用核心能力 | 进入/提交/取消、校验失败保留编辑、Tab 移动、IME 安全、虚拟滚动下状态不丢 |

#### 实施状态（2026-12-08，Windows 候选 `9c3435d`）

四个主组件均已落到 `y901-widgets`，并从 `y901-widgets` 根级与
`y901::prelude` 导出；综合示例为
`cargo run -p y901-shell --example product_components`，实际串联命令面板、
通知队列、日期选择器和可编辑表格。

- `CommandPalette`：15 条单元测试；键盘/鼠标选择、过滤、无结果态、禁用项、
  虚拟 OPTION、焦点归还和 Win32 空格输入均已覆盖。快捷键打开仍由应用层
  处理，示例用 `Host::event` 演示 `Ctrl+K`。Web ARIA 层级已修正为
  dialog > textbox 查询框 + listbox；option 嵌在 listbox 下，
  `aria-activedescendant` 由 listbox 承载。`examples/workbench` 的 `a11y`
  feature 与 `scripts/workbench-web-smoke.ps1` 已加入真实 Chrome DOM 断言。
- `ToastQueue`：18 条单元测试；队列/可见上限、超时、手动关闭、动作按钮、
  ALERT 虚拟语义和无泄漏定时器已覆盖。命中矩形改为可见卡片并集，空队列
  不再拦截底层点击；多卡片间隙仍属于并集包围盒，精确逐卡片命中断层需要
  框架提供多命中矩形或真实子节点。
- `DatePicker`：23 条单元测试；公历解析/格式化、最小/最大、跨月/跨年导航、
  弹层提交、禁用/无效态和 COMBOBOX + grid/CELL 语义已覆盖。`wants_tick`
  仅在打开、挂起请求或待吸收共享值时订阅，静止控件不产生永久心跳。
- `Table` 可编辑单元格：`table` 过滤测试 73 条通过；进入/提交/取消、
  校验失败保留输入、Tab/Shift+Tab 移动、IME 缓冲和虚拟滚动状态保持已覆盖。
  已知边界：程序化 `commit_cell_edit()` 不发命令；Tab 提交后只移动活动格，
  不自动进入下一格编辑；过滤后 Tab 焦点恢复已修复；双击进入编辑已实现
  （400ms 同格推断，不读取系统双击间隔，也不按字符定位）；窄列中的校验
  错误文字可能被裁剪。

以上为 Windows/Linux 干净树候选与聚焦测试结果；M3 的 Web 复测已由 M4 轮
完整 Web smoke 补做。

可选拉伸项（不阻塞 0.13 发布）：`Accordion`、简单 `DockLayout` 或应用状态栏。
若拉伸项会迫使 `tree.rs`、`Table` 或焦点契约大改，直接移到 0.14。

#### 统一组件质量线

任何新增组件必须同时满足：

- 只依赖 `y901-core` / `y901-ui` 的公开 API；
- 有明确的状态机和 `Command`/事件出口，不藏业务逻辑；
- 鼠标、键盘、无障碍动作走同一个状态变化路径；
- 支持禁用、只读（适用时）、主题、缩放和窄宽度布局；
- 有单元测试、交互测试、像素或无图布局断言、示例和文档；
- Web 页面至少验证 ARIA 语义；桌面至少验证 AccessKit 语义；
- 新增公开 API 有 rustdoc 示例，`missing_docs` 为 0。

#### 验收

- 四个主组件均进入 `y901-widgets` 与 `y901::widgets`，并有一个可运行示例；
- 组件矩阵测试覆盖键盘、禁用态、缩放和主题切换；
- 表单校验失败时，`DatePicker` 和可编辑 Table 单元格不会丢用户输入；
- 新组件不改变默认 `y901` 依赖图，不引入 extras、平台后端或 C/C++ 依赖；
- 参考应用实际使用四个主组件，不允许“组件做完了但产品不用”。

### M4：参考应用、文档与 0.13 发布准备（完成，0.13.0 已发布）

目标：用真正的应用证明框架，而不是用更多示例证明示例。

> 状态（2026-12-08）：M4 自动与本机验收完成，0.13.0 已发布；0.13.1 只做
> README/元数据热修。
> `examples/workbench` 已提交并推送（`0c7c97f`）并通过
> 独立 manifest 的 fmt、9/9 单测、clippy 与 wasm32 check；桌面三窗口会话与
> Web 单窗口共用业务代码。Linux Xvfb 三个真实 X11 窗口、Workbench Web smoke、
> 完整 Web smoke、gate/CI 接入与 main CI `47978202142` 11/11 全绿均已完成。
> CommandPalette Web ARIA 层级修复随后提交为 `34213a9`，CI `47985615631`
> **11/11 全绿**。
> Windows 三窗口视觉/交互走查已完成，并修复 `WM_NCCREATE` 丢失窗口标题的
> 缺陷。当前未提交工作树已完成 Windows 严格 gate（2305/101/269）、Linux
> 15/15 步全量（2230/44/269）、性能门禁（默认 9/9、1080p 三轮）和四个
> release Web bundle 预算复审。真实输入法/物理跨显示器/真人读屏仍未验收。
> **不打 tag、不发布 0.13。**

#### 参考应用

新增 `examples/workbench`（名称可调整），只通过 `y901` 门面使用公开 API：

- 三个顶层窗口：主工作区、检查器、偏好设置；
- `CommandPalette` 统一执行打开/关闭窗口、切换主题、打开偏好；
- 可编辑 Table 展示并修改小型数据集；
- Toast 反馈保存成功/失败；
- `DatePicker` 和 Form 校验组成一个编辑对话框；
- Windows 和 Linux 使用同一业务代码，Web 提供单窗口降级版本；
- 不直接使用 `y901-internal`、`pub(crate)` 或测试钩子绕过公开 API。

#### 完成情况（2026-12-08，自动与本机验收完成）

- [x] 独立 Cargo 工程 `examples/workbench`，自带 `[workspace]`，只直接依赖
  `y901`；`cargo tree` 与源码扫描未发现内部 crate / `pub(crate)` / 测试钩子。
- [x] 桌面三窗口：主工作区、检查器、偏好设置；`run_session` + 稳定
  `WindowId`，支持运行期开/关/聚焦和整会话退出。
- [x] Web 单窗口降级，复用 `build_main_workspace`，`wasm_bindgen` 暴露
  `start()`。
- [x] 组合 `CommandPalette`、可编辑 `Table`、`ToastQueue`、`FormField` +
  `TextInput` + `DatePicker`；检查器只通过 `Host::idle` 读取共享模型。
- [x] 独立 manifest 上 fmt、9/9 单测、`clippy --all-targets -D warnings`、
  wasm32 `cargo check` 全部通过；新增程序化关闭命令面板的焦点归还测试。
- [x] Linux Xvfb 三个真实 X11 窗口启动；Workbench Web smoke PASS；完整
  `web-smoke.ps1` 末行 `WEB SMOKE: PASS`（WebGL wasm 1,133,829 /
  1,245,184 B）。
- [x] 将 workbench 接入 `gate.ps1` / CI，并更新示例索引、Quickstart、架构指南、
  `WASM.md` 与文档证据。
- [x] 提交并推送 `0c7c97f`；main CI `47978202142` 11/11 全绿。
- [x] 修复 CommandPalette Web ARIA 层级（`34213a9`），真实 Chrome DOM
  断言与 main CI `47985615631` 11/11 全绿。
- [x] Windows 三窗口视觉/交互走查（截图检查 + 合成输入；标题栏缺陷已修）。
  真实输入法、物理跨显示器与真人读屏仍为独立手工项。

#### 文档

- [x] `QUICKSTART.md` 增加“从模板到三窗口应用”的下一跳；
- [x] `FRAMEWORK.md` / `FRAMEWORK_GUIDE.md` 增加窗口会话、性能诊断和组件质量线；
- [x] `WASM.md` 更新单窗口边界与 Web 体积预算；
- [x] `MIGRATION_0.13.md` 覆盖 `set_focus`、图集契约、窗口身份/会话 API 和平台边界；
- [x] `PLAN_0.12.0.md` 在文档入口标为已完成，不再作为当前待办；
- [x] 新增 `RELEASE_NOTES_v0.13.0.md`，明确 0.13 的 breaking changes、平台边界
  和发布状态；新增 `RELEASE_NOTES_v0.13.1.md` 记录 README 热修。

#### 发布门禁

- Windows 严格 `GATE OK`，Linux 15 步全绿，Web 严格 smoke PASS；
- 0.13 性能门禁连续三轮通过并归档；
- 12/12 crate 打包、版本一致、MSRV、零 C 依赖、cargo deny 和 semver-checks
  （基线 `v0.12.0`）通过；
- 独立 consumer 从 registry 构建参考应用最小骨架；
- docs.rs 12/12、GitHub Release、annotated tag `v0.13.0` 完成；
- `v0.12.0` tag 不动、不重发 0.12.0。

#### 发布准备状态（2026-12-08）

已完成并可作为当前候选的开发证据：

- [x] M0–M3 的契约、组件与历史干净树门禁；
- [x] M4 Workbench 独立 manifest：fmt、9/9 单测、clippy `-D warnings`、
  wasm32 check；
- [x] Linux Xvfb 三窗口、Workbench Web smoke、完整 Web smoke（末行
  `WEB SMOKE: PASS`）；
- [x] Windows 三窗口视觉/交互走查与 Win32 标题栏回归；
- [x] Windows 严格门禁 `GATE OK`（2305/101/269），真实 Chrome Web smoke、
  模板生命周期与 Win32 UIA 9/9 全过；
- [x] Linux 15/15 步全量 `EXIT_0`、`SKIP_COUNT=0`（2230/44/269）；
- [x] 性能门禁默认 9/9 PASS，1080p D3D11/Soft 各 60 帧 × 3 轮 Strict PASS；
- [x] 四个 release Web bundle 同次构建并通过独立预算（default/a11y/shaping/webgl）；
- [x] `check-packaging.ps1` 预检 12/12 crate 均可打包（未上传 registry）；
- [x] `cargo semver-checks` 以 `v0.12.0` 为基线 exit 0（0.x minor 视作 major change）；
- [x] `cargo deny --offline check`：advisories / bans / licenses / sources 全 OK；
- [x] Firefox/WebKit 出货路径 smoke 执行完成（`PASS (NON-RELEASE)`，
  唯一 SKIP 为 Playwright 无法模拟的 `fullscreen.no-gesture`）；
- [x] Workbench Web 单窗口复测 PASS（debug wasm，NON-RELEASE，不进入体积预算）；
- [x] `81bdd93` main CI 11/11：Windows gate（`-SkipGpu`）、Linux Xvfb/workbench、
  Web ARIA、wasm shaping、cargo package、cargo-deny、semver 检查。

发布前仍必须完成：

- [x] 审查并提交当前工作树，形成唯一干净代码候选 A；不能把脏树直接作为候选，
  也不能在脏树上打 tag。
- [x] 在最终干净代码候选 A 上重跑 Windows 严格 gate（不跳过 GPU）、Linux 15 步、
  Web strict smoke、性能门禁与完整测试计数。
- [x] 把版本一致性、MSRV `1.92`、零 C、`cargo deny`、`cargo semver-checks`
  （基线 `v0.12.0`）与 12/12 packaging 绑定到候选 A 的发布证据。
- [x] 用独立 consumer 从 registry 构建参考应用最小骨架（0.13.0 发布后已验证）。
- [x] 生成只含 `docs/` / 根 README 的证据提交，并创建本地 annotated tag
  `v0.13.0`。
- [x] 推送 `main` 与 tag；完成 docs.rs 12/12 与 GitHub Release。
- [x] 确认 `v0.12.0` 不动，且最终数字、路径、版本与 `HANDOFF.md` / `STATUS.md`
  一致。

#### 剩余手工验收项

以下项目不阻塞代码合并和自动门禁，但在发布说明中必须保持“未验收”，不能写成
平台已经全覆盖：

- [ ] Win32 真实输入法候选窗、真实 IME 组合与焦点切换；
- [ ] Win32 物理跨显示器 DPI 迁移（当前弹层 DPI 回归使用合成
  `WM_DPICHANGED`）；
- [ ] X11 真实 WM/EWMH 装饰、真实输入焦点与多显示器时序；
- [ ] 真人读屏器/听感走查（机器 AXTree、UIA、NVDA speech 事件不等于主观验收）；
- [ ] `multi_window` 人工外观走查与运行期开关窗交互；
- [ ] 每窗口剪贴板、进程内跨窗口 drag payload；当前只有平台级 HWND/XDND 语义，
  若未来承诺必须单独立契约和测试。

## 4. 依赖与合并顺序

```text
M0 契约清债
  ├── M1 性能门禁与图集优化
  ├── M2 窗口身份与会话契约
  │     └── M3 组件（消费统一焦点/窗口语义）
  └─────────────── M4 参考应用与发布
```

- M0 完成前，不合并新的公开窗口 API。
- M1 的图集契约必须先定，再做 D3D11 性能优化；否则很容易把错误抽象优化得更快。
- M2 先冻结 `WindowId` / `WindowRequest` 契约，再改 Win32/X11 实现。
- M3 可以并行开发视觉与状态机，但接入窗口会话前必须等 M2 契约冻结。
- M4 只使用公开 API；发现必须靠内部 API 才能完成，说明契约还没收口，应回到 M2。

建议分支前缀：

```text
codex/0.13-m0-contracts
codex/0.13-m1-perf
codex/0.13-m2-session
codex/0.13-m3-components
codex/0.13-m4-workbench
```

每个分支只做自己的写集；契约文件（`y901-ui/src/tree.rs`、`y901-runtime/src/lib.rs`）
由对应席位主写，其他席位只提交审查意见，避免并行冲突。

## 5. 六人并行分工

| 席位 | 责任 | 主写集 | 首个交付 |
|---|---|---|---|
| S1 UI 内核 | 焦点、窗口无关树语义、API 迁移 | `crates/y901-ui/src/tree.rs`、`widget.rs`、`tests/set_focus_*` | `FocusError` + 全调用点迁移 |
| S2 渲染/性能 | 图集契约、字形偏移、性能预算 | `crates/y901-render/src/{gpu,atlas,text}/`、`scripts/perf-*` | atlas parity + 三轮基准 |
| S3 组件 | 四个产品组件与质量线 | `crates/y901-widgets/src/`、对应 tests/examples | `CommandPalette` + `Toast` |
| S4 运行期/应用壳 | `WindowId`、窗口会话、参考应用骨架 | `crates/y901-runtime/src/lib.rs`、`crates/y901-shell/src/`、`examples/workbench/` | 运行期开/关窗口契约 |
| S5 Windows 后端 | 真窗口生命周期、DPI、弹层 owner | `crates/y901-backend-win32/` | 三窗口/DPI/UIA smoke |
| S6 X11 + Web + 验证 | X11 生命周期、Web 单窗口、跨平台门禁 | `crates/y901-backend-x11/`、`crates/y901-backend-web/`、`scripts/`、`docs/` | Xvfb 20 次循环 + Web 边界 |

主代理只负责契约评审、任务拆分、冲突合并、证据审查和发布，不把关键路径全部
收回自己写。每个席位提交前必须给出：

- 修改了哪些公开契约；
- 哪个测试在去掉修复后会变红；
- 哪份证据能复跑；
- 是否改变默认依赖图、像素哈希或 wasm 体积。

## 6. Sprint 0：开工前 3 天

1. 在 GitHub 创建 `0.13.0` milestone，并为 M0 的四项债务、M1 的性能门禁、
   M2 的窗口会话和 M3 的四个组件建立 issue。
2. 把本计划挂到 `HANDOFF.md`、`STATUS.md`、`README.md`、`README.zh-CN.md` 和
   `ROADMAP.md`，确认没有文档链接 404。
3. 录制 0.12 基线：Windows 三项性能脚本、Linux 快速门禁、WebGL release 体积；
   所有日志写入 `docs/evidence/performance/`，标明 HEAD 和脏树状态。
4. 为 `FocusError`、atlas parity、零宽字符写失败测试；先红后绿。
5. 写两页设计记录：`docs/design/glyph-atlas-contract.md` 和
   `docs/design/multi-window-session.md`。
6. 复盘一次“去掉修复就变红”的负向自检，确认性能门禁不会假绿。

## 7. 风险与应对

| 风险 | 影响 | 应对 |
|---|---|---|
| `FocusError` 改动面大 | 大量测试和下游代码编译失败 | 0.13 minor 统一迁移；提供 `MIGRATION_0.13.md`；RPC 错误码先冻结 |
| 动态多窗口破坏线程生命周期 | 关窗后残留 IME、grab、线程或句柄 | 先做 20 次开关循环压力测试；每窗口所有权表可查询 |
| 性能门禁在共享 CI 抖动 | 假红导致团队忽略门禁 | 固定基线机做绝对预算；CI 只做结构/稳定性检查；网络错误单独分类 |
| WebGL 体积已近上限 | 新 Web 代码无法发布 | M1 先回收 64 KiB；WebGL 新增默认关闭并有独立预算 |
| 组件范围膨胀 | 0.13 延期且主线失焦 | 只做四个主组件；Accordion/DockLayout 仅拉伸，不阻塞发布 |
| 多窗口 DPI/X11 差异 | 测试结论不可移植 | Windows 做真实每显示器 DPI；X11 只报告可用信息，不伪造 |
| Web 无障碍被误当桌面同等能力 | 产品承诺失真 | Web 继续 Tier 3；实验镜像默认关闭；跨引擎 IME/真人走查不混写 |
| 零 C 约束被性能/组件需求突破 | 破坏项目核心卖点 | 架构门禁和 `no_c_deps` 测试继续阻断；必要时自研纯 Rust 实现 |

## 8. 明确不做

- 不做 macOS、Wayland、Safari 或 iOS/Android 后端；
- 不做动态插件 ABI、进程级插件热加载或跨语言 ABI；
- 不把 Web 追平桌面，不把实验性可编辑镜像设为默认；
- 不把 CPU 软光栅包装成所有场景 60fps；软渲染只承诺可测帧预算；
- 不在 0.13 重写整个渲染器、文本管线或控件树；
- 不为了组件数量添加没有参考应用场景的控件；
- 不把 `y901-extras` / 终端能力回流到默认依赖图；
- 不移动 `v0.12.0` tag，不重发任何已发布版本。

## 9. 相关文档

- [0.13 发布说明（候选）](RELEASE_NOTES_v0.13.0.md)
- [0.12 → 0.13 迁移说明](MIGRATION_0.13.md)
- [0.12 发布说明](RELEASE_NOTES_v0.12.0.md)
- [0.12 已完成计划](PLAN_0.12.0.md)
- [架构分块与依赖白名单](ARCHITECTURE_BLOCKS.md)
- [性能现状与测量方法](PERFORMANCE.md)
- [框架与组件开发指南](FRAMEWORK_GUIDE.md)
- [Web 后端边界](WASM.md)
- [平台支持矩阵](PLATFORMS.md)
- [发布流程](CRATES_IO.md)

## 10. 完成定义

0.13.0 发布完成必须同时满足：

- M0、M1、M2、M3 的验收项全部勾选，M4 发布证据归档；
- Windows、Linux、Web 的行为边界与 0.13 文档一致，没有“测试通过但能力未接线”；
- 参考应用只依赖公开 `y901` API，并在三个平台走通对应路径；
- 性能门禁能复跑、能变红、能区分网络问题；
- 12/12 crate 发布与下游 consumer 验证通过；
- `HANDOFF.md` / `STATUS.md` 的当前版本、tag、CI、测试数字和证据路径一致。

当前状态是 M0–M4 自动/本机验收完成、0.13.0 已发布；0.13.1 仅做 README/元数据
热修，不重新定义本计划的 API、性能或平台承诺。
