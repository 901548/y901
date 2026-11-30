# 交接文档（HANDOFF）

> 最后更新：**2026-11-30 17:20（Asia/Shanghai）** · 工作区 `v0.7.0`（**已准备好、未发布**）
> 交接人：上一轮 agent · 交接对象：接手的你
> **这份文档是唯一入口**：读完它 + 跑完 §4 的四条命令，你就掌握了全部当前情况。

---

## 1. 一页速览（数字都是实测，不是声称）

| 项 | 当前值 | 证据 |
|---|---|---|
| 版本 | `0.7.0`（12 个 crate 同步；已发布的最新是 `0.6.0`） | `Cargo.toml`、`docs/evidence/numbers.txt` |
| Windows 测试 | **1471 passed / 0 failed / 71 ignored / 221 targets** | `pwsh -File scripts/test-count.ps1` |
| `--include-ignored` 全量 | **1542 passed / 0 failed** | `numbers.txt` 的 `include_ignored=` |
| Linux（X11 crate，真 X 服务器） | **166 passed / 0 failed / 3 ignored** | `docs/evidence/cross-platform/linux-verify-2026-11-30.log` |
| 门禁 `scripts/gate.ps1` | **EXIT 0**（fmt / 计数 / inventory / clippy / 像素哈希 / wasm 体积 / doc 数字 / audit） | 同上日志 |
| wasm release 体积 | **493,138 B**（预算 1,048,576 B） | gate 的 wasm 步骤 |
| 像素哈希 | `0xF7455CCE7781A864` @ `400x220`（**未变**） | `docs/evidence/hash-baseline.txt` |
| 发布就绪检查 | **10 PASS / 0 可机器判定项失败**；剩 4 项 BLOCKED（全是人或凭据） | `pwsh -File scripts/check-release-readiness.ps1` |
| 工作区 / 远端 | 干净；`main` = `origin/main` = `c1b7306` | `git status`、`git ls-remote` |

**一句话结论**：机器能判定的东西**全绿**；`0.7.0` 只差人给的三件事（crates.io 凭据、打 tag、确认未上传）+ 一件人工验收（真人听读屏器播报）。

---

## 2. 这一轮（2026-11-30）到底做了什么

按提交倒序。每条都写了「为什么」和「证据在哪」，因为这些是接手后最容易被误改的东西。

### `c1b7306` Linux 验收在 Windows 上一条命令跑完
- 新增 `scripts/wsl-linux-verify.ps1`：在 WSL 里跑 `scripts/linux-verify.sh`，日志写进
  `docs/evidence/cross-platform/linux-verify-<日期>.log`（**正是 `check-release-readiness.ps1` 认的命名**）。
- 删掉 `scripts/wsl-x11-count.sh`（写死 `DISPLAY=:99`，本机已失效，曾导致 `real_window` 12 条假失败）。
- 实测 9 步全 EXIT_0；就绪检查的 Linux 证据项从此可在本机 PASS。

### `162accb` Linux 侧补上「把文件拖进窗口」（XDND 接收端）
- 新增 `crates/y901-backend-x11/src/xdnd.rs`（协议层：原子名、`parse_uri_list`、`percent_decode`、
  `XdndStatus`/`XdndFinished` 的 32 字节构造、`XdndEnter` 解析）。
- `window.rs`：启动时 intern 11 个原子 + 写 `XdndAware = 5`；四步状态机（Enter/Position/Drop/SelectionNotify）；
  推 `RawEvent::FileDrop`（落点用最后一次 Motion 的**客户区**坐标）。
- **顺带修掉一个会关窗的严重误判**：旧代码「任何 ClientMessage 都当关窗」，而 `XdndEnter` 也是 ClientMessage。
- `decode.rs` 新增 `SelectionNotify` 变体（事件码 31）。
- **注意**：某源的协议版本 < 5 时不发 `XdndFinished`（v5 才有的回执）。

### `8c2adf7` Web 剪贴板接通（原来是 no-op 占位）
- 新增 `crates/y901-backend-web/src/web_clipboard.rs`：thread-local 缓存 + 同步写。
- **时序是整个设计的关键**（写在模块文档里，别「优化」掉）：
  - 读 Ctrl+V：`paste` 事件在 `keydown` 默认动作里触发，**早于**框架把 `KeyDown` 排到下一帧派发 ⇒ 控件读缓存时内容已就位；
  - 写 Ctrl+C：`copy` 事件**早于**控件执行（那时它还没有选区文本）⇒ 必须在 `set_text` 里用
    临时 `input` + `select()` + `execCommand("copy")` **当场同步写**，失败回退 `writeText`。
- `y901-shell` 的 wasm 分支 `WasmClipboard` 把它接成 `Clipboard` trait；`wasm_entry.rs` 加了
  `y901_clipboard_probe()`（验收探针，不是业务 API）。

### `7e62f43` Web 首次端到端（真浏览器）
- 新增 `scripts/web-smoke.ps1` + `scripts/png-stats.py` + `www/smoke.html`。
- 三条断言：主页面 **PAINTED**（800×600 非背景像素 100%）、HiDPI（CSS 400×300 + dpr=2 → `canvas=800x600`）、
  剪贴板链路（合成 `paste` → 探针回读 `PASTED-8731`）。
- **做过反证**：把页面换成无 canvas 的空白页 → `VERDICT: BLANK` + EXIT 1。

### `7884d34` Web 后端三件「能感觉到」的事
- **指针捕获**：`mouse*` → Pointer Events + `setPointerCapture`（拖出画布仍收 move/up）；
  `pointercancel` 补一个 `MouseUp`（触摸被系统手势抢走时浏览器不发 `pointerup`）。
- **HiDPI**：读真实 `devicePixelRatio`；`canvas.width = CSS × dpr`，布局用设备像素，
  `soft.set_dpi_scale(dpr)`，指针/滚轮坐标 × dpr（`keys::pointer_pos`，含越界钳制）。
- **两级缓存上屏**（`present.rs` 重写）：Rust 侧 `Present::last` 逐像素比较出**真实脏窗口**；
  浏览器侧持久 `ImageData` 前缓冲只改脏窗口；静态界面 `UploadPlan::Skip`（零跨界调用）；
  脏面积 > 60% 或块数 > 16 退回整帧。
  **为什么用像素比较而不信 `UiTree` 脏区**：脏区是「组件声明自己变了」的意图，漏标一次就把旧像素永久留在屏幕上。

### `93cf8c9` / `b959ca6` / `286e663`（更早）
- Web 壳页面可用、绑定 getter 修正、`font_m3_prefetch` 时敏测试改成确定性断言；
- Linux 验收 9 → 10 步（整 workspace clippy）；Web 门禁加 wasm 编译 + 体积预算；
- 双平台路线图 `docs/PLAN_T2_T3_2026-11-30.md`。

---

## 3. 能力现状（诚实分级）

「✅ 已验证」= 有自动化断言或真环境实测；「🟡 写了没验」= 代码在但没端到端跑过；「❌ 缺」= 真没有。

| 能力 | T0 Windows | T1 macOS | T2 Linux/X11 | T3 Web | T4 HarmonyOS |
|---|---|---|---|---|---|
| 窗口 / 事件 / 渲染 | ✅ | ❌ 未开始 | ✅（Xvfb + 真窗口用例） | ✅（真 Chrome） | ❌ 未开始 |
| IME（中文） | ✅ | ❌ | ✅（IBus，非真机手验） | 🟡（隐藏 input，未手验组字） | ❌ |
| DPI / HiDPI | ✅ | — | ✅（XSettings/XRandR） | ✅（本机 dpr=2 实测） | — |
| 剪贴板 | ✅ | ❌ | ✅ | ✅（paste 事件 + execCommand，可验部分已验） | ❌ |
| 文件拖放 | ✅ `WM_DROPFILES` | ❌ | 🟡 **XDND 协议层已验，四步链路未做集成测试** | ❌（`RawEvent::FileDrop` 带 `PathBuf`，浏览器给不了路径，语义待定义） | ❌ |
| 多窗口 | ✅ `run_many` | ❌ | ✅ `run_many` | ❌ 单 canvas | ❌ |
| 无障碍 | ✅ UIA | ❌ | 🟡 AT-SPI（机器可验，**真人听读屏器仍缺**） | 🟡 ARIA 镜像 | ❌ |
| 弹窗（独立 OS 窗口） | ❌ | ❌ | ❌ | ❌ | ❌ |

> **重要更正**（本轮发现并写进 PLAN）：弹窗被裁**不是 X11 单独缺** —— `y901-backend-win32`
> 源码里 popup 零命中，**三个后端都没有独立弹窗**。这是框架级缺口（每个弹窗要独立窗口 +
> 事件路由 + 焦点语义），别按「平台 bug」去修。

---

## 4. 怎么验证（四条命令，全部可本机跑）

```powershell
# ① Windows 门禁（~8 分钟；无 GPU 时加 -SkipGpu）
powershell -File scripts/gate.ps1                       # 期望 GATE EXIT=0

# ② Linux 验收（在 WSL 里，需要 xvfb；默认 9 步 X11 相关，快）
powershell -File scripts/wsl-linux-verify.ps1           # 期望 9 步全 EXIT_0 + LINUX VERIFY: OK
powershell -File scripts/wsl-linux-verify.ps1 -Full     # 再跑 ui/widgets + 全量 workspace（会重写 linux-numbers.txt）

# ③ Web 端到端（真 Chrome 无头；需要 www/pkg）
powershell -File scripts/web-smoke.ps1                  # 期望 PAINTED + canvas=800x600 + 剪贴板 PASTED-8731

# ④ 发布就绪
powershell -File scripts/check-release-readiness.ps1    # 期望 10 PASS；BLOCKED 只剩人/凭据项
```

重出 `www/pkg`（改动 wasm 侧代码之后必须跑，否则画布还是旧逻辑）：

```powershell
powershell -File scripts/web-build.ps1     # 构建 shell wasm + wasm-bindgen -> www/pkg
```

---

## 5. 未完成的欠账（按价值排序，附入手点）

### 5.1 XDND 四步链路的集成测试（半天–1 天）
- **目标**：用「假拖放源」走完 `Enter → Position → Drop → SelectionNotify`，断言真的产生
  `RawEvent::FileDrop`。现在只验了协议层（16 条纯函数单测）与编译期状态机。
- **入手点**：`crates/y901-backend-x11/tests/real_window.rs`（已有真窗口脚手架）；
  假源需要扮演 **selection owner**，可照 `crates/y901-backend-x11/src/clipboard.rs` 的 owner 循环写。
- **跑法**：`powershell -File scripts/wsl-linux-verify.ps1`（WSL + xvfb 已就绪）。
- **风险**：Xvfb 下的 selection 往返有超时；`clipboard.rs` 已有「写入后重试读」的成熟做法可借。

### 5.2 `keyup`（框架级，需一次破坏窗口）（1–2 天）
- **现状**：`RawEvent` **没有** `KeyUp` 变体（只有 `KeyDown`/`SystemKeyDown`/`Char`/`Ime`），
  三个后端都没有 → 「按住/释放」语义无法表达。
- **入手点**：`crates/y901-runtime/src/lib.rs` 的 `RawEvent`；三端产点分别在
  `y901-backend-win32/src/window.rs`（`WM_KEYUP`）、`y901-backend-x11/src/window.rs`（`KeyRelease`）、
  `y901-backend-web/src/lib.rs`（补 `keyup` 监听器）。
- **注意**：`RawEvent` 不是 `#[non_exhaustive]`，加变体是**破坏性变更** → 必须走 minor bump
  （`scripts/check-semver-bump.ps1` 会查 `!` 提交与版本是否对得上）。

### 5.3 Web `FileDrop` 语义（设计先于实现）（0.5 天设计）
- `RawEvent::FileDrop { paths: Vec<PathBuf>, x, y }`；浏览器**给不了绝对路径**，只有 `File` 句柄。
- 需要先决定：新增「文件条目」变体（名字/大小/MIME），还是明确「Web 不支持」并写进 `docs/WASM.md` §4。

### 5.4 真机手验清单（需要一台真 Linux 桌面）
- X11 真机：窗口管理器下的拖放（从 Nautilus/Thunar 拖入）、多显示器、HiDPI 双屏、IBus/fcitx5 候选窗。
- Web 真机：真实 Ctrl+C/V 按键序列（合成事件不会触发浏览器默认的 copy/paste）、触摸拖拽、IME 组字。
- 无障碍：**真人**用讲述人/NVDA 听播报（机器只能证明「要念的内容」正确）。

### 5.5 弹窗（框架级，独立立项）
独立 OS 窗口 + 事件路由 + 焦点/关闭语义 + 三端各自的实现（win32/`override-redirect`/`popup`）。

---

## 6. 雷区清单（按「踩过的次数」排序）

### 6.1 工具与脚本
| 雷 | 症状 | 正确做法 |
|---|---|---|
| **PowerShell 5.1 `-File` 按 ANSI 解码** | 含中文的 `.ps1` 报一堆**误导性**语法错（如「`&&` 不是语句分隔符」） | 脚本存 **UTF-8 with BOM**（`web-build.ps1` / `web-smoke.ps1` / `wsl-linux-verify.ps1` 都是） |
| **`io.open(p,'w')` 立刻截断** | 后续校验抛异常 → 文件变 **0 字节**（STATUS.md、web-smoke.ps1 各一次） | 先写临时文件再 `os.replace`；或 `git checkout --` 恢复后重来 |
| `wsl -e bash -lc "..."` 吃引号 | 命令被截断，只输出 `---` | 用**单引号**包，或写 `.sh` 文件再 `wsl -e bash <file>`（`wsl-linux-verify.ps1` 采用后者） |
| `cargo` 输出走 stderr + `$ErrorActionPreference='Stop'` | 明明成功却抛 `NativeCommandError` | 临时 `$ErrorActionPreference='Continue'` 再查 `$LASTEXITCODE`（`gate.ps1` 顶部有注释） |
| WSL 与 Windows **共用** `F:\Y901\target` | 两侧同时 cargo 抢锁 | 别并行；脚本已先检查 `cargo/rustc` 进程 |
| `xvfb-run -a` 是硬要求 | 用 WSLg `DISPLAY=:0` → `CreateWindow BadValue`，**不稳定假失败** | 一律 `xvfb-run -a` |
| `/mnt/f` 是 9p | 编译偏慢（增量 3–7s） | 可 `-IsolatedTarget`（WSL 本地 target） |

### 6.2 代码与本仓约定
| 雷 | 说明 |
|---|---|
| **改 `#[test]` 数量必须同步文档数字** | `scripts/sync-doc-numbers.ps1`（无参=实测并重写 `numbers.txt` + 文档；`-Check`=只校验）。漏了门禁会红，且报错看着像「文档没同步」 |
| **改测试名/增删测试文件必须刷 inventory** | `powershell -File scripts/check-test-inventory.ps1 -Update`（逐名比对，不是只比总数） |
| **改手指定的 JS 绑定必须同步 golden** | `crates/y901-backend-web/tests/bindings_golden.rs` 锁 `js_name` 集合与 getter/setter/structural 计数；改了要手工更新（**这就是审阅点**） |
| wasm-bindgen 外部类型**不实现 `Clone`** | `state.canvas.clone()` 会沿 `Deref` 退化成 `JsValue`（运行时找不到方法）。持有 `JsValue`，用时 `unchecked_ref::<T>()` |
| `www/pkg` 是**构建产物**（gitignore） | 改 wasm 侧任何代码后跑 `scripts/web-build.ps1`，否则页面还是旧逻辑 |
| 页面 `?v=` 缓存参数 | `www/index.html` 里两处（js + wasm）都要改，否则浏览器用缓存 |
| Web 渲染策略是「整树重绘 + 局部上屏」 | 不要以为 `present` 的局部上传等于「局部渲染」；`render()` 仍 `soft.clear()` + `invalidate_all()` |
| 剪贴板/指针的**时序假设** | 两处都依赖「DOM 事件早于下一帧派发」，改事件循环/改成同步派发会破坏它们（模块文档有完整时序说明） |
| **`sync-doc-numbers.ps1` 会就地改写 `STATUS.md` 里的历史数字** | 它的语义是「让文档数字等于当前实测」，包括顶部那条带日期的「复测」行 —— 于是一次 sync 之后，旧日期会配上新数字。**这不是 bug，是约定**，但读历史结论时要留意 |
| 同一脚本的**校验盲区**（2026-11-30 实测发现） | 它的正则只认**加粗**形式（`` \*\*N\*\* passed `` / `` include-ignored`?` **N** ``）；纯反引号写法（`` `passed=1471` ``）**不被校验**。顶部那行的 `--include-ignored` 曾长期写着过期的 1501 而 `-Check` 报 ok，已手工校准为 1542。要堵这个洞：把该行改成加粗形式，或给校验规则加「纯文本 include-ignored」模式 |

---

## 7. 关键文件地图

| 关心的事 | 去哪里看 |
|---|---|
| 全部状态与历史决策 | `docs/STATUS.md`（**倒序**，最新在最上；本轮是「续四十四~四十六」） |
| 双平台路线图 | `docs/PLAN_T2_T3_2026-11-30.md` |
| Web 后端设计与限制 | `docs/WASM.md`（D1–D6 决策、§3.6 剪贴板、§4 已知限制） |
| 五平台角色与约束 | `docs/PLATFORMS.md`、`docs/CROSS_PLATFORM_PLAN.md` |
| 数字权威 | `docs/evidence/numbers.txt`（Windows）、`linux-numbers.txt`（Linux 计数） |
| 本次所有新增证据 | `docs/evidence/cross-platform/`：`web-tier3-…`、`web-e2e-smoke-…`、`web-clipboard-…`、`x11-xdnd-…`、`linux-verify-2026-11-30.log` |
| X11 拖放 | `crates/y901-backend-x11/src/xdnd.rs` + `window.rs` 的 `handle_xdnd` |
| Web 上屏 | `crates/y901-backend-web/src/present.rs`（两级缓存 + `damage_rects`） |
| Web 剪贴板 | `crates/y901-backend-web/src/web_clipboard.rs` + `y901-shell/src/clipboard.rs` 的 wasm 分支 |
| 门禁各步 | `scripts/gate.ps1`（每步都有「为什么加这一步」的注释） |

---

## 8. 接手第一小时建议（按顺序）

1. `git status` + `git log --oneline -8`：确认干净、看清最近 8 个提交。
2. `powershell -File scripts/gate.ps1`：确认你拿到的基线是绿的（~8 分钟，先跑起来）。
3. 读 `docs/STATUS.md` 最新三节（续四十四~四十六）+ 本文档 §3 能力表。
4. `powershell -File scripts/wsl-linux-verify.ps1`：确认 Linux 侧也能跑（~1–2 分钟）。
5. 挑 §5 里一项开工；`0.7.0` 发布**必须**等用户给 crates.io token 与打 tag 的授权。

---

## 9. 发布状态（`0.7.0`）

**机器可判定项全绿**，`check-release-readiness.ps1` 的 4 个 BLOCKED 全部需要人：

| BLOCKED 项 | 需要什么 |
|---|---|
| crates.io 凭据 | `cargo login` 或 `CARGO_REGISTRY_TOKEN` |
| tag `v0.7.0` | 用户授权后 `git tag -a v0.7.0 -m …` 并推 |
| crates.io 是否已有该版本 | 确认 `0.7.0` 尚未上传（当前最新 `0.6.0`） |
| 讲述人/NVDA 实际播报 | 真人听一次（机器只能证明语义树内容正确） |

发布顺序与回滚约定见 `docs/CRATES_IO.md`；`0.7.0` 的破坏性变更说明见 `docs/RELEASE_NOTES_v0.7.0.md`。
